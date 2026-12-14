//! 认证的接口。Basic 与 OAuth 的实现、令牌续期在 `auth` 模块, 这里只规定客户端要什么。

use std::{future::Future, pin::Pin};

use reqwest::header::HeaderValue;

/// [`Authenticator::authorization`] 返回的 future。
pub type AuthFuture<'a> = Pin<Box<dyn Future<Output = Result<HeaderValue, AuthError>> + Send + 'a>>;

/// 给每个出站请求 (会话、API、上传下载、推送) 提供 Authorization 头, 并接收凭据可能失效的迹象。
///
/// 对应 Go 版的 `auth.Watch`: 任何请求出现 401, 或授权服务器拒绝续期 ([`AuthError::Rejected`]),
/// 只是迹象, 由实现方 (会话守卫) 再向会话地址核实一次; 断网、超时、5xx、403 都不算。
pub trait Authenticator: Send + Sync {
    /// 本次请求的 Authorization 头值。OAuth 的实现在这里按需续期。
    fn authorization(&self) -> AuthFuture<'_>;

    /// 某个请求得到 401, 或 [`Self::authorization`] 返回 [`AuthError::Rejected`]。
    /// 在请求所在的任务里同步调用, 实现方不要在这里阻塞 (要核实就另起任务)。
    fn on_unauthorized(&self);
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// 授权服务器明确拒绝了凭据 (续期回 400/401 且不是暂时不可用)。
    #[error("credentials rejected")]
    Rejected,
    /// 暂时拿不到凭据 (续期时断网、超时、授权服务器 5xx、密钥库读不了), 不当作失效。
    #[error("credentials unavailable")]
    Unavailable(#[source] Box<dyn std::error::Error + Send + Sync>),
}
