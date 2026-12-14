//! CMS SignedData (RFC 5652) 的分离式签名: SHA-256, 附带签名证书及其证书链。
//!
//! DER 手写: 要按 DER 要求给 SET OF 排序, 还要写 IMPLICIT [0]。

use jiff::{Timestamp, tz::Offset};
use sha2::{Digest, Sha256};

use super::{KeySigner, PublicKey, SmimeError, ber, cert};

pub(super) const OID_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 1];
pub(super) const OID_SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2];
pub(super) const OID_CONTENT_TYPE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 3];
pub(super) const OID_MESSAGE_DIGEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 4];
pub(super) const OID_SIGNING_TIME: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 5];
pub(super) const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1];
pub(super) const OID_RSA_ENCRYPTION: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1];
const OID_ECDSA_WITH_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2];
const DER_NULL: &[u8] = &[5, 0];
const DER_ONE: &[u8] = &[2, 1, 1];

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    ber::encode(&[tag], content)
}

fn sequence(content: &[&[u8]]) -> Vec<u8> {
    tlv(0x30, &content.concat())
}

/// SET OF, 元素按编码排序 (X.690 11.6)。
fn set_of(mut elems: Vec<Vec<u8>>) -> Vec<u8> {
    elems.sort();
    tlv(0x31, &elems.concat())
}

fn oid(o: &[u8]) -> Vec<u8> {
    tlv(6, o)
}

fn attribute(typ: &[u8], value: Vec<u8>) -> Vec<u8> {
    sequence(&[&oid(typ), &set_of(vec![value])])
}

/// 签名时间在 2050 年前用 UTCTime, 之后用 GeneralizedTime (RFC 5652 11.3)。
fn signing_time(t: Timestamp) -> Vec<u8> {
    let t = Offset::UTC.to_datetime(t);
    let tail = format!(
        "{:02}{:02}{:02}{:02}{:02}Z",
        t.month(),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    );
    if t.year() < 2050 {
        tlv(0x17, format!("{:02}{tail}", t.year() % 100).as_bytes())
    } else {
        tlv(0x18, format!("{:04}{tail}", t.year()).as_bytes())
    }
}

/// 返回 `content` 的分离式签名: DER 编码的 ContentInfo(SignedData)。
/// `chain` 是签名证书之外随签名附上的证书 (中间证书), 让收件人不必自己去找。
pub fn sign_detached(
    content: &[u8],
    key: &dyn KeySigner,
    cert_der: &[u8],
    chain: &[Vec<u8>],
    now: Timestamp,
) -> Result<Vec<u8>, SmimeError> {
    let c = cert::parse(cert_der).ok_or(SmimeError::KeyMismatch)?;
    let cert_key = PublicKey::from_spki_der(c.public_key().raw).ok_or(SmimeError::KeyMismatch)?;
    if &cert_key != key.public_key() {
        return Err(SmimeError::KeyMismatch);
    }
    let sig_alg = if cert_key.is_rsa() {
        sequence(&[&oid(OID_RSA_ENCRYPTION), DER_NULL])
    } else {
        sequence(&[&oid(OID_ECDSA_WITH_SHA256)])
    };

    let sha = sequence(&[&oid(OID_SHA256), DER_NULL]);
    let digest = Sha256::digest(content);
    let signed_attrs = set_of(vec![
        attribute(OID_CONTENT_TYPE, oid(OID_DATA)),
        attribute(OID_SIGNING_TIME, signing_time(now)),
        attribute(OID_MESSAGE_DIGEST, tlv(0x04, &digest)),
    ]);
    // 签的是按 SET OF (0x31) 编码的属性, 放进 SignerInfo 时换成 [0] IMPLICIT。
    let attrs_hash: [u8; 32] = Sha256::digest(&signed_attrs).into();
    let signature = key.sign_digest(&attrs_hash).map_err(SmimeError::Key)?;

    // 序列号按证书里的原样 (DER INTEGER 的内容) 写回, 与证书逐字节一致。
    let issuer_and_serial = sequence(&[c.issuer().as_raw(), &tlv(2, c.raw_serial())]);
    let mut implicit_attrs = signed_attrs;
    if let Some(tag) = implicit_attrs.first_mut() {
        *tag = 0xa0;
    }
    let signer_info = sequence(&[
        DER_ONE,
        &issuer_and_serial,
        &sha,
        &implicit_attrs,
        &sig_alg,
        &tlv(0x04, &signature),
    ]);
    let mut certs = cert_der.to_vec();
    for c in chain {
        certs.extend_from_slice(c);
    }
    let signed_data = sequence(&[
        DER_ONE,
        &set_of(vec![sha]),
        &sequence(&[&oid(OID_DATA)]), // 分离式: 没有 eContent
        &tlv(0xa0, &certs),
        &set_of(vec![signer_info]),
    ]);
    Ok(sequence(&[&oid(OID_SIGNED_DATA), &tlv(0xa0, &signed_data)]))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::smime::ber::{children, read_tlv};
    use crate::smime::testkit::{self, Kind, NOW};

    /// 解析 CMS 的最小结构, 核对签名 (Go 测试里的 verifyCMS)。
    pub(in crate::smime) fn verify_cms(sig: &[u8], content: &[u8], cert_der: &[u8]) {
        use p256::ecdsa::signature::hazmat::PrehashVerifier;
        let (ci, _) = read_tlv(sig).expect("contentInfo");
        let parts = children(ci.content).expect("contentInfo parts");
        assert_eq!(parts[0].content, OID_SIGNED_DATA, "type");
        let (sd, _) = read_tlv(parts[1].content).expect("signedData");
        let fields = children(sd.content).expect("signedData fields");
        let signers = children(fields.last().expect("signerInfos").content).expect("signers");
        assert_eq!(signers.len(), 1, "signers");
        let si = children(signers[0].content).expect("signerInfo");
        let c = cert::parse(cert_der).expect("cert");
        let ias = children(si[1].content).expect("issuerAndSerial");
        assert_eq!(ias[0].full, c.issuer().as_raw(), "issuer");
        assert_eq!(ias[1].content, c.raw_serial(), "serial");
        // 签名覆盖的是以 SET OF 标签编码的属性。
        let mut signed = si[3].full.to_vec();
        signed[0] = 0x31;
        let mut digest = None;
        for a in children(si[3].content).expect("attrs") {
            let kv = children(a.content).expect("attr");
            if kv[0].content == OID_MESSAGE_DIGEST {
                let (v, _) = read_tlv(kv[1].content).expect("digest");
                digest = Some(v.content.to_vec());
            }
        }
        assert_eq!(
            digest.as_deref(),
            Some(&Sha256::digest(content)[..]),
            "messageDigest"
        );
        let h = Sha256::digest(&signed);
        let signature = si[5].content;
        match PublicKey::from_spki_der(c.public_key().raw).expect("public key") {
            PublicKey::Rsa(k) => k
                .pkcs1v15_verify_prehash::<Sha256>(&h, signature)
                .expect("rsa verify"),
            PublicKey::P256(k) => {
                let s = p256::ecdsa::Signature::from_der(signature).expect("der");
                k.verify_prehash(&h, &s).expect("p256 verify");
            }
            PublicKey::P384(k) => {
                let s = p384::ecdsa::Signature::from_der(signature).expect("der");
                k.verify_prehash(&h, &s).expect("p384 verify");
            }
        }
    }

    #[test]
    fn sign_detached_rsa_and_ecdsa() {
        for kind in [Kind::Rsa, Kind::P256, Kind::P384] {
            let c = testkit::self_signed(
                kind,
                "a@example.cz",
                vec![rcgen::ExtendedKeyUsagePurpose::EmailProtection],
            );
            let key = c.software_key();
            let content = b"Content-Type: text/plain\r\n\r\nahoj\r\n";
            let sig = sign_detached(content, &key, &c.leaf, &[], NOW).expect("sign");
            verify_cms(&sig, content, &c.leaf);
            assert_eq!(
                ber::ber_to_der(&sig).as_deref(),
                Some(sig.as_slice()),
                "signature is DER"
            );
        }
    }

    #[test]
    fn sign_detached_rejects_foreign_key() {
        let c1 = testkit::self_signed(Kind::Rsa, "a@example.cz", vec![]);
        let c2 = testkit::self_signed(Kind::Rsa, "a@example.cz", vec![]);
        assert!(matches!(
            sign_detached(b"x", &c2.software_key(), &c1.leaf, &[], NOW),
            Err(SmimeError::KeyMismatch)
        ));
        let ec = testkit::self_signed(Kind::P256, "a@example.cz", vec![]);
        assert!(matches!(
            sign_detached(b"x", &ec.software_key(), &c1.leaf, &[], NOW),
            Err(SmimeError::KeyMismatch)
        ));
    }

    #[test]
    fn signing_time_encoding() {
        assert_eq!(signing_time(NOW), tlv(0x17, b"300101000000Z"));
        let later: Timestamp = "2051-01-01T00:00:00Z".parse().expect("time");
        assert_eq!(signing_time(later), tlv(0x18, b"20510101000000Z"));
    }
}
