//! Blob 上传与下载 (RFC 8620 §6)。不占 API 请求的并发名额。
//!
//! 与 go-jmap 自带的上传下载不同 (Go 版 `syncer/blob.go` 已绕开它们, 原因照搬):
//!
//!   - 上传时它固定发送 Content-Type: application/json, 不管实际内容是什么。
//!     RFC 8620 §6.1 规定服务器按这个头记录 blob 的类型; 有的服务器(如 Node 写的
//!     JMAP 网关)还会按 JSON 解析请求体, 附件、Sieve 脚本一律 400。
//!   - 下载时它把 {type} 与 {name} 原样替换成 application/octet-stream 与 filename,
//!     不做 URI 模板要求的编码。类型里的 "/" 一旦落在路径段里, 地址就多出一段,
//!     服务器按 404 处理。

use std::collections::HashMap;

use bytes::Bytes;
use reqwest::StatusCode;
use reqwest::header::CONTENT_TYPE;
use serde::Deserialize;

use crate::jmap::client::{Client, content_type, http_error};
use crate::jmap::error::{JmapError, JmapResult};
use crate::jmap::serde_util::null_default;

/// 上传的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadResponse {
    #[serde(default, deserialize_with = "null_default")]
    pub account_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub blob_id: String,
    /// 服务器记录的类型。
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    pub content_type: String,
    #[serde(default, deserialize_with = "null_default")]
    pub size: u64,
}

/// 展开 uploadUrl / downloadUrl 模板。
///
/// RFC 8620 §2 规定这两个地址是 RFC 6570 第 1 级模板: 每个变量做简单字符串展开,
/// 除非保留字符(字母、数字与 "-._~")以外一律百分号编码 —— 包括 "/", 所以
/// "application/pdf" 展开为 "application%2Fpdf", 不论变量在路径里还是查询串里。
pub(crate) fn expand_blob_url(template: &str, vars: &HashMap<&str, &str>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    loop {
        let Some(open) = rest.find('{') else {
            out.push_str(rest);
            return out;
        };
        let Some(len) = rest.get(open..).and_then(|s| s.find('}')) else {
            out.push_str(rest);
            return out;
        };
        let (head, tail) = rest.split_at(open);
        let (var, after) = tail.split_at(len + 1);
        out.push_str(head);
        let name = var.get(1..var.len() - 1).unwrap_or_default();
        match vars.get(name) {
            Some(value) => uri_template_escape(value, &mut out),
            // 不认识的变量原样保留, 与 go-jmap 的行为一致。
            None => out.push_str(var),
        }
        rest = after;
    }
}

/// 按 RFC 6570 简单展开编码: 只保留 unreserved 字符。
fn uri_template_escape(s: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &c in s.as_bytes() {
        if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(c));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(c >> 4)]));
            out.push(char::from(HEX[usize::from(c & 15)]));
        }
    }
}

/// 进行中的下载, 逐块读。读到的总量超过上限时报 [`JmapError::TooLarge`]。
pub struct Download {
    resp: reqwest::Response,
    content_type: String,
    limit: Option<u64>,
    read: u64,
}

impl Download {
    /// 服务器回的 Content-Type (下载地址里的 type 固定为 application/octet-stream, 多数服务器照它回)。
    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    /// 服务器声明的长度, 没有时为 None。
    pub fn content_length(&self) -> Option<u64> {
        self.resp.content_length()
    }

    /// 下一块数据, 读完为 None。
    pub async fn chunk(&mut self) -> JmapResult<Option<Bytes>> {
        let Some(chunk) = self.resp.chunk().await.map_err(JmapError::Transport)? else {
            return Ok(None);
        };
        self.read = self.read.saturating_add(chunk.len() as u64);
        if let Some(limit) = self.limit.filter(|limit| self.read > *limit) {
            return Err(JmapError::TooLarge { limit });
        }
        Ok(Some(chunk))
    }

    /// 读完整个 blob。
    pub async fn bytes(mut self) -> JmapResult<Vec<u8>> {
        let mut out = Vec::with_capacity(
            usize::try_from(self.content_length().unwrap_or(0).min(16 << 20)).unwrap_or(0),
        );
        while let Some(chunk) = self.chunk().await? {
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
}

impl Client {
    /// 流式下载一个 blob。`limit` 为上限 (字节), 服务器声明的长度已超出时不读正文直接报错。
    pub async fn download(
        &self,
        account_id: &str,
        blob_id: &str,
        limit: Option<u64>,
    ) -> JmapResult<Download> {
        let session = self.session();
        // 类型与文件名只影响服务器回给我们的响应头, 调用方自己决定怎么展示,
        // 所以沿用 go-jmap 的取值, 只是按模板规则编码。
        let vars = HashMap::from([
            ("accountId", account_id),
            ("blobId", blob_id),
            ("type", "application/octet-stream"),
            ("name", "filename"),
        ]);
        let target = expand_blob_url(&session.download_url, &vars);
        let http = self.http();
        let resp = http.send(http.client.get(target)).await?;
        if resp.status() != StatusCode::OK {
            return Err(http_error(resp).await);
        }
        if let (Some(limit), Some(len)) = (limit, resp.content_length())
            && len > limit
        {
            return Err(JmapError::TooLarge { limit });
        }
        Ok(Download {
            content_type: content_type(&resp),
            resp,
            limit,
            read: 0,
        })
    }

    /// 下载整个 blob 到内存, 超过 `limit` 字节报 [`JmapError::TooLarge`]。
    pub async fn download_bytes(
        &self,
        account_id: &str,
        blob_id: &str,
        limit: u64,
    ) -> JmapResult<Vec<u8>> {
        self.download(account_id, blob_id, Some(limit))
            .await?
            .bytes()
            .await
    }

    /// 上传一段数据, 以给定的 Content-Type 上传, 空串按 application/octet-stream。
    /// `body` 可以是内存数据, 也可以是 `tokio::fs::File` (流式)。知道大小时传 `size`:
    /// 超过会话的 maxSizeUpload 时不发请求, 直接报 [`JmapError::TooLarge`]。
    ///
    /// 注意: 上传得到的 blob 只对上传者可见, 且在被某封邮件引用前可能被服务器回收,
    /// 因此只能在即将发送时上传, 不能提前上传后长期持有。
    pub async fn upload(
        &self,
        account_id: &str,
        content_type: &str,
        body: impl Into<reqwest::Body>,
        size: Option<u64>,
    ) -> JmapResult<UploadResponse> {
        let session = self.session();
        let max = session.core().max_size_upload;
        if let Some(size) = size
            && max > 0
            && size > max
        {
            return Err(JmapError::TooLarge { limit: max });
        }
        let content_type = if content_type.is_empty() {
            "application/octet-stream"
        } else {
            content_type
        };
        let target = expand_blob_url(
            &session.upload_url,
            &HashMap::from([("accountId", account_id)]),
        );
        let http = self.http();
        // 不用带读超时的客户端: 请求体发完之前收不到响应头, 读超时会把慢网上的大附件掐断。
        let builder = http
            .stream
            .post(target)
            .header(CONTENT_TYPE, content_type)
            .body(body.into());
        let resp = http.send(builder).await?;
        // RFC 8620 §6.1 的成功响应是 201 Created; 不少服务器(包括 Stalwart)回 200。
        if resp.status() != StatusCode::OK && resp.status() != StatusCode::CREATED {
            return Err(http_error(resp).await);
        }
        let data = resp.bytes().await.map_err(JmapError::Transport)?;
        serde_json::from_slice(&data).map_err(JmapError::Decode)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jmap::limit::Limiter;
    use crate::jmap::test_support::{TestAuth, serve, test_session};
    use axum::Router;
    use axum::extract::{OriginalUri, State};
    use axum::http::{HeaderMap, StatusCode as AxStatus};
    use axum::response::IntoResponse;
    use axum::routing::{any, get};
    use std::sync::{Arc, Mutex};

    fn blob_client(base: &str, upload: &str, download: &str) -> Client {
        let mut session = test_session(
            "",
            &format!("{base}{upload}"),
            &format!("{base}{download}"),
            "",
            4,
        );
        session.set_max_size_upload_for_test(100);
        Client::with_session_for_test(Arc::new(TestAuth::default()), session, Limiter::new())
    }

    #[derive(Default)]
    struct Seen {
        content_type: Option<String>,
        path: String,
        body: Vec<u8>,
    }

    // 上传带调用方给的类型, 未知时 application/octet-stream, 请求体原样到达; 201 与 200 都算成功。
    #[tokio::test]
    async fn test_upload_blob_content_type() {
        let body: &[u8] = b"require \"fileinto\";\r\n\x00\xff";
        for (give, want, status) in [
            ("application/sieve", "application/sieve", AxStatus::CREATED),
            ("", "application/octet-stream", AxStatus::OK),
        ] {
            let seen = Arc::new(Mutex::new(Seen::default()));
            let app = Router::new()
                .fallback(any(
                    move |State(seen): State<Arc<Mutex<Seen>>>, uri: OriginalUri, headers: HeaderMap, data: Bytes| async move {
                        let ct = headers.get("content-type").and_then(|v| v.to_str().ok()).map(str::to_owned);
                        let mut s = seen.lock().unwrap();
                        s.content_type = ct.clone();
                        s.path = uri.path().to_owned();
                        s.body = data.to_vec();
                        let answer = serde_json::json!({"accountId": "a 1", "blobId": "B1", "type": ct, "size": data.len()});
                        (status, [("content-type", "application/json")], answer.to_string()).into_response()
                    },
                ))
                .with_state(seen.clone());
            let base = serve(app).await;
            let c = blob_client(&base, "/upload/{accountId}/", "");
            let up = c
                .upload(
                    "a 1",
                    give,
                    Bytes::from_static(body),
                    Some(body.len() as u64),
                )
                .await
                .unwrap();
            let s = seen.lock().unwrap();
            assert_eq!(s.content_type.as_deref(), Some(want), "{give:?}");
            assert_eq!(up.content_type, want);
            assert_eq!(s.body, body);
            assert_eq!(up.size, body.len() as u64);
            assert_eq!(up.blob_id, "B1");
            assert_eq!(s.path, "/upload/a%201/");
        }
    }

    // 上传不受 API 的读超时限制: 发请求体加服务器处理比读超时久也照样成功 (慢网上传大附件);
    // 对照: 同样慢的下载响应头仍按读超时报错。
    #[tokio::test]
    async fn test_upload_not_cut_by_read_timeout() {
        let slow = || async {
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            (
                [("content-type", "application/json")],
                r#"{"accountId":"a","blobId":"B1","type":"application/octet-stream","size":1}"#,
            )
        };
        let app = Router::new()
            .route("/up/{account}", axum::routing::post(slow))
            .route("/d/{blob}", get(slow));
        let base = serve(app).await;
        let mut session = test_session(
            "",
            &format!("{base}/up/{{accountId}}"),
            &format!("{base}/d/{{blobId}}"),
            "",
            4,
        );
        session.set_max_size_upload_for_test(100);
        let c = Client::with_session_for_test_timeout(
            Arc::new(TestAuth::default()),
            session,
            Limiter::new(),
            std::time::Duration::from_millis(150),
        );
        let up = c.upload("a", "", vec![0u8; 1], Some(1)).await.unwrap();
        assert_eq!(up.blob_id, "B1");
        assert!(c.download_bytes("a", "B1", 1024).await.is_err());
    }

    // 已知大小超过会话的 maxSizeUpload 时不发请求。
    #[tokio::test]
    async fn test_upload_too_large() {
        let c = blob_client("http://127.0.0.1:1", "/upload/{accountId}/", "");
        let err = c
            .upload("a", "", vec![0u8; 101], Some(101))
            .await
            .unwrap_err();
        assert!(matches!(err, JmapError::TooLarge { limit: 100 }));
    }

    // 下载地址按 RFC 6570 第 1 级展开: 类型里的 "/" 也要编码,
    // 不论 {type} 在路径段里还是查询串里; GET 不带 Content-Type。
    #[tokio::test]
    async fn test_download_blob_url() {
        for (template, want) in [
            (
                "/download/{accountId}/{blobId}/{type}/{name}",
                "/download/a%201/P%3A2%2Fx/application%2Foctet-stream/filename",
            ),
            (
                "/download/{accountId}/{blobId}/{name}?accept={type}",
                "/download/a%201/P%3A2%2Fx/filename?accept=application%2Foctet-stream",
            ),
        ] {
            let seen = Arc::new(Mutex::new(Seen::default()));
            let app =
                Router::new()
                    .fallback(any(
                        |State(seen): State<Arc<Mutex<Seen>>>,
                         uri: OriginalUri,
                         headers: HeaderMap| async move {
                            let mut s = seen.lock().unwrap();
                            s.path = uri.to_string();
                            s.content_type = headers
                                .get("content-type")
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_owned);
                            "data"
                        },
                    ))
                    .with_state(seen.clone());
            let base = serve(app).await;
            let c = blob_client(&base, "", template);
            let data = c.download_bytes("a 1", "P:2/x", 1024).await.unwrap();
            let s = seen.lock().unwrap();
            assert_eq!(s.path, want, "{template}");
            assert_eq!(s.content_type, None, "GET sent Content-Type");
            assert_eq!(data, b"data");
        }
    }

    // 下载超过上限: 声明了长度的直接拒绝, 流式读到超出时报错。
    #[tokio::test]
    async fn test_download_limit() {
        let app = Router::new().route("/d/{blob}", get(|| async { "0123456789" }));
        let base = serve(app).await;
        let c = blob_client(&base, "", "/d/{blobId}");
        assert!(matches!(
            c.download_bytes("a", "B", 9).await,
            Err(JmapError::TooLarge { limit: 9 })
        ));
        assert_eq!(c.download_bytes("a", "B", 10).await.unwrap(), b"0123456789");

        let mut d = c.download("a", "B", None).await.unwrap();
        d.limit = Some(4);
        assert!(matches!(
            d.bytes().await,
            Err(JmapError::TooLarge { limit: 4 })
        ));
    }

    // 失败时: 非 JSON 只报状态, JSON 问题详情原样带回。
    #[tokio::test]
    async fn test_blob_errors() {
        let app = Router::new().fallback(any(|method: axum::http::Method| async move {
            if method == axum::http::Method::POST {
                return (AxStatus::BAD_REQUEST, "empty body").into_response();
            }
            (
                AxStatus::NOT_FOUND,
                [("content-type", "application/json")],
                r#"{"type":"urn:ietf:params:jmap:error:notFound","status":404,"detail":"no such blob"}"#,
            )
                .into_response()
        }));
        let base = serve(app).await;
        let c = blob_client(
            &base,
            "/upload/{accountId}/",
            "/download/{accountId}/{blobId}/{name}?accept={type}",
        );

        let err = c
            .upload("a", "", Bytes::from_static(b"x"), None)
            .await
            .unwrap_err();
        assert!(
            matches!(
                err,
                JmapError::Http {
                    status: 400,
                    problem: None
                }
            ),
            "{err:?}"
        );
        assert_eq!(err.code(), 1102);

        let err = c.download("a", "B", None).await.err().unwrap();
        match err {
            JmapError::Http {
                status: 404,
                problem: Some(p),
            } => assert_eq!(p.detail(), Some("no such blob")),
            other => panic!("download error {other:?}"),
        }
    }

    #[test]
    fn test_expand_blob_url() {
        let got = expand_blob_url(
            "https://h/d/{accountId}/{blobId}/{name}?t={type}&x={unknown}",
            &HashMap::from([
                ("accountId", "u@example.com"),
                ("blobId", "b~-._1"),
                ("name", "Q1 report (final).pdf"),
                ("type", "application/pdf"),
            ]),
        );
        let want = "https://h/d/u%40example.com/b~-._1/Q1%20report%20%28final%29.pdf?t=application%2Fpdf&x={unknown}";
        assert_eq!(got, want);
        // 没闭合的括号原样保留。
        assert_eq!(
            expand_blob_url("https://h/{accountId", &HashMap::new()),
            "https://h/{accountId"
        );
    }
}
