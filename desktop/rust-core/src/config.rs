//! 可明文落盘的连接配置 (`config.json`), 以及系统密钥库里的凭据。
//!
//! 数据目录与实例名见 [`crate::paths`]。`config.json` 与 Go 版是同一份文件, 两个版本都要读得懂:
//! 字段名、`null` 的读法与 `omitempty` 都与 Go 相同, 不认识的字段读进来后原样写回。

mod credentials;
mod error;
mod file;
mod store;
mod token_store;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::gojson::null_default;

pub use credentials::{Credentials, StoredToken, password_key, token_key};
pub use error::ConfigError;
pub use file::{File, SignIn};
pub use store::ConfigStore;
pub use token_store::KeychainTokens;

/// 用邮箱 + 应用专用密码走 Basic 认证。任何 JMAP 服务器都支持,
/// 且在账号走外部 SSO 的部署上是唯一不依赖服务端额外配置的方式。
pub const AUTH_PASSWORD: &str = "password";
/// 在浏览器中走授权码流程, 需要服务器支持动态客户端注册。
pub const AUTH_OAUTH: &str = "oauth";

/// 一个登录里可以明文落盘的部分。
///
/// 不含任何凭据: 访问令牌与刷新令牌只进系统密钥库。client_id 不是机密 ——
/// 本应用注册为公开客户端, 它本来就会出现在浏览器地址栏里。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    /// 邮件服务器地址, 如 mail.example.net
    #[serde(default, deserialize_with = "null_default")]
    pub server_host: String,
    /// 决定凭据形态与恢复会话的方式: [`AUTH_PASSWORD`] 或 [`AUTH_OAUTH`]。
    #[serde(default, deserialize_with = "null_default")]
    pub auth_method: String,
    /// `issuer` 与 `session_endpoint` 由发现流程填充, 缓存下来避免每次启动重新发现。
    /// `issuer` 指向授权服务器, `session_endpoint` 指向邮件服务器, 二者可能不同。
    #[serde(default, deserialize_with = "null_default")]
    pub issuer: String,
    #[serde(default, deserialize_with = "null_default")]
    pub session_endpoint: String,
    /// `client_id` 与 `redirect_uri` 来自动态注册, 成对缓存: 端口变了就得重新注册。
    #[serde(default, deserialize_with = "null_default")]
    pub client_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub redirect_uri: String,
    /// Go 版没有作用域时写 `null` (nil 切片), 这里用 `None` 表示, 写回时同样是 `null`。
    #[serde(default)]
    pub scopes: Option<Vec<String>>,
    /// 动态注册 `client_id` 时申报的权限。服务器可以把客户端限制在注册时申报的范围内
    /// (Stalwart 如此), 所以它与本次要申请的权限不一致时得重新注册; `None` 是没申报权限的旧注册,
    /// 或用户自己填的客户端 ID (不是本应用注册的)。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_scopes: Option<Vec<String>>,
    /// 会话建立后由服务器给出, 仅用于界面显示与密钥库的条目名。
    #[serde(default, deserialize_with = "null_default")]
    pub username: String,
    /// 用户退出了这个登录, 但还有别的登录在用: 配置与缓存留着, 凭据已删, 启动时不连。
    /// 重新登录 (同一个用户) 后清掉。
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "is_false"
    )]
    pub signed_out: bool,
    /// 本版本不认识的字段 (更新的版本写的), 原样保留。
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl Config {
    /// 是否已完成过一次登录。
    pub fn configured(&self) -> bool {
        if self.session_endpoint.is_empty() {
            return false;
        }
        if self.auth_method == AUTH_PASSWORD {
            return !self.username.is_empty();
        }
        !self.issuer.is_empty() && !self.client_id.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured() {
        let password = Config {
            session_endpoint: "https://a/jmap".to_owned(),
            auth_method: AUTH_PASSWORD.to_owned(),
            username: "me@a".to_owned(),
            ..Config::default()
        };
        assert!(password.configured());
        assert!(
            !Config {
                username: String::new(),
                ..password.clone()
            }
            .configured()
        );
        let oauth = Config {
            session_endpoint: "https://a/jmap".to_owned(),
            auth_method: AUTH_OAUTH.to_owned(),
            issuer: "https://idp".to_owned(),
            client_id: "c".to_owned(),
            ..Config::default()
        };
        assert!(oauth.configured());
        assert!(!Config::default().configured());
    }
}
