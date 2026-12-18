//! 动态客户端注册 (RFC 7591)。

use serde::{Deserialize, Serialize};

use super::error::{AuthError, AuthResult, RegistrationDecodeError};
use super::metadata::{Metadata, decode_first, http_client};

/// 一次动态客户端注册的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInfo {
    pub id: String,
    pub redirect_uri: String,
}

#[derive(Deserialize)]
struct RegistrationResponse {
    #[serde(default)]
    client_id: Option<String>,
}

#[derive(Serialize)]
struct RegistrationRequest<'a> {
    client_name: &'a str,
    redirect_uris: [&'a str; 1],
    grant_types: [&'a str; 2],
    response_types: [&'a str; 1],
    token_endpoint_auth_method: &'a str,
    application_type: &'a str,
    #[serde(skip_serializing_if = "String::is_empty")]
    scope: String,
}

fn registration_request<'a>(meta: &Metadata, redirect_uri: &'a str) -> RegistrationRequest<'a> {
    RegistrationRequest {
        client_name: "CZL Mail",
        redirect_uris: [redirect_uri],
        grant_types: ["authorization_code", "refresh_token"],
        response_types: ["code"],
        token_endpoint_auth_method: "none",
        application_type: "native",
        scope: meta.scopes().join(" "),
    }
}

/// 动态注册一个公开客户端。
///
/// token_endpoint_auth_method 固定为 none: 桌面端的二进制会分发到用户机器上,
/// 任何嵌进去的 secret 都等同于公开, 声称持有它只会造成虚假的安全感。
/// 流程的实际防护来自 PKCE 与回环重定向。
pub async fn register(meta: &Metadata, redirect_uri: &str) -> AuthResult<ClientInfo> {
    if meta.registration_endpoint.is_empty() {
        // 这是运营方的配置问题, 不是用户能在客户端里解决的, 错误信息要让用户
        // 能直接转述给管理员。
        return Err(AuthError::RegistrationUnsupported {
            issuer: meta.issuer.clone(),
        });
    }

    let body = serde_json::to_vec(&registration_request(meta, redirect_uri))
        .map_err(AuthError::EncodeRegistration)?;

    let client = http_client().map_err(AuthError::Register)?;
    let resp = client
        .post(&meta.registration_endpoint)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
        .await
        .map_err(AuthError::Register)?;

    let status = resp.status();
    if status != reqwest::StatusCode::CREATED && status != reqwest::StatusCode::OK {
        return Err(AuthError::RegisterStatus(status.as_u16()));
    }

    let raw = resp
        .bytes()
        .await
        .map_err(|e| AuthError::DecodeRegistration(RegistrationDecodeError::Read(e)))?;
    let info: RegistrationResponse = decode_first(&raw)
        .map_err(|e| AuthError::DecodeRegistration(RegistrationDecodeError::Json(e)))?;
    match info.client_id {
        Some(id) if !id.is_empty() => Ok(ClientInfo {
            id,
            redirect_uri: redirect_uri.to_owned(),
        }),
        _ => Err(AuthError::NoClientId),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_request_shape() {
        let meta = Metadata {
            scopes_supported: vec![
                "openid".into(),
                "urn:ietf:params:oauth:scope:mail".into(),
                "urn:stalwart:oauth:scope:full".into(),
            ],
            ..Metadata::default()
        };
        let request = registration_request(&meta, "http://127.0.0.1:47821/callback");
        let body = serde_json::to_value(request).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "client_name": "CZL Mail",
                "redirect_uris": ["http://127.0.0.1:47821/callback"],
                "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"],
                "token_endpoint_auth_method": "none",
                "application_type": "native",
                "scope": "openid urn:ietf:params:oauth:scope:mail",
            })
        );
    }

    #[test]
    fn registration_omits_empty_scope() {
        let meta = Metadata {
            scopes_supported: vec!["other".into()],
            ..Metadata::default()
        };
        let request = registration_request(&meta, "http://127.0.0.1:47821/callback");
        let body = serde_json::to_value(request).unwrap();
        assert!(body.get("scope").is_none());
    }

    #[tokio::test]
    async fn register_without_endpoint_is_3010() {
        let meta = Metadata {
            issuer: "https://idp.example".into(),
            ..Metadata::default()
        };
        let err = register(&meta, "http://127.0.0.1:47821/callback").await;
        assert!(matches!(err, Err(ref e) if e.code() == 3010));
    }
}
