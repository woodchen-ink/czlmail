//! 一个登录的 OAuth 令牌在密钥库里的条目, 交给 [`crate::auth::TokenSource`] 续期后落盘 (Go 版 `connect` 里的 save 回调)。

use crate::AppResult;
use crate::auth::{Token, TokenStore};

use super::{Credentials, StoredToken};

/// 某个登录 (`sign_in` 为空即主登录) 在某个授权服务器上的令牌条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeychainTokens {
    credentials: Credentials,
    sign_in: String,
    issuer: String,
}

impl Credentials {
    /// 这个登录的令牌条目, 作为 [`TokenStore`] 交给令牌源。
    pub fn token_store(&self, sign_in: &str, issuer: &str) -> KeychainTokens {
        KeychainTokens {
            credentials: self.clone(),
            sign_in: sign_in.to_owned(),
            issuer: issuer.to_owned(),
        }
    }
}

impl TokenStore for KeychainTokens {
    fn load(&self) -> AppResult<Option<Token>> {
        Ok(self
            .credentials
            .load_token(&self.sign_in, &self.issuer)?
            .map(Token::from))
    }

    fn save(&self, token: &Token) -> AppResult<()> {
        // 落盘失败由令牌源记日志, 不打断请求 (同 Go 版的 save 回调)。
        self.credentials
            .save_token(
                &self.sign_in,
                &self.issuer,
                &StoredToken::from(token.clone()),
            )
            .map_err(Into::into)
    }
}

// 密钥库里的令牌与令牌源用的令牌是同一份 JSON (Go 的 `oauth2.Token`), 字段一一对应。

impl From<StoredToken> for Token {
    fn from(t: StoredToken) -> Self {
        Self {
            access_token: t.access_token,
            token_type: t.token_type,
            refresh_token: t.refresh_token,
            expiry: t.expiry,
            expires_in: t.expires_in,
        }
    }
}

impl From<Token> for StoredToken {
    fn from(t: Token) -> Self {
        Self {
            access_token: t.access_token,
            token_type: t.token_type,
            refresh_token: t.refresh_token,
            expiry: t.expiry,
            expires_in: t.expires_in,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 两种令牌互转不丢字段, JSON 也相同 (都是 Go `oauth2.Token` 的写法)。
    #[test]
    fn token_conversions_keep_every_field() {
        let stored = StoredToken {
            access_token: "at".into(),
            token_type: "Bearer".into(),
            refresh_token: "rt".into(),
            expiry: Some("2026-12-15T02:00:00Z".parse().unwrap()),
            expires_in: 3600,
        };
        let token = Token::from(stored.clone());
        assert_eq!(
            serde_json::to_string(&token).unwrap(),
            serde_json::to_string(&stored).unwrap()
        );
        assert_eq!(StoredToken::from(token), stored);
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    mod system_keyring {
        use super::*;
        use crate::keychain::Keychain;
        use crate::keychain::tests::TEST_SERVICE;

        struct Cleanup<'a>(&'a Credentials, &'a str);

        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self.0.delete_token(self.1, "https://idp.token-store.test");
            }
        }

        /// 经 [`TokenStore`] 写进真实系统密钥库, 用 [`Credentials::load_token`] 读得回, 反之亦然。
        #[test]
        fn token_store_round_trip() {
            if !crate::keychain::tests::system_keyring_available() {
                return;
            }
            let credentials = Credentials::new(Keychain::new(TEST_SERVICE));
            let sign_in = format!("ts{}", std::process::id());
            let _cleanup = Cleanup(&credentials, &sign_in);
            let store = credentials.token_store(&sign_in, "https://idp.token-store.test");

            assert_eq!(store.load().unwrap(), None);
            let token = Token {
                access_token: "at".into(),
                refresh_token: "rt".into(),
                ..Token::default()
            };
            store.save(&token).unwrap();
            assert_eq!(store.load().unwrap(), Some(token.clone()));
            assert_eq!(
                credentials
                    .load_token(&sign_in, "https://idp.token-store.test")
                    .unwrap()
                    .map(Token::from),
                Some(token)
            );
            // 主登录的条目名不同, 读不到附加登录的令牌。
            assert_eq!(
                credentials
                    .token_store("", "https://idp.token-store.test")
                    .load()
                    .unwrap(),
                None
            );
        }
    }
}
