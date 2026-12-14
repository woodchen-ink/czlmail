//! 授权服务器的发现: RFC 9728 资源元数据 → RFC 8414 授权服务器元数据。

use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::error::{AuthError, AuthResult, MetadataFetchError};

/// 发现与注册用的超时, 短于交互式授权本身。
const HTTP_TIMEOUT: Duration = Duration::from_secs(20);

/// 发现、注册、换令牌与续期共用的 HTTP 客户端设置。
pub(super) fn http_client() -> Result<reqwest::Client, reqwest::Error> {
    reqwest::Client::builder().timeout(HTTP_TIMEOUT).build()
}

/// 授权服务器元数据 (RFC 8414) 中本应用用得到的部分。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Metadata {
    #[serde(default, deserialize_with = "null_as_default")]
    pub issuer: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub authorization_endpoint: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub token_endpoint: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub registration_endpoint: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub scopes_supported: Vec<String>,
    #[serde(
        default,
        rename = "code_challenge_methods_supported",
        deserialize_with = "null_as_default"
    )]
    pub code_challenge_methods: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub grant_types_supported: Vec<String>,
}

/// Go 的 JSON 解码遇到 `null` 时保留零值, serde 默认会报错。
fn null_as_default<'de, D, T>(de: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(de)?.unwrap_or_default())
}

/// 同 Go 的 `json.NewDecoder(r).Decode`: 只读第一个 JSON 值, 后面多出的内容不管。
pub(super) fn decode_first<T: DeserializeOwned>(body: &[u8]) -> Result<T, serde_json::Error> {
    let mut de = serde_json::Deserializer::from_slice(body);
    T::deserialize(&mut de)
}

/// 从主机名取回授权服务器元数据。
///
/// 先试 RFC 8414 的 oauth-authorization-server, 再退到 OpenID Connect 的
/// openid-configuration: 前者才是 OAuth 的规范位置, 后者是多数实现的兼容别名。
pub async fn discover(host: &str) -> AuthResult<Metadata> {
    let base = normalize_host(host)?;
    let client =
        http_client().map_err(|e| AuthError::Discover(Box::new(MetadataFetchError::Http(e))))?;

    let mut last_err = MetadataFetchError::Status(0);
    for path in [
        "/.well-known/oauth-authorization-server",
        "/.well-known/openid-configuration",
    ] {
        match fetch_metadata(&client, &format!("{base}{path}")).await {
            Ok(meta) => {
                meta.validate()?;
                return Ok(meta);
            }
            Err(err) => last_err = err,
        }
    }
    Err(AuthError::Discover(Box::new(last_err)))
}

async fn fetch_metadata(
    client: &reqwest::Client,
    endpoint: &str,
) -> Result<Metadata, MetadataFetchError> {
    let resp = client
        .get(endpoint)
        .send()
        .await
        .map_err(MetadataFetchError::Http)?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err(MetadataFetchError::Status(resp.status().as_u16()));
    }
    let body = resp.bytes().await.map_err(MetadataFetchError::Http)?;
    decode_first(&body).map_err(MetadataFetchError::Decode)
}

impl Metadata {
    /// 拒绝缺少必需端点或不支持 S256 的服务器。
    ///
    /// 不接受降级到 plain challenge: PKCE 的 plain 方法在本地回环场景下几乎不提供保护,
    /// 宁可明确失败也不要在用户以为走了 PKCE 时静默退化。
    fn validate(&self) -> AuthResult<()> {
        if self.authorization_endpoint.is_empty() || self.token_endpoint.is_empty() {
            return Err(AuthError::MissingEndpoints);
        }
        if !self.code_challenge_methods.is_empty()
            && !self.code_challenge_methods.iter().any(|m| m == "S256")
        {
            return Err(AuthError::NoS256);
        }
        Ok(())
    }

    /// 本应用要申请的权限, 只保留服务器声明支持的部分。
    ///
    /// offline_access 决定能否拿到 refresh token —— 没有它, 每次令牌过期都要重新走一遍
    /// 浏览器授权, 桌面客户端会变得不可用。
    pub fn scopes(&self) -> Vec<String> {
        const WANT: [&str; 7] = [
            "openid",
            // 邮件服务器校验外部 IdP 的令牌时, 靠 userinfo 里的 email 识别用户
            // (Stalwart 的 claimUsername 通常就是 email)。漏了它令牌照样能发下来,
            // 但邮件服务器会认不出这是谁。
            "email",
            "profile",
            "offline_access",
            "urn:ietf:params:oauth:scope:mail",
            "urn:ietf:params:oauth:scope:contacts",
            "urn:ietf:params:oauth:scope:calendars",
        ];
        // 服务器没有声明 scopes_supported 时按 RFC 8414 不能推断, 原样申请。
        WANT.iter()
            .filter(|s| {
                self.scopes_supported.is_empty() || self.scopes_supported.iter().any(|x| x == *s)
            })
            .map(|s| (*s).to_owned())
            .collect()
    }
}

/// 由邮件服务器地址推出 JMAP 会话地址。
///
/// 刻意接受参数而不是用 `Metadata::issuer`: 授权服务器与邮件服务器可以是两台机器。
/// 当邮件服务器把认证委托给外部 IdP 时, issuer 指向 IdP, 拿它拼会话地址
/// 会把 JMAP 请求打到身份提供商上。
pub fn session_endpoint(mail_host: &str) -> AuthResult<String> {
    Ok(normalize_host(mail_host)? + "/.well-known/jmap")
}

/// 接受 "mail.example.net" 或 "https://mail.example.net/" 两种写法, 返回 `协议://主机[:端口]`。
///
/// 用 `url` 校验地址, 但输出按用户写的主机部分原样拼 (同 Go 的 `u.Host`):
/// `url` 会把主机转小写、去掉默认端口, 输出跟着变会让同一个服务器在配置里有两种写法。
fn normalize_host(host: &str) -> AuthResult<String> {
    let host = host.trim();
    if host.is_empty() {
        return Err(AuthError::EmptyAddress);
    }
    let full = if host.contains("://") {
        host.to_owned()
    } else {
        format!("https://{host}")
    };

    let parsed = url::Url::parse(&full).map_err(AuthError::InvalidAddress)?;
    let hostname = parsed.host_str().unwrap_or_default();
    if parsed.scheme() != "https" && hostname != "localhost" && hostname != "127.0.0.1" {
        return Err(AuthError::NotHttps);
    }

    // `://` 之后到第一个 / ? # 为止是 authority, 再去掉 userinfo。
    let rest = full.split_once("://").map(|(_, r)| r).unwrap_or_default();
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let authority = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    Ok(format!("{}://{}", parsed.scheme(), authority))
}

/// 受保护资源元数据 (RFC 9728) 中本应用用得到的部分。
#[derive(Debug, Default, Deserialize)]
struct ResourceMetadata {
    #[serde(default, deserialize_with = "null_as_default")]
    authorization_servers: Vec<String>,
}

/// 只凭邮件服务器地址找到应当去哪里授权。
///
/// 邮件服务器可能自己就是授权服务器, 也可能把认证委托给外部 IdP ——
/// 后一种情况下它只校验令牌, 不会把用户重定向过去。唯一不需要用户额外填写
/// 任何东西的办法, 是由邮件服务器按 RFC 9728 在 oauth-protected-resource 里
/// 声明它信任的授权服务器。这是运营方的配置, 不是用户的。
///
/// 取不到资源元数据时回落到把邮件服务器本身当授权服务器, 兼容未实现 RFC 9728 的部署。
pub async fn discover_for_resource(mail_host: &str) -> AuthResult<Metadata> {
    let base = normalize_host(mail_host)?;
    match fetch_authorization_server(&base).await {
        Some(issuer) => discover(&issuer).await,
        None => discover(&base).await,
    }
}

/// 资源元数据里声明的第一个授权服务器, 取不到时返回 None。
async fn fetch_authorization_server(base: &str) -> Option<String> {
    let client = http_client().ok()?;
    let resp = client
        .get(format!("{base}/.well-known/oauth-protected-resource"))
        .send()
        .await
        .ok()?;
    if resp.status() != reqwest::StatusCode::OK {
        return None;
    }
    let body = resp.bytes().await.ok()?;
    let prm: ResourceMetadata = decode_first(&body).ok()?;
    prm.authorization_servers
        .iter()
        .map(|s| s.trim())
        .find(|s| !s.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_host_accepts_both_forms() {
        assert_eq!(
            normalize_host(" mail.example.net ").ok().as_deref(),
            Some("https://mail.example.net")
        );
        assert_eq!(
            normalize_host("https://user@Mail.Example.net:443/path?q")
                .ok()
                .as_deref(),
            Some("https://Mail.Example.net:443")
        );
        assert_eq!(
            normalize_host("http://127.0.0.1:8080/").ok().as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert!(matches!(normalize_host("  "), Err(AuthError::EmptyAddress)));
        assert!(matches!(
            normalize_host("http://mail.example.net"),
            Err(AuthError::NotHttps)
        ));
        assert!(matches!(
            normalize_host("https://exa mple.net"),
            Err(AuthError::InvalidAddress(_))
        ));
    }

    #[test]
    fn session_endpoint_uses_mail_host() {
        assert_eq!(
            session_endpoint("mail.example.net").ok().as_deref(),
            Some("https://mail.example.net/.well-known/jmap")
        );
    }

    #[test]
    fn scopes_filter_by_supported() {
        let all = Metadata::default().scopes();
        assert_eq!(all.len(), 7);
        let meta = Metadata {
            scopes_supported: vec!["openid".into(), "offline_access".into(), "x".into()],
            ..Metadata::default()
        };
        assert_eq!(meta.scopes(), vec!["openid", "offline_access"]);
    }

    #[test]
    fn validate_requires_endpoints_and_s256() {
        let mut meta = Metadata {
            authorization_endpoint: "https://a/authorize".into(),
            ..Metadata::default()
        };
        assert!(matches!(meta.validate(), Err(AuthError::MissingEndpoints)));
        meta.token_endpoint = "https://a/token".into();
        assert!(meta.validate().is_ok());
        meta.code_challenge_methods = vec!["plain".into()];
        assert!(matches!(meta.validate(), Err(AuthError::NoS256)));
        meta.code_challenge_methods.push("S256".into());
        assert!(meta.validate().is_ok());
    }

    #[test]
    fn metadata_decodes_nulls_and_trailing_data() {
        let meta: Metadata = decode_first(
            br#"{"issuer":"https://a","authorization_endpoint":"https://a/auth","token_endpoint":"https://a/token","registration_endpoint":null,"scopes_supported":null,"extra":1} trailing"#,
        )
        .unwrap_or_default();
        assert_eq!(meta.issuer, "https://a");
        assert_eq!(meta.registration_endpoint, "");
        assert!(meta.scopes_supported.is_empty());
    }
}
