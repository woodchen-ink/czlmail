//! Actual native app service graph, on one worker lane. There is no
//! Tauri invoke registration: only a separately verified original app frame
//! and profile handoff may start the future native launcher.
use crate::{
    legacy_client::{LegacyClient,LegacyRead,MutationRun,NativeActiveSession,NativeReadFill,NativeRestoreState},
    native_html_text::LegacyHtmlText,native_profile::DesktopProfile,
    platform_http::{DesktopHttp,DesktopHttpFactory,PinnedHosts},platform_keyring::DesktopKeyring,
};
use czlmail_core::{
    compose_flow::{self,ComposeIo,ComposeIoError,Saved,SendResult},
    compose_plan::{self,AttachmentRef,ComposeRequest,DraftContext,SigningPlan},
    mail_mutation::Change,
    mail_store::SessionWriteGate,mail_sync::{MailCoordinator,SyncObserver,WireError},
    native_auth_client::NativeLogin,native_oauth::ApprovedOrigins,
    native_blob::{self,BlobError,DownloadPlan,ImportPlan,ReadUse,UploadPlan},
    native_jmap::{NativeMailAdapter,ReconcileStore,SqliteReconcile},
    profile_session::{OwnedProfileFiles,ProfileError,ProfileNamespace,perform_sign_out},
    session_lifecycle::RoutePlan,split_id,
};
use rusqlite::{Connection,OptionalExtension,params};
use serde_json::Value;
use std::{collections::{BTreeMap,VecDeque},io::Cursor,path::Path,
    sync::mpsc,thread,time::Instant};

const SUBMISSION:&str="urn:ietf:params:jmap:submission";
const MAX_EVENTS:usize=128;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum NativeClientError {Profile(ProfileError),Unavailable,NotSignedIn,Scope,Provider,Rejected}
pub enum MailEvent {
    NewMail {account:String,email_ids:Vec<String>},
    Changed {account:String},
    ReconcilePending {account:String},
    AccountsChanged,
    SignInFinished {accepted:bool},
}
#[derive(Default)]
struct Events(VecDeque<MailEvent>);
impl Events {
    fn push(&mut self,event:MailEvent) {
        if self.0.len()==MAX_EVENTS { self.0.pop_front(); }
        self.0.push_back(event);
    }
}
impl SyncObserver for Events {
    fn unix_seconds(&mut self)->i64 { unix_now() }
    fn new_mail_committed(&mut self,account:&str,ids:&[String]) {
        self.push(MailEvent::NewMail {account:account.to_owned(),email_ids:ids.iter().take(500).cloned().collect()});
    }
    fn mail_round_committed(&mut self,account:&str) {
        self.push(MailEvent::Changed {account:account.to_owned()});
    }
    fn reconcile_failed(&mut self,account:&str,_:WireError) {
        self.push(MailEvent::ReconcilePending {account:account.to_owned()});
    }
}
fn unix_now()->i64 { jiff::Timestamp::now().as_second() }
fn decode_clock(text:&str)->Option<i64> { text.parse::<jiff::Timestamp>().ok().map(|t| t.as_second()) }
fn decode_nanos(text:&str)->Option<i128> { text.parse::<jiff::Timestamp>().ok().map(|t| t.as_nanosecond()) }

pub enum MessageChange {
    Read(Vec<String>,bool), Flag(Vec<String>,bool), Pin(Vec<String>,bool),
    Keywords(Vec<String>,BTreeMap<String,bool>), Move(Vec<String>,String), Junk(Vec<String>,String,bool),
}
impl MessageChange {
    fn as_borrowed(&self)->Change<'_> {
        match self {
            Self::Read(ids,enabled)=>Change::Read {ids,enabled:*enabled},
            Self::Flag(ids,enabled)=>Change::Flag {ids,enabled:*enabled},
            Self::Pin(ids,enabled)=>Change::Pin {ids,enabled:*enabled},
            Self::Keywords(ids,changes)=>Change::Keywords {ids,changes},
            Self::Move(ids,mailbox)=>Change::Move {ids,mailbox},
            Self::Junk(ids,mailbox,junk)=>Change::Junk {ids,mailbox,junk:*junk},
        }
    }
}

/// Worker messages are Rust types only. Do not add Deserialize or relay
/// untrusted front-end payloads directly to this interface.
pub enum Task {
    Restore(String), SignOut(String), Read(LegacyRead),
    BeginOAuth {sign_in:Option<String>,choice:crate::native_login_flow::OAuthChoice},
    BeginPassword {sign_in:Option<String>,server:String,username:String,password:czlmail_core::native_auth_client::Secret},
    CancelLogin,
    ReadMailbox {account:String,mailbox:String,limit:i64,offset:i64},
    ReadEmail {account:String,id:String,load_body:bool},
    Change {account:String,change:MessageChange},
    SaveDraft(ComposeRequest), Send(ComposeRequest), Sync(String),
    RawSource {account:String,email:String},
    ImportRaw {account:String,mailbox:String,bytes:Vec<u8>},
    Events, Stop,
}
pub enum TaskOutput {
    Json(Value), RestorePending, Ready, Done, Mutation(MutationRun),
    Draft(Saved), Sent(SendResult), Raw(Vec<u8>), Imported(String),
    Events(Vec<MailEvent>),
}
struct Envelope {task:Task,result:mpsc::SyncSender<Result<TaskOutput,NativeClientError>>}

pub struct NativeMailWorker { sender:mpsc::SyncSender<Envelope>, thread:Option<thread::JoinHandle<()>> }
impl NativeMailWorker {
    /// Only the explicit native launcher/cutover owner supplies the
    /// verified profile directory, provider DNS pins and origin consent.
    /// Skips old UI files; it is not called by the current Tauri binary.
    pub(crate) fn start(
        namespace:ProfileNamespace,verified_root:std::path::PathBuf,
        allowed:ApprovedOrigins,pins:PinnedHosts,
    )->Result<Self,NativeClientError> {
        let (sender,receiver)=mpsc::sync_channel::<Envelope>(32);
        let (ready_out,ready_in)=mpsc::sync_channel(1);
        let worker=thread::Builder::new().name("czlmail-native-owner".to_owned()).spawn(move || {
            let owner=DesktopOwner::open(namespace,&verified_root,allowed,pins);
            let mut owner=match owner {
                Ok(owner)=>{let _=ready_out.send(Ok(()));owner},
                Err(error)=>{let _=ready_out.send(Err(error));return;}
            };
            loop {
                owner.poll_login();
                owner.poll_push();
                match receiver.recv_timeout(std::time::Duration::from_millis(150)) {
                    Ok(Envelope{task,result})=>{
                        let stop=matches!(&task,Task::Stop);
                        let _=result.send(owner.dispatch(task));
                        if stop { break; }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout)=>(),
                    Err(mpsc::RecvTimeoutError::Disconnected)=>break,
                }
            }
            owner.stop();
        }).map_err(|_| NativeClientError::Unavailable)?;
        ready_in.recv().map_err(|_| NativeClientError::Unavailable)??;
        Ok(Self {sender,thread:Some(worker)})
    }
    pub fn post(&self,task:Task)->Result<TaskOutput,NativeClientError> {
        let (output,response)=mpsc::sync_channel(1);
        self.sender.try_send(Envelope {task,result:output}).map_err(|_| NativeClientError::Unavailable)?;
        response.recv().map_err(|_| NativeClientError::Unavailable)?
    }
    /// Call from a blocking native owner, not the foreground GUI thread.
    pub fn stop(mut self)->Result<(),NativeClientError> {
        let (output,response)=mpsc::sync_channel(1);
        self.sender.send(Envelope {task:Task::Stop,result:output}).map_err(|_| NativeClientError::Unavailable)?;
        let _=response.recv();
        self.thread.take().map_or(Ok(()),|worker| worker.join().map_err(|_| NativeClientError::Unavailable))
    }
}

struct DesktopOwner {
    namespace:ProfileNamespace,profile:DesktopProfile,
    keyring:DesktopKeyring,allowed:ApprovedOrigins,login:NativeLogin<DesktopHttpFactory>,
    legacy:LegacyClient,db:Connection,fill_db:Connection,reconcile_db:Connection,
    sessions:BTreeMap<String,NativeActiveSession<DesktopHttp>>,events:Events,clock:Instant,
    pending_login:Option<PendingLogin>,
    streams:BTreeMap<String,crate::native_sse::MailEventStream>,
}
impl DesktopOwner {
    fn open(
        namespace:ProfileNamespace,root:&Path,allowed:ApprovedOrigins,pins:PinnedHosts,
    )->Result<Self,NativeClientError> {
        let mut profile=DesktopProfile::open_prepared(&namespace,root).map_err(NativeClientError::Profile)?;
        let config=profile.read_owned_config(&namespace).map_err(NativeClientError::Profile)?;
        let legacy=LegacyClient::recover_config(config.as_deref()).map_err(|_| NativeClientError::Rejected)?;
        let open=|| profile.connect_existing_cache().map_err(NativeClientError::Profile);
        let (db,fill_db,reconcile_db)=(open()?,open()?,open()?);
        let login=NativeLogin {factory:DesktopHttpFactory::new(pins),
            keyring_service:namespace.keyring_service().to_owned()};
        Ok(Self {namespace,profile,keyring:DesktopKeyring,allowed,login,legacy,db,fill_db,reconcile_db,
            sessions:BTreeMap::new(),events:Events::default(),clock:Instant::now(),pending_login:None,streams:BTreeMap::new()})
    }
    fn restore(&mut self,sign_in:String)->Result<TaskOutput,NativeClientError> {
        if self.sessions.contains_key(&sign_in) { return Ok(TaskOutput::Ready); }
        let now_ms=u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
        match self.legacy.restore_native(&mut self.db,&self.namespace,&self.allowed,&sign_in,
            &mut self.keyring,&mut self.login,now_ms,unix_now()).map_err(|_| NativeClientError::Rejected)? {
            NativeRestoreState::Pending(_)=>Ok(TaskOutput::RestorePending),
            NativeRestoreState::Ready(active)=>{
                self.sessions.insert(sign_in,active);
                self.events.push(MailEvent::AccountsChanged);
                Ok(TaskOutput::Ready)
            }
        }
    }
    fn sign_out(&mut self,sign_in:&str)->Result<TaskOutput,NativeClientError> {
        if self.pending_login.as_ref().is_some_and(|pending| pending.ticket.sign_in()==sign_in) {
            self.cancel_login();
        }
        self.streams.remove(sign_in);
        if let Some(mut active)=self.sessions.remove(sign_in) {
            active.retire_state().map_err(|_| NativeClientError::Unavailable)?;
        }
        let effect=perform_sign_out(self.legacy.sessions_mut(),&self.namespace,sign_in,&mut self.profile,
            &mut self.keyring,&mut self.login).map_err(|_| NativeClientError::NotSignedIn)?;
        effect.file.map_err(NativeClientError::Profile)?;
        effect.keyring.map_err(NativeClientError::Profile)?;
        self.events.push(MailEvent::AccountsChanged);
        Ok(TaskOutput::Done)
    }
    fn route(&self,account:&str)->Result<(&str,u64),NativeClientError> {
        // Borrow the prefix from the original map rather than a renderer
        // string so downstream IO only sees current owner routes.
        let (prefix,_)=split_id(account);
        let (stored,entry)=self.sessions.get_key_value(prefix).ok_or(NativeClientError::NotSignedIn)?;
        let RoutePlan::Ready {generation,..}=self.legacy.sessions().route(account,0) else {
            return Err(NativeClientError::NotSignedIn);
        };
        if !entry.write_gate.matches_route(account,generation) { return Err(NativeClientError::Scope); }
        Ok((stored,generation))
    }
    fn dispatch(&mut self,task:Task)->Result<TaskOutput,NativeClientError> {
        match task {
            Task::Restore(prefix)=>self.restore(prefix),
            Task::BeginOAuth{sign_in,choice}=>self.oauth_login(sign_in,choice),
            Task::BeginPassword{sign_in,server,username,password}=>self.password_login(sign_in,server,username,password),
            Task::CancelLogin=>{self.cancel_login();Ok(TaskOutput::Done)},
            Task::SignOut(prefix)=>self.sign_out(&prefix),
            Task::Read(request)=>self.legacy.dispatch_cached(&self.db,request).map(TaskOutput::Json)
                .map_err(|_| NativeClientError::Rejected),
            Task::ReadMailbox{account,mailbox,limit,offset}=>self.mailbox(&account,&mailbox,limit,offset),
            Task::ReadEmail{account,id,load_body}=>self.read_message(&account,&id,load_body),
            Task::Change{account,change}=>self.change(&account,&change),
            Task::SaveDraft(request)=>self.compose(request,false),
            Task::Send(request)=>self.compose(request,true),
            Task::Sync(prefix)=>{self.sync_prefix(&prefix)?;Ok(TaskOutput::Done)}
            Task::RawSource{account,email}=>self.raw(&account,&email),
            Task::ImportRaw{account,mailbox,bytes}=>self.import(&account,&mailbox,bytes),
            Task::Events=>Ok(TaskOutput::Events(self.events.0.drain(..).collect())),
            Task::Stop=>Ok(TaskOutput::Done),
        }
    }
    fn mailbox(&mut self,account:&str,mailbox:&str,limit:i64,offset:i64)->Result<TaskOutput,NativeClientError> {
        let Ok((prefix,_))=self.route(account) else {
            return self.legacy.dispatch_cached(&self.db,
                LegacyRead::ListEmails(account.to_owned(),mailbox.to_owned(),limit,offset))
                .map(TaskOutput::Json).map_err(|_| NativeClientError::Rejected);
        };
        let prefix=prefix.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        let mut fill=NativeReadFill {adapter:&mut adapter,writer:&mut self.fill_db,gate:&active.write_gate};
        self.legacy.list_with_fill(&self.db,&mut fill,account,mailbox,limit,offset)
            .map(TaskOutput::Json).map_err(|_| NativeClientError::Rejected)
    }
    fn read_message(&mut self,account:&str,id:&str,load_body:bool)->Result<TaskOutput,NativeClientError> {
        let route=self.route(account).map(|(prefix,_)| prefix.to_owned());
        let prefix=match route {
            Ok(prefix)=>prefix,
            Err(_) if !load_body=>return self.legacy.dispatch_cached(&self.db,
                LegacyRead::GetEmail(account.to_owned(),id.to_owned())).map(TaskOutput::Json)
                .map_err(|_| NativeClientError::Rejected),
            Err(error)=>return Err(error),
        };
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        if load_body {
            self.legacy.populate_email_body(&mut self.fill_db,&active.write_gate,account,id,&mut adapter,
                &LegacyHtmlText,unix_now()).map_err(|_| NativeClientError::Provider)?;
        }
        let mut fill=NativeReadFill {adapter:&mut adapter,writer:&mut self.fill_db,gate:&active.write_gate};
        self.legacy.get_with_metadata_fallback(&self.db,&mut fill,account,id)
            .map(TaskOutput::Json).map_err(|_| NativeClientError::Rejected)
    }
    fn change(&mut self,account:&str,change:&MessageChange)->Result<TaskOutput,NativeClientError> {
        let prefix=self.route(account)?.0.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let maximum=Some(active.catalog.current().max_objects_in_get().clamp(1,500));
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        self.legacy.apply_mail_change(&mut self.db,&active.write_gate,account,change.as_borrowed(),
            &mut adapter,&mut self.events,maximum).map(TaskOutput::Mutation).map_err(|_| NativeClientError::Provider)
    }
    fn raw(&mut self,account:&str,email:&str)->Result<TaskOutput,NativeClientError> {
        let prefix=self.route(account)?.0.to_owned();
        let blob:String=self.db.query_row("SELECT blob_id FROM emails WHERE account_id=?1 AND id=?2",
            params![account,email],|row| row.get(0)).map_err(|_| NativeClientError::Rejected)?;
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let plan=DownloadPlan::new(account,&blob,ReadUse::RawMessage,&active.write_gate,
            &active.catalog,active.transport.approved_origins()).map_err(blob_error)?;
        let mut stream=active.transport.start_blob_download(&plan).map_err(blob_error)?;
        let mut raw=Vec::new();
        plan.write_to(&active.write_gate,&mut stream.stream,stream.content_length,&mut raw).map_err(blob_error)?;
        Ok(TaskOutput::Raw(raw))
    }
    fn import(&mut self,account:&str,mailbox:&str,bytes:Vec<u8>)->Result<TaskOutput,NativeClientError> {
        if bytes.is_empty() || bytes.len() as u64>native_blob::MAX_RAW_BYTES { return Err(NativeClientError::Rejected); }
        let (prefix,generation)=self.route(account)?;
        let prefix=prefix.to_owned();
        let exists:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM mailboxes WHERE account_id=?1 AND id=?2)",
            params![account,mailbox],|row| row.get(0)).map_err(|_| NativeClientError::Rejected)?;
        if !exists { return Err(NativeClientError::Scope); }
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let upload=UploadPlan::new(account,"message/rfc822",bytes.len() as u64,&active.write_gate,
            &active.catalog,active.transport.approved_origins()).map_err(blob_error)?;
        let blob=active.transport.send_blob_upload(&upload,Box::new(Cursor::new(bytes))).map_err(blob_error)?;
        let plan=ImportPlan::new(account,mailbox,blob,None,&active.write_gate,&active.catalog).map_err(blob_error)?;
        let mut reconcile=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let max=Some(active.catalog.current().max_objects_in_get().clamp(1,500));
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut reconcile,decode_clock);
        let id=adapter.import_blob(account,generation,&plan).map_err(blob_error)?;
        if MailCoordinator::new(&mut self.db,&active.write_gate,&mut adapter,&mut self.events,max).sync_mail(account).is_err() {
            self.events.push(MailEvent::ReconcilePending {account:account.to_owned()});
        }
        Ok(TaskOutput::Imported(id))
    }
    fn stop(&mut self) {
        self.cancel_login();
        self.streams.clear();
        for (_,mut session) in std::mem::take(&mut self.sessions) { let _=session.retire_state(); }
    }
}
fn blob_error(error:BlobError)->NativeClientError {
    match error {
        BlobError::Stopped=>NativeClientError::NotSignedIn,
        BlobError::WrongRoute|BlobError::WrongOrigin=>NativeClientError::Scope,
        BlobError::Transfer|BlobError::AcceptedReconcileRequired=>NativeClientError::Provider,
        _=>NativeClientError::Rejected,
    }
}


struct ComposeLane<'a,'n,H,R,F> {
    adapter:&'a mut NativeMailAdapter<'n,H,R,F>,
    db:&'a mut Connection,
    gate:&'a SessionWriteGate,
    events:&'a mut Events,
    max:Option<usize>,
}
fn compose_failure(wire:WireError)->ComposeIoError {
    match wire {
        WireError::Stopped=>ComposeIoError::Retired,
        WireError::Unauthorized=>ComposeIoError::Refused,
        _=>ComposeIoError::Ambiguous,
    }
}
impl<H:czlmail_core::native_jmap::BoundHttp,R:ReconcileStore,F:Fn(&str)->Option<i64>> ComposeIo
    for ComposeLane<'_,'_,H,R,F>
{
    fn invoke(&mut self,prefix:&str,generation:u64,account:&str,request:Value)->Result<Value,ComposeIoError> {
        if split_id(account).0!=prefix || !self.gate.matches_route(account,generation) {
            return Err(ComposeIoError::Retired);
        }
        self.adapter.send_compose_wire(account,generation,&request).map_err(compose_failure)
    }
    fn draft_attachments(
        &mut self,prefix:&str,generation:u64,account:&str,id:&str,
    )->Result<Vec<AttachmentRef>,ComposeIoError> {
        if split_id(account).0!=prefix || !self.gate.matches_route(account,generation) {
            return Err(ComposeIoError::Retired);
        }
        self.adapter.compose_draft_attachments(account,generation,id).map_err(compose_failure)
    }
    fn submit_signed(
        &mut self,_:&str,_:u64,_:&str,_:SigningPlan,
    )->Result<(),ComposeIoError> {
        // No unsigned send and no temporary draft created without the
        // original vetted certificate, CMS writer and import route.
        Err(ComposeIoError::SigningUnavailable)
    }
    fn destroy_replaced_draft(
        &mut self,prefix:&str,generation:u64,account:&str,id:&str,
    )->Result<(),ComposeIoError> {
        if split_id(account).0!=prefix || !self.gate.matches_route(account,generation) {
            return Err(ComposeIoError::Retired);
        }
        let is_draft:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM email_keywords
             WHERE account_id=?1 AND email_id=?2 AND keyword='$draft')",params![account,id],|row| row.get(0))
            .map_err(|_| ComposeIoError::Unavailable)?;
        if !is_draft { return Err(ComposeIoError::Refused); }
        self.adapter.remove_replaced_draft(account,generation,id).map_err(compose_failure)
    }
    fn sync_after_commit(&mut self,prefix:&str,generation:u64,account:&str)->Result<(),ComposeIoError> {
        if split_id(account).0!=prefix || !self.gate.matches_route(account,generation) {
            return Err(ComposeIoError::Retired);
        }
        MailCoordinator::new(self.db,self.gate,self.adapter,self.events,self.max).sync_mail(account)
            .map_err(|_| ComposeIoError::Unavailable)
    }
}

impl DesktopOwner {
    fn compose(&mut self,request:ComposeRequest,submit:bool)->Result<TaskOutput,NativeClientError> {
        let account=request.account_id.clone();
        let (prefix,generation)=self.route(&account)?;
        let prefix=prefix.to_owned();
        let draft=mailbox_role(&self.db,&account,"drafts")?.ok_or(NativeClientError::Rejected)?;
        let sent=mailbox_role(&self.db,&account,"sent")?;
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let caps=active.catalog.current().accounts.get(split_id(&account).1)
            .ok_or(NativeClientError::Scope)?;
        if caps.is_read_only { return Err(NativeClientError::Scope); }
        let submission=caps.account_capabilities.get(SUBMISSION);
        let limit=submission.and_then(|caps| caps.get("maxDelayedSend")).and_then(Value::as_i64)
            .filter(|n| *n>0);
        let can_submit=submission.is_some();
        let max=Some(active.catalog.current().max_objects_in_get().clamp(1,500));
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        let identity=if request.identity_id.is_empty() {None} else {
            adapter.compose_identity(&account,generation,&request.identity_id).map_err(|_| NativeClientError::Provider)?
        };
        let now=jiff::Timestamp::now();
        let date=now.to_string();
        let context=DraftContext {drafts:&draft,sent:sent.as_deref(),identity:identity.as_ref(),
            submission:can_submit,max_delayed_seconds:limit,now_epoch_nanos:now.as_nanosecond(),now_rfc3339:&date};
        let mut lane=ComposeLane {adapter:&mut adapter,db:&mut self.db,gate:&active.write_gate,
            events:&mut self.events,max};
        if submit {
            let plan=compose_plan::plan_send(self.legacy.sessions(),request,&context,decode_nanos)
                .map_err(|_| NativeClientError::Rejected)?;
            compose_flow::send(self.legacy.sessions(),&active.write_gate,&mut lane,plan)
                .map(TaskOutput::Sent).map_err(|_| NativeClientError::Provider)
        } else {
            let plan=compose_plan::plan_save(self.legacy.sessions(),request,&context,decode_nanos)
                .map_err(|_| NativeClientError::Rejected)?;
            compose_flow::save(self.legacy.sessions(),&active.write_gate,&mut lane,plan)
                .map(TaskOutput::Draft).map_err(|_| NativeClientError::Provider)
        }
    }
}
fn mailbox_role(db:&Connection,account:&str,role:&str)->Result<Option<String>,NativeClientError> {
    db.query_row("SELECT id FROM mailboxes WHERE account_id=?1 AND role=?2 ORDER BY sort_order,id LIMIT 1",
        params![account,role],|row| row.get(0)).optional().map_err(|_| NativeClientError::Rejected)
}


type LoginResult=Result<crate::native_login_flow::OAuthResult,crate::native_login_flow::LoginError>;
struct PendingLogin {
    ticket:czlmail_core::session_lifecycle::InteractiveTicket,
    cancel:std::sync::Arc<std::sync::atomic::AtomicBool>,
    response:mpsc::Receiver<LoginResult>,
}
impl DesktopOwner {
    fn reserve_login(
        &mut self,sign_in:Option<&str>,
    )->Result<czlmail_core::session_lifecycle::InteractiveTicket,NativeClientError> {
        self.cancel_login();
        let ticket=self.legacy.sessions_mut().begin_interactive(sign_in).map_err(|_| NativeClientError::Rejected)?;
        if let Err(error)=czlmail_core::profile_session::save_sessions(self.legacy.sessions(),
            &self.namespace,&mut self.profile) {
            self.legacy.sessions_mut().cancel_interactive(ticket);
            return Err(NativeClientError::Profile(error));
        }
        Ok(ticket)
    }
    fn oauth_login(
        &mut self,target:Option<String>,choice:crate::native_login_flow::OAuthChoice,
    )->Result<TaskOutput,NativeClientError> {
        let ticket=self.reserve_login(target.as_deref())?;
        let saved=self.legacy.sessions().config_for_persistence().clone();
        let (send,response)=mpsc::sync_channel::<LoginResult>(1);
        let cancel=std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let child_cancel=cancel.clone();
        let factory=self.login.factory.clone();
        let origins=self.allowed.clone();
        if thread::Builder::new().name("czlmail-oauth".to_owned()).spawn(move || {
            let result=crate::native_login_flow::prepare(&factory,&origins,choice,&saved,target.as_deref(),&child_cancel)
                .and_then(|attempt| attempt.run(&factory,child_cancel));
            let _=send.send(result);
        }).is_err() {
            self.legacy.sessions_mut().cancel_interactive(ticket);
            return Err(NativeClientError::Unavailable);
        }
        self.pending_login=Some(PendingLogin {ticket,cancel,response});
        Ok(TaskOutput::RestorePending)
    }
    fn cancel_login(&mut self) {
        if let Some(pending)=self.pending_login.take() {
            pending.cancel.store(true,std::sync::atomic::Ordering::Release);
            self.legacy.sessions_mut().cancel_interactive(pending.ticket);
        }
    }
    fn poll_login(&mut self) {
        let Some(pending)=&self.pending_login else { return; };
        let result=match pending.response.try_recv() {
            Ok(result)=>Some(result),
            Err(mpsc::TryRecvError::Disconnected)=>None,
            Err(mpsc::TryRecvError::Empty)=>return,
        };
        let Some(pending)=self.pending_login.take() else { return; };
        let outcome=match result {
            Some(Ok(grant))=>self.finish_interactive(pending.ticket,grant.config,
                czlmail_core::native_auth_client::SavedCredential::OAuth(grant.token),None),
            _=>{
                self.legacy.sessions_mut().cancel_interactive(pending.ticket);
                Err(NativeClientError::Provider)
            }
        };
        self.events.push(MailEvent::SignInFinished {accepted:outcome.is_ok()});
    }
    fn password_login(
        &mut self,target:Option<String>,server:String,username:String,password:czlmail_core::native_auth_client::Secret,
    )->Result<TaskOutput,NativeClientError> {
        let endpoint=czlmail_core::native_oauth::Origin::normalize(&server)
            .map_err(|_| NativeClientError::Rejected)?.session_endpoint();
        self.allowed.endpoint(&endpoint).map_err(|_| NativeClientError::Scope)?;
        if username.is_empty() || username.len()>320 ||
            username.bytes().any(|b| b.is_ascii_control() || b==b':') { return Err(NativeClientError::Rejected); }
        let config=czlmail_core::legacy_config::ConnectionConfig {server_host:server,
            auth_method:"password".to_owned(),session_endpoint:endpoint,username:username.clone(),..Default::default()};
        let ticket=self.reserve_login(target.as_deref())?;
        self.finish_interactive(ticket,config,czlmail_core::native_auth_client::SavedCredential::Password(password),
            Some(username.as_str()))
    }
    fn finish_interactive(
        &mut self,ticket:czlmail_core::session_lifecycle::InteractiveTicket,
        mut config:czlmail_core::legacy_config::ConnectionConfig,
        secret:czlmail_core::native_auth_client::SavedCredential,typed:Option<&str>,
    )->Result<TaskOutput,NativeClientError> {
        use czlmail_core::{mail_store::{cached_account_ids,check_primary_owner,persist_session_accounts},
            profile_session::SystemKeyring,session_catalog::SessionCatalog};
        let prefix=ticket.sign_in().to_owned();
        let generation=ticket.generation();
        let attempt=(|| {
            let approved=self.login.probe_credential(&prefix,generation,&config,&self.allowed,secret,false)
                .map_err(|_| NativeClientError::Provider)?;
            let principal=approved.server_username;
            config.username=typed.unwrap_or(&principal).to_owned();
            let next=self.legacy.sessions().plan_interactive_config(&ticket,config.clone(),&principal,typed)
                .map_err(|_| NativeClientError::Rejected)?;
            let mut transport=approved.client.transport;
            let resource=approved.client.initial_resource;
            if prefix.is_empty() {
                check_primary_owner(&self.db,transport.session_endpoint(),&resource)
                    .map_err(|_| NativeClientError::Scope)?;
            }
            let now_ms=u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
            let ids=cached_account_ids(&self.db).map_err(|_| NativeClientError::Rejected)?;
            let catalog=SessionCatalog::bootstrap(prefix.clone(),generation,resource,now_ms,&ids);
            let gate=SessionWriteGate::new(prefix.clone(),generation);
            let service=self.namespace.keyring_service();
            let key=config.credential_key(&prefix).ok_or(NativeClientError::Rejected)?;
            let before_key=self.keyring.get(service,&key).map_err(NativeClientError::Profile)?;
            let before_config=self.legacy.sessions().config_for_persistence().legacy_json()
                .map_err(|_| NativeClientError::Rejected)?;
            let proposed=next.legacy_json().map_err(|_| NativeClientError::Rejected)?;
            self.profile.put_owned_config(&self.namespace,&proposed).map_err(NativeClientError::Profile)?;
            if transport.persist_authenticated(service,&key).is_err() {
                self.profile.put_owned_config(&self.namespace,&before_config).map_err(NativeClientError::Profile)?;
                return Err(NativeClientError::Profile(ProfileError::Credential));
            }
            if persist_session_accounts(&mut self.db,&gate,&catalog,transport.session_endpoint(),catalog.current(),unix_now()).is_err() {
                // Independent compensations; if either fails, leave the
                // new route unready and surface that cleanup is required.
                let config_result=self.profile.put_owned_config(&self.namespace,&before_config);
                let vault_result=match before_key {
                    Some(previous)=>self.keyring.put(service,&key,&previous),
                    None=>self.keyring.remove_if_present(service,&key),
                };
                config_result.map_err(NativeClientError::Profile)?;
                vault_result.map_err(NativeClientError::Profile)?;
                return Err(NativeClientError::Rejected);
            }
            transport.enable_durable_rotation();
            Ok((NativeActiveSession {transport,catalog,write_gate:gate,
                push:czlmail_core::mail_push::PushLoop::new(generation)},principal))
        })();
        let (active,principal)=match attempt {
            Ok(found)=>found,
            Err(error)=>{self.legacy.sessions_mut().cancel_interactive(ticket);return Err(error);}
        };
        self.legacy.sessions_mut().accept_interactive(ticket,config,principal,typed,true)
            .map_err(|_| NativeClientError::Rejected)?;
        self.streams.remove(&prefix);
        if let Some(mut previous)=self.sessions.insert(prefix,active) { let _=previous.retire_state(); }
        self.events.push(MailEvent::AccountsChanged);
        Ok(TaskOutput::Ready)
    }
}


impl DesktopOwner {
    fn elapsed_ms(&self)->u64 {
        u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
    fn sync_prefix(&mut self,prefix:&str)->Result<(),NativeClientError> {
        self.sync_prefix_after(prefix,false)
    }
    fn sync_prefix_after(&mut self,prefix:&str,before_stream:bool)->Result<(),NativeClientError> {
        let now_ms=self.elapsed_ms();
        let active=self.sessions.get_mut(prefix).ok_or(NativeClientError::NotSignedIn)?;
        if before_stream { active.catalog.queue_refresh(); }
        let ids=czlmail_core::mail_store::cached_account_ids(&self.db).map_err(|_| NativeClientError::Rejected)?;
        if active.update_resource(&mut self.db,&ids,now_ms,unix_now()).ok().flatten()
            .is_some_and(|diff| !diff.added.is_empty() || !diff.renamed.is_empty() || !diff.capabilities.is_empty())
        {
            self.events.push(MailEvent::AccountsChanged);
        }
        let mut reconcile=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let max=Some(active.catalog.current().max_objects_in_get().clamp(1,500));
        let mut account_ids=active.catalog.current().accounts.iter()
            .filter(|(_,account)| account.account_capabilities.contains_key("urn:ietf:params:jmap:mail"))
            .map(|(id,a)| (!a.is_personal,czlmail_core::local_id(prefix,id))).collect::<Vec<_>>();
        account_ids.sort();
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut reconcile,decode_clock);
        for (_,account) in account_ids {
            if MailCoordinator::new(&mut self.db,&active.write_gate,&mut adapter,&mut self.events,max).sync_mail(&account).is_err() {
                self.events.push(MailEvent::ReconcilePending {account});
            }
        }
        Ok(())
    }
    fn push_frame(&mut self,prefix:&str,serial:u64,bytes:&[u8]) {
        let Some(active)=self.sessions.get_mut(prefix) else { return; };
        let gen=active.catalog.generation();
        if active.write_gate.is_stopped() || active.push.allow_event(gen,serial).is_err() { return; }
        let Ok(notices)=czlmail_core::mail_push::notices(&mut active.catalog,gen,bytes) else {return;};
        let cap=Some(active.catalog.current().max_objects_in_get().clamp(1,500));
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        for item in notices {
            if MailCoordinator::new(&mut self.db,&active.write_gate,&mut adapter,&mut self.events,cap)
                .sync_notice(&item.account,item.kind,&item.state).is_err() {
                self.events.push(MailEvent::ReconcilePending {account:item.account});
            }
        }
    }
    fn poll_push(&mut self) {
        use crate::native_sse::StreamFrame;
        let prefixes=self.sessions.keys().cloned().collect::<Vec<_>>();
        for prefix in prefixes {
            if let Some(stream)=self.streams.get(&prefix) {
                let serial=stream.serial;
                let mut closed=false;
                let mut rejected=false;
                let mut records=vec![];
                for _ in 0..8 {
                    match stream.receiver.try_recv() {
                        Ok(StreamFrame::Data(data))=>records.push(data),
                        Ok(StreamFrame::Unauthorized)=>{closed=true;rejected=true;break;}
                        Err(mpsc::TryRecvError::Empty)=>break,
                        Err(mpsc::TryRecvError::Disconnected)=>{closed=true;break;}
                    }
                }
                for record in records { self.push_frame(&prefix,serial,&record); }
                if closed {
                    self.streams.remove(&prefix);
                    self.stream_failed(&prefix,serial,rejected);
                }
                continue;
            }
            let now=self.elapsed_ms();
            let Some(active)=self.sessions.get_mut(&prefix) else {continue;};
            let generation=active.catalog.generation();
            let Ok(Some(work))=active.push.begin(generation,now) else {continue;};
            let _=self.sync_prefix_after(&prefix,work.refresh_session_first);
            let ready=(|| {
                let active=self.sessions.get_mut(&prefix)?;
                let plan=active.push.after_catch_up(&active.catalog,work.serial).ok()?;
                let endpoint=czlmail_core::mail_push::mail_stream_url(&plan,active.transport.approved_origins()).ok()?;
                let stream=active.transport.listen_mail_events(&endpoint,generation).ok()?;
                crate::native_sse::MailEventStream::spawn(work.serial,stream).ok()
            })();
            if let Some(stream)=ready { self.streams.insert(prefix,stream); }
            else { self.stream_failed(&prefix,work.serial,false); }
        }
    }
    fn stream_failed(&mut self,prefix:&str,serial:u64,rejected:bool) {
        let now=self.elapsed_ms();
        let Some(active)=self.sessions.get_mut(prefix) else {return;};
        if rejected { active.transport.note_auth_rejected(); }
        let mut random=[0u8;2];
        let jitter=if getrandom::fill(&mut random).is_ok() {750+u16::from_be_bytes(random)%501} else {1000};
        let _=active.push.stream_ended(active.catalog.generation(),serial,now,jitter);
    }
}
