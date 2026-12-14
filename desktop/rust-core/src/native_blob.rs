//! Original JMAP blob URLs, attachment security and RFC5322 import plans.
//! Native IO receives only account-owned plans, never a renderer-selected
//! endpoint/path. APIs in this module do not open a socket or a file.
use crate::{mail_store::{SessionWriteGate,jmap_id},mail_sync::WireError,native_oauth::ApprovedOrigins,
    session_catalog::SessionCatalog,split_id};
use serde::Deserialize;
use serde_json::{Value,json};
use std::io::{self,Read,Write};

pub const MAX_RAW_BYTES:u64=64<<20;
pub const MAX_PREVIEW_BYTES:u64=25<<20;
const MAX_ATTACHMENT_SIZING:u64=256<<20;
const MAX_UPLOAD_REPLY:usize=64<<10;
const CORE:&str="urn:ietf:params:jmap:core";
const MAIL:&str="urn:ietf:params:jmap:mail";
const DRIVE:&str="urn:ietf:params:jmap:filenode";
const OCTETS:&str="application/octet-stream";

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum BlobError {
    WrongRoute, Missing, BadTemplate, WrongOrigin, UnsafeType, Limit, Transfer, WrongReply,
    AcceptedReconcileRequired, Stopped,
}

/// Keep the original RFC6570 level-one expansion. Refuse a variable in the
/// authority, nested/unknown variables, and broken escapes instead of sending
/// credentials to a part of the URL that was not reviewed by the owner.
pub(crate) fn expand(template:&str, vars:&[(&str,&str)],allow:&ApprovedOrigins)->Result<String,BlobError> {
    allow.endpoint(template).map_err(|_| BlobError::WrongOrigin)?;
    let tail=template.split_once("://").ok_or(BlobError::BadTemplate)?.1;
    let authority=tail.split(['/', '?']).next().unwrap_or("");
    if authority.contains(['{','}']) || template.len()>16*1024 { return Err(BlobError::BadTemplate); }
    let mut result=String::new();
    let mut rest=template;
    while let Some(open)=rest.find('{') {
        if rest[..open].contains('}') { return Err(BlobError::BadTemplate); }
        result.push_str(&rest[..open]);
        let after=&rest[open+1..];
        let (key,next)=after.split_once('}').ok_or(BlobError::BadTemplate)?;
        let (_,value)=vars.iter().find(|(name,_)| *name==key).ok_or(BlobError::BadTemplate)?;
        simple_escape(value,&mut result);
        rest=next;
    }
    if rest.contains('}') { return Err(BlobError::BadTemplate); }
    result.push_str(rest);
    if result.len()>32*1024 { return Err(BlobError::BadTemplate); }
    allow.endpoint(&result).map_err(|_| BlobError::WrongOrigin)?;
    Ok(result)
}
fn simple_escape(value:&str,out:&mut String) {
    const HEX:&[u8;16]=b"0123456789ABCDEF";
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { out.push(char::from(b)); }
        else {
            out.push('%'); out.push(char::from(HEX[usize::from(b>>4)]));
            out.push(char::from(HEX[usize::from(b&15)]));
        }
    }
}
fn media_type(type_hint:&str)->Result<&str,BlobError> {
    let value=if type_hint.is_empty() { OCTETS } else { type_hint };
    let (major,minor)=value.split_once('/').ok_or(BlobError::UnsafeType)?;
    let mime_token=|token:&str| !token.is_empty() && token.bytes().all(|b| {
        b.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&b)
    });
    if !mime_token(major) || !mime_token(minor) || value.len()>128 { return Err(BlobError::UnsafeType); }
    Ok(value)
}
fn read_account<'a>(
    local:&'a str,gate:&SessionWriteGate,catalog:&SessionCatalog,writable:bool,capability:&str,
)->Result<&'a str,BlobError> {
    let (prefix,server)=split_id(local);
    if !jmap_id(server) || prefix!=catalog.prefix() || !gate.matches_route(local,catalog.generation())
        || !catalog.current().accounts.get(server).is_some_and(|account|
            account.account_capabilities.contains_key(capability) && (!writable || !account.is_read_only)) {
        return Err(BlobError::WrongRoute);
    }
    Ok(server)
}

#[derive(Clone,Copy)]
pub enum ReadUse { Attachment(u64), RawMessage, SafeRasterPreview, DriveFile(u64) }

pub struct DownloadPlan {
    local_account:String,sign_in:String,generation:u64,url:String,max_bytes:u64,
}
impl DownloadPlan {
    /// Account and blob must first be selected via trusted cached membership.
    /// This plan exposes no generic download capability to the frontend.
    pub fn new(
        local:&str,blob:&str,use_case:ReadUse,gate:&SessionWriteGate,
        catalog:&SessionCatalog,allow:&ApprovedOrigins,
    )->Result<Self,BlobError> {
        let capability=if matches!(use_case,ReadUse::DriveFile(_)) {DRIVE} else {MAIL};
        let account=read_account(local,gate,catalog,false,capability)?;
        if !jmap_id(blob) { return Err(BlobError::Missing); }
        let max_bytes=match use_case {
            ReadUse::Attachment(max)|ReadUse::DriveFile(max)=>max.min(MAX_ATTACHMENT_SIZING),
            ReadUse::RawMessage=>MAX_RAW_BYTES,
            ReadUse::SafeRasterPreview=>MAX_PREVIEW_BYTES,
        };
        if max_bytes==0 { return Err(BlobError::Limit); }
        let url=expand(&catalog.current().download_url,
            &[("accountId",account),("blobId",blob),("type",OCTETS),("name","filename")],allow)?;
        Ok(Self {local_account:local.to_owned(),sign_in:catalog.prefix().to_owned(),
            generation:catalog.generation(),url,max_bytes})
    }
    pub fn sign_in(&self)->&str { &self.sign_in }
    pub fn generation(&self)->u64 { self.generation }
    pub fn url(&self)->&str { &self.url }
    pub fn max_bytes(&self)->u64 { self.max_bytes }

    /// Read one byte past the cap so an oversized or prematurely ended
    /// transfer cannot be mistaken for a successful truncated attachment.
    pub fn write_to(
        &self,gate:&SessionWriteGate,source:&mut dyn Read,reported_size:Option<u64>,output:&mut dyn Write,
    )->Result<u64,BlobError> {
        if !gate.matches_route(&self.local_account,self.generation) { return Err(BlobError::Stopped); }
        if reported_size.is_some_and(|size| size>self.max_bytes) { return Err(BlobError::Limit); }
        let mut total=0u64;
        let mut buf=[0u8;64*1024];
        loop {
            if !gate.matches_route(&self.local_account,self.generation) { return Err(BlobError::Stopped); }
            let can_read=self.max_bytes.saturating_sub(total).saturating_add(1).min(buf.len() as u64) as usize;
            let count=match source.read(&mut buf[..can_read]) {
                Ok(0)=>break,
                Ok(count)=>count,
                Err(error) if error.kind()==io::ErrorKind::Interrupted=>continue,
                Err(_)=>return Err(BlobError::Transfer),
            };
            total=total.checked_add(count as u64).ok_or(BlobError::Limit)?;
            if total>self.max_bytes { return Err(BlobError::Limit); }
            output.write_all(&buf[..count]).map_err(|_| BlobError::Transfer)?;
        }
        if reported_size.is_some_and(|size| size!=total) { return Err(BlobError::Transfer); }
        output.flush().map_err(|_| BlobError::Transfer)?;
        if !gate.matches_route(&self.local_account,self.generation) { return Err(BlobError::Stopped); }
        Ok(total)
    }
}

pub struct UploadPlan {
    account:String,local_account:String,sign_in:String,generation:u64,url:String,
    content_type:String,content_length:u64,
}
#[derive(Deserialize)]
#[serde(rename_all="camelCase")]
struct UploadReply {
    account_id:String,blob_id:String,#[serde(rename="type")] media_type:String,size:u64,
}
pub struct UploadedBlob { account:String,generation:u64,blob_id:String,content_type:String,size:u64 }
impl UploadedBlob {
    pub fn blob_id(&self)->&str { &self.blob_id }
    pub fn mime(&self)->&str { &self.content_type }
    pub fn size(&self)->u64 { self.size }
    pub fn matches(&self,account:&str,generation:u64)->bool { self.account==account && self.generation==generation }
}
impl UploadPlan {
    pub fn new(
        local:&str,mime:&str,length:u64,gate:&SessionWriteGate,catalog:&SessionCatalog,allow:&ApprovedOrigins,
    )->Result<Self,BlobError> {
        Self::with_capability(local,mime,length,gate,catalog,allow,MAIL)
    }
    pub fn new_drive(
        local:&str,mime:&str,length:u64,gate:&SessionWriteGate,catalog:&SessionCatalog,allow:&ApprovedOrigins,
    )->Result<Self,BlobError> {
        Self::with_capability(local,mime,length,gate,catalog,allow,DRIVE)
    }
    fn with_capability(
        local:&str,mime:&str,length:u64,gate:&SessionWriteGate,catalog:&SessionCatalog,allow:&ApprovedOrigins,
        capability:&str,
    )->Result<Self,BlobError> {
        let account=read_account(local,gate,catalog,true,capability)?;
        let mime=media_type(mime)?;
        let server_limit=catalog.current().capabilities.get(CORE).and_then(|caps| caps.get("maxSizeUpload"))
            .and_then(Value::as_u64).filter(|max| *max>0).unwrap_or(MAX_ATTACHMENT_SIZING);
        if length>server_limit.min(MAX_ATTACHMENT_SIZING) { return Err(BlobError::Limit); }
        let url=expand(&catalog.current().upload_url,&[("accountId",account)],allow)?;
        Ok(Self {account:account.to_owned(),local_account:local.to_owned(),
            sign_in:catalog.prefix().to_owned(),generation:catalog.generation(),url,
            content_type:mime.to_owned(),content_length:length})
    }
    pub fn sign_in(&self)->&str { &self.sign_in }
    pub fn generation(&self)->u64 { self.generation }
    pub fn url(&self)->&str { &self.url }
    pub fn content_type(&self)->&str { &self.content_type }
    pub fn content_length(&self)->u64 { self.content_length }

    pub fn decode(&self,status:u16,body:&[u8])->Result<UploadedBlob,BlobError> {
        if !(status==200 || status==201) || body.len()>MAX_UPLOAD_REPLY { return Err(BlobError::WrongReply); }
        let reply:UploadReply=serde_json::from_slice(body).map_err(|_| BlobError::WrongReply)?;
        if reply.account_id!=self.account || !jmap_id(&reply.blob_id) || reply.size!=self.content_length {
            return Err(BlobError::WrongReply);
        }
        Ok(UploadedBlob{account:self.local_account.clone(),generation:self.generation,blob_id:reply.blob_id,
            content_type:media_type(&reply.media_type)?.to_owned(),size:reply.size})
    }
}

pub struct ImportPlan { account:String,local_account:String,generation:u64,wire:Value }
impl ImportPlan {
    pub fn new(
        local:&str,target:&str,upload:UploadedBlob,received_at:Option<&str>,
        gate:&SessionWriteGate,catalog:&SessionCatalog,
    )->Result<Self,BlobError> {
        let account=read_account(local,gate,catalog,true,MAIL)?;
        if !upload.matches(local,catalog.generation()) || !jmap_id(target) ||
            !upload.mime().eq_ignore_ascii_case("message/rfc822") || upload.size()>MAX_RAW_BYTES {
            return Err(BlobError::WrongRoute);
        }
        let mut value=json!({"blobId":upload.blob_id(),"mailboxIds":{(target):true},"keywords":{"$seen":true}});
        if let Some(date)=received_at {
            // The native owner passes a parsed UTC RFC3339 date, not a mail
            // header; leave its original optional presence distinct.
            if date.len()>40 || !date.is_ascii() || !date.ends_with('Z') { return Err(BlobError::WrongReply); }
            value["receivedAt"]=json!(date);
        }
        let wire=json!({"using":[CORE,MAIL],"methodCalls":[
            ["Email/import",{"accountId":account,"emails":{"imp":value}},"import"]
        ]});
        Ok(Self {account:account.to_owned(),local_account:local.to_owned(),generation:catalog.generation(),wire})
    }
    pub fn wire(&self)->&Value { &self.wire }
    pub fn matches_route(&self,account:&str,generation:u64)->bool { self.local_account==account && self.generation==generation }
    pub fn requires_server_account(&self)->&str { &self.account }
    pub fn accept(&self,raw:&[u8])->Result<String,BlobError> {
        let value:Value=serde_json::from_slice(raw).map_err(|_| BlobError::WrongReply)?;
        let Some([answer])=value["methodResponses"].as_array().map(Vec::as_slice)
            else { return Err(BlobError::WrongReply); };
        let Some([method,body,tag])=answer.as_array().map(Vec::as_slice)
            else { return Err(BlobError::WrongReply); };
        if method.as_str()!=Some("Email/import") || tag.as_str()!=Some("import")
            || body["accountId"].as_str()!=Some(self.account.as_str()) {
            return Err(BlobError::WrongReply);
        }
        if body["notCreated"].get("imp").is_some() { return Err(BlobError::Transfer); }
        body["created"]["imp"]["id"].as_str().filter(|id| jmap_id(id))
            .map(str::to_owned).ok_or(BlobError::WrongReply)
    }
}
pub fn map_wire(error:WireError)->BlobError {
    if error==WireError::Stopped {BlobError::Stopped} else {BlobError::Transfer}
}
