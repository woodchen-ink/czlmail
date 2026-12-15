//! 查询 GitHub Releases 上最新的正式发布。

use std::time::Duration;

use jiff::Timestamp;
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, USER_AGENT};
use serde::{Deserialize, Deserializer, Serialize};

use super::error::UpdateError;
use super::package::asset_name;
use crate::gojson::null_default;

/// 发布版本的 GitHub 仓库。
pub const REPO: &str = "woodchen-ink/czlmail";

/// CI 生成的哈希清单文件名, 格式同 sha256sum 输出。
pub const CHECKSUM_ASSET: &str = "SHA256SUMS";

pub(super) const UPDATER_AGENT: &str = "czlmail-updater";

/// 查询与哈希清单的超时 (Go 版 `http.Client{Timeout: 30s}`)。
pub(super) const TIMEOUT: Duration = Duration::from_secs(30);

/// 发布信息的大小上限。
const MAX_RELEASE_BYTES: usize = 4 << 20;

/// 一个可用版本。字段名与 Go 版的 json tag 相同 (界面经 `UpdateInfo.release` 读它)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub version: String,
    pub notes: String,
    pub url: String,
    pub published_at: Timestamp,
    /// 本平台的安装包, 为空表示该版本没有本平台的包。
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: i64,
    #[serde(skip)]
    pub(super) sums_url: String,
}

#[derive(Deserialize)]
struct GitHubRelease {
    #[serde(default, deserialize_with = "null_default")]
    tag_name: String,
    #[serde(default, deserialize_with = "null_default")]
    body: String,
    #[serde(default, deserialize_with = "null_default")]
    html_url: String,
    #[serde(default = "go_zero_time", deserialize_with = "time_or_zero")]
    published_at: Timestamp,
    #[serde(default, deserialize_with = "null_default")]
    draft: bool,
    #[serde(default, deserialize_with = "null_default")]
    prerelease: bool,
    #[serde(default, deserialize_with = "null_default")]
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        rename = "browser_download_url"
    )]
    url: String,
    #[serde(default, deserialize_with = "null_default")]
    size: i64,
}

/// Go `time.Time` 的零值 (0001-01-01T00:00:00Z): 发布信息里没有时间时与 Go 版输出相同。
fn go_zero_time() -> Timestamp {
    Timestamp::from_second(-62_135_596_800).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn time_or_zero<'de, D: Deserializer<'de>>(d: D) -> Result<Timestamp, D::Error> {
    Ok(Option::<Timestamp>::deserialize(d)?.unwrap_or_else(go_zero_time))
}

/// 查询最新的正式发布。没有发布 (含私有仓库的 404、草稿、预发布) 时返回 [`UpdateError::NoRelease`]。
pub async fn latest() -> Result<Release, UpdateError> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    latest_from(&url, asset_name()).await
}

pub(super) async fn latest_from(url: &str, want: &str) -> Result<Release, UpdateError> {
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(UpdateError::Check)?;
    let mut resp = client
        .get(url)
        .header(ACCEPT, "application/vnd.github+json")
        .header(USER_AGENT, UPDATER_AGENT)
        .send()
        .await
        .map_err(UpdateError::Check)?;
    // 私有仓库或尚未发布时 GitHub 返回 404。
    if resp.status() == StatusCode::NOT_FOUND {
        return Err(UpdateError::NoRelease);
    }
    if resp.status() != StatusCode::OK {
        return Err(UpdateError::CheckStatus(resp.status().as_u16()));
    }
    let mut data = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(UpdateError::Check)? {
        let room = MAX_RELEASE_BYTES.saturating_sub(data.len());
        data.extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or_default());
        if data.len() >= MAX_RELEASE_BYTES {
            break;
        }
    }
    let body: GitHubRelease = serde_json::from_slice(&data).map_err(UpdateError::Decode)?;
    if body.draft || body.prerelease || body.tag_name.is_empty() {
        return Err(UpdateError::NoRelease);
    }
    let mut r = Release {
        version: body.tag_name,
        notes: body.body,
        url: body.html_url,
        published_at: body.published_at,
        asset_name: String::new(),
        asset_url: String::new(),
        asset_size: 0,
        sums_url: String::new(),
    };
    for a in body.assets {
        if a.name == CHECKSUM_ASSET {
            r.sums_url = a.url;
        } else if !want.is_empty() && a.name == want {
            r.asset_name = a.name;
            r.asset_url = a.url;
            r.asset_size = a.size;
        }
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::http::StatusCode;
    use axum::routing::get;
    use serde_json::json;

    use super::*;

    async fn serve(app: Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn picks_platform_asset_and_checksums() {
        let app = Router::new().route(
            "/latest",
            get(|| async {
                axum::Json(json!({
                    "tag_name": "v2026.12.0", "body": "notes", "html_url": "https://example.test/r",
                    "published_at": "2026-12-01T08:00:00Z", "draft": false, "prerelease": false,
                    "assets": [
                        {"name": "SHA256SUMS", "browser_download_url": "https://example.test/sums", "size": 100},
                        {"name": "czlmail-amd64-installer.exe", "browser_download_url": "https://example.test/exe", "size": 42},
                        {"name": "czlmail-android.apk", "browser_download_url": "https://example.test/apk", "size": 7},
                    ],
                }))
            }),
        );
        let base = serve(app).await;
        let r = latest_from(&format!("{base}/latest"), "czlmail-amd64-installer.exe")
            .await
            .unwrap();
        assert_eq!(r.version, "v2026.12.0");
        assert_eq!(r.asset_url, "https://example.test/exe");
        assert_eq!(r.asset_size, 42);
        assert_eq!(r.sums_url, "https://example.test/sums");
        let out = serde_json::to_value(&r).unwrap();
        assert_eq!(
            out,
            json!({
                "version": "v2026.12.0", "notes": "notes", "url": "https://example.test/r",
                "publishedAt": "2026-12-01T08:00:00Z", "assetName": "czlmail-amd64-installer.exe",
                "assetUrl": "https://example.test/exe", "assetSize": 42,
            })
        );

        // 本平台没有包: 资产留空, 由下载那一步报错。
        let none = latest_from(&format!("{base}/latest"), "").await.unwrap();
        assert!(none.asset_url.is_empty() && none.asset_name.is_empty());
    }

    #[tokio::test]
    async fn not_found_draft_and_prerelease_mean_no_release() {
        let app = Router::new()
            .route("/missing", get(|| async { StatusCode::NOT_FOUND }))
            .route("/broken", get(|| async { StatusCode::BAD_GATEWAY }))
            .route(
                "/pre",
                get(|| async { axum::Json(json!({"tag_name": "v1.0.0-rc1", "prerelease": true})) }),
            )
            .route(
                "/draft",
                get(|| async { axum::Json(json!({"tag_name": "v1.0.0", "draft": true})) }),
            )
            .route(
                "/untagged",
                get(|| async { axum::Json(json!({"assets": null})) }),
            );
        let base = serve(app).await;
        for path in ["missing", "pre", "draft", "untagged"] {
            let err = latest_from(&format!("{base}/{path}"), "x")
                .await
                .unwrap_err();
            assert!(matches!(err, UpdateError::NoRelease), "{path}: {err:?}");
        }
        let err = latest_from(&format!("{base}/broken"), "x")
            .await
            .unwrap_err();
        assert!(matches!(err, UpdateError::CheckStatus(502)), "{err:?}");
        assert_eq!(err.code(), 2150);
    }
}
