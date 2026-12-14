//! Native attachment cache files. Only cache membership selects paths.
use czlmail_core::{mail_attachment::{AttachmentCatalog,AttachmentSlot,OpenPolicy},
    mail_store::SessionWriteGate,native_blob::{BlobError,DownloadPlan}};
use std::{fs::{self,File,OpenOptions},io::{self,Read,Write},path::{Path,PathBuf}};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum FileError { Owner, Exists, Io, Integrity, Transfer, Stopped }
pub struct SavedAttachment { pub path:PathBuf, pub policy:OpenPolicy, pub from_internet:bool }
pub struct AttachmentDirectory { root:PathBuf }
impl AttachmentDirectory {
    pub(crate) fn from_profile_root(root:&Path)->Result<Self,FileError> {
        let directory=root.join("attachments");
        private_dir(&directory)?;
        Ok(Self{root:directory})
    }
    fn target(&self,catalog:&AttachmentCatalog,part:&AttachmentSlot)->Result<PathBuf,FileError> {
        let folder=self.root.join(catalog.folder());
        if folder.parent()!=Some(self.root.as_path()) { return Err(FileError::Owner); }
        private_dir(&folder)?;
        let path=folder.join(part.filename());
        if path.parent()!=Some(folder.as_path()) { return Err(FileError::Owner); }
        Ok(path)
    }
    pub fn existing(&self,catalog:&AttachmentCatalog,part:&AttachmentSlot)->Result<Option<SavedAttachment>,FileError> {
        let path=self.target(catalog,part)?;
        match fs::symlink_metadata(&path) {
            Ok(metadata)=>{
                if !metadata.is_file()||!safe(&metadata) { return Err(FileError::Owner); }
                if metadata.len()==0 || part.expected_bytes().is_some_and(|n| n!=metadata.len()) {
                    return Err(FileError::Integrity); // Do not replace a separately edited file.
                }
                Ok(Some(SavedAttachment {path,policy:OpenPolicy::RevealOnly,from_internet:false}))
            }
            Err(error) if error.kind()==io::ErrorKind::NotFound=>Ok(None),
            Err(_)=>Err(FileError::Io),
        }
    }

    /// Source and download come from the same provider blob, not renderer IO.
    pub fn save(
        &self,catalog:&AttachmentCatalog,part:&AttachmentSlot,download:&DownloadPlan,
        gate:&SessionWriteGate,source:&mut dyn Read,content_length:Option<u64>,
    )->Result<SavedAttachment,FileError> {
        let dest=self.target(catalog,part)?;
        let root=dest.parent().ok_or(FileError::Owner)?;
        let mut temp=Temporary::new(root)?;
        let count=download.write_to(gate,source,content_length,&mut temp.file).map_err(transfer_error)?;
        if part.expected_bytes().is_some_and(|n| n!=count) { return Err(FileError::Integrity); }
        if !gate.matches_route(catalog.account(),download.generation()) { return Err(FileError::Stopped); }
        temp.file.sync_all().map_err(|_| FileError::Io)?;
        let marked=mark_internet(&temp.path);
        // Exclusive publication in the same directory: a concurrently
        // appearing local file will never be silently overwritten.
        fs::hard_link(&temp.path,&dest).map_err(|e| if e.kind()==io::ErrorKind::AlreadyExists {
            FileError::Exists
        } else {FileError::Io})?;
        temp.remove()?;
        #[cfg(unix)]
        File::open(root).and_then(|dir| dir.sync_all()).map_err(|_| FileError::Io)?;
        let mut policy=part.open_policy();
        if !marked && matches!(policy,OpenPolicy::OpenApprovedDocument) { policy=OpenPolicy::RevealOnly; }
        Ok(SavedAttachment {path:dest,policy,from_internet:marked})
    }
}
fn transfer_error(e:BlobError)->FileError {
    match e { BlobError::Stopped=>FileError::Stopped,_=>FileError::Transfer }
}
fn safe(metadata:&fs::Metadata)->bool {
    if metadata.file_type().is_symlink() { return false; }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes()&0x400!=0 { return false; }
    }
    true
}
fn private_dir(path:&Path)->Result<(),FileError> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_dir()&&safe(&info)=>(),
        Err(e) if e.kind()==io::ErrorKind::NotFound=>{
            let mut builder=fs::DirBuilder::new();
            #[cfg(unix)] {use std::os::unix::fs::DirBuilderExt;builder.mode(0o700);}
            builder.create(path).map_err(|_| FileError::Io)?;
        }
        _=>return Err(FileError::Owner),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::symlink_metadata(path).map_err(|_| FileError::Owner)?.permissions().mode()&0o077!=0 {
            return Err(FileError::Owner);
        }
    }
    Ok(())
}
struct Temporary {path:PathBuf,file:File,can_remove:bool}
impl Temporary {
    fn new(directory:&Path)->Result<Self,FileError> {
        let mut id=[0u8;16];
        getrandom::fill(&mut id).map_err(|_| FileError::Io)?;
        let path=directory.join(format!(".czlmail-{:032x}.part",u128::from_be_bytes(id)));
        let mut options=OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file=options.open(&path).map_err(|_| FileError::Io)?;
        Ok(Self{path,file,can_remove:true})
    }
    fn remove(&mut self)->Result<(),FileError> {
        fs::remove_file(&self.path).map_err(|_| FileError::Io)?;
        self.can_remove=false;Ok(())
    }
}
impl Drop for Temporary {fn drop(&mut self){if self.can_remove {let _=fs::remove_file(&self.path);}}}

#[cfg(windows)]
fn mark_internet(path:&Path)->bool {
    let mut ads=path.as_os_str().to_os_string();
    ads.push(":Zone.Identifier");
    OpenOptions::new().write(true).create_new(true).open(PathBuf::from(ads)).and_then(|mut stream| {
        stream.write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n")?;
        stream.sync_all()
    }).is_ok()
}
#[cfg(target_os="macos")]
fn mark_internet(path:&Path)->bool {
    let stamp=jiff::Timestamp::now().as_second();
    let value=format!("0083;{stamp:x};CZL Mail;");
    xattr::set(path,"com.apple.quarantine",value.as_bytes()).is_ok()
}
#[cfg(target_os="linux")]
fn mark_internet(_: &Path)->bool { true } // mode 0600 and explicit inert MIME/extension opening allowlist
#[cfg(not(any(target_os="linux",target_os="windows",target_os="macos")))]
fn mark_internet(_: &Path)->bool { false }


pub struct PickerAttachment {
    file:File,name:String,mime:String,size:u64,
}
impl PickerAttachment {
    /// Call only with the handle already returned by a trusted platform
    /// open-file dialog. It does not accept or resolve an arbitrary path.
    pub(crate) fn from_picker(file:File,name:String,mime:String)->Result<Self,FileError> {
        let info=file.metadata().map_err(|_| FileError::Io)?;
        if !info.is_file() || !safe(&info) || name.is_empty() || name.len()>255
            || name.contains(['\\','/']) || name.chars().any(char::is_control) {
            return Err(FileError::Owner);
        }
        Ok(Self {file,name,mime,size:info.len()})
    }
    pub fn content_type(&self)->&str { &self.mime }
    pub fn size(&self)->u64 { self.size }
    pub fn filename(&self)->&str { &self.name }
    pub fn reader(self)->Box<dyn Read+Send> { Box::new(self.file) }
}
pub struct UploadedAttachment {
    pub blob_id:String,pub content_type:String,pub filename:String,pub size:u64,
}
