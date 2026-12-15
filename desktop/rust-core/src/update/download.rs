//! 下载本平台的安装包并校验 SHA-256。没有 SHA256SUMS、清单里没有这个文件或哈希不符一律拒绝。

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::header::USER_AGENT;
use sha2::{Digest, Sha256};

use super::error::UpdateError;
use super::release::{Release, TIMEOUT, UPDATER_AGENT};

/// 哈希清单的大小上限。
const MAX_SUMS_BYTES: usize = 1 << 20;

/// 进度回调的最小间隔。
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

/// 下载本平台的安装包到新建的临时目录并校验 SHA-256, 返回文件路径。
/// `progress(已下载, 总大小)`, 总大小未知时为 -1; 最多每 200ms 一次, 下完时再报一次。
/// 大文件不设总超时, 取消靠丢弃这个 future。
pub async fn download(r: &Release, progress: impl FnMut(i64, i64)) -> Result<PathBuf, UpdateError> {
    let dir = tempfile::Builder::new()
        .prefix("czlmail-update-")
        .tempdir()
        .map_err(UpdateError::DownloadIo)?;
    let path = download_into(r, dir.path(), progress).await?;
    // 成功才留下目录 (失败时 TempDir 丢弃即删除)。
    let _kept = dir.keep();
    Ok(path)
}

async fn download_into(
    r: &Release,
    dir: &Path,
    mut progress: impl FnMut(i64, i64),
) -> Result<PathBuf, UpdateError> {
    if r.asset_url.is_empty() {
        return Err(UpdateError::NoAsset);
    }
    if r.sums_url.is_empty() {
        return Err(UpdateError::NoChecksums);
    }
    let want = expected_sum(&r.sums_url, &r.asset_name).await?;

    let path = dir.join(file_name(&r.asset_name));
    let mut resp = reqwest::Client::new()
        .get(&r.asset_url)
        .header(USER_AGENT, UPDATER_AGENT)
        .send()
        .await
        .map_err(UpdateError::Download)?;
    if resp.status() != StatusCode::OK {
        return Err(UpdateError::DownloadStatus(resp.status().as_u16()));
    }
    let total = resp
        .content_length()
        .and_then(|n| i64::try_from(n).ok())
        .unwrap_or(-1);

    let mut file = std::fs::File::create(&path).map_err(UpdateError::DownloadIo)?;
    let mut hash = Sha256::new();
    let mut done = 0i64;
    let mut last: Option<Instant> = None;
    while let Some(chunk) = resp.chunk().await.map_err(UpdateError::Download)? {
        file.write_all(&chunk).map_err(UpdateError::DownloadIo)?;
        hash.update(&chunk);
        done = done.saturating_add(i64::try_from(chunk.len()).unwrap_or(i64::MAX));
        if last.is_none_or(|t| t.elapsed() > PROGRESS_INTERVAL) || done == total {
            last = Some(Instant::now());
            progress(done, total);
        }
    }
    file.sync_all().map_err(UpdateError::DownloadIo)?;
    drop(file);

    let got = hex(&hash.finalize());
    if !got.eq_ignore_ascii_case(&want) {
        return Err(UpdateError::ChecksumMismatch(r.asset_name.clone()));
    }
    Ok(path)
}

/// 资产名只取最后一段: 不让发布信息里的名字把文件写到临时目录外面。
fn file_name(asset: &str) -> &str {
    asset.rsplit(['/', '\\']).next().unwrap_or(asset)
}

async fn expected_sum(url: &str, name: &str) -> Result<String, UpdateError> {
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(UpdateError::Checksums)?;
    let mut resp = client
        .get(url)
        .header(USER_AGENT, UPDATER_AGENT)
        .send()
        .await
        .map_err(UpdateError::Checksums)?;
    if resp.status() != StatusCode::OK {
        return Err(UpdateError::ChecksumsStatus(resp.status().as_u16()));
    }
    let mut data = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(UpdateError::Checksums)? {
        let room = MAX_SUMS_BYTES.saturating_sub(data.len());
        data.extend_from_slice(chunk.get(..room.min(chunk.len())).unwrap_or_default());
        if data.len() >= MAX_SUMS_BYTES {
            break;
        }
    }
    find_sum(&String::from_utf8_lossy(&data), name)
        .map(str::to_owned)
        .ok_or_else(|| UpdateError::ChecksumNotListed(name.to_owned()))
}

/// sha256sum 格式 (`<哈希>  <文件名>`, 二进制模式文件名前带 `*`) 里这个文件的哈希。
fn find_sum<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        match fields.as_slice() {
            [sum, file] if file.strip_prefix('*').unwrap_or(file) == name && sum.len() == 64 => {
                Some(*sum)
            }
            _ => None,
        }
    })
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

#[cfg(test)]
mod tests {
    use axum::Router;
    use axum::routing::get;

    use super::*;

    const PAYLOAD: &[u8] = b"installer bytes";

    async fn serve(sums: &'static str) -> String {
        let app = Router::new()
            .route("/sums", get(move || async move { sums }))
            .route("/asset", get(|| async { PAYLOAD }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    fn release(base: &str, sums: bool) -> Release {
        Release {
            version: "v2026.12.0".into(),
            notes: String::new(),
            url: String::new(),
            published_at: jiff::Timestamp::UNIX_EPOCH,
            asset_name: "czlmail-amd64-installer.exe".into(),
            asset_url: format!("{base}/asset"),
            asset_size: 0,
            sums_url: if sums {
                format!("{base}/sums")
            } else {
                String::new()
            },
        }
    }

    fn sum_of(data: &[u8]) -> String {
        hex(&Sha256::digest(data))
    }

    #[test]
    fn find_sum_formats() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let sums = format!(
            "{a}  other.zip\n{b} *czlmail-amd64-installer.exe\nshort  czlmail-amd64-installer.exe\n"
        );
        assert_eq!(
            find_sum(&sums, "czlmail-amd64-installer.exe"),
            Some(b.as_str())
        );
        assert_eq!(find_sum(&sums, "other.zip"), Some(a.as_str()));
        assert_eq!(find_sum(&sums, "missing"), None);
        assert_eq!(find_sum(&format!("{a} x y"), "x"), None);
    }

    #[tokio::test]
    async fn verified_download() {
        let sums: &'static str = Box::leak(
            format!(
                "{}  czlmail-amd64-installer.exe\n",
                sum_of(PAYLOAD).to_uppercase()
            )
            .into_boxed_str(),
        );
        let base = serve(sums).await;
        let mut reports = Vec::new();
        let path = download(&release(&base, true), |done, total| {
            reports.push((done, total))
        })
        .await
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), PAYLOAD);
        assert_eq!(reports.last(), Some(&(15, 15)));
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[tokio::test]
    async fn refuses_without_checksums() {
        let base = serve("").await;
        let err = download(&release(&base, false), |_, _| {})
            .await
            .unwrap_err();
        assert!(matches!(err, UpdateError::NoChecksums), "{err:?}");
        assert_eq!(err.code(), 2153);

        let err = download(&release(&base, true), |_, _| {})
            .await
            .unwrap_err();
        assert!(matches!(err, UpdateError::ChecksumNotListed(_)), "{err:?}");

        let mut no_asset = release(&base, true);
        no_asset.asset_url.clear();
        let err = download(&no_asset, |_, _| {}).await.unwrap_err();
        assert!(matches!(err, UpdateError::NoAsset), "{err:?}");
    }

    #[tokio::test]
    async fn refuses_mismatched_hash() {
        let sums: &'static str = Box::leak(
            format!(
                "{}  czlmail-amd64-installer.exe\n",
                sum_of(b"something else")
            )
            .into_boxed_str(),
        );
        let base = serve(sums).await;
        let dir = tempfile::tempdir().unwrap();
        let err = download_into(&release(&base, true), dir.path(), |_, _| {})
            .await
            .unwrap_err();
        assert!(matches!(err, UpdateError::ChecksumMismatch(_)), "{err:?}");
        assert_eq!(err.code(), 2153);
    }
}
