//! Optional original Windows instance handoff. No profile is opened until
//! the independently linked Win32 receiver and original mutex both exist.
use crate::legacy_owner::LockFailure;
use std::{
    ffi::{c_char,c_void},ptr::NonNull,sync::{Arc,atomic::{AtomicBool,Ordering}},
    thread::{self,JoinHandle},time::Duration,
};

unsafe extern "C" {
    fn CzlWailsWindowsLeaseOpen(id:*const c_char,len:usize,status:*mut i32)->*mut c_void;
    fn CzlWailsWindowsLeaseAlive(handle:*mut c_void)->i32;
    fn CzlWailsWindowsLeaseClose(handle:*mut c_void);
}

pub(crate) struct Lease {
    opaque:NonNull<c_void>,
    active:Arc<AtomicBool>,
    stop:Arc<AtomicBool>,
    monitor:Option<JoinHandle<()>>,
}
impl Lease {
    pub(crate) fn health(&self)->Arc<AtomicBool>{self.active.clone()}
    pub(crate) fn open(id:&str)->Result<Self,LockFailure>{
        let mut status=0i32;
        // SAFETY: Win32 shim borrows this bounded identifier during the
        // call, and reports only completion after the exact old window
        // and mutex have been established on its native message thread.
        let raw=unsafe{CzlWailsWindowsLeaseOpen(id.as_ptr().cast(),id.len(),&mut status)};
        let opaque=NonNull::new(raw).filter(|_|status==1).ok_or(
            if status==-1 {LockFailure::AlreadyRunning}else{LockFailure::HandoffMissing})?;
        let active=Arc::new(AtomicBool::new(true));
        let stop=Arc::new(AtomicBool::new(false));
        let watched=active.clone();
        let shutdown=stop.clone();
        // The shim reads health atomically; this copied pointer is never
        // passed to any UI or disposed while monitoring is still alive.
        let token=opaque.as_ptr() as usize;
        let monitor=thread::Builder::new().name("czlmail-windows-owner".into()).spawn(move ||{
            while !shutdown.load(Ordering::Acquire){
                // SAFETY: owner joins this thread before freeing the exact
                // native control object. The C function only reads health.
                if unsafe{CzlWailsWindowsLeaseAlive(token as *mut c_void)}!=1 {
                    watched.store(false,Ordering::Release);return;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });
        match monitor{
            Ok(handle)=>Ok(Self{opaque,active,stop,monitor:Some(handle)}),
            Err(_)=>{
                // SAFETY: no monitor retained the handle on thread startup
                // failure, and the native side still owns the receiver.
                unsafe{CzlWailsWindowsLeaseClose(opaque.as_ptr())};
                Err(LockFailure::Unavailable)
            }
        }
    }
}
impl Drop for Lease {
    fn drop(&mut self){
        self.active.store(false,Ordering::Release);
        self.stop.store(true,Ordering::Release);
        if let Some(worker)=self.monitor.take(){let _=worker.join();}
        // SAFETY: exclusive owner, after the monitor and the Rust profile
        // and cache owners have ended.
        unsafe{CzlWailsWindowsLeaseClose(self.opaque.as_ptr())};
    }
}

