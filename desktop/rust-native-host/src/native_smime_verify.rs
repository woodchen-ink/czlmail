//! Verification is native and offline: detached content and bundled
//! certificate only, then locally trusted system roots. No online lookups.
use crate::native_smime_mime::{self,MimeSignature};
use openssl::{hash::MessageDigest,nid::Nid,pkcs7::{Pkcs7,Pkcs7Flags},stack::Stack,
    x509::{X509,X509Ref,store::X509StoreBuilder}};
use serde_json::{Value,json};
use x509_parser::prelude::{FromDer,X509Certificate};

const UNKNOWN_TIME:&str="0001-01-01T00:00:00Z";
pub fn verify(raw:&[u8],from:Option<&str>)->Value {
    let parts=match native_smime_mime::signature_part(raw) {
        Ok(MimeSignature::Unsigned)=>return Value::Null,
        Ok(MimeSignature::Opaque)=>return outcome("unsupported","opaque signed-data",Value::Null,false),
        Ok(MimeSignature::Detached{content,der})=>(content,der),
        Err(_)=>return outcome("unsupported","malformed multipart/signed",Value::Null,false),
    };
    let (content,der)=parts;
    let Ok(parsed)=Pkcs7::from_der(&der) else {
        return outcome("unsupported","not a CMS SignedData",Value::Null,false);
    };
    let Ok(certs)=Stack::<X509>::new() else {return outcome("unsupported","certificate parsing failed",Value::Null,false);};
    let Ok(initial)=X509StoreBuilder::new() else {return outcome("untrusted","no system trust store",Value::Null,false);};
    let Ok(signers)=parsed.signers(&certs,Pkcs7Flags::empty()) else {
        return outcome("unsupported","signer certificate not included",Value::Null,false);
    };
    if signers.len()!=1 {return outcome("unsupported","unsupported signer count",Value::Null,false);}
    let Some(signer)=signers.get(0) else {return outcome("unsupported","no signer",Value::Null,false);};
    let (identity,expired)=signer_detail(signer);
    if parsed.verify(&certs,&initial.build(),Some(&content),None,Pkcs7Flags::BINARY|Pkcs7Flags::NOVERIFY).is_err() {
        return outcome("invalid","signed content does not match",identity,expired);
    }
    let trusted=if cfg!(target_os="linux") {
        X509StoreBuilder::new().ok().is_some_and(|mut system| {
            system.set_default_paths().is_ok() &&
                parsed.verify(&certs,&system.build(),Some(&content),None,Pkcs7Flags::BINARY).is_ok()
        })
    } else {
        // Do not claim macOS Keychain / Windows certificate-store trust by
        // silently substituting OpenSSL's non-platform trust directory.
        false
    };
    if !trusted {return outcome("untrusted","native certificate trust is not established",identity,expired);}
    let Some(from)=from.filter(|addr| !addr.is_empty()) else {
        return outcome("sender_unknown","no unambiguous sender",identity,expired);
    };
    if !emails(signer).iter().any(|mail|mail.eq_ignore_ascii_case(from)) {
        return outcome("address","certificate does not match sender",identity,expired);
    }
    outcome("valid","",identity,expired)
}
fn outcome(status:&str,detail:&str,signer:Value,expired:bool)->Value {
    // Signed-attributes signingTime extraction remains a separate
    // compatibility item: do not fabricate a trusted signing date.
    json!({"status":status,"signer":signer,"signedAt":UNKNOWN_TIME,"expired":expired,"detail":detail})
}
fn signer_detail(cert:&X509Ref)->(Value,bool) {
    let common=|name:&openssl::x509::X509NameRef| name.entries_by_nid(Nid::COMMONNAME).next()
        .and_then(|item| item.data().as_utf8().ok()).map(|value|value.to_string()).unwrap_or_default();
    let mut expiry=None;
    let mut begin=None;
    if let Ok(der)=cert.to_der() && let Ok((_,fmt))=X509Certificate::from_der(&der) {
        begin=Some(fmt.validity().not_before.timestamp());
        expiry=Some(fmt.validity().not_after.timestamp());
    }
    let expired=expiry.is_some_and(|value| value<jiff::Timestamp::now().as_second());
    let date=|value:Option<i64>| value.and_then(|n|jiff::Timestamp::from_second(n).ok())
        .map(|value|value.to_string()).unwrap_or_else(|| UNKNOWN_TIME.to_owned());
    let thumb=cert.digest(MessageDigest::sha1()).ok().map(|v| hex(&v)).unwrap_or_default();
    (json!({"thumbprint":thumb,"subject":common(cert.subject_name()),"issuer":common(cert.issuer_name()),
        "emails":emails(cert),"notBefore":date(begin),"notAfter":date(expiry),"problem":""}),expired)
}
fn emails(cert:&X509Ref)->Vec<String> {
    let mut all=Vec::new();
    if let Some(names)=cert.subject_alt_names() {
        for name in names.iter() {if let Some(value)=name.email(){all.push(value.to_owned());}}
    }
    for entry in cert.subject_name().entries_by_nid(Nid::PKCS9_EMAILADDRESS) {
        if let Ok(value)=entry.data().as_utf8() {all.push(value.to_string());}
    }
    all.sort_unstable();all.dedup();all
}
fn hex(bytes:&[u8])->String {
    const HEX:&[u8;16]=b"0123456789abcdef";
    let mut out=String::new();
    for &b in bytes {out.push(HEX[usize::from(b>>4)] as char);out.push(HEX[usize::from(b&15)] as char);}
    out
}
