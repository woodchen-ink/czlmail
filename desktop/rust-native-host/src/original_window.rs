//! Original desktop application binding, closed unless platform-proven
//! top-frame identity, immutable assets and a current one-document lease
//! all agree. No untrusted renderer can construct NativeFrame.
use crate::{native_mail_worker::{NativeMailWorker,Task},original_abi::{BridgeError,OriginalCommand},
    original_assets::{AssetIndex,AssetReply}};
use base64::{Engine,engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
use sha2::{Digest,Sha256};
use std::sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}};
use subtle::ConstantTimeEq;

const BOOT:&str=include_str!("original_wails_init.js");
#[cfg(all(target_os="windows",feature="windows-candidate-ffi"))]
const WINDOWS_BOOT:&str=include_str!("original_windows_init.js");
#[cfg(any(target_os="macos",target_os="ios"))]
const APPLE_BOOT:&str=include_str!("original_apple_init.js");
const WINDOW:&str="czlmail-original";

/// Produced by the native WebView owner, never deserialized from JSON.
/// Platform-specific callers must independently identify the script message
/// source frame and document, not use the top-level window URL for a child.
pub(crate) struct NativeFrame<'a> {
    pub window:&'a str,pub url:&'a str,pub native_window:u64,pub document:u64,
    pub is_main_frame:bool,pub export:[u8;32],
}
#[derive(Clone)]
struct Active {
    window:u64,document:u64,token_hash:[u8;32],asset_hash:[u8;32],online:Arc<AtomicBool>,
}
impl Active {
    fn same_frame(&self,frame:&NativeFrame<'_>)->bool {
        frame.is_main_frame&&frame.window==WINDOW&&frame.native_window==self.window&&
            frame.document==self.document&&frame.export==self.asset_hash
    }
    fn same_grant(&self,other:&Self)->bool {
        self.online.load(Ordering::Acquire)&&self.window==other.window&&self.document==other.document&&
            bool::from(self.token_hash.ct_eq(&other.token_hash))
    }
}
pub(crate) struct OriginalWindow {
    assets:AssetIndex,owner:NativeMailWorker,active:Mutex<Option<Active>>,
}
impl OriginalWindow {
    /// Validated asset embed, OS profile/IPC host and approved provider
    /// setup construct this candidate. There is no ambient default from
    /// application args or user config path.
    pub fn new(assets:AssetIndex,owner:NativeMailWorker)->Self {
        Self {assets,owner,active:Mutex::new(None)}
    }
    pub fn static_asset(&self,url:&str)->Result<AssetReply,BridgeError> {
        self.assets.get(url).map_err(|_|BridgeError::Frame)
    }
    pub fn document_started(&self,window:u64) {
        if let Ok(mut current)=self.active.lock() && current.as_ref().is_some_and(|f|f.window==window){
            if let Some(retired)=current.take(){retired.online.store(false,Ordering::Release);}
        }
    }
    pub fn window_closed(&self,window:u64) {self.document_started(window);}
    /// The platform injects this only into the source-proven main world of
    /// the audited original artifact. It contains a short-lived bridge
    /// grant, never login credentials or user data.
    pub fn document_ready(&self,frame:NativeFrame<'_>)->Result<String,BridgeError> {
        self.prepare_script(frame,BOOT)
    }
    #[cfg(any(target_os="macos",target_os="ios"))]
    pub(crate) fn apple_document_ready(&self,frame:NativeFrame<'_>)->Result<String,BridgeError> {
        self.prepare_script(frame,APPLE_BOOT)
    }
    #[cfg(all(target_os="windows",feature="windows-candidate-ffi"))]
    pub(crate) fn windows_document_ready(&self,frame:NativeFrame<'_>)->Result<String,BridgeError> {
        self.prepare_script(frame,WINDOWS_BOOT)
    }
    fn prepare_script(&self,frame:NativeFrame<'_>,script:&str)->Result<String,BridgeError> {
        if !frame.is_main_frame||frame.window!=WINDOW||frame.native_window==0||frame.document==0||
            self.assets.digest()!=&frame.export {return Err(BridgeError::Frame);}
        self.assets.main_document(frame.url).map_err(|_|BridgeError::Frame)?;
        let mut bytes=[0u8;32];
        getrandom::fill(&mut bytes).map_err(|_|BridgeError::Unavailable)?;
        let token=URL_SAFE_NO_PAD.encode(bytes);
        bytes.fill(0);
        let token_hash=Sha256::digest(token.as_bytes()).into();
        let mut grant=self.active.lock().map_err(|_|BridgeError::Unavailable)?;
        if grant.as_ref().is_some_and(|old|old.window==frame.native_window&&old.document==frame.document) {
            return Err(BridgeError::Lease);
        }
        if let Some(retired)=grant.take() {retired.online.store(false,Ordering::Release);}
        *grant=Some(Active {window:frame.native_window,document:frame.document,token_hash,
            asset_hash:frame.export,online:Arc::new(AtomicBool::new(true))});
        // The URL-safe generated nonce contains only the base64url alphabet
        // and cannot open a second JavaScript literal or DOM sink.
        Ok(script.replace("__CZL_ORIGINAL_LEASE__", &token))
    }
    #[cfg(all(target_os="windows",feature="windows-candidate-ffi"))]
    pub(crate) fn matches_native_document(&self,frame:&NativeFrame<'_>,token:&str)->bool{
        if token.len()!=43||self.assets.main_document(frame.url).is_err(){return false;}
        let Ok(state)=self.active.lock() else{return false;};
        let Some(active)=state.as_ref().filter(|f|f.same_frame(frame)&&f.online.load(Ordering::Acquire))
            else{return false;};
        let digest:[u8;32]=Sha256::digest(token.as_bytes()).into();
        bool::from(active.token_hash.ct_eq(&digest))
    }
    pub fn receive(
        &self,frame:NativeFrame<'_>,token:&str,method:&str,arguments:&[u8],
    )->Result<Value,BridgeError> {
        if token.len()!=43 || arguments.len()>crate::original_abi::request_limit(method) {return Err(BridgeError::Oversize);}
        self.assets.main_document(frame.url).map_err(|_|BridgeError::Frame)?;
        let grant={
            let current=self.active.lock().map_err(|_|BridgeError::Unavailable)?;
            let active=current.as_ref().filter(|active|active.same_frame(&frame)).ok_or(BridgeError::Frame)?;
            let digest:[u8;32]=Sha256::digest(token.as_bytes()).into();
            if !bool::from(active.token_hash.ct_eq(&digest)){return Err(BridgeError::Lease);}
            active.clone()
        };
        let command=if method=="__original_events" {
            if arguments!=b"[]" {return Err(BridgeError::Args);}
            OriginalCommand::events()
        } else {OriginalCommand::parse(method,arguments)?};
        // Queued work from a document discarded before worker admission is
        // denied; an already admitted mutation may have reached the provider.
        let result=command.dispatch(&self.owner,Arc::clone(&grant.online))?;
        let still=self.active.lock().map_err(|_|BridgeError::Unavailable)?.as_ref()
            .is_some_and(|active|active.same_grant(&grant)&&active.same_frame(&frame));
        if !still {return Err(BridgeError::Lease);}
        Ok(result)
    }
    pub fn restore_saved_sessions(&self)->Result<(),BridgeError> {
        // Native startup owner call; not a renderer method. Each saved
        // session still requires its own origin/pin and keyring validation.
        self.owner.post(Task::RestoreSaved).map(|_|()).map_err(|_|BridgeError::Owner)
    }
    pub fn shutdown(self)->Result<(),BridgeError> {
        self.owner.stop().map_err(|_|BridgeError::Owner)
    }
}
