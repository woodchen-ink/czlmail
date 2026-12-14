//! Explicit Windows candidate bridge. The trusted WebView2 COM adapter
//! calls this only for the native top-level WebMessageReceived event.
//! No legacy-default window or installed Rust profile is activated by
//! linking this source without a signed candidate launcher and baked pin.
use crate::{
    legacy_owner::ProfileUse,native_mail_worker::NativeMailWorker,native_profile::CachePolicy,
    original_abi::{BridgeError,request_limit},original_assets::{AssetIndex,AssetReply,EmbeddedAsset,BakedPin},
    original_window::{NativeFrame,OriginalWindow},platform_http::PinnedHosts,
};
use czlmail_core::{native_oauth::{ApprovedOrigins,Origin},profile_session::ProfileNamespace};
use serde::Deserialize;
use serde_json::{Value,json};
use std::{ffi::c_void,net::SocketAddr,path::PathBuf,ptr::{self,NonNull},slice,sync::{Arc,Mutex}};

const DOCUMENT:&str="https://czl-original.localhost/index.html";
const PACKET:usize=(36<<20)+4096;
mod baked {
    // Missing by default. The package uses the original immutable export
    // module from the preapproved audited source/digest only.
    include!(env!("CZL_ORIGINAL_WINDOWS_EMBEDDED_RS"));
}
#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
struct Boot {
    candidate_only:bool,application_id:String,profile:String,native_window:u64,
    audit:String,providers:Vec<Provider>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider {origin:String,addresses:Vec<SocketAddr>}
#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
struct Packet {
    czl_original:bool,nonce:String,id:String,method:String,args:String,
}
#[derive(Clone,Copy)]
struct Document{epoch:u64,committed:bool,live:bool}
struct Runtime {
    app:OriginalWindow,
    digest:[u8;32],window:u64,
    doc:Mutex<Document>,
}
static RUNTIME:Mutex<Option<Arc<Runtime>>>=Mutex::new(None);
fn runtime()->Result<Arc<Runtime>,BridgeError>{
    RUNTIME.lock().map_err(|_|BridgeError::Owner)?.as_ref().cloned().ok_or(BridgeError::Owner)
}
impl Runtime {
    fn frame(&self,epoch:u64)->NativeFrame<'static>{
        NativeFrame {window:"czlmail-original",url:DOCUMENT,native_window:self.window,
            document:epoch,is_main_frame:true,export:self.digest}
    }
    fn ready(&self,epoch:u64)->Result<Vec<u8>,BridgeError>{
        let mut doc=self.doc.lock().map_err(|_|BridgeError::Lease)?;
        if epoch<=doc.epoch{return Err(BridgeError::Lease);}
        self.app.document_started(self.window);
        *doc=Document{epoch,committed:false,live:false};
        let source=self.app.windows_document_ready(self.frame(epoch))?;
        doc.live=true;
        Ok(source.into_bytes())
    }
    fn commit(&self,epoch:u64)->Result<(),BridgeError>{
        let mut doc=self.doc.lock().map_err(|_|BridgeError::Lease)?;
        if !doc.live||doc.epoch!=epoch{return Err(BridgeError::Lease);}
        doc.committed=true;Ok(())
    }
    fn revoke(&self,epoch:u64) {
        if let Ok(mut doc)=self.doc.lock(){
            if epoch==doc.epoch&&doc.live{
                doc.live=false;
                self.app.document_started(self.window);
            }
        }
    }
    fn dispatch(&self,epoch:u64,source:&str,raw:&[u8])->Result<Vec<u8>,BridgeError>{
        if !matches!(source,DOCUMENT|"https://czl-original.localhost/") {return Err(BridgeError::Frame);}
        let packet:Packet=serde_json::from_slice(raw).map_err(|_|BridgeError::Args)?;
        if !packet.czl_original||packet.id.is_empty()||packet.id.len()>16||!packet.id.bytes().all(|b|b.is_ascii_digit())||
            packet.method.len()>80||packet.args.len()>request_limit(&packet.method)||packet.nonce.len()!=43 {
            return Err(BridgeError::Args);
        }
        let doc=*self.doc.lock().map_err(|_|BridgeError::Lease)?;
        if !doc.live||doc.epoch!=epoch{return Err(BridgeError::Lease);}
        let frame=self.frame(epoch);
        let result=if !doc.committed{
            if !self.app.matches_native_document(&frame,&packet.nonce){return Err(BridgeError::Lease);}
            json!({"czlOriginal":true,"id":packet.id,"loading":true})
        }else if packet.method=="Environment"{
            if packet.args!="[]"||!self.app.matches_native_document(&frame,&packet.nonce){return Err(BridgeError::Lease);}
            let arch=match std::env::consts::ARCH{"x86_64"=>"amd64","aarch64"=>"arm64",other=>other};
            json!({"czlOriginal":true,"id":packet.id,"result":{"buildType":"production","platform":"windows","arch":arch}})
        }else{
            let output=self.app.receive(frame,&packet.nonce,&packet.method,packet.args.as_bytes());
            match output{
                Ok(value)=>json!({"czlOriginal":true,"id":packet.id,"result":value}),
                Err(BridgeError::WriteUnconfirmed)=>json!({"czlOriginal":true,"id":packet.id,"error":"服务器未确认，请勿重复提交"}),
                Err(BridgeError::Note(error))=>json!({"czlOriginal":true,"id":packet.id,"error":error.wire()}),
                Err(BridgeError::Original(message))=>json!({"czlOriginal":true,"id":packet.id,"error":message}),
                Err(BridgeError::NoTrashMailbox)=>json!({"czlOriginal":true,"id":packet.id,"error":"account has no trash mailbox"}),
                _=>json!({"czlOriginal":true,"id":packet.id,"error":"native operation refused"}),
            }
        };
        let after=*self.doc.lock().map_err(|_|BridgeError::Lease)?;
        if !after.live||after.epoch!=epoch {return Err(BridgeError::Lease);}
        serde_json::to_vec(&result).map_err(|_|BridgeError::Unavailable)
    }
}
fn startup(bytes:&[u8])->Result<(),BridgeError>{
    let cfg:Boot=serde_json::from_slice(bytes).map_err(|_|BridgeError::Args)?;
    if !cfg.candidate_only||cfg.application_id!="net.czl.mail"||cfg.native_window==0||cfg.providers.len()>16{
        return Err(BridgeError::Owner);
    }
    let pin:BakedPin=baked::PIN;
    let files:&'static [EmbeddedAsset]=baked::FILES;
    if cfg.audit!=pin.manifest_sha256.iter().map(|x|format!("{x:02x}")).collect::<String>(){
        return Err(BridgeError::Frame);
    }
    let approved=cfg.providers.iter().map(|provider|Origin::normalize(&provider.origin).map_err(|_|BridgeError::Args))
        .collect::<Result<Vec<_>,_>>()?;
    let allowed=ApprovedOrigins::from_verified_owner_choices(approved);
    let pins=PinnedHosts::approved(cfg.providers.into_iter().map(|p|(p.origin,p.addresses)).collect(),&allowed)
        .map_err(|_|BridgeError::Owner)?;
    let ns=ProfileNamespace::new(None).map_err(|_|BridgeError::Owner)?;
    let assets=AssetIndex::from_baked(pin,files).map_err(|_|BridgeError::Frame)?;
    let digest=*assets.digest();
    let mut state=RUNTIME.lock().map_err(|_|BridgeError::Owner)?;
    if state.is_some(){return Err(BridgeError::Owner);}
    let worker=NativeMailWorker::start(ns,PathBuf::from(cfg.profile),allowed,pins,
        ProfileUse::InstalledProfile(CachePolicy::ExistingV15)).map_err(|_|BridgeError::Owner)?;
    let app=OriginalWindow::new(assets,worker);
    app.restore_saved_sessions()?;
    *state=Some(Arc::new(Runtime{app,digest,window:cfg.native_window,doc:Mutex::new(
        Document{epoch:0,committed:false,live:false})}));
    Ok(())
}
pub(super) fn asset(url:&str)->Result<AssetReply,BridgeError>{runtime()?.app.static_asset(url)}

fn guarded<T>(fallback:T,f:impl FnOnce()->T)->T{
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
}
unsafe fn buffer<'a>(data:*const u8,len:usize,limit:usize)->Result<&'a [u8],BridgeError>{
    if len>limit||len>isize::MAX as usize{return Err(BridgeError::Oversize);}
    if len==0{return Ok(&[]);}
    let data=NonNull::new(data.cast_mut()).ok_or(BridgeError::Args)?;
    // SAFETY: the trusted native C++ owner supplies a live buffer and arena
    // length for the duration of this synchronous call, never a web pointer.
    Ok(unsafe{slice::from_raw_parts(data.as_ptr(),len)})
}
#[repr(C)]
pub struct Blob{pub data:*mut u8,pub len:usize,pub error:i32}
impl Blob{
    const FAILED:Self=Self{data:ptr::null_mut(),len:0,error:1};
    fn send(bytes:Result<Vec<u8>,BridgeError>)->Self{
        let Ok(bytes)=bytes else{return Self::FAILED;};
        if bytes.is_empty()||bytes.len()>PACKET{return Self::FAILED;}
        // SAFETY: ownership transfers to native candidate; all bytes are
        // initialized, and release uses the matching Rust-side C allocator.
        let data=unsafe{libc::malloc(bytes.len()).cast::<u8>()};
        if data.is_null(){return Self::FAILED;}
        unsafe{ptr::copy_nonoverlapping(bytes.as_ptr(),data,bytes.len());}
        Self{data,len:bytes.len(),error:0}
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlWinOriginalStart(config:*const u8,len:usize)->i32{
    guarded(0,||unsafe{buffer(config,len,256<<10)}.and_then(startup).map_or(0,|()|1))
}
#[unsafe(no_mangle)]
pub extern "C" fn CzlWinOriginalPrepare(epoch:u64)->Blob{
    guarded(Blob::FAILED,||Blob::send(runtime().and_then(|r|r.ready(epoch))))
}
#[unsafe(no_mangle)]
pub extern "C" fn CzlWinOriginalCommit(epoch:u64)->i32{
    guarded(0,||runtime().and_then(|r|r.commit(epoch)).map_or(0,|()|1))
}
#[unsafe(no_mangle)]
pub extern "C" fn CzlWinOriginalRevoke(epoch:u64){
    guarded((),||if let Ok(r)=runtime(){r.revoke(epoch);})
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlWinOriginalCall(epoch:u64,path:*const u8,path_len:usize,packet:*const u8,packet_len:usize)->Blob{
    guarded(Blob::FAILED,||Blob::send((||{
        let source=std::str::from_utf8(unsafe{buffer(path,path_len,1024)}?).map_err(|_|BridgeError::Args)?;
        let packet=unsafe{buffer(packet,packet_len,PACKET)}?;
        runtime()?.dispatch(epoch,source,packet)
    })()))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlWinOriginalFree(data:*mut c_void){
    // SAFETY: only the returned candidate output allocation is freed once.
    unsafe{libc::free(data)};
}

