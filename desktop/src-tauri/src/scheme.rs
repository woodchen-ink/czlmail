//! 界面所在的自定义协议 (`wails`): 界面资源与本地路径同源。
//!
//! Go 版由 Wails AssetServer 同时提供嵌入的界面资源与 `/czl-*` 本地路径 (头像代理、附件预览、
//! 正文图片缓存), 两者同源, 界面用相对路径 fetch。这里照做: `/czl-*` 原样转给内核的
//! [`LocalHttp`](czlmail_core::local_http::LocalHttp) (响应头由它给出), 其余从嵌入资源取,
//! 带上 Tauri 按 `tauri.conf.json` 算好的 CSP。
//!
//! 沙箱 iframe (邮件正文) 是不透明源, 请求不到这里; 正文里的本地图片由父页面 fetch 成 data:
//! 再交给 iframe, 那套做法不受影响。

use std::{borrow::Cow, sync::OnceLock};

use czlmail_core::local_http::{self, LocalRequest, LocalResponse};
use tauri::{
    AppHandle, Manager, UriSchemeContext, UriSchemeResponder, Wry,
    http::{self, Request, Response, StatusCode},
};

use crate::host::Shell;

/// 前端构建时生成 (frontend/lib/csp-srcdoc-hashes.cjs): 邮件正文 srcdoc iframe 里桥接脚本的哈希。
const SRCDOC_HASHES: &str = "csp-srcdoc.json";

pub(crate) fn handle(
    ctx: UriSchemeContext<'_, Wry>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let app = ctx.app_handle().clone();
    let path = request.uri().path().to_owned();
    if local_http::is_local_path(&path) {
        let local = app.state::<Shell>().local();
        let request = local_request(&request);
        tauri::async_runtime::spawn(async move {
            responder.respond(local_response(local.serve(request).await));
        });
        return;
    }
    responder.respond(asset_response(&app, &path));
}

fn local_request(request: &Request<Vec<u8>>) -> LocalRequest {
    LocalRequest {
        method: request.method().as_str().to_owned(),
        path_and_query: request.uri().path_and_query().map_or_else(
            || request.uri().path().to_owned(),
            |pq| pq.as_str().to_owned(),
        ),
        headers: request
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.as_str().to_owned(), value.to_owned()))
            })
            .collect(),
    }
}

fn local_response(response: LocalResponse) -> Response<Cow<'static, [u8]>> {
    let mut builder = Response::builder().status(response.status);
    for (name, value) in &response.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    builder
        .body(Cow::Owned(response.body))
        .unwrap_or_else(|err| {
            tracing::warn!(%err, "build local path response");
            status_only(StatusCode::INTERNAL_SERVER_ERROR)
        })
}

fn asset_response(app: &AppHandle<Wry>, path: &str) -> Response<Cow<'static, [u8]>> {
    let Some(asset) = app.asset_resolver().get(path.to_owned()) else {
        return status_only(StatusCode::NOT_FOUND);
    };
    // 找不到的资源 Tauri 会退回 index.html; 要的明明是别的文件 (带扩展名) 时按 404 处理。
    if asset.mime_type.starts_with("text/html") && !serves_html(path) {
        return status_only(StatusCode::NOT_FOUND);
    }
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(http::header::CONTENT_TYPE, asset.mime_type.as_str());
    if let Some(csp) = asset.csp_header.as_deref() {
        let csp = with_sources(csp, "script-src", srcdoc_hashes(app));
        builder = builder.header("Content-Security-Policy", csp);
    }
    builder
        .body(Cow::Owned(asset.bytes))
        .unwrap_or_else(|_| status_only(StatusCode::INTERNAL_SERVER_ERROR))
}

/// 路径是否本该得到 HTML: 目录、无扩展名的路由或 .html。
fn serves_html(path: &str) -> bool {
    let last = path.rsplit('/').next().unwrap_or_default();
    !last.contains('.') || last.ends_with(".html")
}

fn status_only(status: StatusCode) -> Response<Cow<'static, [u8]>> {
    let mut response = Response::new(Cow::Borrowed(&[][..]));
    *response.status_mut() = status;
    response
}

/// 正文 iframe 继承主页面的 CSP, 它的桥接脚本要靠哈希放行。读一次, 之后复用。
fn srcdoc_hashes(app: &AppHandle<Wry>) -> &'static [String] {
    static HASHES: OnceLock<Vec<String>> = OnceLock::new();
    HASHES.get_or_init(|| {
        let hashes = app
            .asset_resolver()
            .get(SRCDOC_HASHES.to_owned())
            .filter(|asset| asset.mime_type.starts_with("application/json"))
            .and_then(|asset| parse_srcdoc_hashes(&asset.bytes));
        if hashes.is_none() {
            tracing::error!("csp-srcdoc.json missing from the frontend build, mail bodies cannot run their script");
        }
        hashes.unwrap_or_default()
    })
}

fn parse_srcdoc_hashes(bytes: &[u8]) -> Option<Vec<String>> {
    let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let list = value.get("script-src")?.as_array()?;
    let hashes: Vec<String> = list
        .iter()
        .filter_map(|item| item.as_str())
        // 只收哈希源, 文件被改坏也放不进别的东西 (如 'unsafe-inline')。
        .filter(|item| item.starts_with("'sha256-") && item.ends_with('\''))
        .map(str::to_owned)
        .collect();
    Some(hashes)
}

/// 给 CSP 的某条指令追加来源; 没有这条指令时以 `'self'` 起头新建。
fn with_sources(csp: &str, directive: &str, extra: &[String]) -> String {
    if extra.is_empty() {
        return csp.to_owned();
    }
    let mut found = false;
    let mut parts: Vec<String> = csp
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            let name = part.split_whitespace().next().unwrap_or_default();
            if name.eq_ignore_ascii_case(directive) {
                found = true;
                format!("{part} {}", extra.join(" "))
            } else {
                part.to_owned()
            }
        })
        .collect();
    if !found {
        parts.push(format!("{directive} 'self' {}", extra.join(" ")));
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_to_the_directive() {
        let extra = vec!["'sha256-abc='".to_owned()];
        assert_eq!(
            with_sources(
                "default-src 'self'; script-src 'self' 'nonce-1'",
                "script-src",
                &extra
            ),
            "default-src 'self'; script-src 'self' 'nonce-1' 'sha256-abc='"
        );
        assert_eq!(
            with_sources("default-src 'self'", "script-src", &extra),
            "default-src 'self'; script-src 'self' 'sha256-abc='"
        );
        assert_eq!(
            with_sources("default-src 'self'", "script-src", &[]),
            "default-src 'self'"
        );
    }

    #[test]
    fn srcdoc_hashes_only_accepts_hash_sources() {
        let json = br#"{"script-src":["'sha256-abc='","'unsafe-inline'","https:"]}"#;
        assert_eq!(
            parse_srcdoc_hashes(json),
            Some(vec!["'sha256-abc='".to_owned()])
        );
        assert_eq!(parse_srcdoc_hashes(b"<!doctype html>"), None);
    }

    #[test]
    fn html_fallback_only_for_routes() {
        assert!(serves_html("/"));
        assert!(serves_html("/index.html"));
        assert!(serves_html("/settings"));
        assert!(!serves_html("/favicon.png"));
        assert!(!serves_html("/_next/static/chunks/x.js"));
    }

    #[test]
    fn local_request_keeps_query_and_headers() {
        let request = Request::builder()
            .uri("http://wails.localhost/czl-avatar?email=a%40b.c")
            .header("Accept", "image/*")
            .body(Vec::new())
            .unwrap();
        let local = local_request(&request);
        assert_eq!(local.method, "GET");
        assert_eq!(local.path_and_query, "/czl-avatar?email=a%40b.c");
        assert_eq!(local.header("accept"), Some("image/*"));
    }

    #[test]
    fn local_response_keeps_status_and_headers() {
        let response = local_response(LocalResponse {
            status: 415,
            headers: vec![("Cache-Control".to_owned(), "no-store".to_owned())],
            body: b"x".to_vec(),
        });
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(response.headers()["cache-control"], "no-store");
        assert_eq!(response.body().as_ref(), b"x");
    }
}
