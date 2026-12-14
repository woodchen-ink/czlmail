//! Length-bounded C boundary for the separate Android candidate flavor.
//! All pointers come from the signed native/JNI shim, never JavaScript.
//! Failed initialization creates neither a renderer authority nor an old
//! Go/Rust concurrent owner.
use super::{
    mobile_host::{AndroidDocuments,AndroidOwner,AndroidPackageEvidence,AndroidProfile,Environment,MobileError,MobileHost,NativeCallbacks},
    platform_http::PinnedHosts,
};
use czlmail_core::{native_oauth::{ApprovedOrigins,Origin},profile_session::ProfileNamespace};
use serde::Deserialize;
use serde_json::Value;
use std::{
    ffi::c_void, net::SocketAddr, path::Path, ptr::{self,NonNull}, slice,
    sync::{Arc,Mutex,OnceLock,atomic::{AtomicBool,Ordering}},
};
const MAX_CONFIG:usize=256<<10;
const MAX_RPC:usize=36<<20;
const MAX_REPLY:usize=1<<20;
const PACKAGE:&str="net.czl.mail";

type HostFn=extern "C" fn(i64,*const u8,usize,*const u8,usize)->i32;
type EventFn=extern "C" fn(u64,*const u8,usize,*const u8,usize)->i32;

#[derive(Clone,Copy)]
struct Native{ host:HostFn,event:EventFn }
impl NativeCallbacks for Native{
    fn host(&self,id:i64,action:&str,payload:&Value)->Result<(),MobileError>{
        let mut bytes=serde_json::to_vec(payload).map_err(|_|MobileError::Malformed)?;
        let status=(self.host)(id,action.as_ptr(),action.len(),bytes.as_ptr(),bytes.len());
        bytes.fill(0);
        if status==1{Ok(())}else{Err(MobileError::HostMissing)}
    }
    fn event(&self,epoch:u64,name:&str,args:&[Value])->Result<(),MobileError>{
        let bytes=serde_json::to_vec(args).map_err(|_|MobileError::Malformed)?;
        let status=(self.event)(epoch,name.as_ptr(),name.len(),bytes.as_ptr(),bytes.len());
        if status==1{Ok(())}else{Err(MobileError::HostMissing)}
    }
}
#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
struct Startup {
    package:String, signing_sha256:String, export_sha256:String, bootstrap_sha256:String, container:String,
    home:String, cache:String, temporary:String, timezone:String,
    candidate_only:bool, generation:u64, providers:Vec<Provider>,
}
#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
struct Provider{origin:String,addresses:Vec<SocketAddr>}
struct PackageProof;
impl AndroidPackageEvidence for PackageProof{fn only_candidate_core(&self)->bool{true}}
struct Runtime {
    package:Arc<AtomicBool>,
    owner:OnceLock<AndroidOwner<Native>>,
    host:Arc<MobileHost<Native>>,
    generation:u64,
    docs:AndroidDocuments,
}
static ACTIVE:Mutex<Option<Arc<Runtime>>>=Mutex::new(None);

fn active()->Result<Arc<Runtime>,MobileError>{
    ACTIVE.lock().map_err(|_|MobileError::Retired)?.as_ref().filter(|r|r.package.load(Ordering::Acquire))
        .cloned().ok_or(MobileError::Retired)
}
fn fixed_pin(key:Option<&'static str>,observed:&str)->bool{
    use subtle::ConstantTimeEq;
    key.is_some_and(|key|key.len()==64&&key.bytes().all(|b|b.is_ascii_hexdigit())&&
        observed.len()==64&&bool::from(key.as_bytes().ct_eq(observed.as_bytes())))
}
fn start(bytes:&[u8],host:HostFn,event:EventFn)->Result<(),MobileError>{
    let s:Startup=serde_json::from_slice(bytes).map_err(|_|MobileError::Malformed)?;
    if s.package!=PACKAGE||!s.candidate_only||
        !fixed_pin(option_env!("CZL_ORIGINAL_ANDROID_SIGNER_SHA256"),&s.signing_sha256)||
        !fixed_pin(option_env!("CZL_ORIGINAL_ANDROID_EXPORT_SHA256"),&s.export_sha256)||
        !fixed_pin(option_env!("CZL_ORIGINAL_ANDROID_BOOTSTRAP_SHA256"),&s.bootstrap_sha256){
        return Err(MobileError::Setup);
    }
    let mut original=Environment::default();
    original.set("HOME",&s.home)?;
    original.set("XDG_CACHE_HOME",&s.cache)?;
    original.set("TMPDIR",&s.temporary)?;
    original.set("TZ",&s.timezone)?;
    let roots=original.freeze(Path::new(&s.container))?;
    let namespace=ProfileNamespace::new(None).map_err(|_|MobileError::Setup)?;
    let registered=s.providers.iter().map(|p|Origin::normalize(&p.origin).map_err(|_|MobileError::Setup))
        .collect::<Result<Vec<_>,_>>()?;
    let allowed=ApprovedOrigins::from_verified_owner_choices(registered);
    let addresses=s.providers.into_iter().map(|p|(p.origin,p.addresses)).collect();
    let pins=PinnedHosts::approved(addresses,&allowed).map_err(|_|MobileError::Setup)?;
    let package=Arc::new(AtomicBool::new(true));
    let proposed=AndroidProfile::original_candidate(&roots,&namespace,package.clone(),&PackageProof)?;
    let host=Arc::new(MobileHost::new(Native{host,event},s.generation)?);
    let r=Arc::new(Runtime{package,host,generation:s.generation,owner:OnceLock::new(),docs:AndroidDocuments::default()});
    {
        let mut active=ACTIVE.lock().map_err(|_|MobileError::Retired)?;
        if active.is_some(){return Err(MobileError::Busy);}
        *active=Some(r.clone());
    }
    let result=AndroidOwner::launch(proposed,namespace,r.host.clone(),r.generation,allowed,pins);
    match result{
        Ok(owner) if r.package.load(Ordering::Acquire)=>{
            r.owner.set(owner).map_err(|_|MobileError::Setup)?;
            Ok(())
        }
        _=>{
            r.package.store(false,Ordering::Release);
            r.host.retire(r.generation);
            if let Ok(mut active)=ACTIVE.lock(){
                if active.as_ref().is_some_and(|a|Arc::ptr_eq(a,&r)){*active=None;}
            }
            Err(MobileError::Setup)
        }
    }
}
fn contained<T>(fallback:T,body:impl FnOnce()->T)->T{
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).unwrap_or(fallback)
}
fn status(body:impl FnOnce()->Result<(),MobileError>)->i32{contained(0,||if body().is_ok(){1}else{0})}
/// Called only on a native entry. The shim owns an actual readable byte
/// buffer for the full call and supplies its allocated extent as length.
unsafe fn borrow<'a>(pointer:*const u8,len:usize,limit:usize)->Result<&'a [u8],MobileError>{
    if len>limit||len>isize::MAX as usize{return Err(MobileError::Malformed);}
    if len==0{return Ok(&[]);}
    let pointer=NonNull::new(pointer.cast_mut()).ok_or(MobileError::Malformed)?;
    // SAFETY: only the native ABI trusts pointer extent, not the web packet.
    Ok(unsafe{slice::from_raw_parts(pointer.as_ptr(),len)})
}
#[repr(C)]
pub struct ByteReply{ pub data:*mut u8,pub length:usize,pub error:i32 }
impl ByteReply{
    const FAILURE:Self=Self{data:ptr::null_mut(),length:0,error:1};
    fn marshal(bytes:&[u8],error:i32)->Self{
        if bytes.len()>MAX_RPC{return Self::FAILURE;}
        if bytes.is_empty(){return Self{data:ptr::null_mut(),length:0,error};}
        // SAFETY: libc malloc keeps the result compatible with the C/JNI
        // caller; exactly length bytes are initialized and owned by caller.
        let data=unsafe{libc::malloc(bytes.len()).cast::<u8>()};
        if data.is_null(){return Self::FAILURE;}
        unsafe{ptr::copy_nonoverlapping(bytes.as_ptr(),data,bytes.len());}
        Self{data,length:bytes.len(),error}
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlRustAndroidStart(config:*const u8,len:usize,host:Option<HostFn>,event:Option<EventFn>)->i32{
    status(||start(unsafe{borrow(config,len,MAX_CONFIG)}?,host.ok_or(MobileError::HostMissing)?,event.ok_or(MobileError::HostMissing)?))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlRustAndroidBind(epoch:u64,nonce:*const u8,len:usize)->i32{
    status(||active()?.docs.bind(epoch,unsafe{borrow(nonce,len,32)}?))
}
#[unsafe(no_mangle)]
pub extern "C" fn CzlRustAndroidRevoke(epoch:u64){
    contained((),||{if let Ok(r)=active(){r.docs.revoke(epoch);}});
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlRustAndroidCall(
    epoch:u64,nonce:*const u8,nonce_len:usize,method:*const u8,method_len:usize,args:*const u8,args_len:usize,
)->ByteReply{
    contained(ByteReply::FAILURE,||{
        let result=(||{
            let r=active()?;
            let nonce=unsafe{borrow(nonce,nonce_len,32)}?;
            let document=r.docs.proven(epoch,nonce).ok_or(MobileError::Refused)?;
            let method=std::str::from_utf8(unsafe{borrow(method,method_len,80)}?).map_err(|_|MobileError::Malformed)?;
            let arguments=unsafe{borrow(args,args_len,super::original_abi::request_limit(method))}?;
            let owner=r.owner.get().ok_or(MobileError::HostMissing)?;
            owner.call_original(&document,method,arguments)
        })();
        match result{
            Ok(data)=>ByteReply::marshal(&data,0),
            Err(error)=>ByteReply::marshal(error.wire().as_bytes(),1),
        }
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlRustAndroidHostReply(generation:u64,id:i64,reply:*const u8,len:usize){
    contained((),||{if let (Ok(r),Ok(reply))=(active(),unsafe{borrow(reply,len,MAX_REPLY)}){
        r.host.reply(generation,id,reply);
    }});
}
#[unsafe(no_mangle)]
pub extern "C" fn CzlRustAndroidResume()->i32{
    status(||active()?.owner.get().ok_or(MobileError::HostMissing)?.resume())
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlRustAndroidDrain(epoch:u64,nonce:*const u8,len:usize)->i32{
    status(||{
        let r=active()?;
        let nonce=unsafe{borrow(nonce,len,32)}?;
        let frame=r.docs.proven(epoch,nonce).ok_or(MobileError::Refused)?;
        r.owner.get().ok_or(MobileError::HostMissing)?.deliver_events(&frame)
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlRustAndroidFree(pointer:*mut c_void){
    // SAFETY: caller releases only a malloc buffer from ByteReply once.
    unsafe{libc::free(pointer)};
}

