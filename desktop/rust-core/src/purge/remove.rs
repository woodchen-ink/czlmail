//! 删除整个目录, 带重试与逐个删除的兜底。

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::PurgeError;

/// 每个目录最多试几次: WebView 进程退出稍慢, 目录可能还被占用。
const ATTEMPTS: usize = 10;
const RETRY_DELAY: Duration = Duration::from_millis(500);

/// 删除数据目录、缓存目录以及安装目录下的附件与网盘文件。
pub(super) fn remove_dirs(dirs: &[PathBuf]) -> Vec<PurgeError> {
    let mut errs = Vec::new();
    for dir in dirs {
        let mut result = remove_tree(dir);
        for _ in 1..ATTEMPTS {
            if result.is_ok() {
                break;
            }
            std::thread::sleep(RETRY_DELAY);
            result = remove_tree(dir);
        }
        if let Err(source) = result {
            errs.push(PurgeError::RemoveDir {
                path: dir.clone(),
                source,
            });
        }
    }
    errs
}

/// 删除整个目录, 不存在不算失败。整体删除失败时 (Go 版在部分 Windows 目录上遇到过,
/// 只读文件也会挡住) 改为去掉只读属性后由深到浅逐个删除。
fn remove_tree(dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => return Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => {}
    }
    let mut paths = Vec::new();
    collect(dir, &mut paths);
    // 路径越长层级越深, 先删子项再删父目录。
    paths.sort_by_key(|p| std::cmp::Reverse(p.as_os_str().len()));
    let mut last = Ok(());
    for p in &paths {
        let Ok(meta) = std::fs::symlink_metadata(p) else {
            continue;
        };
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(p, perms);
        }
        let removed = if meta.is_dir() {
            std::fs::remove_dir(p)
        } else {
            std::fs::remove_file(p)
        };
        match removed {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => last = Err(err),
            _ => {}
        }
    }
    last
}

/// 收集目录下的全部路径 (含目录本身), 读不了的子目录跳过。
fn collect(path: &Path, out: &mut Vec<PathBuf>) {
    out.push(path.to_path_buf());
    let Ok(entries) = std::fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() => collect(&p, out),
            _ => out.push(p),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只读文件挡住整体删除时, 兜底逐个删除。
    #[test]
    fn remove_tree_handles_readonly_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("data");
        std::fs::create_dir_all(dir.join("a").join("b")).unwrap();
        let file = dir.join("a").join("b").join("ro");
        std::fs::write(&file, b"x").unwrap();
        let mut perms = std::fs::metadata(&file).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&file, perms).unwrap();
        remove_tree(&dir).unwrap();
        assert!(!dir.exists());
        remove_tree(&dir).unwrap();
    }
}
