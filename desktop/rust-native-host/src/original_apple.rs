//! Apple native WebKit window owner. The Cocoa adapter observes real
//! WKScriptMessage sender frames; this second boundary binds those
//! observations to Rust's immutable app digest and worker document grant.
use crate::{
    legacy_owner::ProfileUse,native_mail_worker::NativeMailWorker,
    original_abi::BridgeError,original_assets::{AssetIndex,AssetReply,BakedPin,EmbeddedAsset,NATIVE_ORIGIN},
    original_window::{NativeFrame,OriginalWindow},
    platform_http::PinnedHosts,platform_keyring::SessionVault,
};
use czlmail_core::{native_oauth::ApprovedOrigins,profile_session::ProfileNamespace};
use std::{path::PathBuf,sync::Mutex};

pub(crate) struct AppleOriginalOwner {
    app:OriginalWindow,
    audit:[u8;32],
    native_window:u64,
    epoch:Mutex<(u64,bool)>,
}
impl AppleOriginalOwner {
    pub(crate) fn launch(
        pin:BakedPin,files:&'static [EmbeddedAsset],namespace:ProfileNamespace,
        root:PathBuf,profile:ProfileUse,allowed:ApprovedOrigins,pins:PinnedHosts,
        vault:SessionVault,native_window:u64,
    )->Result<Self,BridgeError>{
        if native_window==0{return Err(BridgeError::Frame);}
        let assets=AssetIndex::from_baked(pin,files).map_err(|_|BridgeError::Frame)?;
        let audit=*assets.digest();
        let installed=!matches!(&profile,ProfileUse::MigratedPrivateCopy(_));
        let worker=NativeMailWorker::start_owned(namespace,root,allowed,pins,profile,vault)
            .map_err(|_|BridgeError::Owner)?;
        let app=OriginalWindow::new(assets,worker);
        if installed{app.restore_saved_sessions()?;}
        Ok(Self{app,audit,native_window,epoch:Mutex::new((0,false))})
    }
    pub(crate) fn asset(&self,url:&str)->Result<AssetReply,BridgeError>{self.app.static_asset(url)}
    fn frame(&self,epoch:u64,observed:[u8;32])->NativeFrame<'static>{
        NativeFrame{window:"czlmail-original",url:"czl-original://app/index.html",native_window:self.native_window,
            document:epoch,is_main_frame:true,export:observed}
    }
    pub(crate) fn ready(&self,epoch:u64,observed:[u8;32])->Result<String,BridgeError>{
        if epoch==0||observed!=self.audit{return Err(BridgeError::Frame);}
        let mut current=self.epoch.lock().map_err(|_|BridgeError::Unavailable)?;
        if epoch<=current.0{return Err(BridgeError::Lease);}
        self.app.document_started(self.native_window);
        *current=(epoch,false);
        let script=self.app.apple_document_ready(self.frame(epoch,observed))?;
        current.1=true;Ok(script)
    }
    pub(crate) fn revoke(&self,epoch:u64){
        if let Ok(mut state)=self.epoch.lock(){
            if state.0==epoch&&state.1{
                state.1=false;self.app.document_started(self.native_window);
            }
        }
    }
    pub(crate) fn from_native_wk_frame(
        &self,epoch:u64,observed:[u8;32],origin:&str,request:&str,is_main_frame:bool,
        token:&str,method:&str,arguments:&[u8],
    )->Result<Vec<u8>,BridgeError>{
        if !is_main_frame||origin!=NATIVE_ORIGIN||!matches!(request,"czl-original://app/"|"czl-original://app/index.html")||
            observed!=self.audit{return Err(BridgeError::Frame);}
        if *self.epoch.lock().map_err(|_|BridgeError::Lease)?!=(epoch,true) {return Err(BridgeError::Lease);}
        // Actual WebKit sender evidence is gathered by the signed native
        // adapter, never by parsing frame fields from a JS payload.
        let response=self.app.receive(self.frame(epoch,observed),token,method,arguments)?;
        if *self.epoch.lock().map_err(|_|BridgeError::Lease)?!=(epoch,true) {return Err(BridgeError::Lease);}
        serde_json::to_vec(&response).map_err(|_|BridgeError::Unavailable)
    }
}

