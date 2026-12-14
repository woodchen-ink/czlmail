//! Actual native app service graph, on one worker lane. There is no
//! Tauri invoke registration: only a separately verified original app frame
//! and profile handoff may start the future native launcher.
use crate::{
    legacy_owner::{LegacyOwner,ProfileUse},
    legacy_client::{LegacyClient,LegacyRead,MutationRun,MutationRunError,NativeActiveSession,NativeReadFill,NativeRestoreState},
    native_html_text::LegacyHtmlText,native_profile::DesktopProfile,
    platform_http::{DesktopHttp,DesktopHttpFactory,PinnedHosts},platform_keyring::SessionVault,
};
use czlmail_core::{
    compose_flow::{self,ComposeIo,ComposeIoError,Saved,SendResult},
    compose_plan::{self,AttachmentRef,ComposeRequest,DraftContext,SigningPlan},
    mail_mutation::{Change,Placement},
    mail_store::SessionWriteGate,mail_sync::{MailCoordinator,SyncObserver,WireError},
    native_auth_client::NativeLogin,native_oauth::ApprovedOrigins,
    native_blob::{self,BlobError,DownloadPlan,ImportPlan,ReadUse,UploadPlan},
    native_jmap::{NativeMailAdapter,ReconcileStore,SqliteReconcile},
    profile_session::{OwnedProfileFiles,ProfileError,ProfileNamespace,perform_sign_out},
    session_lifecycle::RoutePlan,split_id,
};
use rusqlite::{Connection,OptionalExtension,params};
use serde_json::Value;
use std::{collections::{BTreeMap,VecDeque},io::{Cursor,Read},path::Path,
    sync::{mpsc,Arc,atomic::{AtomicBool,Ordering}},thread,time::Instant};

const SUBMISSION:&str="urn:ietf:params:jmap:submission";
const MAX_EVENTS:usize=128;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum NativeClientError {
    Profile(ProfileError),Unavailable,NotSignedIn,Scope,Provider,Rejected,NoTrashMailbox,Note(crate::native_notes::Error),
    Auth(crate::native_login_flow::LoginError),Folder(czlmail_core::mailbox_actions::Error),WriteUnconfirmed,AlreadyPulling,
}
pub enum MailEvent {
    NewMail {account:String,email_ids:Vec<String>},
    Changed {account:String},
    ReconcilePending {account:String},
    PimChanged {account:String,kind:&'static str},
    AccountsChanged, NotesChanged,
    PullProgress(Value), SettingsChanged,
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
    Keywords(Vec<String>,BTreeMap<String,bool>), Move(Vec<String>,String), Junk(Vec<String>,String,bool), Restore(Vec<Placement>),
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
            Self::Restore(places)=>Change::Restore(places),
        }
    }
}

/// Worker messages are Rust types only. Do not add Deserialize or relay
/// untrusted front-end payloads directly to this interface.
pub enum Task {
    Restore(String), RestoreSaved, SignOut(String), Read(LegacyRead),
    BeginOAuth {sign_in:Option<String>,choice:crate::native_login_flow::OAuthChoice,ui:Option<Arc<AtomicBool>>},
    BeginPassword {sign_in:Option<String>,server:String,username:String,password:czlmail_core::native_auth_client::Secret,ui:Option<Arc<AtomicBool>>},
    CancelLogin, ProbeServer(String),
    ReadMailbox {account:String,mailbox:String,limit:i64,offset:i64},
    ReadEmail {account:String,id:String,load_body:bool},
    LocateEmail{account:String,id:String,preferred:String},
    SyncAccount(String),
    PullMailbox{account:String,mailbox:String},
    SaveSettings(czlmail_core::client_settings::SettingsUpdate),
    Change {account:String,change:MessageChange},
    MoveByKind {account:String,ids:Vec<String>,kind:&'static str,junk:Option<bool>},
    Placements {account:String,ids:Vec<String>},
    ListLabels {account:String}, ListIdentities {account:String},
    EditMailbox {account:String,edit:czlmail_core::mailbox_actions::Edit},
    ReadWholeMailbox{account:String,mailbox:String},

    SaveDraft(ComposeRequest), Send(ComposeRequest), Sync(String),
    RawSource {account:String,email:String},
    VerifySignature {account:String,email:String},
    OpenEml {account:String,source:crate::native_attachment_files::PickerAttachment},
    OpenEmlAttachment {account:String,email:String,blob:String},
    EmlPart {account:String,id:String},
    Attachment {account:String,email:String,blob:Option<String>},
    UploadAttachment {account:String,source:crate::native_attachment_files::PickerAttachment},
    DriveUpload {account:String,parent:Option<String>,source:crate::native_attachment_files::PickerAttachment},
    DriveDownload {account:String,node:String},
    ImportRaw {account:String,mailbox:String,bytes:Vec<u8>},
    PimRead(crate::native_pim_read::Read),
    OriginalPimEdit {account:String,action:crate::original_pim_edits::Action},
    FavoriteFile {account:String,id:String,flag:bool},
    PimEdit {account:String,kind:czlmail_core::pim_store::Kind,edit:czlmail_core::pim_write::Edit},
    Notes(crate::native_notes::Action), ResolveNote(crate::native_notes::Resolve), NoteAttachment(crate::native_notes::AttachmentInput),
    SyncOneNote{vault:String,id:String}, PullNotesVault(String), BindNotesVault{account:String,root:String}, SyncNotes, MobileResume, Events, Stop,
}
pub enum TaskOutput {
    Json(Value), RestorePending, Ready, Done, Mutation(MutationRun),
    Draft(Saved), Sent(SendResult), Raw(Vec<u8>), Imported(String), PimEdited(PimWriteResult),
    SignedIn(String),LoginCompletion(mpsc::Receiver<Result<String,NativeClientError>>),
    Events(Vec<MailEvent>),
    Attachments(Vec<crate::native_attachment_files::SavedAttachment>),
    UploadedAttachment(crate::native_attachment_files::UploadedAttachment),
}
struct Envelope {
    task:Task,result:mpsc::SyncSender<Result<TaskOutput,NativeClientError>>,
    document:Option<Arc<AtomicBool>>,
}

pub struct NativeMailWorker { sender:mpsc::SyncSender<Envelope>, thread:Option<thread::JoinHandle<()>> }
impl NativeMailWorker {
    /// Only the explicit native launcher/cutover owner supplies the
    /// verified profile directory, provider DNS pins and origin consent.
    /// Skips old UI files; it is not called by the current Tauri binary.
    pub(crate) fn start(
        namespace:ProfileNamespace,verified_root:std::path::PathBuf,
        allowed:ApprovedOrigins,pins:PinnedHosts,profile_use:ProfileUse,
    )->Result<Self,NativeClientError> {
        Self::start_owned(namespace,verified_root,allowed,pins,profile_use,SessionVault::Desktop)
    }
    pub(crate) fn start_owned(
        namespace:ProfileNamespace,verified_root:std::path::PathBuf,
        allowed:ApprovedOrigins,pins:PinnedHosts,profile_use:ProfileUse,keyring:SessionVault,
    )->Result<Self,NativeClientError>{
        Self::start_with_browser(namespace,verified_root,allowed,pins,profile_use,keyring,None)
    }
    pub(crate) fn start_with_browser(
        namespace:ProfileNamespace,verified_root:std::path::PathBuf,allowed:ApprovedOrigins,pins:PinnedHosts,
        profile_use:ProfileUse,keyring:SessionVault,browser:Option<Arc<dyn crate::platform_http::NativeAuthorizationBrowser>>,
    )->Result<Self,NativeClientError>{
        let (sender,receiver)=mpsc::sync_channel::<Envelope>(32);
        let (ready_out,ready_in)=mpsc::sync_channel(1);
        let worker=thread::Builder::new().name("czlmail-native-owner".to_owned()).spawn(move || {
            let owner=DesktopOwner::open(namespace,&verified_root,allowed,pins,profile_use,keyring,browser);
            let mut owner=match owner {
                Ok(owner)=>{let _=ready_out.send(Ok(()));owner},
                Err(error)=>{let _=ready_out.send(Err(error));return;}
            };
            loop {
                if !owner._legacy.alive() {break;}
                owner.poll_login();
                owner.poll_push();
                owner.poll_history();
                match receiver.recv_timeout(std::time::Duration::from_millis(150)) {
                    Ok(Envelope{task,result,document})=>{
                        if document.is_some_and(|lease|!lease.load(Ordering::Acquire)) {
                            let _=result.send(Err(NativeClientError::Scope));
                            continue;
                        }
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
        self.post_bound(task,None)
    }
    pub(crate) fn post_document(&self,task:Task,document:Arc<AtomicBool>)->Result<TaskOutput,NativeClientError> {
        self.post_bound(task,Some(document))
    }
    fn post_bound(&self,task:Task,document:Option<Arc<AtomicBool>>)->Result<TaskOutput,NativeClientError> {
        let (output,response)=mpsc::sync_channel(1);
        self.sender.try_send(Envelope {task,result:output,document}).map_err(|_| NativeClientError::Unavailable)?;
        response.recv().map_err(|_| NativeClientError::Unavailable)?
    }
    /// Call from a blocking native owner, not the foreground GUI thread.
    pub fn stop(mut self)->Result<(),NativeClientError> {
        let (output,response)=mpsc::sync_channel(1);
        if self.sender.send(Envelope {task:Task::Stop,result:output,document:None}).is_ok(){
            let _=response.recv();
        }
        self.thread.take().map_or(Ok(()),|worker| worker.join().map_err(|_| NativeClientError::Unavailable))
    }
}

struct PullJob{account:String,mailbox:String,generation:u64,scanned:i64,fetched:usize,total:u64,since_refresh:usize}
impl PullJob{
    fn progress(&self,done:bool,error:&str)->MailEvent{
        MailEvent::PullProgress(serde_json::json!({"accountId":self.account,"mailboxId":self.mailbox,
            "scanned":self.scanned,"fetched":self.fetched,"total":self.total,"done":done,"error":error}))
    }
}
struct DesktopOwner {
    namespace:ProfileNamespace,
    keyring:SessionVault,allowed:ApprovedOrigins,login:NativeLogin<DesktopHttpFactory>,
    legacy:LegacyClient,db:Connection,fill_db:Connection,reconcile_db:Connection,
    sessions:BTreeMap<String,NativeActiveSession<DesktopHttp>>,events:Events,clock:Instant,
    pending_login:Option<PendingLogin>,
    pulls:VecDeque<PullJob>,
    streams:BTreeMap<String,crate::native_sse::MailEventStream>,
    eml:crate::native_eml::EmlRegistry,
    notes:Option<(String,Connection)>,
    // Drop profile locks last, after DB connections and native leases.
    profile:DesktopProfile,_legacy:LegacyOwner,
}
impl DesktopOwner {
    fn open(
        namespace:ProfileNamespace,root:&Path,allowed:ApprovedOrigins,pins:PinnedHosts,profile_use:ProfileUse,keyring:SessionVault,
        browser:Option<Arc<dyn crate::platform_http::NativeAuthorizationBrowser>>,
    )->Result<Self,NativeClientError> {
        let (_legacy,cache_policy)=LegacyOwner::acquire(&namespace,root,profile_use).map_err(|_|NativeClientError::Unavailable)?;
        let mut profile=DesktopProfile::open_prepared(&namespace,root).map_err(NativeClientError::Profile)?;
        profile.prepare_cache(cache_policy).map_err(NativeClientError::Profile)?;
        let config=profile.read_owned_config(&namespace).map_err(NativeClientError::Profile)?;
        let legacy=LegacyClient::recover_config(config.as_deref()).map_err(|_| NativeClientError::Rejected)?;
        let open=|| profile.connect_existing_cache().map_err(NativeClientError::Profile);
        let (db,fill_db,reconcile_db)=(open()?,open()?,open()?);
        let login=NativeLogin {factory:DesktopHttpFactory::with_native(pins,keyring.clone(),browser),
            keyring_service:namespace.keyring_service().to_owned()};
        Ok(Self {namespace,profile,_legacy,keyring,allowed,login,legacy,db,fill_db,reconcile_db,
            sessions:BTreeMap::new(),events:Events::default(),clock:Instant::now(),pending_login:None,pulls:VecDeque::new(),streams:BTreeMap::new(),eml:Default::default(),notes:None})
    }
    fn restore(&mut self,sign_in:String)->Result<TaskOutput,NativeClientError> {
        if !self._legacy.permits_provider(){return Err(NativeClientError::Scope);}
        if self.sessions.contains_key(&sign_in) { return Ok(TaskOutput::Ready); }
        let now_ms=u64::try_from(self.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
        match self.legacy.restore_native(&mut self.db,&self.namespace,&self.allowed,&sign_in,
            &mut self.keyring,&mut self.login,now_ms,unix_now(),Some(self._legacy.lease())).map_err(|_| NativeClientError::Rejected)? {
            NativeRestoreState::Pending(_)=>Ok(TaskOutput::RestorePending),
            NativeRestoreState::Ready(mut active)=>{
                active.write_gate.attach_owner(self._legacy.lease());
                if active.write_gate.is_stopped(){return Err(NativeClientError::Unavailable);}
                self.sessions.insert(sign_in,active);
                self.events.push(MailEvent::AccountsChanged);
                Ok(TaskOutput::Ready)
            }
        }
    }
    fn sign_out(&mut self,sign_in:&str)->Result<TaskOutput,NativeClientError> {
        if !self._legacy.permits_provider(){return Err(NativeClientError::Scope);}
        if self.pending_login.as_ref().is_some_and(|pending| pending.ticket.sign_in()==sign_in) {
            self.cancel_login();
        }
        self.streams.remove(sign_in);
        if sign_in.is_empty(){self.notes=None;}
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
        if !self._legacy.permits_provider(){return Err(NativeClientError::Scope);}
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
        if !self._legacy.permits_provider() && matches!(&task,
            Task::Restore(_)|Task::RestoreSaved|Task::SignOut(_)|Task::BeginOAuth{..}|Task::BeginPassword{..}|Task::ProbeServer(_)) {
            return Err(NativeClientError::Scope);
        }
        match task {
            Task::Restore(prefix)=>self.restore(prefix),
            Task::RestoreSaved=>{
                let ids=self.legacy.sessions().initial_restore_ids().into_iter().map(str::to_owned).collect::<Vec<_>>();
                for id in ids {
                    let _=self.restore(id);
                }
                Ok(TaskOutput::Done)
            }
            Task::BeginOAuth{sign_in,choice,ui}=>self.oauth_login(sign_in,choice,ui),
            Task::BeginPassword{sign_in,server,username,password,ui}=>self.password_login(sign_in,server,username,password,ui.as_ref()),
            Task::ProbeServer(host)=>crate::native_login_flow::probe(&self.login.factory,&self.allowed,&host)
                .map(TaskOutput::Json).map_err(NativeClientError::Auth),
            Task::CancelLogin=>{self.cancel_login();Ok(TaskOutput::Done)},
            Task::SignOut(prefix)=>self.sign_out(&prefix),
            Task::Read(request)=>self.legacy.dispatch_cached(&self.db,request).map(TaskOutput::Json)
                .map_err(|_| NativeClientError::Rejected),
            Task::ReadMailbox{account,mailbox,limit,offset}=>self.mailbox(&account,&mailbox,limit,offset),
            Task::ReadEmail{account,id,load_body}=>self.read_message(&account,&id,load_body),
            Task::LocateEmail{account,id,preferred}=>self.locate_email(&account,&id,&preferred),
            Task::SyncAccount(account)=>self.sync_account_now(&account),
            Task::PullMailbox{account,mailbox}=>self.queue_history(account,mailbox),
            Task::SaveSettings(update)=>{
                if !self._legacy.alive(){return Err(NativeClientError::Scope);}
                let effects=self.legacy.save_settings(&mut self.db,update,unix_now()).map_err(|_|NativeClientError::Rejected)?;
                if effects.emit_settings_changed{self.events.push(MailEvent::SettingsChanged);}
                // The legacy tray, reminders and distributed UI-preference
                // sync are separate native owners, not implicitly scheduled.
                Ok(TaskOutput::Done)
            }

            Task::Change{account,change}=>self.change(&account,&change),
            Task::MoveByKind{account,ids,kind,junk}=>self.move_by_kind(&account,ids,kind,junk),
            Task::Placements{account,ids}=>self.placements(&account,&ids),
            Task::ListLabels{account}=>self.list_labels(&account),
            Task::ListIdentities{account}=>self.identities(&account),
            Task::EditMailbox{account,edit}=>self.edit_mailbox(&account,edit),
            Task::ReadWholeMailbox{account,mailbox}=>self.read_whole_mailbox(&account,&mailbox),
            Task::SaveDraft(request)=>self.compose(request,false),
            Task::Send(request)=>self.compose(request,true),
            Task::Sync(prefix)=>{self.sync_prefix(&prefix)?;Ok(TaskOutput::Done)}
            Task::RawSource{account,email}=>self.raw(&account,&email),
            Task::VerifySignature{account,email}=>self.verify_signature(&account,&email),
            Task::OpenEml{account,source}=>self.read_picked_eml(account,source),
            Task::OpenEmlAttachment{account,email,blob}=>self.open_eml_attachment(&account,&email,&blob),
            Task::EmlPart{account,id}=>self.eml.blob(&account,&id).map(|bytes| TaskOutput::Raw(bytes.to_owned()))
                .map_err(|_| NativeClientError::Rejected),
            Task::Attachment{account,email,blob}=>self.get_attachments(&account,&email,blob.as_deref()),
            Task::UploadAttachment{account,source}=>self.upload_attachment(&account,source),
            Task::DriveUpload{account,parent,source}=>self.drive_upload(&account,parent,source),
            Task::DriveDownload{account,node}=>self.drive_download(&account,&node),
            Task::ImportRaw{account,mailbox,bytes}=>self.import(&account,&mailbox,bytes),
            Task::PimEdit{account,kind,edit}=>self.write_pim(&account,kind,edit),
            Task::PimRead(request)=>self.read_pim(request),
            Task::OriginalPimEdit{account,action}=>self.original_pim_edit(&account,action),
            Task::FavoriteFile{account,id,flag}=>{
                if !self._legacy.alive(){return Err(NativeClientError::Scope);}
                crate::native_pim_read::set_favorite(&mut self.db,&account,&id,flag,unix_now(),self._legacy.lease())
                    .map_err(|_|NativeClientError::Rejected)?;
                Ok(TaskOutput::Json(Value::Null))
            }

            Task::Notes(action)=>self.notes(action),
            Task::ResolveNote(request)=>self.resolve_note(request),
            Task::NoteAttachment(input)=>self.note_attachment(input),
            Task::SyncOneNote{vault,id}=>self.sync_one_note(&vault,&id),
            Task::PullNotesVault(vault)=>self.pull_notes_vault(&vault),
            Task::BindNotesVault{account,root}=>self.bind_notes_vault(&account,&root),
            Task::SyncNotes=>self.sync_notes_now(),
            Task::MobileResume=>{
                self.streams.clear();
                for active in self.sessions.values_mut(){
                    let _=active.push.wake(active.catalog.generation());
                }
                Ok(TaskOutput::Done)
            }

            Task::Events=>Ok(TaskOutput::Events(self.events.0.drain(..).collect())),
            Task::Stop=>Ok(TaskOutput::Done),
        }
    }
    fn notes(&mut self,action:crate::native_notes::Action)->Result<TaskOutput,NativeClientError>{
        use crate::native_notes::{self,Error};
        if !self._legacy.alive(){return Err(NativeClientError::Note(Error::Unavailable));}
        let primary=&self.legacy.sessions().config_for_persistence().primary;
        if !primary.configured()||primary.signed_out{self.notes=None;return Err(NativeClientError::Note(Error::Unavailable));}
        let partition=native_notes::partition(&primary.session_endpoint,&primary.username);
        if self.notes.as_ref().is_none_or(|(existing,_)|existing!=&partition){
            self.notes=None;
            let db=self.profile.notes_db(&partition).map_err(|_|NativeClientError::Note(Error::Storage))?;
            self.notes=Some((partition,db));
        }
        let (_,db)=self.notes.as_mut().ok_or(NativeClientError::Note(Error::Unavailable))?;
        let time=i64::try_from(jiff::Timestamp::now().as_millisecond()).map_err(|_|NativeClientError::Note(Error::Storage))?;
        let target=if self._legacy.permits_provider(){
            if let native_notes::Action::Compare{vault,id}=&action {
                native_notes::compare_route(db,vault,id).map_err(NativeClientError::Note)?
            } else {None}
        } else {None};
        let mut result=native_notes::dispatch(db,action,time,&self._legacy.lease()).map_err(NativeClientError::Note)?;
        if result.changed {self.events.push(MailEvent::NotesChanged);}
        if let Some(reference)=target {
            if let Some((remote,content))=self.compare_note_provider(&reference).map_err(NativeClientError::Note)?{
                let digest=native_notes::digest(&remote).map_err(NativeClientError::Note)?;
                result.data["remote"]=serde_json::json!(remote);
                result.data["remoteContent"]=serde_json::json!(content);
                result.data["remoteVersion"]=serde_json::json!(digest);
                result.data["stale"]=serde_json::json!(false);
            }
        }
        Ok(TaskOutput::Json(result.data))
    }
    fn note_attachment(&mut self,input:crate::native_notes::AttachmentInput)->Result<TaskOutput,NativeClientError>{
        use crate::native_notes::{self,Error};
        self.notes(native_notes::Action::Config)?;
        let (partition,db)=self.notes.as_mut().ok_or(NativeClientError::Note(Error::Unavailable))?;
        let directory=self.profile.notes_blob_dir(partition).map_err(|_|NativeClientError::Note(Error::Storage))?;
        let now=i64::try_from(jiff::Timestamp::now().as_millisecond()).map_err(|_|NativeClientError::Note(Error::Storage))?;
        let written=native_notes::add_attachment(db,&directory,input,now,&self._legacy.lease()).map_err(NativeClientError::Note)?;
        if written.changed{self.events.push(MailEvent::NotesChanged);}
        Ok(TaskOutput::Json(written.data))
    }
    fn resolve_note(&mut self,request:crate::native_notes::Resolve)->Result<TaskOutput,NativeClientError>{
        use crate::native_notes::{self,Error};
        if !self._legacy.permits_provider(){return Err(NativeClientError::Note(Error::Unavailable));}
        self.notes(native_notes::Action::Config)?;
        let (_,db)=self.notes.as_ref().ok_or(NativeClientError::Note(Error::Unavailable))?;
        let reference=native_notes::compare_route(db,&request.vault,&request.id)
            .map_err(NativeClientError::Note)?.ok_or(NativeClientError::Note(Error::Unavailable))?;
        let (node,body)=self.compare_note_provider(&reference).map_err(NativeClientError::Note)?
            .ok_or(NativeClientError::Note(Error::Unavailable))?;
        let (_,db)=self.notes.as_mut().ok_or(NativeClientError::Note(Error::Unavailable))?;
        let time=i64::try_from(jiff::Timestamp::now().as_millisecond()).map_err(|_|NativeClientError::Note(Error::Storage))?;
        let written=native_notes::resolve(db,request,node,body,time,&self._legacy.lease()).map_err(NativeClientError::Note)?;
        if written.changed{self.events.push(MailEvent::NotesChanged);}
        Ok(TaskOutput::Json(written.data))
    }
    fn sync_notes_now(&mut self)->Result<TaskOutput,NativeClientError>{
        use crate::native_notes::{self,Error};
        if !self._legacy.permits_provider(){return Err(NativeClientError::Note(Error::Unavailable));}
        self.notes(native_notes::Action::Config)?;
        let load_vaults=|notes:&Option<(String,Connection)>|->Result<Vec<native_notes::PendingVault>,NativeClientError>{
            let (_,db)=notes.as_ref().ok_or(NativeClientError::Note(Error::Unavailable))?;
            native_notes::pending_vaults(db).map_err(NativeClientError::Note)
        };
        let roots=load_vaults(&self.notes)?;
        if roots.len()>16{return Err(NativeClientError::Note(Error::Invalid));}
        for root in roots {self.pull_notes_vault(&root.id)?;}
        // As in the original, pull first so a server-accepted prior update
        // does not become a new request. Parent folders are sorted ahead of
        // children. Large or unsupported pending rounds stay visible.
        let planned=load_vaults(&self.notes)?;
        if planned.iter().any(|v|v.unsupported>0)||planned.iter().map(|v|v.candidates.len()).sum::<usize>()>64 {
            return Err(NativeClientError::Note(Error::Unavailable));
        }
        let start=Instant::now();
        for vault in planned{
            for id in vault.candidates {
                if start.elapsed()>std::time::Duration::from_secs(480){return Err(NativeClientError::Note(Error::Unavailable));}
                self.sync_one_note(&vault.id,&id)?;
            }
        }
        if load_vaults(&self.notes)?.iter().any(|v|v.unsupported>0||!v.candidates.is_empty()){
            return Err(NativeClientError::Note(Error::Unavailable));
        }
        let TaskOutput::Json(vaults)=self.notes(native_notes::Action::Vaults)? else{
            return Err(NativeClientError::Note(Error::Unavailable));
        };
        let problems=vaults.as_array().into_iter().flatten().map(|v|v["problems"].as_u64().unwrap_or(0)).sum::<u64>();
        Ok(TaskOutput::Json(serde_json::json!(problems)))
    }
    fn bind_notes_vault(&mut self,account:&str,root:&str)->Result<TaskOutput,NativeClientError>{
        use crate::native_notes::{self,Error};
        use czlmail_core::{notes_wire,pim_store::Kind};
        self.notes(native_notes::Action::Config)?;
        let (prefix,generation)=self.route(account)?;
        if !prefix.is_empty(){return Err(NativeClientError::Scope);}
        let active=self.sessions.get_mut("").ok_or(NativeClientError::NotSignedIn)?;
        let (_,id)=split_id(account);
        let server=active.catalog.current().accounts.get(id).filter(|a|a.is_personal&&!a.is_read_only)
            .ok_or(NativeClientError::Scope)?;
        let typed=server.account_capabilities.get(Kind::File.capability()).is_some_and(|caps|caps.get("supportedNodeTypes").is_some());
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        let view=notes_wire::snapshot(&active.write_gate,&mut adapter,&crate::native_calendar_clock::CalendarClock,account,generation)
            .map_err(|_|NativeClientError::Note(Error::Unavailable))?;
        let matched=if root.is_empty(){view.nodes().find(|n|n.name=="Notes"&&n.parent_id.is_empty())}else{view.node(root)};
        let node=match matched{
            Some(node) if node.directory&&node.name=="Notes"&&node.parent_id.is_empty()=>node.clone(),
            Some(_)=>return Err(NativeClientError::Note(Error::Invalid)),
            None if root.is_empty()=>{
                let proof=adapter.prove_notes_cas(&active.write_gate,account,generation)
                    .map_err(|_|NativeClientError::Note(Error::Unavailable))?;
                let plan=notes_wire::EditPlan::prepare_notes_root(&view,&proof,&active.write_gate,typed)
                    .map_err(|_|NativeClientError::Note(Error::Conflict))?;
                let commit=adapter.commit_note_edit(&active.write_gate,account,generation,&plan)
                    .map_err(|error|if error==notes_wire::Error::Drift{NativeClientError::Note(Error::Conflict)}
                        else{NativeClientError::WriteUnconfirmed})?;
                let (state,node)=notes_wire::inspect(&active.write_gate,&mut adapter,&crate::native_calendar_clock::CalendarClock,
                    account,generation,&commit.id).map_err(|_|NativeClientError::WriteUnconfirmed)?;
                if state!=commit.state{return Err(NativeClientError::WriteUnconfirmed);}
                node.ok_or(NativeClientError::WriteUnconfirmed)?
            }
            None=>return Err(NativeClientError::Note(Error::NotFound)),
        };
        let (_,db)=self.notes.as_mut().ok_or(NativeClientError::Note(Error::Unavailable))?;
        let result=native_notes::bind_root(db,account,&node,&self._legacy.lease()).map_err(NativeClientError::Note)?;
        if result.changed{self.events.push(MailEvent::NotesChanged);}
        Ok(TaskOutput::Json(result.data))
    }
    fn pull_notes_vault(&mut self,vault:&str)->Result<TaskOutput,NativeClientError>{
        use crate::native_notes::{self,Error};
        use czlmail_core::notes_wire;
        if !self._legacy.permits_provider(){return Err(NativeClientError::Note(Error::Unavailable));}
        self.notes(native_notes::Action::Config)?;
        let (_,db)=self.notes.as_mut().ok_or(NativeClientError::Note(Error::Unavailable))?;
        let root=native_notes::pull_vault(db,vault).map_err(NativeClientError::Note)?;
        let (prefix,generation)=self.route(&root.account)?;
        if !prefix.is_empty(){return Err(NativeClientError::Scope);}
        let active=self.sessions.get_mut("").ok_or(NativeClientError::NotSignedIn)?;
        let view={
            let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
            let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
            notes_wire::snapshot(&active.write_gate,&mut adapter,&crate::native_calendar_clock::CalendarClock,&root.account,generation)
                .map_err(|_|NativeClientError::Note(Error::Unavailable))?
        };
        view.scoped(&root.root,&root.root).map_err(|_|NativeClientError::Scope)?;
        let mut bodies=BTreeMap::new();
        let mut total=0usize;
        for node in root.need_text(&view){
            if node.size>4<<20||node.blob_id.is_empty(){return Err(NativeClientError::Note(Error::Invalid));}
            let plan=DownloadPlan::new(&root.account,&node.blob_id,ReadUse::DriveFile(4<<20),&active.write_gate,
                &active.catalog,active.transport.approved_origins()).map_err(blob_error)?;
            let mut stream=active.transport.start_blob_download(&plan).map_err(blob_error)?;
            let mut block=Vec::new();
            plan.write_to(&active.write_gate,&mut stream.stream,stream.content_length,&mut block).map_err(blob_error)?;
            total=total.checked_add(block.len()).ok_or(NativeClientError::Rejected)?;
            if total>64<<20{return Err(NativeClientError::Note(Error::Invalid));}
            let text=String::from_utf8(block).map_err(|_|NativeClientError::Note(Error::Invalid))?;
            bodies.insert(node.id.clone(),text);
        }
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        let state=notes_wire::file_state(&active.write_gate,&mut adapter,&root.account,generation)
            .map_err(|_|NativeClientError::Note(Error::Unavailable))?;
        if state!=view.state() {return Err(NativeClientError::Note(Error::Conflict));}
        let (_,db)=self.notes.as_mut().ok_or(NativeClientError::Note(Error::Unavailable))?;
        let now=i64::try_from(jiff::Timestamp::now().as_millisecond()).map_err(|_|NativeClientError::Note(Error::Storage))?;
        let count=native_notes::apply_pull(db,vault,&view,bodies,now,&self._legacy.lease()).map_err(NativeClientError::Note)?;
        if count>0{self.events.push(MailEvent::NotesChanged);}
        Ok(TaskOutput::Json(serde_json::json!(count)))
    }
    /// Native-round-only port. The original UI SyncNotes command is not
    /// routed here until the full pull/conflict/tree/trash pass is complete.
    fn sync_one_note(&mut self,vault:&str,id:&str)->Result<TaskOutput,NativeClientError>{
        use crate::native_notes::{self,Error};
        use czlmail_core::{notes_wire, pim_store::Kind};
        if !self._legacy.permits_provider(){return Err(NativeClientError::Note(Error::Unavailable));}
        self.notes(native_notes::Action::Config)?;
        let (_,db)=self.notes.as_ref().ok_or(NativeClientError::Note(Error::Unavailable))?;
        let Some(mut note)=native_notes::pending_note(db,vault,id).map_err(NativeClientError::Note)? else{return Ok(TaskOutput::Done);};
        let (prefix,generation)=self.route(&note.account)?;
        if !prefix.is_empty(){return Err(NativeClientError::Scope);}
        let active=self.sessions.get_mut("").ok_or(NativeClientError::NotSignedIn)?;
        let (mut view,proof,typed)={
            let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
            let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
            let view=notes_wire::snapshot(&active.write_gate,&mut adapter,&crate::native_calendar_clock::CalendarClock,
                &note.account,generation).map_err(|_|NativeClientError::Note(Error::Unavailable))?;
            view.scoped(&note.root,&note.parent).map_err(|_|NativeClientError::Scope)?;
            if let Some(id)=note.target.as_deref(){
                let node=view.scoped(&note.root,id).map_err(|_|NativeClientError::Note(Error::Conflict))?;
                let base:notes_wire::Node=serde_json::from_value(note.base.clone()).map_err(|_|NativeClientError::Note(Error::Conflict))?;
                if base.id!=node.id||base.parent_id!=node.parent_id||base.name!=node.name||base.blob_id!=node.blob_id {
                    return Err(NativeClientError::Note(Error::Conflict));
                }
            } else if view.nodes().any(|n|n.parent_id==note.parent&&n.name.to_lowercase()==note.name.to_lowercase()){
                return Err(NativeClientError::Note(Error::Conflict));
            }
            let proof=adapter.prove_notes_cas(&active.write_gate,&note.account,generation)
                .map_err(|_|NativeClientError::Note(Error::Unavailable))?;
            let (_,account)=split_id(&note.account);
            let typed=active.catalog.current().accounts.get(account).and_then(|a|a.account_capabilities.get(Kind::File.capability()))
                .is_some_and(|v|v.get("supportedNodeTypes").is_some());
            (view,proof,typed)
        };
        if note.trashed {
            if !view.nodes().any(|n|n.parent_id==note.root&&n.name==".czl-trash"){
                let plan=notes_wire::EditPlan::prepare(&view,&proof,&active.write_gate,notes_wire::Draft{
                    root:&note.root,id:None,parent:&note.root,name:".czl-trash",directory:true,upload:None
                },typed).map_err(|_|NativeClientError::Scope)?;
                let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
                let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
                adapter.commit_note_edit(&active.write_gate,&note.account,generation,&plan)
                    .map_err(|_|NativeClientError::WriteUnconfirmed)?;
                // Acknowledged trash-directory creation moved the state; an
                // actual subsequent move needs a newly complete view.
                view=notes_wire::snapshot(&active.write_gate,&mut adapter,&crate::native_calendar_clock::CalendarClock,
                    &note.account,generation).map_err(|_|NativeClientError::WriteUnconfirmed)?;
            }
            let mut matches=view.nodes().filter(|n|n.parent_id==note.root&&n.name==".czl-trash");
            let trash=matches.next().filter(|n|n.directory).ok_or(NativeClientError::Scope)?;
            if matches.next().is_some(){return Err(NativeClientError::Scope);}
            let current=note.target.as_deref().and_then(|id|view.node(id)).ok_or(NativeClientError::Scope)?;
            let base:notes_wire::Node=serde_json::from_value(note.base.clone())
                .map_err(|_|NativeClientError::Note(Error::Conflict))?;
            if current.id!=base.id||current.parent_id!=base.parent_id||current.name!=base.name||current.blob_id!=base.blob_id {
                return Err(NativeClientError::Note(Error::Conflict));
            }
            note.parent=trash.id.clone();
            note.name=format!("{}--{}",note.local_id,note.name);
        }
        let uploaded=if note.needs_upload{
            let payload=if note.attachment{
                let (partition,_)=self.notes.as_ref().ok_or(NativeClientError::Note(Error::Unavailable))?;
                let paths=self.profile.notes_blob_dir(partition).map_err(|_|NativeClientError::Note(Error::Storage))?;
                native_notes::read_blob(&paths,&note.blob_key).map_err(NativeClientError::Note)?
            } else {note.content.as_bytes().to_vec()};
            let mime=if note.attachment {note.media_type.split(';').next().unwrap_or("").trim()}else{"text/markdown"};
            let mime=if mime.is_empty(){"application/octet-stream"}else{mime};
            let upload=UploadPlan::new_drive(&note.account,mime,payload.len() as u64,&active.write_gate,&active.catalog,
                active.transport.approved_origins()).map_err(blob_error)?;
            let source=Box::new(Cursor::new(payload));
            Some(active.transport.send_blob_upload(&upload,source).map_err(blob_error)?)
        }else{None};
        let plan=notes_wire::EditPlan::prepare(&view,&proof,&active.write_gate,notes_wire::Draft{
            root:&note.root,id:note.target.as_deref(),parent:&note.parent,name:&note.name,
            directory:note.directory,upload:uploaded.as_ref(),
        },typed).map_err(|_|NativeClientError::Scope)?;
        let (_,db)=self.notes.as_mut().ok_or(NativeClientError::Note(Error::Unavailable))?;
        native_notes::mark_inflight(db,&note,uploaded.as_ref().map(|b|b.blob_id()),&self._legacy.lease())
            .map_err(NativeClientError::Note)?;
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        let result=adapter.commit_note_edit(&active.write_gate,&note.account,generation,&plan);
        use notes_wire::Error as Wire;
        let finish=match result {
            Ok(commit)=>{
                // The permanent server blob must be proven after the set.
                let (state,node)=notes_wire::inspect(&active.write_gate,&mut adapter,&crate::native_calendar_clock::CalendarClock,
                    &note.account,generation,&commit.id).map_err(|_|NativeClientError::WriteUnconfirmed)?;
                if state!=commit.state{return Err(NativeClientError::WriteUnconfirmed);}
                let node=node.ok_or(NativeClientError::WriteUnconfirmed)?;
                native_notes::settle_text(db,&note,Some(&node),false,&self._legacy.lease())
                    .map_err(NativeClientError::Note)?;
                Ok(TaskOutput::Done)
            }
            Err(Wire::Drift|Wire::Rejected|Wire::Forbidden|Wire::Quota|Wire::TooLarge|Wire::Schema|Wire::Locked)=>{
                native_notes::settle_text(db,&note,None,true,&self._legacy.lease()).map_err(NativeClientError::Note)?;
                Err(NativeClientError::Note(Error::Conflict))
            }
            _=>Err(NativeClientError::WriteUnconfirmed),
        };
        self.events.push(MailEvent::NotesChanged);finish
    }
    fn compare_note_provider(&mut self,reference:&crate::native_notes::RemoteRef)
        ->Result<Option<(Option<czlmail_core::notes_wire::Node>,String)>,crate::native_notes::Error>{
        use crate::native_notes::Error;
        use czlmail_core::notes_wire;
        let Ok((prefix,generation))=self.route(&reference.account) else{return Ok(None);};
        if !prefix.is_empty(){return Err(Error::Unavailable);}
        let prefix=prefix.to_owned();
        let Some(active)=self.sessions.get_mut(&prefix) else{return Ok(None);};
        // The live attempt is based on proven same-generation view and the
        // already bound library root. A changed account view is never called
        // a fresh conflict or the user's remote deletion.
        let (node,observed)={
            let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
            let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
            let Ok(view)=notes_wire::snapshot(&active.write_gate,&mut adapter,&crate::native_calendar_clock::CalendarClock,
                &reference.account,generation) else {return Ok(None);};
            if view.scoped(&reference.root,&reference.root).is_err(){return Ok(None);}
            if view.node(&reference.target).is_none(){return Ok(Some((None,String::new())));}
            let Some(node)=view.scoped(&reference.root,&reference.target).ok().cloned() else{return Ok(None);};
            (node,view.state().to_owned())
        };
        let mut content=String::new();
        if reference.text&&!node.directory {
            if node.blob_id.is_empty(){return Err(Error::Unavailable);}
            let plan=DownloadPlan::new(&reference.account,&node.blob_id,ReadUse::DriveFile(4<<20),
                &active.write_gate,&active.catalog,active.transport.approved_origins()).map_err(|_|Error::Unavailable)?;
            let mut stream=active.transport.start_blob_download(&plan).map_err(|_|Error::Unavailable)?;
            let mut body=Vec::new();
            plan.write_to(&active.write_gate,&mut stream.stream,stream.content_length,&mut body).map_err(|_|Error::Unavailable)?;
            content=String::from_utf8(body).map_err(|_|Error::Invalid)?;
        }
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        if notes_wire::file_state(&active.write_gate,&mut adapter,&reference.account,generation).ok().as_deref()!=Some(observed.as_str()) {
            return Ok(None);
        }
        Ok(Some((Some(node),content)))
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
        if id.starts_with("eml:") {return self.eml.detail(account,id).map(TaskOutput::Json).map_err(|_| NativeClientError::Rejected);}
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
    fn queue_history(&mut self,account:String,mailbox:String)->Result<TaskOutput,NativeClientError>{
        let (_,generation)=self.route(&account)?;
        if !czlmail_core::mail_store::jmap_id(&mailbox){return Err(NativeClientError::Scope);}
        if self.pulls.iter().any(|j|j.account==account&&j.mailbox==mailbox){return Err(NativeClientError::AlreadyPulling);}
        if self.pulls.len()>=32{return Err(NativeClientError::Unavailable);}
        self.pulls.push_back(PullJob{account,mailbox,generation,scanned:0,fetched:0,total:0,since_refresh:0});
        Ok(TaskOutput::Done)
    }
    fn poll_history(&mut self){
        let Some(mut job)=self.pulls.pop_front() else{return;};
        let page=self.history_page(&job);
        match page{
            Ok((scanned,fetched,total))=>{
                job.total=total;
                job.scanned=job.scanned.saturating_add(scanned as i64);
                job.fetched=job.fetched.saturating_add(fetched);
                job.since_refresh=job.since_refresh.saturating_add(fetched);
                self.events.push(job.progress(false,""));
                if scanned!=0{
                    if job.since_refresh>=2000{
                        job.since_refresh=0;
                        self.events.push(MailEvent::Changed{account:job.account.clone()});
                    }
                    self.pulls.push_back(job);
                    return;
                }
                self.events.push(job.progress(true,""));
            }
            Err(_)=>self.events.push(job.progress(true,"无法继续拉取此文件夹；已保存的邮件仍可离线查看。")),
        }
        self.events.push(MailEvent::Changed{account:job.account});
    }
    fn history_page(&mut self,job:&PullJob)->Result<(usize,usize,u64),NativeClientError>{
        let (prefix,generation)=self.route(&job.account)?;
        if job.generation!=generation{return Err(NativeClientError::Scope);}
        let prefix=prefix.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        let mut fill=NativeReadFill{adapter:&mut adapter,writer:&mut self.fill_db,gate:&active.write_gate};
        fill.fill_history_page(&prefix,generation,&job.account,&job.mailbox,job.scanned,500)
            .map_err(|_|NativeClientError::Provider)
    }
    fn locate_email(&mut self,account:&str,id:&str,preferred:&str)->Result<TaskOutput,NativeClientError>{
        if let Some(location)=self.legacy.locate_cached(&self.db,account,id,preferred)
            .map_err(|_|NativeClientError::Rejected)?
        {return Ok(TaskOutput::Json(location));}
        let (prefix,generation)=self.route(account)?;
        let prefix=prefix.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        let mut fill=NativeReadFill{adapter:&mut adapter,writer:&mut self.fill_db,gate:&active.write_gate};
        crate::legacy_client::LegacyReadFill::ensure_email_metadata(&mut fill,&prefix,generation,account,id)
            .map_err(|_|NativeClientError::Rejected)?;
        self.legacy.locate_cached(&self.db,account,id,preferred).map_err(|_|NativeClientError::Rejected)?
            .map(TaskOutput::Json).ok_or(NativeClientError::Rejected)
    }
    fn sync_account_now(&mut self,account:&str)->Result<TaskOutput,NativeClientError>{
        let (prefix,generation)=self.route(account)?;
        let prefix=prefix.to_owned();
        let now_ms=self.elapsed_ms();
        let ids=czlmail_core::mail_store::cached_account_ids(&self.db).map_err(|_|NativeClientError::Rejected)?;
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        active.catalog.queue_refresh();
        if active.update_resource(&mut self.db,&ids,now_ms,unix_now()).ok().flatten()
            .is_some_and(|d|!d.added.is_empty()||!d.renamed.is_empty()||!d.capabilities.is_empty())
        {self.events.push(MailEvent::AccountsChanged);}
        let server=czlmail_core::split_id(account).1;
        let advertised=active.catalog.current().accounts.get(server).ok_or(NativeClientError::Scope)?;
        if active.catalog.generation()!=generation||!active.write_gate.matches_route(account,generation){
            return Err(NativeClientError::Scope);
        }
        let has_mail=advertised.account_capabilities.contains_key("urn:ietf:params:jmap:mail");
        let max=Some(active.catalog.current().max_objects_in_get().clamp(1,500));
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        if has_mail&&MailCoordinator::new(&mut self.db,&active.write_gate,&mut adapter,&mut self.events,max).sync_mail(account).is_err(){
            self.events.push(MailEvent::ReconcilePending{account:account.to_owned()});
            return Err(NativeClientError::Provider);
        }
        for kind in czlmail_core::pim_store::Kind::ALL{
            if matches!(czlmail_core::pim_sync::sync(&mut self.db,&active.write_gate,account,generation,kind,
                &mut adapter,&crate::native_calendar_clock::CalendarClock,unix_now()),Ok(true)){
                self.events.push(MailEvent::PimChanged{account:account.to_owned(),kind:kind.wire()});
            }
        }
        Ok(TaskOutput::Done)
    }
    fn change(&mut self,account:&str,change:&MessageChange)->Result<TaskOutput,NativeClientError> {
        let prefix=self.route(account)?.0.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let maximum=Some(active.catalog.current().max_objects_in_get().clamp(1,500));
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        self.legacy.apply_mail_change(&mut self.db,&active.write_gate,account,change.as_borrowed(),
            &mut adapter,&mut self.events,maximum).map(TaskOutput::Mutation).map_err(|error| match error {
                MutationRunError::Transport(_) | MutationRunError::Reply(_) =>NativeClientError::WriteUnconfirmed,
                MutationRunError::Plan(_) | MutationRunError::SessionRetired=>NativeClientError::Rejected,
            })
    }
    fn edit_mailbox(&mut self,account:&str,edit:czlmail_core::mailbox_actions::Edit)->Result<TaskOutput,NativeClientError>{
        use czlmail_core::mailbox_actions::{self,Edit,Error};
        if let Edit::DeleteEmpty{id}=&edit{
            let role:Option<String>=self.db.query_row("SELECT COALESCE(role,'') FROM mailboxes WHERE account_id=?1 AND id=?2",
                params![account,id],|r|r.get(0)).optional().map_err(|_|NativeClientError::Rejected)?;
            match role.as_deref(){Some("")=>{},Some(_)=>return Err(NativeClientError::Folder(Error::System)),None=>return Err(NativeClientError::Folder(Error::Scope))}
        }
        let (prefix,generation)=self.route(account)?;
        let prefix=prefix.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let plan=mailbox_actions::Plan::new(&active.write_gate,account,generation,edit).map_err(NativeClientError::Folder)?;
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let maximum=Some(active.catalog.current().max_objects_in_get().clamp(1,500));
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        adapter.edit_mailbox(&active.write_gate,account,generation,&plan).map_err(NativeClientError::Folder)?;
        if MailCoordinator::new(&mut self.db,&active.write_gate,&mut adapter,&mut self.events,maximum).sync_mail(account).is_err(){
            self.events.push(MailEvent::ReconcilePending{account:account.to_owned()});
            return Err(NativeClientError::WriteUnconfirmed);
        }
        Ok(TaskOutput::Json(Value::Null))
    }
    fn read_whole_mailbox(&mut self,account:&str,mailbox:&str)->Result<TaskOutput,NativeClientError>{
        let (prefix,generation)=self.route(account)?;
        let prefix=prefix.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let maximum=Some(active.catalog.current().max_objects_in_get().clamp(1,500));
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        let result=adapter.mark_entire_folder(&active.write_gate,account,generation,mailbox);
        if !matches!(result,Ok(0))&&MailCoordinator::new(&mut self.db,&active.write_gate,&mut adapter,&mut self.events,maximum)
            .sync_mail(account).is_err(){
            self.events.push(MailEvent::ReconcilePending{account:account.to_owned()});
            return Err(NativeClientError::WriteUnconfirmed);
        }
        result.map(|count|TaskOutput::Json(serde_json::json!(count))).map_err(NativeClientError::Folder)
    }
    fn move_by_kind(&mut self,account:&str,ids:Vec<String>,kind:&'static str,junk:Option<bool>)
        ->Result<TaskOutput,NativeClientError> {
        // MarkJunk resolves its session before inspecting the cached mailbox;
        // the old Archive/Trash methods inspect the mailbox first.
        if junk.is_some(){self.route(account)?;}
        let boxes=self.legacy.dispatch_cached(&self.db,LegacyRead::ListMailboxes((account.to_owned(),)))
            .map_err(|_|NativeClientError::Rejected)?;
        let destination=boxes.as_array().and_then(|boxes| boxes.iter()
            .find(|b| b["kind"].as_str()==Some(kind))).and_then(|b| b["id"].as_str());
        let destination=destination.ok_or(if kind=="trash" {NativeClientError::NoTrashMailbox}
            else {NativeClientError::Rejected})?.to_owned();
        let change=match junk {
            Some(junk)=>MessageChange::Junk(ids,destination,junk),
            None=>MessageChange::Move(ids,destination),
        };
        self.change(account,&change)
    }
    fn identities(&mut self,account:&str)->Result<TaskOutput,NativeClientError> {
        let (prefix,generation)=self.route(account)?;
        let prefix=prefix.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        adapter.identities(account,generation).map(TaskOutput::Json).map_err(|_|NativeClientError::Provider)
    }
    fn list_labels(&self,account:&str)->Result<TaskOutput,NativeClientError> {
        let mut query=self.db.prepare_cached("SELECT DISTINCT keyword FROM email_keywords
            WHERE account_id=?1 AND keyword NOT LIKE '$%' AND lower(keyword) NOT IN ('junk','nonjunk','notjunk')
            ORDER BY keyword").map_err(|_|NativeClientError::Rejected)?;
        let labels=query.query_map([account],|row| row.get::<_,String>(0))
            .map_err(|_|NativeClientError::Rejected)?.collect::<Result<Vec<_>,_>>()
            .map_err(|_|NativeClientError::Rejected)?;
        Ok(TaskOutput::Json(serde_json::json!(labels)))
    }
    fn placements(&self,account:&str,ids:&[String])->Result<TaskOutput,NativeClientError> {
        let snapshot=self.db.unchecked_transaction().map_err(|_|NativeClientError::Rejected)?;
        let mut output=Vec::with_capacity(ids.len());
        {
            let mut boxes=snapshot.prepare_cached("SELECT mailbox_id FROM email_mailboxes
                WHERE account_id=?1 AND email_id=?2 ORDER BY mailbox_id").map_err(|_|NativeClientError::Rejected)?;
            let mut flags=snapshot.prepare_cached("SELECT keyword FROM email_keywords
                WHERE account_id=?1 AND email_id=?2 AND keyword IN ('$junk','$notjunk')")
                .map_err(|_|NativeClientError::Rejected)?;
            let mut found:BTreeMap<String,Option<Placement>>=BTreeMap::new();
            for id in ids {
                if let Some(place)=found.get(id) {output.push(place.clone()); continue;}
                let mailbox_ids=boxes.query_map(params![account,id],|row| row.get::<_,String>(0))
                    .map_err(|_|NativeClientError::Rejected)?.collect::<Result<Vec<_>,_>>()
                    .map_err(|_|NativeClientError::Rejected)?;
                let place=if mailbox_ids.is_empty(){None}else{
                    let mut p=Placement{id:id.clone(),mailbox_ids,junk:false,not_junk:false};
                    let rows=flags.query_map(params![account,id],|row| row.get::<_,String>(0))
                        .map_err(|_|NativeClientError::Rejected)?;
                    for row in rows{
                        match row.map_err(|_|NativeClientError::Rejected)?.as_str() {
                            "$junk"=>p.junk=true,"$notjunk"=>p.not_junk=true,_=>{},
                        }
                    }
                    Some(p)
                };
                output.push(place.clone());
                found.insert(id.clone(),place);
            }
        }
        snapshot.commit().map_err(|_|NativeClientError::Rejected)?;
        Ok(TaskOutput::Json(serde_json::json!(output.into_iter().flatten().collect::<Vec<_>>())))
    }
    fn raw(&mut self,account:&str,email:&str)->Result<TaskOutput,NativeClientError> {
        if email.starts_with("eml:") {
            return self.eml.blob(account,email).map(|bytes| TaskOutput::Raw(bytes.to_owned()))
                .map_err(|_| NativeClientError::Rejected);
        }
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
    signer:Option<crate::native_smime_cms::SelectedSigner>,
}
fn compose_failure(wire:WireError)->ComposeIoError {
    match wire {
        WireError::Stopped=>ComposeIoError::Retired,
        WireError::Unauthorized=>ComposeIoError::Refused,
        _=>ComposeIoError::Ambiguous,
    }
}
impl<R:ReconcileStore,F:Fn(&str)->Option<i64>> ComposeIo
    for ComposeLane<'_,'_,czlmail_core::native_auth_client::AuthenticatedNative<DesktopHttp>,R,F>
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
        &mut self,prefix:&str,generation:u64,account:&str,plan:SigningPlan,
    )->Result<(),ComposeIoError> {
        use czlmail_core::native_jmap::SignedSubmission;
        if split_id(account).0!=prefix||!self.gate.matches_route(account,generation) {
            return Err(ComposeIoError::Retired);
        }
        let signer=self.signer.as_mut().ok_or(ComposeIoError::SigningUnavailable)?;
        // Fail before creating anything for a missing/unsupported signer.
        if signer.identity().is_empty() {return Err(ComposeIoError::SigningUnavailable);}
        let temporary=self.adapter.temporary_signing_draft(account,generation,&plan.create_temporary_draft)
            .map_err(compose_failure)?;
        let signed=(|| {
            let blob=temporary.blob().ok_or(ComposeIoError::Unavailable)?;
            let fetch=DownloadPlan::new(account,blob,ReadUse::RawMessage,self.gate,self.adapter.catalog(),
                self.adapter.authenticated().approved_origins()).map_err(|_| ComposeIoError::Unavailable)?;
            let mut stream=self.adapter.authenticated_mut().start_blob_download(&fetch)
                .map_err(|_| ComposeIoError::Unavailable)?;
            let mut raw=vec![];
            fetch.write_to(self.gate,&mut stream.stream,stream.content_length,&mut raw)
                .map_err(|_| ComposeIoError::Unavailable)?;
            let mut random=[0u8;12];
            getrandom::fill(&mut random).map_err(|_| ComposeIoError::SigningUnavailable)?;
            let signature=crate::native_smime_mime::sign_message(&raw,signer,random)
                .map_err(|_| ComposeIoError::SigningUnavailable)?;
            let upload=UploadPlan::new(account,"message/rfc822",signature.len() as u64,self.gate,
                self.adapter.catalog(),self.adapter.authenticated().approved_origins())
                .map_err(|_| ComposeIoError::Unavailable)?;
            let uploaded=self.adapter.authenticated_mut().send_blob_upload(&upload,Box::new(Cursor::new(signature)))
                .map_err(|_| ComposeIoError::Unavailable)?;
            self.adapter.import_signed_draft(account,generation,&plan.drafts,&temporary,uploaded)
                .map_err(compose_failure)
        })();
        let result=match signed {
            Err(problem)=>Err(problem),
            Ok(imported)=>match self.adapter.submit_signed_draft(account,generation,&imported,&plan.drafts,
                plan.sent.as_deref(),&plan.identity_id,plan.envelope) {
                SignedSubmission::Accepted=>Ok(()),
                SignedSubmission::Rejected=>{
                    if self.adapter.clean_signing_draft(account,generation,&imported).is_err() {
                        self.events.push(MailEvent::ReconcilePending{account:account.to_owned()});
                    }
                    Err(ComposeIoError::Refused)
                }
                // Provider accepted maybe: never delete or repeat the signed
                // candidate until the owner has explicitly reconciled it.
                SignedSubmission::Uncertain=>Err(ComposeIoError::Ambiguous),
            }
        };
        if self.adapter.clean_signing_draft(account,generation,&temporary).is_err() {
            self.events.push(MailEvent::ReconcilePending{account:account.to_owned()});
        }
        result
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
        let signer=if submit&&request.sign {
            let address=identity.as_ref().map(|person|person.email.as_str()).ok_or(NativeClientError::Rejected)?;
            Some(crate::native_smime_cms::from_saved_choice(&self.db,self.namespace.keyring_service(),address)
                .map_err(|_| NativeClientError::Rejected)?)
        } else {None};
        let now=jiff::Timestamp::now();
        let date=now.to_string();
        let context=DraftContext {drafts:&draft,sent:sent.as_deref(),identity:identity.as_ref(),
            submission:can_submit,max_delayed_seconds:limit,now_epoch_nanos:now.as_nanosecond(),now_rfc3339:&date};
        let mut lane=ComposeLane {adapter:&mut adapter,db:&mut self.db,gate:&active.write_gate,
            events:&mut self.events,max,signer};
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
    completion:mpsc::SyncSender<Result<String,NativeClientError>>,
    ui:Option<Arc<AtomicBool>>,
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
        &mut self,target:Option<String>,choice:crate::native_login_flow::OAuthChoice,ui:Option<Arc<AtomicBool>>,
    )->Result<TaskOutput,NativeClientError> {
        if ui.as_ref().is_some_and(|lease|!lease.load(Ordering::Acquire)){
            return Err(NativeClientError::Auth(crate::native_login_flow::LoginError::Cancelled));
        }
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
        let (completed,wait)=mpsc::sync_channel(1);
        self.pending_login=Some(PendingLogin {ticket,cancel,response,completion:completed,ui});
        Ok(TaskOutput::LoginCompletion(wait))
    }
    fn cancel_login(&mut self) {
        if let Some(pending)=self.pending_login.take() {
            pending.cancel.store(true,std::sync::atomic::Ordering::Release);
            self.legacy.sessions_mut().cancel_interactive(pending.ticket);
            let _=pending.completion.try_send(Err(NativeClientError::Auth(crate::native_login_flow::LoginError::Cancelled)));
        }
    }
    fn poll_login(&mut self) {
        let Some(pending)=&self.pending_login else { return; };
        if pending.ui.as_ref().is_some_and(|lease|!lease.load(Ordering::Acquire)){
            self.cancel_login();return;
        }
        let result=match pending.response.try_recv() {
            Ok(result)=>Some(result),
            Err(mpsc::TryRecvError::Disconnected)=>None,
            Err(mpsc::TryRecvError::Empty)=>return,
        };
        let Some(pending)=self.pending_login.take() else { return; };
        let outcome=match result {
            Some(Ok(grant))=>self.finish_interactive(pending.ticket,grant.config,
                czlmail_core::native_auth_client::SavedCredential::OAuth(grant.token),None,pending.ui.as_ref())
                .and_then(|done|match done{TaskOutput::SignedIn(id)=>Ok(id),_=>Err(NativeClientError::Rejected)}),
            other=>{
                self.legacy.sessions_mut().cancel_interactive(pending.ticket);
                Err(match other {Some(Err(error))=>NativeClientError::Auth(error),_=>NativeClientError::Unavailable})
            }
        };
        self.events.push(MailEvent::SignInFinished {accepted:outcome.is_ok()});
        let _=pending.completion.try_send(outcome);
    }
    fn password_login(
        &mut self,target:Option<String>,server:String,username:String,password:czlmail_core::native_auth_client::Secret,
        ui:Option<&Arc<AtomicBool>>,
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
            Some(username.as_str()),ui)
    }
    fn finish_interactive(
        &mut self,ticket:czlmail_core::session_lifecycle::InteractiveTicket,
        mut config:czlmail_core::legacy_config::ConnectionConfig,
        secret:czlmail_core::native_auth_client::SavedCredential,typed:Option<&str>,ui:Option<&Arc<AtomicBool>>,
    )->Result<TaskOutput,NativeClientError> {
        use czlmail_core::{mail_store::{cached_account_ids,check_primary_owner,persist_session_accounts},
            profile_session::SystemKeyring,session_catalog::SessionCatalog};
        let prefix=ticket.sign_in().to_owned();
        let generation=ticket.generation();
        let check_ui=||if ui.is_some_and(|lease|!lease.load(Ordering::Acquire)){
            Err(NativeClientError::Auth(crate::native_login_flow::LoginError::Cancelled))
        }else{Ok(())};
        let attempt=(|| {
            check_ui()?;
            let approved=self.login.probe_credential(&prefix,generation,&config,&self.allowed,secret,false)
                .map_err(|_| NativeClientError::Provider)?;
            check_ui()?;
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
            let mut gate=SessionWriteGate::new(prefix.clone(),generation);
            gate.attach_owner(self._legacy.lease());
            let service=self.namespace.keyring_service();
            let key=config.credential_key(&prefix).ok_or(NativeClientError::Rejected)?;
            let before_key=self.keyring.get(service,&key).map_err(NativeClientError::Profile)?;
            let before_config=self.legacy.sessions().config_for_persistence().legacy_json()
                .map_err(|_| NativeClientError::Rejected)?;
            let proposed=next.legacy_json().map_err(|_| NativeClientError::Rejected)?;
            check_ui()?;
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
        if let Some(mut previous)=self.sessions.insert(prefix.clone(),active) { let _=previous.retire_state(); }
        self.events.push(MailEvent::AccountsChanged);
        Ok(TaskOutput::SignedIn(prefix))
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
            .map(|(id,a)| (!a.is_personal,czlmail_core::local_id(prefix,id),
                a.account_capabilities.contains_key("urn:ietf:params:jmap:mail"))).collect::<Vec<_>>();
        account_ids.sort();
        let generation=active.catalog.generation();
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut reconcile,decode_clock);
        for (_,account,has_mail) in account_ids {
            if has_mail && MailCoordinator::new(&mut self.db,&active.write_gate,&mut adapter,&mut self.events,max).sync_mail(&account).is_err() {
                self.events.push(MailEvent::ReconcilePending {account:account.clone()});
            }
            for kind in czlmail_core::pim_store::Kind::ALL {
                if matches!(czlmail_core::pim_sync::sync(&mut self.db,&active.write_gate,&account,generation,kind,
                    &mut adapter,&crate::native_calendar_clock::CalendarClock,unix_now()),Ok(true)) {
                    self.events.push(MailEvent::PimChanged {account:account.clone(),kind:kind.wire()});
                }
            }
        }
        Ok(())
    }
    fn push_frame(&mut self,prefix:&str,serial:u64,bytes:&[u8]) {
        let Some(active)=self.sessions.get_mut(prefix) else { return; };
        let generation=active.catalog.generation();
        if active.write_gate.is_stopped() || active.push.allow_event(generation,serial).is_err() { return; }
        let Ok(notices)=czlmail_core::mail_push::notices(&mut active.catalog,generation,bytes) else {return;};
        let pims=czlmail_core::mail_push::pim_notices(&mut active.catalog,generation,bytes).unwrap_or_default();
        let cap=Some(active.catalog.current().max_objects_in_get().clamp(1,500));
        let mut against=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut against,decode_clock);
        for item in notices {
            if MailCoordinator::new(&mut self.db,&active.write_gate,&mut adapter,&mut self.events,cap)
                .sync_notice(&item.account,item.kind,&item.state).is_err() {
                self.events.push(MailEvent::ReconcilePending {account:item.account});
            }
        }
        for item in pims {
            if czlmail_core::pim_store::state(&self.db,&item.account,item.kind).ok().as_deref()==Some(item.state.as_str()) {
                continue;
            }
            if matches!(czlmail_core::pim_sync::sync(&mut self.db,&active.write_gate,&item.account,generation,item.kind,
                &mut adapter,&crate::native_calendar_clock::CalendarClock,unix_now()),Ok(true)) {
                self.events.push(MailEvent::PimChanged{account:item.account,kind:item.kind.wire()});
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


impl DesktopOwner {
    fn get_attachments(
        &mut self,account:&str,email:&str,single:Option<&str>,
    )->Result<TaskOutput,NativeClientError> {
        use czlmail_core::mail_attachment::AttachmentCatalog;
        let (prefix,generation)=self.route(account)?;
        let prefix=prefix.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let catalog=AttachmentCatalog::from_cache(&self.db,&active.write_gate,account,generation,email)
            .map_err(|_| NativeClientError::Rejected)?;
        let selected=if let Some(id)=single {
            vec![catalog.select(id).map_err(|_| NativeClientError::Scope)?]
        } else {
            catalog.visible().collect::<Vec<_>>()
        };
        if selected.is_empty() { return Err(NativeClientError::Rejected); }
        let dir=self.profile.attachment_directory().map_err(NativeClientError::Profile)?;
        let mut saved=vec![];
        let mut planned=0u64;
        for part in selected {
            if let Some(old)=dir.existing(&catalog,part).map_err(|_| NativeClientError::Rejected)? {
                saved.push(old);continue;
            }
            let hard_limit=part.expected_bytes().unwrap_or(256<<20).min(256<<20);
            planned=planned.saturating_add(hard_limit);
            if planned>512<<20 { return Err(NativeClientError::Rejected); }
            let plan=DownloadPlan::new(account,part.blob(),ReadUse::Attachment(hard_limit),
                &active.write_gate,&active.catalog,active.transport.approved_origins()).map_err(blob_error)?;
            let mut stream=active.transport.start_blob_download(&plan).map_err(blob_error)?;
            let item=dir.save(&catalog,part,&plan,&active.write_gate,&mut stream.stream,stream.content_length)
                .map_err(|_| NativeClientError::Provider)?;
            saved.push(item);
        }
        Ok(TaskOutput::Attachments(saved))
    }
    fn upload_attachment(
        &mut self,account:&str,source:crate::native_attachment_files::PickerAttachment,
    )->Result<TaskOutput,NativeClientError> {
        let prefix=self.route(account)?.0.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let filename=source.filename().to_owned();
        let plan=UploadPlan::new(account,source.content_type(),source.size(),&active.write_gate,&active.catalog,
            active.transport.approved_origins()).map_err(blob_error)?;
        let uploaded=active.transport.send_blob_upload(&plan,source.reader()).map_err(blob_error)?;
        Ok(TaskOutput::UploadedAttachment(crate::native_attachment_files::UploadedAttachment {
            blob_id:uploaded.blob_id().to_owned(),content_type:uploaded.mime().to_owned(),
            filename,size:uploaded.size(),
        }))
    }
}


impl DesktopOwner {
    fn read_picked_eml(
        &mut self,account:String,source:crate::native_attachment_files::PickerAttachment,
    )->Result<TaskOutput,NativeClientError> {
        if !account.is_empty() {
            // A local file may be opened offline, but only in an existing
            // native-account context, not an arbitrary attacker-selected id.
            let present:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM accounts WHERE id=?1)",
                [&account],|row| row.get(0)).map_err(|_| NativeClientError::Rejected)?;
            if !present { return Err(NativeClientError::Scope); }
        }
        if source.size()>native_blob::MAX_RAW_BYTES {return Err(NativeClientError::Rejected);}
        let mut bytes=vec![];
        std::io::Read::take(source.reader(),native_blob::MAX_RAW_BYTES+1).read_to_end(&mut bytes)
            .map_err(|_| NativeClientError::Unavailable)?;
        self.eml.insert(&account,bytes).map(TaskOutput::Json).map_err(|_| NativeClientError::Rejected)
    }
    fn open_eml_attachment(&mut self,account:&str,email:&str,blob:&str)->Result<TaskOutput,NativeClientError> {
        if email.starts_with("eml:") {
            if !blob.strip_prefix(email).is_some_and(|tail| tail.starts_with(':')) {
                return Err(NativeClientError::Scope);
            }
            let bytes=self.eml.blob(account,blob).map_err(|_| NativeClientError::Rejected)?.to_vec();
            return self.eml.insert(account,bytes).map(TaskOutput::Json).map_err(|_| NativeClientError::Rejected);
        }
        let (prefix,generation)=self.route(account)?;
        let prefix=prefix.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let index=czlmail_core::mail_attachment::AttachmentCatalog::from_cache(&self.db,&active.write_gate,
            account,generation,email).map_err(|_| NativeClientError::Rejected)?;
        let part=index.select(blob).map_err(|_| NativeClientError::Scope)?;
        let mime=part.mime().split(';').next().unwrap_or("").trim();
        if !mime.eq_ignore_ascii_case("message/rfc822") && !part.filename().to_ascii_lowercase().ends_with(".eml") {
            return Err(NativeClientError::Rejected);
        }
        let plan=DownloadPlan::new(account,part.blob(),ReadUse::RawMessage,&active.write_gate,
            &active.catalog,active.transport.approved_origins()).map_err(blob_error)?;
        let mut stream=active.transport.start_blob_download(&plan).map_err(blob_error)?;
        let mut raw=vec![];
        plan.write_to(&active.write_gate,&mut stream.stream,stream.content_length,&mut raw).map_err(blob_error)?;
        self.eml.insert(account,raw).map(TaskOutput::Json).map_err(|_| NativeClientError::Rejected)
    }
}

impl DesktopOwner {
    fn verify_signature(&mut self,account:&str,email:&str)->Result<TaskOutput,NativeClientError> {
        let detail=if email.starts_with("eml:") {
            self.eml.detail(account,email).map_err(|_| NativeClientError::Rejected)?
        } else {
            self.legacy.dispatch_cached(&self.db,LegacyRead::GetEmail(account.to_owned(),email.to_owned()))
                .map_err(|_| NativeClientError::Rejected)?
        };
        let from=detail["from"].as_array().and_then(|list| if let [person]=list.as_slice() {
            person["email"].as_str()
        } else { None });
        let TaskOutput::Raw(raw)=self.raw(account,email)? else { return Err(NativeClientError::Rejected); };
        Ok(TaskOutput::Json(crate::native_smime_verify::verify(&raw,from)))
    }
}


pub struct PimWriteResult {pub receipt:czlmail_core::pim_write::Receipt,pub refresh_pending:bool}
impl DesktopOwner {
    fn original_pim_edit(&mut self,account:&str,action:crate::original_pim_edits::Action)
        ->Result<TaskOutput,NativeClientError> {
        self.route(account)?;
        let draft=crate::original_pim_edits::project(&self.db,account,action)
            .map_err(|_|NativeClientError::Rejected)?;
        let Some(request)=draft.request else{return Ok(TaskOutput::Json(Value::Null));};
        let TaskOutput::PimEdited(result)=self.write_pim(account,draft.kind,request)? else {
            return Err(NativeClientError::Unavailable);
        };
        if !result.receipt.rejected.is_empty(){
            return Err(if result.receipt.accepted.is_empty(){NativeClientError::Rejected}
                else{NativeClientError::WriteUnconfirmed});
        }
        if draft.returns_id{
            let id=result.receipt.accepted.into_iter().next().ok_or(NativeClientError::WriteUnconfirmed)?;
            Ok(TaskOutput::Json(serde_json::json!(id)))
        } else {Ok(TaskOutput::Json(Value::Null))}
    }
    fn write_pim(
        &mut self,account:&str,kind:czlmail_core::pim_store::Kind,edit:czlmail_core::pim_write::Edit,
    )->Result<TaskOutput,NativeClientError> {
        let (prefix,generation)=self.route(account)?;
        let prefix=prefix.to_owned();
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let plan=czlmail_core::pim_write::Plan::new(kind,account,generation,&active.write_gate,edit)
            .map_err(|_| NativeClientError::Rejected)?;
        let mut reconcile=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
        let mut adapter=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut reconcile,decode_clock);
        let receipt=adapter.write_pim(account,generation,&plan).map_err(|error| {
            if error==WireError::Stopped {NativeClientError::NotSignedIn}
            else {NativeClientError::WriteUnconfirmed}
        })?;
        let mut pending=false;
        if !receipt.accepted.is_empty() {
            pending=czlmail_core::pim_sync::sync(&mut self.db,&active.write_gate,account,generation,kind,
                &mut adapter,&crate::native_calendar_clock::CalendarClock,unix_now()).is_err();
            if !pending {self.events.push(MailEvent::PimChanged {account:account.to_owned(),kind:kind.wire()});}
        }
        Ok(TaskOutput::PimEdited(PimWriteResult {receipt,refresh_pending:pending}))
    }
}

impl DesktopOwner {
    fn read_pim(&mut self,request:crate::native_pim_read::Read)->Result<TaskOutput,NativeClientError> {
        use crate::native_pim_read::Read;
        use czlmail_core::pim_store::Kind;
        let (account,id,kind)=match request {
            Read::Event{account,id}=>(account,id,Kind::Event),
            Read::Contact{account,id}=>(account,id,Kind::Contact),
            others=>return crate::native_pim_read::project(&self.db,others).map(TaskOutput::Json)
                .map_err(|_| NativeClientError::Rejected),
        };
        let mut own=std::collections::BTreeSet::new();
        let exists=match kind {
            Kind::Event=>"SELECT EXISTS(SELECT 1 FROM calendar_events WHERE account_id=?1 AND id=?2)",
            _=>"SELECT EXISTS(SELECT 1 FROM contacts WHERE account_id=?1 AND id=?2)",
        };
        let exists:bool=self.db.query_row(exists,params![account,id],|r|r.get(0))
            .map_err(|_|NativeClientError::Rejected)?;
        if let Ok((prefix,generation))=self.route(&account) {
            let prefix=prefix.to_owned();
            if let Some(sign)=self.legacy.sessions().config_for_persistence().get(&prefix)
                && sign.username.contains('@') {own.insert(sign.username.to_lowercase());}
            if let Some(active)=self.sessions.get_mut(&prefix) {
                let mut reconcile=SqliteReconcile::new(&mut self.reconcile_db,&active.write_gate);
                let mut transport=NativeMailAdapter::new(&mut active.catalog,&mut active.transport,&mut reconcile,decode_clock);
                if !exists {
                    let _=czlmail_core::pim_sync::sync(&mut self.db,&active.write_gate,&account,generation,kind,
                        &mut transport,&crate::native_calendar_clock::CalendarClock,unix_now());
                }
                if kind==Kind::Event {
                    own.extend(transport.identity_addresses(&account,generation).unwrap_or_default());
                }
            }
        }
        let result=if kind==Kind::Event {crate::native_pim_forms::event(&self.db,&account,&id,&own)}
            else {crate::native_pim_forms::contact(&self.db,&account,&id)};
        result.map(TaskOutput::Json).map_err(|_| NativeClientError::Rejected)
    }
}


impl DesktopOwner {
    fn drive_upload(
        &mut self,account:&str,parent:Option<String>,source:crate::native_attachment_files::PickerAttachment,
    )->Result<TaskOutput,NativeClientError> {
        let prefix=self.route(account)?.0.to_owned();
        if let Some(id)=parent.as_deref() {
            let is_dir:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM file_nodes
                WHERE account_id=?1 AND id=?2 AND type='directory')",params![account,id],|r|r.get(0))
                .map_err(|_|NativeClientError::Rejected)?;
            if !is_dir {return Err(NativeClientError::Scope);}
        }
        let filename=source.filename().trim().to_owned();
        if filename.is_empty()||matches!(filename.as_str(),"."|".."){return Err(NativeClientError::Rejected);}
        let sample=self.db.query_row("SELECT raw_json FROM file_nodes WHERE account_id=? AND raw_json<>'' LIMIT 1",
            [account],|r|r.get::<_,String>(0)).optional().map_err(|_|NativeClientError::Rejected)?;
        let typed=sample.and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .is_some_and(|row|matches!(row["@type"].as_str(),Some("File"|"Directory")));
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let plan=UploadPlan::new_drive(account,source.content_type(),source.size(),&active.write_gate,
            &active.catalog,active.transport.approved_origins()).map_err(blob_error)?;
        let file=active.transport.send_blob_upload(&plan,source.reader()).map_err(blob_error)?;
        let mut properties=serde_json::json!({"parentId":parent,"name":filename,"blobId":file.blob_id()});
        if typed {
            properties["@type"]=serde_json::json!("File");
            properties["mediaType"]=serde_json::json!(file.mime());
        } else {properties["type"]=serde_json::json!(file.mime());}
        self.write_pim(account,czlmail_core::pim_store::Kind::File,
            czlmail_core::pim_write::Edit::Create(properties))
    }
    fn drive_download(&mut self,account:&str,node:&str)->Result<TaskOutput,NativeClientError> {
        let prefix=self.route(account)?.0.to_owned();
        let (blob,size):(String,i64)=self.db.query_row(
            "SELECT blob_id,size FROM file_nodes WHERE account_id=?1 AND id=?2 AND type='file'",
            params![account,node],|row|Ok((row.get(0)?,row.get(1)?)),
        ).map_err(|_|NativeClientError::Rejected)?;
        let cap=u64::try_from(size).ok().filter(|n|*n>0).unwrap_or(64<<20).min(64<<20);
        let active=self.sessions.get_mut(&prefix).ok_or(NativeClientError::NotSignedIn)?;
        let plan=DownloadPlan::new(account,&blob,ReadUse::DriveFile(cap),&active.write_gate,&active.catalog,
            active.transport.approved_origins()).map_err(blob_error)?;
        let mut stream=active.transport.start_blob_download(&plan).map_err(blob_error)?;
        let mut file=vec![];
        let written=plan.write_to(&active.write_gate,&mut stream.stream,stream.content_length,&mut file)
            .map_err(blob_error)?;
        if size>0&&written!=size as u64 {return Err(NativeClientError::Provider);}
        Ok(TaskOutput::Raw(file))
    }
}
