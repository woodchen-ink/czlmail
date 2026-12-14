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
