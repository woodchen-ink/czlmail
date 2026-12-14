//! Bind the typed mail sync/read and mutation layers to an already
//! authenticated JMAP session. The native TLS/credential connector is an
//! injected dependency; there is no listener, network client, or IPC here.
use crate::{
    local_id, split_id,
    mail_body::{BodyRequest,CachedBody,InertHtmlText},
    mail_store::{SessionWriteGate,apply_inventory,snapshot_inventory_candidates},
    mail_codec::decode_mail_reply,
    mail_store::jmap_id,
    mail_sync::{MailRead,MailReply,MailTransport,WireError},
    session_catalog::SessionCatalog,
};
use serde::Deserialize;
use serde_json::{Value,json};
use std::collections::BTreeSet;

const CORE:&str="urn:ietf:params:jmap:core";
const MAIL:&str="urn:ietf:params:jmap:mail";
const MAX_RESULT:usize=16*1024*1024;
const QUERY_LIMIT:usize=5000;
const MAX_RECONCILE:usize=1_000_000;
pub const REQUEST_TIMEOUT_MS:u64=30_000;

pub struct WireResponse { pub status:u16,pub body:Vec<u8> }
pub trait BoundHttp {
    /// Native owner must verify the exact active authenticated generation,
    /// bound TLS origin, no cross-origin redirects or credential forwarding,
    /// owned profile and cancellation. Bound the decoded stream before allocating
    /// bytes; request body/result and credential are never logged.
    fn post(
        &mut self, sign_in:&str,generation:u64,endpoint:&str,body:&Value,timeout_ms:u64,max_response_bytes:usize,
    ) -> Result<WireResponse,WireError>;
}

pub struct ReconcileProof {
    account:String,
    generation:u64,
    expected_email_state:String,
    existing_ids:BTreeSet<String>,
    server_ids:BTreeSet<String>,
}
impl ReconcileProof {
    pub(crate) fn into_parts(self) -> (String,u64,String,BTreeSet<String>,BTreeSet<String>) {
        (self.account,self.generation,self.expected_email_state,self.existing_ids,self.server_ids)
    }
}
pub trait ReconcileStore {
    fn snapshot(&mut self, local_account:&str,generation:u64) -> Result<(String,BTreeSet<String>),WireError>;
    /// Accept only complete, same-account proof with the original state still
    /// current; detach/replaced generation and changed cursor must refuse.
    fn apply_reconcile(&mut self, proof:ReconcileProof) -> Result<(),WireError>;
}

/// Owner supplies the same cache/database through a separate, exclusively
/// owned connection (no outstanding transaction on the coordinator connection).
pub struct SqliteReconcile<'a> { db:&'a mut rusqlite::Connection, gate:&'a SessionWriteGate }
impl<'a> SqliteReconcile<'a> {
    pub fn new(db:&'a mut rusqlite::Connection,gate:&'a SessionWriteGate) -> Self { Self {db,gate} }
}
impl ReconcileStore for SqliteReconcile<'_> {
    fn snapshot(&mut self, account:&str,generation:u64) -> Result<(String,BTreeSet<String>),WireError> {
        snapshot_inventory_candidates(self.db,self.gate,account,generation).map_err(|_| WireError::Unavailable)
    }
    fn apply_reconcile(&mut self, proof:ReconcileProof) -> Result<(),WireError> {
        apply_inventory(self.db,self.gate,proof).map(|_| ()).map_err(|_| WireError::Unavailable)
    }
}

pub struct NativeMailAdapter<'a,H,R,F> {
    catalog:&'a mut SessionCatalog,
    http:&'a mut H,
    reconcile:&'a mut R,
    clock_decoder:F,
}
impl<'a,H:BoundHttp,R:ReconcileStore,F:Fn(&str)->Option<i64>> NativeMailAdapter<'a,H,R,F> {
    pub fn new(catalog:&'a mut SessionCatalog,http:&'a mut H,reconcile:&'a mut R,clock_decoder:F)->Self {
        Self {catalog,http,reconcile,clock_decoder}
    }
    fn owns_server(&self, server:&str) -> bool {
        jmap_id(server) && self.catalog.current().accounts.get(server)
            .is_some_and(|account| account.account_capabilities.contains_key(MAIL))
    }
    fn post(&mut self, request:&Value) -> Result<Vec<u8>,WireError> {
        self.post_with_limit(request,MAX_RESULT,REQUEST_TIMEOUT_MS)
    }
    fn post_with_limit(&mut self,request:&Value,max_response_bytes:usize,timeout_ms:u64)->Result<Vec<u8>,WireError> {
        let raw=self.http.post(self.catalog.prefix(),self.catalog.generation(),
            &self.catalog.current().api_url,request,timeout_ms.min(REQUEST_TIMEOUT_MS),max_response_bytes)?;
        if raw.status==401 { return Err(WireError::Unauthorized); }
        if raw.status!=200 { return Err(WireError::Unavailable); }
        if raw.body.len()>max_response_bytes { return Err(WireError::Unexpected); }
        let parsed:Value=serde_json::from_slice(&raw.body).map_err(|_| WireError::Unexpected)?;
        if let Some(state)=parsed["sessionState"].as_str() {
            self.catalog.note_state(state);
        }
        Ok(raw.body)
    }

    pub fn email_set_ack(
        &mut self, sign_in:&str,generation:u64,local_account:&str,wire:&Value,
    ) -> Result<Vec<u8>,WireError> {
        let (prefix,account)=split_id(local_account);
        if prefix!=sign_in || prefix!=self.catalog.prefix() || generation!=self.catalog.generation() ||
            !self.owns_server(account) || self.catalog.current().accounts.get(account).is_none_or(|a| a.is_read_only) {
            return Err(WireError::Stopped);
        }
        // This entry only accepts the existing typed mail mutation writer,
        // not arbitrary commands or self-selected account overrides.
        let Some([entry])=wire["methodCalls"].as_array().map(Vec::as_slice) else { return Err(WireError::Unexpected); };
        let Some([name,args,id])=entry.as_array().map(Vec::as_slice) else { return Err(WireError::Unexpected); };
        let fields=args.as_object().ok_or(WireError::Unexpected)?;
        if name.as_str()!=Some("Email/set") || id.as_str()!=Some("mutation") || fields.len()!=2 ||
            args["accountId"].as_str()!=Some(account) || !args["update"].is_object() {
            return Err(WireError::Unexpected);
        }
        self.post(wire)
    }

    /// Fetch body data only for a currently authorized native route.
    pub fn fetch_body(
        &mut self, local_account:&str,generation:u64, request:&BodyRequest<'_>,
        converter:&impl InertHtmlText,
    ) -> Result<Vec<CachedBody>,WireError> {
        let (prefix,account)=split_id(local_account);
        if prefix!=self.catalog.prefix() || generation!=self.catalog.generation()
            || account!=request.server_account() || !self.owns_server(account) {
            return Err(WireError::Stopped);
        }
        let raw=self.post_with_limit(&request.wire(),crate::mail_body::MAX_REPLY,REQUEST_TIMEOUT_MS)?;
        request.decode(&raw,converter)
    }

    fn account_for<'b>(&self,local:&'b str,generation:u64)->Result<&'b str,WireError> {
        let (prefix,account)=split_id(local);
        if prefix!=self.catalog.prefix() || generation!=self.catalog.generation()
            || !self.owns_server(account) {
            return Err(WireError::Stopped);
        }
        Ok(account)
    }

    /// Legacy sparse history: server sorts by receivedAt; candidates are
    /// hydrated only if missing in the scoped v15 cache. Empty unread scope
    /// must not become a query on the entire account.
    pub fn query_mail_page(
        &mut self,local:&str,generation:u64,scope:crate::mail_fill::PageScope<'_>,
        position:i64,limit:usize,budget_ms:u64,
    )->Result<Vec<String>,WireError> {
        let account=self.account_for(local,generation)?;
        let query=crate::mail_fill::PageQuery::new(account,scope,position,limit)?;
        let Some(query)=query else { return Ok(vec![]); };
        if budget_ms==0 { return Err(WireError::Unavailable); }
        let raw=self.post_with_limit(&query.wire(),MAX_RESULT,budget_ms)?;
        query.decode(&raw)
    }

    pub fn query_mail_history(
        &mut self,local:&str,generation:u64,mailbox:&str,position:i64,limit:usize,budget_ms:u64,
    )->Result<(Vec<String>,u64),WireError>{
        let account=self.account_for(local,generation)?;
        let page=crate::mail_fill::PageQuery::new(account,crate::mail_fill::PageScope::Mailbox(mailbox),position,limit)?
            .ok_or(WireError::Unexpected)?.require_total();
        if budget_ms==0{return Err(WireError::Unavailable);}
        let raw=self.post_with_limit(&page.wire(),MAX_RESULT,budget_ms)?;
        page.decode_with_total(&raw)
    }

    pub fn get_uncached_metadata(
        &mut self,local:&str,generation:u64,ids:&[String],budget_ms:u64,
    )->Result<Vec<crate::mail_store::EmailMetadata>,WireError> {
        let account=self.account_for(local,generation)?;
        let request=MailRead::Emails {account,ids};
        if ids.is_empty() || ids.len()>self.metadata_batch() || budget_ms==0
            || ids.iter().any(|id| !jmap_id(id)) {
            return Err(WireError::Unexpected);
        }
        let raw=self.post_with_limit(&request.wire(),MAX_RESULT,budget_ms)?;
        let MailReply::Emails(result)=decode_mail_reply(&request,&raw,&self.clock_decoder)?
            else { return Err(WireError::Unexpected); };
        let mut expected=ids.iter().map(String::as_str).collect::<BTreeSet<_>>();
        if result.account!=account || result.rows.iter().any(|row| !expected.remove(row.id.as_str())) {
            return Err(WireError::Unexpected);
        }
        Ok(result.rows)
    }
    pub fn metadata_batch(&self)->usize { self.catalog.current().max_objects_in_get().clamp(1,500) }

    /// Post one typed raw-mail import to its authenticated, writable scope.
    /// No retry of an uncertain import is allowed here.
    pub fn import_blob(
        &mut self,local:&str,generation:u64,plan:&crate::native_blob::ImportPlan,
    )->Result<String,crate::native_blob::BlobError> {
        use crate::native_blob::{BlobError,map_wire};
        let account=self.account_for(local,generation).map_err(map_wire)?;
        if account!=plan.requires_server_account() || !plan.matches_route(local,generation)
            || self.catalog.current().accounts.get(account).is_none_or(|acc| acc.is_read_only) {
            return Err(BlobError::WrongRoute);
        }
        let raw=self.post(plan.wire()).map_err(map_wire)?;
        plan.accept(&raw)
    }

    fn collect_reconcile(&mut self, account:&str, expected:String,existing_ids:BTreeSet<String>) -> Result<ReconcileProof,WireError> {
        if expected.is_empty() || !self.owns_server(account) { return Err(WireError::Unexpected); }
        let mut ids=BTreeSet::new();
        let mut position=0usize;
        let mut fixed:Option<(String,usize)>=None;
        loop {
            let request=json!({"using":[CORE,MAIL],"methodCalls":[
                ["Email/query",{"accountId":account,"position":position,"limit":QUERY_LIMIT,"calculateTotal":true},"inventory"]
            ]});
            let raw=self.post(&request)?;
            let response:Value=serde_json::from_slice(&raw).map_err(|_| WireError::Unexpected)?;
            let Some([answer])=response["methodResponses"].as_array().map(Vec::as_slice)
                else { return Err(WireError::Unexpected); };
            let Some([method,body,tag])=answer.as_array().map(Vec::as_slice)
                else { return Err(WireError::Unexpected); };
            if method.as_str()!=Some("Email/query") || tag.as_str()!=Some("inventory") {
                return Err(WireError::Unexpected);
            }
            let page:QueryInventory=serde_json::from_value(body.clone()).map_err(|_| WireError::Unexpected)?;
            if page.account_id!=account || page.position!=position || page.query_state.is_empty() ||
                page.total>MAX_RECONCILE || page.ids.len()>QUERY_LIMIT {
                return Err(WireError::Unexpected);
            }
            let (state,total)=fixed.get_or_insert((page.query_state.clone(),page.total));
            if *state!=page.query_state || *total!=page.total { return Err(WireError::Unexpected); }
            let next=position.checked_add(page.ids.len()).ok_or(WireError::Unexpected)?;
            if next>page.total || (next==position && next<page.total) { return Err(WireError::Unexpected); }
            for id in page.ids {
                if !jmap_id(&id) || !ids.insert(id) { return Err(WireError::Unexpected); }
            }
            if next==page.total {
                if ids.len()!=page.total { return Err(WireError::Unexpected); }
                return Ok(ReconcileProof {
                    account:local_id(self.catalog.prefix(),account),generation:self.catalog.generation(),
                    expected_email_state:expected,existing_ids,server_ids:ids,
                });
            }
            position=next;
        }
    }
}

impl<H:BoundHttp,R:ReconcileStore,F:Fn(&str)->Option<i64>> MailTransport for NativeMailAdapter<'_,H,R,F> {
    fn read(&mut self, request:MailRead<'_>) -> Result<MailReply,WireError> {
        let account=match &request {
            MailRead::Changes {account,..}|MailRead::Mailboxes {account,..}|MailRead::Emails {account,..}|
            MailRead::BootstrapEmails {account} => *account,
        };
        if !self.owns_server(account) { return Err(WireError::Stopped); }
        let response=self.post(&request.wire())?;
        decode_mail_reply(&request,&response,&self.clock_decoder)
    }

    fn reconcile_after_expired_email_state(&mut self, local_account:&str) -> Result<(),WireError> {
        let (prefix,account)=split_id(local_account);
        if prefix!=self.catalog.prefix() || !self.owns_server(account) { return Err(WireError::Stopped); }
        let (expected,existing)=self.reconcile.snapshot(local_account,self.catalog.generation())?;
        let proof=self.collect_reconcile(account,expected,existing)?;
        self.reconcile.apply_reconcile(proof)
    }
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase")]
struct QueryInventory {
    account_id:String,
    query_state:String,
    position:usize,
    total:usize,
    ids:Vec<String>,
}


impl<H:BoundHttp,R:ReconcileStore,F:Fn(&str)->Option<i64>> NativeMailAdapter<'_,H,R,F> {
    fn writable(&self,local:&str,generation:u64)->Result<&str,WireError> {
        self.account_for(local,generation)?;
        let (_,account)=split_id(local);
        let (bound,_)=self.catalog.current().accounts.get_key_value(account).ok_or(WireError::Stopped)?;
        if self.catalog.current().accounts[bound].is_read_only { return Err(WireError::Stopped); }
        Ok(bound)
    }
    pub fn compose_identity(
        &mut self,local:&str,generation:u64,id:&str,
    )->Result<Option<crate::compose_plan::AcceptedIdentity>,WireError> {
        let account=self.writable(local,generation)?.to_owned();
        if !jmap_id(id) { return Err(WireError::Unexpected); }
        let submission="urn:ietf:params:jmap:submission";
        let request=json!({"using":[CORE,MAIL,submission],"methodCalls":[
            ["Identity/get",{"accountId":account,"ids":[id],"properties":["id","name","email"]},"identity"]
        ]});
        let raw=self.post(&request)?;
        let body=one_result(&raw,"Identity/get","identity",&account)?;
        let rows=body["list"].as_array().ok_or(WireError::Unexpected)?;
        match rows.as_slice() {
            []=>Ok(None),
            [found] if found["id"].as_str()==Some(id)=>{
                let email=found["email"].as_str().filter(|s| !s.is_empty()&&s.len()<=320
                    && !s.bytes().any(|b| b.is_ascii_control())).ok_or(WireError::Unexpected)?;
                Ok(Some(crate::compose_plan::AcceptedIdentity {id:id.to_owned(),
                    name:found["name"].as_str().unwrap_or("").to_owned(),email:email.to_owned()}))
            }
            _=>Err(WireError::Unexpected),
        }
    }
    pub fn send_compose_wire(
        &mut self,local:&str,generation:u64,wire:&Value,
    )->Result<Value,WireError> {
        let account=self.writable(local,generation)?.to_owned();
        let calls=wire["methodCalls"].as_array().ok_or(WireError::Unexpected)?;
        if calls.is_empty() || calls.len()>2 { return Err(WireError::Unexpected); }
        let [name,body,tag]=calls[0].as_array().map(Vec::as_slice).ok_or(WireError::Unexpected)?
            else { return Err(WireError::Unexpected); };
        if name.as_str()!=Some("Email/set") || tag.as_str()!=Some("create") ||
            body["accountId"].as_str()!=Some(account.as_str()) ||
            body.as_object().is_none_or(|map| map.len()!=2) ||
            body["create"].as_object().is_none_or(|m| m.len()!=1 || !m.contains_key("draft")) {
            return Err(WireError::Unexpected);
        }
        if let Some(second)=calls.get(1) {
            let [name,body,tag]=second.as_array().map(Vec::as_slice).ok_or(WireError::Unexpected)?
                else { return Err(WireError::Unexpected); };
            if name.as_str()!=Some("EmailSubmission/set") || tag.as_str()!=Some("submit") ||
                body["accountId"].as_str()!=Some(account.as_str()) ||
                body.as_object().is_none_or(|m| m.len()!=3) ||
                body["create"].as_object().is_none_or(|m| m.len()!=1) ||
                body["create"]["sub"]["emailId"].as_str()!=Some("#draft") ||
                body["onSuccessUpdateEmail"].as_object().is_none_or(|m| m.len()!=1 || !m.contains_key("#sub")) {
                return Err(WireError::Unexpected);
            }
        }
        serde_json::from_slice(&self.post(wire)?).map_err(|_| WireError::Unexpected)
    }
    pub fn compose_draft_attachments(
        &mut self,local:&str,generation:u64,email:&str,
    )->Result<Vec<crate::compose_plan::AttachmentRef>,WireError> {
        let account=self.writable(local,generation)?.to_owned();
        if !jmap_id(email) { return Err(WireError::Unexpected); }
        let req=json!({"using":[CORE,MAIL],"methodCalls":[
            ["Email/get",{"accountId":account,"ids":[email],"properties":["id","attachments"]},"draft-parts"]
        ]});
        let raw=self.post(&req)?;
        let result=one_result(&raw,"Email/get","draft-parts",&account)?;
        let Some([email_row])=result["list"].as_array().map(Vec::as_slice) else { return Err(WireError::Unexpected); };
        if email_row["id"].as_str()!=Some(email) { return Err(WireError::Unexpected); }
        let Some(parts)=email_row["attachments"].as_array() else { return Ok(vec![]); };
        if parts.len()>500 { return Err(WireError::Unexpected); }
        parts.iter().filter(|part| !part.is_null()).map(|part| {
            let blob=part["blobId"].as_str().filter(|id| jmap_id(id)).ok_or(WireError::Unexpected)?;
            Ok(crate::compose_plan::AttachmentRef {blob_id:blob.to_owned(),
                mime:part["type"].as_str().unwrap_or_default().to_owned(),
                name:part["name"].as_str().unwrap_or_default().to_owned(),
                cid:part["cid"].as_str().unwrap_or_default().trim_matches(['<','>']).to_owned()})
        }).collect()
    }
    /// Application checked this ID as a previously retained same-account
    /// draft before allowing the transport to delete it.
    pub fn remove_replaced_draft(
        &mut self,local:&str,generation:u64,email:&str,
    )->Result<(),WireError> {
        let account=self.writable(local,generation)?.to_owned();
        if !jmap_id(email) { return Err(WireError::Unexpected); }
        let request=json!({"using":[CORE,MAIL],"methodCalls":[
            ["Email/set",{"accountId":account,"destroy":[email]},"old-draft"]
        ]});
        let reply=one_result(&self.post(&request)?,"Email/set","old-draft",&account)?;
        if reply["destroyed"].as_array().is_some_and(|rows| rows.len()==1 && rows[0].as_str()==Some(email))
            || reply["notDestroyed"][email]["type"].as_str()==Some("notFound") { return Ok(()); }
        Err(WireError::Unexpected)
    }
}
fn one_result(bytes:&[u8],method:&str,tag:&str,account:&str)->Result<Value,WireError> {
    let json:Value=serde_json::from_slice(bytes).map_err(|_| WireError::Unexpected)?;
    let Some([entry])=json["methodResponses"].as_array().map(Vec::as_slice) else { return Err(WireError::Unexpected); };
    let Some([name,body,id])=entry.as_array().map(Vec::as_slice) else { return Err(WireError::Unexpected); };
    if name.as_str()!=Some(method)||id.as_str()!=Some(tag)||body["accountId"].as_str()!=Some(account) {
        return Err(WireError::Unexpected);
    }
    Ok(body.clone())
}


pub struct SigningDraft {
    local:String,generation:u64,id:String,blob:Option<String>,is_signed:bool,
}
impl SigningDraft {
    pub fn blob(&self)->Option<&str> {self.blob.as_deref()}
    fn matches(&self,local:&str,generation:u64)->bool {self.local==local && self.generation==generation}
}
pub enum SignedSubmission { Accepted, Rejected, Uncertain }

impl<H:BoundHttp,R:ReconcileStore,F:Fn(&str)->Option<i64>> NativeMailAdapter<'_,H,R,F> {
    pub fn catalog(&self)->&SessionCatalog { &self.catalog }
    pub fn authenticated(&self)->&H { &*self.http }
    pub fn authenticated_mut(&mut self)->&mut H { &mut *self.http }

    pub fn temporary_signing_draft(
        &mut self,local:&str,generation:u64,wire:&Value,
    )->Result<SigningDraft,WireError> {
        let account=self.writable(local,generation)?.to_owned();
        if wire["methodCalls"].as_array().is_none_or(|calls| calls.len()!=1) {
            return Err(WireError::Unexpected);
        }
        let reply=self.send_compose_wire(local,generation,wire)?;
        let entry=response_body(&reply,"Email/set","create",&account)?;
        let row=&entry["created"]["draft"];
        let id=row["id"].as_str().filter(|id| jmap_id(id)).ok_or(WireError::Unexpected)?.to_owned();
        let blob=row["blobId"].as_str().filter(|id| jmap_id(id)).map(str::to_owned).or_else(|| {
            let request=json!({"using":[CORE,MAIL],"methodCalls":[
                ["Email/get",{"accountId":account,"ids":[id],"properties":["id","blobId"]},"temporary"]
            ]});
            let raw=self.post(&request).ok()?;
            let got=one_result(&raw,"Email/get","temporary",&account).ok()?;
            let [part]=got["list"].as_array()?.as_slice() else { return None; };
            if part["id"].as_str()!=Some(&id) { return None; }
            part["blobId"].as_str().filter(|id| jmap_id(id)).map(str::to_owned)
        });
        Ok(SigningDraft {local:local.to_owned(),generation,id,blob,is_signed:false})
    }

    pub fn import_signed_draft(
        &mut self,local:&str,generation:u64,draft_mailbox:&str,
        temporary:&SigningDraft,signed:crate::native_blob::UploadedBlob,
    )->Result<SigningDraft,WireError> {
        let account=self.writable(local,generation)?.to_owned();
        if temporary.is_signed||!temporary.matches(local,generation)||!signed.matches(local,generation)||
            !signed.mime().eq_ignore_ascii_case("message/rfc822")||!jmap_id(draft_mailbox) {
            return Err(WireError::Stopped);
        }
        let wire=json!({"using":[CORE,MAIL],"methodCalls":[
            ["Email/import",{"accountId":account,"emails":{"signed":{
                "blobId":signed.blob_id(),"mailboxIds":{(draft_mailbox):true},"keywords":{"$draft":true,"$seen":true}
            }}},"signed-import"]
        ]});
        let reply=one_result(&self.post(&wire)?,"Email/import","signed-import",&account)?;
        let id=reply["created"]["signed"]["id"].as_str().filter(|id| jmap_id(id)).ok_or(WireError::Unexpected)?;
        Ok(SigningDraft{local:local.to_owned(),generation,id:id.to_owned(),blob:None,is_signed:true})
    }
    pub fn submit_signed_draft(
        &mut self,local:&str,generation:u64,signed:&SigningDraft,draft_mailbox:&str,sent_mailbox:Option<&str>,
        identity:&str,envelope:Option<Value>,
    )->SignedSubmission {
        let Ok(account)=self.writable(local,generation).map(str::to_owned) else { return SignedSubmission::Rejected; };
        if !signed.is_signed||!signed.matches(local,generation)||!jmap_id(identity)||!jmap_id(draft_mailbox)||
            sent_mailbox.is_some_and(|m| !jmap_id(m)) { return SignedSubmission::Rejected; }
        let submission="urn:ietf:params:jmap:submission";
        let mut add=json!({"identityId":identity,"emailId":signed.id});
        if let Some(envelope)=envelope {add["envelope"]=envelope;}
        let mut patch=json!({"keywords/$draft":null,(format!("mailboxIds/{draft_mailbox}")):null});
        if let Some(sent)=sent_mailbox {patch[format!("mailboxIds/{sent}")]=json!(true);}
        let req=json!({"using":[CORE,MAIL,submission],"methodCalls":[
            ["EmailSubmission/set",{"accountId":account,"create":{"sub":add},
                "onSuccessUpdateEmail":{"#sub":patch}},"signed-submit"]
        ]});
        let Ok(raw)=self.post(&req) else {return SignedSubmission::Uncertain;};
        let Ok(reply)=one_result(&raw,"EmailSubmission/set","signed-submit",&account) else {return SignedSubmission::Uncertain;};
        if reply["notCreated"]["sub"].is_object() {return SignedSubmission::Rejected;}
        if reply["created"]["sub"]["id"].as_str().is_some_and(jmap_id) {SignedSubmission::Accepted}
        else {SignedSubmission::Uncertain}
    }

    pub fn clean_signing_draft(
        &mut self,local:&str,generation:u64,signed:&SigningDraft,
    )->Result<(),WireError> {
        if !signed.matches(local,generation) {return Err(WireError::Stopped);}
        // Provenance from the typed same-generation create/import responses,
        // not a renderer ID and not a general delete command.
        self.remove_replaced_draft(local,generation,&signed.id)
    }
}
fn response_body<'a>(
    json:&'a Value,method:&str,tag:&str,account:&str,
)->Result<&'a Value,WireError> {
    let Some([entry])=json["methodResponses"].as_array().map(Vec::as_slice) else { return Err(WireError::Unexpected); };
    let Some([name,body,id])=entry.as_array().map(Vec::as_slice) else { return Err(WireError::Unexpected); };
    if name.as_str()!=Some(method)||id.as_str()!=Some(tag)||body["accountId"].as_str()!=Some(account) {
        return Err(WireError::Unexpected);
    }
    Ok(body)
}

impl<H:BoundHttp,R:ReconcileStore,F:Fn(&str)->Option<i64>> crate::pim_sync::PimPort for NativeMailAdapter<'_,H,R,F> {
    fn open_kind(&self,local:&str,generation:u64,kind:crate::pim_store::Kind)->crate::pim_sync::Support {
        use crate::pim_sync::Support;
        let (prefix,account)=split_id(local);
        if prefix!=self.catalog.prefix()||generation!=self.catalog.generation() {return Support::Unknown;}
        match self.catalog.current().accounts.get(account) {
            Some(acc) if acc.account_capabilities.contains_key(kind.capability())=>Support::Available,
            Some(_)=>Support::Missing,
            None=>Support::Unknown,
        }
    }
    fn max_objects(&self)->usize {self.metadata_batch()}
    fn read_kind(
        &mut self,local:&str,generation:u64,kind:crate::pim_store::Kind,request:crate::pim_sync::Read<'_>,
    )->Result<crate::pim_sync::Reply,WireError> {
        let (_,account)=split_id(local);
        if !jmap_id(account)||self.open_kind(local,generation,kind)!=crate::pim_sync::Support::Available {
            return Err(WireError::Stopped);
        }
        let raw=self.post(&request.wire(kind,account))?;
        request.decode(kind,account,&raw)
    }
}

impl<H:BoundHttp,R:ReconcileStore,F:Fn(&str)->Option<i64>> NativeMailAdapter<'_,H,R,F> {
    pub fn write_pim(
        &mut self,local:&str,generation:u64,plan:&crate::pim_write::Plan,
    )->Result<crate::pim_write::Receipt,WireError> {
        use crate::pim_sync::{PimPort,Support};
        let (_,account)=split_id(local);
        if !plan.matches(local,generation)||self.open_kind(local,generation,plan.kind())!=Support::Available||
            self.catalog.current().accounts.get(account).is_none_or(|acc|acc.is_read_only) {
            return Err(WireError::Stopped);
        }
        let raw=self.post(plan.wire())?;
        plan.decode(&raw).map_err(|_| WireError::Unexpected)
    }
}


impl<H:BoundHttp,R:ReconcileStore,F:Fn(&str)->Option<i64>> NativeMailAdapter<'_,H,R,F> {
    pub fn identity_addresses(
        &mut self,local:&str,generation:u64,
    )->Result<BTreeSet<String>,WireError> {
        let (prefix,account)=split_id(local);
        let submission="urn:ietf:params:jmap:submission";
        if prefix!=self.catalog.prefix()||generation!=self.catalog.generation()||!jmap_id(account) {
            return Err(WireError::Stopped);
        }
        let Some(acc)=self.catalog.current().accounts.get(account) else {return Err(WireError::Stopped);};
        if !acc.account_capabilities.contains_key(submission) {return Ok(BTreeSet::new());}
        let req=json!({"using":[CORE,MAIL,submission],"methodCalls":[
            ["Identity/get",{"accountId":account,"properties":["id","email"]},"identity-addresses"]
        ]});
        let response=one_result(&self.post(&req)?,"Identity/get","identity-addresses",account)?;
        let rows=response["list"].as_array().filter(|v|v.len()<=500).ok_or(WireError::Unexpected)?;
        Ok(rows.iter().filter_map(|row|row["email"].as_str()).filter(|mail|
            mail.contains('@')&&mail.len()<=320&&!mail.bytes().any(|b|b.is_ascii_control()))
            .map(str::to_lowercase).collect())
    }
}

impl<H:BoundHttp,R:ReconcileStore,F:Fn(&str)->Option<i64>> NativeMailAdapter<'_,H,R,F> {
    /// Original frontend identity list over the current authorized JMAP
    /// account. Signatures remain display data, never read from another
    /// account or passed to a renderer that lacks native frame proof.
    pub fn identities(&mut self,local:&str,generation:u64)->Result<Value,WireError> {
        let (prefix,account)=split_id(local);
        let submission="urn:ietf:params:jmap:submission";
        if prefix!=self.catalog.prefix()||generation!=self.catalog.generation()||!jmap_id(account) ||
            !self.catalog.current().accounts.contains_key(account) {return Err(WireError::Stopped);}
        let request=json!({"using":[CORE,MAIL,submission],"methodCalls":[
            ["Identity/get",{"accountId":account,"properties":["id","name","email","textSignature","htmlSignature"]},"identities"]
        ]});
        let response=one_result(&self.post(&request)?,"Identity/get","identities",account)?;
        let rows=response["list"].as_array().filter(|r|r.len()<=500).ok_or(WireError::Unexpected)?;
        let mut result=Vec::with_capacity(rows.len());
        let mut seen=BTreeSet::new();
        for row in rows.iter().filter(|r|!r.is_null()) {
            let id=row["id"].as_str().filter(|id|jmap_id(id)).ok_or(WireError::Unexpected)?;
            if !seen.insert(id.to_owned()){return Err(WireError::Unexpected);}
            let mut data=serde_json::Map::new();
            data.insert("id".into(),json!(id));
            for (name,max) in [("name",4096),("email",4096),("textSignature",262144),("htmlSignature",262144)] {
                let value=match row.get(name){
                    Some(Value::String(s)) if s.len()<=max =>s.as_str(),
                    None|Some(Value::Null)=>"",
                    _=>return Err(WireError::Unexpected),
                };
                data.insert(name.into(),json!(value));
            }
            result.push(Value::Object(data));
        }
        Ok(Value::Array(result))
    }
}

impl<H:BoundHttp,R:ReconcileStore,F:Fn(&str)->Option<i64>> NativeMailAdapter<'_,H,R,F> {
    pub fn prove_notes_cas(
        &mut self,gate:&SessionWriteGate,local:&str,generation:u64,
    )->Result<crate::notes_wire::CasProof,crate::notes_wire::Error>{
        use crate::notes_wire::{CasProof,Error,file_state};
        let (_,account)=split_id(local);
        if !gate.matches_route(local,generation)||
            self.catalog.current().accounts.get(account).is_none_or(|a|a.is_read_only){return Err(Error::Locked);}
        let state=file_state(gate,self,local,generation)?;
        let request=CasProof::probe_payload(local,&state);
        let reply=self.post(&request).map_err(Error::from)?;
        if !gate.matches_route(local,generation){return Err(Error::Locked);}
        CasProof::from_probe(&reply,local,generation)
    }
    pub fn commit_note_edit(
        &mut self,gate:&SessionWriteGate,local:&str,generation:u64,plan:&crate::notes_wire::EditPlan,
    )->Result<crate::notes_wire::Commit,crate::notes_wire::Error>{
        use crate::{notes_wire::Error,pim_store::Kind,pim_sync::{PimPort,Support}};
        let (_,account)=split_id(local);
        if !plan.matches(gate,local,generation)||self.open_kind(local,generation,Kind::File)!=Support::Available||
            self.catalog.current().accounts.get(account).is_none_or(|a|a.is_read_only){return Err(Error::Locked);}
        // The request may have been applied even when the HTTP response was
        // interrupted. Only a bound explicit stateMismatch is known no-op.
        let answer=self.post(plan.payload()).map_err(|_|Error::Uncertain)?;
        let commit=plan.accept(&answer)?;
        if !gate.matches_route(local,generation){return Err(Error::Uncertain);}
        Ok(commit)
    }
}

impl<H:BoundHttp,R:ReconcileStore,F:Fn(&str)->Option<i64>> NativeMailAdapter<'_,H,R,F> {
    pub fn edit_mailbox(
        &mut self,gate:&SessionWriteGate,account:&str,generation:u64,plan:&crate::mailbox_actions::Plan,
    )->Result<(),crate::mailbox_actions::Error>{
        use crate::mailbox_actions::Error;
        if !plan.matches(gate,account,generation){return Err(Error::Scope);}
        self.writable(account,generation).map_err(|_|Error::Scope)?;
        let replied=self.post(plan.wire()).map_err(|_|Error::Ambiguous)?;
        plan.accept(&replied)?;
        if !gate.matches_route(account,generation){return Err(Error::Ambiguous);}
        Ok(())
    }
    /// Returns Rust-known acknowledged count. A possibly accepted partial
    /// failure is not treated as success or retried by transport.
    pub fn mark_entire_folder(
        &mut self,gate:&SessionWriteGate,account:&str,generation:u64,folder:&str,
    )->Result<usize,crate::mailbox_actions::Error>{
        use crate::mailbox_actions::{Error,response,wire,unread_ids,bulk_accept};
        if !jmap_id(folder)||!gate.matches_route(account,generation){return Err(Error::Scope);}
        let server=self.writable(account,generation).map_err(|_|Error::Scope)?.to_owned();
        let limit=self.metadata_batch().clamp(1,500);
        let mut total=0usize;
        let mut previous=BTreeSet::new();
        for _ in 0..512{
            if !gate.matches_route(account,generation){return Err(if total==0{Error::Scope}else{Error::Ambiguous});}
            let result=self.post(&wire("Email/query","bulk-read-query",json!({
                "accountId":server,"filter":{"inMailbox":folder,"notKeyword":"$seen"},"limit":limit,
            }))).map_err(|_|if total==0{Error::Busy}else{Error::Ambiguous})?;
            let decoded:Value=serde_json::from_slice(&result).map_err(|_|Error::Ambiguous)?;
            let page=unread_ids(response(&decoded,"Email/query","bulk-read-query",&server)?,limit)?;
            if page.is_empty(){return Ok(total);}
            if page==previous{return Err(Error::Ambiguous);}
            previous=page.clone();
            let patches=page.iter().map(|id|(id.clone(),json!({"keywords/$seen":true}))).collect::<serde_json::Map<_,_>>();
            let sent=self.post(&wire("Email/set","bulk-read-write",json!({"accountId":server,"update":patches})))
                .map_err(|_|Error::Ambiguous)?;
            let decoded:Value=serde_json::from_slice(&sent).map_err(|_|Error::Ambiguous)?;
            let matched=bulk_accept(response(&decoded,"Email/set","bulk-read-write",&server)?,&page)?;
            total=total.checked_add(matched).ok_or(Error::Ambiguous)?;
            if page.len()<limit{return Ok(total);}
        }
        Err(Error::Ambiguous)
    }
}
