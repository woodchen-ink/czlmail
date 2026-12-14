//! Verification is native and offline: detached content and bundled
//! certificates only, then locally trusted system roots. No online lookups.
//! Pure Rust port of the legacy `internal/smime/verify.go`: `invalid` only
//! means the digest or signature does not match; formats we cannot read
//! (broken MIME / CMS, missing signer certificate, unknown algorithms) are
//! `unsupported`.
use crate::native_smime_ber::{Tlv,ber_to_der,children,read_tlv};
use crate::native_smime_mime::{self,MimeSignature};
use rustls_pki_types::{CertificateDer,TrustAnchor,UnixTime};
use serde_json::{Value,json};
use sha1::Sha1;
use sha2::{Digest,Sha256,Sha384,Sha512};
use std::sync::OnceLock;
use x509_parser::prelude::{FromDer,GeneralName,ParsedExtension,X509Certificate,X509Name};

const UNKNOWN_TIME:&str="0001-01-01T00:00:00Z";

const OID_SIGNED_DATA:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,7,2];
const OID_MESSAGE_DIGEST:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,9,4];
const OID_SIGNING_TIME:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,9,5];
const OID_SHA1:&[u8]=&[0x2b,0x0e,3,2,0x1a];
const OID_SHA256:&[u8]=&[0x60,0x86,0x48,1,0x65,3,4,2,1];
const OID_SHA384:&[u8]=&[0x60,0x86,0x48,1,0x65,3,4,2,2];
const OID_SHA512:&[u8]=&[0x60,0x86,0x48,1,0x65,3,4,2,3];
const OID_RSA:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,1,1];
const OID_RSA_PSS:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,1,0x0a];
/// Prefix of sha*WithRSAEncryption.
const OID_SIGNED_RSA:&[u8]=&[0x2a,0x86,0x48,0x86,0xf7,0x0d,1,1];
const OID_EC_PUBLIC:&[u8]=&[0x2a,0x86,0x48,0xce,0x3d,2,1];
/// Prefix of ecdsa-with-*.
const OID_SIGNED_EC:&[u8]=&[0x2a,0x86,0x48,0xce,0x3d,4];
const OID_EMAIL_PROTECTION:&[u8]=&[0x2b,6,1,5,5,7,3,4];

// Certificate problem codes, matching the frontend ERROR_MESSAGES.
pub(crate) const PROBLEM_NOT_YET_VALID:&str="2401";
pub(crate) const PROBLEM_EXPIRED:&str="2402";
pub(crate) const PROBLEM_USAGE:&str="2403";
pub(crate) const PROBLEM_ADDRESS:&str="2404";

pub fn verify(raw:&[u8],from:Option<&str>)->Value {
    verify_at(raw,from,jiff::Timestamp::now().as_second(),system_anchors())
}

/// Trust anchors from the platform store (Windows certificate store, macOS
/// Keychain, CA bundle files elsewhere). Loaded once; an empty list makes
/// every signature `untrusted` rather than failing.
fn system_anchors()->&'static [TrustAnchor<'static>] {
    static ANCHORS:OnceLock<Vec<TrustAnchor<'static>>>=OnceLock::new();
    ANCHORS.get_or_init(|| {
        rustls_native_certs::load_native_certs().certs.iter()
            .filter_map(|cert| webpki::anchor_from_trusted_cert(cert).ok().map(|a| a.to_owned()))
            .collect()
    })
}

pub(crate) fn verify_at(raw:&[u8],from:Option<&str>,now:i64,anchors:&[TrustAnchor<'_>])->Value {
    let (content,der)=match native_smime_mime::signature_part(raw) {
        Ok(MimeSignature::Unsigned)=>return Value::Null,
        Ok(MimeSignature::Opaque)=>return Verification::bad("unsupported","opaque signed-data").json(),
        Ok(MimeSignature::Detached{content,der})=>(content,der),
        Err(_)=>return Verification::bad("unsupported","malformed multipart/signed").json(),
    };
    // Indefinite lengths may appear only in inner layers, so always convert.
    // DER comes back unchanged; anything unconvertible is left for the
    // parser below, which reports it as unsupported as well.
    let der=ber_to_der(&der).unwrap_or(der);
    verify_detached(&content,&der,from.unwrap_or(""),now,anchors).json()
}

struct Verification {status:&'static str,signer:Option<Value>,signed_at:Option<i64>,expired:bool,detail:String}
impl Verification {
    fn bad(status:&'static str,detail:&str)->Self {
        Self{status,signer:None,signed_at:None,expired:false,detail:detail.to_owned()}
    }
    fn with(mut self,status:&'static str,detail:impl Into<String>)->Self {
        self.status=status;
        self.detail=detail.into();
        self
    }
    fn json(self)->Value {
        json!({"status":self.status,"signer":self.signer,"signedAt":date(self.signed_at),
            "expired":self.expired,"detail":self.detail})
    }
}

struct SignerInfo<'a> {sid:Tlv<'a>,digest_alg:&'a [u8],signed_attrs:Option<Tlv<'a>>,sig_alg:&'a [u8],signature:&'a [u8]}
enum Parsed<'a> {Bad(&'static str),Ok {certs:Vec<&'a [u8]>,signers:Vec<SignerInfo<'a>>}}

fn verify_detached(content:&[u8],der:&[u8],from:&str,now:i64,anchors:&[TrustAnchor<'_>])->Verification {
    let (certs,signers)=match parse_signed_data(der) {
        Parsed::Bad(detail)=>return Verification::bad("unsupported",detail),
        Parsed::Ok{certs,signers}=>(certs,signers),
    };
    let mut parsed=Vec::with_capacity(certs.len());
    for cert in &certs {
        match X509Certificate::from_der(cert) {
            Ok((rest,cert)) if rest.is_empty()=>parsed.push(cert),
            _=>return Verification::bad("unsupported","malformed certificates"),
        }
    }
    let Some(si)=signers.into_iter().next() else {return Verification::bad("unsupported","no signer");};
    let Some(index)=find_signer(&parsed,&si.sid) else {
        return Verification::bad("unsupported","signer certificate not included");
    };
    let signer=&parsed[index];
    let mut result=Verification{status:"",signer:Some(describe(signer,certs[index],now)),signed_at:None,
        expired:now>signer.validity().not_after.timestamp(),detail:String::new()};

    let Some(hash)=Hash::from_oid(si.digest_alg) else {
        return result.with("unsupported",format!("digest {}",oid_string(si.digest_alg)));
    };
    let mut signed=content.to_vec();
    if let Some(attrs)=&si.signed_attrs {
        // The signature covers the attributes encoded with the SET OF tag.
        signed=attrs.full.to_vec();
        signed[0]=0x31;
        let Some(list)=children(attrs.content) else {return result.with("unsupported","malformed attributes");};
        let mut digest=None;
        for attr in list {
            let Some(fields)=children(attr.content) else {return result.with("unsupported","malformed attributes");};
            let [kind,values]=fields.as_slice() else {return result.with("unsupported","malformed attributes");};
            if attr.tag!=0x30||kind.tag!=6||values.tag!=0x31 {return result.with("unsupported","malformed attributes");}
            let first=read_tlv(values.content).map(|(value,_)| value);
            if kind.content==OID_MESSAGE_DIGEST {
                digest=first.filter(|value| value.tag==4).map(|value| value.content);
            } else if kind.content==OID_SIGNING_TIME
                && let Some(at)=first.and_then(|value| parse_time(value.tag,value.content)) {
                result.signed_at=Some(at);
            }
        }
        if digest!=Some(hash.digest(content).as_slice()) {
            return result.with("invalid","message digest does not match: content changed after signing");
        }
    }
    let digest=hash.digest(&signed);
    let spki=signer.public_key();
    match check_signature(spki.raw,spki.algorithm.algorithm.as_bytes(),si.sig_alg,hash,&digest,si.signature) {
        SigCheck::Ok=>(),
        SigCheck::Unsupported=>return result.with("unsupported","unsupported signature algorithm"),
        SigCheck::Mismatch=>return result.with("invalid","signature does not match"),
    }

    let intermediates:Vec<CertificateDer<'_>>=certs.iter().enumerate().filter(|(i,_)| *i!=index)
        .map(|(_,der)| CertificateDer::from(*der)).collect();
    if let Err(err)=trusted(certs[index],&intermediates,now,anchors) {
        return result.with("untrusted",err);
    }
    if from.trim().is_empty() {
        return result.with("sender_unknown","no unambiguous sender");
    }
    if !emails(signer).iter().any(|mail| mail.eq_ignore_ascii_case(from)) {
        return result.with("address",format!("certificate does not contain {from}"));
    }
    result.with("valid","")
}

/// ContentInfo { contentType signedData, [0] EXPLICIT SignedData }.
fn parse_signed_data(der:&[u8])->Parsed<'_> {
    const NOT_CMS:Parsed<'static>=Parsed::Bad("not a CMS SignedData");
    let Some((info,_))=read_tlv(der) else {return NOT_CMS;};
    let Some(parts)=children(info.content).filter(|_| info.tag==0x30) else {return NOT_CMS;};
    let [kind,explicit,..]=parts.as_slice() else {return NOT_CMS;};
    if kind.tag!=6||kind.content!=OID_SIGNED_DATA||explicit.tag!=0xa0 {return NOT_CMS;}
    let malformed=Parsed::Bad("malformed SignedData");
    let Some((sd,_))=read_tlv(explicit.content) else {return malformed;};
    let Some(fields)=children(sd.content).filter(|_| sd.tag==0x30) else {return malformed;};
    // version, digestAlgorithms, encapContentInfo, [0] certificates?, [1] crls?, signerInfos
    let [version,_,_,optional@..,signer_set]=fields.as_slice() else {return malformed;};
    if version.tag!=2||signer_set.tag!=0x31 {return malformed;}
    let mut certs=Vec::new();
    match optional {
        []|[Tlv{tag:0xa1,..}]=>(),
        [first@Tlv{tag:0xa0,..}]|[first@Tlv{tag:0xa0,..},Tlv{tag:0xa1,..}]=>match children(first.content) {
            Some(list)=>certs.extend(list.iter().map(|cert| cert.full)),
            None=>return Parsed::Bad("malformed certificates"),
        },
        _=>return malformed,
    }
    let signers=children(signer_set.content)
        .and_then(|list| list.iter().map(signer_info).collect::<Option<Vec<_>>>());
    match signers {
        Some(signers)=>Parsed::Ok{certs,signers},
        None=>Parsed::Bad("malformed SignerInfo"),
    }
}

fn signer_info<'a>(si:&Tlv<'a>)->Option<SignerInfo<'a>> {
    if si.tag!=0x30 {return None;}
    let mut fields=children(si.content)?.into_iter();
    if fields.next()?.tag!=2 {return None;}
    let sid=fields.next()?;
    let digest_alg=algorithm(&fields.next()?)?;
    let mut next=fields.next()?;
    let mut signed_attrs=None;
    if next.tag==0xa0 {signed_attrs=Some(next);next=fields.next()?;}
    let sig_alg=algorithm(&next)?;
    let signature=fields.next()?;
    if signature.tag!=4 {return None;}
    Some(SignerInfo{sid,digest_alg,signed_attrs,sig_alg,signature:signature.content})
}
fn algorithm<'a>(tlv:&Tlv<'a>)->Option<&'a [u8]> {
    if tlv.tag!=0x30 {return None;}
    let (oid,_)=read_tlv(tlv.content)?;
    (oid.tag==6).then_some(oid.content)
}

fn find_signer(certs:&[X509Certificate<'_>],sid:&Tlv<'_>)->Option<usize> {
    if sid.tag==0x80 {
        return certs.iter().position(|cert| cert.extensions().iter().any(|ext| matches!(
            ext.parsed_extension(),ParsedExtension::SubjectKeyIdentifier(id) if id.0==sid.content)));
    }
    if sid.tag!=0x30 {return None;}
    let parts=children(sid.content)?;
    let [issuer,serial]=parts.as_slice() else {return None;};
    if serial.tag!=2 {return None;}
    certs.iter().position(|cert| cert.issuer().as_raw()==issuer.full&&
        strip_sign(cert.raw_serial())==strip_sign(serial.content))
}
/// Serial numbers compare by value: ignore a redundant leading zero byte.
fn strip_sign(mut serial:&[u8])->&[u8] {
    while serial.len()>1&&serial[0]==0&&serial[1]&0x80!=0 {serial=&serial[1..];}
    serial
}

#[derive(Clone,Copy)]
enum Hash {Sha1,Sha256,Sha384,Sha512}
impl Hash {
    fn from_oid(oid:&[u8])->Option<Self> {
        Some(match oid {
            OID_SHA256=>Self::Sha256,
            OID_SHA1=>Self::Sha1,
            OID_SHA384=>Self::Sha384,
            OID_SHA512=>Self::Sha512,
            _=>return None,
        })
    }
    fn digest(self,data:&[u8])->Vec<u8> {
        match self {
            Self::Sha1=>Sha1::digest(data).to_vec(),
            Self::Sha256=>Sha256::digest(data).to_vec(),
            Self::Sha384=>Sha384::digest(data).to_vec(),
            Self::Sha512=>Sha512::digest(data).to_vec(),
        }
    }
}

enum SigCheck {Ok,Mismatch,Unsupported}
fn check_signature(spki:&[u8],key_alg:&[u8],alg:&[u8],hash:Hash,digest:&[u8],sig:&[u8])->SigCheck {
    use p256::ecdsa::signature::hazmat::PrehashVerifier;
    use rsa::pkcs8::DecodePublicKey;
    let prefixed=|prefix:&[u8]| alg.len()>prefix.len()&&alg.starts_with(prefix);
    let verdict=|ok:bool| if ok {SigCheck::Ok} else {SigCheck::Mismatch};
    if key_alg==OID_RSA {
        if alg==OID_RSA_PSS||(alg!=OID_RSA&&!prefixed(OID_SIGNED_RSA)) {return SigCheck::Unsupported;}
        let Ok(key)=rsa::PublicKey::from_public_key_der(spki) else {return SigCheck::Unsupported;};
        return verdict(match hash {
            Hash::Sha1=>key.pkcs1v15_verify_prehash::<Sha1>(digest,sig),
            Hash::Sha256=>key.pkcs1v15_verify_prehash::<Sha256>(digest,sig),
            Hash::Sha384=>key.pkcs1v15_verify_prehash::<Sha384>(digest,sig),
            Hash::Sha512=>key.pkcs1v15_verify_prehash::<Sha512>(digest,sig),
        }.is_ok());
    }
    if key_alg==OID_EC_PUBLIC {
        if alg!=OID_EC_PUBLIC&&!prefixed(OID_SIGNED_EC) {return SigCheck::Unsupported;}
        if let Ok(key)=p256::ecdsa::VerifyingKey::from_public_key_der(spki) {
            let Ok(sig)=p256::ecdsa::Signature::from_der(sig) else {return SigCheck::Mismatch;};
            return verdict(key.verify_prehash(&pad(digest,32),&sig).is_ok());
        }
        if let Ok(key)=p384::ecdsa::VerifyingKey::from_public_key_der(spki) {
            let Ok(sig)=p384::ecdsa::Signature::from_der(sig) else {return SigCheck::Mismatch;};
            return verdict(key.verify_prehash(&pad(digest,48),&sig).is_ok());
        }
    }
    SigCheck::Unsupported
}
/// A hash shorter than the curve order is the same integer left-padded with
/// zeros (bits2int); longer ones are truncated by the ecdsa crate.
fn pad(digest:&[u8],size:usize)->Vec<u8> {
    if digest.len()>=size {return digest.to_vec();}
    let mut out=vec![0;size-digest.len()];
    out.extend_from_slice(digest);
    out
}

fn trusted(leaf:&[u8],intermediates:&[CertificateDer<'_>],now:i64,anchors:&[TrustAnchor<'_>])->Result<(),String> {
    let leaf=CertificateDer::from(leaf);
    let cert=webpki::EndEntityCert::try_from(&leaf).map_err(|err| err.to_string())?;
    let time=UnixTime::since_unix_epoch(std::time::Duration::from_secs(u64::try_from(now).unwrap_or(0)));
    cert.verify_for_usage(webpki::ALL_VERIFICATION_ALGS,anchors,intermediates,time,
        webpki::KeyUsage::required_if_present(OID_EMAIL_PROTECTION),None,None)
        .map(|_| ()).map_err(|err| err.to_string())
}

/// Certificate entry for the UI, same fields as the legacy `Certificate`.
pub(crate) fn describe(cert:&X509Certificate<'_>,der:&[u8],now:i64)->Value {
    let validity=cert.validity();
    json!({"thumbprint":thumbprint(der),"subject":display_name(cert.subject()),"issuer":display_name(cert.issuer()),
        "emails":emails(cert),"notBefore":date(Some(validity.not_before.timestamp())),
        "notAfter":date(Some(validity.not_after.timestamp())),"problem":check_usable(cert,"",now)})
}

/// Upper-case hex SHA-1 of the DER, as shown by Windows certificate manager.
pub(crate) fn thumbprint(der:&[u8])->String {
    const HEX:&[u8;16]=b"0123456789ABCDEF";
    let mut out=String::with_capacity(40);
    for &b in Sha1::digest(der).iter() {out.push(HEX[usize::from(b>>4)] as char);out.push(HEX[usize::from(b&15)] as char);}
    out
}

fn display_name(name:&X509Name<'_>)->String {
    if let Some(cn)=name.iter_common_name().find_map(|a| a.as_str().ok()).filter(|s| !s.is_empty()) {
        return cn.to_owned();
    }
    name.iter_organization().filter_map(|a| a.as_str().ok()).collect::<Vec<_>>().join(", ")
}

/// Mail addresses on the certificate: SAN rfc822Name, falling back to the
/// subject's emailAddress when the SAN has none.
pub(crate) fn emails(cert:&X509Certificate<'_>)->Vec<String> {
    fn add(out:&mut Vec<String>,value:&str) {
        let value=value.trim();
        if !value.is_empty()&&!out.iter().any(|seen| seen.eq_ignore_ascii_case(value)) {out.push(value.to_owned());}
    }
    let mut out:Vec<String>=Vec::new();
    if let Ok(Some(san))=cert.subject_alternative_name() {
        for name in &san.value.general_names {
            if let GeneralName::RFC822Name(value)=name {add(&mut out,value);}
        }
    }
    if out.is_empty() {
        for attr in cert.subject().iter_email() {
            if let Ok(value)=attr.as_str() {add(&mut out,value);}
        }
    }
    out
}

/// Whether the certificate can sign for `from` right now; returns a problem
/// code, empty when usable. An empty `from` skips the address check.
pub(crate) fn check_usable(cert:&X509Certificate<'_>,from:&str,now:i64)->&'static str {
    let validity=cert.validity();
    if now<validity.not_before.timestamp() {return PROBLEM_NOT_YET_VALID;}
    if now>validity.not_after.timestamp() {return PROBLEM_EXPIRED;}
    match cert.key_usage() {
        Ok(Some(usage)) if usage.value.flags!=0&&!usage.value.digital_signature()&&!usage.value.non_repudiation()=>
            return PROBLEM_USAGE,
        Err(_)=>return PROBLEM_USAGE,
        _=>(),
    }
    match cert.extended_key_usage() {
        Ok(Some(usage)) if !usage.value.email_protection&&!usage.value.any=>return PROBLEM_USAGE,
        Err(_)=>return PROBLEM_USAGE,
        _=>(),
    }
    if !from.is_empty()&&!emails(cert).iter().any(|mail| mail.eq_ignore_ascii_case(from)) {return PROBLEM_ADDRESS;}
    ""
}

fn date(value:Option<i64>)->String {
    value.and_then(|n| jiff::Timestamp::from_second(n).ok()).map(|t| t.to_string())
        .unwrap_or_else(|| UNKNOWN_TIME.to_owned())
}

/// UTCTime (0x17) or GeneralizedTime (0x18) to Unix seconds.
fn parse_time(tag:u8,content:&[u8])->Option<i64> {
    let text=std::str::from_utf8(content).ok()?;
    let (digits,zone)=text.split_at(text.find(['Z','+','-'])?);
    let digits=digits.split_once('.').map_or(digits,|(whole,_)| whole);
    if !digits.bytes().all(|b| b.is_ascii_digit()) {return None;}
    let num=|s:&str| s.parse::<i8>().ok();
    let (year,rest)=match tag {
        0x17=>{
            let yy=i16::from(num(digits.get(..2)?)?);
            (if yy<50 {2000+yy} else {1900+yy},&digits[2..])
        }
        0x18=>(digits.get(..4)?.parse::<i16>().ok()?,&digits[4..]),
        _=>return None,
    };
    if rest.len()!=8&&rest.len()!=10 {return None;}
    let field=|at:usize| rest.get(at..at+2).and_then(num);
    let second=if rest.len()==10 {field(8)?} else {0};
    let time=jiff::civil::DateTime::new(year,field(0)?,field(2)?,field(4)?,field(6)?,second,0).ok()?;
    let utc=time.to_zoned_datetime(jiff::tz::TimeZone::UTC).ok()?.timestamp().as_second();
    let offset=match zone {
        "Z"=>0,
        _ if zone.len()==5=>{
            let minutes=i64::from(num(zone.get(1..3)?)?)*60+i64::from(num(zone.get(3..5)?)?);
            if zone.starts_with('-') {-minutes*60} else {minutes*60}
        }
        _=>return None,
    };
    Some(utc-offset)
}

fn oid_string(oid:&[u8])->String {
    let Some((&first,rest))=oid.split_first() else {return String::new();};
    let mut arcs=vec![u64::from(first/40),u64::from(first%40)];
    let mut value=0u64;
    for &byte in rest {
        value=value.saturating_mul(128)|u64::from(byte&0x7f);
        if byte&0x80==0 {arcs.push(value);value=0;}
    }
    arcs.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
}

#[cfg(test)]
pub(crate) mod testkit {
    use rcgen::{BasicConstraints,CertificateParams,DnType,ExtendedKeyUsagePurpose,IsCa,Issuer,KeyPair,
        KeyUsagePurpose,SanType,SerialNumber,date_time_ymd};
    use std::sync::OnceLock;

    #[derive(Clone,Copy)]
    pub(crate) enum Kind {Rsa,P256,P384}
    pub(crate) struct Chain {pub ca:Vec<u8>,pub leaf:Vec<u8>,pub key:Vec<u8>}
    /// 2030-01-01; generated certificates are valid 2020..2040.
    pub(crate) const NOW:i64=1_893_456_000;
    /// 2041-01-01
    pub(crate) const AFTER:i64=2_240_611_200;
    /// 2019-01-01
    pub(crate) const BEFORE:i64=1_546_300_800;

    fn rsa_pkcs8()->Vec<u8> {
        static KEY:OnceLock<Vec<u8>>=OnceLock::new();
        KEY.get_or_init(|| {
            use rsa::pkcs8::EncodePrivateKey;
            let key=rsa::PrivateKey::new(&mut getrandom::SysRng,2048).expect("rsa key");
            key.to_pkcs8_der().expect("pkcs8").as_bytes().to_vec()
        }).clone()
    }
    pub(crate) fn leaf_key(kind:Kind)->KeyPair {
        match kind {
            Kind::Rsa=>KeyPair::try_from(rsa_pkcs8()).expect("rsa keypair"),
            Kind::P256=>KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("p256"),
            Kind::P384=>KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).expect("p384"),
        }
    }
    pub(crate) fn chain(kind:Kind,email:&str,eku:Vec<ExtendedKeyUsagePurpose>)->Chain {
        chain_with(kind,email,eku,vec![KeyUsagePurpose::DigitalSignature])
    }
    pub(crate) fn chain_with(kind:Kind,email:&str,eku:Vec<ExtendedKeyUsagePurpose>,usage:Vec<KeyUsagePurpose>)->Chain {
        let ca_key=KeyPair::generate().expect("ca key");
        let mut ca=CertificateParams::new(Vec::<String>::new()).expect("params");
        ca.distinguished_name.push(DnType::CommonName,"Test Root");
        ca.is_ca=IsCa::Ca(BasicConstraints::Unconstrained);
        ca.key_usages=vec![KeyUsagePurpose::KeyCertSign];
        ca.not_before=date_time_ymd(2020,1,1);
        ca.not_after=date_time_ymd(2040,1,1);
        let ca_cert=ca.self_signed(&ca_key).expect("ca cert");
        let key=leaf_key(kind);
        let mut leaf=CertificateParams::new(Vec::<String>::new()).expect("params");
        leaf.distinguished_name.push(DnType::CommonName,"Signer");
        leaf.serial_number=Some(SerialNumber::from(77u64));
        leaf.key_usages=usage;
        leaf.extended_key_usages=eku;
        leaf.subject_alt_names=vec![SanType::Rfc822Name(email.try_into().expect("email"))];
        leaf.not_before=date_time_ymd(2020,1,1);
        leaf.not_after=date_time_ymd(2040,1,1);
        let issuer=Issuer::from_params(&ca,&ca_key);
        let leaf_cert=leaf.signed_by(&key,&issuer).expect("leaf cert");
        Chain{ca:ca_cert.der().to_vec(),leaf:leaf_cert.der().to_vec(),key:key.serialize_der()}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::testkit::{AFTER,BEFORE,Chain,Kind,NOW,chain};
    use crate::native_smime_ber::{encode,tests::to_indefinite};
    use crate::native_smime_cms::{SelectedSigner,tests::sign_raw};
    use base64::{Engine,engine::general_purpose::STANDARD};
    use rcgen::ExtendedKeyUsagePurpose;

    const SAMPLE:&str=concat!(
        "From: =?utf-8?q?Martin_Kube=C4=8Dka?= <martin@example.cz>\n",
        "To: b@example.cz\n",
        "Subject: Zkou\u{0161}ka\n",
        "Message-ID: <x@example.cz>\n",
        "MIME-Version: 1.0\n",
        "Content-Type: multipart/mixed;\n boundary=\"outer\"\n",
        "\n",
        "preamble\n",
        "--outer\n",
        "Content-Type: multipart/alternative; boundary=\"alt\"\n",
        "\n",
        "--alt\n",
        "Content-Type: text/plain; charset=utf-8\n",
        "Content-Transfer-Encoding: 8bit\n",
        "\n",
        "P\u{0159}\u{00ed}li\u{0161} \u{017e}lu\u{0165}ou\u{010d}k\u{00fd} k\u{016f}\u{0148}   \n",
        "druh\u{00fd} \u{0159}\u{00e1}dek\n",
        "--alt\n",
        "Content-Type: text/html; charset=utf-8\n",
        "\n",
        "<p>Ahoj</p>\n",
        "--alt--\n",
        "--outer\n",
        "Content-Type: image/png; name=\"b.png\"\n",
        "Content-Transfer-Encoding: base64\n",
        "\n",
        "iVBORw0KGgo=\n",
        "--outer--\n",
        "epilogue\n");

    fn anchors(chain:&Chain)->Vec<TrustAnchor<'static>> {
        let der=CertificateDer::from(chain.ca.clone());
        vec![webpki::anchor_from_trusted_cert(&der).expect("anchor").to_owned()]
    }
    fn signed(chain:&Chain)->Vec<u8> {
        let mut signer=SelectedSigner::for_test(&chain.key,&[&chain.leaf],"martin@example.cz").expect("signer");
        crate::native_smime_mime::sign_message(SAMPLE.as_bytes(),&mut signer,[7;12]).expect("sign")
    }
    fn status(value:&Value)->&str {value["status"].as_str().unwrap_or("<null>")}
    fn replace(hay:&[u8],from:&[u8],to:&[u8])->Vec<u8> {
        let at=hay.windows(from.len()).position(|w| w==from).expect("needle");
        [&hay[..at],to,&hay[at+from.len()..]].concat()
    }
    fn email_chain(kind:Kind)->Chain {chain(kind,"martin@example.cz",vec![ExtendedKeyUsagePurpose::EmailProtection])}

    #[test]
    fn native_smime_verify_message() {
        for kind in [Kind::Rsa,Kind::P256,Kind::P384] {
            let chain=email_chain(kind);
            let roots=anchors(&chain);
            let msg=signed(&chain);
            let v=verify_at(&msg,Some("Martin@Example.cz"),NOW,&roots);
            assert_eq!(status(&v),"valid","{v}");
            assert_eq!(v["signer"]["subject"],"Signer");
            assert_eq!(v["signer"]["issuer"],"Test Root");
            assert_eq!(v["signer"]["emails"],json!(["martin@example.cz"]));
            assert_eq!(v["signer"]["problem"],"");
            assert_eq!(v["signer"]["notAfter"],"2040-01-01T00:00:00Z");
            assert_eq!(v["expired"],false);
            assert_ne!(v["signedAt"],UNKNOWN_TIME,"{v}");
            assert_eq!(v["signer"]["thumbprint"].as_str(),Some(thumbprint(&chain.leaf).as_str()));

            let expired=verify_at(&msg,Some("martin@example.cz"),AFTER,&roots);
            assert_eq!(status(&expired),"untrusted","{expired}");
            assert_eq!(expired["expired"],true);
            assert_eq!(expired["signer"]["problem"],PROBLEM_EXPIRED);
            assert_eq!(status(&verify_at(&msg,Some("martin@example.cz"),BEFORE,&roots)),"untrusted");
            assert_eq!(status(&verify_at(&msg,Some(""),NOW,&roots)),"sender_unknown");
            assert_eq!(status(&verify_at(&msg,None,NOW,&roots)),"sender_unknown");

            // Changing one letter of the signed part.
            let tampered=replace(&msg,b"<p>Ahoj</p>",b"<p>Ahoi</p>");
            assert_eq!(status(&verify_at(&tampered,Some("martin@example.cz"),NOW,&roots)),"invalid");
            // Outer headers (subject) are outside the signature.
            let retitled=replace(&msg,"Subject: Zkou\u{0161}ka".as_bytes(),b"Subject: Jiny");
            assert_eq!(status(&verify_at(&retitled,Some("martin@example.cz"),NOW,&roots)),"valid");

            assert_eq!(status(&verify_at(&msg,Some("martin@example.cz"),NOW,&[])),"untrusted");
            let other=verify_at(&msg,Some("jiny@example.cz"),NOW,&roots);
            assert_eq!(status(&other),"address");
            assert_eq!(other["detail"],"certificate does not contain jiny@example.cz");
            assert!(verify_at(SAMPLE.as_bytes(),Some("martin@example.cz"),NOW,&roots).is_null());
        }
    }

    #[test]
    fn native_smime_verify_rejects_server_certificate_chain() {
        let chain=chain(Kind::P256,"martin@example.cz",vec![ExtendedKeyUsagePurpose::ServerAuth]);
        let content=b"Content-Type: text/plain\r\n\r\nahoj\r\n";
        let der=sign_raw(&chain,content);
        let v=verify_detached(content,&der,"martin@example.cz",NOW,&anchors(&chain));
        assert_eq!(v.status,"untrusted","{}",v.detail);
    }

    fn signature_span(msg:&[u8])->(usize,usize) {
        let marker=b"S/MIME Cryptographic Signature\r\n\r\n";
        let start=msg.windows(marker.len()).position(|w| w==marker).expect("marker")+marker.len();
        let end=start+msg[start..].windows(2).position(|w| w==b"--").expect("end");
        (start,end)
    }

    #[test]
    fn native_smime_ber_round_trip() {
        let chain=email_chain(Kind::P256);
        let der=sign_raw(&chain,b"obsah");
        for levels in 0..=8 {
            let ber=to_indefinite(&der,levels);
            assert_eq!(ber_to_der(&ber).as_deref(),Some(der.as_slice()),"levels {levels}");
        }
    }

    // Outlook: outer protocol="application/x-pkcs7-signature", the part is
    // application/pkcs7-signature, BER encoded.
    #[test]
    fn native_smime_verify_outlook_style() {
        let chain=email_chain(Kind::Rsa);
        let roots=anchors(&chain);
        let msg=signed(&chain);
        let (start,end)=signature_span(&msg);
        let encoded:Vec<u8>=msg[start..end].iter().copied().filter(|b| !b.is_ascii_whitespace()).collect();
        let der=STANDARD.decode(encoded).expect("base64");
        let ber=format!("{}\r\n",STANDARD.encode(to_indefinite(&der,4)));
        let out=[&msg[..start],ber.as_bytes(),&msg[end..]].concat();
        let out=replace(&out,b"protocol=\"application/pkcs7-signature\"",b"protocol=\"application/x-pkcs7-signature\"");
        let v=verify_at(&out,Some("martin@example.cz"),NOW,&roots);
        assert_eq!(status(&v),"valid","{v}");

        // An unreadable signature is not "content changed".
        let broken=replace(&out,&ber.as_bytes()[..40],"A".repeat(40).as_bytes());
        assert_eq!(status(&verify_at(&broken,Some("martin@example.cz"),NOW,&roots)),"unsupported");

        // Definite outer layer with indefinite inner layers.
        let (outer,_)=read_tlv(&der).expect("tlv");
        let inner=encode(&der[..1],&to_indefinite(outer.content,4));
        assert!(inner!=der&&inner[1]!=0x80);
        let mixed=[&msg[..start],format!("{}\r\n",STANDARD.encode(&inner)).as_bytes(),&msg[end..]].concat();
        assert_eq!(status(&verify_at(&mixed,Some("martin@example.cz"),NOW,&roots)),"valid");
    }

    #[test]
    fn native_smime_signed_requires_two_parts() {
        let raw=b"Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; boundary=test\r\n\r\n--test\r\none\r\n--test\r\ntwo\r\n--test\r\nthree\r\n--test--\r\n";
        let v=verify_at(raw,None,NOW,&[]);
        assert_eq!(v["status"],"unsupported");
        assert_eq!(v["detail"],"malformed multipart/signed");
        assert!(v["signer"].is_null());
        assert_eq!(v["signedAt"],UNKNOWN_TIME);
    }

    #[test]
    fn native_smime_verify_unknown_signer_is_unsupported() {
        let chain=email_chain(Kind::P256);
        let content=b"x";
        let der=sign_raw(&chain,content);
        // Drop the certificate set: the signer cannot be found.
        let (outer,_)=read_tlv(&der).expect("tlv");
        let parts=children(outer.content).expect("parts");
        let (sd,_)=read_tlv(parts[1].content).expect("sd");
        let fields:Vec<&[u8]>=children(sd.content).expect("fields").iter().filter(|f| f.tag!=0xa0).map(|f| f.full).collect();
        let sd=encode(&[0x30],&fields.concat());
        let info=encode(&[0x30],&[parts[0].full,&encode(&[0xa0],&sd)].concat());
        let v=verify_detached(content,&info,"",NOW,&[]);
        assert_eq!((v.status,v.detail.as_str()),("unsupported","signer certificate not included"));
        assert_eq!(verify_detached(content,b"\x30\x03\x02\x01\x01","",NOW,&[]).status,"unsupported");
    }

    #[test]
    fn native_smime_parse_time() {
        assert_eq!(parse_time(0x17,b"300101000000Z"),Some(NOW));
        assert_eq!(parse_time(0x17,b"3001010000Z"),Some(NOW));
        assert_eq!(parse_time(0x18,b"20300101010000+0100"),Some(NOW));
        assert_eq!(parse_time(0x18,b"20300101000000.5Z"),Some(NOW));
        assert_eq!(parse_time(0x17,b"garbage"),None);
        assert_eq!(oid_string(OID_SHA256),"2.16.840.1.101.3.4.2.1");
    }
}
