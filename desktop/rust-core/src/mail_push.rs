//! JMAP mail push event planning and reconnect lifecycle. Native owner
//! streams EventSource frames with a bounded reader and a revocable route;
//! this module does not open sockets or start background tasks.
use crate::{local_id,mail_store::{DataKind,jmap_id},session_catalog::SessionCatalog};
use serde::Deserialize;
use std::collections::BTreeMap;

pub const HEARTBEAT_S:u16=30;
pub const MAX_EVENT_BYTES:usize=256*1024;
const INITIAL_MS:u64=1000;
const LIMIT_MS:u64=60_000;
const MAIL:&str="urn:ietf:params:jmap:mail";

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum PushError { Decode, Stale, State, Sequence }

#[derive(Deserialize)]
struct StateChange {
    #[serde(rename="@type")]
    event_type:String,
    changed:BTreeMap<String,BTreeMap<String,String>>,
}

pub struct MailNotice { pub account:String,pub kind:DataKind,pub state:String }

pub fn notices(catalog:&mut SessionCatalog,generation:u64,frame:&[u8])
    ->Result<Vec<MailNotice>,PushError>
{
    if generation!=catalog.generation() { return Err(PushError::Stale); }
    if frame.len()>MAX_EVENT_BYTES { return Err(PushError::Decode); }
    let decoded:StateChange=serde_json::from_slice(frame).map_err(|_| PushError::Decode)?;
    if decoded.event_type!="StateChange" { return Err(PushError::Decode); }
    let mut notices=vec![];
    for (server,types) in decoded.changed {
        if !jmap_id(&server) { return Err(PushError::Decode); }
        let Some(account)=catalog.current().accounts.get(&server) else {
            catalog.queue_refresh();
            continue;
        };
        if !account.account_capabilities.contains_key(MAIL) { continue; }
        let local=local_id(catalog.prefix(),&server);
        // Mailbox first; UI never sees a message addressed to an unopened
        // metadata scope. Calendar/contact/drive still need their own ports.
        for (name,kind) in [("Mailbox",DataKind::Mailbox),("Email",DataKind::Email)] {
            if let Some(state)=types.get(name).filter(|s| !s.is_empty() && s.len()<=4096) {
                notices.push(MailNotice {account:local.clone(),kind,state:state.to_owned()});
            }
        }
    }
    Ok(notices)
}

#[derive(Clone,Copy,PartialEq,Eq)]
enum Phase { NeedCatchUp, CatchingUp(u64), Listening(u64), Backoff(u64), Retired }
pub struct PushLoop { generation:u64, sequence:u64, phase:Phase,delay_ms:u64,first:bool }
pub struct CatchUp { pub serial:u64,pub refresh_session_first:bool }
pub struct StreamPlan<'a> {
    pub serial:u64,pub template:&'a str,pub heartbeat_s:u16,
    pub types:&'static [&'static str],
}
impl PushLoop {
    pub fn new(generation:u64)->Self {
        Self {generation,sequence:0,phase:Phase::NeedCatchUp,delay_ms:INITIAL_MS,first:true}
    }
    fn check(&self,generation:u64)->Result<(),PushError> {
        if self.generation!=generation || self.phase==Phase::Retired { Err(PushError::Stale) } else { Ok(()) }
    }
    pub fn begin(&mut self,generation:u64,now_ms:u64)->Result<Option<CatchUp>,PushError> {
        self.check(generation)?;
        match self.phase {
            Phase::NeedCatchUp=>{},
            Phase::Backoff(at) if now_ms>=at=>{},
            _=>return Ok(None),
        }
        self.sequence=self.sequence.checked_add(1).ok_or(PushError::Sequence)?;
        self.phase=Phase::CatchingUp(self.sequence);
        let refresh_session_first=!self.first;
        self.first=false;
        Ok(Some(CatchUp{serial:self.sequence,refresh_session_first}))
    }
    /// Only after the owner attempts delta sync for every scoped mail account
    /// may EventSource open. The provider does not replay changes lost offline.
    pub fn after_catch_up<'a>(&mut self,catalog:&'a SessionCatalog,serial:u64)
        ->Result<StreamPlan<'a>,PushError>
    {
        self.check(catalog.generation())?;
        if self.phase!=Phase::CatchingUp(serial) { return Err(PushError::State); }
        self.phase=Phase::Listening(serial);
        Ok(StreamPlan {serial,template:&catalog.current().event_source_url,
            heartbeat_s:HEARTBEAT_S,types:&["Mailbox","Email","Calendar","CalendarEvent","AddressBook","ContactCard","FileNode"]})
    }
    pub fn allow_event(&self,generation:u64,serial:u64)->Result<(),PushError> {
        self.check(generation)?;
        if self.phase!=Phase::Listening(serial) { return Err(PushError::Stale); }
        Ok(())
    }
    /// Treat normal EOF exactly like a dropped stream. jitter_permille is a
    /// trusted native independent draw; clamp it to the Go ±25% interval.
    pub fn stream_ended(
        &mut self,generation:u64,serial:u64,now_ms:u64,jitter_permille:u16,
    )->Result<u64,PushError> {
        self.allow_event(generation,serial)?;
        let wait=self.delay_ms.saturating_mul(u64::from(jitter_permille.clamp(750,1250)))/1000;
        let next=now_ms.saturating_add(wait);
        self.phase=Phase::Backoff(next);
        self.delay_ms=self.delay_ms.saturating_mul(2).min(LIMIT_MS);
        Ok(next)
    }
    pub fn wake(&mut self,generation:u64)->Result<(),PushError>{
        self.check(generation)?;
        // Do not recycle serials; late events from the closed stream must
        // never match the new same-generation subscription.
        self.phase=Phase::NeedCatchUp;
        self.first=false;
        self.delay_ms=INITIAL_MS;
        Ok(())
    }
    pub fn retire(&mut self) { self.phase=Phase::Retired; }
}


/// Build the original bounded mail EventSource target from the authenticated
/// session's already approved URL template. Do not insert UI-selected URLs.
pub fn mail_stream_url(
    plan:&StreamPlan<'_>,allowed:&crate::native_oauth::ApprovedOrigins,
)->Result<String,crate::native_blob::BlobError> {
    let ping=plan.heartbeat_s.to_string();
    let types=plan.types.join(",");
    crate::native_blob::expand(plan.template,&[("types",&types),("closeafter","no"),("ping",&ping)],allowed)
}


pub struct PimNotice {
    pub account:String,pub kind:crate::pim_store::Kind,pub state:String,
}
pub fn pim_notices(catalog:&mut SessionCatalog,generation:u64,frame:&[u8])
    ->Result<Vec<PimNotice>,PushError>
{
    if generation!=catalog.generation(){return Err(PushError::Stale);}
    if frame.len()>MAX_EVENT_BYTES{return Err(PushError::Decode);}
    let decoded:StateChange=serde_json::from_slice(frame).map_err(|_| PushError::Decode)?;
    if decoded.event_type!="StateChange"{return Err(PushError::Decode);}
    let mut rows=vec![];
    for (id,states) in decoded.changed {
        if !jmap_id(&id){return Err(PushError::Decode);}
        let Some(account)=catalog.current().accounts.get(&id) else {catalog.queue_refresh();continue;};
        let local=local_id(catalog.prefix(),&id);
        for (name,state) in states {
            let Some(kind)=crate::pim_store::Kind::from_wire(&name) else {continue;};
            if account.account_capabilities.contains_key(kind.capability())&&!state.is_empty()&&state.len()<=4096 {
                rows.push(PimNotice{account:local.clone(),kind,state});
            }
        }
    }
    Ok(rows)
}
