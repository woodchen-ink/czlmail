//! The original application ABI over the native Rust owner. The registry
//! has no IPC registration itself: the platform must pass a verified,
//! one-document top-frame lease before reading or mutating anything.
use crate::{legacy_client::{LegacyRead,MutationRun},
    native_mail_worker::{MailEvent,MessageChange,NativeMailWorker,Task,TaskOutput},
    native_pim_read::Read as PimRead};
use czlmail_core::mail_mutation::Placement;
use serde::de::DeserializeOwned;
use std::{collections::BTreeMap,sync::{Arc,atomic::AtomicBool}};
use serde_json::{Value,json};

const MAX_REQUEST:usize=4<<20;
const MAX_ARGUMENTS:usize=12;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum BridgeError { Frame, Lease, Method, Args, Oversize, Owner, Unavailable, NoTrashMailbox, WriteUnconfirmed }

pub enum CallClass { Read, MailMutation, Compose, Event }
pub struct OriginalCommand {
    pub task:Task,
    kind:ResultKind,
    pub class:CallClass,
}
#[derive(Clone,Copy)]
enum ResultKind { Json, Void, DraftID, DraftRefs, Send, Events }
fn argument<T:DeserializeOwned>(args:&[Value],at:usize)->Result<T,BridgeError> {
    serde_json::from_value(args.get(at).ok_or(BridgeError::Args)?.clone()).map_err(|_|BridgeError::Args)
}
fn count(args:&[Value],expected:usize)->Result<(),BridgeError> {
    if args.len()==expected {Ok(())}else{Err(BridgeError::Args)}
}
fn string(args:&[Value],at:usize,max:usize)->Result<String,BridgeError> {
    let value:String=argument(args,at)?;
    if value.len()>max||value.contains('\0'){return Err(BridgeError::Args);}Ok(value)
}
fn account(args:&[Value],at:usize)->Result<String,BridgeError> {
    string(args,at,256)
}
fn id(args:&[Value],at:usize)->Result<String,BridgeError> {string(args,at,256)}
fn ids(args:&[Value],at:usize)->Result<Vec<String>,BridgeError> {
    let values:Vec<String>=argument(args,at)?;
    if values.len()>500||values.iter().any(|id|id.len()>256||id.contains('\0')){
        return Err(BridgeError::Args);
    }
    Ok(values)
}
fn timed(args:&[Value],at:usize)->Result<i64,BridgeError> {
    string(args,at,64)?.parse::<jiff::Timestamp>().map(|t| t.as_second()).map_err(|_|BridgeError::Args)
}
impl OriginalCommand {
    pub fn parse(method:&str,arguments:&[u8])->Result<Self,BridgeError> {
        if arguments.len()>MAX_REQUEST||method.len()>80{return Err(BridgeError::Oversize);}
        let a:Vec<Value>=serde_json::from_slice(arguments).map_err(|_|BridgeError::Args)?;
        if a.len()>MAX_ARGUMENTS{return Err(BridgeError::Args);}
        let read=|task| Ok(Self{task,kind:ResultKind::Json,class:CallClass::Read});
        let write=|task| Ok(Self{task,kind:ResultKind::Void,class:CallClass::MailMutation});
        match method {
            "GetSessionStatus"=>{count(&a,0)?;read(Task::Read(LegacyRead::GetSessionStatus([])))}
            "ListSignIns"=>{count(&a,0)?;read(Task::Read(LegacyRead::ListSignIns([])))}
            "ListAccounts"=>{count(&a,0)?;read(Task::Read(LegacyRead::ListAccounts([])))}
            "GetSettings"=>{count(&a,0)?;read(Task::Read(LegacyRead::GetSettings([])))}
            "ListMailboxes"=>{count(&a,1)?;read(Task::Read(LegacyRead::ListMailboxes((account(&a,0)?,))))}
            "ListEmails"=>{count(&a,4)?;read(Task::ReadMailbox{account:account(&a,0)?,mailbox:id(&a,1)?,
                limit:argument(&a,2)?,offset:argument(&a,3)?})}
            "ListUnified"=>{count(&a,3)?;read(Task::Read(LegacyRead::ListUnified(
                string(&a,0,128)?,argument(&a,1)?,argument(&a,2)?)))}
            "GetEmail"|"FetchBody"=>{count(&a,2)?;read(Task::ReadEmail{account:account(&a,0)?,id:id(&a,1)?,
                load_body:method=="FetchBody"})}
            "SearchEmailsScoped"=>{count(&a,3)?;read(Task::Read(LegacyRead::SearchEmailsScoped(Box::new(argument(&a,0)?),
                string(&a,1,4096)?,argument(&a,2)?)))}
            "ThreadEmails"=>{count(&a,2)?;read(Task::Read(LegacyRead::ThreadEmails(account(&a,0)?,id(&a,1)?)))}
            "LatestInThread"=>{count(&a,2)?;read(Task::Read(LegacyRead::LatestInThread(account(&a,0)?,id(&a,1)?)))}
            "MarkRead"|"MarkFlagged"|"SetPinned"=>{
                count(&a,3)?;let requested=ids(&a,1)?;let enabled:bool=argument(&a,2)?;
                let change=match method {
                    "MarkRead"=>MessageChange::Read(requested,enabled),
                    "MarkFlagged"=>MessageChange::Flag(requested,enabled),
                    _=>MessageChange::Pin(requested,enabled),
                };
                write(Task::Change{account:account(&a,0)?,change})
            }
            "MoveEmails"=>{count(&a,3)?;write(Task::Change{account:account(&a,0)?,
                change:MessageChange::Move(ids(&a,1)?,id(&a,2)?)})}
            "ArchiveEmails"|"TrashEmails"|"MarkJunk"=>{
                let junk=if method=="MarkJunk" {count(&a,3)?;Some(argument(&a,2)?)}else{count(&a,2)?;None};
                let kind=match (method,junk) {
                    ("ArchiveEmails",_)=>"archive",("TrashEmails",_)=>"trash",
                    ("MarkJunk",Some(true))=>"junk",_=>"inbox",
                };
                write(Task::MoveByKind{account:account(&a,0)?,ids:ids(&a,1)?,kind,junk})
            }
            "EmailPlacements"=>{count(&a,2)?;read(Task::Placements{account:account(&a,0)?,ids:ids(&a,1)?})}
            "RestoreEmails"=>{
                count(&a,2)?;
                let places:Vec<Placement>=argument(&a,1)?;
                if places.len()>500||places.iter().any(|p|p.id.len()>256||p.mailbox_ids.len()>500||
                    p.mailbox_ids.iter().any(|id|id.len()>256)){return Err(BridgeError::Args);}
                write(Task::Change{account:account(&a,0)?,change:MessageChange::Restore(places)})
            }
            "ListLabels"=>{count(&a,1)?;read(Task::ListLabels{account:account(&a,0)?})}
            "ListIdentities"=>{count(&a,1)?;read(Task::ListIdentities{account:account(&a,0)?})}
            "SetLabel"=>{
                count(&a,4)?;
                let label=string(&a,2,1024)?.trim().to_lowercase();
                if label.is_empty()||label.starts_with('$'){return Err(BridgeError::Args);}
                write(Task::Change{account:account(&a,0)?,change:MessageChange::Keywords(ids(&a,1)?,
                    BTreeMap::from([(label,argument(&a,3)?)]))})
            }
            "SaveDraft"|"SaveDraftRefs"|"SendEmail"=>{
                count(&a,1)?;
                let request=argument(&a,0)?;
                let (task,kind)=match method {
                    "SaveDraft"=>(Task::SaveDraft(request),ResultKind::DraftID),
                    "SaveDraftRefs"=>(Task::SaveDraft(request),ResultKind::DraftRefs),
                    _=>(Task::Send(request),ResultKind::Send),
                };
                Ok(Self{task,kind,class:CallClass::Compose})
            }
            "VerifySignature"=>{count(&a,2)?;read(Task::VerifySignature{account:account(&a,0)?,email:id(&a,1)?})}
            "OpenEmlAttachment"=>{count(&a,3)?;read(Task::OpenEmlAttachment{account:account(&a,0)?,email:id(&a,1)?,blob:id(&a,2)?})}
            "ListCalendars"=>{count(&a,0)?;read(Task::PimRead(PimRead::Calendars))}
            "ListEvents"=>{count(&a,2)?;read(Task::PimRead(PimRead::Events{from:timed(&a,0)?,to:timed(&a,1)?}))}
            "GetEvent"=>{count(&a,2)?;read(Task::PimRead(PimRead::Event{account:account(&a,0)?,id:id(&a,1)?}))}
            "ListAddressBooks"=>{count(&a,0)?;read(Task::PimRead(PimRead::AddressBooks))}
            "ListContacts"=>{count(&a,3)?;read(Task::PimRead(PimRead::Contacts{
                account:account(&a,0)?,book:id(&a,1)?,query:string(&a,2,4096)?}))}
            "GetContact"=>{count(&a,2)?;read(Task::PimRead(PimRead::Contact{account:account(&a,0)?,id:id(&a,1)?}))}
            "ListFiles"=>{count(&a,2)?;read(Task::PimRead(PimRead::Files{account:account(&a,0)?,parent:id(&a,1)?}))}
            "SearchFiles"=>{count(&a,2)?;read(Task::PimRead(PimRead::FindFiles{account:account(&a,0)?,query:string(&a,1,4096)?}))}
            "FilePath"=>{count(&a,2)?;read(Task::PimRead(PimRead::Path{account:account(&a,0)?,node:id(&a,1)?}))}
            // Native credential input, file pickers, destructive bulk
            // commands and open-system/actions are deliberately not generic.
            _=>Err(BridgeError::Method),
        }
    }
    pub fn events()->Self {Self{task:Task::Events,kind:ResultKind::Events,class:CallClass::Event}}
    pub(crate) fn dispatch(self,owner:&NativeMailWorker,document:Arc<AtomicBool>)->Result<Value,BridgeError> {
        let output=owner.post_document(self.task,document).map_err(|error| match error {
            crate::native_mail_worker::NativeClientError::WriteUnconfirmed=>BridgeError::WriteUnconfirmed,
            crate::native_mail_worker::NativeClientError::NoTrashMailbox=>BridgeError::NoTrashMailbox,
            _=>BridgeError::Owner,
        })?;
        match (self.kind,output) {
            (ResultKind::Json,TaskOutput::Json(value))=>Ok(value),
            (ResultKind::Void,TaskOutput::Mutation(MutationRun::NoChange|MutationRun::Reconciled|
                MutationRun::AcknowledgedRefreshPending(_)))=>Ok(Value::Null),
            (ResultKind::DraftID,TaskOutput::Draft(saved))=>Ok(json!(saved.id)),
            (ResultKind::DraftRefs,TaskOutput::Draft(saved))=>Ok(json!({"id":saved.id,"attachments":saved.attachments})),
            (ResultKind::Send,TaskOutput::Sent(sent)) if sent.acknowledged==sent.total && sent.stopped.is_none()=>Ok(Value::Null),
            (ResultKind::Send,TaskOutput::Sent(_))=>Err(BridgeError::WriteUnconfirmed),
            (ResultKind::Events,TaskOutput::Events(events))=>Ok(Value::Array(events.into_iter().filter_map(event).collect())),
            _=>Err(BridgeError::Unavailable),
        }
    }
}
fn event(event:MailEvent)->Option<Value> {
    match event {
        MailEvent::Changed{account}=>Some(json!({"name":"mail:changed","args":[account]})),
        MailEvent::PimChanged{account,kind}=>Some(json!({"name":"pim:changed","args":[{"accountId":account,"type":kind}]})),
        MailEvent::AccountsChanged=>Some(json!({"name":"session:accounts-changed","args":[]})),
        // Desktop notifications and sign-in progress use their own old
        // native channels; do not leak raw message IDs to another frame.
        _=>None,
    }
}
