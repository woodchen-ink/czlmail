//! 登录页的即时反馈 (Go `api_signin_hint.go` 的 `DiscoverSignIn` 与 `api_signin.go` 的 `ProbeServer`)。
//!
//! 登录自动配置: 邮件服务器把登录交给外部身份提供商时, 管理员在域名下放一个 `/.well-known/czlmail.json`,
//! 客户端据此直接显示「使用 XX 登录」, 用户不必手填 IdP 地址与客户端 ID:
//!
//! ```json
//! {"version": 1, "oauth": {"name": "CZL Connect", "issuer": "https://connect.example", "clientId": "xxxx"}}
//! ```
//!
//! czlmail 网关也放这个文件, 带 gateway 对象而不是 oauth, 登录页据此说明密码是网关后台生成的应用专用密码:
//!
//! ```json
//! {"version": 1, "gateway": {"name": "czlmail 网关", "adminUrl": "https://mail.example/admin/"}}
//! ```
//!
//! 依次查找服务器主机名与其上级域名 (mail.example.net → example.net), 取第一个有效的。
//! 只走 HTTPS: 文件决定用户去哪里输入密码, 来源必须由域名证书保证, 不接受 DNS TXT 这类可被劫持的渠道。

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{AppResult, auth, gojson::null_default};

/// 整个查找的上限。
const HINT_TIMEOUT: Duration = Duration::from_secs(8);
/// 单个地址的上限。
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
const HINT_MAX_BYTES: usize = 64 << 10;
const MAX_REDIRECTS: usize = 5;

/// 自动发现到的登录方式。name / issuer / clientId 是单点登录, 没有时为空 (clientId 为空即没有单点登录)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SignInHint {
    name: String,
    issuer: String,
    client_id: String,
    /// 服务器是 czlmail 网关时给出, 否则为 null。
    gateway: Option<GatewayHint>,
    /// 找到配置文件的地址, 界面上显示以便核对。
    source: String,
}

/// czlmail 网关的名称与后台地址。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct GatewayHint {
    name: String,
    admin_url: String,
}

/// 对一个服务器地址的 OAuth 探测结果, 供登录界面决定显示什么。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProbeResult {
    /// 该地址上的授权服务器标识。
    issuer: String,
    /// 为假时无法动态注册客户端, 登录不可能成功。
    supports_registration: bool,
    /// 实际会申请的权限, 展示给用户看清楚授权范围。
    scopes: Vec<String>,
}

/// 检查某个地址是否提供 OAuth 授权服务, 让登录界面在用户点登录之前就给出反馈。
pub(super) async fn probe_server(host: &str) -> AppResult<ProbeResult> {
    let meta = auth::discover_for_resource(host).await?;
    Ok(ProbeResult {
        issuer: meta.issuer.clone(),
        supports_registration: !meta.registration_endpoint.is_empty(),
        scopes: meta.scopes(),
    })
}

/// 为服务器地址查找登录自动配置, 找不到时为 `None`。
pub(super) async fn discover_sign_in(server: &str) -> Option<SignInHint> {
    let host = server.trim();
    if host.is_empty() {
        return None;
    }
    let full = if host.contains("://") {
        host.to_owned()
    } else {
        format!("https://{host}")
    };
    let url = url::Url::parse(&full).ok()?;
    let hostname = url.host_str().filter(|h| !h.is_empty())?.to_owned();
    let client = hint_client()?;
    let lookup = async {
        for h in hint_hosts(&hostname) {
            let endpoint = format!("https://{h}/.well-known/czlmail.json");
            match fetch_hint(&client, &endpoint).await {
                Ok(hint) => return Some(hint),
                Err(err) => tracing::info!(url = %endpoint, err, "sign-in hint not found"),
            }
        }
        None
    };
    tokio::time::timeout(HINT_TIMEOUT, lookup)
        .await
        .ok()
        .flatten()
}

/// 跟随跳转 (example.net → www.example.net), 但不允许降级到 HTTP。
fn hint_client() -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.url().scheme() != "https" {
                attempt.error("refuse non-https redirect")
            } else if attempt.previous().len() >= MAX_REDIRECTS {
                attempt.error("too many redirects")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .ok()
}

async fn fetch_hint(client: &reqwest::Client, endpoint: &str) -> Result<SignInHint, String> {
    let mut resp = client
        .get(endpoint)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err(format!("status {}", resp.status().as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        let room = HINT_MAX_BYTES.saturating_sub(body.len());
        body.extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or_default());
        if body.len() >= HINT_MAX_BYTES {
            break;
        }
    }
    parse_sign_in_hint(&body, endpoint)
}

/// 要查找的主机名: 自身及去掉最左一段后的上级域名, 不查到顶级域。
fn hint_hosts(hostname: &str) -> Vec<String> {
    let lower = hostname.to_lowercase();
    let labels: Vec<&str> = lower.split('.').collect();
    (0..labels.len().saturating_sub(1))
        .filter_map(|i| labels.get(i..).map(|l| l.join(".")))
        .collect()
}

#[derive(Deserialize)]
struct HintDoc {
    #[serde(default)]
    oauth: Option<OAuthSection>,
    #[serde(default)]
    gateway: Option<GatewaySection>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OAuthSection {
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(default, deserialize_with = "null_default")]
    issuer: String,
    #[serde(default, deserialize_with = "null_default")]
    client_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GatewaySection {
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(default, deserialize_with = "null_default")]
    admin_url: String,
}

/// 解读 czlmail.json, 既没有可用的单点登录也不是网关时报错。
fn parse_sign_in_hint(body: &[u8], endpoint: &str) -> Result<SignInHint, String> {
    let doc: HintDoc = serde_json::Deserializer::from_slice(body)
        .into_iter()
        .next()
        .ok_or_else(|| "empty document".to_owned())?
        .map_err(|e| e.to_string())?;
    let mut hint = SignInHint {
        source: endpoint.to_owned(),
        ..SignInHint::default()
    };
    if let Some(o) = doc.oauth
        && !o.client_id.is_empty()
        && o.issuer.starts_with("https://")
    {
        hint.name = o.name.trim().to_owned();
        if hint.name.is_empty() {
            hint.name = o.issuer.trim_start_matches("https://").to_owned();
        }
        hint.issuer = o.issuer;
        hint.client_id = o.client_id;
    }
    if let Some(g) = doc.gateway {
        hint.gateway = Some(GatewayHint {
            name: g.name.trim().to_owned(),
            admin_url: web_url(&g.admin_url),
        });
    }
    if hint.client_id.is_empty() && hint.gateway.is_none() {
        return Err("neither an oauth nor a gateway section".to_owned());
    }
    Ok(hint)
}

/// 只留 http(s) 地址, 其它 (javascript:、file: 等) 一律丢掉: 界面会把它交给系统浏览器打开。
fn web_url(raw: &str) -> String {
    match url::Url::parse(raw.trim()) {
        Ok(u)
            if matches!(u.scheme(), "https" | "http")
                && u.host_str().is_some_and(|h| !h.is_empty()) =>
        {
            u.to_string()
        }
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn test_hint_hosts() {
        assert_eq!(
            hint_hosts("Mail.Example.net"),
            ["mail.example.net", "example.net"]
        );
        assert_eq!(hint_hosts("example.net"), ["example.net"]);
        assert!(hint_hosts("localhost").is_empty());
    }

    #[test]
    fn parse_hint_sections() {
        let hint = parse_sign_in_hint(
            br#"{"version":1,"oauth":{"name":"","issuer":"https://idp.example","clientId":"abc"},
                 "gateway":{"name":" GW ","adminUrl":"javascript:alert(1)"}}"#,
            "https://example.net/.well-known/czlmail.json",
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&hint).unwrap(),
            json!({"name": "idp.example", "issuer": "https://idp.example", "clientId": "abc",
                   "gateway": {"name": "GW", "adminUrl": ""},
                   "source": "https://example.net/.well-known/czlmail.json"})
        );
        // 非 https 的 issuer 不算单点登录; 也不是网关时报错。
        assert!(
            parse_sign_in_hint(br#"{"oauth":{"issuer":"http://idp","clientId":"x"}}"#, "u")
                .is_err()
        );
        let gw = parse_sign_in_hint(
            br#"{"gateway":{"name":"G","adminUrl":"https://gw.example/admin/"}}"#,
            "u",
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(&gw).unwrap()["gateway"],
            json!({"name": "G", "adminUrl": "https://gw.example/admin/"})
        );
        assert_eq!(serde_json::to_value(&gw).unwrap()["clientId"], json!(""));
    }

    #[tokio::test]
    async fn discover_sign_in_of_nothing_is_null() {
        assert_eq!(discover_sign_in("  ").await, None);
        let t = crate::app::testing::TestApp::new();
        assert_eq!(
            t.app.call("DiscoverSignIn", vec!["".into()]).await.unwrap(),
            json!(null)
        );
    }
}
