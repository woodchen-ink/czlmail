//! Legacy session resource, account differences and refresh scheduling.
//! Data are only for an already authenticated trusted owner. No HTTP,
//! push subscription, cache deletion, or background task is created here.
use crate::{local_id, split_id, mail_store::jmap_id, native_oauth::{ApprovedOrigins,OAuthError}};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap,BTreeSet};

pub const RECHECK_MS:u64 = 600_000;
pub const FETCH_TIMEOUT_MS:u64 = 30_000;
const MAIL:&str = "urn:ietf:params:jmap:mail";
const CORE:&str = "urn:ietf:params:jmap:core";

#[derive(Clone,Deserialize)]
#[serde(rename_all="camelCase")]
pub struct ServerAccount {
    pub name:String,
    pub is_personal:bool,
    pub is_read_only:bool,
    pub account_capabilities:BTreeMap<String,Value>,
}

#[derive(Deserialize)]
#[serde(rename_all="camelCase")]
pub struct SessionResource {
    pub state:String,
    pub api_url:String,
    pub download_url:String,
    pub upload_url:String,
    pub event_source_url:String,
    pub username:String,
    pub capabilities:BTreeMap<String,Value>,
    pub accounts:BTreeMap<String,ServerAccount>,
    pub primary_accounts:BTreeMap<String,String>,
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum SessionResourceError { Decode, Url(OAuthError), WrongOwner, Incomplete, Stale, Sequence }

impl SessionResource {
    pub fn decode(bytes:&[u8], allowed:&ApprovedOrigins) -> Result<Self,SessionResourceError> {
        if bytes.len()>2*1024*1024 { return Err(SessionResourceError::Decode); }
        let record:Self=serde_json::from_slice(bytes).map_err(|_| SessionResourceError::Decode)?;
        if record.state.is_empty() || record.username.is_empty() || record.accounts.keys().any(|id| !jmap_id(id)) ||
            record.primary_accounts.values().any(|id| !record.accounts.contains_key(id)) {
            return Err(SessionResourceError::Incomplete);
        }
        for address in [&record.api_url,&record.download_url,&record.upload_url,&record.event_source_url] {
            // URL templates may contain standard placeholders in the path,
            // but the authority itself must remain fixed and approved.
            allowed.endpoint(address).map_err(SessionResourceError::Url)?;
        }
        Ok(record)
    }
    pub fn primary_mail(&self) -> Option<&str> { self.primary_accounts.get(MAIL).map(String::as_str) }
    pub fn max_objects_in_get(&self) -> usize { self.core_limit("maxObjectsInGet",100) }
    pub fn max_calls_in_request(&self) -> usize { self.core_limit("maxCallsInRequest",8) }
    fn core_limit(&self,key:&str,fallback:usize) -> usize {
        self.capabilities.get(CORE).and_then(|c| c.get(key)).and_then(Value::as_u64)
            .and_then(|n| usize::try_from(n).ok()).filter(|n| *n>0).unwrap_or(fallback)
    }
}

pub enum RefreshFailure {
    Resource(SessionResourceError), Store(crate::mail_store::StoreError),
}
pub struct RefreshTicket { generation:u64, serial:u64 }
pub struct RefreshWork { pub ticket:RefreshTicket, pub deadline_ms:u64 }
#[derive(Default)]
pub struct AccountDiff {
    pub added:Vec<String>,
    pub renamed:Vec<String>,
    pub capabilities:Vec<String>,
    // Never call an entry "removed" until the existing native store owner
    // actually reconciles it for this session and confirms successful commit.
    pub prune_after_confirmation:Vec<String>,
}

pub struct SessionCatalog {
    prefix:String,
    generation:u64,
    current:SessionResource,
    next_poll_ms:u64,
    last_reported:Option<String>,
    pending:bool,
    in_flight:Option<u64>,
    serial:u64,
    missing:BTreeMap<String,u8>,
}

impl SessionCatalog {
    pub fn bootstrap(
        prefix:String, generation:u64, resource:SessionResource, now_ms:u64,
        cached_accounts:&[String],
    ) -> Self {
        let mut this = Self {prefix,generation,current:resource,
            next_poll_ms:now_ms.saturating_add(RECHECK_MS),last_reported:None,
            pending:false,in_flight:None,serial:0,missing:BTreeMap::new()};
        // First observation only; no cache records are removed on connect.
        this.confirm_missing(cached_accounts);
        this
    }
    pub fn current(&self) -> &SessionResource { &self.current }
    pub fn generation(&self) -> u64 { self.generation }
    pub fn prefix(&self) -> &str { &self.prefix }
    pub fn note_state(&mut self, observed:&str) {
        if observed.is_empty() || observed==self.current.state ||
            self.last_reported.as_deref()==Some(observed) { return; }
        self.last_reported=Some(observed.to_owned());
        self.pending=true;
    }
    pub fn queue_refresh(&mut self) { self.pending=true; }
    pub fn begin_refresh(
        &mut self,generation:u64,now_ms:u64,
    ) -> Result<Option<RefreshWork>,SessionResourceError> {
        if generation!=self.generation { return Err(SessionResourceError::WrongOwner); }
        if self.in_flight.is_some() || (!self.pending && now_ms<self.next_poll_ms) { return Ok(None); }
        self.serial=self.serial.checked_add(1).ok_or(SessionResourceError::Sequence)?;
        self.pending=false;
        self.in_flight=Some(self.serial);
        self.next_poll_ms=now_ms.saturating_add(RECHECK_MS);
        Ok(Some(RefreshWork {ticket:RefreshTicket {generation,serial:self.serial},
            deadline_ms:now_ms.saturating_add(FETCH_TIMEOUT_MS)}))
    }
    fn consume(&mut self,ticket:RefreshTicket) -> Result<(),SessionResourceError> {
        if ticket.generation!=self.generation || self.in_flight!=Some(ticket.serial) {
            return Err(SessionResourceError::Stale);
        }
        self.in_flight=None; Ok(())
    }
    pub fn failed_refresh(&mut self,ticket:RefreshTicket) -> Result<(),SessionResourceError> { self.consume(ticket) }
    pub fn finish_refresh_with(
        &mut self,ticket:RefreshTicket,resource:SessionResource,cached_accounts:&[String],
        check_and_store:impl FnOnce(&Self,&SessionResource)->Result<(),crate::mail_store::StoreError>,
    ) -> Result<AccountDiff,RefreshFailure> {
        self.consume(ticket).map_err(RefreshFailure::Resource)?;
        // A partial Session cannot exile cached accounts.
        if !crate::legacy_config::simple_fold_equal(&self.current.username,&resource.username) {
            return Err(RefreshFailure::Resource(SessionResourceError::WrongOwner));
        }
        if !resource.accounts.values().any(|acc| acc.is_personal) {
            return Err(RefreshFailure::Resource(SessionResourceError::Incomplete));
        }
        check_and_store(self,&resource).map_err(RefreshFailure::Store)?;
        let mut diff=AccountDiff::default();
        let mut renamed=BTreeSet::new();
        for (id, new) in &resource.accounts {
            if let Some(old)=self.current.accounts.get(id) {
                if old.name!=new.name || old.is_personal!=new.is_personal {
                    renamed.insert(local_id(&self.prefix,id));
                }
                if old.account_capabilities!=new.account_capabilities || old.is_read_only!=new.is_read_only {
                    diff.capabilities.push(local_id(&self.prefix,id));
                }
            } else {
                diff.added.push(local_id(&self.prefix,id));
            }
        }
        let before=self.current.primary_mail();
        let after=resource.primary_mail();
        if before!=after {
            for id in [before,after].into_iter().flatten() {
                if resource.accounts.contains_key(id) { renamed.insert(local_id(&self.prefix,id)); }
            }
        }
        diff.renamed=renamed.into_iter().collect();
        self.current=resource;
        diff.prune_after_confirmation=self.confirm_missing(cached_accounts);
        Ok(diff)
    }
    fn confirm_missing(&mut self,cached_accounts:&[String]) -> Vec<String> {
        let owned=cached_accounts.iter().map(String::as_str).filter(|id| {
            let (prefix,server)=split_id(id);
            prefix==self.prefix && jmap_id(server)
        }).collect::<BTreeSet<_>>();
        self.missing.retain(|id,_| owned.contains(id.as_str()));
        let mut candidates=vec![];
        for id in owned {
            let (_,server)=split_id(id);
            if self.current.accounts.contains_key(server) {
                self.missing.remove(id);
                continue;
            }
            let count=self.missing.entry(id.to_owned()).or_insert(0);
            *count=count.saturating_add(1);
            if *count>=2 { candidates.push(id.to_owned()); }
        }
        candidates
    }
}
