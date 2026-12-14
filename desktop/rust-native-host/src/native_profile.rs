//! Ownership of an existing v15 profile for the native client worker.
//! This file implements guarded file/SQLite operations, not the final
//! cross-OS shared Go single-instance lock. Until that owner is wired, only
//! an explicitly parked, detached profile can be supplied.
use czlmail_core::{Cache,profile_session::{OwnedProfileFiles,ProfileError,ProfileNamespace,CONFIG_FILENAME,DATABASE_FILENAME}};
use rusqlite::{Connection,OpenFlags};
use std::{fs::{self,File,OpenOptions},io::{Read,Write},path::{Path,PathBuf},time::Duration};

const MAX_CONFIG:u64=1024*1024;
const LOCK_NAME:&str=".czlmail-rust-owner.lock";
/// Every legacy schema transition is an explicit native owner choice.
/// The ordinary existing-cache path continues to refuse an older/unknown DB.
pub enum CachePolicy { ExistingV15, UpgradeDetached, CreateFresh }
pub struct DesktopProfile {
    directory:PathBuf,
    service:String,
    // Releasing this handle releases the owner lock. File remains so there
    // is never a second inode/independent lock while another writer opens it.
    _guard:File,
}
impl DesktopProfile {
    /// Caller supplies an independent, trusted OS/profile handoff. Do not
    /// call from arbitrary renderer IPC or while Go is using this cache.
    pub(crate) fn open_prepared(
        namespace:&ProfileNamespace,verified_root:&Path,
    )->Result<Self,ProfileError> {
        if !verified_root.is_absolute() || verified_root.file_name().and_then(|s| s.to_str())!=Some(namespace.directory_name()) {
            return Err(ProfileError::Ownership);
        }
        let checked=fs::canonicalize(verified_root).map_err(|_| ProfileError::Ownership)?;
        // A verified owner passes the canonical mount; this rejects a
        // separately writable alias and all symlink/reparse path leaves.
        if checked.as_path()!=verified_root { return Err(ProfileError::Ownership); }
        let md=fs::symlink_metadata(&checked).map_err(|_| ProfileError::Ownership)?;
        if !(md.is_dir() && safe_metadata(&md)) { return Err(ProfileError::Ownership); }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if md.permissions().mode()&0o077!=0 { return Err(ProfileError::Ownership); }
        }
        let guard=open_owned(&checked.join(LOCK_NAME),true,true).map_err(|_| ProfileError::Lock)?;
        guard.try_lock().map_err(|_| ProfileError::Lock)?;
        Ok(Self {directory:checked,service:namespace.keyring_service().to_owned(),_guard:guard})
    }
    fn matches(&self,namespace:&ProfileNamespace)->bool { self.service==namespace.keyring_service() }
    pub fn attachment_directory(&self)->Result<crate::native_attachment_files::AttachmentDirectory,ProfileError> {
        crate::native_attachment_files::AttachmentDirectory::from_profile_root(&self.directory)
            .map_err(|_| ProfileError::Ownership)
    }
    pub fn prepare_cache(&self,policy:CachePolicy)->Result<(),ProfileError> {
        if matches!(policy,CachePolicy::ExistingV15) {
            return self.connect_existing_cache().map(|_| ());
        }
        let path=self.directory.join(DATABASE_FILENAME);
        CachePath::check_sidecar_names(&self.directory)?;
        if matches!(policy,CachePolicy::CreateFresh) {
            let mut create=OpenOptions::new();
            create.read(true).write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                create.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            drop(create.open(&path).map_err(|_| ProfileError::Ownership)?);
        }
        let info=fs::symlink_metadata(&path).map_err(|_| ProfileError::Ownership)?;
        if !info.is_file() || !safe_metadata(&info) { return Err(ProfileError::Ownership); }
        let mut db=Connection::open_with_flags(path,OpenFlags::SQLITE_OPEN_READ_WRITE |
            OpenFlags::SQLITE_OPEN_FULL_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW)
            .map_err(|_| ProfileError::Read)?;
        db.busy_timeout(Duration::from_secs(5)).map_err(|_| ProfileError::Read)?;
        let before=czlmail_core::legacy_migration::owned_version(&db).map_err(|_| ProfileError::Decode)?;
        if !(0..=15).contains(&before) {return Err(ProfileError::Decode);}
        if before==0 {
            let existing:bool=db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%')",
                [],|row| row.get(0)).map_err(|_| ProfileError::Decode)?;
            if existing {return Err(ProfileError::Decode);}
        }
        db.pragma_update(None,"journal_mode","WAL").map_err(|_| ProfileError::Read)?;
        db.pragma_update(None,"synchronous","NORMAL").map_err(|_| ProfileError::Read)?;
        db.pragma_update(None,"foreign_keys",true).map_err(|_| ProfileError::Read)?;
        czlmail_core::legacy_migration::migrate_owned(&mut db).map_err(|_| ProfileError::Decode)?;
        Cache::new(&db).map_err(|_| ProfileError::Decode)?;
        Ok(())
    }
    fn notes_partition(&self,partition:&str)->Result<PathBuf,ProfileError> {
        if partition.len()!=64||!partition.bytes().all(|b|b.is_ascii_hexdigit()){
            return Err(ProfileError::Ownership);
        }
        let root=self.directory.join("notes");
        let profile=root.join(partition);
        for directory in [&root,&profile] {
            if !directory.exists(){
                let mut dir=fs::DirBuilder::new();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    dir.mode(0o700);
                }
                dir.create(directory).map_err(|_|ProfileError::Ownership)?;
            }
            let info=fs::symlink_metadata(directory).map_err(|_|ProfileError::Ownership)?;
            if !info.is_dir()||!safe_metadata(&info)||
                fs::canonicalize(directory).map_err(|_|ProfileError::Ownership)?.as_path()!=directory.as_path() {
                return Err(ProfileError::Ownership);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if info.mode()&0o077!=0{return Err(ProfileError::Ownership);}
            }
        }
        Ok(profile)
    }
    pub(crate) fn notes_blob_dir(&self,partition:&str)->Result<PathBuf,ProfileError> {
        let root=self.notes_partition(partition)?.join("blobs");
        if !root.exists(){
            let mut dir=fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                dir.mode(0o700);
            }
            dir.create(&root).map_err(|_|ProfileError::Ownership)?;
        }
        let info=fs::symlink_metadata(&root).map_err(|_|ProfileError::Ownership)?;
        if !info.is_dir()||!safe_metadata(&info)||
            fs::canonicalize(&root).map_err(|_|ProfileError::Ownership)?!=root{
            return Err(ProfileError::Ownership);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if info.mode()&0o077!=0{return Err(ProfileError::Ownership);}
        }
        Ok(root)
    }
    pub(crate) fn notes_db(&self,partition:&str)->Result<Connection,ProfileError> {
        let profile=self.notes_partition(partition)?;
        for suffix in ["-wal","-shm","-journal"] {
            match fs::symlink_metadata(profile.join(format!("notes.db{suffix}"))) {
                Ok(info) if info.is_file()&&safe_metadata(&info)=>{},
                Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},
                _=>return Err(ProfileError::Ownership),
            }
        }
        let path=profile.join("notes.db");
        // Rust-held profile and original Wails instance lock are acquired
        // before this. No renderer-supplied path enters this operation.
        match fs::symlink_metadata(&path) {
            Ok(info) if info.is_file()&&safe_metadata(&info)=>{
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let root=fs::metadata(&profile).map_err(|_|ProfileError::Ownership)?;
                    // Go SQLite can use 0644 inside the 0700 partition.
                    // No world writes, shared inode, or cross-user files.
                    if info.nlink()!=1||info.uid()!=root.uid()||info.mode()&0o022!=0 {
                        return Err(ProfileError::Ownership);
                    }
                }
            }
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{
                let mut new=OpenOptions::new();
                new.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    new.mode(0o600).custom_flags(libc::O_NOFOLLOW);
                }
                drop(new.open(&path).map_err(|_|ProfileError::Ownership)?);
            }
            _=>return Err(ProfileError::Ownership),
        }
        let db=Connection::open_with_flags(&path,OpenFlags::SQLITE_OPEN_READ_WRITE |
            OpenFlags::SQLITE_OPEN_FULL_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW).map_err(|_|ProfileError::Read)?;
        db.busy_timeout(Duration::from_secs(5)).map_err(|_|ProfileError::Read)?;
        db.pragma_update(None,"journal_mode","WAL").map_err(|_|ProfileError::Read)?;
        db.pragma_update(None,"synchronous","FULL").map_err(|_|ProfileError::Read)?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS records (kind TEXT NOT NULL,id TEXT NOT NULL,value TEXT NOT NULL,PRIMARY KEY(kind,id));
            CREATE TABLE IF NOT EXISTS requests (key TEXT PRIMARY KEY,digest TEXT NOT NULL,result TEXT NOT NULL);")
            .map_err(|_|ProfileError::Write)?;
        Ok(db)
    }
    pub fn connect_existing_cache(&self)->Result<Connection,ProfileError> {
        let path=self.directory.join(DATABASE_FILENAME);
        let info=fs::symlink_metadata(&path).map_err(|_| ProfileError::Ownership)?;
        if !info.is_file() || !safe_metadata(&info) { return Err(ProfileError::Ownership); }
        CachePath::check_sidecar_names(&self.directory)?;
        // SQLite is never permitted to create or migrate a missing profile.
        let db=Connection::open_with_flags(path,OpenFlags::SQLITE_OPEN_READ_WRITE |
            OpenFlags::SQLITE_OPEN_FULL_MUTEX | OpenFlags::SQLITE_OPEN_NOFOLLOW)
            .map_err(|_| ProfileError::Read)?;
        Cache::new(&db).map_err(|_| ProfileError::Decode)?;
        db.busy_timeout(Duration::from_secs(5)).map_err(|_| ProfileError::Read)?;
        db.pragma_update(None,"foreign_keys",true).map_err(|_| ProfileError::Read)?;
        Ok(db)
    }
}

struct CachePath;
impl CachePath {
    fn check_sidecar_names(root:&Path)->Result<(),ProfileError> {
        for name in ["cache.db-wal","cache.db-shm","cache.db-journal"] {
            match fs::symlink_metadata(root.join(name)) {
                Ok(md) if md.is_file()&&safe_metadata(&md)=>(),
                Err(err) if err.kind()==std::io::ErrorKind::NotFound=>(),
                _=>return Err(ProfileError::Ownership),
            }
        }
        Ok(())
    }
}
fn safe_metadata(md:&fs::Metadata)->bool {
    if md.file_type().is_symlink() { return false; }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if md.file_attributes()&0x400!=0 { return false; }
    }
    true
}
fn open_owned(path:&Path,write:bool,create:bool)->std::io::Result<File> {
    let mut options=OpenOptions::new();
    options.read(true).write(write).create(create);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW).mode(0o600);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
    }
    let f=options.open(path)?;
    let meta=f.metadata()?;
    if !meta.is_file() || !safe_metadata(&meta) { return Err(std::io::ErrorKind::PermissionDenied.into()); }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // No permission exposure or sharing the same inode with another
        // hard-link name where it could contain someone else's settings.
        if meta.nlink()!=1 || meta.mode()&0o077!=0 {return Err(std::io::ErrorKind::PermissionDenied.into());}
    }
    Ok(f)
}
impl OwnedProfileFiles for DesktopProfile {
    fn read_owned_config(&mut self,namespace:&ProfileNamespace)->Result<Option<Vec<u8>>,ProfileError> {
        if !self.matches(namespace) { return Err(ProfileError::Ownership); }
        let source=match open_owned(&self.directory.join(CONFIG_FILENAME),false,false) {
            Ok(source)=>source,
            Err(err) if err.kind()==std::io::ErrorKind::NotFound=>return Ok(None),
            Err(_)=>return Err(ProfileError::Read),
        };
        let mut raw=vec![];
        source.take(MAX_CONFIG+1).read_to_end(&mut raw).map_err(|_| ProfileError::Read)?;
        if raw.len() as u64>MAX_CONFIG { return Err(ProfileError::Decode); }
        Ok(Some(raw))
    }
    fn put_owned_config(&mut self,namespace:&ProfileNamespace,bytes:&[u8])->Result<(),ProfileError> {
        if !self.matches(namespace) || bytes.len() as u64>MAX_CONFIG { return Err(ProfileError::Ownership); }
        let dest=self.directory.join(CONFIG_FILENAME);
        match fs::symlink_metadata(&dest) {
            Ok(md) if md.is_file()&&safe_metadata(&md)=>(),
            Err(err) if err.kind()==std::io::ErrorKind::NotFound=>(),
            _=>return Err(ProfileError::Ownership),
        }
        let mut nonce=[0u8;16];
        getrandom::fill(&mut nonce).map_err(|_| ProfileError::Write)?;
        let suffix=u128::from_be_bytes(nonce);
        let temporary=self.directory.join(format!(".config.json-{suffix:032x}.tmp"));
        let written=(|| ->std::io::Result<()> {
            let mut options=OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            let mut file=options.open(&temporary)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary,&dest)?;
            #[cfg(unix)]
            File::open(&self.directory)?.sync_all()?;
            Ok(())
        })();
        if written.is_err() { let _=fs::remove_file(temporary); }
        written.map_err(|_| ProfileError::Write)
    }
}
