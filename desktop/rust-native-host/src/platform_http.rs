//! Concrete desktop HTTPS client for the Rust migration candidate.
//! Only an independently approved, DNS-pinned origin can receive credentials.
//! Worker-owned blocking I/O stays off Tauri's renderer/runtime thread.
use crate::platform_keyring::SessionVault;
use czlmail_core::{
    legacy_config::{ConnectionConfig,CredentialKey},mail_sync::WireError,
    native_auth_client::{Method,NativeAuth,NativeBlobPort,NativeBody,NativeDownload,NativeReply,NativeRequest,
        NativeSecurePort,OAuthToken,RefreshReply,Secret,SecurePortFactory,TokenFailure},
    native_oauth::{ApprovedOrigins,Metadata,Origin},profile_session::LoginFailure,
};
use reqwest::{Url,blocking::{Body,Client,RequestBuilder,Response},header::{ACCEPT,CONTENT_TYPE}};
use serde::Deserialize;
use std::{
    collections::{BTreeMap,HashMap},io::{self,Read},net::{IpAddr,SocketAddr},
    sync::{Arc,Mutex,atomic::{AtomicBool,Ordering}},time::{Duration,SystemTime,UNIX_EPOCH},
};

const TRANSFER_MS:u64=120_000;
const MAX_GRANT:usize=64<<10;
const MAX_APPROVED_HOSTS:usize=16;

/// Obtained from trusted native server setup/owner confirmation, never from
/// mail content, the renderer, automatic delegation metadata, or config alone.
pub struct PinnedHosts(BTreeMap<String,Vec<SocketAddr>>);
impl PinnedHosts {
    pub fn approved(routes:Vec<(String,Vec<SocketAddr>)>,allowed:&ApprovedOrigins)->Result<Self,WireError> {
        if routes.is_empty() || routes.len()>MAX_APPROVED_HOSTS { return Err(WireError::Stopped); }
        let mut entries=BTreeMap::new();
        for (root,addresses) in routes {
            allowed.endpoint(&root).map_err(|_| WireError::Stopped)?;
            let url=Url::parse(&root).map_err(|_| WireError::Stopped)?;
            let host=url.host_str().ok_or(WireError::Stopped)?.to_ascii_lowercase();
            let port=url.port_or_known_default().ok_or(WireError::Stopped)?;
            if url.username().is_empty() && url.password().is_none()
                && url.scheme()=="https" && addresses.len()<=16 && !addresses.is_empty()
                && addresses.iter().all(|addr| allowed_ip(addr.ip()) && addr.port()==port)
            {
                let normalized_host=host.trim_matches(['[',']']);
                if let Ok(literal)=normalized_host.parse::<IpAddr>() &&
                    addresses.iter().any(|addr| addr.ip()!=literal) { return Err(WireError::Stopped); }
                // All approved URLs for a hostname use the same resolved IP
                // set. Explicit ports remain part of ApprovedOrigins policy.
                if entries.insert(host,addresses).is_some() { return Err(WireError::Stopped); }
            } else { return Err(WireError::Stopped); }
        }
        Ok(Self(entries))
    }
    fn client(&self)->Result<Client,WireError> {
        let mut builder=Client::builder().https_only(true).no_proxy()
            .redirect(reqwest::redirect::Policy::none()).retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(12)).timeout(Duration::from_secs(45))
            .user_agent("CZL Mail");
        for (domain,addresses) in &self.0 { builder=builder.resolve_to_addrs(domain,addresses); }
        builder.build().map_err(|_| WireError::Unavailable)
    }
    fn url(&self,endpoint:&str,allowed:&ApprovedOrigins)->Result<Url,WireError> {
        allowed.endpoint(endpoint).map_err(|_| WireError::Stopped)?;
        let url=Url::parse(endpoint).map_err(|_| WireError::Unexpected)?;
        let host=url.host_str().ok_or(WireError::Unexpected)?.to_ascii_lowercase();
        if url.scheme()!="https" || !url.username().is_empty() || url.password().is_some()
            || !self.0.contains_key(&host) { return Err(WireError::Stopped); }
        Ok(url)
    }
}
fn allowed_ip(ip:IpAddr)->bool {
    match ip {
        IpAddr::V4(v)=>{
            let [a,b,c,_]=v.octets();
            !(v.is_private() || v.is_loopback() || v.is_link_local() || v.is_multicast()
                || a==0 || a>=224 || (a==100 && (64..128).contains(&b))
                || (a==192 && b==0) || (a==192 && b==88 && c==99)
                || v.is_documentation() || (a==198 && (b==18 || b==19)))
        }
        IpAddr::V6(v)=>{
            if let Some(v4)=v.to_ipv4_mapped() { return allowed_ip(IpAddr::V4(v4)); }
            let words=v.segments();
            // Global unicast only, not documentation/Teredo or NAT64 prefix.
            (words[0]&0xe000)==0x2000 && words[0]!=0x2002 && !(words[0]==0x2001 && matches!(words[1],0|0x0db8))
        }
    }
}

type Epochs=Arc<Mutex<HashMap<(String,u64),Arc<AtomicBool>>>>;
pub(crate) trait NativeAuthorizationBrowser:Send+Sync {
    fn open(&self,url:&str,allowed:&ApprovedOrigins)->Result<(),crate::native_login_flow::LoginError>;
    fn close(&self);
}
#[derive(Clone)]
pub struct DesktopHttpFactory {
    pins:Arc<PinnedHosts>,epochs:Epochs,vault:SessionVault,browser:Option<Arc<dyn NativeAuthorizationBrowser>>,
}
impl DesktopHttpFactory {
    pub fn new(pins:PinnedHosts)->Self {
        Self::with_vault(pins,SessionVault::Desktop)
    }
    pub(crate) fn with_vault(pins:PinnedHosts,vault:SessionVault)->Self {
        Self::with_native(pins,vault,None)
    }
    pub(crate) fn with_native(pins:PinnedHosts,vault:SessionVault,browser:Option<Arc<dyn NativeAuthorizationBrowser>>)->Self {
        Self{pins:Arc::new(pins),epochs:Arc::new(Mutex::new(HashMap::new())),vault,browser}
    }
    pub(crate) fn open_authorization(&self,url:&str,allowed:&ApprovedOrigins)
        ->Result<AuthorizationBrowser<'_>,crate::native_login_flow::LoginError>{
        use crate::native_login_flow::LoginError;
        allowed.endpoint(url).map_err(|_|LoginError::Config)?;
        if let Some(browser)=&self.browser{browser.open(url,allowed)?;}
        else{webbrowser::open(url).map_err(|_|LoginError::Browser)?;}
        Ok(AuthorizationBrowser(self.browser.as_deref()))
    }
    pub fn revoke(&mut self,prefix:&str,generation:u64) {
        if let Ok(mut slots)=self.epochs.lock() {
            if let Some(slot)=slots.remove(&(prefix.to_owned(),generation)) {
                slot.store(false,Ordering::Release);
            }
        }
    }
}
pub(crate) struct AuthorizationBrowser<'a>(Option<&'a dyn NativeAuthorizationBrowser>);
impl Drop for AuthorizationBrowser<'_>{
    fn drop(&mut self){if let Some(browser)=self.0{browser.close();}}
}
pub struct DesktopHttp {
    client:Client,pins:Arc<PinnedHosts>,allowed:ApprovedOrigins,prefix:String,generation:u64,
    active:Arc<AtomicBool>,epochs:Epochs,vault:SessionVault,
}
impl Drop for DesktopHttp {
    fn drop(&mut self) {
        self.active.store(false,Ordering::Release);
        if let Ok(mut epochs)=self.epochs.lock() {
            epochs.remove(&(self.prefix.clone(),self.generation));
        }
    }
}
impl SecurePortFactory for DesktopHttpFactory {
    type Port=DesktopHttp;
    fn for_restore(
        &mut self,sign_in:&str,generation:u64,allowed:&ApprovedOrigins,cfg:&ConnectionConfig,
    )->Result<DesktopHttp,LoginFailure> {
        self.pins.url(&cfg.session_endpoint,allowed).map_err(|_| LoginFailure::Unavailable)?;
        let client=self.pins.client().map_err(|_| LoginFailure::Unavailable)?;
        let active=Arc::new(AtomicBool::new(true));
        let mut slots=self.epochs.lock().map_err(|_| LoginFailure::Unavailable)?;
        let key=(sign_in.to_owned(),generation);
        if slots.contains_key(&key) { return Err(LoginFailure::Unavailable); }
        slots.insert(key,Arc::clone(&active));
        drop(slots);
        Ok(DesktopHttp {client,pins:Arc::clone(&self.pins),allowed:allowed.clone(),
            prefix:sign_in.to_owned(),generation,active,epochs:Arc::clone(&self.epochs),vault:self.vault.clone()})
    }
    fn retire_and_drain(&mut self,sign_in:&str) {
        // The single worker owns synchronous requests, so reaching this
        // branch means none is currently in a credential write. Open
        // stream leases share the same atomics and refuse another read.
        if let Ok(mut slots)=self.epochs.lock() {
            slots.retain(|(prefix,_),flag| {
                if prefix==sign_in { flag.store(false,Ordering::Release); false } else {true}
            });
        }
    }
    fn discover_saved_issuer(
        &mut self,cfg:&ConnectionConfig,allowed:&ApprovedOrigins,
    )->Result<Metadata,LoginFailure> {
        let issuer=Origin::normalize(&cfg.issuer).map_err(|_| LoginFailure::Unavailable)?;
        allowed.endpoint(&cfg.issuer).map_err(|_| LoginFailure::Unavailable)?;
        let client=self.pins.client().map_err(|_| LoginFailure::Unavailable)?;
        for address in issuer.discovery_order() {
            let endpoint=self.pins.url(&address,allowed).map_err(|_| LoginFailure::Unavailable)?;
            let output=client.get(endpoint).header(ACCEPT,"application/json")
                .timeout(Duration::from_millis(10_000)).send();
            let Ok(response)=output else { continue; };
            if response.status().as_u16()!=200 { continue; }
            let Ok(reply)=read_reply(response,MAX_GRANT) else { continue; };
            if let Ok(metadata)=Metadata::decode(&reply.body,allowed) {
                if metadata.issuer()==cfg.issuer { return Ok(metadata); }
            }
        }
        Err(LoginFailure::Unavailable)
    }
}
impl DesktopHttp {
    fn request(
        &self,sign_in:&str,generation:u64,method:Method,endpoint:&str,auth:NativeAuth<'_>,timeout_ms:u64,
    )->Result<RequestBuilder,WireError> {
        if !self.active(sign_in,generation) || timeout_ms==0 { return Err(WireError::Stopped); }
        let endpoint=self.pins.url(endpoint,&self.allowed)?;
        let method=match method {Method::Get=>reqwest::Method::GET,Method::Post=>reqwest::Method::POST};
        let request=self.client.request(method,endpoint).timeout(Duration::from_millis(timeout_ms.min(TRANSFER_MS)));
        match auth {
            NativeAuth::None=>Ok(request),
            NativeAuth::Basic{username,password}=>Ok(request.basic_auth(username,Some(auth_text(password)?))),
            NativeAuth::Bearer(secret)=>Ok(request.bearer_auth(auth_text(secret)?)),
        }
    }
}
fn auth_text(secret:&Secret)->Result<&str,WireError> {
    let text=std::str::from_utf8(secret.bytes_for_platform()).map_err(|_| WireError::Unexpected)?;
    if text.bytes().any(|b| b.is_ascii_control()) { return Err(WireError::Unexpected); }
    Ok(text)
}
fn read_reply(response:Response,max:usize)->Result<NativeReply,WireError> {
    let status=response.status().as_u16();
    if response.content_length().is_some_and(|len| len>max as u64) { return Err(WireError::Unexpected); }
    let mut body=Vec::with_capacity(max.min(16*1024));
    response.take((max as u64).saturating_add(1)).read_to_end(&mut body).map_err(|_| WireError::Unavailable)?;
    if body.len()>max { return Err(WireError::Unexpected); }
    Ok(NativeReply {status,body})
}
impl NativeSecurePort for DesktopHttp {
    fn active(&self,sign_in:&str,generation:u64)->bool {
        self.prefix==sign_in && self.generation==generation && self.active.load(Ordering::Acquire)
    }
    fn unix_seconds(&self)->i64 {
        SystemTime::now().duration_since(UNIX_EPOCH).ok().and_then(|d| i64::try_from(d.as_secs()).ok())
            .unwrap_or(0)
    }
    fn send(
        &mut self,sign_in:&str,generation:u64,request:NativeRequest<'_>,
    )->Result<NativeReply,WireError> {
        let builder=self.request(sign_in,generation,request.method,request.endpoint,request.auth,request.timeout_ms)?
            .header(ACCEPT,"application/json");
        let builder=match request.body {
            NativeBody::None=>builder,
            NativeBody::Json(value)=>builder.json(value),
            NativeBody::Refresh {..}=>return Err(WireError::Unexpected),
        };
        let reply=read_reply(builder.send().map_err(|_| WireError::Unavailable)?,request.response_bytes)?;
        if !self.active(sign_in,generation) { return Err(WireError::Stopped); }
        Ok(reply)
    }
    fn refresh(
        &mut self,sign_in:&str,generation:u64,request:NativeRequest<'_>,
    )->Result<RefreshReply,WireError> {
        let NativeBody::Refresh{public_client_id,token}=request.body else { return Err(WireError::Unexpected); };
        if !matches!(request.auth,NativeAuth::None) || !matches!(request.method,Method::Post) {
            return Err(WireError::Unexpected);
        }
        let builder=self.request(sign_in,generation,Method::Post,request.endpoint,NativeAuth::None,request.timeout_ms)?
            .header(ACCEPT,"application/json")
            .form(&[("grant_type","refresh_token"),("client_id",public_client_id),("refresh_token",auth_text(token)?)]);
        let mut reply=read_reply(builder.send().map_err(|_| WireError::Unavailable)?,request.response_bytes.min(MAX_GRANT))?;
        if !self.active(sign_in,generation) { reply.body.fill(0); return Err(WireError::Stopped); }
        let decoded=decode_grant(reply.status,&reply.body,self.unix_seconds());
        reply.body.fill(0);
        decoded
    }
    fn save_password(
        &mut self,sign_in:&str,generation:u64,service:&str,key:&CredentialKey,password:&Secret,
    )->Result<(),TokenFailure> {
        let epochs=self.epochs.lock().map_err(|_| TokenFailure::WrongOwner)?;
        if !self.active(sign_in,generation) || epochs.keys().any(|(prefix,number)|
            prefix==sign_in && *number>generation) { return Err(TokenFailure::WrongOwner); }
        self.vault.write_password(service,key,password).map_err(|_| TokenFailure::Unavailable)
    }
    fn save_rotation(
        &mut self,sign_in:&str,generation:u64,service:&str,key:&CredentialKey,token:&OAuthToken,
    )->Result<(),TokenFailure> {
        // Hold the registry permit across secure persistence; revoked
        // generations cannot overwrite the latest keyring item after logout.
        let epochs=self.epochs.lock().map_err(|_| TokenFailure::WrongOwner)?;
        if !self.active(sign_in,generation) || epochs.keys().any(|(prefix,number)|
            prefix==sign_in && *number>generation) { return Err(TokenFailure::WrongOwner); }
        self.vault.write_rotation(service,key,token).map_err(|_| TokenFailure::Unavailable)
    }
}
#[derive(Deserialize)]
struct Grant<'a> {
    #[serde(default)] error:Option<&'a str>,
    #[serde(default)] access_token:Option<&'a str>,
    #[serde(default)] refresh_token:Option<&'a str>,
    #[serde(default)] token_type:Option<&'a str>,
    #[serde(default)] expires_in:Option<u64>,
}
fn decode_grant(status:u16,body:&[u8],now:i64)->Result<RefreshReply,WireError> {
    let Ok(grant)=serde_json::from_slice::<Grant<'_>>(body) else { return Ok(RefreshReply::Unavailable); };
    if (status==400 || status==401) && grant.error==Some("invalid_grant") {
        return Ok(RefreshReply::InvalidGrant);
    }
    if status!=200 || grant.error.is_some() || now<=0 ||
        grant.token_type.is_some_and(|kind| !kind.eq_ignore_ascii_case("Bearer")) {
        return Ok(RefreshReply::Unavailable);
    }
    let access=grant.access_token.ok_or(WireError::Unexpected).and_then(|text| Secret::from_platform(text.as_bytes().to_vec()))?;
    let refresh=grant.refresh_token.filter(|s| !s.is_empty()).map(|s|
        Secret::from_platform(s.as_bytes().to_vec())).transpose()?;
    let expires_at=grant.expires_in.and_then(|n| i64::try_from(n).ok()).and_then(|n| now.checked_add(n));
    if grant.expires_in.is_some() && expires_at.is_none() { return Err(WireError::Unexpected); }
    Ok(RefreshReply::Rotated(OAuthToken {access,refresh,expires_at}))
}

pub struct CancellableRead { lease:Arc<AtomicBool>,response:Response }
impl Read for CancellableRead {
    fn read(&mut self,out:&mut [u8])->io::Result<usize> {
        if !self.lease.load(Ordering::Acquire) { return Err(io::Error::from(io::ErrorKind::ConnectionAborted)); }
        let n=self.response.read(out)?;
        if !self.lease.load(Ordering::Acquire) { return Err(io::Error::from(io::ErrorKind::ConnectionAborted)); }
        Ok(n)
    }
}
impl NativeBlobPort for DesktopHttp {
    type Reader=CancellableRead;
    fn open_blob(
        &mut self,sign_in:&str,generation:u64,endpoint:&str,auth:NativeAuth<'_>,max_body_bytes:u64,
    )->Result<NativeDownload<Self::Reader>,WireError> {
        let response=self.request(sign_in,generation,Method::Get,endpoint,auth,TRANSFER_MS)?
            .send().map_err(|_| WireError::Unavailable)?;
        let status=response.status().as_u16();
        let content_length=response.content_length();
        if content_length.is_some_and(|len| len>max_body_bytes) { return Err(WireError::Unexpected); }
        if !self.active(sign_in,generation) { return Err(WireError::Stopped); }
        Ok(NativeDownload {status,content_length,stream:CancellableRead {lease:Arc::clone(&self.active),response}})
    }
    fn upload_blob(
        &mut self,sign_in:&str,generation:u64,endpoint:&str,auth:NativeAuth<'_>,mime:&str,
        content_length:u64,source:Box<dyn Read+Send>,max_response_bytes:usize,
    )->Result<NativeReply,WireError> {
        let body=Body::sized(source,content_length);
        let response=self.request(sign_in,generation,Method::Post,endpoint,auth,TRANSFER_MS)?
            .header(CONTENT_TYPE,mime).header(ACCEPT,"application/json").body(body)
            .send().map_err(|_| WireError::Unavailable)?;
        let reply=read_reply(response,max_response_bytes)?;
        if !self.active(sign_in,generation) { return Err(WireError::Stopped); }
        Ok(reply)
    }
}


impl DesktopHttpFactory {
    pub fn fetch_oauth_metadata(
        &self,endpoint:&str,allowed:&ApprovedOrigins,
    )->Result<(u16,Vec<u8>),WireError> {
        let endpoint=self.pins.url(endpoint,allowed)?;
        let response=self.pins.client()?.get(endpoint).header(ACCEPT,"application/json")
            .timeout(Duration::from_secs(10)).send().map_err(|_| WireError::Unavailable)?;
        let reply=read_reply(response,MAX_GRANT)?;
        Ok((reply.status,reply.body))
    }
    pub fn register_oauth(
        &self,endpoint:&str,body:&serde_json::Value,allowed:&ApprovedOrigins,
    )->Result<(u16,Vec<u8>),WireError> {
        let endpoint=self.pins.url(endpoint,allowed)?;
        let response=self.pins.client()?.post(endpoint).header(ACCEPT,"application/json")
            .timeout(Duration::from_secs(20)).json(body).send().map_err(|_| WireError::Unavailable)?;
        let reply=read_reply(response,MAX_GRANT)?;
        Ok((reply.status,reply.body))
    }
    pub fn exchange_oauth(
        &self,attempt:&mut czlmail_core::native_oauth::TokenExchange,allowed:&ApprovedOrigins,
    )->Result<OAuthToken,WireError> {
        let endpoint=self.pins.url(&attempt.endpoint,allowed)?;
        if attempt.body.is_empty() || attempt.body.len()>MAX_GRANT { return Err(WireError::Unexpected); }
        let form=std::mem::take(&mut attempt.body);
        let response=self.pins.client()?.post(endpoint).header(ACCEPT,"application/json")
            .header(CONTENT_TYPE,"application/x-www-form-urlencoded").body(form)
            .timeout(Duration::from_millis(attempt.timeout_ms.min(30_000)))
            .send().map_err(|_| WireError::Unavailable)?;
        let mut reply=read_reply(response,MAX_GRANT)?;
        let result=decode_grant(reply.status,&reply.body,jiff::Timestamp::now().as_second());
        reply.body.fill(0);
        match result? {
            RefreshReply::Rotated(token)=>Ok(token),
            _=>Err(WireError::Unauthorized),
        }
    }
}


pub struct LazyEventRead {
    request:Option<RequestBuilder>,response:Option<Response>,lease:Arc<AtomicBool>,
}
impl Read for LazyEventRead {
    fn read(&mut self,bytes:&mut [u8])->io::Result<usize> {
        if !self.lease.load(Ordering::Acquire) {return Err(io::ErrorKind::ConnectionAborted.into());}
        if let Some(request)=self.request.take() {
            let response=request.send().map_err(|_| io::ErrorKind::ConnectionAborted)?;
            if response.status().as_u16()==401 {return Err(io::ErrorKind::PermissionDenied.into());}
            if response.status().as_u16()!=200 ||
                response.headers().get(CONTENT_TYPE).and_then(|text| text.to_str().ok())
                    .and_then(|value| value.split(';').next()).is_none_or(|mime| !mime.trim().eq_ignore_ascii_case("text/event-stream")) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            self.response=Some(response);
        }
        let n=self.response.as_mut().ok_or(io::ErrorKind::ConnectionAborted)?.read(bytes)?;
        if !self.lease.load(Ordering::Acquire) {return Err(io::ErrorKind::ConnectionAborted.into());}
        Ok(n)
    }
}
impl czlmail_core::native_auth_client::NativePushPort for DesktopHttp {
    type EventReader=LazyEventRead;
    fn open_event_source(
        &mut self,sign_in:&str,generation:u64,endpoint:&str,auth:NativeAuth<'_>,
    )->Result<Self::EventReader,WireError> {
        // A bounded streaming lease lives on the SSE worker, not the
        // mailbox owner, so opening/reading this socket cannot block UI IO.
        let request=self.request(sign_in,generation,Method::Get,endpoint,auth,120_000)?
            .timeout(Duration::from_secs(15*60)).header(ACCEPT,"text/event-stream");
        Ok(LazyEventRead {request:Some(request),response:None,lease:Arc::clone(&self.active)})
    }
}
