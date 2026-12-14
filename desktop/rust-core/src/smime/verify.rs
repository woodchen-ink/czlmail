//! 核对收到的签名邮件。只用邮件自带的证书与本机信任的根证书, 不联网查询。
//!
//! `invalid` 只表示摘要或签名对不上 (签名后内容被改动); 读不懂的格式 (MIME / CMS 损坏、
//! 缺签名者证书、不认识的算法) 一律是 `unsupported`。

use base64::{Engine, engine::general_purpose::STANDARD};
use jiff::Timestamp;
use p256::ecdsa::signature::hazmat::PrehashVerifier;
use rsa::pkcs8::DecodePublicKey;
use rustls_pki_types::{CertificateDer, TrustAnchor};
use serde::Serialize;
use sha1::Sha1;
use sha2::{Digest, Sha256, Sha384, Sha512};
use x509_parser::prelude::{ParsedExtension, X509Certificate};

use super::ber::{Tlv, ber_to_der, children, read_tlv};
use super::cms::{
    OID_MESSAGE_DIGEST, OID_RSA_ENCRYPTION, OID_SHA256, OID_SIGNED_DATA, OID_SIGNING_TIME,
};
use super::mime::{header_value, parse_media_type, split_entity, split_multipart, to_crlf};
use super::{Certificate, cert};

const OID_SHA1: &[u8] = &[0x2b, 0x0e, 3, 2, 0x1a];
const OID_SHA384: &[u8] = &[0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 2];
const OID_SHA512: &[u8] = &[0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 3];
const OID_EC_PUBLIC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1];
const OID_RSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 0x0a];
/// 前缀: sha*WithRSAEncryption
const OID_SIGNED_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1];
/// 前缀: ecdsa-with-*
const OID_SIGNED_EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 4];

/// 核对结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// 签名有效, 证书可信, 地址相符。
    Valid,
    /// 签名对不上: 签名后内容被改动 (只用于摘要或签名不符, 读不懂的格式算 unsupported)。
    Invalid,
    /// 签名对得上, 但证书链不可信 (或不能用于邮件)。
    Untrusted,
    /// 签名有效、证书可信, 但邮件没有唯一的发件人可比对。
    SenderUnknown,
    /// 签名有效, 但证书上没有发件地址。
    Address,
    /// 签名格式不支持 (不透明签名、RSA-PSS…)。
    Unsupported,
}

/// 一封签名邮件的核对结果, JSON 与 Go 的 `smime.Verification` 相同。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Verification {
    pub status: Status,
    /// 签名证书, 解析不出证书时为 null。
    pub signer: Option<Certificate>,
    /// 签名时间 (签名者自己声明的), 没有时为 Go 的零值时间。
    #[serde(serialize_with = "crate::go_time::serialize")]
    pub signed_at: Option<Timestamp>,
    /// 证书现在已过期。
    pub expired: bool,
    /// 给技术人员看的原因 (英文), 界面按 `status` 显示本地化文字。
    pub detail: String,
}

impl Verification {
    fn bad(status: Status, detail: impl Into<String>) -> Self {
        Self {
            status,
            signer: None,
            signed_at: None,
            expired: false,
            detail: detail.into(),
        }
    }

    fn with(mut self, status: Status, detail: impl Into<String>) -> Self {
        self.status = status;
        self.detail = detail.into();
        self
    }
}

/// 核对一封 RFC 5322 邮件的 S/MIME 签名。不是签名邮件时返回 `None`。
/// `roots` 为 `None` 时用系统信任的根证书 (Windows 上即 Outlook 用的那一套)。
pub fn verify_message(
    raw: &[u8],
    from: &str,
    now: Timestamp,
    roots: Option<&[TrustAnchor<'_>]>,
) -> Option<Verification> {
    let raw = to_crlf(raw);
    let (headers, body) = split_entity(&raw).ok()?;
    let (media_type, params) = parse_media_type(&header_value(&headers, "Content-Type"))?;
    let param = |k: &str| params.get(k).map(String::as_str).unwrap_or_default();
    match media_type.as_str() {
        "multipart/signed" => {
            let proto = param("protocol").to_ascii_lowercase();
            if proto != "application/pkcs7-signature" && proto != "application/x-pkcs7-signature" {
                return None;
            }
        }
        "application/pkcs7-mime" | "application/x-pkcs7-mime" => {
            if param("smime-type").eq_ignore_ascii_case("signed-data") {
                return Some(Verification::bad(Status::Unsupported, "opaque signed-data"));
            }
            return None; // 加密邮件不在这里处理
        }
        _ => return None,
    }

    let parts = match split_multipart(body, param("boundary")) {
        Ok(split) if split.parts.len() == 2 => split.parts,
        _ => {
            return Some(Verification::bad(
                Status::Unsupported,
                "malformed multipart/signed",
            ));
        }
    };
    let content = parts[0];
    let Ok((sh, sb)) = split_entity(parts[1]) else {
        return Some(Verification::bad(
            Status::Unsupported,
            "malformed signature part",
        ));
    };
    let sig_type = parse_media_type(&header_value(&sh, "Content-Type")).map(|(t, _)| t);
    // Outlook 在外层写 x-pkcs7-signature, 签名部分却是 pkcs7-signature; 两者是同一种格式。
    if !sig_type
        .as_deref()
        .is_some_and(|t| same_pkcs7_type(t, param("protocol")))
    {
        return Some(Verification::bad(
            Status::Unsupported,
            format!(
                "unexpected signature part type {}",
                sig_type.unwrap_or_default()
            ),
        ));
    }
    let mut der = sb.to_vec();
    if header_value(&sh, "Content-Transfer-Encoding").eq_ignore_ascii_case("base64") {
        let clean: Vec<u8> = sb
            .iter()
            .copied()
            .filter(|c| !matches!(c, b'\r' | b'\n' | b' ' | b'\t'))
            .collect();
        match STANDARD.decode(clean) {
            Ok(d) => der = d,
            Err(_) => {
                return Some(Verification::bad(
                    Status::Unsupported,
                    "signature is not base64",
                ));
            }
        }
    }
    // Outlook、Apple Mail 用不定长的 BER 编码; 不定长也可能只出现在里层, 所以每次都转。
    // 本来就是 DER 的原样返回; 转不了的交给 verify_detached 解析, 读不懂时同样是 unsupported。
    if let Some(d) = ber_to_der(&der) {
        der = d;
    }
    let roots = roots.unwrap_or_else(|| cert::system_anchors());
    Some(verify_detached(content, &der, from, now, roots))
}

/// application/pkcs7-signature 与旧名 application/x-pkcs7-signature 视为相同。
fn same_pkcs7_type(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.to_ascii_lowercase().replacen("/x-", "/", 1);
    norm(a) == norm(b)
}

struct SignerInfo<'a> {
    sid: Tlv<'a>,
    digest_alg: &'a [u8],
    signed_attrs: Option<Tlv<'a>>,
    sig_alg: &'a [u8],
    signature: &'a [u8],
}

struct SignedData<'a> {
    certs: Vec<&'a [u8]>,
    signers: Vec<SignerInfo<'a>>,
}

fn verify_detached(
    content: &[u8],
    der: &[u8],
    from: &str,
    now: Timestamp,
    roots: &[TrustAnchor<'_>],
) -> Verification {
    let sd = match parse_signed_data(der) {
        Ok(sd) => sd,
        Err(detail) => return Verification::bad(Status::Unsupported, detail),
    };
    let mut certs = Vec::with_capacity(sd.certs.len());
    for c in &sd.certs {
        match cert::parse(c) {
            Some(parsed) => certs.push(parsed),
            None => return Verification::bad(Status::Unsupported, "malformed certificates"),
        }
    }
    let Some(si) = sd.signers.into_iter().next() else {
        return Verification::bad(Status::Unsupported, "no signer");
    };
    let Some(index) = find_signer(&certs, &si.sid) else {
        return Verification::bad(Status::Unsupported, "signer certificate not included");
    };
    let (Some(signer), Some(&signer_der)) = (certs.get(index), sd.certs.get(index)) else {
        return Verification::bad(Status::Unsupported, "signer certificate not included");
    };
    let mut result = Verification {
        status: Status::Unsupported,
        signer: Some(cert::describe(signer, signer_der, now)),
        signed_at: None,
        expired: cert::expired(signer, now),
        detail: String::new(),
    };

    let Some(hash) = Hash::from_oid(si.digest_alg) else {
        return result.with(
            Status::Unsupported,
            format!("digest {}", oid_string(si.digest_alg)),
        );
    };
    let mut signed = content.to_vec();
    if let Some(attrs) = &si.signed_attrs {
        // 签名覆盖的是以 SET OF 标签编码的属性。
        signed = attrs.full.to_vec();
        if let Some(tag) = signed.first_mut() {
            *tag = 0x31;
        }
        let mut digest = None;
        let Some(list) = children(attrs.content) else {
            return result.with(Status::Unsupported, "malformed attributes");
        };
        for a in list {
            let fields = children(a.content);
            let Some([kind, values]) = fields.as_deref() else {
                return result.with(Status::Unsupported, "malformed attributes");
            };
            if a.tag != 0x30 || kind.tag != 6 || values.tag != 0x31 {
                return result.with(Status::Unsupported, "malformed attributes");
            }
            let first = read_tlv(values.content).map(|(v, _)| v);
            if kind.content == OID_MESSAGE_DIGEST {
                digest = first.filter(|v| v.tag == 4).map(|v| v.content);
            } else if kind.content == OID_SIGNING_TIME
                && let Some(at) = first.and_then(|v| parse_time(v.tag, v.content))
            {
                result.signed_at = Timestamp::from_second(at).ok();
            }
        }
        if digest != Some(hash.digest(content).as_slice()) {
            return result.with(
                Status::Invalid,
                "message digest does not match: content changed after signing",
            );
        }
    }
    let digest = hash.digest(&signed);
    let spki = signer.public_key();
    match check_signature(
        spki.raw,
        spki.algorithm.algorithm.as_bytes(),
        si.sig_alg,
        hash,
        &digest,
        si.signature,
    ) {
        SigCheck::Ok => {}
        SigCheck::Unsupported => {
            return result.with(Status::Unsupported, "unsupported signature algorithm");
        }
        SigCheck::Mismatch => return result.with(Status::Invalid, "signature does not match"),
    }

    let intermediates: Vec<CertificateDer<'_>> = sd
        .certs
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != index)
        .map(|(_, der)| CertificateDer::from(*der))
        .collect();
    if let Err(err) = cert::verify_chain(signer_der, &intermediates, now, roots) {
        return result.with(Status::Untrusted, err.to_string());
    }
    if from.trim().is_empty() {
        return result.with(Status::SenderUnknown, "no unambiguous sender");
    }
    if !cert::emails(signer)
        .iter()
        .any(|e| crate::gostrings::equal_fold(e, from))
    {
        return result.with(
            Status::Address,
            format!("certificate does not contain {from}"),
        );
    }
    result.with(Status::Valid, "")
}

/// ContentInfo { contentType signedData, [0] EXPLICIT SignedData }。
fn parse_signed_data(der: &[u8]) -> Result<SignedData<'_>, &'static str> {
    const NOT_CMS: &str = "not a CMS SignedData";
    const MALFORMED: &str = "malformed SignedData";
    let (info, _) = read_tlv(der).ok_or(NOT_CMS)?;
    if info.tag != 0x30 {
        return Err(NOT_CMS);
    }
    let parts = children(info.content).ok_or(NOT_CMS)?;
    let [kind, explicit, ..] = parts.as_slice() else {
        return Err(NOT_CMS);
    };
    if kind.tag != 6 || kind.content != OID_SIGNED_DATA || explicit.tag != 0xa0 {
        return Err(NOT_CMS);
    }
    let (sd, _) = read_tlv(explicit.content).ok_or(MALFORMED)?;
    if sd.tag != 0x30 {
        return Err(MALFORMED);
    }
    let fields = children(sd.content).ok_or(MALFORMED)?;
    // version, digestAlgorithms, encapContentInfo, [0] certificates?, [1] crls?, signerInfos
    let [version, _, _, optional @ .., signer_set] = fields.as_slice() else {
        return Err(MALFORMED);
    };
    if version.tag != 2 || signer_set.tag != 0x31 {
        return Err(MALFORMED);
    }
    let mut certs = Vec::new();
    match optional {
        [] | [Tlv { tag: 0xa1, .. }] => {}
        [first @ Tlv { tag: 0xa0, .. }]
        | [first @ Tlv { tag: 0xa0, .. }, Tlv { tag: 0xa1, .. }] => {
            let list = children(first.content).ok_or("malformed certificates")?;
            certs.extend(list.iter().map(|c| c.full));
        }
        _ => return Err(MALFORMED),
    }
    let signers = children(signer_set.content)
        .and_then(|list| list.iter().map(signer_info).collect::<Option<Vec<_>>>())
        .ok_or("malformed SignerInfo")?;
    Ok(SignedData { certs, signers })
}

fn signer_info<'a>(si: &Tlv<'a>) -> Option<SignerInfo<'a>> {
    if si.tag != 0x30 {
        return None;
    }
    let mut fields = children(si.content)?.into_iter();
    if fields.next()?.tag != 2 {
        return None;
    }
    let sid = fields.next()?;
    let digest_alg = algorithm(&fields.next()?)?;
    let mut next = fields.next()?;
    let mut signed_attrs = None;
    if next.tag == 0xa0 {
        signed_attrs = Some(next);
        next = fields.next()?;
    }
    let sig_alg = algorithm(&next)?;
    let signature = fields.next()?;
    if signature.tag != 4 {
        return None;
    }
    Some(SignerInfo {
        sid,
        digest_alg,
        signed_attrs,
        sig_alg,
        signature: signature.content,
    })
}

fn algorithm<'a>(tlv: &Tlv<'a>) -> Option<&'a [u8]> {
    if tlv.tag != 0x30 {
        return None;
    }
    let (oid, _) = read_tlv(tlv.content)?;
    (oid.tag == 6).then_some(oid.content)
}

fn find_signer(certs: &[X509Certificate<'_>], sid: &Tlv<'_>) -> Option<usize> {
    // [0] SubjectKeyIdentifier
    if sid.tag == 0x80 {
        return certs.iter().position(|c| {
            c.extensions().iter().any(|ext| {
                matches!(ext.parsed_extension(),
                    ParsedExtension::SubjectKeyIdentifier(id) if id.0 == sid.content)
            })
        });
    }
    if sid.tag != 0x30 {
        return None;
    }
    let parts = children(sid.content)?;
    let [issuer, serial] = parts.as_slice() else {
        return None;
    };
    if serial.tag != 2 {
        return None;
    }
    certs.iter().position(|c| {
        c.issuer().as_raw() == issuer.full
            && strip_sign(c.raw_serial()) == strip_sign(serial.content)
    })
}

/// 序列号按数值比较: 忽略多余的前导零字节。
fn strip_sign(mut serial: &[u8]) -> &[u8] {
    while let [0, next, ..] = serial {
        if next & 0x80 == 0 {
            break;
        }
        serial = &serial[1..];
    }
    serial
}

/// 摘要算法。旧客户端仍用 SHA-1 签名, 只用于核对, 不用于签名。
#[derive(Clone, Copy)]
enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    fn from_oid(oid: &[u8]) -> Option<Self> {
        Some(match oid {
            OID_SHA256 => Self::Sha256,
            OID_SHA1 => Self::Sha1,
            OID_SHA384 => Self::Sha384,
            OID_SHA512 => Self::Sha512,
            _ => return None,
        })
    }

    fn digest(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Sha1 => Sha1::digest(data).to_vec(),
            Self::Sha256 => Sha256::digest(data).to_vec(),
            Self::Sha384 => Sha384::digest(data).to_vec(),
            Self::Sha512 => Sha512::digest(data).to_vec(),
        }
    }
}

enum SigCheck {
    Ok,
    Mismatch,
    Unsupported,
}

fn check_signature(
    spki: &[u8],
    key_alg: &[u8],
    alg: &[u8],
    hash: Hash,
    digest: &[u8],
    sig: &[u8],
) -> SigCheck {
    let prefixed = |prefix: &[u8]| alg.len() > prefix.len() && alg.starts_with(prefix);
    let verdict = |ok: bool| if ok { SigCheck::Ok } else { SigCheck::Mismatch };
    if key_alg == OID_RSA_ENCRYPTION {
        if alg == OID_RSA_PSS || (alg != OID_RSA_ENCRYPTION && !prefixed(OID_SIGNED_RSA)) {
            return SigCheck::Unsupported;
        }
        let Ok(key) = rsa::PublicKey::from_public_key_der(spki) else {
            return SigCheck::Unsupported;
        };
        return verdict(
            match hash {
                Hash::Sha1 => key.pkcs1v15_verify_prehash::<Sha1>(digest, sig),
                Hash::Sha256 => key.pkcs1v15_verify_prehash::<Sha256>(digest, sig),
                Hash::Sha384 => key.pkcs1v15_verify_prehash::<Sha384>(digest, sig),
                Hash::Sha512 => key.pkcs1v15_verify_prehash::<Sha512>(digest, sig),
            }
            .is_ok(),
        );
    }
    if key_alg == OID_EC_PUBLIC {
        if alg != OID_EC_PUBLIC && !prefixed(OID_SIGNED_EC) {
            return SigCheck::Unsupported;
        }
        if let Ok(key) = p256::ecdsa::VerifyingKey::from_public_key_der(spki) {
            let Ok(sig) = p256::ecdsa::Signature::from_der(sig) else {
                return SigCheck::Mismatch;
            };
            return verdict(key.verify_prehash(&pad(digest, 32), &sig).is_ok());
        }
        if let Ok(key) = p384::ecdsa::VerifyingKey::from_public_key_der(spki) {
            let Ok(sig) = p384::ecdsa::Signature::from_der(sig) else {
                return SigCheck::Mismatch;
            };
            return verdict(key.verify_prehash(&pad(digest, 48), &sig).is_ok());
        }
    }
    SigCheck::Unsupported
}

/// 比曲线阶短的摘要按同一个整数左补零 (bits2int); 长的由 ecdsa 截断。
fn pad(digest: &[u8], size: usize) -> Vec<u8> {
    if digest.len() >= size {
        return digest.to_vec();
    }
    let mut out = vec![0; size - digest.len()];
    out.extend_from_slice(digest);
    out
}

/// UTCTime (0x17) 或 GeneralizedTime (0x18) 转成 Unix 秒。
fn parse_time(tag: u8, content: &[u8]) -> Option<i64> {
    let text = std::str::from_utf8(content).ok()?;
    let (digits, zone) = text.split_at(text.find(['Z', '+', '-'])?);
    let digits = digits.split_once('.').map_or(digits, |(whole, _)| whole);
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num = |s: &str| s.parse::<i8>().ok();
    let (year, rest) = match tag {
        0x17 => {
            let yy = i16::from(num(digits.get(..2)?)?);
            (
                if yy < 50 { 2000 + yy } else { 1900 + yy },
                digits.get(2..)?,
            )
        }
        0x18 => (digits.get(..4)?.parse::<i16>().ok()?, digits.get(4..)?),
        _ => return None,
    };
    if rest.len() != 8 && rest.len() != 10 {
        return None;
    }
    let field = |at: usize| rest.get(at..at + 2).and_then(num);
    let second = if rest.len() == 10 { field(8)? } else { 0 };
    let time =
        jiff::civil::DateTime::new(year, field(0)?, field(2)?, field(4)?, field(6)?, second, 0)
            .ok()?;
    let utc = jiff::tz::Offset::UTC.to_timestamp(time).ok()?.as_second();
    let offset = match zone {
        "Z" => 0,
        _ if zone.len() == 5 => {
            let minutes = i64::from(num(zone.get(1..3)?)?) * 60 + i64::from(num(zone.get(3..5)?)?);
            if zone.starts_with('-') {
                -minutes * 60
            } else {
                minutes * 60
            }
        }
        _ => return None,
    };
    Some(utc - offset)
}

fn oid_string(oid: &[u8]) -> String {
    let Some((&first, rest)) = oid.split_first() else {
        return String::new();
    };
    let mut arcs = vec![u64::from(first / 40), u64::from(first % 40)];
    let mut value = 0u64;
    for &byte in rest {
        value = value.saturating_mul(128) | u64::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            arcs.push(value);
            value = 0;
        }
    }
    arcs.iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smime::ber::{encode, tests::to_indefinite};
    use crate::smime::cms::sign_detached;
    use crate::smime::mime::sign_message;
    use crate::smime::testkit::{self, AFTER, BEFORE, Chain, Kind, NOW, SAMPLE};

    fn anchors(chain: &Chain) -> Vec<TrustAnchor<'static>> {
        let der = CertificateDer::from(chain.ca.clone());
        vec![
            webpki::anchor_from_trusted_cert(&der)
                .expect("anchor")
                .to_owned(),
        ]
    }

    fn signed(chain: &Chain) -> Vec<u8> {
        let key = chain.software_key();
        sign_message(SAMPLE, |c| sign_detached(c, &key, &chain.leaf, &[], NOW)).expect("sign")
    }

    fn verify(
        raw: &[u8],
        from: &str,
        now: Timestamp,
        roots: &[TrustAnchor<'_>],
    ) -> Option<Verification> {
        verify_message(raw, from, now, Some(roots))
    }

    fn status(raw: &[u8], from: &str, now: Timestamp, roots: &[TrustAnchor<'_>]) -> Option<Status> {
        verify(raw, from, now, roots).map(|v| v.status)
    }

    fn replace(hay: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
        let at = hay
            .windows(from.len())
            .position(|w| w == from)
            .expect("needle");
        [&hay[..at], to, &hay[at + from.len()..]].concat()
    }

    /// Go 的 TestVerifyMessage (另加 P-256 / P-384)。
    #[test]
    fn verify_message_statuses() {
        for kind in [Kind::Rsa, Kind::P256, Kind::P384] {
            let chain = testkit::chain(kind, "martin@example.cz");
            let roots = anchors(&chain);
            let msg = signed(&chain);

            let v = verify(&msg, "Martin@Example.cz", NOW, &roots).expect("signed");
            assert_eq!(v.status, Status::Valid, "{v:?}");
            let signer = v.signer.as_ref().expect("signer");
            assert_eq!(signer.subject, "Signer");
            assert!(v.signed_at.is_some());
            assert!(!v.expired);

            // 证书过期 / 还没生效。
            let expired = verify(&msg, "martin@example.cz", AFTER, &roots).expect("signed");
            assert_eq!(expired.status, Status::Untrusted);
            assert!(expired.expired);
            assert_eq!(
                expired.signer.as_ref().map(|s| s.problem.as_str()),
                Some("2402")
            );
            assert_eq!(
                status(&msg, "martin@example.cz", BEFORE, &roots),
                Some(Status::Untrusted)
            );
            assert_eq!(status(&msg, "", NOW, &roots), Some(Status::SenderUnknown));

            // 改动被签名部分的一个字母。
            let tampered = replace(&msg, b"<p>Ahoj</p>", b"<p>Ahoi</p>");
            assert_eq!(
                status(&tampered, "martin@example.cz", NOW, &roots),
                Some(Status::Invalid)
            );

            // 外层头 (主题) 不在签名范围内, 改了签名照样有效。
            let retitled = replace(
                &msg,
                "Subject: Zkouška".as_bytes(),
                "Subject: Jiný".as_bytes(),
            );
            assert_eq!(
                status(&retitled, "martin@example.cz", NOW, &roots),
                Some(Status::Valid)
            );

            assert_eq!(
                status(&msg, "martin@example.cz", NOW, &[]),
                Some(Status::Untrusted)
            );
            let other = verify(&msg, "jiny@example.cz", NOW, &roots).expect("signed");
            assert_eq!(other.status, Status::Address);
            assert_eq!(other.detail, "certificate does not contain jiny@example.cz");
            assert_eq!(verify(SAMPLE, "martin@example.cz", NOW, &roots), None);
        }
    }

    #[test]
    fn verification_json_matches_go() {
        let v = Verification::bad(Status::SenderUnknown, "x");
        let j = serde_json::to_value(&v).expect("json");
        assert_eq!(j["status"], "sender_unknown");
        assert!(j["signer"].is_null());
        assert_eq!(j["signedAt"], crate::go_time::ZERO);
        assert_eq!(j["expired"], false);
        assert_eq!(j["detail"], "x");
    }

    #[test]
    fn verify_rejects_server_certificate_chain() {
        let chain = testkit::chain_with(
            Kind::P256,
            "martin@example.cz",
            vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth],
            vec![rcgen::KeyUsagePurpose::DigitalSignature],
        );
        let content = b"Content-Type: text/plain\r\n\r\nahoj\r\n";
        let der =
            sign_detached(content, &chain.software_key(), &chain.leaf, &[], NOW).expect("sign");
        let v = verify_detached(content, &der, "martin@example.cz", NOW, &anchors(&chain));
        assert_eq!(v.status, Status::Untrusted, "{}", v.detail);
    }

    fn signature_span(msg: &[u8]) -> (usize, usize) {
        let marker = b"S/MIME Cryptographic Signature\r\n\r\n";
        let start = msg
            .windows(marker.len())
            .position(|w| w == marker)
            .expect("marker")
            + marker.len();
        let end = start
            + msg[start..]
                .windows(2)
                .position(|w| w == b"--")
                .expect("end");
        (start, end)
    }

    /// Go 的 TestBERToDERRoundTrip: 真实签名改写成不定长后能还原。
    #[test]
    fn ber_to_der_round_trip() {
        let chain = testkit::chain(Kind::Rsa, "martin@example.cz");
        let der =
            sign_detached(b"obsah", &chain.software_key(), &chain.leaf, &[], NOW).expect("sign");
        for levels in 0..=8 {
            let ber = to_indefinite(&der, levels);
            assert_eq!(
                ber_to_der(&ber).as_deref(),
                Some(der.as_slice()),
                "levels {levels}"
            );
        }
    }

    /// Go 的 TestVerifyOutlookStyle: 外层 protocol="application/x-pkcs7-signature",
    /// 签名部分 application/pkcs7-signature, BER 编码。
    #[test]
    fn verify_outlook_style() {
        let chain = testkit::chain(Kind::Rsa, "martin@example.cz");
        let roots = anchors(&chain);
        let msg = signed(&chain);
        let (start, end) = signature_span(&msg);
        let encoded: Vec<u8> = msg[start..end]
            .iter()
            .copied()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        let der = STANDARD.decode(encoded).expect("base64");
        let ber = format!("{}\r\n", STANDARD.encode(to_indefinite(&der, 4)));
        let out = [&msg[..start], ber.as_bytes(), &msg[end..]].concat();
        let out = replace(
            &out,
            b"protocol=\"application/pkcs7-signature\"",
            b"protocol=\"application/x-pkcs7-signature\"",
        );
        assert_eq!(
            status(&out, "martin@example.cz", NOW, &roots),
            Some(Status::Valid)
        );

        // 读不懂的签名不等于"内容被改动"。
        let broken = replace(&out, &ber.as_bytes()[..40], "A".repeat(40).as_bytes());
        assert_eq!(
            status(&broken, "martin@example.cz", NOW, &roots),
            Some(Status::Unsupported)
        );

        // 外层定长、只有里层不定长的写法也要能读。
        let (outer, _) = read_tlv(&der).expect("tlv");
        let inner = encode(&der[..1], &to_indefinite(outer.content, 4));
        assert!(
            inner != der && inner[1] != 0x80,
            "inner BER sample not built"
        );
        let mixed = [
            &msg[..start],
            format!("{}\r\n", STANDARD.encode(&inner)).as_bytes(),
            &msg[end..],
        ]
        .concat();
        assert_eq!(
            status(&mixed, "martin@example.cz", NOW, &roots),
            Some(Status::Valid)
        );
    }

    /// 不给根证书时读系统信任库: 测试根不在里面, 签名对得上但不可信。
    /// (只覆盖"读系统根证书并拿来核对"这条路径; 真实 CA 签发的证书链要靠 verify_real_message。)
    #[test]
    fn system_roots_do_not_trust_test_root() {
        let chain = testkit::chain(Kind::P256, "martin@example.cz");
        let msg = signed(&chain);
        let v = verify_message(&msg, "martin@example.cz", NOW, None).expect("signed");
        assert_eq!(v.status, Status::Untrusted, "{v:?}");
    }

    /// Go 的 TestSignedRequiresTwoParts。
    #[test]
    fn signed_requires_two_parts() {
        let raw = b"Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; boundary=test\r\n\r\n--test\r\none\r\n--test\r\ntwo\r\n--test\r\nthree\r\n--test--\r\n";
        let v = verify(raw, "", NOW, &[]).expect("signed");
        assert_eq!(v.status, Status::Unsupported);
        assert_eq!(v.detail, "malformed multipart/signed");
        assert!(v.signer.is_none());
        assert!(v.signed_at.is_none());
    }

    #[test]
    fn opaque_signed_data_is_unsupported() {
        let raw = b"Content-Type: application/pkcs7-mime; smime-type=signed-data; name=smime.p7m\r\n\r\nMIIB\r\n";
        let v = verify(raw, "", NOW, &[]).expect("signed");
        assert_eq!(
            (v.status, v.detail.as_str()),
            (Status::Unsupported, "opaque signed-data")
        );
        let encrypted =
            b"Content-Type: application/pkcs7-mime; smime-type=enveloped-data\r\n\r\nMIIB\r\n";
        assert_eq!(verify(encrypted, "", NOW, &[]), None);
    }

    #[test]
    fn unknown_signer_is_unsupported() {
        let chain = testkit::chain(Kind::P256, "martin@example.cz");
        let content = b"x";
        let der =
            sign_detached(content, &chain.software_key(), &chain.leaf, &[], NOW).expect("sign");
        // 去掉证书集合: 找不到签名者。
        let (outer, _) = read_tlv(&der).expect("tlv");
        let parts = children(outer.content).expect("parts");
        let (sd, _) = read_tlv(parts[1].content).expect("sd");
        let fields: Vec<&[u8]> = children(sd.content)
            .expect("fields")
            .iter()
            .filter(|f| f.tag != 0xa0)
            .map(|f| f.full)
            .collect();
        let sd = encode(&[0x30], &fields.concat());
        let info = encode(&[0x30], &[parts[0].full, &encode(&[0xa0], &sd)].concat());
        let v = verify_detached(content, &info, "", NOW, &[]);
        assert_eq!(
            (v.status, v.detail.as_str()),
            (Status::Unsupported, "signer certificate not included")
        );
        assert_eq!(
            verify_detached(content, b"\x30\x03\x02\x01\x01", "", NOW, &[]).status,
            Status::Unsupported
        );
    }

    #[test]
    fn parse_times() {
        let now = NOW.as_second();
        assert_eq!(parse_time(0x17, b"300101000000Z"), Some(now));
        assert_eq!(parse_time(0x17, b"3001010000Z"), Some(now));
        assert_eq!(parse_time(0x18, b"20300101010000+0100"), Some(now));
        assert_eq!(parse_time(0x18, b"20300101000000.5Z"), Some(now));
        assert_eq!(parse_time(0x17, b"garbage"), None);
        assert_eq!(oid_string(OID_SHA256), "2.16.840.1.101.3.4.2.1");
    }

    /// Go 的 TestVerifyRealMessage: 设置 CZLMAIL_SMIME_EML (与可选的 CZLMAIL_SMIME_FROM) 时,
    /// 用真实收到的邮件对系统根证书核对。
    #[test]
    fn verify_real_message() {
        let Ok(path) = std::env::var("CZLMAIL_SMIME_EML") else {
            return;
        };
        let raw = std::fs::read(path).expect("read eml");
        let from = std::env::var("CZLMAIL_SMIME_FROM").unwrap_or_default();
        let v = verify_message(&raw, &from, Timestamp::now(), None).expect("signed message");
        println!("{v:?}");
        assert_eq!(v.status, Status::Valid);
    }
}
