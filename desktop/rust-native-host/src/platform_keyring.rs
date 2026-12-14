//! Real desktop native system-vault driver for old go-keyring entries.
//! It deliberately does not read Linux's unrelated default collection, fall
//! back to plaintext, open a new vault, or shell out with secrets in argv.
use czlmail_core::{legacy_config::CredentialKey,
    native_auth_client::{OAuthToken,SavedCredential,Secret},
    profile_session::{ProfileError,SystemKeyring}};
use serde::{Deserialize,Serialize};

pub struct DesktopKeyring;

fn selector(key:&CredentialKey)->&str {
    match key {CredentialKey::Password(name)|CredentialKey::OAuth(name)=>name}
}
const MAX_RECORD:usize=64*1024;

#[derive(Deserialize)]
struct StoredToken {
    access_token:String,
    #[serde(default)] refresh_token:String,
    #[serde(default)] token_type:String,
    #[serde(default)] expiry:Option<String>,
}
#[derive(Serialize)]
struct TokenToStore<'a> {
    access_token:&'a str,
    token_type:&'static str,
    #[serde(skip_serializing_if="str::is_empty")]
    refresh_token:&'a str,
    expiry:String,
}
pub(crate) fn stored_oauth(bytes:&[u8])->Result<OAuthToken,ProfileError> {
    let token:StoredToken=serde_json::from_slice(bytes).map_err(|_| ProfileError::Decode)?;
    if !token.token_type.is_empty() && !token.token_type.eq_ignore_ascii_case("Bearer") {
        return Err(ProfileError::Decode);
    }
    let expires_at=match token.expiry.as_deref() {
        None|Some("")|Some("0001-01-01T00:00:00Z")=>None,
        Some(text)=>Some(text.parse::<jiff::Timestamp>().map_err(|_| ProfileError::Decode)?.as_second()),
    };
    let access=Secret::from_platform(token.access_token.into_bytes()).map_err(|_| ProfileError::Decode)?;
    let refresh=if token.refresh_token.is_empty() {None} else {
        Some(Secret::from_platform(token.refresh_token.into_bytes()).map_err(|_| ProfileError::Decode)?)
    };
    Ok(OAuthToken{access,refresh,expires_at})
}
fn as_text(secret:&Secret)->Result<&str,ProfileError> {
    std::str::from_utf8(secret.bytes_for_platform()).map_err(|_| ProfileError::Decode)
}
pub(crate) fn encode_token(token:&OAuthToken)->Result<Vec<u8>,ProfileError> {
    let expiry=match token.expires_at {
        None=>"0001-01-01T00:00:00Z".to_owned(),
        Some(n)=>jiff::Timestamp::from_second(n).map_err(|_| ProfileError::Write)?.to_string(),
    };
    let stored=TokenToStore{access_token:as_text(&token.access)?,token_type:"Bearer",
        refresh_token:token.refresh.as_ref().map(as_text).transpose()?.unwrap_or(""),expiry};
    serde_json::to_vec(&stored).map_err(|_| ProfileError::Write)
}

impl SystemKeyring for DesktopKeyring {
    type Secret=SavedCredential;
    fn get(&mut self,service:&str,key:&CredentialKey)->Result<Option<Self::Secret>,ProfileError> {
        let Some(mut bytes)=read_record(service,selector(key))? else { return Ok(None); };
        if bytes.len()>MAX_RECORD { bytes.fill(0); return Err(ProfileError::Decode); }
        match key {
            CredentialKey::Password(_) => {
                if bytes.is_empty() { return Ok(None); }
                Ok(Some(SavedCredential::Password(Secret::from_platform(bytes).map_err(|_| ProfileError::Decode)?)))
            }
            CredentialKey::OAuth(_) => {
                let token=stored_oauth(&bytes);
                bytes.fill(0);
                token.map(|decoded| Some(SavedCredential::OAuth(decoded)))
            }
        }
    }
    fn put(&mut self,service:&str,key:&CredentialKey,item:&Self::Secret)->Result<(),ProfileError> {
        match (key,item) {
            (CredentialKey::Password(_),SavedCredential::Password(secret))=>
                write_record(service,selector(key),secret.bytes_for_platform()),
            (CredentialKey::OAuth(_),SavedCredential::OAuth(token))=>self.write_rotation(service,key,token),
            _=>Err(ProfileError::Credential),
        }
    }
    fn remove_if_present(&mut self,service:&str,key:&CredentialKey)->Result<(),ProfileError> {
        delete_record(service,selector(key))
    }
}
impl DesktopKeyring {
    pub fn read_imported_signer(&mut self,service:&str,thumb:&str)->Result<Option<Vec<u8>>,ProfileError> {
        if thumb.len()!=40||!thumb.bytes().all(|b| b.is_ascii_hexdigit()) {return Err(ProfileError::Credential);}
        read_record(service,&format!("smime-imported:{}",thumb.to_ascii_lowercase()))
    }
    pub fn write_password(&mut self,service:&str,key:&CredentialKey,password:&Secret)->Result<(),ProfileError> {
        if !matches!(key,CredentialKey::Password(_)) { return Err(ProfileError::Credential); }
        write_record(service,selector(key),password.bytes_for_platform())
    }
    pub fn write_rotation(&mut self,service:&str,key:&CredentialKey,token:&OAuthToken)->Result<(),ProfileError> {
        if !matches!(key,CredentialKey::OAuth(_)) { return Err(ProfileError::Credential); }
        let mut bytes=encode_token(token)?;
        let result=write_record(service,selector(key),&bytes);
        bytes.fill(0);
        result
    }
}

#[cfg(target_os="windows")]
fn desktop_entry(service:&str,key:&str)->Result<keyring::Entry,ProfileError> {
    // Windows legacy Go stores UTF8 bytes under the exact generic target
    // service:username (not keyring-rs's default username.service).
    keyring::Entry::new_with_target(&format!("{service}:{key}"),service,key)
        .map_err(|_| ProfileError::Credential)
}
#[cfg(target_os="macos")]
fn desktop_entry(service:&str,key:&str)->Result<keyring::Entry,ProfileError> {
    keyring::Entry::new(service,key).map_err(|_| ProfileError::Credential)
}
#[cfg(any(target_os="windows",target_os="macos"))]
fn read_record(service:&str,key:&str)->Result<Option<Vec<u8>>,ProfileError> {
    let bytes=match desktop_entry(service,key)?.get_secret() {
        Ok(secret)=>secret,
        Err(keyring::Error::NoEntry)=>return Ok(None),
        Err(_)=>return Err(ProfileError::Credential),
    };
    #[cfg(target_os="macos")]
    return decode_macos(bytes).map(Some);
    #[cfg(target_os="windows")]
    Ok(Some(bytes))
}
#[cfg(target_os="macos")]
fn decode_macos(mut bytes:Vec<u8>)->Result<Vec<u8>,ProfileError> {
    use base64::{Engine as _,engine::general_purpose::STANDARD};
    let decoded=if let Some(value)=bytes.strip_prefix(b"go-keyring-base64:") {
        STANDARD.decode(value).map_err(|_| ProfileError::Decode)
    } else if let Some(value)=bytes.strip_prefix(b"go-keyring-encoded:") {
        if value.len()%2!=0 { Err(ProfileError::Decode) } else {
            value.chunks_exact(2).map(|pair| {
                let hi=char::from(pair[0]).to_digit(16).ok_or(ProfileError::Decode)?;
                let lo=char::from(pair[1]).to_digit(16).ok_or(ProfileError::Decode)?;
                Ok(((hi<<4)|lo) as u8)
            }).collect()
        }
    } else { return Ok(bytes); };
    bytes.fill(0);
    decoded
}
#[cfg(target_os="macos")]
fn write_record(service:&str,key:&str,secret:&[u8])->Result<(),ProfileError> {
    use base64::{Engine as _,engine::general_purpose::STANDARD};
    let mut old_format=String::from("go-keyring-base64:");
    STANDARD.encode_string(secret,&mut old_format);
    let mut bytes=old_format.into_bytes();
    let result=desktop_entry(service,key).and_then(|entry| entry.set_secret(&bytes).map_err(|_| ProfileError::Credential));
    bytes.fill(0); result
}
#[cfg(target_os="windows")]
fn write_record(service:&str,key:&str,secret:&[u8])->Result<(),ProfileError> {
    if secret.len()>2560 { return Err(ProfileError::Credential); }
    desktop_entry(service,key)?.set_secret(secret).map_err(|_| ProfileError::Credential)
}
#[cfg(any(target_os="windows",target_os="macos"))]
fn delete_record(service:&str,key:&str)->Result<(),ProfileError> {
    match desktop_entry(service,key)?.delete_credential() {
        Ok(())|Err(keyring::Error::NoEntry)=>Ok(()),
        Err(_)=>Err(ProfileError::Credential),
    }
}

#[cfg(target_os="linux")]
mod linux {
    use super::ProfileError;
    use dbus_secret_service::{EncryptionType,SecretService};
    use std::collections::HashMap;

    fn lookup<'keys,T>(
        service:&'keys str,user:&'keys str,access:impl for<'a,'b> FnOnce(
            &'a dbus_secret_service::Collection<'b>,HashMap<&'keys str,&'keys str>,
            Option<dbus_secret_service::Item<'a>>,
        )->Result<T,ProfileError>,
    )->Result<T,ProfileError> {
        let backend=SecretService::connect_with_max_prompt_timeout(EncryptionType::Dh,30)
            .map_err(|_| ProfileError::Credential)?;
        let login=backend.get_collection_by_alias("login").map_err(|_| ProfileError::Credential)?;
        login.ensure_unlocked().map_err(|_| ProfileError::Credential)?;
        let attributes=HashMap::from([("service",service),("username",user)]);
        let mut found=login.search_items(attributes.clone()).map_err(|_| ProfileError::Credential)?;
        if found.len()>1 { return Err(ProfileError::Credential); }
        let matched=found.pop();
        if let Some(item)=&matched { item.ensure_unlocked().map_err(|_| ProfileError::Credential)?; }
        access(&login,attributes,matched)
    }
    pub fn read(service:&str,user:&str)->Result<Option<Vec<u8>>,ProfileError> {
        lookup(service,user,|_,_,matched| matched.as_ref().map(|item|
            item.get_secret().map_err(|_| ProfileError::Credential)).transpose())
    }
    pub fn write(service:&str,user:&str,secret:&[u8])->Result<(),ProfileError> {
        lookup(service,user,|login,attributes,matched| {
            if let Some(item)=matched {
                item.set_secret(secret,"text/plain").map_err(|_| ProfileError::Credential)?;
            } else {
                login.create_item("CZL Mail credential",attributes,secret,true,"text/plain")
                    .map_err(|_| ProfileError::Credential)?;
            }
            Ok(())
        })
    }
    pub fn delete(service:&str,user:&str)->Result<(),ProfileError> {
        lookup(service,user,|_,_,matched| {
            if let Some(item)=matched { item.delete().map_err(|_| ProfileError::Credential)?; }
            Ok(())
        })
    }
}
#[cfg(target_os="linux")]
use linux::{read as read_record,write as write_record,delete as delete_record};

#[cfg(not(any(target_os="linux",target_os="windows",target_os="macos")))]
fn read_record(_: &str,_:&str)->Result<Option<Vec<u8>>,ProfileError> {Err(ProfileError::Credential)}
#[cfg(not(any(target_os="linux",target_os="windows",target_os="macos")))]
fn write_record(_: &str,_:&str,_:&[u8])->Result<(),ProfileError> {Err(ProfileError::Credential)}
#[cfg(not(any(target_os="linux",target_os="windows",target_os="macos")))]
fn delete_record(_: &str,_:&str)->Result<(),ProfileError> {Err(ProfileError::Credential)}

// Portable credential port installed only by an explicitly owned native
// host. The default desktop path still uses the original system vault.
pub(crate) trait MobileVault:Send+Sync {
    fn get(&self,service:&str,key:&CredentialKey)->Result<Option<SavedCredential>,ProfileError>;
    fn write_password(&self,service:&str,key:&CredentialKey,secret:&Secret)->Result<(),ProfileError>;
    fn write_token(&self,service:&str,key:&CredentialKey,token:&OAuthToken)->Result<(),ProfileError>;
    fn remove(&self,service:&str,key:&CredentialKey)->Result<(),ProfileError>;
}
#[derive(Clone,Default)]
pub(crate) enum SessionVault {
    #[default]
    Desktop,
    Mobile(std::sync::Arc<dyn MobileVault>),
}
impl SessionVault {
    pub(crate) fn write_password(&self,service:&str,key:&CredentialKey,secret:&Secret)->Result<(),ProfileError>{
        if !matches!(key,CredentialKey::Password(_)){return Err(ProfileError::Credential);}
        match self {
            Self::Desktop=>DesktopKeyring.write_password(service,key,secret),
            Self::Mobile(port)=>port.write_password(service,key,secret),
        }
    }
    pub(crate) fn write_rotation(&self,service:&str,key:&CredentialKey,token:&OAuthToken)->Result<(),ProfileError>{
        if !matches!(key,CredentialKey::OAuth(_)){return Err(ProfileError::Credential);}
        match self {
            Self::Desktop=>DesktopKeyring.write_rotation(service,key,token),
            Self::Mobile(port)=>port.write_token(service,key,token),
        }
    }
}
impl SystemKeyring for SessionVault {
    type Secret=SavedCredential;
    fn get(&mut self,service:&str,key:&CredentialKey)->Result<Option<SavedCredential>,ProfileError>{
        match self{Self::Desktop=>DesktopKeyring.get(service,key),Self::Mobile(port)=>port.get(service,key)}
    }
    fn put(&mut self,service:&str,key:&CredentialKey,item:&SavedCredential)->Result<(),ProfileError>{
        match item{
            SavedCredential::Password(secret)=>self.write_password(service,key,secret),
            SavedCredential::OAuth(token)=>self.write_rotation(service,key,token),
        }
    }
    fn remove_if_present(&mut self,service:&str,key:&CredentialKey)->Result<(),ProfileError>{
        match self{Self::Desktop=>DesktopKeyring.remove_if_present(service,key),Self::Mobile(port)=>port.remove(service,key)}
    }
}

