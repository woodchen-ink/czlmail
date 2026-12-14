//! Original attachment membership and deterministic local names, with no
//! path chosen by the renderer and no system launch or file write here.
use crate::{Cache,mail_store::{SessionWriteGate,jmap_id}};
use rusqlite::{Connection,OptionalExtension,params};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum AttachmentError { Route, MissingMail, MissingBlob, InvalidData }
#[derive(Deserialize)]
#[serde(rename_all="camelCase")]
struct StoredPart {
    blob_id:String,
    name:String,
    #[serde(rename="type")]
    mime:String,
    size:u64,
    #[serde(default)]
    inline:bool,
}
pub struct AttachmentCatalog { account:String,email:String,folder:String,files:Vec<AttachmentSlot> }
pub struct AttachmentSlot { blob:String,name:String,mime:String,size:u64,inline:bool }
impl AttachmentSlot {
    pub fn blob(&self)->&str { &self.blob }
    pub fn filename(&self)->&str { &self.name }
    pub fn mime(&self)->&str { &self.mime }
    pub fn expected_bytes(&self)->Option<u64> { (self.size>0).then_some(self.size) }
    pub fn open_policy(&self)->OpenPolicy { policy_for(&self.name,&self.mime) }
}
impl AttachmentCatalog {
    pub fn from_cache(
        db:&Connection,gate:&SessionWriteGate,account:&str,generation:u64,email:&str,
    )->Result<Self,AttachmentError> {
        if !gate.matches_route(account,generation)||!jmap_id(email) { return Err(AttachmentError::Route); }
        Cache::new(db).map_err(|_| AttachmentError::InvalidData)?;
        let meta=db.query_row("SELECT subject,attachments_json FROM emails WHERE account_id=?1 AND id=?2",
            params![account,email],|row| Ok((row.get::<_,String>(0)?,row.get::<_,Option<String>>(1)?)))
            .optional().map_err(|_| AttachmentError::InvalidData)?;
        let Some((subject,stored))=meta else {return Err(AttachmentError::MissingMail);};
        let stored=stored.as_deref().filter(|s| !s.is_empty()).unwrap_or("[]");
        if stored.len()>2*1024*1024 { return Err(AttachmentError::InvalidData); }
        let files:Option<Vec<StoredPart>>=serde_json::from_str(stored).map_err(|_| AttachmentError::InvalidData)?;
        let files=files.unwrap_or_default();
        if files.len()>500 { return Err(AttachmentError::InvalidData); }
        let mut names=BTreeSet::new();
        let slots=files.into_iter().map(|p| {
            if !jmap_id(&p.blob_id) || p.mime.len()>512 || p.name.len()>32*1024 || p.blob_id.len()>180 {
                return Err(AttachmentError::InvalidData);
            }
            Ok(AttachmentSlot{blob:p.blob_id,name:unique(&file_name(&p.name),&mut names),
                mime:p.mime,size:p.size,inline:p.inline})
        }).collect::<Result<Vec<_>,_>>()?;
        let label=clean_filename(&subject).chars().take(40).collect::<String>();
        let cleaned=label.trim_end_matches(['.',' ']);
        let left=component(account);
        let right=component(email);
        if left.len()>100 || right.len()>100 { return Err(AttachmentError::InvalidData); }
        let folder=format!("{cleaned} ({left}-{right})");
        Ok(Self {account:account.to_owned(),email:email.to_owned(),folder,files:slots})
    }
    pub fn account(&self)->&str { &self.account }
    pub fn email(&self)->&str { &self.email }
    pub fn folder(&self)->&str { &self.folder }
    pub fn select(&self,blob:&str)->Result<&AttachmentSlot,AttachmentError> {
        self.files.iter().find(|part| part.blob==blob).ok_or(AttachmentError::MissingBlob)
    }
    pub fn visible(&self)->impl Iterator<Item=&AttachmentSlot> {
        self.files.iter().filter(|part| !part.inline)
    }
}
fn component(value:&str)->String {
    value.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c,'-'|'_') {c} else {'_'}).collect()
}
fn clean_filename(raw:&str)->String {
    raw.chars().filter(|c| !c.is_control() && !matches!(*c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .map(|c| if matches!(c,'/'|'\\'|':'|'*'|'?'|'"'|'<'|'>'|'|') {'_'} else {c})
        .collect::<String>()
}
fn stem_ext(name:&str)->(&str,&str) {
    name.rfind('.').filter(|i| *i>0).map_or((name,""),|i|name.split_at(i))
}
fn file_name(raw:&str)->String {
    let leaf=raw.rsplit(['\\','/']).next().unwrap_or_default().trim();
    let cleaned=clean_filename(leaf);
    let cleaned=cleaned.trim_matches(['.',' ']);
    if cleaned.is_empty() { return "attachment".to_owned(); }
    let (stem,ext)=stem_ext(cleaned);
    let reserved=stem.split('.').next().unwrap_or("").to_ascii_uppercase();
    let prefix=if matches!(reserved.as_str(),"CON"|"PRN"|"AUX"|"NUL"|"COM1"|"COM2"|"COM3"|"COM4"|"COM5"|
        "COM6"|"COM7"|"COM8"|"COM9"|"LPT1"|"LPT2"|"LPT3"|"LPT4"|"LPT5"|"LPT6"|"LPT7"|"LPT8"|"LPT9") {"_"} else {""};
    let secure_ext=truncate_width(ext,24);
    let short=truncate_width(stem,148);
    format!("{prefix}{short}{secure_ext}")
}
fn truncate_width(text:&str,max:usize)->&str {
    let mut cut=text.len().min(max);
    while !text.is_char_boundary(cut) { cut-=1; }
    &text[..cut]
}
fn unique(name:&str,used:&mut BTreeSet<String>)->String {
    if used.insert(name.to_lowercase()) { return name.to_owned(); }
    let (stem,ext)=stem_ext(name);
    let mut n=2;
    loop {
        let candidate=format!("{stem} ({n}){ext}");
        if used.insert(candidate.to_lowercase()) { return candidate; }
        n+=1;
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum OpenPolicy { RevealOnly, ViewRfc822, OpenApprovedDocument }

fn policy_for(name:&str,mime:&str)->OpenPolicy {
    let (_,extension)=stem_ext(name);
    let extension=extension.to_ascii_lowercase();
    if extension==".eml" { return OpenPolicy::ViewRfc822; }
    let mime=mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    // Prefer a native reveal instead of opening arbitrary attachments,
    // extensionless files, executable macros, SVG/HTML, archives or links.
    // This keeps the original protection and errs on the safe side for
    // unknown files; audited compatibility can expand the paired allowlist.
    let allowed=matches!((extension.as_str(),mime.as_str()),
        (".pdf","application/pdf")|(".txt","text/plain")|(".png","image/png")|
        (".jpg" | ".jpeg","image/jpeg")|(".gif","image/gif")|(".webp","image/webp")|
        (".mp3","audio/mpeg")|(".mp4","video/mp4"));
    if allowed {OpenPolicy::OpenApprovedDocument} else {OpenPolicy::RevealOnly}
}
