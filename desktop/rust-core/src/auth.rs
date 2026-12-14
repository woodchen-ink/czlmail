//! RFC 8252 (原生应用的 OAuth 2.0): 授权码 + PKCE + 回环重定向, 以及请求认证与凭据失效的判定。
//!
//! 桌面端是公开客户端, 拿不住 client secret, 因此不使用任何需要 secret 的流程;
//! 用户的密码始终只在服务器自己的登录页里输入, 不经过本应用。
//!
//! 对应 Go 版 `internal/auth`。日志不记令牌、密码、授权码。

mod config;
mod credentials;
mod encode;
mod error;
mod flow;
mod jmap_auth;
mod loopback;
mod metadata;
mod register;
mod rejected;
mod token;
mod token_endpoint;

pub use config::{Config, Translate};
pub use credentials::Credentials;
pub use error::{AuthError, AuthResult, MetadataFetchError, RegistrationDecodeError};
pub use flow::{Browser, authorize, listen_loopback};
pub use metadata::{Metadata, discover, discover_for_resource, session_endpoint};
pub use register::{ClientInfo, register};
pub use rejected::{Watch, WatchError, token_rejected};
pub use token::{Token, TokenSource, TokenStore};
pub use token_endpoint::TokenEndpointError;

#[cfg(test)]
mod tests {
    //! 测试用的假 HTTP 服务器 (假令牌端点、假邮件服务器)。

    use std::net::SocketAddr;
    use std::sync::Arc;

    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use super::loopback::{Request, read_request, write_response};

    pub(super) struct TestServer {
        pub(super) addr: SocketAddr,
        task: JoinHandle<()>,
    }

    impl TestServer {
        /// 停止监听; 之后连这个地址会被拒绝。
        pub(super) async fn stop(self) {
            self.task.abort();
            let _ = self.task.await;
        }
    }

    /// 每个请求交给 `handler`, 按它给的状态码回 JSON 正文。
    pub(super) async fn spawn_server<F>(handler: F) -> TestServer
    where
        F: Fn(&Request) -> (u16, &'static str) + Send + Sync + 'static,
    {
        let listener = match TcpListener::bind(("127.0.0.1", 0)).await {
            Ok(l) => l,
            Err(e) => panic!("bind test server: {e}"),
        };
        let addr = match listener.local_addr() {
            Ok(a) => a,
            Err(e) => panic!("test server address: {e}"),
        };
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    continue;
                };
                // 逐个处理: 测试里的请求都是串行的, 停止时也不会留下连接任务。
                if let Some(req) = read_request(&mut stream).await {
                    let (status, body) = handler(&req);
                    let _ = write_response(
                        &mut stream,
                        status,
                        &[("Content-Type", "application/json")],
                        body.as_bytes(),
                    )
                    .await;
                }
            }
        });
        TestServer { addr, task }
    }
}
