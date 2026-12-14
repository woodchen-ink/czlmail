//! Legacy S/MIME signed attributes and selected certificate checks, signed
//! with pure Rust RSA (PKCS#1 v1.5) / ECDSA (P-256, P-384). SHA-1 is retained
//! only as the old certificate identifier; all signed payloads and
//! attributes use SHA-256. Port of `internal/smime/cms.go` + `imported.go`.
use crate::{native_smime_mime::{DetachedSigner,SignError},platform_keyring::DesktopKeyring};
use crate::native_smime_verify::{PROBLEM_ADDRESS,check_usable,thumbprint};
use base64::{Engine,engine::general_purpose::STANDARD};
use rsa::pkcs8::{DecodePrivateKey,DecodePublicKey};
use rusqlite::{Connection,OptionalExtension};
use serde::Deserialize;
use sha2::{Digest,Sha256};
use std::collections::BTreeMap;
use x509_parser::prelude::{FromDer,X509Certificate};

const CMS_DATA:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,7,1];
const CMS_SIGNED:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,7,2];
const CONTENT_TYPE:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,9,3];
const MESSAGE_DIGEST:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,9,4];
const SIGNING_TIME:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,9,5];
const SHA256:&[u8]=&[0x60,0x86,0x48,1,0x65,3,4,2,1];
const RSA:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,1,1];
const ECDSA:&[u8]=&[0x2a,0x86,0x48,0xce,0x3d,4,3,2];
const NULL:&[u8]=&[5,0];
const ONE:&[u8]=&[2,1,1];

#[derive(Deserialize)]
struct Choice {thumbprint:String}
#[derive(Deserialize)]
struct Imported {key:String,certs:Vec<String>}

enum SigningKey {
    Rsa(Box<rsa::PrivateKey>),
    P256(p256::ecdsa::SigningKey),
    P384(p384::ecdsa::SigningKey),
}
pub struct SelectedSigner {
    key:SigningKey,
    leaf:Vec<u8>,
    issuer:Vec<u8>,
    serial:Vec<u8>,
    not_before:i64,
    not_after:i64,
    chain:Vec<Vec<u8>>,
    identity:String,
}

pub fn from_saved_choice(
    db:&Connection,service:&str,address:&str,
)->Result<SelectedSigner,SignError> {
    if address.is_empty()||address.len()>320||!address.contains('@') {return Err(SignError::WrongIdentity);}
    let json:Option<String>=db.query_row(
        "SELECT value FROM app_settings WHERE key='smimeSigning'",[],|row| row.get(0),
    ).optional().map_err(|_| SignError::Certificate)?;
    let raw=json.ok_or(SignError::Certificate)?;
    if raw.len()>128<<10 { return Err(SignError::Limit); }
    let all:BTreeMap<String,Choice>=serde_json::from_str(&raw).map_err(|_| SignError::Certificate)?;
    let choice=all.get(&address.to_lowercase()).ok_or(SignError::Certificate)?;
    let mut record=DesktopKeyring.read_imported_signer(service,&choice.thumbprint).map_err(|_| SignError::Certificate)?
        .ok_or(SignError::Certificate)?;
    let parsed=decode_imported(&record,&choice.thumbprint,address,now());
    record.fill(0);
    parsed
}
fn now()->i64 {jiff::Timestamp::now().as_second()}

fn decode_imported(bytes:&[u8],thumbprint:&str,address:&str,now:i64)->Result<SelectedSigner,SignError> {
    if bytes.len()>64<<10 {return Err(SignError::Limit);}
    let Imported{key,certs}=serde_json::from_slice(bytes).map_err(|_| SignError::Certificate)?;
    if certs.is_empty() || certs.len()>16 {return Err(SignError::Certificate);}
    let mut key=key.into_bytes();
    let decoded=STANDARD.decode(&key).map_err(|_| SignError::Certificate);
    key.fill(0);
    let mut key_der=decoded?;
    let parsed=decode_key(&key_der);
    key_der.fill(0);
    let key=parsed.ok_or(SignError::Certificate)?;
    let leaf_der=STANDARD.decode(&certs[0]).map_err(|_| SignError::Certificate)?;
    let (rest,leaf)=X509Certificate::from_der(&leaf_der).map_err(|_| SignError::Certificate)?;
    if !rest.is_empty() {return Err(SignError::Certificate);}
    check_certificate(&leaf,&leaf_der,&key,thumbprint,address,now)?;
    let validity=leaf.validity();
    let (not_before,not_after)=(validity.not_before.timestamp(),validity.not_after.timestamp());
    let issuer=leaf.issuer().as_raw().to_vec();
    let serial=leaf.raw_serial().to_vec();
    let mut chain=Vec::new();
    for data in &certs[1..] {
        let der=STANDARD.decode(data).map_err(|_| SignError::Certificate)?;
        let (_,cert)=X509Certificate::from_der(&der).map_err(|_| SignError::Certificate)?;
        // Self-signed roots are not attached.
        if cert.issuer().as_raw()!=cert.subject().as_raw() {chain.push(der);}
    }
    Ok(SelectedSigner{key,leaf:leaf_der,issuer,serial,not_before,not_after,chain,identity:address.to_owned()})
}
fn decode_key(der:&[u8])->Option<SigningKey> {
    if let Ok(key)=rsa::PrivateKey::from_pkcs8_der(der) {return Some(SigningKey::Rsa(Box::new(key)));}
    if let Ok(key)=p256::SecretKey::from_pkcs8_der(der) {return Some(SigningKey::P256(key.into()));}
    if let Ok(key)=p384::SecretKey::from_pkcs8_der(der) {return Some(SigningKey::P384(key.into()));}
    None
}
fn check_certificate(
    leaf:&X509Certificate<'_>,der:&[u8],key:&SigningKey,thumb:&str,address:&str,now:i64,
)->Result<(),SignError> {
    let spki=leaf.public_key().raw;
    let matches=match key {
        SigningKey::Rsa(key)=>rsa::PublicKey::from_public_key_der(spki).is_ok_and(|public| public==key.to_public_key()),
        SigningKey::P256(key)=>p256::ecdsa::VerifyingKey::from_public_key_der(spki).is_ok_and(|public| &public==key.verifying_key()),
        SigningKey::P384(key)=>p384::ecdsa::VerifyingKey::from_public_key_der(spki).is_ok_and(|public| &public==key.verifying_key()),
    };
    if !matches {return Err(SignError::Certificate);}
    if !thumbprint(der).eq_ignore_ascii_case(thumb) {return Err(SignError::WrongIdentity);}
    match check_usable(leaf,address,now) {
        ""=>Ok(()),
        PROBLEM_ADDRESS=>Err(SignError::WrongIdentity),
        _=>Err(SignError::Certificate),
    }
}

impl SelectedSigner {
    pub fn identity(&self)->&str { &self.identity }

    fn check_valid(&self,now:i64)->Result<(),SignError> {
        if now<self.not_before||now>self.not_after {return Err(SignError::Certificate);}
        Ok(())
    }

    /// Detached CMS SignedData over `canonical`, signed at `signed_at`.
    fn sign_at(&self,canonical:&[u8],signed_at:i64)->Result<Vec<u8>,SignError> {
        use p256::ecdsa::signature::hazmat::PrehashSigner;
        let algorithm=match self.key {
            SigningKey::Rsa(_)=>sequence(&[oid(RSA),NULL.to_vec()]),
            SigningKey::P256(_)|SigningKey::P384(_)=>sequence(&[oid(ECDSA)]),
        };
        let sha=sequence(&[oid(SHA256),NULL.to_vec()]);
        let digest=Sha256::digest(canonical);
        let attr=set(vec![
            attribute(CONTENT_TYPE,oid(CMS_DATA)),
            attribute(MESSAGE_DIGEST,tlv(4,&digest)),
            attribute(SIGNING_TIME,time_der(signed_at)?),
        ]);
        // The signature covers the attributes as SET OF; SignerInfo carries
        // them as [0] IMPLICIT.
        let hash=Sha256::digest(&attr);
        let sig=match &self.key {
            SigningKey::Rsa(key)=>key.pkcs1v15_sign_prehash::<Sha256>(&hash).map_err(|_| SignError::Crypto)?,
            SigningKey::P256(key)=>{
                let sig:p256::ecdsa::Signature=key.sign_prehash(&hash).map_err(|_| SignError::Crypto)?;
                sig.to_der().as_bytes().to_vec()
            }
            SigningKey::P384(key)=>{
                let sig:p384::ecdsa::Signature=key.sign_prehash(&hash).map_err(|_| SignError::Crypto)?;
                sig.to_der().as_bytes().to_vec()
            }
        };
        if self.serial.first().is_some_and(|b| b&0x80!=0) {return Err(SignError::Certificate);}
        let signer_id=sequence(&[self.issuer.clone(),tlv(2,&self.serial)]);
        let mut context_attr=attr;
        context_attr[0]=0xa0;
        let info=sequence(&[ONE.to_vec(),signer_id,sha.clone(),context_attr,algorithm,tlv(4,&sig)]);
        let mut certs=self.chain.clone();
        certs.push(self.leaf.clone());
        certs.sort();
        let certs=tlv(0xa0,&certs.concat());
        let signed=sequence(&[ONE.to_vec(),set(vec![sha]),sequence(&[oid(CMS_DATA)]),certs,set(vec![info])]);
        Ok(sequence(&[oid(CMS_SIGNED),tlv(0xa0,&signed)]))
    }
}
impl DetachedSigner for SelectedSigner {
    fn sign_detached(&mut self,canonical:&[u8])->Result<Vec<u8>,SignError> {
        let now=now();
        self.check_valid(now)?;
        self.sign_at(canonical,now)
    }
}
/// UTCTime before 2050, GeneralizedTime from then on (RFC 5652 11.3).
fn time_der(at:i64)->Result<Vec<u8>,SignError> {
    let t=jiff::Timestamp::from_second(at).map_err(|_| SignError::Crypto)?.to_zoned_datetime(jiff::tz::TimeZone::UTC);
    let tail=format!("{:02}{:02}{:02}{:02}{:02}Z",t.month(),t.day(),t.hour(),t.minute(),t.second());
    Ok(if (1950..2050).contains(&t.year()) {tlv(0x17,format!("{:02}{tail}",t.year()%100).as_bytes())}
    else {tlv(0x18,format!("{:04}{tail}",t.year()).as_bytes())})
}
fn oid(bytes:&[u8])->Vec<u8> {tlv(6,bytes)}
fn attribute(typ:&[u8],value:Vec<u8>)->Vec<u8> {sequence(&[oid(typ),set(vec![value])])}
fn sequence(chunks:&[Vec<u8>])->Vec<u8> {tlv(0x30,&chunks.concat())}
/// SET OF sorted by encoding (X.690 11.6).
fn set(mut chunks:Vec<Vec<u8>>)->Vec<u8> {chunks.sort();tlv(0x31,&chunks.concat())}
fn tlv(tag:u8,bytes:&[u8])->Vec<u8> {crate::native_smime_ber::encode(&[tag],bytes)}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::native_smime_verify::testkit::{Chain,Kind,NOW,chain,chain_with,leaf_key};
    use rcgen::{ExtendedKeyUsagePurpose,KeyUsagePurpose};

    fn record(key:&[u8],certs:&[&[u8]])->Vec<u8> {
        let certs:Vec<String>=certs.iter().map(|c| STANDARD.encode(c)).collect();
        serde_json::to_vec(&serde_json::json!({"key":STANDARD.encode(key),"certs":certs})).unwrap_or_default()
    }
    impl SelectedSigner {
        pub(crate) fn for_test(key:&[u8],certs:&[&[u8]],address:&str)->Result<Self,SignError> {
            decode_imported(&record(key,certs),&thumbprint(certs[0]),address,NOW)
        }
    }
    /// Detached CMS signature of `content` with the chain's leaf.
    pub(crate) fn sign_raw(chain:&Chain,content:&[u8])->Vec<u8> {
        let key=decode_key(&chain.key).expect("key");
        let (_,leaf)=X509Certificate::from_der(&chain.leaf).expect("leaf");
        let signer=SelectedSigner{key,leaf:chain.leaf.clone(),issuer:leaf.issuer().as_raw().to_vec(),
            serial:leaf.raw_serial().to_vec(),not_before:0,not_after:i64::MAX,chain:vec![],identity:String::new()};
        signer.sign_at(content,NOW).expect("sign")
    }
    fn email(kind:Kind)->Chain {chain(kind,"Martin@Example.cz",vec![ExtendedKeyUsagePurpose::EmailProtection])}

    #[test]
    fn native_smime_cms_signs_rsa_and_ecdsa() {
        for kind in [Kind::Rsa,Kind::P256,Kind::P384] {
            let chain=email(kind);
            let mut signer=SelectedSigner::for_test(&chain.key,&[&chain.leaf,&chain.ca],"martin@example.cz")
                .expect("usable");
            assert_eq!(signer.identity(),"martin@example.cz");
            // The self-signed root is not attached.
            assert!(signer.chain.is_empty());
            let content=b"Content-Type: text/plain\r\n\r\nahoj\r\n";
            let der=signer.sign_detached(content).expect("sign");
            assert_eq!(der[0],0x30);
            assert_eq!(crate::native_smime_ber::ber_to_der(&der).as_deref(),Some(der.as_slice()),"signature is DER");
        }
    }

    #[test]
    fn native_smime_cms_signing_time_encoding() {
        assert_eq!(time_der(NOW).ok(),Some(tlv(0x17,b"300101000000Z")));
        assert_eq!(time_der(2_556_144_000).ok(),Some(tlv(0x18,b"20510101000000Z")));
    }

    #[test]
    fn native_smime_cms_rejects_foreign_key() {
        let chain=email(Kind::P256);
        let other=leaf_key(Kind::P256).serialize_der();
        assert!(matches!(SelectedSigner::for_test(&other,&[&chain.leaf],"martin@example.cz"),Err(SignError::Certificate)));
        let rsa=leaf_key(Kind::Rsa).serialize_der();
        assert!(matches!(SelectedSigner::for_test(&rsa,&[&chain.leaf],"martin@example.cz"),Err(SignError::Certificate)));
    }

    #[test]
    fn native_smime_cms_check_usable() {
        let chain=email(Kind::P256);
        let saved=record(&chain.key,&[&chain.leaf]);
        let thumb=thumbprint(&chain.leaf);
        assert!(decode_imported(&saved,&thumb.to_lowercase(),"martin@example.cz",NOW).is_ok());
        assert!(matches!(decode_imported(&saved,&thumb,"jiny@example.cz",NOW),Err(SignError::WrongIdentity)));
        assert!(matches!(decode_imported(&saved,&"0".repeat(40),"martin@example.cz",NOW),Err(SignError::WrongIdentity)));
        assert!(matches!(decode_imported(&saved,&thumb,"martin@example.cz",2_240_611_200),Err(SignError::Certificate)));

        let (_,leaf)=X509Certificate::from_der(&chain.leaf).expect("leaf");
        assert_eq!(check_usable(&leaf,"martin@example.cz",NOW),"");
        assert_eq!(check_usable(&leaf,"jiny@example.cz",NOW),PROBLEM_ADDRESS);
        assert_eq!(check_usable(&leaf,"",2_240_611_200),crate::native_smime_verify::PROBLEM_EXPIRED);
        assert_eq!(check_usable(&leaf,"",1_546_300_800),crate::native_smime_verify::PROBLEM_NOT_YET_VALID);

        let server=chain_with(Kind::P256,"martin@example.cz",vec![ExtendedKeyUsagePurpose::ServerAuth],
            vec![KeyUsagePurpose::DigitalSignature]);
        let (_,cert)=X509Certificate::from_der(&server.leaf).expect("leaf");
        assert_eq!(check_usable(&cert,"",NOW),crate::native_smime_verify::PROBLEM_USAGE);
        let server_record=record(&server.key,&[&server.leaf]);
        assert!(matches!(decode_imported(&server_record,&thumbprint(&server.leaf),"martin@example.cz",NOW),
            Err(SignError::Certificate)));

        let cert_sign=chain_with(Kind::P256,"martin@example.cz",vec![],vec![KeyUsagePurpose::KeyCertSign]);
        let (_,cert)=X509Certificate::from_der(&cert_sign.leaf).expect("leaf");
        assert_eq!(check_usable(&cert,"",NOW),crate::native_smime_verify::PROBLEM_USAGE);
    }
}
