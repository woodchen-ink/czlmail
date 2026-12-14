//! Native account transport policy and the legacy rotating-token lifecycle.
//! The application supplies a platform-vetted wire/credential adapter. No
//! renderer IPC, static secret, provider selection or runtime spawn here.
use crate::{
    legacy_config::{ConnectionConfig,CredentialKey},
    mail_sync::WireError,
    native_jmap::{BoundHttp,WireResponse},
    native_oauth::{ApprovedOrigins,Metadata},
    profile_session::{AuthorizedSession,LoginFailure,LoginPort},
    session_catalog::SessionResource,
    session_lifecycle::ProbeEvidence,
};
use serde_json::Value;

const SESSION_MS:u64=45_000;
const SESSION_BYTES:usize=2*1024*1024;
const TOKEN_MS:u64=30_000;
const TOKEN_BODY_BYTES:usize=64*1024;
const EXPIRY_MARGIN_SECONDS:i64=10;

pub struct Secret(Vec<u8>);
impl Secret {
    pub fn from_platform(bytes:Vec<u8>)->Result<Self,WireError> {
        if bytes.is_empty() || bytes.len()>TOKEN_BODY_BYTES { return Err(WireError::Unexpected); }
        Ok(Self(bytes))
    }
    pub fn bytes_for_platform(&self)->&[u8] { &self.0 }
}
impl Drop for Secret {
    fn drop(&mut self) { self.0.fill(0); }
}

/// Shape expected from the old platform keyring OAuth JSON decoder. The
/// platform encoder keeps the original token field names and RFC3339 expiry.
/// An unknown/invalid expiry is not equivalent to a known non-expiring token.
pub struct OAuthToken {
    pub access: Secret,
    pub refresh: Option<Secret>,
    pub expires_at: Option<i64>,
}
pub enum SavedCredential { Password(Secret), OAuth(OAuthToken) }

pub enum NativeAuth<'a> { None, Basic {username:&'a str,password:&'a Secret}, Bearer(&'a Secret) }
pub enum NativeBody<'a> { None, Json(&'a Value), Refresh {
    public_client_id:&'a str, token:&'a Secret,
}}
#[derive(Clone,Copy)]
pub enum Method { Get, Post }
pub struct NativeRequest<'a> {
    pub method:Method,pub endpoint:&'a str,pub auth:NativeAuth<'a>,pub body:NativeBody<'a>,
    pub timeout_ms:u64,pub response_bytes:usize,
}
pub struct NativeReply { pub status:u16,pub body:Vec<u8> }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum TokenFailure { Unavailable, Rejected, WrongOwner, InvalidResponse }
pub enum RefreshReply { Rotated(OAuthToken), InvalidGrant, Unavailable }

/// Must enforce DNS/address+TLS policy, no redirects, no executable content,
/// bounded decoded response before allocation, OS credential abstraction,
/// and live generation cancellation before IO. Mail request/response bodies,
/// refresh material and Authorization headers are not logged.
pub trait NativeSecurePort {
    fn active(&self,sign_in:&str,generation:u64)->bool;
    fn unix_seconds(&self)->i64;
    fn send(
        &mut self,sign_in:&str,generation:u64,request:NativeRequest<'_>,
    )->Result<NativeReply,WireError>;
    /// The platform decodes secrets locally. Only an exact trusted provider's
    /// invalid_grant response may map to InvalidGrant.
    fn refresh(
        &mut self,sign_in:&str,generation:u64,request:NativeRequest<'_>,
    )->Result<RefreshReply,WireError>;
    /// Persist the token rollover synchronously only while the same route
    /// owns the keyring record. Backend validates service/key and redact logs.
    fn save_password(
        &mut self,sign_in:&str,generation:u64,service:&str,key:&CredentialKey,password:&Secret,
    )->Result<(),TokenFailure>;
    fn save_rotation(
        &mut self,sign_in:&str,generation:u64,service:&str,key:&CredentialKey,token:&OAuthToken,
    )->Result<(),TokenFailure>;
}

pub trait SecurePortFactory {
    type Port:NativeSecurePort;
    /// The existing trusted native owner binds cancellation and authorizes
    /// origins. Neither repository config nor a renderer can open this port.
    fn for_restore(
        &mut self,sign_in:&str,generation:u64,allowed:&ApprovedOrigins,
        config:&ConnectionConfig,
    )->Result<Self::Port,LoginFailure>;
    fn retire_and_drain(&mut self,sign_in:&str);
    /// Discover only allowed issuer endpoints. No credential gets sent during
    /// discovery; selected token origin needs its own owner approval.
    fn discover_saved_issuer(
        &mut self,config:&ConnectionConfig,allowed:&ApprovedOrigins,
    )->Result<Metadata,LoginFailure>;
}

struct RotatingToken {
    current:OAuthToken, token_endpoint: Option<String>, client_id:String,
    service:String, key:CredentialKey, stale:bool, persist_pending:bool,may_persist:bool,
}
impl RotatingToken {
    fn mark_stale(&mut self) { self.stale=true; }
    fn valid(&self,now:i64)->bool {
        !self.stale && self.current.expires_at.is_none_or(|n| n>now.saturating_add(EXPIRY_MARGIN_SECONDS))
    }
    fn refresh_if_needed(
        &mut self,port:&mut impl NativeSecurePort,prefix:&str,generation:u64,allowed:&ApprovedOrigins,
    )->Result<(),TokenFailure> {
        if !port.active(prefix,generation) { return Err(TokenFailure::WrongOwner); }
        if self.valid(port.unix_seconds()) { return Ok(()); }
        let refresh=self.current.refresh.as_ref().ok_or(TokenFailure::Rejected)?;
        let endpoint=self.token_endpoint.as_deref().ok_or(TokenFailure::Unavailable)?;
        allowed.endpoint(endpoint).map_err(|_| TokenFailure::WrongOwner)?;
        let reply=port.refresh(prefix,generation,NativeRequest {
            method:Method::Post,endpoint,auth:NativeAuth::None,
            body:NativeBody::Refresh {public_client_id:&self.client_id,token:refresh},
            timeout_ms:TOKEN_MS,response_bytes:TOKEN_BODY_BYTES,
        }).map_err(|_| TokenFailure::Unavailable)?;
        let mut rotated=match reply {
            RefreshReply::Rotated(token)=>token,
            RefreshReply::InvalidGrant=>return Err(TokenFailure::Rejected),
            RefreshReply::Unavailable=>return Err(TokenFailure::Unavailable),
        };
        if !port.active(prefix,generation) { return Err(TokenFailure::WrongOwner); }
        // A refresh response can omit its refresh_token; continue using the
        // old one only when this same operation succeeded.
        if rotated.refresh.is_none() { rotated.refresh=self.current.refresh.take(); }
        self.persist_pending=self.may_persist && port.save_rotation(prefix,generation,&self.service,&self.key,&rotated).is_err();
        self.current=rotated;
        self.stale=false;
        Ok(())
    }
}

enum Credential { Password {user:String,pass:Secret}, OAuth(RotatingToken) }

pub struct AuthenticatedNative<P> {
    port:P, allowed:ApprovedOrigins, prefix:String, generation:u64,
    email_session:String, credential:Credential,
}
impl<P:NativeSecurePort> AuthenticatedNative<P> {
    fn credentials(&mut self)->Result<(),TokenFailure> {
        if !self.port.active(&self.prefix,self.generation) { return Err(TokenFailure::WrongOwner); }
        match &mut self.credential {
            Credential::Password {..}=>Ok(()),
            Credential::OAuth(token)=>token.refresh_if_needed(&mut self.port,&self.prefix,self.generation,&self.allowed),
        }
    }
    fn auth_request(
        &mut self,method:Method,endpoint:&str,body:NativeBody<'_>,timeout_ms:u64,response_bytes:usize,
    )->Result<NativeReply,LoginFailure> {
        self.allowed.endpoint(endpoint).map_err(|_| LoginFailure::Unavailable)?;
        self.credentials().map_err(|e| match e {
            TokenFailure::Rejected=>LoginFailure::Confirmed(ProbeEvidence::OAuthRefreshRejected),
            _=>LoginFailure::Unavailable,
        })?;
        // Split borrows explicitly to keep plaintext scoped to this operation.
        let auth=match &self.credential {
            Credential::Password{user,pass}=>NativeAuth::Basic{username:user,password:pass},
            Credential::OAuth(token)=>NativeAuth::Bearer(&token.current.access),
        };
        let result=self.port.send(&self.prefix,self.generation,NativeRequest {
            method,endpoint,auth,body,timeout_ms,response_bytes,
        }).map_err(|_| LoginFailure::Unavailable)?;
        if !self.port.active(&self.prefix,self.generation) || result.body.len()>response_bytes {
            return Err(LoginFailure::Unavailable);
        }
        Ok(result)
    }
    /// No credential lease can bypass the bound generation. A 401 on a
    /// non-idempotent JMAP method is never automatically replayed.
    pub fn probe_session(&mut self)->Result<SessionResource,LoginFailure> {
        let endpoint=self.email_session.clone();
        let mut raw=self.auth_request(Method::Get,&endpoint,NativeBody::None,SESSION_MS,SESSION_BYTES)?;
        if raw.status==401 && let Credential::OAuth(token)=&mut self.credential {
            token.mark_stale();
            raw=self.auth_request(Method::Get,&endpoint,NativeBody::None,SESSION_MS,SESSION_BYTES)?;
        }
        if raw.status!=200 {
            return Err(LoginFailure::Confirmed(ProbeEvidence::SessionStatus(raw.status)));
        }
        SessionResource::decode(&raw.body,&self.allowed).map_err(|_| LoginFailure::Unavailable)
    }
    pub fn persist_authenticated(
        &mut self,service:&str,key:&CredentialKey,
    )->Result<(),TokenFailure> {
        if !self.port.active(&self.prefix,self.generation) { return Err(TokenFailure::WrongOwner); }
        match (&self.credential,key) {
            (Credential::Password{pass,..},CredentialKey::Password(_))=>
                self.port.save_password(&self.prefix,self.generation,service,key,pass),
            (Credential::OAuth(token),CredentialKey::OAuth(_))=>
                self.port.save_rotation(&self.prefix,self.generation,service,key,&token.current),
            _=>Err(TokenFailure::WrongOwner),
        }
    }
    pub fn note_auth_rejected(&mut self) {
        if let Credential::OAuth(token)=&mut self.credential { token.mark_stale(); }
    }
    pub fn enable_durable_rotation(&mut self) {
        if let Credential::OAuth(token)=&mut self.credential { token.may_persist=true; }
    }
    pub fn session_endpoint(&self)->&str { &self.email_session }
    pub fn persist_pending(&self)->bool {
        matches!(&self.credential,Credential::OAuth(token) if token.persist_pending)
    }
}

impl<P:NativeSecurePort> BoundHttp for AuthenticatedNative<P> {
    fn post(
        &mut self,sign_in:&str,generation:u64,endpoint:&str,body:&Value,
        timeout_ms:u64,max_response_bytes:usize,
    )->Result<WireResponse,WireError> {
        if self.prefix!=sign_in || self.generation!=generation { return Err(WireError::Stopped); }
        let result=self.auth_request(Method::Post,endpoint,NativeBody::Json(body),timeout_ms,max_response_bytes)
            .map_err(|failure| match failure {
                LoginFailure::Confirmed(ProbeEvidence::OAuthRefreshRejected)=>WireError::Unauthorized,
                _=>WireError::Unavailable,
            })?;
        if result.status==401 && let Credential::OAuth(token)=&mut self.credential { token.mark_stale(); }
        Ok(WireResponse {status:result.status,body:result.body})
    }
}

pub struct RestoredNative<P> { pub transport:AuthenticatedNative<P>, pub initial_resource:SessionResource }
pub struct NativeLogin<F> { pub factory:F,pub keyring_service:String }
impl<F:SecurePortFactory> NativeLogin<F> {
    pub fn probe_credential(
        &mut self,sign_in:&str,generation:u64, config:&ConnectionConfig,
        allowed:&ApprovedOrigins,secret:SavedCredential,may_persist:bool,
    )->Result<AuthorizedSession<RestoredNative<F::Port>>,LoginFailure> {
        allowed.endpoint(&config.session_endpoint).map_err(|_| LoginFailure::Unavailable)?;
        let credential=match (config.auth_method.as_str(),secret) {
            ("password",SavedCredential::Password(pass))=>{
                if config.username.is_empty() || config.username.contains(':') { return Err(LoginFailure::Unavailable); }
                Credential::Password{user:config.username.clone(),pass}
            },
            (method,SavedCredential::OAuth(token)) if method.is_empty() || method=="oauth"=>{
                // A transient discovery failure still permits the valid stored
                // access token; do not invent a refresh endpoint or fallback.
                let metadata=self.factory.discover_saved_issuer(config,allowed).ok();
                if metadata.as_ref().is_some_and(|m| m.issuer()!=config.issuer) {
                    return Err(LoginFailure::Unavailable);
                }
                let endpoint=metadata.as_ref().map(|m| m.token_endpoint().to_owned());
                let key=config.credential_key(sign_in).ok_or(LoginFailure::Unavailable)?;
                Credential::OAuth(RotatingToken {current:token,token_endpoint:endpoint,client_id:config.client_id.clone(),
                    service:self.keyring_service.clone(),key,stale:false,persist_pending:false,may_persist})
            }
            _=>return Err(LoginFailure::Unavailable),
        };
        let port=self.factory.for_restore(sign_in,generation,allowed,config)?;
        let mut transport=AuthenticatedNative {
            port,allowed:allowed.clone(),prefix:sign_in.to_owned(),generation,
            email_session:config.session_endpoint.clone(),credential,
        };
        let initial_resource=transport.probe_session()?;
        Ok(AuthorizedSession {
            server_username:initial_resource.username.clone(),ready_for_sync:false,
            approved_session_endpoint:config.session_endpoint.clone(),
            client:RestoredNative{transport,initial_resource},
        })
    }
}
impl<F:SecurePortFactory> LoginPort<SavedCredential> for NativeLogin<F> {
    type Client=RestoredNative<F::Port>;
    fn restore(
        &mut self,sign_in:&str,generation:u64,config:&ConnectionConfig,allowed:&ApprovedOrigins,
        secret:SavedCredential,
    )->Result<AuthorizedSession<Self::Client>,LoginFailure> {
        self.probe_credential(sign_in,generation,config,allowed,secret,true)
    }
    fn retire(&mut self,sign_in:&str) { self.factory.retire_and_drain(sign_in); }
}


/// The native platform returns a generation-cancellable stream from the same
/// no-redirect authenticated session as JSON JMAP. Not a renderer server.
pub trait NativeBlobPort:NativeSecurePort {
    type Reader:std::io::Read;
    fn open_blob(
        &mut self,sign_in:&str,generation:u64,endpoint:&str,auth:NativeAuth<'_>,
        max_body_bytes:u64,
    )->Result<NativeDownload<Self::Reader>,WireError>;
    fn upload_blob(
        &mut self,sign_in:&str,generation:u64,endpoint:&str,auth:NativeAuth<'_>,mime:&str,
        content_length:u64,source:Box<dyn std::io::Read+Send>,max_response_bytes:usize,
    )->Result<NativeReply,WireError>;
}
pub struct NativeDownload<R> {pub status:u16,pub content_length:Option<u64>,pub stream:R}

impl<P:NativeBlobPort> AuthenticatedNative<P> {
    pub fn start_blob_download(
        &mut self,download:&crate::native_blob::DownloadPlan,
    )->Result<NativeDownload<P::Reader>,crate::native_blob::BlobError> {
        use crate::native_blob::{BlobError,map_wire};
        if download.sign_in()!=self.prefix || download.generation()!=self.generation {
            return Err(BlobError::WrongRoute);
        }
        self.allowed.endpoint(download.url()).map_err(|_| BlobError::WrongOrigin)?;
        self.credentials().map_err(|_| BlobError::Stopped)?;
        let auth=match &self.credential {
            Credential::Password{user,pass}=>NativeAuth::Basic{username:user,password:pass},
            Credential::OAuth(token)=>NativeAuth::Bearer(&token.current.access),
        };
        let response=self.port.open_blob(&self.prefix,self.generation,download.url(),auth,download.max_bytes())
            .map_err(map_wire)?;
        if response.status==401 && let Credential::OAuth(token)=&mut self.credential { token.mark_stale(); }
        if response.status!=200 { return Err(BlobError::Transfer); }
        if !self.port.active(&self.prefix,self.generation) {
            return Err(BlobError::Stopped);
        }
        if response.content_length.is_some_and(|size| size>download.max_bytes()) { return Err(BlobError::Limit); }
        Ok(response)
    }

    /// The owner chooses an immutable picker-held file/synthetic bytes and
    /// ensures cancellation; it must not pass a live mutable path from IPC.
    pub fn send_blob_upload(
        &mut self,plan:&crate::native_blob::UploadPlan,source:Box<dyn std::io::Read+Send>,
    )->Result<crate::native_blob::UploadedBlob,crate::native_blob::BlobError> {
        use crate::native_blob::{BlobError,map_wire};
        if plan.sign_in()!=self.prefix || plan.generation()!=self.generation {
            return Err(BlobError::WrongRoute);
        }
        self.allowed.endpoint(plan.url()).map_err(|_| BlobError::WrongOrigin)?;
        self.credentials().map_err(|_| BlobError::Stopped)?;
        let auth=match &self.credential {
            Credential::Password{user,pass}=>NativeAuth::Basic{username:user,password:pass},
            Credential::OAuth(token)=>NativeAuth::Bearer(&token.current.access),
        };
        let count=std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let bounded=CountedUpload {source:std::io::Read::take(source,plan.content_length()),count:count.clone()};
        let response=self.port.upload_blob(&self.prefix,self.generation,plan.url(),auth,plan.content_type(),
            plan.content_length(),Box::new(bounded),64<<10).map_err(map_wire)?;
        if response.status==401 && let Credential::OAuth(token)=&mut self.credential { token.mark_stale(); }
        if !self.port.active(&self.prefix,self.generation) { return Err(BlobError::Stopped); }
        if count.load(std::sync::atomic::Ordering::Acquire)!=plan.content_length() { return Err(BlobError::Transfer); }
        plan.decode(response.status,&response.body)
    }

    pub fn approved_origins(&self)->&ApprovedOrigins { &self.allowed }
}


struct CountedUpload {
    source:std::io::Take<Box<dyn std::io::Read+Send>>,
    count:std::sync::Arc<std::sync::atomic::AtomicU64>,
}
impl std::io::Read for CountedUpload {
    fn read(&mut self,buffer:&mut [u8])->std::io::Result<usize> {
        let n=std::io::Read::read(&mut self.source,buffer)?;
        self.count.fetch_add(n as u64,std::sync::atomic::Ordering::Release);
        Ok(n)
    }
}


pub trait NativePushPort:NativeSecurePort {
    type EventReader:std::io::Read+Send;
    fn open_event_source(
        &mut self,sign_in:&str,generation:u64,endpoint:&str,auth:NativeAuth<'_>,
    )->Result<Self::EventReader,WireError>;
}
impl<P:NativePushPort> AuthenticatedNative<P> {
    pub fn listen_mail_events(
        &mut self,endpoint:&str,generation:u64,
    )->Result<P::EventReader,WireError> {
        if generation!=self.generation { return Err(WireError::Stopped); }
        self.allowed.endpoint(endpoint).map_err(|_| WireError::Stopped)?;
        self.credentials().map_err(|_| WireError::Unauthorized)?;
        let auth=match &self.credential {
            Credential::Password{user,pass}=>NativeAuth::Basic{username:user,password:pass},
            Credential::OAuth(token)=>NativeAuth::Bearer(&token.current.access),
        };
        let result=self.port.open_event_source(&self.prefix,self.generation,endpoint,auth);
        if matches!(&result,Err(WireError::Unauthorized)) && let Credential::OAuth(token)=&mut self.credential {
            token.mark_stale();
        }
        result
    }
}
