//! 从系统拖进窗口的文件。
//!
//! Wails 由原生层交出文件路径 (`OnFileDrop`)。Tauri 自己的拖放处理在 Windows 上会换掉 WebView2 的
//! 拖放目标, 界面里的 HTML5 拖动 (邮件拖到文件夹、排序) 全部失灵, 所以关掉它 (见 window.rs),
//! 改由 boot.js 在页面的 drop 事件里读出文件内容, 经 [`czl_drop_file`] 写进缓存目录下的
//! `dropped/<批次>/`, 再把这些路径按 Wails 的回调格式交给界面 (`lib/file-drop.ts` 不用改)。
//! 拖进来的文件夹在 JS 里逐层读出, 照原结构建目录。
//!
//! 界面拿到路径后交给内核上传、附加或打开 (异步进行), 所以副本不在用完时删, 而是下次启动时
//! 清掉一天前的批次。

use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use percent_encoding::percent_decode_str;
use tauri::{State, ipc::Request};

use crate::host::Shell;

/// 批次目录保留这么久, 之后启动时清掉。
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// 拖放副本的根目录: 用户缓存目录下按实例区分。
pub(crate) fn root(cache_dir: &Path) -> PathBuf {
    cache_dir
        .join(czlmail_core::paths::dir_name())
        .join("dropped")
}

/// 清掉保留期以外的批次。启动时在后台调用。
pub(crate) fn clean_old(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > KEEP);
        if old && let Err(err) = fs::remove_dir_all(entry.path()) {
            tracing::warn!(%err, "remove old dropped files");
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum DropError {
    /// 批次、路径或类型不合规 (只可能是界面脚本的错, 或有人伪造调用)。
    Invalid,
    /// 写盘失败。
    Write,
}

impl DropError {
    fn message(&self) -> String {
        match self {
            Self::Invalid => "2991 invalid dropped file".to_owned(),
            Self::Write => "2992 save dropped file failed".to_owned(),
        }
    }
}

/// 写入一个拖进来的文件或目录, 返回它的绝对路径。
///
/// 请求头: `x-czl-drop` 批次 (字母数字, 每次拖放一个)、`x-czl-path` 相对路径
/// (`encodeURIComponent`, 以 `/` 分隔)、`x-czl-kind` 为 `file` 或 `dir`; 文件内容是请求体。
#[tauri::command]
pub(crate) fn czl_drop_file(
    shell: State<'_, Shell>,
    request: Request<'_>,
) -> Result<String, String> {
    let header = |name: &str| {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
    };
    let body: &[u8] = match request.body() {
        tauri::ipc::InvokeBody::Raw(bytes) => bytes,
        tauri::ipc::InvokeBody::Json(_) => &[],
    };
    save(
        shell.drop_root(),
        header("x-czl-drop"),
        header("x-czl-path"),
        header("x-czl-kind"),
        body,
    )
    .map(|path| path.to_string_lossy().into_owned())
    .map_err(|err| err.message())
}

fn save(
    root: &Path,
    batch: &str,
    encoded: &str,
    kind: &str,
    body: &[u8],
) -> Result<PathBuf, DropError> {
    if !valid_batch(batch) {
        return Err(DropError::Invalid);
    }
    let relative = percent_decode_str(encoded)
        .decode_utf8()
        .map_err(|_| DropError::Invalid)?;
    let target = safe_join(&root.join(batch), &relative).ok_or(DropError::Invalid)?;
    let result = match kind {
        "dir" => fs::create_dir_all(&target),
        "file" => write_new(&target, body),
        _ => return Err(DropError::Invalid),
    };
    result.map_err(|err| {
        tracing::warn!(%err, "save dropped file");
        DropError::Write
    })?;
    Ok(target)
}

fn write_new(target: &Path, body: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    // 不覆盖: 同一批次里同名的文件只会是脚本的错。
    let mut file = File::create_new(target)?;
    file.write_all(body)
}

fn valid_batch(batch: &str) -> bool {
    (1..=32).contains(&batch.len()) && batch.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// 把界面给的相对路径拼到批次目录下。每一段都不能离开这个目录:
/// 空段、`.`、`..`、带盘符或分隔符的、含控制字符的一律拒绝。
fn safe_join(base: &Path, relative: &str) -> Option<PathBuf> {
    let mut path = base.to_path_buf();
    let mut depth = 0;
    for part in relative.split('/') {
        let bad = part.is_empty()
            || part == "."
            || part == ".."
            || part.len() > 255
            || part.chars().any(|c| {
                c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            });
        if bad {
            return None;
        }
        path.push(part);
        depth += 1;
    }
    (depth > 0 && depth <= 64).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_files_and_folders_under_the_batch() {
        let dir = tempfile::tempdir().unwrap();
        let folder = save(dir.path(), "b1", "Reports%202026", "dir", &[]).unwrap();
        assert_eq!(folder, dir.path().join("b1").join("Reports 2026"));
        assert!(folder.is_dir());

        let file = save(
            dir.path(),
            "b1",
            "Reports%202026/%E6%8A%A5%E5%91%8A.pdf",
            "file",
            b"%PDF",
        )
        .unwrap();
        assert_eq!(file, folder.join("报告.pdf"));
        assert_eq!(fs::read(&file).unwrap(), b"%PDF");

        // 同名文件不覆盖。
        assert_eq!(
            save(
                dir.path(),
                "b1",
                "Reports%202026/%E6%8A%A5%E5%91%8A.pdf",
                "file",
                b"x"
            ),
            Err(DropError::Write)
        );
    }

    #[test]
    fn rejects_paths_leaving_the_batch() {
        let dir = tempfile::tempdir().unwrap();
        for bad in [
            "..%2Fx",
            "a%2F..%2F..%2Fx",
            "%2Fetc",
            "C%3A%5Cx",
            "a%5Cb",
            "",
            "a%2F%2Fb",
            ".",
            "a%00b",
        ] {
            assert_eq!(
                save(dir.path(), "b1", bad, "file", b""),
                Err(DropError::Invalid),
                "{bad}"
            );
        }
        assert_eq!(
            save(dir.path(), "../x", "a", "file", b""),
            Err(DropError::Invalid)
        );
        assert_eq!(
            save(dir.path(), "", "a", "file", b""),
            Err(DropError::Invalid)
        );
        assert_eq!(
            save(dir.path(), "b1", "a", "exe", b""),
            Err(DropError::Invalid)
        );
        assert!(
            fs::read_dir(dir.path()).unwrap().next().is_none(),
            "nothing written"
        );
    }

    #[test]
    fn clean_old_keeps_recent_batches() {
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), "recent", "a.txt", "file", b"a").unwrap();
        clean_old(dir.path());
        assert!(dir.path().join("recent").exists());
        clean_old(&dir.path().join("missing"));
    }
}
