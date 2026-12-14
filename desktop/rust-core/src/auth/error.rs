use crate::AppError;

use super::token_endpoint::TokenEndpointError;

pub type AuthResult<T> = Result<T, AuthError>;

/// OAuth 流程的错误, 码占用 3001–3031, 与 Go 版一致 (3031 是 Rust 版新增)。
///
/// 底层原因 (HTTP 错误、服务器原文) 挂在 `source` 上只进日志; 给界面的文本是码 + 英文短语。
/// 3010 / 3023 与 Go 一样把授权服务器地址、服务器回的错误写进文本: 前者要让用户能直接转述给
/// 管理员, 后者是用户自己在授权页上看到的拒绝原因。
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("discover authorization server")]
    Discover(#[source] Box<MetadataFetchError>),
    #[error("authorization server metadata is missing required endpoints")]
    MissingEndpoints,
    #[error("authorization server does not support S256 code challenge")]
    NoS256,
    #[error("server address is empty")]
    EmptyAddress,
    #[error("invalid server address")]
    InvalidAddress(#[source] url::ParseError),
    #[error("server address must use https")]
    NotHttps,

    #[error(
        "authorization server {issuer} does not support dynamic client registration (RFC 7591); ask the server administrator to enable it"
    )]
    RegistrationUnsupported { issuer: String },
    #[error("encode registration request")]
    EncodeRegistration(#[source] serde_json::Error),
    #[error("register client")]
    Register(#[source] reqwest::Error),
    #[error("register client: status {0}")]
    RegisterStatus(u16),
    #[error("decode registration response")]
    DecodeRegistration(#[source] RegistrationDecodeError),
    #[error("registration response has no client_id")]
    NoClientId,

    #[error("open browser")]
    OpenBrowser(#[source] std::io::Error),
    #[error("authorization timed out or was cancelled")]
    AuthorizeCancelled,
    #[error("exchange authorization code")]
    Exchange(#[source] TokenEndpointError),
    #[error("authorization denied: {error} {description}")]
    Denied { error: String, description: String },
    #[error("state mismatch")]
    StateMismatch,
    #[error("no authorization code in callback")]
    NoCode,
    #[error("bind loopback listener")]
    BindLoopback(#[source] std::io::Error),
    #[error("generate random state")]
    Random(#[source] getrandom::Error),

    /// 访问令牌已不可用, 手里又没有刷新令牌: 只能重新登录。
    #[error("access token expired and no refresh token is stored")]
    NoRefreshToken,
    /// 用刷新令牌续期失败。Go 版直接把 x/oauth2 的错误交给 HTTP 客户端, 没有自己的码;
    /// 给界面时按 `probeSession` 的归类: 被拒是 2065, 其余是 2062。
    #[error("refresh access token")]
    Refresh(#[source] TokenEndpointError),
    /// 令牌或密码里有不能放进 HTTP 头的字符。Go 版在发送时由 net/http 报错, 没有码。
    #[error("credential cannot be sent as an HTTP header")]
    InvalidHeader,
}

impl AuthError {
    pub fn code(&self) -> u16 {
        match self {
            Self::Discover(_) => 3001,
            Self::MissingEndpoints => 3002,
            Self::NoS256 => 3003,
            Self::EmptyAddress => 3004,
            Self::InvalidAddress(_) => 3005,
            Self::NotHttps => 3006,
            Self::RegistrationUnsupported { .. } => 3010,
            Self::EncodeRegistration(_) => 3011,
            Self::Register(_) => 3012,
            Self::RegisterStatus(_) => 3013,
            Self::DecodeRegistration(_) => 3014,
            Self::NoClientId => 3015,
            Self::OpenBrowser(_) => 3020,
            Self::AuthorizeCancelled => 3021,
            Self::Exchange(_) => 3022,
            Self::Denied { .. } => 3023,
            Self::StateMismatch => 3024,
            Self::NoCode => 3025,
            Self::BindLoopback(_) => 3026,
            Self::Random(_) => 3027,
            Self::NoRefreshToken => 3030,
            Self::Refresh(err) if err.is_rejected() => 2065,
            Self::Refresh(_) => 2062,
            Self::InvalidHeader => 3031,
        }
    }
}

/// 取一份元数据失败的原因 (发现阶段只把最后一次的原因挂在 3001 上)。
#[derive(Debug, thiserror::Error)]
pub enum MetadataFetchError {
    #[error("request failed")]
    Http(#[source] reqwest::Error),
    #[error("status {0}")]
    Status(u16),
    #[error("decode metadata")]
    Decode(#[source] serde_json::Error),
}

/// 注册响应读不出来: 连接中途断开, 或内容不是 JSON。
#[derive(Debug, thiserror::Error)]
pub enum RegistrationDecodeError {
    #[error("read body")]
    Read(#[source] reqwest::Error),
    #[error("parse json")]
    Json(#[source] serde_json::Error),
}

/// 给界面的只有码与固定短语; 底层原因记日志 (不含令牌、密码、授权码)。
impl From<AuthError> for AppError {
    fn from(err: AuthError) -> Self {
        tracing::warn!(error = %err, cause = ?std::error::Error::source(&err), "auth");
        let message = match &err {
            AuthError::Refresh(e) if e.is_rejected() => {
                "sign-in expired: the stored token can no longer be renewed".to_owned()
            }
            AuthError::Refresh(_) => "cannot reach mail server".to_owned(),
            other => other.to_string(),
        };
        AppError::new(err.code(), message)
    }
}
