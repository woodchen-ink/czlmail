//! Decoder for the exact typed mail-sync request plan, not an HTTP client.
//! Only a trusted authenticated transport can supply replies to this layer.
use crate::{Mailbox, mail_store::{Address, EmailMetadata, jmap_id}, mail_sync::{
    Changes, EmailGet, MailRead, MailReply, MailboxGet, WireError,
}};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;
const ZERO_GO_TIME: i64 = -62_135_596_800;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawChanges {
    account_id: String,
    old_state: String,
    new_state: String,
    has_more_changes: bool,
    created: Vec<String>,
    updated: Vec<String>,
    destroyed: Vec<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Get<T> {
    account_id: String,
    state: String,
    list: Vec<T>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Query {
    account_id: String,
    ids: Vec<String>,
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, WireError> {
    serde_json::from_value(value).map_err(|_| WireError::Unexpected)
}

fn matches_invocation(value: Value, name: &str, id: &str) -> Result<Value, WireError> {
    let (method, body, call): (String, Value, String) = decode(value)?;
    if call != id { return Err(WireError::Unexpected); }
    if method == "error" {
        return Err(if body.get("type").and_then(Value::as_str) == Some("cannotCalculateChanges") {
            WireError::CannotCalculateChanges
        } else { WireError::Unexpected });
    }
    if method != name || !body.is_object() { return Err(WireError::Unexpected); }
    Ok(body)
}

/// decode_time is the native UTC/RFC3339 timestamp parser dependency, never
/// an arbitrary user callback. Missing receivedAt preserves Go's zero time.
/// Other HTTP/credential errors are classified by their separate ports.
pub fn decode_mail_reply(
    request: &MailRead<'_>, bytes: &[u8], decode_time: impl Fn(&str) -> Option<i64>,
) -> Result<MailReply, WireError> {
    if bytes.len() > MAX_REPLY_BYTES { return Err(WireError::Unexpected); }
    let mut envelope: Map<String, Value> = serde_json::from_slice(bytes).map_err(|_| WireError::Unexpected)?;
    let mut responses: Vec<Value> = decode(envelope.remove("methodResponses").ok_or(WireError::Unexpected)?)?;
    let expected_count = if matches!(request, MailRead::BootstrapEmails {..}) { 2 } else { 1 };
    if responses.len() != expected_count { return Err(WireError::Unexpected); }
    let first = responses.remove(0);
    match request {
        MailRead::Changes { kind, account, .. } => {
            let name = format!("{}/changes", kind.wire_name());
            let raw: RawChanges = decode(matches_invocation(first, &name, "changes")?)?;
            if raw.account_id != *account { return Err(WireError::Unexpected); }
            Ok(MailReply::Changes(Changes {
                account:raw.account_id, old_state:raw.old_state, new_state:raw.new_state,
                has_more:raw.has_more_changes, created:raw.created, updated:raw.updated, destroyed:raw.destroyed,
            }))
        }
        MailRead::Mailboxes { account, .. } => {
            let raw: Get<RawMailbox> = decode(matches_invocation(first,"Mailbox/get","get")?)?;
            if raw.account_id != *account { return Err(WireError::Unexpected); }
            let rows = raw.list.into_iter().map(RawMailbox::into_local).collect();
            Ok(MailReply::Mailboxes(MailboxGet { account:raw.account_id,state:raw.state,rows }))
        }
        MailRead::Emails { account, .. } => {
            let got = matches_invocation(first,"Email/get","get")?;
            emails(got, account, &decode_time)
        }
        MailRead::BootstrapEmails { account } => {
            let queried: Query = decode(matches_invocation(first,"Email/query","query")?)?;
            if queried.account_id != *account || queried.ids.len() > 500 || queried.ids.iter().any(|id| !jmap_id(id)) {
                return Err(WireError::Unexpected);
            }
            let result = emails(matches_invocation(responses.remove(0),"Email/get","get")?, account, &decode_time)?;
            if let MailReply::Emails(got) = &result {
                let ids = queried.ids.iter().map(String::as_str).collect::<std::collections::HashSet<_>>();
                let mut seen = std::collections::HashSet::new();
                if got.rows.iter().any(|r| !ids.contains(r.id.as_str()) || !seen.insert(r.id.as_str())) {
                    return Err(WireError::Unexpected);
                }
            }
            Ok(result)
        }
    }
}

fn emails(
    body: Value, account: &str, decode_time: &impl Fn(&str) -> Option<i64>,
) -> Result<MailReply, WireError> {
    let raw: Get<RawEmail> = decode(body)?;
    if raw.account_id != account { return Err(WireError::Unexpected); }
    let rows = raw.list.into_iter().map(|e| e.into_local(decode_time)).collect::<Result<_,_>>()?;
    Ok(MailReply::Emails(EmailGet {account:raw.account_id,state:raw.state,rows}))
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawMailbox {
    id: String,
    parent_id: Option<String>,
    name: String,
    role: Option<String>,
    sort_order: i64,
    total_emails: i64,
    unread_emails: i64,
    total_threads: i64,
    unread_threads: i64,
    my_rights: Option<BTreeMap<String, bool>>,
    is_subscribed: bool,
}
impl RawMailbox {
    fn into_local(self) -> Mailbox {
        let rights = self.my_rights.map(|raw| {
            // Same fixed server-known rights as the Go adapter; preserve false.
            ["mayReadItems","mayAddItems","mayRemoveItems","maySetSeen","maySetKeywords",
                "mayCreateChild","mayRename","mayDelete","maySubmit"].into_iter()
                .map(|key| (key.to_owned(),raw.get(key).copied().unwrap_or(false))).collect()
        }).unwrap_or_default();
        Mailbox {
            id:self.id,parent_id:self.parent_id.unwrap_or_default(),name:self.name,
            role:self.role.unwrap_or_default(),kind:String::new(),sort_order:self.sort_order,
            total_emails:self.total_emails,unread_emails:self.unread_emails,total_threads:self.total_threads,
            unread_threads:self.unread_threads,my_rights:Some(rights),is_subscribed:self.is_subscribed,
        }
    }
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct RawAddress { name: Option<String>, email: Option<String> }
fn addresses(values: Option<Vec<Option<RawAddress>>>) -> Vec<Address> {
    values.unwrap_or_default().into_iter().flatten().map(|x| Address { name:x.name.unwrap_or_default(),email:x.email.unwrap_or_default() }).collect()
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RawEmail {
    id: String,
    blob_id: String,
    thread_id: String,
    subject: Option<String>,
    from: Option<Vec<Option<RawAddress>>>,
    to: Option<Vec<Option<RawAddress>>>,
    cc: Option<Vec<Option<RawAddress>>>,
    bcc: Option<Vec<Option<RawAddress>>>,
    reply_to: Option<Vec<Option<RawAddress>>>,
    sent_at: Option<String>,
    received_at: Option<String>,
    size: i64,
    preview: Option<String>,
    has_attachment: bool,
    message_id: Option<Vec<String>>,
    in_reply_to: Option<Vec<String>>,
    mailbox_ids: Option<BTreeMap<String, bool>>,
    keywords: Option<BTreeMap<String, bool>>,
    body_structure: Option<Part>,
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Part {
    #[serde(rename = "type")]
    mime: Option<String>,
    name: Option<String>,
    disposition: Option<String>,
    sub_parts: Option<Vec<Part>>,
}
fn attachment_projection(root: &Part) -> Result<(bool, bool, Vec<String>), WireError> {
    let kind = root.mime.as_deref().unwrap_or("").to_ascii_lowercase();
    let signed = matches!(kind.as_str(), "multipart/signed"|"application/pkcs7-mime"|"application/x-pkcs7-mime");
    let mut names = vec![];
    let mut any = false;
    let mut seen = 0usize;
    let mut stack = vec![root];
    while let Some(part) = stack.pop() {
        seen += 1;
        if seen > 4096 { return Err(WireError::Unexpected); }
        if let Some(children) = part.sub_parts.as_ref().filter(|x| !x.is_empty()) {
            stack.extend(children.iter().rev());
            continue;
        }
        let kind = part.mime.as_deref().unwrap_or("").to_ascii_lowercase();
        if matches!(kind.as_str(),"application/pkcs7-signature"|"application/x-pkcs7-signature") ||
            kind.starts_with("multipart/") {
            continue;
        }
        let is_attachment = match part.disposition.as_deref().unwrap_or("").to_ascii_lowercase().as_str() {
            "attachment" => true, "inline" => false, _ => !kind.starts_with("text/"),
        };
        if is_attachment {
            any = true;
            if let Some(name) = part.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                names.push(name.to_owned());
            }
        }
    }
    Ok((signed,any,names))
}
fn optional_time(value: Option<String>, parse: &impl Fn(&str) -> Option<i64>) -> Result<Option<i64>,WireError> {
    value.map(|value| parse(&value).ok_or(WireError::Unexpected)).transpose()
}
fn first(values: Option<Vec<String>>) -> String {
    values.unwrap_or_default().into_iter().next().unwrap_or_default()
}
fn keys(values: Option<BTreeMap<String, bool>>) -> Vec<String> {
    values.unwrap_or_default().into_iter().filter_map(|(key, yes)| yes.then_some(key)).collect()
}

impl RawEmail {
    fn into_local(self, parse: &impl Fn(&str) -> Option<i64>) -> Result<EmailMetadata,WireError> {
        let (signed, has_attachment, attachment_names) = match self.body_structure {
            Some(part) => {
                let (signed, real_attachment, names) = attachment_projection(&part)?;
                (signed, self.has_attachment && (!signed || real_attachment), Some(names))
            }
            None => (false,self.has_attachment,None),
        };
        Ok(EmailMetadata {
            id:self.id,blob_id:self.blob_id,thread_id:self.thread_id,subject:self.subject.unwrap_or_default(),
            from:addresses(self.from),to:addresses(self.to),cc:addresses(self.cc),
            bcc:addresses(self.bcc),reply_to:addresses(self.reply_to),
            sent_at:optional_time(self.sent_at,parse)?,
            received_at:optional_time(self.received_at,parse)?.unwrap_or(ZERO_GO_TIME),
            size:self.size,preview:self.preview.unwrap_or_default(),has_attachment,signed,attachment_names,
            message_id:first(self.message_id),in_reply_to:first(self.in_reply_to),
            mailbox_ids:keys(self.mailbox_ids),keywords:keys(self.keywords),
        })
    }
}
