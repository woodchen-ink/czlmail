//! 令牌端点的一次请求 (换授权码、续期), 行为照 x/oauth2 的 `doTokenRoundTrip`。

use jiff::{SignedDuration, Timestamp};
use serde_json::Value;

use super::encode::encode_values;
use super::metadata::http_client;
use super::token::Token;

/// 令牌响应最多读 1MB, 同 x/oauth2。
const MAX_BODY: usize = 1 << 20;

/// 令牌端点的一次请求失败。
///
/// `Response` 对应 x/oauth2 的 `RetrieveError`: 服务器回了非 2xx, 或 2xx 里带着 `error`。
/// 其余变体是连不上、读不完或响应读不懂, 都不是"服务器拒绝"。
#[derive(Debug, thiserror::Error)]
pub enum TokenEndpointError {
    #[error("token request failed")]
    Http(#[source] reqwest::Error),
    #[error("token endpoint returned status {status} {error_code}")]
    Response {
        status: u16,
        /// 响应里的 `error` 字段, 没有时为空串。
        error_code: String,
        error_description: String,
    },
    #[error("cannot parse token response")]
    Parse,
    #[error("server response missing access_token")]
    MissingAccessToken,
}

impl TokenEndpointError {
    /// 授权服务器是否明确拒绝了这次请求: 刷新令牌已失效、被撤销, 或客户端已被删除。
    ///
    /// 取不到令牌的其它原因 (连不上授权服务器、5xx、授权服务器自称暂时不可用) 返回 false。
    pub fn is_rejected(&self) -> bool {
        let Self::Response {
            status, error_code, ..
        } = self
        else {
            return false;
        };
        if error_code == "temporarily_unavailable" || error_code == "server_error" {
            return false;
        }
        // RFC 6749 §5.2: 刷新令牌无效回 400 invalid_grant, 客户端认证失败回 401 invalid_client。
        // 不按 error 字段白名单判断: 各家授权服务器对"这个刷新令牌我不认"的写法并不统一,
        // 而 400/401 已经说明请求本身被拒绝, 原样重发不会成功。
        *status == 400 || *status == 401
    }
}

/// 向令牌端点 POST 表单。公开客户端没有 secret, client_id 只能放在请求体里,
/// 用 basic auth 风格发送会被服务器当成缺少凭据。
pub(super) async fn retrieve_token(
    token_url: &str,
    client_id: &str,
    params: &[(&str, &str)],
) -> Result<Token, TokenEndpointError> {
    let mut pairs = params.to_vec();
    if !client_id.is_empty() {
        pairs.push(("client_id", client_id));
    }
    let client = http_client().map_err(TokenEndpointError::Http)?;
    let resp = client
        .post(token_url)
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(encode_values(&pairs))
        .send()
        .await
        .map_err(TokenEndpointError::Http)?;

    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(media_type)
        .unwrap_or_default();
    let mut body = resp
        .bytes()
        .await
        .map_err(TokenEndpointError::Http)?
        .to_vec();
    body.truncate(MAX_BODY);

    let mut token = parse_token_response(status, &content_type, &body)?;
    // 续期响应不带新的刷新令牌时沿用旧的, 不能把它覆盖成空。
    if token.refresh_token.is_empty()
        && let Some((_, rt)) = params.iter().find(|(k, _)| *k == "refresh_token")
    {
        token.refresh_token = (*rt).to_owned();
    }
    Ok(token)
}

/// `mime.ParseMediaType` 的类型部分: 去掉参数、转小写。
fn media_type(raw: &str) -> String {
    raw.split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn parse_token_response(
    status: u16,
    content_type: &str,
    body: &[u8],
) -> Result<Token, TokenEndpointError> {
    let failure = !(200..=299).contains(&status);
    let fail = |error_code: String, error_description: String| TokenEndpointError::Response {
        status,
        error_code,
        error_description,
    };

    let token = match content_type {
        // 有些端点回查询串格式。
        "application/x-www-form-urlencoded" | "text/plain" => {
            let Ok(text) = std::str::from_utf8(body) else {
                return Err(if failure {
                    fail(String::new(), String::new())
                } else {
                    TokenEndpointError::Parse
                });
            };
            let get = |key: &str| {
                url::form_urlencoded::parse(text.as_bytes())
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default()
            };
            let error_code = get("error");
            if failure || !error_code.is_empty() {
                return Err(fail(error_code, get("error_description")));
            }
            let expires: i64 = get("expires_in").parse().unwrap_or(0);
            Token {
                access_token: get("access_token"),
                token_type: get("token_type"),
                refresh_token: get("refresh_token"),
                expiry: expiry_after(expires),
                expires_in: 0,
            }
        }
        _ => {
            let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(body) else {
                return Err(if failure {
                    fail(String::new(), String::new())
                } else {
                    TokenEndpointError::Parse
                });
            };
            let string = |key: &str| {
                obj.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let error_code = string("error");
            if failure || !error_code.is_empty() {
                return Err(fail(error_code, string("error_description")));
            }
            let expires_in = match obj.get("expires_in") {
                None | Some(Value::Null) => 0,
                // x/oauth2 的 expirationTime: 数字或数字串, 超过 int32 截到上限。
                Some(Value::Number(n)) => n.as_i64().ok_or(TokenEndpointError::Parse)?,
                Some(Value::String(s)) => s.parse().map_err(|_| TokenEndpointError::Parse)?,
                Some(_) => return Err(TokenEndpointError::Parse),
            }
            .min(i64::from(i32::MAX));
            Token {
                access_token: string("access_token"),
                token_type: string("token_type"),
                refresh_token: string("refresh_token"),
                expiry: expiry_after(expires_in),
                expires_in,
            }
        }
    };
    if token.access_token.is_empty() {
        return Err(TokenEndpointError::MissingAccessToken);
    }
    Ok(token)
}

fn expiry_after(seconds: i64) -> Option<Timestamp> {
    if seconds == 0 {
        return None;
    }
    Timestamp::now()
        .checked_add(SignedDuration::from_secs(seconds))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(status: u16, code: &str) -> TokenEndpointError {
        TokenEndpointError::Response {
            status,
            error_code: code.into(),
            error_description: String::new(),
        }
    }

    #[test]
    fn parses_json_and_form_responses() {
        let tok = parse_token_response(
            200,
            "application/json",
            br#"{"access_token":"a","token_type":"bearer","refresh_token":"r","expires_in":"3600"}"#,
        );
        let tok = tok.ok().unwrap_or_default();
        assert_eq!(tok.access_token, "a");
        assert_eq!(tok.expires_in, 3600);
        assert!(tok.expiry.is_some());

        let tok = parse_token_response(
            200,
            "application/x-www-form-urlencoded",
            b"access_token=a&expires_in=x",
        )
        .ok()
        .unwrap_or_default();
        assert_eq!(tok.access_token, "a");
        assert!(tok.expiry.is_none());
    }

    #[test]
    fn error_in_200_is_a_response_error() {
        let err = parse_token_response(200, "application/json", br#"{"error":"invalid_grant"}"#);
        assert!(matches!(
            err,
            Err(TokenEndpointError::Response { status: 200, .. })
        ));
    }

    #[test]
    fn unparsable_failure_keeps_status() {
        let err = parse_token_response(503, "text/html", b"<html>");
        assert!(matches!(err, Err(ref e) if !e.is_rejected()));
        assert!(matches!(
            err,
            Err(TokenEndpointError::Response { status: 503, .. })
        ));
        assert!(matches!(
            parse_token_response(200, "application/json", b"{}"),
            Err(TokenEndpointError::MissingAccessToken)
        ));
    }

    #[test]
    fn rejection_rules() {
        assert!(response(400, "invalid_grant").is_rejected());
        assert!(response(401, "invalid_client").is_rejected());
        assert!(!response(400, "temporarily_unavailable").is_rejected());
        assert!(!response(503, "").is_rejected());
        assert!(!TokenEndpointError::Parse.is_rejected());
    }
}
