//! Original Android/iOS host callback broker for the Rust candidate.
 //! This module is native-only. None of these actions or secrets appear
 //! in the renderer ABI or generic original command dispatcher.
use czlmail_core::{legacy_config::CredentialKey,native_auth_client::{Secret,SavedCredential},profile_session::{ProfileError,SystemKeyring}};
use serde::Deserialize;
use serde_json::{Value,json};
use std::{collections::BTreeMap, path::{Component,Path,PathBuf},sync::{
    Mutex,mpsc,atomic::{AtomicU64,Ordering},
},time::Duration};

const MAX_REQUESTS:usize=64;
const MAX_REPLY:usize=1<<20;
const MAX_SECRET:usize=64<<10;
const LOCAL_LIMIT:Duration=Duration::from_secs(20);
const PICKER_LIMIT:Duration=Duration::from_secs(120);
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) enum MobileError { Setup, Busy, Retired, HostMissing, Malformed, Timeout, Refused, App(&'static str) }
impl MobileError{
    pub(crate) fn wire(self)->&'static str {
        match self{
            Self::Setup|Self::HostMissing|Self::Retired=>"2261 native shell not ready",
            Self::Busy=>"2261 native shell busy",Self::Malformed=>"2262 malformed native reply",
            Self::Timeout=>"2261 native shell timed out",Self::Refused=>"2261 native operation was refused",
            Self::App(message)=>message,
        }
    }
}
#[derive(Default)]
pub(crate) struct Environment {home:Option<PathBuf>,cache:Option<PathBuf>,temp:Option<PathBuf>,tz:Option<String>}
pub(crate) struct Paths {pub home:PathBuf,pub cache:PathBuf,pub temp:PathBuf,pub timezone:chrono_tz::Tz}
impl Environment {
    pub(crate) fn set(&mut self,key:&str,value:&str)->Result<(),MobileError>{
        // Original Android ConfigureEnvironment sends four keys. Rust
        // snapshots them instead of modifying process-global state.
        if value.len()>4096||value.contains('\0'){return Err(MobileError::Setup);}
        match key {
            "HOME"=>self.home=Some(path(value)?),
            "XDG_CACHE_HOME"=>self.cache=Some(path(value)?),
            "TMPDIR"=>self.temp=Some(path(value)?),
            "TZ"=>{value.parse::<chrono_tz::Tz>().map_err(|_|MobileError::Setup)?;self.tz=Some(value.to_owned());}
            _=>return Err(MobileError::Setup),
        }
        Ok(())
    }
    pub(crate) fn freeze(self,app_container:&Path)->Result<Paths,MobileError>{
        let real=std::fs::canonicalize(app_container).map_err(|_|MobileError::Setup)?;
        if real.as_path()!=app_container||!real.is_absolute(){return Err(MobileError::Setup);}
        let resolve=|p:Option<PathBuf>|{
            let p=p.ok_or(MobileError::Setup)?;
            let pinned=std::fs::canonicalize(&p).map_err(|_|MobileError::Setup)?;
            if pinned!=p||p==real||!p.starts_with(&real)||!p.is_dir(){return Err(MobileError::Setup);}
            Ok(p)
        };
        Ok(Paths{home:resolve(self.home)?,cache:resolve(self.cache)?,temp:resolve(self.temp)?,
            timezone:self.tz.as_deref().unwrap_or("UTC").parse().map_err(|_|MobileError::Setup)?})
    }
}
fn path(value:&str)->Result<PathBuf,MobileError>{
    let p=PathBuf::from(value);
    if !p.is_absolute()||p.components().any(|c|matches!(c,Component::ParentDir|Component::CurDir)){
        return Err(MobileError::Setup);
    }
    Ok(p)
}
pub(crate) trait NativeCallbacks:Send+Sync{
    /// The real Kotlin/Swift shell is the only implementation at startup.
    /// Handles callbacks on a native non-renderer queue. No logging or
    /// forwarding a secret payload to JS.
    fn host(&self,id:i64,action:&str,payload:&Value)->Result<(),MobileError>;
    fn event(&self,epoch:u64,name:&str,args:&[Value])->Result<(),MobileError>;
}
struct Waiting {generation:u64,result:mpsc::SyncSender<Result<Value,MobileError>>}
struct State {active:Option<u64>,pending:BTreeMap<i64,Waiting>}
pub(crate) struct MobileHost<C> {
    native:C,next:AtomicU64,state:Mutex<State>,
}
impl<C:NativeCallbacks> MobileHost<C>{
    pub(crate) fn new(native:C,generation:u64)->Result<Self,MobileError>{
        if generation==0{return Err(MobileError::Setup);}
        Ok(Self{native,next:AtomicU64::new(0),state:Mutex::new(State{active:Some(generation),pending:BTreeMap::new()})})
    }
    fn request(&self,generation:u64,action:&'static str,payload:&Value,timeout:Duration)->Result<Value,MobileError>{
        let (out,response)=mpsc::sync_channel(1);
        let id=i64::try_from(self.next.fetch_update(Ordering::AcqRel,Ordering::Acquire,|prev|
            prev.checked_add(1).filter(|n|*n<=i64::MAX as u64)
        ).map_err(|_|MobileError::Retired)?+1).map_err(|_|MobileError::Retired)?;
        {
            let mut state=self.state.lock().map_err(|_|MobileError::Retired)?;
            if state.active!=Some(generation){return Err(MobileError::Retired);}
            if state.pending.len()>=MAX_REQUESTS{return Err(MobileError::Busy);}
            state.pending.insert(id,Waiting{generation,result:out});
        }
        let result=self.native.host(id,action,payload).and_then(|()|{
            response.recv_timeout(timeout).map_err(|err|match err{
                mpsc::RecvTimeoutError::Timeout=>MobileError::Timeout,
                mpsc::RecvTimeoutError::Disconnected=>MobileError::Retired,
            })?
        });
        if let Ok(mut state)=self.state.lock(){
            state.pending.remove(&id);
            if state.active!=Some(generation){return Err(MobileError::Retired);}
        }else{return Err(MobileError::Retired);}
        result
    }
    /// Called only from the native C/JNI host response trampoline.
    /// Retired, duplicate and unknown callback IDs never wake another task.
    pub(crate) fn reply(&self,generation:u64,id:i64,input:&[u8]){
        if id<=0{return;}
        let pending=if let Ok(mut state)=self.state.lock(){
            if state.active!=Some(generation)||!state.pending.get(&id).is_some_and(|v|v.generation==generation){return;}
            state.pending.remove(&id)
        }else{return;};
        if let Some(wait)=pending{
            #[derive(Deserialize)]
            struct Reply {result:Option<Value>,error:Option<String>}
            let result=(||{
                if input.len()>MAX_REPLY{return Err(MobileError::Malformed);}
                let reply:Reply=serde_json::from_slice(input).map_err(|_|MobileError::Malformed)?;
                if reply.error.is_some_and(|s|!s.is_empty()){return Err(MobileError::Refused);}
                Ok(reply.result.unwrap_or(Value::Null))
            })();
            let _=wait.result.try_send(result);
        }
    }
    pub(crate) fn retire(&self,generation:u64){
        if let Ok(mut state)=self.state.lock(){
            if state.active==Some(generation){
                state.active=None;
                for (_,pending) in std::mem::take(&mut state.pending){
                    let _=pending.result.try_send(Err(MobileError::Retired));
                }
            }
        }
    }
    pub(crate) fn emit(&self,generation:u64,epoch:u64,name:&'static str,args:&[Value])->Result<(),MobileError>{
        if self.state.lock().map_err(|_|MobileError::Retired)?.active!=Some(generation){return Err(MobileError::Retired);}
        match name{
            "mail:changed"|"pim:changed"|"session:accounts-changed"|"notes:changed"|
            "notes:config-changed"=>self.native.event(epoch,name,args),
            _=>Err(MobileError::Refused),
        }
    }
    pub(crate) fn pick_files(&self,generation:u64,title:&str,filters:&[(String,String)],multiple:bool,directory:bool)
        ->Result<Vec<String>,MobileError>{
        if title.len()>512||title.contains('\0'){return Err(MobileError::Malformed);}
        if filters.len()>24||filters.iter().any(|(name,pattern)|name.len()>256||pattern.len()>1024||
            name.contains('\0')||pattern.contains('\0')){return Err(MobileError::Malformed);}
        let filters=filters.iter().map(|(name,pattern)|json!({"name":name,"pattern":pattern})).collect::<Vec<_>>();
        let reply=self.request(generation,"pickFiles",&json!({"title":title,"filters":filters,"multiple":multiple,
            "directory":directory}),PICKER_LIMIT)?;
        if reply.is_null(){return Ok(Vec::new());}
        let paths:Vec<String>=serde_json::from_value(reply).map_err(|_|MobileError::Malformed)?;
        if paths.len()>200||!multiple&&paths.len()>1||paths.iter().any(|p| p.len()>4096||p.contains('\0')){
            return Err(MobileError::Malformed);
        }
        Ok(paths)
    }
    pub(crate) fn open_web_url(&self,generation:u64,url:&str)->Result<(),MobileError>{
        if url.len()>8192||url.contains(['\0','\r','\n']){return Err(MobileError::Malformed);}
        let parsed=reqwest::Url::parse(url).map_err(|_|MobileError::Malformed)?;
        if !matches!(parsed.scheme(),"https"|"http")||parsed.host_str().is_none()||
            !parsed.username().is_empty()||parsed.password().is_some(){return Err(MobileError::Refused);}
        self.request(generation,"openURL",&json!({"url":url}),LOCAL_LIMIT).map(|_|())
    }
    pub(crate) fn auth_session(&self,generation:u64,url:&str,
        approved:&czlmail_core::native_oauth::ApprovedOrigins)->Result<(),MobileError>{
        approved.endpoint(url).map_err(|_|MobileError::Refused)?;
        self.request(generation,"authSession",&json!({"url":url}),LOCAL_LIMIT).map(|_|())
    }
    pub(crate) fn close_auth_session(&self,generation:u64)->Result<(),MobileError>{
        self.request(generation,"authSessionClose",&json!({}),LOCAL_LIMIT).map(|_|())
    }
    pub(crate) fn secret_get(&self,generation:u64,service:&str,key:&CredentialKey)->Result<Option<Secret>,ProfileError>{
        let mut result=self.secret_request(generation,service,key,"secretGet",None)?;
        let found=result["found"].as_bool().ok_or(ProfileError::Decode)?;
        if !found{
            if let Value::String(s)=std::mem::take(&mut result["value"]){let mut bytes=s.into_bytes();bytes.fill(0);}
            return Ok(None);
        }
        let Value::String(secret)=std::mem::take(&mut result["value"]) else{return Err(ProfileError::Decode);};
        if secret.is_empty(){return Ok(None);}
        if secret.len()>MAX_SECRET{
            let mut bytes=secret.into_bytes();bytes.fill(0);return Err(ProfileError::Decode);
        }
        Secret::from_platform(secret.into_bytes()).map(Some).map_err(|_|ProfileError::Decode)
    }
    pub(crate) fn secret_set(&self,generation:u64,service:&str,key:&CredentialKey,secret:&Secret)->Result<(),ProfileError>{
        let text=std::str::from_utf8(secret.bytes_for_platform()).map_err(|_|ProfileError::Decode)?;
        if text.is_empty()||text.len()>MAX_SECRET{return Err(ProfileError::Credential);}
        self.secret_request(generation,service,key,"secretSet",Some(text)).map(|_|())
    }
    pub(crate) fn secret_remove(&self,generation:u64,service:&str,key:&CredentialKey)->Result<(),ProfileError>{
        self.secret_request(generation,service,key,"secretDelete",None).map(|_|())
    }
    fn secret_request(&self,generation:u64,service:&str,key:&CredentialKey,method:&'static str,
        password:Option<&str>)->Result<Value,ProfileError>{
        let user=match key{CredentialKey::Password(n)|CredentialKey::OAuth(n)=>n};
        if (service!="czlmail"&&!service.strip_prefix("czlmail-").is_some_and(|s|
            !s.is_empty()&&s.len()<=48&&s.bytes().all(|b|b.is_ascii_alphanumeric()||b"-_".contains(&b))))||
            user.contains('\0')||user.len()>4096{return Err(ProfileError::Credential);}
        let mut payload=json!({"service":service,"user":user});
        if let Some(secret)=password{payload["value"]=json!(secret);}
        let result=self.request(generation,method,&payload,LOCAL_LIMIT).map_err(|_|ProfileError::Credential);
        if let Value::String(s)=std::mem::take(&mut payload["value"]){let mut bytes=s.into_bytes();bytes.fill(0);}
        result
    }
}


/// Same old Android host key and Go OAuth JSON body. The authenticated
/// mobile engine can use this adapter without ever serializing a secret
/// into an RPC response; iOS still needs its original Keychain adapter.
pub(crate) struct MobileKeyring<'a,C> {pub host:&'a MobileHost<C>,pub generation:u64}
impl<C:NativeCallbacks> SystemKeyring for MobileKeyring<'_,C>{
    type Secret=SavedCredential;
    fn get(&mut self,service:&str,key:&CredentialKey)->Result<Option<SavedCredential>,ProfileError>{
        let Some(secret)=self.host.secret_get(self.generation,service,key)? else{return Ok(None);};
        match key{
            CredentialKey::Password(_)=>Ok(Some(SavedCredential::Password(secret))),
            CredentialKey::OAuth(_)=>super::platform_keyring::stored_oauth(secret.bytes_for_platform())
                .map(SavedCredential::OAuth).map(Some),
        }
    }
    fn put(&mut self,service:&str,key:&CredentialKey,item:&SavedCredential)->Result<(),ProfileError>{
        match (key,item){
            (CredentialKey::Password(_),SavedCredential::Password(secret))=>
                self.host.secret_set(self.generation,service,key,secret),
            (CredentialKey::OAuth(_),SavedCredential::OAuth(token))=>{
                let packed=super::platform_keyring::encode_token(token)?;
                let secret=Secret::from_platform(packed).map_err(|_|ProfileError::Credential)?;
                self.host.secret_set(self.generation,service,key,&secret)
            }
            _=>Err(ProfileError::Credential),
        }
    }
    fn remove_if_present(&mut self,service:&str,key:&CredentialKey)->Result<(),ProfileError>{
        self.host.secret_remove(self.generation,service,key)
    }
}

pub(crate) struct AndroidVault<C>{host:std::sync::Arc<MobileHost<C>>,generation:u64}
impl<C:NativeCallbacks+'static> AndroidVault<C>{
    pub(crate) fn install(host:std::sync::Arc<MobileHost<C>>,generation:u64)->super::platform_keyring::SessionVault{
        super::platform_keyring::SessionVault::Mobile(std::sync::Arc::new(Self{host,generation}))
    }
}
impl<C:NativeCallbacks> super::platform_keyring::MobileVault for AndroidVault<C>{
    fn get(&self,service:&str,key:&CredentialKey)->Result<Option<SavedCredential>,ProfileError>{
        let mut borrowed=MobileKeyring{host:&self.host,generation:self.generation};
        borrowed.get(service,key)
    }
    fn write_password(&self,service:&str,key:&CredentialKey,secret:&Secret)->Result<(),ProfileError>{
        self.host.secret_set(self.generation,service,key,secret)
    }
    fn write_token(&self,service:&str,key:&CredentialKey,token:&czlmail_core::native_auth_client::OAuthToken)->Result<(),ProfileError>{
        let packed=super::platform_keyring::encode_token(token)?;
        let bytes=Secret::from_platform(packed).map_err(|_|ProfileError::Credential)?;
        self.host.secret_set(self.generation,service,key,&bytes)
    }
    fn remove(&self,service:&str,key:&CredentialKey)->Result<(),ProfileError>{
        self.host.secret_remove(self.generation,service,key)
    }
}


#[cfg(target_os="android")]
pub(crate) struct AndroidProfile{
    pub(super) root:PathBuf,
    pub(super) lease:std::sync::Arc<std::sync::atomic::AtomicBool>,
    timezone:chrono_tz::Tz,
}
#[cfg(target_os="android")]
impl AndroidProfile {
    /// Only a separately verified native launcher can attest that this is
    /// the unique Rust package owner (no concurrent Go core process).
    /// Proof cannot be constructed from original web arguments or env keys.
    pub(crate) fn original_candidate(
        paths:&Paths,namespace:&czlmail_core::profile_session::ProfileNamespace,
        lease:std::sync::Arc<std::sync::atomic::AtomicBool>,package_owner:&dyn AndroidPackageEvidence,
    )->Result<Self,MobileError>{
        if !lease.load(Ordering::Acquire)||!package_owner.only_candidate_core(){return Err(MobileError::Setup);}
        let initial=paths.home.join(".config").join(namespace.directory_name());
        let root=std::fs::canonicalize(&initial).map_err(|_|MobileError::Setup)?;
        if root!=initial||!root.starts_with(&paths.home)||!root.is_dir(){
            return Err(MobileError::Setup);
        }
        Ok(Self{root,lease,timezone:paths.timezone})
    }
}
#[cfg(target_os="android")]
pub(crate) trait AndroidPackageEvidence:Send+Sync {
    fn only_candidate_core(&self)->bool;
}
#[cfg(target_os="android")]
pub(crate) struct AndroidOwner<C:NativeCallbacks+'static>{
    worker:super::native_mail_worker::NativeMailWorker,
    host:std::sync::Arc<MobileHost<C>>,generation:u64,
    package:std::sync::Arc<std::sync::atomic::AtomicBool>,
}
#[cfg(target_os="android")]
impl<C:NativeCallbacks+'static> AndroidOwner<C>{
    pub(crate) fn launch(
        profile:AndroidProfile,namespace:czlmail_core::profile_session::ProfileNamespace,
        host:std::sync::Arc<MobileHost<C>>,generation:u64,
        origins:czlmail_core::native_oauth::ApprovedOrigins,pins:super::platform_http::PinnedHosts,
    )->Result<Self,MobileError>{
        super::native_calendar_clock::set_mobile_zone(profile.timezone).map_err(|_|MobileError::Setup)?;
        let package=profile.lease.clone();
        let root=profile.root.clone();
        let vault=AndroidVault::install(host.clone(),generation);
        let handler=std::sync::Arc::new(AndroidAuthorization{host:host.clone(),generation});
        let worker=super::native_mail_worker::NativeMailWorker::start_with_browser(
            namespace,root,origins,pins,super::legacy_owner::ProfileUse::InstalledAndroid(profile),vault,Some(handler),
        ).map_err(|_|MobileError::Setup)?;
        worker.post(super::native_mail_worker::Task::RestoreSaved).map_err(|_|MobileError::Setup)?;
        Ok(Self{worker,host,generation,package})
    }
    /// Native owner supplies independently observed main-frame proof for
    /// the original app (not a Capacitor URL argument) before any IPC.
    pub(crate) fn call_original(
        &self,frame:&dyn AndroidDocumentEvidence,method:&str,args:&[u8]
    )->Result<Vec<u8>,MobileError>{
        if !self.package.load(Ordering::Acquire){return Err(MobileError::Retired);}
        let document=frame.original_document_lease().ok_or(MobileError::Refused)?;
        if !document.load(Ordering::Acquire){return Err(MobileError::Refused);}
        if method=="BrowserOpenURL"{
            let target:[String;1]=serde_json::from_slice(args).map_err(|_|MobileError::Malformed)?;
            self.host.open_web_url(self.generation,&target[0])?;
            return Ok(b"null".to_vec());
        }
        if method=="Environment"{
            if args!=b"[]"{return Err(MobileError::Malformed);}
            let arch=match std::env::consts::ARCH {"aarch64"=>"arm64","arm"=>"arm","x86_64"=>"amd64",other=>other};
            return serde_json::to_vec(&json!({"buildType":"production","platform":"android","arch":arch}))
                .map_err(|_|MobileError::Malformed);
        }
        let parsed=super::original_abi::OriginalCommand::parse(method,args).map_err(|_|MobileError::Malformed)?;
        let value=parsed.dispatch(&self.worker,document.clone()).map_err(|e|match e {
            super::original_abi::BridgeError::Note(error)=>MobileError::App(error.wire()),
            super::original_abi::BridgeError::Original(message)=>MobileError::App(message),
            super::original_abi::BridgeError::WriteUnconfirmed=>MobileError::App("服务器未确认，请勿重复提交"),
            super::original_abi::BridgeError::NoTrashMailbox=>MobileError::App("account has no trash mailbox"),
            _=>MobileError::Refused,
        })?;
        if !document.load(Ordering::Acquire)||!self.package.load(Ordering::Acquire){return Err(MobileError::Retired);}
        serde_json::to_vec(&value).map_err(|_|MobileError::Malformed)
    }
    pub(crate) fn resume(&self)->Result<(),MobileError>{
        if !self.package.load(Ordering::Acquire){return Err(MobileError::Retired);}
        self.worker.post(super::native_mail_worker::Task::MobileResume).map_err(|_|MobileError::Busy)?;
        Ok(())
    }
    pub(crate) fn deliver_events(&self,frame:&dyn AndroidDocumentEvidence)->Result<(),MobileError>{
        use super::native_mail_worker::{Task,TaskOutput};
        let lease=frame.original_document_lease().ok_or(MobileError::Refused)?;
        if !lease.load(Ordering::Acquire)||!self.package.load(Ordering::Acquire){return Err(MobileError::Retired);}
        let TaskOutput::Events(events)=self.worker.post_document(Task::Events,lease.clone()).map_err(|_|MobileError::Busy)?
            else{return Err(MobileError::Malformed);};
        for event in events.into_iter().filter_map(super::original_abi::event){
            if !lease.load(Ordering::Acquire)||!self.package.load(Ordering::Acquire){return Err(MobileError::Retired);}
            let name=match event["name"].as_str(){
                Some("mail:changed")=>"mail:changed",
                Some("pim:changed")=>"pim:changed",
                Some("session:accounts-changed")=>"session:accounts-changed",
                Some("notes:changed")=>"notes:changed",
                _=>continue,
            };
            let args=event["args"].as_array().ok_or(MobileError::Malformed)?;
            self.host.emit(self.generation,frame.original_document_epoch(),name,args)?;
        }
        Ok(())
    }
    pub(crate) fn retire(self){
        self.package.store(false,Ordering::Release);
        self.host.retire(self.generation);
        let _=self.worker.stop();
    }
}
#[cfg(target_os="android")]
pub(crate) trait AndroidDocumentEvidence {
    fn original_document_epoch(&self)->u64;
    fn original_document_lease(&self)->Option<std::sync::Arc<std::sync::atomic::AtomicBool>>;
}

#[cfg(target_os="ios")]
pub(crate) struct IosVault;
#[cfg(target_os="ios")]
impl IosVault {
    pub(crate) fn install()->super::platform_keyring::SessionVault{
        super::platform_keyring::SessionVault::Mobile(std::sync::Arc::new(Self))
    }
    fn key(key:&CredentialKey)->&str{
        match key{CredentialKey::Password(n)|CredentialKey::OAuth(n)=>n}
    }
    fn put(service:&str,account:&str,input:&[u8])->Result<(),ProfileError>{
        use security_framework::{access_control::{ProtectionMode,SecAccessControl},passwords::*};
        if input.is_empty()||input.len()>MAX_SECRET{return Err(ProfileError::Credential);}
        match get_generic_password(service,account){
            Ok(mut found)=>{
                found.fill(0);
                // The update path changes only bytes, preserving the
                // original Go Keychain item's protection attributes.
                set_generic_password(service,account,input)
            }
            Err(error) if error.code()==-25300=>{
                let mut query=PasswordOptions::new_generic_password(service,account);
                let same_device=SecAccessControl::create_with_protection(
                    Some(ProtectionMode::AccessibleAfterFirstUnlockThisDeviceOnly),0
                ).map_err(|_|ProfileError::Credential)?;
                query.set_access_control(same_device);
                set_generic_password_options(input,query)
            }
            Err(_)=>return Err(ProfileError::Credential),
        }.map_err(|_|ProfileError::Credential)
    }
}
#[cfg(target_os="ios")]
impl super::platform_keyring::MobileVault for IosVault {
    fn get(&self,service:&str,key:&CredentialKey)->Result<Option<SavedCredential>,ProfileError>{
        let mut record=match security_framework::passwords::get_generic_password(service,Self::key(key)){
            Ok(record)=>record,
            Err(error) if error.code()==-25300=>return Ok(None),
            Err(_)=>return Err(ProfileError::Credential),
        };
        if record.len()>MAX_SECRET {record.fill(0);return Err(ProfileError::Decode);}
        match key {
            CredentialKey::Password(_)=>Secret::from_platform(record).map(SavedCredential::Password).map(Some)
                .map_err(|_|ProfileError::Decode),
            CredentialKey::OAuth(_)=>{
                let token=super::platform_keyring::stored_oauth(&record).map(SavedCredential::OAuth).map(Some);
                record.fill(0);token
            }
        }
    }
    fn write_password(&self,service:&str,key:&CredentialKey,secret:&Secret)->Result<(),ProfileError>{
        Self::put(service,Self::key(key),secret.bytes_for_platform())
    }
    fn write_token(&self,service:&str,key:&CredentialKey,token:&czlmail_core::native_auth_client::OAuthToken)->Result<(),ProfileError>{
        let mut data=super::platform_keyring::encode_token(token)?;
        let result=Self::put(service,Self::key(key),&data);
        data.fill(0);result
    }
    fn remove(&self,service:&str,key:&CredentialKey)->Result<(),ProfileError>{
        match security_framework::passwords::delete_generic_password(service,Self::key(key)){
            Ok(())=>Ok(()),
            Err(error) if error.code()==-25300=>Ok(()),
            Err(_)=>Err(ProfileError::Credential),
        }
    }
}

#[cfg(target_os="android")]
struct AndroidDocument {
    epoch:u64,
    digest:[u8;32],
    lease:std::sync::Arc<std::sync::atomic::AtomicBool>,
}
#[cfg(target_os="android")]
impl AndroidDocumentEvidence for AndroidDocument {
    fn original_document_epoch(&self)->u64{self.epoch}
    fn original_document_lease(&self)->Option<std::sync::Arc<std::sync::atomic::AtomicBool>>{
        self.lease.load(Ordering::Acquire).then(||self.lease.clone())
    }
}
#[cfg(target_os="android")]
#[derive(Default)]
pub(crate) struct AndroidDocuments(Mutex<(u64,Option<AndroidDocument>)>);
#[cfg(target_os="android")]
impl AndroidDocuments {
    /// Called by the trusted Java package transport before loading its
    /// audited main document, never from a Capacitor renderer bridge.
    pub(crate) fn bind(&self,epoch:u64,nonce:&[u8])->Result<(),MobileError>{
        use sha2::{Digest,Sha256};
        if epoch==0||nonce.len()!=32{return Err(MobileError::Malformed);}
        let mut docs=self.0.lock().map_err(|_|MobileError::Retired)?;
        if epoch<=docs.0{return Err(MobileError::Retired);}
        if let Some(old)=docs.1.take(){old.lease.store(false,Ordering::Release);}
        docs.0=epoch;
        docs.1=Some(AndroidDocument{epoch,digest:Sha256::digest(nonce).into(),
            lease:std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true))});
        Ok(())
    }
    pub(crate) fn revoke(&self,epoch:u64){
        if let Ok(mut all)=self.0.lock(){
            if all.1.as_ref().is_some_and(|doc|doc.epoch==epoch){
                if let Some(doc)=all.1.take(){doc.lease.store(false,Ordering::Release);}
            }
        }
    }
    pub(crate) fn proven(&self,epoch:u64,nonce:&[u8])->Option<impl AndroidDocumentEvidence+use<>>{
        use sha2::{Digest,Sha256};
        use subtle::ConstantTimeEq;
        if nonce.len()!=32{return None;}
        let docs=self.0.lock().ok()?;
        let doc=docs.1.as_ref().filter(|doc|doc.epoch==epoch&&doc.lease.load(Ordering::Acquire))?;
        let digest:[u8;32]=Sha256::digest(nonce).into();
        if !bool::from(doc.digest.ct_eq(&digest)){return None;}
        Some(AndroidDocument{epoch,digest,lease:doc.lease.clone()})
    }
}

#[cfg(target_os="ios")]
pub(crate) struct IosProfile {
    pub(super) root:PathBuf,
    pub(super) lease:std::sync::Arc<std::sync::atomic::AtomicBool>,
}
#[cfg(target_os="ios")]
impl IosProfile {
    /// Must only come from the signed native candidate shell (same app UID
    /// and a confirmed Rust-only process). There is no renderer constructor.
    pub(crate) fn original_candidate(
        namespace:&czlmail_core::profile_session::ProfileNamespace,
        lease:std::sync::Arc<std::sync::atomic::AtomicBool>,
    )->Result<Self,MobileError>{
        if !lease.load(Ordering::Acquire){return Err(MobileError::Setup);}
        let home=std::env::var_os("HOME").map(PathBuf::from).ok_or(MobileError::Setup)?;
        let home=std::fs::canonicalize(home).map_err(|_|MobileError::Setup)?;
        if !home.is_absolute(){return Err(MobileError::Setup);}
        let expected=home.join("Library").join("Application Support").join(namespace.directory_name());
        let root=std::fs::canonicalize(&expected).map_err(|_|MobileError::Setup)?;
        if root!=expected||!root.starts_with(home)||!root.is_dir(){return Err(MobileError::Setup);}
        Ok(Self{root,lease})
    }
}

#[cfg(target_os="android")]
struct AndroidAuthorization<C:NativeCallbacks>{host:std::sync::Arc<MobileHost<C>>,generation:u64}
#[cfg(target_os="android")]
impl<C:NativeCallbacks> super::platform_http::NativeAuthorizationBrowser for AndroidAuthorization<C>{
    fn open(&self,url:&str,allowed:&czlmail_core::native_oauth::ApprovedOrigins)
        ->Result<(),super::native_login_flow::LoginError>{
        self.host.auth_session(self.generation,url,allowed).map_err(|_|super::native_login_flow::LoginError::Browser)
    }
    fn close(&self){let _=self.host.close_auth_session(self.generation);}
}
