//! The original application ABI over the native Rust owner. The registry
//! has no IPC registration itself: the platform must pass a verified,
//! one-document top-frame lease before reading or mutating anything.
use crate::{legacy_client::{LegacyRead,MutationRun},
    native_mail_worker::{MailEvent,MessageChange,NativeMailWorker,Task,TaskOutput},
    native_pim_read::Read as PimRead,original_pim_edits::Action as PimEdit,native_notes::Action as Notes};
use czlmail_core::mail_mutation::Placement;
use serde::de::DeserializeOwned;
use base64::{Engine,engine::general_purpose::STANDARD};
use std::{collections::BTreeMap,sync::{Arc,atomic::AtomicBool}};
use serde_json::{Value,json};

const MAX_REQUEST:usize=4<<20;
pub(crate) const MAX_NOTE_ATTACH_WIRE:usize=36<<20;
pub(crate) fn request_limit(method:&str)->usize{
    if method=="AddNoteAttachment"{MAX_NOTE_ATTACH_WIRE}else{MAX_REQUEST}
}
const MAX_ARGUMENTS:usize=12;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum BridgeError { Frame, Lease, Method, Args, Oversize, Owner, Unavailable, NoTrashMailbox, Note(crate::native_notes::Error), Original(&'static str), WriteUnconfirmed }

pub enum CallClass { Read, MailMutation, Compose, PimEdit, Notes, Account, Event }
pub struct OriginalCommand {
    pub task:Task,
    kind:ResultKind,
    pub class:CallClass,
}
#[derive(Clone,Copy)]
enum ResultKind { Json, Void, DraftID, DraftRefs, Send, Events, SignInVoid, SignInId, SessionVoid }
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
        if arguments.len()>request_limit(method)||method.len()>80{return Err(BridgeError::Oversize);}
        let mut a:Vec<Value>=serde_json::from_slice(arguments).map_err(|_|BridgeError::Args)?;
        if a.len()>MAX_ARGUMENTS{return Err(BridgeError::Args);}
        let read=|task| Ok(Self{task,kind:ResultKind::Json,class:CallClass::Read});
        let write=|task| Ok(Self{task,kind:ResultKind::Void,class:CallClass::MailMutation});
        let pim=|account,action| Ok(Self{task:Task::OriginalPimEdit{account,action},
            kind:ResultKind::Json,class:CallClass::PimEdit});
        let notes=|action| Ok(Self{task:Task::Notes(action),kind:ResultKind::Json,class:CallClass::Notes});
        match method {
            "GetSessionStatus"=>{count(&a,0)?;read(Task::Read(LegacyRead::GetSessionStatus([])))}
            "ListSignIns"=>{count(&a,0)?;read(Task::Read(LegacyRead::ListSignIns([])))}
            "SignIn"|"AddSignInOAuth"|"SignInAgainOAuth"=>{
                let (target,offset)=match method {
                    "SignIn"=>{count(&a,3)?;(Some(String::new()),0)},
                    "AddSignInOAuth"=>{count(&a,3)?;(None,0)},
                    _=>{count(&a,4)?;(Some(id(&a,0)?),1)},
                };
                let server=string(&a,offset,4096)?.trim().to_owned();
                let idp=string(&a,offset+1,4096)?.trim().to_owned();
                let client=string(&a,offset+2,2048)?.trim().to_owned();
                if server.is_empty(){return Err(BridgeError::Original("2050 mail server address is required"));}
                if idp.is_empty()!=client.is_empty(){
                    return Err(BridgeError::Original("2052 identity provider address and client ID must be provided together"));
                }
                let selection=crate::native_login_flow::OAuthChoice{mail_origin:server,
                    explicit_issuer:(!idp.is_empty()).then_some(idp),public_client_id:(!client.is_empty()).then_some(client)};
                let kind=if target.is_none(){ResultKind::SignInId}else{ResultKind::SignInVoid};
                Ok(Self{task:Task::BeginOAuth{sign_in:target,choice:selection,ui:None},kind,class:CallClass::Account})
            }
            "SignInWithPassword"|"AddSignInWithPassword"|"SignInAgainWithPassword"=>{
                let (target,offset)=match method {
                    "SignInWithPassword"=>{count(&a,3)?;(Some(String::new()),0)},
                    "AddSignInWithPassword"=>{count(&a,3)?;(None,0)},
                    _=>{count(&a,4)?;(Some(id(&a,0)?),1)},
                };
                let server=string(&a,offset,4096)?.trim().to_owned();
                let username=string(&a,offset+1,320)?.trim().to_owned();
                let Value::String(owned)=std::mem::take(&mut a[offset+2]) else{return Err(BridgeError::Args);};
                let mut owned=owned.into_bytes();
                if server.is_empty()||username.is_empty()||owned.is_empty(){
                    owned.fill(0);return Err(BridgeError::Original("2051 server, email and app password are all required"));
                }
                if owned.len()>16384||owned.contains(&0){owned.fill(0);return Err(BridgeError::Args);}
                let password=czlmail_core::native_auth_client::Secret::from_platform(owned).map_err(|_|BridgeError::Args)?;
                let kind=if target.is_none(){ResultKind::SignInId}else{ResultKind::SignInVoid};
                Ok(Self{task:Task::BeginPassword{sign_in:target,server,username,password,ui:None},kind,class:CallClass::Account})
            }
            "CancelSignIn"|"SignOut"|"SignOutOf"|"RetrySession"|"RetrySignIn"=>{
                let task=match method {
                    "CancelSignIn"=>{count(&a,0)?;Task::CancelLogin},
                    "SignOut"=>{count(&a,0)?;Task::SignOut(String::new())},
                    "SignOutOf"=>{count(&a,1)?;Task::SignOut(id(&a,0)?)},
                    "RetrySession"=>{count(&a,0)?;Task::Restore(String::new())},
                    _=>{count(&a,1)?;Task::Restore(id(&a,0)?)},
                };
                Ok(Self{task,kind:ResultKind::SessionVoid,class:CallClass::Account})
            }
            "ProbeServer"=>{count(&a,1)?;read(Task::ProbeServer(string(&a,0,4096)?))}
            "ListAccounts"=>{count(&a,0)?;read(Task::Read(LegacyRead::ListAccounts([])))}
            "GetSettings"=>{count(&a,0)?;read(Task::Read(LegacyRead::GetSettings([])))}
            "SaveSettings"=>{
                count(&a,1)?;
                Ok(Self{task:Task::SaveSettings(argument(&a,0)?),kind:ResultKind::SessionVoid,class:CallClass::Account})
            }
            "PullMailbox"=>{
                count(&a,2)?;
                Ok(Self{task:Task::PullMailbox{account:account(&a,0)?,mailbox:id(&a,1)?},
                    kind:ResultKind::SessionVoid,class:CallClass::Account})
            }
            "ListMailboxes"=>{count(&a,1)?;read(Task::Read(LegacyRead::ListMailboxes((account(&a,0)?,))))}
            "CreateMailbox"|"RenameMailbox"|"MoveMailbox"|"DeleteMailbox"=>{
                use czlmail_core::mailbox_actions::Edit;
                count(&a,3)?;
                let who=account(&a,0)?;
                let folder=id(&a,1)?;
                let optional=|v:String| (!v.is_empty()).then_some(v);
                let edit=match method{
                    "CreateMailbox"=>Edit::Create{parent:optional(folder),name:string(&a,2,4096)?},
                    "RenameMailbox"=>Edit::Rename{id:folder,name:string(&a,2,4096)?},
                    "MoveMailbox"=>Edit::Move{id:folder,parent:optional(id(&a,2)?)},
                    _=>{
                        if argument::<bool>(&a,2)?{
                            return Err(BridgeError::Original("永久删除文件夹内的邮件尚未接入原生确认"));
                        }
                        Edit::DeleteEmpty{id:folder}
                    }
                };
                Ok(Self{task:Task::EditMailbox{account:who,edit},kind:ResultKind::Json,class:CallClass::MailMutation})
            }
            "MarkMailboxRead"=>{
                count(&a,2)?;
                Ok(Self{task:Task::ReadWholeMailbox{account:account(&a,0)?,mailbox:id(&a,1)?},
                    kind:ResultKind::Json,class:CallClass::MailMutation})
            }
            "LocateEmail"=>{count(&a,3)?;read(Task::LocateEmail{
                account:account(&a,0)?,id:id(&a,1)?,preferred:id(&a,2)?})}
            "SyncNow"=>{
                count(&a,1)?;
                Ok(Self{task:Task::SyncAccount(account(&a,0)?),kind:ResultKind::SessionVoid,class:CallClass::Account})
            }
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
            "SaveCalendar"=>{count(&a,4)?;pim(account(&a,0)?,PimEdit::SaveCalendar{
                id:id(&a,1)?,name:string(&a,2,1024)?,color:string(&a,3,128)?})}
            "SetCalendarVisible"=>{count(&a,3)?;pim(account(&a,0)?,PimEdit::CalendarVisible{
                id:id(&a,1)?,visible:argument(&a,2)?})}
            "SaveAddressBook"=>{count(&a,3)?;pim(account(&a,0)?,PimEdit::SaveBook{id:id(&a,1)?,name:string(&a,2,1024)?})}
            "SaveContact"=>{
                count(&a,1)?;
                let form:Value=argument(&a,0)?;
                let id=form["accountId"].as_str().filter(|a|a.len()<=256&&!a.contains('\0'))
                    .ok_or(BridgeError::Args)?.to_owned();
                pim(id,PimEdit::SaveContact(form))
            }
            "MoveContacts"=>{count(&a,3)?;pim(account(&a,0)?,PimEdit::MoveContacts{ids:ids(&a,1)?,book:id(&a,2)?})}
            "CreateFolder"=>{count(&a,3)?;pim(account(&a,0)?,PimEdit::CreateFolder{parent:id(&a,1)?,name:string(&a,2,1024)?})}
            "RenameFile"=>{count(&a,3)?;pim(account(&a,0)?,PimEdit::RenameFile{id:id(&a,1)?,name:string(&a,2,1024)?})}
            "MoveFiles"=>{count(&a,3)?;pim(account(&a,0)?,PimEdit::MoveFiles{ids:ids(&a,1)?,parent:id(&a,2)?})}
            "SaveEvent"=>{
                count(&a,1)?;
                let form:crate::original_pim_edits::EventForm=argument(&a,0)?;
                pim(form.account_id.clone(),PimEdit::SaveEvent(form))
            }
            "ListTasks"=>{count(&a,0)?;read(Task::PimRead(PimRead::Tasks))}
            "SaveTask"=>{
                count(&a,1)?;
                let form:crate::original_pim_edits::TaskForm=argument(&a,0)?;
                pim(form.account_id.clone(),PimEdit::SaveTask(form))
            }
            "SetTaskProgress"|"SetTaskCompleted"=>{
                count(&a,3)?;
                let progress=if method=="SetTaskCompleted" {(if argument::<bool>(&a,2)?{"completed"}else{"needs-action"}).to_owned()}
                    else{string(&a,2,32)?};
                pim(account(&a,0)?,PimEdit::TaskProgress{id:id(&a,1)?,progress})
            }
            "MoveEvent"=>{count(&a,4)?;pim(account(&a,0)?,PimEdit::MoveEvent{
                id:id(&a,1)?,recurrence:string(&a,2,64)?,start:string(&a,3,64)?})}
            "FileFavorites"=>{count(&a,0)?;read(Task::PimRead(PimRead::Favorites))}
            "SetFileFavorite"=>{
                count(&a,3)?;
                Ok(Self{task:Task::FavoriteFile{account:account(&a,0)?,id:id(&a,1)?,flag:argument(&a,2)?},
                    kind:ResultKind::Json,class:CallClass::PimEdit})
            }
            "ListFiles"=>{count(&a,2)?;read(Task::PimRead(PimRead::Files{account:account(&a,0)?,parent:id(&a,1)?}))}
            "SearchFiles"=>{count(&a,2)?;read(Task::PimRead(PimRead::FindFiles{account:account(&a,0)?,query:string(&a,1,4096)?}))}
            "FilePath"=>{count(&a,2)?;read(Task::PimRead(PimRead::Path{account:account(&a,0)?,node:id(&a,1)?}))}
            "GetNoteConfig"=>{count(&a,0)?;notes(Notes::Config)}
            "SyncNotes"=>{
                count(&a,0)?;
                Ok(Self{task:Task::SyncNotes,kind:ResultKind::Json,class:CallClass::Notes})
            }
            "BindNoteVault"=>{
                count(&a,2)?;
                Ok(Self{task:Task::BindNotesVault{account:account(&a,0)?,root:id(&a,1)?},
                    kind:ResultKind::Json,class:CallClass::Notes})
            }
            "ListNoteVaults"=>{count(&a,0)?;notes(Notes::Vaults)}
            "ListNotes"=>{count(&a,4)?;notes(Notes::List{vault:id(&a,0)?,parent:id(&a,1)?,
                query:string(&a,2,4096)?,trash:argument(&a,3)?})}
            "OpenNoteLink"=>{count(&a,3)?;notes(Notes::OpenLink{vault:id(&a,0)?,id:id(&a,1)?,relative:string(&a,2,4096)?})}
            "ListNoteProblems"=>{count(&a,1)?;notes(Notes::Problems(id(&a,0)?))}
            "CompareNote"=>{count(&a,2)?;notes(Notes::Compare{vault:id(&a,0)?,id:id(&a,1)?})}
            "AddNoteAttachment"=>{
                count(&a,5)?;
                let encoded=a[4].as_str().ok_or(BridgeError::Args)?;
                if encoded.len()>(25usize<<20).div_ceil(3)*4{return Err(BridgeError::Oversize);}
                let bytes=if encoded.contains(['\r','\n']){
                    STANDARD.decode(encoded.replace(['\r','\n'],""))
                }else{STANDARD.decode(encoded)};
                let bytes=bytes.map_err(|_|BridgeError::Args)?;
                if bytes.len()>25<<20{return Err(BridgeError::Oversize);}
                Ok(Self{task:Task::NoteAttachment(crate::native_notes::AttachmentInput{vault:id(&a,0)?,id:id(&a,1)?,
                    revision:argument(&a,2)?,name:string(&a,3,240)?,bytes}),kind:ResultKind::Json,class:CallClass::Notes})
            }
            "ResolveNote"=>{
                count(&a,6)?;
                Ok(Self{task:Task::ResolveNote(crate::native_notes::Resolve{vault:id(&a,0)?,id:id(&a,1)?,
                    revision:argument(&a,2)?,version:string(&a,3,64)?,strategy:string(&a,4,32)?,
                    content:string(&a,5,4<<20)?}),kind:ResultKind::Json,class:CallClass::Notes})
            }
            "ReadNote"=>{count(&a,2)?;notes(Notes::Read{vault:id(&a,0)?,id:id(&a,1)?})}
            "CreateNote"=>{count(&a,2)?;notes(Notes::Create{input:argument(&a,0)?,directory:argument(&a,1)?})}
            "UpdateNote"=>{count(&a,1)?;notes(Notes::Update(argument(&a,0)?))}
            "StashNote"=>{count(&a,1)?;notes(Notes::Stash(argument(&a,0)?))}
            "MoveNote"=>{count(&a,1)?;notes(Notes::Move(argument(&a,0)?))}
            "TrashNote"=>{count(&a,4)?;notes(Notes::Trash{vault:id(&a,0)?,id:id(&a,1)?,
                revision:argument(&a,2)?,restore:argument(&a,3)?})}
            // Native credential input, file pickers, destructive bulk
            // commands and open-system/actions are deliberately not generic.
            _=>Err(BridgeError::Method),
        }
    }
    pub fn events()->Self {Self{task:Task::Events,kind:ResultKind::Events,class:CallClass::Event}}
    pub(crate) fn dispatch(mut self,owner:&NativeMailWorker,document:Arc<AtomicBool>)->Result<Value,BridgeError> {
        match &mut self.task {
            Task::BeginOAuth{ui,..}|Task::BeginPassword{ui,..}=>*ui=Some(Arc::clone(&document)),
            _=>{},
        }
        let output=owner.post_document(self.task,document).map_err(failure)?;
        match (self.kind,output) {
            (ResultKind::SignInVoid|ResultKind::SignInId,TaskOutput::LoginCompletion(result))=>{
                let id=result.recv_timeout(std::time::Duration::from_secs(660))
                    .map_err(|_|BridgeError::Original("登录等待超时，请检查会话状态"))?.map_err(failure)?;
                Ok(if matches!(self.kind,ResultKind::SignInId){json!(id)}else{Value::Null})
            }
            (ResultKind::SignInVoid|ResultKind::SignInId,TaskOutput::SignedIn(id))=>
                Ok(if matches!(self.kind,ResultKind::SignInId){json!(id)}else{Value::Null}),
            (ResultKind::SessionVoid,TaskOutput::Done|TaskOutput::Ready|TaskOutput::RestorePending)=>Ok(Value::Null),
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
fn failure(error:crate::native_mail_worker::NativeClientError)->BridgeError{
    use crate::native_mail_worker::NativeClientError as Native;
    match error {
        Native::WriteUnconfirmed=>BridgeError::WriteUnconfirmed,
        Native::AlreadyPulling=>BridgeError::Original("2080 this folder is already being pulled"),
        Native::Folder(cause)=>{
            use czlmail_core::mailbox_actions::Error;
            match cause {
                Error::Name=>BridgeError::Original("2193 invalid folder name"),
                Error::Cycle=>BridgeError::Original("2194 cannot move a folder into itself"),
                Error::FolderNotEmpty=>BridgeError::Original("2191 folder is not empty"),
                Error::HasChildren=>BridgeError::Original("2192 folder has subfolders"),
                Error::System=>BridgeError::Original("2195 system folders cannot be deleted"),
                Error::Refused=>BridgeError::Original("2190 folder operation refused"),
                Error::Ambiguous=>BridgeError::WriteUnconfirmed,
                _=>BridgeError::Owner,
            }
        },
        Native::NoTrashMailbox=>BridgeError::NoTrashMailbox,
        Native::Note(cause)=>BridgeError::Note(cause),
        Native::Auth(crate::native_login_flow::LoginError::Cancelled)=>BridgeError::Original("登录已取消"),
        Native::Auth(crate::native_login_flow::LoginError::TimedOut)=>BridgeError::Original("登录已超时"),
        Native::Auth(crate::native_login_flow::LoginError::Browser)=>BridgeError::Original("无法打开授权浏览器"),
        _=>BridgeError::Owner,
    }
}
pub(crate) fn event(event:MailEvent)->Option<Value> {
    match event {
        MailEvent::Changed{account}=>Some(json!({"name":"mail:changed","args":[account]})),
        MailEvent::PimChanged{account,kind}=>Some(json!({"name":"pim:changed","args":[{"accountId":account,"type":kind}]})),
        MailEvent::PullProgress(payload)=>Some(json!({"name":"mail:pull-progress","args":[payload]})),
        MailEvent::SettingsChanged=>Some(json!({"name":"settings:changed","args":[]})),
        MailEvent::NotesChanged=>Some(json!({"name":"notes:changed","args":[]})),
        MailEvent::AccountsChanged=>Some(json!({"name":"session:accounts-changed","args":[]})),
        // Desktop notifications and sign-in progress use their own old
        // native channels; do not leak raw message IDs to another frame.
        _=>None,
    }
}
