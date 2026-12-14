//! Draft/autosave and submission planning, for the unchanged client wire
//! contract. Nothing here sends, signs, opens attachments, or deletes mail.
use crate::{legacy_config::simple_fold_equal, mail_store::jmap_id, session_lifecycle::{RoutePlan, SessionSet}};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value, json};

const CORE: &str = "urn:ietf:params:jmap:core";
const MAIL: &str = "urn:ietf:params:jmap:mail";
const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
const MAX_SEPARATE: usize = 100;

fn null_default<'de, D, T>(de: D) -> Result<T,D::Error>
where D: Deserializer<'de>, T: Deserialize<'de> + Default {
    Ok(Option::<T>::deserialize(de)?.unwrap_or_default())
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Recipient {
    #[serde(deserialize_with="null_default")]
    pub name: String,
    #[serde(deserialize_with="null_default")]
    pub email: String,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default,rename_all="camelCase")]
pub struct AttachmentRef {
    pub blob_id: String,
    #[serde(rename="type")]
    pub mime: String,
    pub name: String,
    pub cid: String,
}

#[derive(Default, Deserialize)]
#[serde(default,rename_all="camelCase")]
pub struct ComposeRequest {
    pub account_id: String,
    pub identity_id: String,
    #[serde(deserialize_with="null_default")]
    pub to: Vec<Recipient>,
    #[serde(deserialize_with="null_default")]
    pub cc: Vec<Recipient>,
    #[serde(deserialize_with="null_default")]
    pub bcc: Vec<Recipient>,
    pub subject: String,
    pub text_body: String,
    #[serde(rename="htmlBody")]
    pub html_body: String,
    pub in_reply_to: String,
    #[serde(deserialize_with="null_default")]
    pub references: Vec<String>,
    #[serde(deserialize_with="null_default")]
    pub attachments: Vec<AttachmentRef>,
    pub draft_id: String,
    pub draft_account_id: String,
    pub request_read_receipt: bool,
    pub send_at: String,
    pub send_separately: bool,
    pub sign: bool,
}

pub struct AcceptedIdentity {
    pub id: String,
    pub name: String,
    pub email: String,
}
pub struct DraftContext<'a> {
    pub drafts: &'a str,
    pub sent: Option<&'a str>,
    pub identity: Option<&'a AcceptedIdentity>,
    pub submission: bool,
    /// None when the account does not advertise FUTURERELEASE.
    pub max_delayed_seconds: Option<i64>,
    pub now_epoch_nanos: i128,
    pub now_rfc3339: &'a str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DraftError {
    NotSignedIn, NoSubmission, NoIdentity, MissingIdentity, NoRecipients, NoDraftMailbox,
    InvalidSchedule, PastSchedule, BeyondServerLimit, TooManyRecipients, InvalidLocalRoute,
    UnexpectedReply, Rejected,
}
impl DraftError {
    pub fn wire_code(self) -> &'static str {
        match self {
            Self::NotSignedIn => "2002", Self::NoSubmission => "1103",
            Self::NoIdentity => "1120", Self::MissingIdentity => "1126",
            Self::NoRecipients => "1121", Self::NoDraftMailbox => "1122",
            Self::InvalidSchedule => "2090", Self::PastSchedule => "1123",
            Self::BeyondServerLimit => "1124", Self::TooManyRecipients => "2091",
            Self::InvalidLocalRoute | Self::UnexpectedReply => "1104", Self::Rejected => "1103",
        }
    }
}

pub struct OldDraft { pub account_id: String, pub id: String }
pub struct SavePlan {
    pub request: Value,
    pub account_id: String,
    pub prior: Option<OldDraft>,
    pub attachment_refs: Vec<AttachmentRef>,
    server_account: String,
}
pub struct SubmissionPlan {
    pub account_id: String,
    pub deliveries: Vec<Delivery>,
    pub prior: Option<OldDraft>,
}
pub enum Delivery {
    Direct(DirectDelivery),
    /// Requires the original server MIME assembly/import/sign pipeline and a
    /// vetted signer. No ordinary unsigned delivery is emitted when requested.
    Signed(SigningPlan),
}
pub struct DirectDelivery { pub request: Value, server_account: String }
pub struct SigningPlan {
    pub create_temporary_draft: Value,
    pub envelope: Option<Value>,
    pub identity_id: String,
    pub drafts: String,
    pub sent: Option<String>,
}
pub struct CreatedDraft { pub id: String }
pub struct Submitted { pub submission_id: String }

fn get_server_account(sessions: &SessionSet, local: &str) -> Result<String,DraftError> {
    let RoutePlan::Ready {server_account,..} = sessions.route(local,0) else {
        return Err(DraftError::NotSignedIn);
    };
    if !jmap_id(server_account) { return Err(DraftError::InvalidLocalRoute); }
    Ok(server_account.to_owned())
}
fn old_draft(req: &ComposeRequest) -> Option<OldDraft> {
    (!req.draft_id.is_empty()).then(|| OldDraft {
        account_id: if req.draft_account_id.is_empty() { req.account_id.clone() }
                    else { req.draft_account_id.clone() },
        id:req.draft_id.clone(),
    })
}
fn identity<'a>(req: &ComposeRequest, ctx: &DraftContext<'a>) -> Option<&'a AcceptedIdentity> {
    ctx.identity.filter(|i| i.id == req.identity_id && !i.email.is_empty())
}
fn schedule(req: &ComposeRequest, parse: &impl Fn(&str) -> Option<i128>) -> Result<Option<i128>,DraftError> {
    if req.send_at.is_empty() { return Ok(None); }
    Ok(Some(parse(&req.send_at).ok_or(DraftError::InvalidSchedule)?))
}

fn email_create(
    req: &ComposeRequest,
    ctx: &DraftContext<'_>,
    delivery_to: &[Recipient], delivery_cc: &[Recipient], delivery_bcc: &[Recipient],
) -> Value {
    let from = identity(req,ctx).map(|person| vec![Recipient {name:person.name.clone(),email:person.email.clone()}]);
    let mut values = Map::new();
    let mut msg = Map::from_iter([
        ("mailboxIds".to_owned(), Value::Object(Map::from_iter([(ctx.drafts.to_owned(),Value::Bool(true))]))),
        ("keywords".to_owned(),json!({"$draft":true,"$seen":true})),
        ("subject".to_owned(),json!(req.subject)),
        ("sentAt".to_owned(),json!(ctx.now_rfc3339)),
    ]);
    if let Some(from) = &from {
        msg.insert("from".to_owned(),json!(from));
    }
    for (name, addresses) in [("to",delivery_to),("cc",delivery_cc),("bcc",delivery_bcc)] {
        if !addresses.is_empty() { msg.insert(name.to_owned(),json!(addresses)); }
    }
    if !req.in_reply_to.is_empty() { msg.insert("inReplyTo".to_owned(),json!([req.in_reply_to])); }
    if !req.references.is_empty() { msg.insert("references".to_owned(),json!(req.references)); }
    if !req.text_body.is_empty() {
        values.insert("text".to_owned(),json!({"value":req.text_body}));
        msg.insert("textBody".to_owned(),json!([{"partId":"text","type":"text/plain"}]));
    }
    if !req.html_body.is_empty() {
        values.insert("html".to_owned(),json!({"value":req.html_body}));
        msg.insert("htmlBody".to_owned(),json!([{"partId":"html","type":"text/html"}]));
    }
    msg.insert("bodyValues".to_owned(),Value::Object(values));
    let refs: Vec<_> = req.attachments.iter().filter(|a| !a.blob_id.is_empty()).map(|a| {
        let mut part = Map::from_iter([
            ("blobId".to_owned(),json!(a.blob_id)),("type".to_owned(),json!(a.mime)),
            ("name".to_owned(),json!(a.name)),
            ("disposition".to_owned(),json!(if a.cid.is_empty() {"attachment"} else {"inline"})),
        ]);
        if !a.cid.is_empty() { part.insert("cid".to_owned(),json!(a.cid.trim_matches(['<','>']))); }
        Value::Object(part)
    }).collect();
    if !refs.is_empty() { msg.insert("attachments".to_owned(),json!(refs)); }
    if req.request_read_receipt {
        if let Some(person) = identity(req,ctx) {
            msg.insert("header:Disposition-Notification-To:asText".to_owned(),json!(person.email));
        }
    }
    Value::Object(msg)
}

fn create_call(account: &str, message: Value) -> Value {
    json!(["Email/set",{"accountId":account,"create":{"draft":message}},"create"])
}
fn validate_mailbox(ctx: &DraftContext<'_>) -> Result<(), DraftError> {
    if ctx.drafts.is_empty() { return Err(DraftError::NoDraftMailbox); }
    if !jmap_id(ctx.drafts) || ctx.sent.is_some_and(|sent| !sent.is_empty() && !jmap_id(sent)) {
        return Err(DraftError::InvalidLocalRoute);
    }
    Ok(())
}

pub fn plan_save(
    sessions: &SessionSet, request: ComposeRequest, ctx: &DraftContext<'_>,
    parse: impl Fn(&str) -> Option<i128>,
) -> Result<SavePlan,DraftError> {
    let server = get_server_account(sessions,&request.account_id)?;
    validate_mailbox(ctx)?;
    // Legacy validates a supplied scheduled date, then clears it for drafts.
    schedule(&request,&parse)?;
    let message = email_create(&request,ctx,&request.to,&request.cc,&request.bcc);
    let prior = old_draft(&request);
    let call = create_call(&server,message);
    Ok(SavePlan {
        request:json!({"using":[CORE,MAIL],"methodCalls":[call]}),
        account_id:request.account_id, prior, attachment_refs:request.attachments,
        server_account:server,
    })
}

pub fn plan_send(
    sessions: &SessionSet, request: ComposeRequest, ctx: &DraftContext<'_>,
    parse: impl Fn(&str) -> Option<i128>,
) -> Result<SubmissionPlan,DraftError> {
    let server = get_server_account(sessions,&request.account_id)?;
    let scheduled = schedule(&request,&parse)?;
    if !ctx.submission { return Err(DraftError::NoSubmission); }
    if request.identity_id.is_empty() { return Err(DraftError::NoIdentity); }
    let person = identity(&request,ctx).ok_or(DraftError::MissingIdentity)?;
    let recipient_count = request.to.len()+request.cc.len()+request.bcc.len();
    if recipient_count == 0 { return Err(DraftError::NoRecipients); }
    validate_mailbox(ctx)?;
    if request.send_separately && recipient_count > MAX_SEPARATE { return Err(DraftError::TooManyRecipients); }
    let hold = scheduled.map(|at| {
        let seconds = at.checked_sub(ctx.now_epoch_nanos).ok_or(DraftError::InvalidSchedule)? / 1_000_000_000;
        if seconds <= 0 { return Err(DraftError::PastSchedule); }
        if ctx.max_delayed_seconds.is_none_or(|max| seconds > i128::from(max)) {
            return Err(DraftError::BeyondServerLimit);
        }
        Ok(seconds.to_string())
    }).transpose()?;
    let one = |to: &[Recipient], cc: &[Recipient], bcc: &[Recipient]| {
        let message = email_create(&request,ctx,to,cc,bcc);
        let envelope = if hold.is_some() || (request.sign && !bcc.is_empty()) {
            let mut sender = Map::from_iter([("email".to_owned(),json!(person.email))]);
            if let Some(hold) = &hold { sender.insert("parameters".to_owned(),json!({"HOLDFOR":hold})); }
            let recipients: Vec<_> = to.iter().chain(cc).chain(bcc).map(|r| json!({"email":r.email})).collect();
            Some(json!({"mailFrom":sender,"rcptTo":recipients}))
        } else { None };
        let create = create_call(&server,message);
        if request.sign {
            return Delivery::Signed(SigningPlan {
                create_temporary_draft:json!({"using":[CORE,MAIL],"methodCalls":[create]}),
                envelope,identity_id:request.identity_id.clone(),drafts:ctx.drafts.to_owned(),
                sent:ctx.sent.filter(|s| !s.is_empty()).map(str::to_owned),
            });
        }
        let mut patch = Map::from_iter([
            ("keywords/$draft".to_owned(),Value::Null),
            (format!("mailboxIds/{}",ctx.drafts),Value::Null),
        ]);
        if let Some(sent) = ctx.sent.filter(|s| !s.is_empty()) {
            patch.insert(format!("mailboxIds/{sent}"),Value::Bool(true));
        }
        let mut submission = Map::from_iter([
            ("identityId".to_owned(),json!(request.identity_id)),
            ("emailId".to_owned(),json!("#draft")),
        ]);
        if let Some(envelope) = envelope { submission.insert("envelope".to_owned(),envelope); }
        Delivery::Direct(DirectDelivery {
            request:json!({"using":[CORE,MAIL,SUBMISSION],"methodCalls":[
                create,["EmailSubmission/set",{
                    "accountId":server,"create":{"sub":submission},"onSuccessUpdateEmail":{"#sub":patch},
                },"submit"]
            ]}),server_account:server.clone(),
        })
    };
    let deliveries = if request.send_separately {
        request.to.iter().chain(&request.cc).chain(&request.bcc)
            .map(|recipient| one(std::slice::from_ref(recipient),&[],&[])).collect()
    } else {
        vec![one(&request.to,&request.cc,&request.bcc)]
    };
    Ok(SubmissionPlan {account_id:request.account_id.clone(),deliveries,prior:old_draft(&request)})
}

fn successful_create(
    entry: &Value, server: &str, method: &str, call: &str, key: &str,
) -> Result<String,DraftError> {
    let Some([name, body, id]) = entry.as_array().map(Vec::as_slice) else {
        return Err(DraftError::UnexpectedReply);
    };
    if id.as_str() != Some(call) { return Err(DraftError::UnexpectedReply); }
    if name.as_str() == Some("error") { return Err(DraftError::Rejected); }
    if name.as_str() != Some(method) || body["accountId"].as_str() != Some(server) {
        return Err(DraftError::UnexpectedReply);
    }
    if let Some(errors) = body["notCreated"].as_object() {
        if errors.values().any(|value| !value.is_null()) { return Err(DraftError::Rejected); }
    }
    body["created"][key]["id"].as_str().filter(|id| jmap_id(id))
        .map(str::to_owned).ok_or(DraftError::UnexpectedReply)
}

impl SavePlan {
    /// Preserves the previous draft until the new ID has been acknowledged.
    pub fn acknowledge(&self, reply: &Value) -> Result<CreatedDraft,DraftError> {
        let Some([entry]) = reply["methodResponses"].as_array().map(Vec::as_slice) else {
            return Err(DraftError::UnexpectedReply);
        };
        Ok(CreatedDraft {id:successful_create(entry,&self.server_account,"Email/set","create","draft")?})
    }
}
impl DirectDelivery {
    pub fn acknowledge(&self, reply: &Value) -> Result<Submitted,DraftError> {
        // Follow-up Email/set can be present for onSuccessUpdateEmail.
        let Some([created, sent, ..]) = reply["methodResponses"].as_array().map(Vec::as_slice) else {
            return Err(DraftError::UnexpectedReply);
        };
        successful_create(created,&self.server_account,"Email/set","create","draft")?;
        Ok(Submitted {
            submission_id:successful_create(sent,&self.server_account,"EmailSubmission/set","submit","sub")?,
        })
    }
}

/// Go-compatible rebinding of attachment references after a new draft has been
/// acknowledged. If alignment is ambiguous preserve the original reference.
pub fn rebind_attachments(sent: &[AttachmentRef], got: &[AttachmentRef]) -> Vec<AttachmentRef> {
    fn cid(r: &AttachmentRef) -> &str { r.cid.trim_matches(['<','>']) }
    let mut out = sent.to_vec();
    let mut used = vec![false;got.len()];
    let mut done = vec![false;sent.len()];
    for match_type in [true,false] {
        for (i, a) in sent.iter().enumerate() {
            if done[i] || a.blob_id.is_empty() { continue; }
            for (j, b) in got.iter().enumerate() {
                if used[j] || b.blob_id.is_empty() || cid(a) != cid(b) ||
                    a.name != b.name || (match_type && !simple_fold_equal(&a.mime,&b.mime)) { continue; }
                out[i].blob_id.clone_from(&b.blob_id);
                used[j] = true;
                done[i] = true;
                break;
            }
        }
    }
    for inline in [false,true] {
        let pending = sent.iter().enumerate().filter(|(i,a)|
            !done[*i] && !a.blob_id.is_empty() && (cid(a).is_empty() != inline)).collect::<Vec<_>>();
        let free = got.iter().enumerate().filter(|(i,a)|
            !used[*i] && !a.blob_id.is_empty() && (cid(a).is_empty() != inline)).collect::<Vec<_>>();
        if pending.len() != free.len() || !pending.iter().zip(&free).all(|((_,a),(_,b))|
            simple_fold_equal(&a.mime,&b.mime)) { continue; }
        for ((i,_),(j,b)) in pending.into_iter().zip(free) {
            out[i].blob_id.clone_from(&b.blob_id);
            used[j] = true;
        }
    }
    out
}
