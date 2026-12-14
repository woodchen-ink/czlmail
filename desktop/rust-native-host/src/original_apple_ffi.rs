//! Optional Apple C bridge for signed Cocoa candidate shells. Pointers
//! originate only in native Swift/Objective-C buffers and never in content.
use crate::{
    legacy_owner::ProfileUse,native_profile::CachePolicy,original_abi::{BridgeError,request_limit},
    original_apple::AppleOriginalOwner,platform_http::PinnedHosts,platform_keyring::SessionVault,
};
use czlmail_core::{native_oauth::{ApprovedOrigins,Origin},profile_session::ProfileNamespace};
use serde::Deserialize;
use std::{
    ffi::c_void,net::SocketAddr,path::PathBuf,ptr::{self,NonNull},slice,
    sync::{Arc,Mutex},
};
const MAX_CONFIG:usize=256<<10;
const MAX_BODY:usize=384<<20;
mod baked {
    // Generated only in an independently reviewed release workspace,
    // bound to the original source commit/manifest; absent in the repo.
    include!(env!("CZL_ORIGINAL_APPLE_EMBEDDED_RS"));
}
#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
struct Start {
    bundle:String,profile:String,window:u64,candidate_only:bool,asset_digest:String,timezone:String,
    providers:Vec<Provider>,
}
#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
struct Provider {origin:String,addresses:Vec<SocketAddr>}
static CURRENT:Mutex<Option<Arc<AppleOriginalOwner>>>=Mutex::new(None);
fn owner()->Result<Arc<AppleOriginalOwner>,BridgeError>{
    CURRENT.lock().map_err(|_|BridgeError::Unavailable)?.as_ref().cloned().ok_or(BridgeError::Owner)
}
fn hex(bytes:&[u8])->String {bytes.iter().map(|b|format!("{b:02x}")).collect()}
fn startup(bytes:&[u8])->Result<(),BridgeError>{
    let supplied:Start=serde_json::from_slice(bytes).map_err(|_|BridgeError::Args)?;
    if !supplied.candidate_only||supplied.bundle!="net.czl.mail"||supplied.providers.len()>16||
        supplied.asset_digest!=hex(&baked::PIN.manifest_sha256){return Err(BridgeError::Frame);}
    let mut running=CURRENT.lock().map_err(|_|BridgeError::Owner)?;
    if running.is_some(){return Err(BridgeError::Owner);}
    let namespace=ProfileNamespace::new(None).map_err(|_|BridgeError::Owner)?;
    let paths=supplied.providers.iter().map(|p|Origin::normalize(&p.origin).map_err(|_|BridgeError::Args))
        .collect::<Result<Vec<_>,_>>()?;
    let allowed=ApprovedOrigins::from_verified_owner_choices(paths);
    let addresses=supplied.providers.into_iter().map(|p|(p.origin,p.addresses)).collect();
    let pins=PinnedHosts::approved(addresses,&allowed).map_err(|_|BridgeError::Owner)?;
    let root=PathBuf::from(supplied.profile);
    #[cfg(target_os="macos")]
    let (profile,vault)={
        // LegacyOwner subsequently takes exactly the old Wails lock; no
        // Apple bridge can bypass the independent platform instance guard.
        (ProfileUse::InstalledProfile(CachePolicy::ExistingV15),SessionVault::Desktop)
    };
    #[cfg(target_os="ios")]
    let (profile,vault)={
        use std::sync::atomic::AtomicBool;
        let zone=supplied.timezone.parse().map_err(|_|BridgeError::Args)?;
        crate::native_calendar_clock::set_mobile_zone(zone).map_err(|_|BridgeError::Owner)?;
        let profile=crate::mobile_host::IosProfile::original_candidate(&namespace,Arc::new(AtomicBool::new(true)))
            .map_err(|_|BridgeError::Owner)?;
        if profile.root!=root{return Err(BridgeError::Owner);}
        (ProfileUse::InstalledIos(profile),crate::mobile_host::IosVault::install())
    };
    let app=AppleOriginalOwner::launch(baked::PIN,baked::FILES,namespace,
        root,profile,allowed,pins,vault,supplied.window)?;
    *running=Some(Arc::new(app));Ok(())
}
fn contained<T>(fallback:T,f:impl FnOnce()->T)->T{
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
}
unsafe fn read<'a>(data:*const u8,n:usize,maximum:usize)->Result<&'a [u8],BridgeError>{
    if n>maximum||n>isize::MAX as usize{return Err(BridgeError::Oversize);}
    if n==0{return Ok(&[]);}
    let ptr=NonNull::new(data.cast_mut()).ok_or(BridgeError::Args)?;
    // SAFETY: the verified Cocoa caller provides an allocated extent valid
    // during this invocation. This function is not a WebView handler.
    Ok(unsafe{slice::from_raw_parts(ptr.as_ptr(),n)})
}
fn utf8(data:&[u8])->Result<&str,BridgeError>{std::str::from_utf8(data).map_err(|_|BridgeError::Args)}
fn digest(data:&[u8])->Result<[u8;32],BridgeError>{data.try_into().map_err(|_|BridgeError::Args)}

#[repr(C)]
pub struct Blob {pub data:*mut u8,pub len:usize,pub err:i32}
impl Blob {
    const EMPTY:Self=Self{data:ptr::null_mut(),len:0,err:1};
    fn copy(bytes:&[u8],err:i32)->Self{
        if bytes.len()>MAX_BODY{return Self::EMPTY;}
        if bytes.is_empty(){return Self{data:ptr::null_mut(),len:0,err};}
        // SAFETY: caller owns this C allocation and frees this exact pointer
        // once via CzlAppleFree. Only initialized bytes are returned.
        let data=unsafe{libc::malloc(bytes.len()).cast::<u8>()};
        if data.is_null(){return Self::EMPTY;}
        unsafe{ptr::copy_nonoverlapping(bytes.as_ptr(),data,bytes.len());}
        Self{data,len:bytes.len(),err}
    }
    fn rpc(value:Result<Vec<u8>,BridgeError>)->Self{
        match value {
            Ok(data)=>Self::copy(&data,0),
            Err(error)=>Self::copy(match error{
                BridgeError::Note(note)=>note.wire().as_bytes(),
                BridgeError::Original(message)=>message.as_bytes(),
                BridgeError::WriteUnconfirmed=>"服务器未确认，请勿重复提交".as_bytes(),
                BridgeError::NoTrashMailbox=>b"account has no trash mailbox",
                _=>b"native operation refused",
            },1),
        }
    }
}
#[repr(C)]
pub struct Resource {pub contents:Blob,pub mime:Blob,pub csp:Blob}
impl Resource {const EMPTY:Self=Self{contents:Blob::EMPTY,mime:Blob::EMPTY,csp:Blob::EMPTY};}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlAppleStart(data:*const u8,len:usize)->i32{
    contained(0,||unsafe{read(data,len,MAX_CONFIG)}.and_then(startup).map_or(0,|()|1))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlApplePrepare(epoch:u64,sha:*const u8,len:usize)->Blob{
    contained(Blob::EMPTY,||Blob::rpc((||{
        let digest=digest(unsafe{read(sha,len,32)}?)?;
        let js=owner()?.ready(epoch,digest)?;
        Ok(js.into_bytes())
    })()))
}
#[unsafe(no_mangle)]
pub extern "C" fn CzlAppleRevoke(epoch:u64){
    contained((),||if let Ok(owner)=owner(){owner.revoke(epoch);});
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlAppleCall(
    epoch:u64,sha:*const u8,sha_len:usize,path:*const u8,path_len:usize,
    nonce:*const u8,nonce_len:usize,method:*const u8,method_len:usize,args:*const u8,args_len:usize,
)->Blob{
    contained(Blob::EMPTY,||Blob::rpc((||{
        let observed=digest(unsafe{read(sha,sha_len,32)}?)?;
        let request=utf8(unsafe{read(path,path_len,512)}?)?;
        let nonce=utf8(unsafe{read(nonce,nonce_len,43)}?)?;
        let method=utf8(unsafe{read(method,method_len,80)}?)?;
        let arguments=unsafe{read(args,args_len,request_limit(method))}?;
        // Swift invokes this C entry only after native WKScriptMessage
        // attestation; protocol strings from a renderer cannot call it.
        owner()?.from_native_wk_frame(epoch,observed,"czl-original://app",request,true,nonce,method,arguments)
    })()))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlAppleAsset(url:*const u8,len:usize)->Resource{
    contained(Resource::EMPTY,||{
        let loaded=(||{
            let url=utf8(unsafe{read(url,len,1024)}?)?;
            owner()?.asset(url)
        })();
        let Ok(asset)=loaded else{return Resource::EMPTY;};
        Resource {contents:Blob::copy(asset.bytes,0),mime:Blob::copy(asset.mime.as_bytes(),0),
            csp:Blob::copy(asset.content_security_policy.as_bytes(),0)}
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlAppleFree(data:*mut c_void){unsafe{libc::free(data)};}


#[cfg(all(target_os="macos",feature="original-tauri"))]
pub(crate) fn asset_for_tauri(url:&str)->Result<crate::original_assets::AssetReply,BridgeError>{
    owner()?.asset(url)
}
