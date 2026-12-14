//! On-demand JMAP body fetch, with the legacy bounded batch/row shapes.
//! HTML remains inert cache data. No rendering, navigation, attachment
//! download or unsubscribe/receipt action is performed by this module.
use crate::mail_store::jmap_id;
use crate::mail_sync::WireError;
use serde::{Deserialize,Serialize};
use serde_json::{Value,json};
use std::collections::{BTreeMap,BTreeSet};

pub const BODY_BATCH:usize=10;
pub const MAX_BODY_VALUE_BYTES:usize=1<<20;
pub(crate) const MAX_REPLY:usize=32*1024*1024;

#[derive(Default,Serialize)]
#[serde(rename_all="camelCase")]
pub struct UnsubscribeHints {
    pub http:String,
    pub mailto:String,
    pub one_click:bool,
    pub receipt_to:String,
}
impl UnsubscribeHints {
    pub fn is_empty(&self)->bool {
        self.http.is_empty() && self.mailto.is_empty() && self.receipt_to.is_empty() && !self.one_click
    }
}

#[derive(Serialize)]
#[serde(rename_all="camelCase")]
pub struct CachedAttachment {
    pub blob_id:String,
    pub part_id:String,
    pub name:String,
    #[serde(rename="type")]
    pub mime:String,
    pub size:i64,
    pub cid:String,
    pub inline:bool,
}

pub struct CachedBody {
    pub id:String,
    pub text:String,
    pub untrusted_html:String,
    pub untrusted_structure:Value,
    pub attachments:Vec<CachedAttachment>,
    pub hints:UnsubscribeHints,
}

/// Required for old HTML-only search/body parity. Use a local audited
/// converter with no external fetches or active execution, or fail closed.
pub trait InertHtmlText {
    fn text_only(&self, html:&str) -> Result<String,WireError>;
}

pub struct BodyRequest<'a> {server_account:&'a str,ids:&'a [String]}
impl<'a> BodyRequest<'a> {
    pub fn new(server_account:&'a str,ids:&'a [String])->Result<Self,WireError> {
        if !jmap_id(server_account) || ids.is_empty() || ids.len()>BODY_BATCH ||
            ids.iter().any(|id| !jmap_id(id)) {
            return Err(WireError::Unexpected);
        }
        Ok(Self {server_account,ids})
    }
    pub fn server_account(&self) -> &str { self.server_account }
    pub fn wire(&self) -> Value {
        json!({
            "using":["urn:ietf:params:jmap:core","urn:ietf:params:jmap:mail"],
            "methodCalls":[["Email/get",{
                "accountId":self.server_account,"ids":self.ids,
                "properties":["id","bodyStructure","textBody","htmlBody","bodyValues","attachments","headers"],
                "fetchTextBodyValues":true,"fetchHTMLBodyValues":true,"maxBodyValueBytes":MAX_BODY_VALUE_BYTES,
            },"body"]],
        })
    }
    pub fn decode(&self, bytes:&[u8], converter:&impl InertHtmlText)->Result<Vec<CachedBody>,WireError> {
        if bytes.len()>MAX_REPLY { return Err(WireError::Unexpected); }
        let outer:Value=serde_json::from_slice(bytes).map_err(|_| WireError::Unexpected)?;
        let Some([response])=outer["methodResponses"].as_array().map(Vec::as_slice)
            else { return Err(WireError::Unexpected); };
        let Some([name,body,call])=response.as_array().map(Vec::as_slice)
            else { return Err(WireError::Unexpected); };
        if name.as_str()!=Some("Email/get") || call.as_str()!=Some("body") ||
            body["accountId"].as_str()!=Some(self.server_account) {
            return Err(WireError::Unexpected);
        }
        let list:Vec<RawBody>=serde_json::from_value(body["list"].clone()).map_err(|_| WireError::Unexpected)?;
        if list.len()>self.ids.len() { return Err(WireError::Unexpected); }
        let pending=self.ids.iter().map(String::as_str).collect::<BTreeSet<_>>();
        let mut seen=BTreeSet::new();
        let mut output=Vec::with_capacity(list.len());
        for raw in list {
            if !pending.contains(raw.id.as_str()) || !seen.insert(raw.id.clone()) { return Err(WireError::Unexpected); }
            output.push(raw.into_local(converter)?);
        }
        Ok(output)
    }
}

#[derive(Default,Deserialize)]
#[serde(default,rename_all="camelCase")]
struct Part {
    part_id:Option<String>,
    blob_id:Option<String>,
    name:Option<String>,
    #[serde(rename="type")]
    mime:Option<String>,
    disposition:Option<String>,
    cid:Option<String>,
    size:Option<i64>,
}
#[derive(Default,Deserialize)]
#[serde(default)]
struct BodyValue { value:String }
#[derive(Default,Deserialize)]
#[serde(default)]
struct Header { name:String,value:String }
#[derive(Default,Deserialize)]
#[serde(default,rename_all="camelCase")]
struct RawBody {
    id:String,
    body_structure:Option<Value>,
    text_body:Option<Vec<Option<Part>>>,
    html_body:Option<Vec<Option<Part>>>,
    body_values:Option<BTreeMap<String,Option<BodyValue>>>,
    attachments:Option<Vec<Option<Part>>>,
    headers:Option<Vec<Option<Header>>>,
}
impl RawBody {
    fn into_local(self,converter:&impl InertHtmlText) -> Result<CachedBody,WireError> {
        let values=self.body_values.unwrap_or_default();
        let mut text=join(&values,self.text_body,"text/plain")?;
        let html=join(&values,self.html_body,"text/html")?;
        if text.is_empty() && !html.is_empty() { text=converter.text_only(&html)?; }
        if text.len()>MAX_BODY_VALUE_BYTES*2 { return Err(WireError::Unexpected); }
        let attachments=self.attachments.unwrap_or_default().into_iter().flatten().filter_map(|part|{
            let blob=part.blob_id?;
            if blob.is_empty() { return None; }
            let cid=part.cid.as_deref().unwrap_or("").trim_matches(['<','>']).to_owned();
            let inline=!cid.is_empty() && part.disposition.as_deref()!=Some("attachment");
            Some(CachedAttachment{
                blob_id:blob,part_id:part.part_id.unwrap_or_default(),name:part.name.unwrap_or_default(),
                mime:part.mime.unwrap_or_default().to_lowercase(),size:part.size.unwrap_or(0),cid,inline,
            })
        }).collect();
        Ok(CachedBody {id:self.id,text,untrusted_html:html,
            untrusted_structure:self.body_structure.unwrap_or_else(|| json!({})),
            attachments,hints:hints(self.headers.unwrap_or_default())})
    }
}
fn join(values:&BTreeMap<String,Option<BodyValue>>,parts:Option<Vec<Option<Part>>>,kind:&str)
    ->Result<String,WireError> {
    let mut text=String::new();
    for part in parts.unwrap_or_default().into_iter().flatten() {
        if !part.mime.as_deref().unwrap_or("").eq_ignore_ascii_case(kind) { continue; }
        let Some(id)=part.part_id.as_deref().filter(|s| !s.is_empty()) else { continue; };
        let Some(Some(value))=values.get(id) else { continue; };
        if value.value.len()>MAX_BODY_VALUE_BYTES ||
            text.len().saturating_add(value.value.len()).saturating_add(1)>2*MAX_BODY_VALUE_BYTES {
            return Err(WireError::Unexpected);
        }
        if !text.is_empty() { text.push('\n'); }
        text.push_str(&value.value);
    }
    Ok(text)
}
fn unfold(value:&str)->String { value.split_whitespace().collect::<Vec<_>>().join(" ") }
fn receipt_address(value:&str)->String {
    let candidate=if let Some((_,after))=value.rsplit_once('<') {
        after.split_once('>').map_or(value,|(inside,_)| inside)
    } else { value };
    let first=candidate.split(',').next().unwrap_or("").trim();
    if !first.contains('@') || first.contains([' ','<','>']) { String::new() }
    else { first.to_owned() }
}
fn hints(headers:Vec<Option<Header>>)->UnsubscribeHints {
    let mut out=UnsubscribeHints::default();
    let mut one_click=false;
    for header in headers.into_iter().flatten() {
        let value=unfold(&header.value);
        match header.name.to_ascii_lowercase().as_str() {
            "list-unsubscribe" => {
                for raw in value.split(',') {
                    let part=raw.trim();
                    let part=part.strip_prefix('<').unwrap_or(part);
                    let part=part.strip_suffix('>').unwrap_or(part);
                    let lower=part.to_ascii_lowercase();
                    if out.http.is_empty() && (lower.starts_with("https://") || lower.starts_with("http://")) {
                        out.http=part.to_owned();
                    } else if out.mailto.is_empty() && lower.starts_with("mailto:") {
                        out.mailto=part.to_owned();
                    }
                }
            }
            "list-unsubscribe-post" => one_click=value.to_ascii_lowercase().contains("list-unsubscribe=one-click"),
            "disposition-notification-to" if out.receipt_to.is_empty() => out.receipt_to=receipt_address(&value),
            _ => {}
        }
    }
    out.one_click=one_click && out.http.to_ascii_lowercase().starts_with("https://");
    out
}
