//! Legacy S/MIME signed attributes and selected certificate checks using
//! OpenSSL's RSA/ECDSA signer. SHA-1 is retained only as the old certificate
//! identifier; all signed payloads and attributes use SHA-256.
use crate::{native_smime_mime::{DetachedSigner,SignError},platform_keyring::DesktopKeyring};
use base64::{Engine,engine::general_purpose::STANDARD};
use openssl::{asn1::Asn1Time,hash::MessageDigest,nid::Nid,pkey::{Id,PKey,Private},
    rsa::Padding,sign::Signer,x509::X509};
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
pub struct SelectedSigner {key:PKey<Private>,leaf:X509,chain:Vec<Vec<u8>>,identity:String}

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
    let parsed=decode_imported(&record,&choice.thumbprint,address);
    record.fill(0);
    parsed
}
fn decode_imported(bytes:&[u8],thumbprint:&str,address:&str)->Result<SelectedSigner,SignError> {
    if bytes.len()>64<<10 {return Err(SignError::Limit);}
    let Imported{key,certs}=serde_json::from_slice(bytes).map_err(|_| SignError::Certificate)?;
    if certs.is_empty() || certs.len()>16 {return Err(SignError::Certificate);}
    let mut key=key.into_bytes();
    let decoded=STANDARD.decode(&key).map_err(|_| SignError::Certificate);
    key.fill(0);
    let mut key_der=decoded?;
    let parsed=PKey::private_key_from_pkcs8(&key_der).map_err(|_| SignError::Certificate);
    key_der.fill(0);
    let key=parsed?;
    let leaf_der=STANDARD.decode(&certs[0]).map_err(|_| SignError::Certificate)?;
    let leaf=X509::from_der(&leaf_der).map_err(|_| SignError::Certificate)?;
    check_certificate(&leaf,&leaf_der,&key,thumbprint,address)?;
    let mut chain=Vec::new();
    for data in &certs[1..] {
        let der=STANDARD.decode(data).map_err(|_| SignError::Certificate)?;
        let cert=X509::from_der(&der).map_err(|_| SignError::Certificate)?;
        let issuer=cert.issuer_name().to_der().map_err(|_| SignError::Certificate)?;
        let subject=cert.subject_name().to_der().map_err(|_| SignError::Certificate)?;
        if issuer!=subject {chain.push(der);}
    }
    Ok(SelectedSigner{key,leaf,chain,identity:address.to_owned()})
}
fn check_certificate(
    leaf:&X509,der:&[u8],key:&PKey<Private>,thumbprint:&str,address:&str,
)->Result<(),SignError> {
    if !matches!(key.id(),Id::RSA|Id::EC) {return Err(SignError::Certificate);}
    let public=leaf.public_key().map_err(|_| SignError::Certificate)?;
    if !public.public_eq(key) {return Err(SignError::Certificate);}
    let thumb=leaf.digest(MessageDigest::sha1()).map_err(|_| SignError::Certificate)?;
    if !hex(&thumb).eq_ignore_ascii_case(thumbprint) {return Err(SignError::WrongIdentity);}
    let (_,parsed)=X509Certificate::from_der(der).map_err(|_| SignError::Certificate)?;
    let usage=parsed.key_usage().map_err(|_| SignError::Certificate)?;
    if usage.is_some_and(|u| !u.value.digital_signature() && !u.value.non_repudiation()) {
        return Err(SignError::Certificate);
    }
    let extended=parsed.extended_key_usage().map_err(|_| SignError::Certificate)?;
    if extended.is_some_and(|u| !u.value.email_protection && !u.value.any) { return Err(SignError::Certificate); }
    let subject=leaf.subject_name().entries_by_nid(Nid::PKCS9_EMAILADDRESS).any(|entry|
        entry.data().as_utf8().ok().is_some_and(|value| address.eq_ignore_ascii_case(&value.to_string())));
    let alt=leaf.subject_alt_names().is_some_and(|answers| answers.iter().any(|name|
        name.email().is_some_and(|value| address.eq_ignore_ascii_case(value))));
    if !subject&&!alt {return Err(SignError::WrongIdentity);}
    check_valid(leaf)
}
fn check_valid(leaf:&X509)->Result<(),SignError> {
    use std::cmp::Ordering::{Less,Greater};
    let now=Asn1Time::from_unix(jiff::Timestamp::now().as_second()).map_err(|_| SignError::Certificate)?;
    if leaf.not_before().compare(&now).map_err(|_| SignError::Certificate)?==Greater
        || leaf.not_after().compare(&now).map_err(|_| SignError::Certificate)?==Less {
        return Err(SignError::Certificate);
    }
    Ok(())
}

impl SelectedSigner {
    pub fn identity(&self)->&str { &self.identity }
}
impl DetachedSigner for SelectedSigner {
    fn sign_detached(&mut self,canonical:&[u8])->Result<Vec<u8>,SignError> {
        check_valid(&self.leaf)?;
        let algorithm=match self.key.id() {
            Id::RSA=>sequence(&[oid(RSA),NULL.to_vec()]),
            Id::EC=>sequence(&[oid(ECDSA)]),
            _=>return Err(SignError::Certificate),
        };
        let sha=sequence(&[oid(SHA256),NULL.to_vec()]);
        let digest=Sha256::digest(canonical);
        let attr=set(vec![
            attribute(CONTENT_TYPE,oid(CMS_DATA)),
            attribute(MESSAGE_DIGEST,tlv(4,&digest)),
            attribute(SIGNING_TIME,time_der()),
        ]);
        let mut signer=Signer::new(MessageDigest::sha256(),&self.key).map_err(|_| SignError::Crypto)?;
        if self.key.id()==Id::RSA {signer.set_rsa_padding(Padding::PKCS1).map_err(|_| SignError::Crypto)?;}
        signer.update(&attr).map_err(|_| SignError::Crypto)?;
        let sig=signer.sign_to_vec().map_err(|_| SignError::Crypto)?;
        let serial=self.leaf.serial_number().to_bn().map_err(|_| SignError::Certificate)?;
        if serial.is_negative() {return Err(SignError::Certificate);}
        let serial=integer(serial.to_vec());
        let issuer=self.leaf.issuer_name().to_der().map_err(|_| SignError::Certificate)?;
        let signer_id=sequence(&[issuer,serial]);
        let mut context_attr=attr;
        context_attr[0]=0xa0;
        let info=sequence(&[ONE.to_vec(),signer_id,sha.clone(),context_attr,algorithm,tlv(4,&sig)]);
        let mut certs=self.chain.clone();
        certs.push(self.leaf.to_der().map_err(|_| SignError::Certificate)?);
        certs.sort();
        let certs=tlv(0xa0,&certs.concat());
        let signed=sequence(&[ONE.to_vec(),set(vec![sha]),sequence(&[oid(CMS_DATA)]),certs,set(vec![info])]);
        Ok(sequence(&[oid(CMS_SIGNED),tlv(0xa0,&signed)]))
    }
}
fn time_der()->Vec<u8> {
    let t=jiff::Timestamp::now().to_zoned(jiff::tz::TimeZone::UTC);
    let tail=format!("{:02}{:02}{:02}{:02}{:02}Z",t.month(),t.day(),t.hour(),t.minute(),t.second());
    if (1950..2050).contains(&t.year()) {tlv(0x17,format!("{:02}{tail}",t.year()%100).as_bytes())}
    else {tlv(0x18,format!("{:04}{tail}",t.year()).as_bytes())}
}
fn oid(bytes:&[u8])->Vec<u8> {tlv(6,bytes)}
fn integer(mut bytes:Vec<u8>)->Vec<u8> {
    if bytes.is_empty()||bytes.first().is_some_and(|w| w&128!=0) {bytes.insert(0,0);}
    tlv(2,&bytes)
}
fn attribute(typ:&[u8],value:Vec<u8>)->Vec<u8> {sequence(&[oid(typ),set(vec![value])])}
fn sequence(chunks:&[Vec<u8>])->Vec<u8> {tlv(0x30,&chunks.concat())}
fn set(mut chunks:Vec<Vec<u8>>)->Vec<u8> {chunks.sort();tlv(0x31,&chunks.concat())}
fn tlv(tag:u8,bytes:&[u8])->Vec<u8> {
    let mut encoded=vec![tag];
    let len=bytes.len();
    if len<128 {encoded.push(len as u8);}
    else {
        let be=len.to_be_bytes();
        let start=be.iter().position(|&b| b!=0).unwrap_or(be.len()-1);
        encoded.push(0x80|(be.len()-start) as u8);
        encoded.extend_from_slice(&be[start..]);
    }
    encoded.extend_from_slice(bytes);
    encoded
}
fn hex(input:&[u8])->String {
    const HEX:&[u8;16]=b"0123456789abcdef";
    let mut out=String::new();
    for &b in input {out.push(HEX[usize::from(b>>4)] as char);out.push(HEX[usize::from(b&15)] as char);}
    out
}
