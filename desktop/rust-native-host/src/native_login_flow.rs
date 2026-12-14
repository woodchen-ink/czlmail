//! Existing OAuth login flow using a real loopback listener, system
//! entropy, SHA256 and an external browser. Only the Rust native owner
//! invokes it after a user-authorized sign-in. The Next frame never gets
//! the authenticator state, callback code, token body or listener handle.
use crate::platform_http::DesktopHttpFactory;
use czlmail_core::{legacy_config::{ConfigFile,ConnectionConfig},
    native_auth_client::OAuthToken,
    native_oauth::{self as oauth,ApprovedOrigins,Callback,Client,Loopback,Metadata,NativeCrypto,OAuthError,Origin,PendingOAuth}};
use std::{
    collections::BTreeMap,io::{self,Read,Write},net::{Ipv4Addr,TcpListener,TcpStream},
    sync::{Arc,atomic::{AtomicBool,Ordering}},thread,time::{Duration,Instant},
};
use subtle::ConstantTimeEq;

const MAX_REQUEST:usize=16*1024;
struct Crypto;
impl NativeCrypto for Crypto {
    fn random32(&mut self)->Result<[u8;32],OAuthError> {
        let mut bytes=[0u8;32];
        getrandom::fill(&mut bytes).map_err(|_| OAuthError::Entropy)?;
        Ok(bytes)
    }
    fn sha256(&self,input:&[u8])->[u8;32] {
        use sha2::{Digest,Sha256};
        Sha256::digest(input).into()
    }
    fn constant_time_eq(&self,left:&[u8],right:&[u8])->bool { bool::from(left.ct_eq(right)) }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum LoginError { Config, Provider, Network, Browser, Callback, Cancelled, TimedOut }
pub struct OAuthChoice {
    pub mail_origin:String,
    pub explicit_issuer:Option<String>,
    pub public_client_id:Option<String>,
}
pub struct OAuthAttempt {
    listener:TcpListener,bound_origin:String,started:Instant,
    config:ConnectionConfig,pending:PendingOAuth,allowed:ApprovedOrigins,
}
pub struct OAuthResult {pub config:ConnectionConfig,pub token:OAuthToken}

pub fn prepare(
    factory:&DesktopHttpFactory,allowed:&ApprovedOrigins,selection:OAuthChoice,
    saved:&ConfigFile,sign_in:Option<&str>,cancel:&AtomicBool,
)->Result<OAuthAttempt,LoginError> {
    if cancel.load(Ordering::Acquire) { return Err(LoginError::Cancelled); }
    let OAuthChoice{mail_origin,explicit_issuer,public_client_id}=selection;
    if explicit_issuer.is_some()!=public_client_id.is_some() { return Err(LoginError::Config); }
    let mail=Origin::normalize(&mail_origin).map_err(|_| LoginError::Config)?;
    let endpoint=mail.session_endpoint();
    allowed.endpoint(&endpoint).map_err(|_| LoginError::Config)?;
    let issuer=if let Some(issuer)=explicit_issuer {
        allowed.endpoint(&issuer).map_err(|_| LoginError::Config)?;
        Origin::normalize(&issuer).map_err(|_| LoginError::Config)?
    } else {
        factory.fetch_oauth_metadata(&mail.resource_metadata(),allowed).ok()
            .and_then(|(code,bytes)| if code==200 {Some(bytes)} else {None})
            .map(|bytes| oauth2_delegate(&bytes,allowed)).transpose()?.flatten().unwrap_or(mail.clone())
    };
    if cancel.load(Ordering::Acquire) { return Err(LoginError::Cancelled); }
    let metadata=discover(factory,&issuer,allowed)?;
    if cancel.load(Ordering::Acquire) { return Err(LoginError::Cancelled); }
    let listener=oauth2_native_loopback()?;
    let port=listener.local_addr().map_err(|_| LoginError::Callback)?.port();
    let bound=Loopback::bound_port(port).map_err(|_| LoginError::Callback)?;
    let bound_origin=format!("http://127.0.0.1:{port}");
    let client=if let Some(id)=public_client_id {
        Client::from_explicit_id(id.trim(),&bound).map_err(|_| LoginError::Config)?
    } else {
        let old=sign_in.and_then(|id| saved.get(id));
        let reused=old.into_iter().chain(std::iter::once(&saved.primary))
            .chain(saved.sign_ins.iter().map(|entry| &entry.config))
            .filter(|cfg| cfg.issuer==metadata.issuer())
            .find_map(|cfg| Client::reuse(&cfg.client_id,&cfg.redirect_uri,&bound));
        match reused {
            Some(client)=>client,
            None=>{
                if cancel.load(Ordering::Acquire) { return Err(LoginError::Cancelled); }
                let registration=metadata.register(&bound).map_err(|_| LoginError::Provider)?;
                let (code,bytes)=factory.register_oauth(registration.endpoint,&registration.body,allowed)
                    .map_err(|_| LoginError::Network)?;
                Client::decode_registration(&bytes,code,&bound).map_err(|_| LoginError::Provider)?
            }
        }
    };
    let config=ConnectionConfig {
        server_host:mail_origin,auth_method:"oauth".to_owned(),issuer:metadata.issuer().to_owned(),
        session_endpoint:endpoint,client_id:client.id().to_owned(),redirect_uri:client.redirect_uri().to_owned(),
        scopes:Some(metadata.scopes().into_iter().map(str::to_owned).collect()),username:String::new(),signed_out:false,
    };
    let pending=PendingOAuth::prepare(&metadata,client,0,&mut Crypto).map_err(|_| LoginError::Config)?;
    Ok(OAuthAttempt {listener,bound_origin,started:Instant::now(),config,pending,allowed:allowed.clone()})
}

pub fn probe(
    factory:&DesktopHttpFactory,allowed:&ApprovedOrigins,host:&str,
)->Result<serde_json::Value,LoginError>{
    let origin=Origin::normalize(host).map_err(|_|LoginError::Config)?;
    allowed.endpoint(&origin.session_endpoint()).map_err(|_|LoginError::Config)?;
    let issuer=factory.fetch_oauth_metadata(&origin.resource_metadata(),allowed).ok()
        .and_then(|(code,body)|(code==200).then_some(body))
        .map(|bytes|oauth2_delegate(&bytes,allowed)).transpose()?.flatten().unwrap_or(origin);
    let metadata=discover(factory,&issuer,allowed)?;
    Ok(serde_json::json!({"issuer":metadata.issuer(),"supportsRegistration":metadata.has_registration(),
        "scopes":metadata.scopes()}))
}
fn oauth2_delegate(bytes:&[u8],allowed:&ApprovedOrigins)->Result<Option<Origin>,LoginError> {
    // Unapproved explicitly advertised IdP is an error, not an excuse to
    // send a user's credentials to the mail origin or other guessed issuer.
    oauth::delegated_server(bytes,allowed).map_err(|_| LoginError::Provider)
}
fn discover(factory:&DesktopHttpFactory,issuer:&Origin,allowed:&ApprovedOrigins)->Result<Metadata,LoginError> {
    for url in issuer.discovery_order() {
        let Ok((status,bytes))=factory.fetch_oauth_metadata(&url,allowed) else { continue; };
        if status==200 {return Metadata::decode(&bytes,allowed).map_err(|_| LoginError::Provider);}
    }
    Err(LoginError::Provider)
}
fn oauth2_native_loopback()->Result<TcpListener,LoginError> {
    for port in oauth::LOOPBACK_PORTS.iter().copied().chain(std::iter::once(0)) {
        if let Ok(listener)=TcpListener::bind((Ipv4Addr::LOCALHOST,port)) {
            listener.set_nonblocking(true).map_err(|_| LoginError::Callback)?;
            return Ok(listener);
        }
    }
    Err(LoginError::Callback)
}

impl OAuthAttempt {
    pub fn run(
        self,factory:&DesktopHttpFactory,cancel:Arc<AtomicBool>,
    )->Result<OAuthResult,LoginError> {
        self.allowed.endpoint(self.pending.authorized_browser_url()).map_err(|_| LoginError::Config)?;
        if cancel.load(Ordering::Acquire) { return Err(LoginError::Cancelled); }
        let _shell=factory.open_authorization(self.pending.authorized_browser_url(),&self.allowed)?;
        let (mut page,callback,ms)=loop {
            if cancel.load(Ordering::Acquire) { return Err(LoginError::Cancelled); }
            let ms=u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
            if ms>=oauth::AUTHORIZE_MS { return Err(LoginError::TimedOut); }
            match self.listener.accept() {
                Err(e) if e.kind()==io::ErrorKind::WouldBlock=>thread::sleep(Duration::from_millis(20)),
                Err(_)=>return Err(LoginError::Callback),
                Ok((mut stream,addr)) if addr.ip().is_loopback()=>{
                    let observed=CallbackOwned::parse(&mut stream,&self.bound_origin);
                    if let Ok(observed)=observed {
                        let ms=u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        let outcome=self.pending.check_callback(observed.as_borrowed(),ms,&Crypto);
                        if outcome.is_ok() || outcome==Err(OAuthError::Denied) {
                            break (stream,observed,ms);
                        }
                    }
                    let _=write_page(&mut stream,false);
                }
                Ok((_stream,_addr))=>(),
            }
        };
        if cancel.load(Ordering::Acquire) { let _=write_page(&mut page,false); return Err(LoginError::Cancelled); }
        let mut exchange=match self.pending.finish(callback.as_borrowed(),ms,&Crypto) {
            Ok(exchange)=>exchange,
            Err(_)=>{let _=write_page(&mut page,false);return Err(LoginError::Callback);}
        };
        let response=factory.exchange_oauth(&mut exchange,&self.allowed);
        let result=response.map_err(|_| LoginError::Network).and_then(|token| {
            if cancel.load(Ordering::Acquire) { Err(LoginError::Cancelled) } else { Ok(token) }
        });
        let _=write_page(&mut page,result.is_ok());
        result.map(|token| OAuthResult {config:self.config,token})
    }
}
struct CallbackOwned { origin:String,state:String,code:Option<String>,denied:bool }
impl CallbackOwned {
    fn as_borrowed(&self)->Callback<'_> {
        Callback{bound_origin:&self.origin,path:"/callback",state:&self.state,code:self.code.as_deref(),denied:self.denied}
    }
    fn parse(stream:&mut TcpStream,origin:&str)->Result<Self,LoginError> {
        stream.set_read_timeout(Some(Duration::from_secs(2))).map_err(|_| LoginError::Callback)?;
        stream.set_write_timeout(Some(Duration::from_secs(2))).map_err(|_| LoginError::Callback)?;
        let mut bytes=Vec::with_capacity(2048);
        let mut part=[0u8;1024];
        loop {
            let n=stream.read(&mut part).map_err(|_| LoginError::Callback)?;
            if n==0 || bytes.len()+n>MAX_REQUEST { return Err(LoginError::Callback); }
            bytes.extend_from_slice(&part[..n]);
            if bytes.windows(4).any(|w| w==b"\r\n\r\n") { break; }
        }
        let raw=std::str::from_utf8(&bytes).map_err(|_| LoginError::Callback)?;
        let mut lines=raw.split("\r\n");
        let first=lines.next().ok_or(LoginError::Callback)?;
        let mut request=first.split(' ');
        if request.next()!=Some("GET") { return Err(LoginError::Callback); }
        let path=request.next().ok_or(LoginError::Callback)?;
        if !matches!(request.next(),Some("HTTP/1.0"|"HTTP/1.1")) || request.next().is_some()
            || !path.starts_with("/callback?") || path.len()>10*1024 { return Err(LoginError::Callback); }
        let expect=origin.strip_prefix("http://").ok_or(LoginError::Callback)?;
        let mut host=None;
        for line in lines.take_while(|line| !line.is_empty()) {
            if let Some((key,value))=line.split_once(':') {
                if key.eq_ignore_ascii_case("host") {
                    if host.is_some() { return Err(LoginError::Callback); }
                    host=Some(value.trim());
                }
            } else { return Err(LoginError::Callback); }
        }
        if host!=Some(expect) { return Err(LoginError::Callback); }
        let url=reqwest::Url::parse(&format!("{origin}{path}")).map_err(|_| LoginError::Callback)?;
        if url.path()!="/callback" || url.fragment().is_some() { return Err(LoginError::Callback); }
        let mut query=BTreeMap::new();
        for (key,value) in url.query_pairs() {
            if query.insert(key.into_owned(),value.into_owned()).is_some() { return Err(LoginError::Callback); }
        }
        let state=query.remove("state").ok_or(LoginError::Callback)?;
        let code=query.remove("code");
        let denied=query.get("error").is_some_and(|e| !e.is_empty());
        if denied && code.is_some() { return Err(LoginError::Callback); }
        Ok(Self{origin:origin.to_owned(),state,code,denied})
    }
}
fn write_page(stream:&mut TcpStream,ok:bool)->io::Result<()> {
    let body=if ok {"You can return to CZL Mail now."} else {"Authorization was not accepted."};
    let status=if ok {"200 OK"} else {"400 Bad Request"};
    write!(stream,"HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\n\
        Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\n\
        X-Content-Type-Options: nosniff\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len())?;
    stream.flush()
}
