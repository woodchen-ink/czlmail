//! Original Wails v2.17.1 ownership names and an explicit local cutover
//! mode. No platform probe happens unless a native launcher adopts it.
use crate::native_profile::CachePolicy;
use czlmail_core::profile_session::ProfileNamespace;
use std::{path::{Path,PathBuf},sync::{Arc,atomic::{AtomicBool,Ordering}}};

pub enum ProfileUse {
    MigratedPrivateCopy(CachePolicy), InstalledProfile(CachePolicy),
    #[cfg(target_os="android")]
    InstalledAndroid(super::mobile_host::AndroidProfile),
    #[cfg(target_os="ios")]
    InstalledIos(super::mobile_host::IosProfile),
}
#[derive(Clone,Copy,Debug)]
pub enum LockFailure { ProfilePath, AlreadyRunning, Unavailable, HandoffMissing }
pub struct LegacyOwner { _guard:Guard,active:Arc<AtomicBool> }
enum Guard {
    PrivateCopy,
    #[cfg(target_os="android")] Android,
    #[cfg(target_os="ios")] Ios,
    #[cfg(target_os="linux")] Linux(linux::LinuxOwner),
    #[cfg(target_os="macos")] Mac(std::fs::File),
    #[cfg(all(target_os="windows",feature="windows-candidate-ffi"))] Windows(super::windows_legacy_guard::Lease),
}
impl LegacyOwner {
    pub fn alive(&self)->bool {self.active.load(Ordering::Acquire)}
    pub fn lease(&self)->Arc<AtomicBool> {Arc::clone(&self.active)}
    pub fn permits_provider(&self)->bool {self.alive()&&!matches!(&self._guard,Guard::PrivateCopy)}
    pub fn acquire(namespace:&ProfileNamespace,root:&Path,mode:ProfileUse)
        ->Result<(Self,CachePolicy),LockFailure>
    {
        match mode {
            ProfileUse::MigratedPrivateCopy(policy)=>{
                let requested=std::fs::canonicalize(root).map_err(|_|LockFailure::ProfilePath)?;
                if requested.as_path()!=root {return Err(LockFailure::ProfilePath);}
                let official=installed(namespace).ok();
                if official.as_deref().is_some_and(|old| requested.starts_with(old)||old.starts_with(&requested)) {
                    return Err(LockFailure::ProfilePath);
                }
                Ok((Self{_guard:Guard::PrivateCopy,active:Arc::new(AtomicBool::new(true))},policy))
            }
            #[cfg(target_os="android")]
            ProfileUse::InstalledAndroid(profile)=>{
                if profile.root.as_path()!=root||std::fs::canonicalize(root).ok().as_deref()!=Some(root)||
                    root.file_name().and_then(|s|s.to_str())!=Some(namespace.directory_name()) {
                    return Err(LockFailure::ProfilePath);
                }
                Ok((Self{_guard:Guard::Android,active:profile.lease},CachePolicy::ExistingV15))
            }
            #[cfg(target_os="ios")]
            ProfileUse::InstalledIos(profile)=>{
                if profile.root.as_path()!=root||std::fs::canonicalize(root).ok().as_deref()!=Some(root)||
                    root.file_name().and_then(|s|s.to_str())!=Some(namespace.directory_name()) {
                    return Err(LockFailure::ProfilePath);
                }
                Ok((Self{_guard:Guard::Ios,active:profile.lease},CachePolicy::ExistingV15))
            }
            ProfileUse::InstalledProfile(policy)=>{
                // Installed data is never created/migrated by this candidate.
                // Legacy-version rehearsals belong to explicit detached copies.
                if !matches!(policy,CachePolicy::ExistingV15){return Err(LockFailure::ProfilePath);}
                let official=installed(namespace)?;
                if official.as_path()!=root {return Err(LockFailure::ProfilePath);}
                let guard=installed_guard(namespace.single_instance_id())?;
                let active=match &guard {
                    #[cfg(target_os="linux")] Guard::Linux(lock)=>lock.health(),
                    #[cfg(all(target_os="windows",feature="windows-candidate-ffi"))] Guard::Windows(lock)=>lock.health(),
                    _=>Arc::new(AtomicBool::new(true)),
                };
                Ok((Self{_guard:guard,active},policy))
            }
        }
    }
}
fn installed(namespace:&ProfileNamespace)->Result<PathBuf,LockFailure> {
    let base=env_root()?;
    if !base.is_absolute(){return Err(LockFailure::ProfilePath);}
    // Do not create an installed profile in the lock probe. A trusted
    // packaging/setup owner must provision its exact original directory.
    std::fs::canonicalize(base.join(namespace.directory_name())).map_err(|_|LockFailure::ProfilePath)
}
fn envpath(key:&str)->Result<PathBuf,LockFailure> {
    std::env::var_os(key).filter(|v|!v.is_empty()).map(PathBuf::from).ok_or(LockFailure::ProfilePath)
}
#[cfg(target_os="linux")]
fn env_root()->Result<PathBuf,LockFailure> {
    envpath("XDG_CONFIG_HOME").or_else(|_|envpath("HOME").map(|h|h.join(".config")))
}
#[cfg(target_os="macos")]
fn env_root()->Result<PathBuf,LockFailure> {
    envpath("HOME").map(|home|home.join("Library").join("Application Support"))
}
#[cfg(target_os="windows")]
fn env_root()->Result<PathBuf,LockFailure> {envpath("APPDATA")}
#[cfg(not(any(target_os="linux",target_os="macos",target_os="windows")))]
fn env_root()->Result<PathBuf,LockFailure> {Err(LockFailure::HandoffMissing)}

#[cfg(target_os="linux")]
fn installed_guard(id:&str)->Result<Guard,LockFailure> {linux::LinuxOwner::acquire(id).map(Guard::Linux)}
#[cfg(target_os="macos")]
fn installed_guard(id:&str)->Result<Guard,LockFailure> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::{MetadataExt,OpenOptionsExt};
    let base=PathBuf::from(objc2_foundation::NSTemporaryDirectory().to_string());
    if !base.is_absolute(){return Err(LockFailure::ProfilePath);}
    let lock=base.join(format!("{id}.lock"));
    let file=OpenOptions::new().write(true).create(true).mode(0o600).custom_flags(libc::O_NOFOLLOW)
        .open(lock).map_err(|_|LockFailure::Unavailable)?;
    let metadata=file.metadata().map_err(|_|LockFailure::Unavailable)?;
    if !metadata.is_file()||metadata.mode()&0o077!=0||metadata.nlink()!=1 {return Err(LockFailure::Unavailable);}
    fs2::FileExt::try_lock_exclusive(&file).map_err(|_|LockFailure::AlreadyRunning)?;
    Ok(Guard::Mac(file))
}
#[cfg(all(target_os="windows",feature="windows-candidate-ffi"))]
fn installed_guard(id:&str)->Result<Guard,LockFailure> {super::windows_legacy_guard::Lease::open(id).map(Guard::Windows)}

#[cfg(all(target_os="windows",not(feature="windows-candidate-ffi")))]
fn installed_guard(id:&str)->Result<Guard,LockFailure> {
    // Acquiring the old mutex alone is not a two-way lock: Wails v2.17.1
    // continues launching if it cannot find its old hidden WM_COPYDATA
    // endpoint. Do not start on the installed profile until that native
    // receiver is wired and verified.
    let mutex=single_instance::SingleInstance::new(&format!("wails-app-{id}sim"))
        .map_err(|_|LockFailure::Unavailable)?;
    if !mutex.is_single(){return Err(LockFailure::AlreadyRunning);}
    Err(LockFailure::HandoffMissing)
}
#[cfg(not(any(target_os="linux",target_os="macos",target_os="windows")))]
fn installed_guard(_: &str)->Result<Guard,LockFailure> {Err(LockFailure::HandoffMissing)}

#[cfg(target_os="linux")]
mod linux {
    use super::LockFailure;
    use dbus::{blocking::{Connection,stdintf::org_freedesktop_dbus::RequestNameReply},
        channel::{MatchingReceiver,Sender},message::MatchRule};
    use std::{sync::{Arc,atomic::{AtomicBool,Ordering},mpsc},thread,time::Duration};
    pub struct LinuxOwner {stop:Arc<AtomicBool>,active:Arc<AtomicBool>,worker:Option<thread::JoinHandle<()>>}
    impl LinuxOwner {
        pub fn health(&self)->Arc<AtomicBool> {Arc::clone(&self.active)}
        pub fn acquire(id:&str)->Result<Self,LockFailure> {
            let normalized=format!("wails_app_{}",id.replace(['-','.'],"_"));
            let name=format!("org.{normalized}.SingleInstance");
            let path=format!("/org/{normalized}/SingleInstance");
            let receiver_interface=name.clone();
            let stop=Arc::new(AtomicBool::new(false));
            let halted=Arc::clone(&stop);
            let active=Arc::new(AtomicBool::new(true));
            let health=Arc::clone(&active);
            let (out,ready)=mpsc::sync_channel(1);
            let worker=thread::Builder::new().name("czlmail-wails-dbus-lock".to_owned()).spawn(move || {
                let connect=(|| {
                    let bus=Connection::new_session().map_err(|_| LockFailure::Unavailable)?;
                    bus.start_receive(MatchRule::new_method_call(),Box::new(move |message,conn| {
                        let old_call=message.path().is_some_and(|p|p.to_string()==path)&&
                            message.interface().is_some_and(|i|i.to_string()==receiver_interface)&&
                            message.member().is_some_and(|m|m.to_string()=="SendMessage");
                        if old_call {
                            // Acknowledge the old application so it exits.
                            // Unverified second-instance args never execute.
                            let _=conn.send(message.method_return());
                        }
                        true
                    }));
                    match bus.request_name(name.as_str(),false,false,true).map_err(|_|LockFailure::Unavailable)? {
                        RequestNameReply::PrimaryOwner=>Ok(bus),
                        _=>Err(LockFailure::AlreadyRunning),
                    }
                })();
                match connect {
                    Ok(bus)=>{
                        let _=out.send(Ok(()));
                        while !halted.load(Ordering::Acquire)&&bus.process(Duration::from_millis(100)).is_ok() {}
                        health.store(false,Ordering::Release);
                    }
                    Err(error)=>{let _=out.send(Err(error));}
                }
            }).map_err(|_|LockFailure::Unavailable)?;
            ready.recv().map_err(|_|LockFailure::Unavailable)??;
            Ok(Self{stop,active,worker:Some(worker)})
        }
    }
    impl Drop for LinuxOwner {
        fn drop(&mut self) {
            self.stop.store(true,Ordering::Release);
            if let Some(worker)=self.worker.take() {let _=worker.join();}
        }
    }
}
