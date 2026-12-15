//! 上传与下载 blob。
//!
//! 地址模板的展开 (RFC 6570 第 1 级, 类型里的 "/" 也要编码) 与上传的 Content-Type 由 `jmap` 模块处理:
//! go-jmap 上传时固定发 application/json, 下载时不编码 {type}, Go 版因此自己实现了这两处。

use super::{SyncError, SyncResult, Syncer};
use crate::jmap::{Download, UploadResponse};

impl Syncer {
    /// 流式下载一个 blob。
    pub async fn download_blob(&self, account_id: &str, blob_id: &str) -> SyncResult<Download> {
        self.client
            .download(&self.server(account_id), blob_id, None)
            .await
            .map_err(|source| SyncError::Blob {
                what: "download blob",
                source,
            })
    }

    /// 以给定的 Content-Type 上传, 空串按 application/octet-stream; 返回 blob id、服务器识别的类型与大小。
    ///
    /// 注意: 上传得到的 blob 只对上传者可见, 且在被某封邮件引用前可能被服务器回收,
    /// 因此只能在即将发送时上传, 不能提前上传后长期持有。
    pub async fn upload_blob(
        &self,
        account_id: &str,
        content_type: &str,
        data: Vec<u8>,
    ) -> SyncResult<UploadResponse> {
        self.upload(account_id, content_type, data, "upload blob")
            .await
    }

    pub(super) async fn upload(
        &self,
        account_id: &str,
        content_type: &str,
        data: Vec<u8>,
        what: &'static str,
    ) -> SyncResult<UploadResponse> {
        let size = data.len() as u64;
        self.client
            .upload(&self.server(account_id), content_type, data, Some(size))
            .await
            .map_err(|source| SyncError::Blob { what, source })
    }

    /// 服务器允许的单个上传大小, 未知时为 0。
    pub fn max_upload_bytes(&self) -> u64 {
        self.session().core().max_size_upload
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::extract::OriginalUri;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use serde_json::json;

    use super::super::testing::{fake_server, session_at, syncer_with_session};

    // 上传带调用方给的类型, 未知时 application/octet-stream, 请求体原样到达; 201 与 200 都算成功。
    #[tokio::test]
    async fn test_upload_blob_content_type() {
        let body = b"require \"fileinto\";\r\n\x00\xff".to_vec();
        for (give, want, status) in [
            (
                "application/sieve",
                "application/sieve",
                StatusCode::CREATED,
            ),
            ("", "application/octet-stream", StatusCode::OK),
        ] {
            let seen = Arc::new(Mutex::new((String::new(), String::new(), Vec::new())));
            let record = seen.clone();
            let upload = Router::new().route(
                "/upload/{account}/",
                post(move |uri: OriginalUri, headers: HeaderMap, data: axum::body::Bytes| {
                    let record = record.clone();
                    async move {
                        let ct = headers
                            .get("content-type")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_owned();
                        *record.lock().unwrap() = (ct.clone(), uri.path().to_owned(), data.to_vec());
                        (
                            status,
                            axum::Json(json!({"accountId": "a 1", "blobId": "B1", "type": ct, "size": data.len()})),
                        )
                    }
                }),
            );
            let (base, _) = fake_server(|_, _| (String::new(), json!({})), upload).await;
            let (s, _dir) = syncer_with_session(session_at(&base, json!({})), "");
            let up = s.upload_blob("a 1", give, body.clone()).await.unwrap();
            let (got_type, got_path, got_body) = seen.lock().unwrap().clone();
            assert_eq!(got_type, want, "{give:?}");
            assert_eq!(up.content_type, want);
            assert_eq!(got_body, body);
            assert_eq!(up.size, body.len() as u64);
            assert_eq!(up.blob_id, "B1");
            assert_eq!(got_path, "/upload/a%201/");
        }
    }

    // 下载地址按 RFC 6570 第 1 级展开: 类型里的 "/" 也要编码。
    #[tokio::test]
    async fn test_download_blob_url() {
        let seen = Arc::new(Mutex::new(String::new()));
        let record = seen.clone();
        let download = Router::new().route(
            "/download/{a}/{b}/{name}",
            get(move |uri: OriginalUri| {
                let record = record.clone();
                async move {
                    *record.lock().unwrap() = uri.to_string();
                    "data"
                }
            }),
        );
        let (base, _) = fake_server(|_, _| (String::new(), json!({})), download).await;
        let (s, _dir) = syncer_with_session(session_at(&base, json!({})), "");
        let data = s
            .download_blob("a 1", "P:2/x")
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(data, b"data");
        assert_eq!(
            seen.lock().unwrap().as_str(),
            "/download/a%201/P%3A2%2Fx/filename?type=application%2Foctet-stream"
        );
    }

    // 失败时报 1102。
    #[tokio::test]
    async fn test_blob_errors() {
        let routes = Router::new()
            .route("/upload/{a}/", post(|| async { (StatusCode::BAD_REQUEST, "empty body") }))
            .route(
                "/download/{a}/{b}/{name}",
                get(|| async {
                    (
                        StatusCode::NOT_FOUND,
                        [("content-type", "application/json")],
                        r#"{"type":"urn:ietf:params:jmap:error:notFound","status":404,"detail":"no such blob"}"#,
                    )
                }),
            );
        let (base, _) = fake_server(|_, _| (String::new(), json!({})), routes).await;
        let (s, _dir) = syncer_with_session(session_at(&base, json!({})), "");
        let err = s.upload_blob("a", "", b"x".to_vec()).await.unwrap_err();
        assert_eq!(err.code(), 1102);
        assert_eq!(err.to_string(), "upload blob failed");
        match s.download_blob("a", "B").await {
            Err(err) => assert_eq!(err.code(), 1102),
            Ok(_) => panic!("download should fail"),
        }
    }
}
