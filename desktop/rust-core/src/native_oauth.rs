//! Native OAuth discovery and PKCE protocol planning. No listener, browser,
//! HTTP client, credentials, or user profile is opened by this module.
use serde::Deserialize;
use serde_json::{Value,json};

pub const LOOPBACK_PORTS: &[u16] = &[47821,47822,47823,47824];
pub const AUTHORIZE_MS: u64 = 300_000;
pub const EXCHANGE_MS: u64 = 30_000;
pub const DISCOVERY_MS: u64 = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OAuthError {
    EmptyHost, BadOrigin, HttpsRequired, OriginNotApproved, Discovery,
    MissingEndpoints, NoS256, NoRegistration, BadRegistration,
    RedirectNotLoopback, Entropy, Expired, Denied, StateMismatch, MissingCode,
}
impl OAuthError {
    pub fn wire_code(self) -> &'static str {
        match self {
            Self::EmptyHost => "3004", Self::BadOrigin | Self::OriginNotApproved => "3005",
            Self::HttpsRequired => "3006", Self::Discovery => "3001", Self::MissingEndpoints => "3002",
            Self::NoS256 => "3003", Self::NoRegistration => "3010", Self::BadRegistration => "3015",
            Self::RedirectNotLoopback => "3026", Self::Entropy => "3027",
            Self::Expired => "3021", Self::Denied => "3023", Self::StateMismatch => "3024",
            Self::MissingCode => "3025",
        }
    }
}

/// Server origin, never inferred from the authenticated user's email address.
/// DNS/IP policy, explicit per-origin consent, redirects and TLS are separate
/// obligations of the native adapter.
#[derive(Clone, PartialEq, Eq)]
pub struct Origin(String);
impl Origin {
    pub fn normalize(input: &str) -> Result<Self,OAuthError> {
        let source = input.trim();
        if source.is_empty() { return Err(OAuthError::EmptyHost); }
        let (scheme, rest) = source.split_once("://").unwrap_or(("https",source));
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() || authority.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace() ||
            matches!(b,b'@'|b'%'|b'\\')) {
            return Err(OAuthError::BadOrigin);
        }
        let host = if let Some(ip) = authority.strip_prefix('[') {
            let (host,suffix) = ip.split_once(']').ok_or(OAuthError::BadOrigin)?;
            host.parse::<std::net::Ipv6Addr>().map_err(|_| OAuthError::BadOrigin)?;
            if !suffix.is_empty() { valid_port(suffix.strip_prefix(':').ok_or(OAuthError::BadOrigin)?)?; }
            host
        } else {
            let (host,port) = authority.split_once(':').map_or((authority,None),|(h,p)| (h,Some(p)));
            if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b,b'.'|b'-')) {
                return Err(OAuthError::BadOrigin);
            }
            if let Some(port) = port { valid_port(port)?; }
            host
        };
        if scheme != "https" && !(scheme=="http" && matches!(host,"127.0.0.1"|"localhost")) {
            return Err(OAuthError::HttpsRequired);
        }
        Ok(Self(format!("{scheme}://{}",authority.to_ascii_lowercase())))
    }
    pub fn as_str(&self) -> &str { &self.0 }
    pub fn session_endpoint(&self) -> String { format!("{}/.well-known/jmap",self.0) }
    pub fn resource_metadata(&self) -> String { format!("{}/.well-known/oauth-protected-resource",self.0) }
    pub fn discovery_order(&self) -> [String;2] {
        [format!("{}/.well-known/oauth-authorization-server",self.0),
         format!("{}/.well-known/openid-configuration",self.0)]
    }
}
fn valid_port(port: &str) -> Result<u16,OAuthError> {
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) { return Err(OAuthError::BadOrigin); }
    let port = port.parse::<u16>().ok().filter(|p| *p>0).ok_or(OAuthError::BadOrigin)?;
    Ok(port)
}

/// No redirect is automatically approved by OAuth metadata or HTTP.
/// Existing consent for a mail origin never permits forwarding credentials
/// to a delegated IdP unless that origin was independently authorized.
#[derive(Clone)]
pub struct ApprovedOrigins(Vec<Origin>);
impl ApprovedOrigins {
    pub fn from_verified_owner_choices(origins: Vec<Origin>) -> Self { Self(origins) }
    pub fn endpoint(&self, endpoint: &str) -> Result<(),OAuthError> {
        if !endpoint.contains("://") || endpoint.contains('#') ||
            endpoint.bytes().any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b==b'\\') {
            return Err(OAuthError::BadOrigin);
        }
        let origin = Origin::normalize(endpoint)?;
        if !self.0.contains(&origin) { return Err(OAuthError::OriginNotApproved); }
        Ok(())
    }
}

#[derive(Default,Deserialize)]
#[serde(default)]
struct RawMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: String,
    scopes_supported: Option<Vec<String>>,
    code_challenge_methods_supported: Option<Vec<String>>,
}

pub struct Metadata(RawMetadata);
impl Metadata {
    pub fn has_registration(&self)->bool { !self.0.registration_endpoint.is_empty() }

    pub fn decode(bytes: &[u8], allowed: &ApprovedOrigins) -> Result<Self,OAuthError> {
        if bytes.len() > 65_536 { return Err(OAuthError::Discovery); }
        let value: RawMetadata = serde_json::from_slice(bytes).map_err(|_| OAuthError::Discovery)?;
        // Reject pre-populated authorization parameters instead of appending
        // a second state/challenge/client_id that a provider could interpret differently.
        if value.authorization_endpoint.contains('?') { return Err(OAuthError::BadOrigin); }
        if value.authorization_endpoint.is_empty() || value.token_endpoint.is_empty() || value.issuer.is_empty() {
            return Err(OAuthError::MissingEndpoints);
        }
        if value.code_challenge_methods_supported.as_ref().is_some_and(|methods|
            !methods.is_empty() && !methods.iter().any(|m| m=="S256")
        ) { return Err(OAuthError::NoS256); }
        for endpoint in [&value.issuer,&value.authorization_endpoint,&value.token_endpoint] {
            allowed.endpoint(endpoint)?;
        }
        if !value.registration_endpoint.is_empty() { allowed.endpoint(&value.registration_endpoint)?; }
        Ok(Self(value))
    }
    pub fn issuer(&self) -> &str { &self.0.issuer }
    pub fn token_endpoint(&self) -> &str { &self.0.token_endpoint }
    pub fn scopes(&self) -> Vec<&'static str> {
        const WANTED: &[&str] = &[
            "openid","email","profile","offline_access","urn:ietf:params:oauth:scope:mail",
            "urn:ietf:params:oauth:scope:contacts","urn:ietf:params:oauth:scope:calendars",
        ];
        WANTED.iter().copied().filter(|scope|
            self.0.scopes_supported.as_ref().is_none_or(|scopes|
                scopes.is_empty() || scopes.iter().any(|item| item.as_str()==*scope)
            )
        ).collect()
    }
    pub fn register(&self, redirect: &Loopback) -> Result<Registration<'_>,OAuthError> {
        if self.0.registration_endpoint.is_empty() { return Err(OAuthError::NoRegistration); }
        Ok(Registration {
            endpoint:&self.0.registration_endpoint,
            body:json!({"client_name":"CZL Mail","redirect_uris":[redirect.uri()],
                "grant_types":["authorization_code","refresh_token"],"response_types":["code"],
                "token_endpoint_auth_method":"none","application_type":"native"}),
        })
    }
}
pub struct Registration<'a> { pub endpoint: &'a str, pub body: Value }

#[derive(Deserialize)]
#[serde(default)]
struct ProtectedResource { authorization_servers: Vec<String> }
impl Default for ProtectedResource { fn default() -> Self { Self {authorization_servers:vec![]} } }
pub fn delegated_server(
    bytes: &[u8], allowed: &ApprovedOrigins,
) -> Result<Option<Origin>,OAuthError> {
    if bytes.len()>65_536 { return Err(OAuthError::Discovery); }
    let metadata: ProtectedResource = serde_json::from_slice(bytes).map_err(|_| OAuthError::Discovery)?;
    let Some(first) = metadata.authorization_servers.iter().map(|s| s.trim()).find(|s| !s.is_empty())
        else { return Ok(None); };
    allowed.endpoint(first)?;
    Origin::normalize(first).map(Some)
}

/// Only a trusted owner can produce this value after binding this port to
/// 127.0.0.1. No custom schemes and no arbitrary localhost URL parameters.
pub struct Loopback(u16);
impl Loopback {
    pub fn bound_port(port: u16) -> Result<Self,OAuthError> {
        if port==0 { return Err(OAuthError::RedirectNotLoopback); }
        Ok(Self(port))
    }
    fn uri(&self) -> String { format!("http://127.0.0.1:{}/callback",self.0) }
}

pub struct Client { id:String, redirect:String }
impl Client {
    pub fn from_explicit_id(id:&str,bound:&Loopback)->Result<Self,OAuthError> {
        if id.is_empty() || id.len()>4096 || id.bytes().any(|b| b.is_ascii_control()) {
            return Err(OAuthError::BadRegistration);
        }
        Ok(Self {id:id.to_owned(),redirect:bound.uri()})
    }
    pub fn id(&self)->&str { &self.id }
    pub fn redirect_uri(&self)->&str { &self.redirect }
    pub fn decode_registration(
        bytes: &[u8], status: u16, bound: &Loopback,
    ) -> Result<Self,OAuthError> {
        if !matches!(status,200|201) || bytes.len()>65_536 { return Err(OAuthError::BadRegistration); }
        let value: Value = serde_json::from_slice(bytes).map_err(|_| OAuthError::BadRegistration)?;
        let id = value["client_id"].as_str().filter(|id| !id.is_empty()).ok_or(OAuthError::BadRegistration)?;
        Self::from_explicit_id(id,bound)
    }
    pub fn reuse(id: &str, old_redirect: &str, bound: &Loopback) -> Option<Self> {
        (!id.is_empty() && old_redirect == bound.uri()).then(|| Self{id:id.to_owned(),redirect:old_redirect.to_owned()})
    }
}

/// Implement only using the platform CSPRNG + audited SHA-256. This interface
/// is not implemented by the offline fixture or reachable from frontend IPC.
pub trait NativeCrypto {
    fn random32(&mut self) -> Result<[u8;32],OAuthError>;
    fn sha256(&self, input: &[u8]) -> [u8;32];
    fn constant_time_eq(&self, left: &[u8], right: &[u8]) -> bool;
}

fn b64url(bytes: &[u8]) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out=String::new();
    for group in bytes.chunks(3) {
        let a=group[0]; let b=group.get(1).copied().unwrap_or(0); let c=group.get(2).copied().unwrap_or(0);
        out.push(CHARS[usize::from(a>>2)] as char);
        out.push(CHARS[usize::from((a<<4|b>>4)&63)] as char);
        if group.len()>1 { out.push(CHARS[usize::from((b<<2|c>>6)&63)] as char); }
        if group.len()>2 { out.push(CHARS[usize::from(c&63)] as char); }
    }
    out
}
fn form(values: &[(&str,&str)]) -> String {
    fn encode(s: &str) -> String {
        const HEX: &[u8] = b"0123456789ABCDEF";
        let mut out=String::new();
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { out.push(b as char); }
            else if b==b' ' { out.push('+'); }
            else { out.push('%');out.push(HEX[usize::from(b>>4)] as char);out.push(HEX[usize::from(b&15)] as char); }
        }
        out
    }
    values.iter().map(|(key,val)| format!("{}={}",encode(key),encode(val))).collect::<Vec<_>>().join("&")
}

/// Single-use/opaque to the rest of the application: no Serialize or Debug.
pub struct PendingOAuth {
    client: Client,
    token_endpoint:String,
    authorization_url:String,
    verifier:String,
    state:String,
    deadline_ms:u64,
}
impl PendingOAuth {
    pub fn prepare(
        metadata: &Metadata, client: Client, clock_ms: u64, crypto: &mut impl NativeCrypto,
    ) -> Result<Self,OAuthError> {
        let state = b64url(&crypto.random32()?);
        let verifier = b64url(&crypto.random32()?);
        let challenge = b64url(&crypto.sha256(verifier.as_bytes()));
        let deadline_ms = clock_ms.checked_add(AUTHORIZE_MS).ok_or(OAuthError::Expired)?;
        let scopes = metadata.scopes().join(" ");
        let query = form(&[
            ("response_type","code"),("client_id",&client.id),("redirect_uri",&client.redirect),
            ("state",&state),("scope",&scopes),("access_type","offline"),
            ("code_challenge",&challenge),("code_challenge_method","S256"),
        ]);
        let url = &metadata.0.authorization_endpoint;
        let delimiter = if url.contains('?') {"&"} else {"?"};
        let authorization_url = format!("{url}{delimiter}{query}");
        Ok(Self {client,token_endpoint:metadata.0.token_endpoint.clone(),authorization_url,verifier,state,deadline_ms})
    }
    pub fn authorized_browser_url(&self) -> &str { &self.authorization_url }

    pub fn check_callback(
        &self,callback:Callback<'_>,clock_ms:u64,crypto:&impl NativeCrypto,
    )->Result<(),OAuthError> {
        if clock_ms >= self.deadline_ms { return Err(OAuthError::Expired); }
        if callback.path != "/callback" || callback.bound_origin != self.client.redirect.trim_end_matches("/callback") {
            return Err(OAuthError::RedirectNotLoopback);
        }
        if !crypto.constant_time_eq(callback.state.as_bytes(),self.state.as_bytes()) {
            return Err(OAuthError::StateMismatch);
        }
        if callback.denied { return Err(OAuthError::Denied); }
        callback.code.filter(|code| !code.is_empty() && code.len()<=8192)
            .ok_or(OAuthError::MissingCode)?;
        Ok(())
    }

    /// The owner checks exact bound listener/path/method and rejects repeated
    /// query keys before producing Callback. Never trust desktop JS or copy
    /// an authorization code from chat/manual input into this boundary.
    pub fn finish(
        self, callback: Callback<'_>, clock_ms:u64, crypto: &impl NativeCrypto,
    ) -> Result<TokenExchange,OAuthError> {
        self.check_callback(callback.clone(),clock_ms,crypto)?;
        let code=callback.code.ok_or(OAuthError::MissingCode)?;
        Ok(TokenExchange {
            endpoint:self.token_endpoint,timeout_ms:EXCHANGE_MS,
            body:form(&[
                ("grant_type","authorization_code"),("code",code),
                ("client_id",&self.client.id),("redirect_uri",&self.client.redirect),
                ("code_verifier",&self.verifier),
            ]),
        })
    }
}
#[derive(Clone,Copy)]
pub struct Callback<'a> {
    pub bound_origin:&'a str, pub path:&'a str, pub state:&'a str, pub code:Option<&'a str>, pub denied:bool,
}

/// Body carries a one-time authorization code and verifier; do not
/// serialize, log, store, or put it in a URL. The transport sends only to
/// the already approved exact TLS origin and obeys the short timeout.
pub struct TokenExchange { pub endpoint:String, pub timeout_ms:u64, pub body:String }
