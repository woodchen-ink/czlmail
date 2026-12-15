//! 令牌与自动续期的令牌源。

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use super::config::Config;
use super::error::{AuthError, AuthResult};
use super::token_endpoint::retrieve_token;
use crate::AppResult;

/// 提前多久把令牌当作过期, 避开客户端与服务器的时钟差 (同 x/oauth2)。
const EXPIRY_DELTA: SignedDuration = SignedDuration::from_secs(10);

/// OAuth 令牌。JSON 与 Go `oauth2.Token` 相同, 密钥库里已存的令牌两边可以互读。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    #[serde(default)]
    pub access_token: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub token_type: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub refresh_token: String,
    /// 访问令牌到期时间, None 表示不过期。Go 的零值时间写成 `0001-01-01T00:00:00Z`。
    #[serde(default, with = "crate::go_time")]
    pub expiry: Option<Timestamp>,
    /// 响应里的 `expires_in` 原值 (秒), 只为与 Go 存下的格式一致。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub expires_in: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// 日志里不能出现令牌。
impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Token")
            .field("token_type", &self.token_type)
            .field("has_refresh_token", &!self.refresh_token.is_empty())
            .field("expiry", &self.expiry)
            .finish_non_exhaustive()
    }
}

impl Token {
    /// 有访问令牌且没有过期 (同 `oauth2.Token.Valid`)。
    pub fn valid(&self) -> bool {
        !self.access_token.is_empty() && !self.expired()
    }

    fn expired(&self) -> bool {
        let Some(expiry) = self.expiry else {
            return false;
        };
        match expiry.checked_sub(EXPIRY_DELTA) {
            Ok(at) => at < Timestamp::now(),
            Err(_) => true,
        }
    }

    /// `Authorization` 头里的类型名 (同 `oauth2.Token.Type`)。
    pub(super) fn auth_type(&self) -> &str {
        let t = self.token_type.as_str();
        if t.eq_ignore_ascii_case("bearer") {
            "Bearer"
        } else if t.eq_ignore_ascii_case("mac") {
            "MAC"
        } else if t.eq_ignore_ascii_case("basic") {
            "Basic"
        } else if t.is_empty() {
            "Bearer"
        } else {
            t
        }
    }
}

/// 读写一个登录的令牌 (系统密钥库), 由 `config` 模块实现。
///
/// 读写失败的码沿用 Go 版 `config.LoadToken` / `SaveToken`: 2015 / 2016 / 2017 / 2018。
pub trait TokenStore: Send + Sync {
    /// 没有存过时返回 `Ok(None)`。
    fn load(&self) -> AppResult<Option<Token>>;
    fn save(&self, token: &Token) -> AppResult<()>;
}

/// 自动续期访问令牌, 并在令牌变化时落盘。
///
/// 不只按过期时间判断, 两个原因:
///   - 服务器可能启用刷新令牌轮换 —— 每次刷新都会作废旧的 refresh token。
///     不把新值存下来, 应用一旦重启就只剩一个已失效的令牌。
///   - 令牌在服务端被提前作废 (管理员撤销、服务器迁移) 时本地看它仍在有效期内,
///     需要 [`TokenSource::mark_stale`] 强制换一次, 才能确认是不是真的要重新登录。
pub struct TokenSource {
    token_url: String,
    client_id: String,
    store: Option<Arc<dyn TokenStore>>,
    /// 每次 `mark_stale` 加一。
    stale_marks: AtomicU64,
    /// 持锁续期: 并发请求同时发现令牌过期时只换一次, 轮换刷新令牌的服务器不允许旧值用两遍。
    state: tokio::sync::Mutex<State>,
    /// 已作废 (退出、移除登录): 之后续期得到的令牌不再落盘, 否则会把刚删掉的凭据写回密钥库。
    retired: AtomicBool,
    /// 落盘与 [`TokenSource::retire`] 互斥: 作废返回时不会还有一次落盘在进行。
    /// 不用 `state`: 作废不该等一次可能很慢的续期请求。
    persist: tokio::sync::Mutex<()>,
}

struct State {
    cur: Option<Token>,
    /// 当前令牌是在第几次 `mark_stale` 之后取得的; 与 `stale_marks` 不等就要强制续期。
    fresh_as_of: u64,
}

impl fmt::Debug for TokenSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSource")
            .field("token_url", &self.token_url)
            .finish_non_exhaustive()
    }
}

impl Config {
    /// 构造带落盘的自动续期令牌源。`store` 为 None 时续期结果只留在内存。
    pub fn token_source(
        &self,
        token: Option<Token>,
        store: Option<Arc<dyn TokenStore>>,
    ) -> TokenSource {
        TokenSource {
            token_url: self.metadata.token_endpoint.clone(),
            client_id: self.client_id.clone(),
            store,
            stale_marks: AtomicU64::new(0),
            state: tokio::sync::Mutex::new(State {
                cur: token,
                fresh_as_of: 0,
            }),
            retired: AtomicBool::new(false),
            persist: tokio::sync::Mutex::new(()),
        }
    }
}

impl TokenSource {
    /// 让下一次取令牌时强制用刷新令牌换新的, 不管当前访问令牌是否到期。
    /// 服务器对一个本地看来没过期的令牌回 401 时调用。
    ///
    /// 不等锁: 续期进行中时标记照样记下, 那次续期完成后下一次取令牌会再换一次 (同 Go 版等锁后置位)。
    pub fn mark_stale(&self) {
        self.stale_marks.fetch_add(1, Ordering::SeqCst);
    }

    /// 作废这个令牌源: 之后续期得到的令牌只留在内存, 不再写进密钥库。等在途的落盘做完才返回,
    /// 所以调用方在它之后删掉密钥库里的令牌, 不会被一次并发的续期写回来 (退出、移除登录)。
    pub async fn retire(&self) {
        self.retired.store(true, Ordering::SeqCst);
        drop(self.persist.lock().await);
    }

    /// 当前可用的访问令牌, 必要时先续期。
    pub async fn token(&self) -> AuthResult<Token> {
        let mut state = self.state.lock().await;
        let marks = self.stale_marks.load(Ordering::SeqCst);

        if state.fresh_as_of == marks
            && let Some(cur) = state.cur.as_ref().filter(|t| t.valid())
        {
            return Ok(cur.clone());
        }
        let refresh = match state.cur.as_ref() {
            Some(cur) if !cur.refresh_token.is_empty() => cur.refresh_token.clone(),
            _ => return Err(AuthError::NoRefreshToken),
        };

        let tok = retrieve_token(
            &self.token_url,
            &self.client_id,
            &[("grant_type", "refresh_token"), ("refresh_token", &refresh)],
        )
        .await
        .map_err(AuthError::Refresh)?;
        state.cur = Some(tok.clone());
        state.fresh_as_of = marks;
        if let Some(store) = &self.store {
            self.persist(store, &tok).await;
        }
        Ok(tok)
    }

    /// 把续期得到的令牌写进密钥库。密钥库调用会阻塞 (Windows 上写后还要读回核对), 放到阻塞线程上做。
    /// 落盘失败不应打断请求 —— 令牌本身是有效的, 最坏结果是下次启动要重新登录。
    async fn persist(&self, store: &Arc<dyn TokenStore>, tok: &Token) {
        let _persisting = self.persist.lock().await;
        if self.retired.load(Ordering::SeqCst) {
            tracing::info!("token source retired, refreshed token kept in memory only");
            return;
        }
        let (store, tok) = (Arc::clone(store), tok.clone());
        let res = tokio::task::spawn_blocking(move || store.save(&tok)).await;
        match res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => tracing::error!(error = %err, "persist refreshed token"),
            Err(err) => tracing::error!(error = %err, "persist refreshed token task failed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_json_matches_go() {
        let tok = Token {
            access_token: "a".into(),
            refresh_token: "r".into(),
            ..Token::default()
        };
        assert_eq!(
            serde_json::to_string(&tok).unwrap_or_default(),
            r#"{"access_token":"a","refresh_token":"r","expiry":"0001-01-01T00:00:00Z"}"#
        );

        let go = r#"{"access_token":"a","token_type":"Bearer","refresh_token":"r","expiry":"2026-12-15T10:00:00.123456789+08:00","expires_in":3600}"#;
        let parsed: Token = serde_json::from_str(go).unwrap_or_default();
        assert_eq!(parsed.token_type, "Bearer");
        assert_eq!(parsed.expires_in, 3600);
        assert_eq!(
            parsed.expiry.map(|t| t.to_string()).as_deref(),
            Some("2026-12-15T02:00:00.123456789Z")
        );

        let zero: Token =
            serde_json::from_str(r#"{"access_token":"a","expiry":"0001-01-01T00:00:00Z"}"#)
                .unwrap_or_default();
        assert_eq!(zero.access_token, "a");
        assert!(zero.expiry.is_none());
        assert!(zero.valid());
    }

    #[test]
    fn token_type_names() {
        let mut tok = Token::default();
        assert_eq!(tok.auth_type(), "Bearer");
        tok.token_type = "bearer".into();
        assert_eq!(tok.auth_type(), "Bearer");
        tok.token_type = "dpop".into();
        assert_eq!(tok.auth_type(), "dpop");
    }

    #[test]
    fn expiry_delta() {
        let soon = Token {
            access_token: "a".into(),
            expiry: Timestamp::now()
                .checked_add(SignedDuration::from_secs(5))
                .ok(),
            ..Token::default()
        };
        assert!(!soon.valid());
    }
}
