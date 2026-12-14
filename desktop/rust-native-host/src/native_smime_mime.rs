//! S/MIME MIME canonicalization matching the legacy separation of message
//! envelope and content. No keyring access, file or HTTP is performed here.
use base64::{Engine,engine::general_purpose::STANDARD};
use mail_parser::{MessageParser,MimeHeaders};

const CRLF:&[u8]=b"\r\n";
const MAX_BYTES:usize=64<<20;
const MAX_DEPTH:usize=20;
const MAX_HEADERS:usize=128<<10;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum SignError { Limit, Malformed, Boundary, Crypto, Certificate, WrongIdentity }

pub trait DetachedSigner {
    fn sign_detached(&mut self,canonical_content:&[u8])->Result<Vec<u8>,SignError>;
}
pub fn sign_message(
    raw:&[u8], signer:&mut impl DetachedSigner, entropy:[u8;12],
)->Result<Vec<u8>,SignError> {
    if raw.is_empty()||raw.len()>MAX_BYTES { return Err(SignError::Limit); }
    let normalized=to_crlf(raw)?;
    let (headers,body)=split_entity(&normalized)?;
    let mut outside=vec![];
    let mut content=vec![];
    for header in headers {
        let key=key(&header)?;
        if key.to_ascii_lowercase().starts_with("content-") { content.push(header); }
        else if !key.eq_ignore_ascii_case("mime-version")&&!key.eq_ignore_ascii_case("bcc")&&
            !key.eq_ignore_ascii_case("resent-bcc") { outside.push(header); }
    }
    if content.is_empty() { content.push("Content-Type: text/plain; charset=us-ascii".to_owned()); }
    let inner=normalize(content,body,0)?;
    let boundary=format!("----=_smime_{}",hex(&entropy));
    if inner.windows(boundary.len()).any(|b| b==boundary.as_bytes()) {return Err(SignError::Boundary);}
    let signature=signer.sign_detached(&inner)?;
    if signature.is_empty()||signature.len()>(1<<20) {return Err(SignError::Crypto);}
    let mut out=Vec::new();
    for h in outside {append(&mut out,h.as_bytes())?; append(&mut out,CRLF)?;}
    append(&mut out,b"MIME-Version: 1.0\r\n")?;
    append(&mut out,format!("Content-Type: multipart/signed; protocol=\"application/pkcs7-signature\"; micalg=sha-256;\r\n boundary=\"{boundary}\"\r\n\r\nThis is a cryptographically signed message in MIME format.\r\n\r\n--{boundary}\r\n").as_bytes())?;
    append(&mut out,&inner)?;
    append(&mut out,format!("\r\n--{boundary}\r\nContent-Type: application/pkcs7-signature; name=\"smime.p7s\"\r\nContent-Transfer-Encoding: base64\r\nContent-Disposition: attachment; filename=\"smime.p7s\"\r\nContent-Description: S/MIME Cryptographic Signature\r\n\r\n").as_bytes())?;
    append(&mut out,&base64_lines(&signature))?;
    append(&mut out,format!("--{boundary}--\r\n").as_bytes())?;
    Ok(out)
}
fn to_crlf(input:&[u8])->Result<Vec<u8>,SignError> {
    let mut out=Vec::with_capacity(input.len());
    let mut scan=input.iter().copied().peekable();
    while let Some(byte)=scan.next() {
        match byte {
            b'\r'=>{if scan.peek()==Some(&b'\n') {scan.next();} append(&mut out,CRLF)?;}
            b'\n'=>append(&mut out,CRLF)?,
            other=>append(&mut out,&[other])?,
        }
    }
    Ok(out)
}
fn append(out:&mut Vec<u8>,value:&[u8])->Result<(),SignError> {
    if out.len().saturating_add(value.len())>MAX_BYTES {return Err(SignError::Limit);}
    out.extend_from_slice(value);
    Ok(())
}
fn split_entity(input:&[u8])->Result<(Vec<String>,&[u8]),SignError> {
    if let Some(body)=input.strip_prefix(CRLF) { return Ok((vec![],body)); }
    let at=input.windows(4).take(MAX_HEADERS+1).position(|w| w==b"\r\n\r\n").ok_or(SignError::Malformed)?;
    let mut headers=Vec::<String>::new();
    for line in std::str::from_utf8(&input[..at]).map_err(|_| SignError::Malformed)?.split("\r\n") {
        if line.starts_with([' ','\t']) {
            let last=headers.last_mut().ok_or(SignError::Malformed)?;
            last.push_str("\r\n"); last.push_str(line);
        } else {
            key(line)?;
            headers.push(line.to_owned());
        }
    }
    Ok((headers,&input[at+4..]))
}
fn key(line:&str)->Result<&str,SignError> {
    let (key,_)=line.split_once(':').ok_or(SignError::Malformed)?;
    if key.is_empty()||key.bytes().any(|b| !b.is_ascii_alphanumeric()&&b!=b'-') {return Err(SignError::Malformed);}
    Ok(key)
}
fn value<'a>(headers:&'a [String],name:&str)->Option<&'a str> {
    headers.iter().filter_map(|line|line.split_once(':')).find(|(key,_)| key.eq_ignore_ascii_case(name))
        .map(|(_,value)|value.trim())
}
fn normalize(mut headers:Vec<String>,body:&[u8],depth:usize)->Result<Vec<u8>,SignError> {
    if depth>MAX_DEPTH {return Err(SignError::Limit);}
    let header_only=join(&headers,b"")?;
    let placement=MessageParser::default().parse_headers(&header_only);
    let content=placement.as_ref().and_then(|p| p.content_type());
    let major=content.map(|c| c.c_type.as_ref()).unwrap_or("text");
    let cte=value(&headers,"Content-Transfer-Encoding").unwrap_or("");
    if major.eq_ignore_ascii_case("multipart") {
        let boundary=content.and_then(|c|c.attribute("boundary")).ok_or(SignError::Boundary)?;
        let split=multipart(body,boundary)?;
        let mut normalized=Vec::new();
        if !split.preamble.is_empty() {append(&mut normalized,split.preamble)?;append(&mut normalized,CRLF)?;}
        for part in split.parts {
            let (head,body)=split_entity(part)?;
            append(&mut normalized,format!("--{boundary}\r\n").as_bytes())?;
            append(&mut normalized,&normalize(head,body,depth+1)?)?;
            append(&mut normalized,CRLF)?;
        }
        append(&mut normalized,format!("--{boundary}--\r\n").as_bytes())?;
        append(&mut normalized,split.epilogue)?;
        return join(&headers,&normalized);
    }
    if cte.eq_ignore_ascii_case("base64")||cte.eq_ignore_ascii_case("quoted-printable") {
        return join(&headers,body);
    }
    if major.eq_ignore_ascii_case("message") && body.split(|b| *b==b'\n').all(|line|
        line.len()<=998 && line.iter().all(|&byte| byte>0&&byte<128)) {
        return join(&headers,body);
    }
    let (encoder,encoded)=if major.eq_ignore_ascii_case("text") {
        ("quoted-printable",quote_text(body)?)
    } else {("base64",base64_lines(body))};
    headers.retain(|line| !line.to_ascii_lowercase().starts_with("content-transfer-encoding:"));
    headers.push(format!("Content-Transfer-Encoding: {encoder}"));
    join(&headers,&encoded)
}
fn join(headers:&[String],body:&[u8])->Result<Vec<u8>,SignError> {
    let mut out=Vec::new();
    for header in headers {append(&mut out,header.as_bytes())?;append(&mut out,CRLF)?;}
    append(&mut out,CRLF)?;append(&mut out,body)?;Ok(out)
}
struct Multipart<'a> {preamble:&'a [u8],parts:Vec<&'a [u8]>,epilogue:&'a [u8]}
fn multipart<'a>(body:&'a [u8],boundary:&str)->Result<Multipart<'a>,SignError> {
    if boundary.is_empty()||boundary.len()>70||!boundary.is_ascii()||
        boundary.bytes().any(|b| b.is_ascii_control()) {return Err(SignError::Boundary);}
    let marker=format!("--{boundary}");
    let mut previous=None;
    let mut preamble=&body[..0];
    let mut parts=vec![];
    let mut offset=0usize;
    for line in body.split_inclusive(|byte| *byte==b'\n') {
        let next=offset+line.len();
        let trim_len=line.iter().rposition(|&b| !matches!(b,b'\r'|b'\n'|b' '|b'\t')).map_or(0,|i|i+1);
        if let Some(tail)=line[..trim_len].strip_prefix(marker.as_bytes()) {
            if tail.is_empty()||tail==b"--" {
                let part_end=offset.saturating_sub(2);
                match previous {
                    Some(begin) if begin<=part_end=>parts.push(&body[begin..part_end]),
                    Some(_)=>return Err(SignError::Boundary),
                    None=>preamble=&body[..part_end],
                }
                if parts.len()>512 {return Err(SignError::Limit);}
                if tail==b"--" {return Ok(Multipart{preamble,parts,epilogue:&body[next..]});}
                previous=Some(next);
            }
        }
        offset=next;
    }
    Err(SignError::Boundary)
}
fn base64_lines(data:&[u8])->Vec<u8> {
    let encoded=STANDARD.encode(data);
    let mut out=Vec::new();
    for line in encoded.as_bytes().chunks(76) {out.extend_from_slice(line);out.extend_from_slice(CRLF);}
    out
}
fn quote_text(body:&[u8])->Result<Vec<u8>,SignError> {
    const HEX:&[u8;16]=b"0123456789ABCDEF";
    let mut out=Vec::new();
    let mut col=0;
    let mut it=body.iter().copied().peekable();
    while let Some(byte)=it.next() {
        if byte==b'\r'&&it.peek()==Some(&b'\n') {
            it.next(); append(&mut out,CRLF)?;col=0;continue;
        }
        let literal=(33..=126).contains(&byte)&&byte!=b'=';
        let len=if literal {1}else{3};
        if col+len>75 {append(&mut out,b"=\r\n")?;col=0;}
        if literal {append(&mut out,&[byte])?;}
        else {append(&mut out,&[b'=',HEX[usize::from(byte>>4)],HEX[usize::from(byte&15)]])?;}
        col+=len;
    }
    Ok(out)
}
fn hex(bytes:&[u8])->String {
    const HEX:&[u8;16]=b"0123456789abcdef";
    let mut out=String::new();
    for &b in bytes {out.push(HEX[usize::from(b>>4)] as char);out.push(HEX[usize::from(b&15)] as char);}
    out
}


pub enum MimeSignature { Unsigned, Opaque, Detached {content:Vec<u8>,der:Vec<u8>} }
pub fn signature_part(raw:&[u8])->Result<MimeSignature,SignError> {
    if raw.len()>MAX_BYTES {return Err(SignError::Limit);}
    let normalized=to_crlf(raw)?;
    let Ok((headers,body))=split_entity(&normalized) else {return Ok(MimeSignature::Unsigned);};
    let head=join(&headers,b"")?;
    let msg=MessageParser::default().parse_headers(&head);
    let Some(ct)=msg.as_ref().and_then(|m| m.content_type()) else {return Ok(MimeSignature::Unsigned);};
    let matching=|s:&str| s.eq_ignore_ascii_case("application/pkcs7-signature")||
        s.eq_ignore_ascii_case("application/x-pkcs7-signature");
    match (ct.c_type.to_ascii_lowercase().as_str(),ct.c_subtype.as_deref().unwrap_or("").to_ascii_lowercase().as_str()) {
        ("application","pkcs7-mime"|"x-pkcs7-mime")=>{
            if ct.attribute("smime-type").is_some_and(|s|s.eq_ignore_ascii_case("signed-data")) {
                return Ok(MimeSignature::Opaque);
            }
            return Ok(MimeSignature::Unsigned);
        }
        ("multipart","signed") if ct.attribute("protocol").is_some_and(matching)=>(),
        _=>return Ok(MimeSignature::Unsigned),
    }
    let split=multipart(body,ct.attribute("boundary").ok_or(SignError::Boundary)?)?;
    let [content,signature]=split.parts.as_slice() else {return Err(SignError::Malformed);};
    let (headers,bytes)=split_entity(signature)?;
    let signature_type=value(&headers,"Content-Type").unwrap_or("").split(';').next().unwrap_or("").trim();
    if !matching(signature_type)||bytes.len()>2<<20 {return Err(SignError::Malformed);}
    let decoded=if value(&headers,"Content-Transfer-Encoding").is_some_and(|s|s.eq_ignore_ascii_case("base64")) {
        let encoded=bytes.iter().filter(|b| !b.is_ascii_whitespace()).copied().collect::<Vec<_>>();
        STANDARD.decode(encoded).map_err(|_| SignError::Malformed)?
    } else {bytes.to_vec()};
    Ok(MimeSignature::Detached{content:content.to_vec(),der:decoded})
}
