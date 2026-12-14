//! 系统密钥库里的登录凭据: OAuth 令牌与应用专用密码。
//!
//! 刻意不提供"存到配置文件"的回落路径: 有回落就一定会在密钥库不可用时被静默使用,
//! 而一个明文躺在磁盘上的长期刷新令牌, 比一次明确的登录失败危险得多。

use std::fmt;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use super::ConfigError;
use crate::gojson::null_default;
use crate::keychain::{Keychain, KeychainError};

/// OAuth 令牌在密钥库里的条目名, 让同一台机器上的多个服务器各自持有独立条目。
/// 附加登录的条目名带上它的前缀: 同一个授权服务器上的两个用户各有各的令牌。主登录沿用旧条目名。
pub fn token_key(sign_in: &str, issuer: &str) -> String {
    if sign_in.is_empty() {
        format!("oauth:{issuer}")
    } else {
        format!("oauth:{sign_in}|{issuer}")
    }
}

/// 应用专用密码的条目名, 按会话地址与用户名区分条目, 同一台机器上可以并存多个邮箱。
pub fn password_key(session_endpoint: &str, username: &str) -> String {
    format!("password:{session_endpoint}|{username}")
}

/// 存在密钥库里的 OAuth 令牌, JSON 与 Go 版 `oauth2.Token` 相同。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredToken {
    #[serde(default, deserialize_with = "null_default")]
    pub access_token: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub token_type: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub refresh_token: String,
    /// 访问令牌的过期时间; `None` 表示不过期 (Go 的零值时间)。
    #[serde(default, with = "go_time")]
    pub expiry: Option<Timestamp>,
    /// 令牌端点回的 `expires_in` (秒), Go 版原样存着; 判断过期看 `expiry`。
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "is_zero"
    )]
    pub expires_in: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// 不把令牌打进日志。
impl fmt::Debug for StoredToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredToken")
            .field("token_type", &self.token_type)
            .field("has_refresh_token", &!self.refresh_token.is_empty())
            .field("expiry", &self.expiry)
            .finish_non_exhaustive()
    }
}

/// Go 的 `time.Time` 在 JSON 里的写法: RFC 3339 (可带小数秒与时区偏移)。`omitempty` 不省略结构体,
/// 所以没有过期时间时 Go 写零值 `0001-01-01T00:00:00Z`; 这里读作 `None`, 写回同样的零值。
mod go_time {
    use jiff::Timestamp;
    use serde::{Deserialize, Deserializer, Serializer};

    const ZERO: &str = "0001-01-01T00:00:00Z";

    pub(super) fn serialize<S: Serializer>(
        value: &Option<Timestamp>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(ts) => serializer.collect_str(ts),
            None => serializer.serialize_str(ZERO),
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Timestamp>, D::Error> {
        let Some(text) = Option::<String>::deserialize(deserializer)? else {
            return Ok(None);
        };
        let ts: Timestamp = text.parse().map_err(serde::de::Error::custom)?;
        let zero: Timestamp = ZERO.parse().map_err(serde::de::Error::custom)?;
        Ok((ts != zero).then_some(ts))
    }
}

/// 某个服务名下的登录凭据。程序里用 [`Credentials::app`]; 测试用测试专用的服务名,
/// 不碰本机正式版的条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    keychain: Keychain,
}

impl Credentials {
    pub fn app() -> Self {
        Self::new(Keychain::app())
    }

    pub fn new(keychain: Keychain) -> Self {
        Self { keychain }
    }

    pub fn keychain(&self) -> &Keychain {
        &self.keychain
    }

    /// 取 OAuth 令牌。没存过 (未登录) 时为 `None`。
    pub fn load_token(
        &self,
        sign_in: &str,
        issuer: &str,
    ) -> Result<Option<StoredToken>, ConfigError> {
        let Some(raw) = found(self.keychain.get(&token_key(sign_in, issuer)))? else {
            return Ok(None);
        };
        serde_json::from_str(&raw)
            .map(Some)
            .map_err(ConfigError::ParseCredential)
    }

    /// 把令牌写入密钥库。刷新令牌轮换时也走这里。
    pub fn save_token(
        &self,
        sign_in: &str,
        issuer: &str,
        token: &StoredToken,
    ) -> Result<(), ConfigError> {
        let raw = serde_json::to_string(token).map_err(ConfigError::EncodeCredential)?;
        self.keychain.set(&token_key(sign_in, issuer), &raw)?;
        Ok(())
    }

    /// 清除已保存的令牌, 用于退出登录。没存过也算成功。
    pub fn delete_token(&self, sign_in: &str, issuer: &str) -> Result<(), ConfigError> {
        self.keychain
            .delete_if_exists(&token_key(sign_in, issuer))?;
        Ok(())
    }

    /// 取应用专用密码。没存过时为 `None`。
    pub fn load_password(
        &self,
        session_endpoint: &str,
        username: &str,
    ) -> Result<Option<String>, ConfigError> {
        found(self.keychain.get(&password_key(session_endpoint, username)))
    }

    /// 把应用专用密码写入密钥库。与令牌一样没有明文回落路径。
    pub fn save_password(
        &self,
        session_endpoint: &str,
        username: &str,
        password: &str,
    ) -> Result<(), ConfigError> {
        self.keychain
            .set(&password_key(session_endpoint, username), password)?;
        Ok(())
    }

    /// 清除已保存的应用专用密码。没存过也算成功。
    pub fn delete_password(
        &self,
        session_endpoint: &str,
        username: &str,
    ) -> Result<(), ConfigError> {
        self.keychain
            .delete_if_exists(&password_key(session_endpoint, username))?;
        Ok(())
    }
}

/// 条目不存在不是错误。
fn found(result: Result<String, KeychainError>) -> Result<Option<String>, ConfigError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(KeychainError::NotFound) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_key_per_sign_in() {
        assert_eq!(
            token_key("", "https://idp"),
            "oauth:https://idp",
            "primary token key must stay unchanged"
        );
        assert_ne!(
            token_key("s2", "https://idp"),
            token_key("", "https://idp"),
            "extra sign-ins need their own token entry"
        );
        assert_eq!(
            password_key("https://a/jmap", "me@a"),
            "password:https://a/jmap|me@a"
        );
    }

    /// Go 版 oauth2.Token 存进密钥库的 JSON 读得懂, 写回的字段与 Go 相同。
    #[test]
    fn stored_token_matches_go_json() {
        let go = r#"{"access_token":"at","token_type":"Bearer","refresh_token":"rt","expiry":"2026-12-15T10:00:00.1234567+08:00","expires_in":3600}"#;
        let token: StoredToken = serde_json::from_str(go).unwrap();
        assert_eq!(token.access_token, "at");
        assert_eq!(token.refresh_token, "rt");
        assert_eq!(
            token.expiry,
            Some("2026-12-15T02:00:00.1234567Z".parse().unwrap())
        );
        assert_eq!(token.expires_in, 3600);
        assert_eq!(
            serde_json::to_string(&token).unwrap(),
            r#"{"access_token":"at","token_type":"Bearer","refresh_token":"rt","expiry":"2026-12-15T02:00:00.1234567Z","expires_in":3600}"#
        );

        // 没有过期时间的令牌: Go 写零值时间, 不写空字段。
        let bare: StoredToken =
            serde_json::from_str(r#"{"access_token":"at","expiry":"0001-01-01T00:00:00Z"}"#)
                .unwrap();
        assert_eq!(bare.expiry, None);
        assert_eq!(
            serde_json::to_string(&bare).unwrap(),
            r#"{"access_token":"at","expiry":"0001-01-01T00:00:00Z"}"#
        );
        assert!(
            !format!("{token:?}").contains("at\""),
            "token leaked into Debug"
        );
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    mod system_keyring {
        use super::*;
        use crate::keychain::tests::TEST_SERVICE;

        /// 测试专用服务名下的条目, 结束时 (含断言失败) 删掉。
        struct Cleanup<'a> {
            credentials: &'a Credentials,
            sign_in: String,
            endpoint: String,
        }

        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self
                    .credentials
                    .delete_token(&self.sign_in, "https://idp.test");
                let _ = self.credentials.delete_password(&self.endpoint, "me@test");
            }
        }

        /// 令牌与密码经真实系统密钥库写入、读回、删除; 没存过时读作 `None`, 删除不报错。
        #[test]
        fn credentials_round_trip() {
            if !crate::keychain::tests::system_keyring_available() {
                return;
            }
            let credentials = Credentials::new(Keychain::new(TEST_SERVICE));
            let pid = std::process::id();
            let cleanup = Cleanup {
                credentials: &credentials,
                sign_in: format!("s{pid}"),
                endpoint: format!("https://config-test-{pid}/jmap"),
            };
            let (sign_in, endpoint) = (cleanup.sign_in.as_str(), cleanup.endpoint.as_str());

            assert_eq!(
                credentials.load_token(sign_in, "https://idp.test").unwrap(),
                None
            );
            let token = StoredToken {
                access_token: "at".to_owned(),
                token_type: "Bearer".to_owned(),
                refresh_token: "rt".to_owned(),
                expiry: Some("2026-12-15T02:00:00Z".parse().unwrap()),
                expires_in: 0,
            };
            credentials
                .save_token(sign_in, "https://idp.test", &token)
                .unwrap();
            assert_eq!(
                credentials.load_token(sign_in, "https://idp.test").unwrap(),
                Some(token)
            );
            credentials
                .delete_token(sign_in, "https://idp.test")
                .unwrap();
            credentials
                .delete_token(sign_in, "https://idp.test")
                .unwrap();
            assert_eq!(
                credentials.load_token(sign_in, "https://idp.test").unwrap(),
                None
            );

            assert_eq!(
                credentials.load_password(endpoint, "me@test").unwrap(),
                None
            );
            credentials
                .save_password(endpoint, "me@test", "app-password")
                .unwrap();
            assert_eq!(
                credentials
                    .load_password(endpoint, "me@test")
                    .unwrap()
                    .as_deref(),
                Some("app-password")
            );
            credentials.delete_password(endpoint, "me@test").unwrap();
            assert_eq!(
                credentials.load_password(endpoint, "me@test").unwrap(),
                None
            );
            drop(cleanup);
        }
    }
}
