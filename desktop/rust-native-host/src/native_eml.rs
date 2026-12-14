//! Detached RFC5322 message registry. Raw MIME is read by a vetted parser,
//! not a webview or a network client. Legacy eml: ids remain stable.
use crate::native_html_text::LegacyHtmlText;
use czlmail_core::{mail_body::InertHtmlText,native_blob::MAX_RAW_BYTES};
use mail_parser::{Address,MessageParser,MimeHeaders,PartType};
use serde_json::{Value,json};
use sha2::{Digest,Sha256};
use std::collections::BTreeMap;

const MAX_MESSAGES:usize=16;
const MAX_TOTAL:usize=256<<20;
const MAX_BODY:usize=1<<20;
const MAX_PARTS:usize=512;
const MAX_HEADERS:usize=128<<10;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum EmlError { Limit, Parse, Missing, Scope }
#[derive(Default)]
pub struct EmlRegistry { serial:u64,records:BTreeMap<(String,String),EmlRecord> }
struct EmlRecord {serial:u64,footprint:usize,detail:Value,raw:Vec<u8>,parts:Vec<Vec<u8>>}

impl EmlRegistry {
    pub fn insert(&mut self,account:&str,raw:Vec<u8>)->Result<Value,EmlError> {
        if raw.is_empty() || raw.len() as u64>MAX_RAW_BYTES { return Err(EmlError::Limit); }
        if raw.split(|b| *b==b'\n').filter(|line| line.starts_with(b"--"))
            .take(MAX_PARTS*4+1).count()>MAX_PARTS*4 { return Err(EmlError::Limit); }
        let separator=[
            raw.windows(4).position(|w| w==b"\r\n\r\n"),
            raw.windows(2).position(|w| w==b"\n\n"),
        ].into_iter().flatten().min();
        let Some(at)=separator else { return Err(EmlError::Parse); };
        if at>MAX_HEADERS { return Err(EmlError::Limit); }
        let digest=Sha256::digest(&raw);
        let token=encode_hex(&digest[..12]);
        let id=format!("eml:{token}");
        let (detail,parts)=parse(account,&id,&raw)?;
        let footprint=parts.iter().fold(raw.len(),|bytes,p| bytes.saturating_add(p.len()));
        if footprint>MAX_TOTAL { return Err(EmlError::Limit); }
        self.serial=self.serial.checked_add(1).ok_or(EmlError::Limit)?;
        self.records.insert((account.to_owned(),token),EmlRecord {serial:self.serial,footprint,
            detail:detail.clone(),raw,parts});
        while self.records.len()>1 && (self.records.len()>MAX_MESSAGES ||
            self.records.values().fold(0usize,|size,e| size.saturating_add(e.footprint))>MAX_TOTAL) {
            if let Some(oldest)=self.records.iter().min_by_key(|(_,entry)| entry.serial).map(|(k,_)| k.clone()) {
                self.records.remove(&oldest);
            } else { break; }
        }
        Ok(detail)
    }
    fn resolve(&self,account:&str,id:&str)->Result<(&EmlRecord,Option<usize>),EmlError> {
        let tail=id.strip_prefix("eml:").ok_or(EmlError::Scope)?;
        let (token,index)=tail.split_once(':').map_or((tail,None),|(a,b)| (a,Some(b)));
        if token.len()!=24 || !token.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) {
            return Err(EmlError::Scope);
        }
        let found=self.records.get(&(account.to_owned(),token.to_owned())).ok_or(EmlError::Missing)?;
        let index=index.map(|text| text.parse::<usize>().map_err(|_| EmlError::Missing)).transpose()?;
        if index.is_some_and(|index| index>=found.parts.len()) { return Err(EmlError::Missing); }
        Ok((found,index))
    }
    pub fn detail(&self,account:&str,id:&str)->Result<Value,EmlError> {
        let (e,index)=self.resolve(account,id)?;
        if index.is_some() {return Err(EmlError::Scope);}
        Ok(e.detail.clone())
    }
    pub fn blob(&self,account:&str,id:&str)->Result<&[u8],EmlError> {
        let (e,index)=self.resolve(account,id)?;
        Ok(index.map_or(e.raw.as_slice(),|n| e.parts[n].as_slice()))
    }
}
fn parse(account:&str,id:&str,raw:&[u8])->Result<(Value,Vec<Vec<u8>>),EmlError> {
    let msg=MessageParser::default().parse(raw).ok_or(EmlError::Parse)?;
    if msg.headers().is_empty()||msg.parts.len()>MAX_PARTS { return Err(EmlError::Limit); }
    let mut html=String::new();
    let mut text=String::new();
    let mut attachments=vec![];
    let mut names=vec![];
    let mut data=vec![];
    let mut size=0usize;
    let mut any=false;
    for part in &msg.parts {
        if matches!(&part.body,PartType::Multipart(_)) {continue;}
        let mime=mime_type(part);
        let cid=part.content_id().unwrap_or("").trim_matches(['<','>',' ']).to_owned();
        let disp_att=part.content_disposition().is_some_and(|d| d.c_type.eq_ignore_ascii_case("attachment"));
        let mut name=part.attachment_name().unwrap_or("").to_owned();
        let attached=disp_att || (!name.is_empty()&&cid.is_empty());
        if !attached {
            match &part.body {
                PartType::Text(plain) if mime=="text/plain"=>{push_text(&mut text,plain);continue;}
                PartType::Html(markup) if mime=="text/html"=>{push_text(&mut html,markup);continue;}
                _=>(),
            }
        }
        let bytes=match &part.body {
            PartType::Binary(bytes)|PartType::InlineBinary(bytes)=>bytes.as_ref(),
            PartType::Text(text)|PartType::Html(text)=>text.as_bytes(),
            PartType::Message(embedded)=>{
                if name.is_empty() {name=format!("{}.eml",embedded.subject().unwrap_or("email"));}
                embedded.raw_message()
            }
            PartType::Multipart(_)=>continue,
        };
        size=size.saturating_add(bytes.len());
        if size>MAX_RAW_BYTES as usize*2 {return Err(EmlError::Limit);}
        let inline=!cid.is_empty()&&!disp_att;
        if !inline && !matches!(mime.as_str(),"application/pkcs7-signature"|"application/x-pkcs7-signature") {
            any=true;
            if !name.is_empty() {names.push(name.clone());}
        }
        attachments.push(json!({"blobId":format!("{id}:{}",data.len()),"partId":"","name":name,"type":mime,
            "size":bytes.len(),"cid":cid,"inline":inline}));
        data.push(bytes.to_vec());
    }
    if text.is_empty() && !html.is_empty() { text=LegacyHtmlText.text_only(&html).map_err(|_| EmlError::Limit)?; }
    let top=mime_type(msg.root_part());
    let signed=matches!(top.as_str(),"multipart/signed"|"application/pkcs7-mime"|"application/x-pkcs7-mime");
    let date=msg.date().and_then(|dt| jiff::Timestamp::from_second(dt.to_timestamp()).ok())
        .map(|date| date.to_string()).unwrap_or_else(|| "0001-01-01T00:00:00Z".to_owned());
    let reply=msg.in_reply_to().as_text().or_else(|| msg.in_reply_to().as_text_list()
        .and_then(|ids| ids.first()).map(|s| s.as_ref())).unwrap_or("");
    let snippet=text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(160).collect::<String>();
    let mut detail=json!({
        "accountId":account,"id":id,"threadId":"","subject":msg.subject().unwrap_or(""),
        "from":addresses(msg.from()),"to":addresses(msg.to()),"cc":addresses(msg.cc()),"bcc":addresses(msg.bcc()),
        "replyTo":addresses(msg.reply_to()),"receivedAt":date,"preview":snippet,"hasAttachment":any,"signed":signed,
        "size":raw.len(),"isUnread":false,"isFlagged":false,"isDraft":false,"isPinned":false,"isCompleted":false,
        "labels":null,"threadCount":0,"draftCount":0,"blobId":id,"messageId":msg.message_id().unwrap_or(""),
        "inReplyTo":reply,"attachments":attachments,"bodyText":text,"bodyHtml":html,"bodyFetched":true,
        "unsubscribe":{"http":"","mailto":"","oneClick":false,"receiptTo":""},"mdnSent":true,
    });
    if !names.is_empty() {detail["attachmentNames"]=json!(names);}
    Ok((detail,data))
}
fn mime_type<'a>(part:&impl MimeHeaders<'a>)->String {
    part.content_type().map(|t|
        format!("{}/{}",t.c_type,t.c_subtype.as_deref().unwrap_or("plain")).to_ascii_lowercase()
    ).unwrap_or_else(|| "text/plain".to_owned())
}
fn push_text(out:&mut String,src:&str) {
    if !out.is_empty() && out.len()<MAX_BODY {out.push('\n');}
    let mut cap=src.len().min(MAX_BODY.saturating_sub(out.len()));
    while !src.is_char_boundary(cap) {cap-=1;}
    out.push_str(&src[..cap]);
}
fn addresses(from:Option<&Address<'_>>)->Value {
    let mut items=vec![];
    let mut add=|a:&mail_parser::Addr<'_>| {
        if let Some(email)=a.address.as_deref().filter(|s| s.contains('@') && !s.bytes().any(|b| b.is_ascii_control())) {
            items.push(json!({"name":a.name.as_deref().unwrap_or(""),"email":email}));
        }
    };
    match from {
        Some(Address::List(list))=>list.iter().take(500).for_each(add),
        Some(Address::Group(groups))=>groups.iter().flat_map(|g| g.addresses.iter()).take(500).for_each(add),
        None=>(),
    }
    if items.is_empty() {Value::Null} else {Value::Array(items)}
}
fn encode_hex(bytes:&[u8])->String {
    const HEX:&[u8;16]=b"0123456789abcdef";
    let mut result=String::new();
    for &byte in bytes {
        result.push(char::from(HEX[usize::from(byte>>4)]));
        result.push(char::from(HEX[usize::from(byte&15)]));
    }
    result
}
