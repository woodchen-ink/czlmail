//! `/czl-*` 本地路径的请求与响应在原生壳与内核之间的编码 (Go 版 `CzlServe` / `serveLocal`)。
//!
//! 原生壳交来完整地址 (iOS 为 `czl-local://app/czl-blob?...`, Android 为 `https://localhost/czl-blob?...`)
//! 与请求头 JSON 对象; 内核的 [`LocalHttp`] 只认路径与查询, 自定义 scheme 的主机名没有意义。
//! 响应头交回时是 JSON 对象, 同名头只取第一个 (同 Go 版)。

use std::collections::HashMap;

use czlmail_core::local_http::{LocalRequest, LocalResponse};
use serde_json::{Map, Value};

/// 把原生壳交来的请求换成内核的 [`LocalRequest`]; 地址解析不了时为 `None` (Go 版回 400)。
pub(crate) fn request(method: &str, url: &str, headers_json: &str) -> Option<LocalRequest> {
    let parsed = url::Url::parse(url).ok()?;
    let mut path_and_query = parsed.path().to_owned();
    if let Some(query) = parsed.query() {
        path_and_query.push('?');
        path_and_query.push_str(query);
    }
    // 请求头解析不了时当作没有 (同 Go 版忽略 Unmarshal 的错误)。
    let headers = serde_json::from_str::<HashMap<String, String>>(headers_json)
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v))
        .collect();
    Some(LocalRequest {
        method: if method.is_empty() {
            "GET".to_owned()
        } else {
            method.to_ascii_uppercase()
        },
        path_and_query,
        headers,
    })
}

/// 400: 地址解析不了。
pub(crate) fn bad_request() -> LocalResponse {
    plain(400, "bad request")
}

/// 503: 内核还没启动 (原生壳在启动完成前不会转来请求, 只防万一)。
pub(crate) fn not_started() -> LocalResponse {
    plain(503, "core not started")
}

fn plain(status: u16, text: &str) -> LocalResponse {
    let mut response = LocalResponse::empty(status);
    response.headers.extend([
        (
            "Content-Type".to_owned(),
            "text/plain; charset=utf-8".to_owned(),
        ),
        ("X-Content-Type-Options".to_owned(), "nosniff".to_owned()),
    ]);
    response.body = format!("{text}\n").into_bytes();
    response
}

/// 响应头编成 JSON 对象, 同名头只取第一个。
pub(crate) fn headers_json(response: &LocalResponse) -> String {
    let mut map = Map::new();
    for (name, value) in &response.headers {
        map.entry(name.clone())
            .or_insert_with(|| Value::String(value.clone()));
    }
    Value::Object(map).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ios_and_android_urls_keep_path_and_query() {
        let ios = request(
            "GET",
            "czl-local://app/czl-blob?account=c&blob=x%2Fy&type=image/png",
            r#"{"Accept":"image/*"}"#,
        )
        .unwrap();
        assert_eq!(
            ios.path_and_query,
            "/czl-blob?account=c&blob=x%2Fy&type=image/png"
        );
        assert_eq!(ios.path(), "/czl-blob");
        assert_eq!(ios.header("accept"), Some("image/*"));
        assert_eq!(ios.headers[0].0, "accept");

        let android = request("get", "https://localhost/czl-avatar?email=a%40b.c", "").unwrap();
        assert_eq!(android.method, "GET");
        assert_eq!(android.path_and_query, "/czl-avatar?email=a%40b.c");
        assert!(android.headers.is_empty());

        let bare = request("GET", "czl-local://app/czl-remote", "{}").unwrap();
        assert_eq!(bare.path_and_query, "/czl-remote");
    }

    #[test]
    fn relative_url_is_rejected() {
        assert!(request("GET", "/czl-blob", "{}").is_none());
        assert_eq!(bad_request().status, 400);
        assert_eq!(not_started().status, 503);
    }

    #[test]
    fn headers_keep_first_value() {
        let response = LocalResponse {
            status: 200,
            headers: vec![
                ("Cache-Control".to_owned(), "no-store".to_owned()),
                ("Vary".to_owned(), "a".to_owned()),
                ("Vary".to_owned(), "b".to_owned()),
            ],
            body: Vec::new(),
        };
        let json: Value = serde_json::from_str(&headers_json(&response)).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"Cache-Control":"no-store","Vary":"a"})
        );
    }
}
