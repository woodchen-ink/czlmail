//! 日志: 写数据目录的 `czlmail.log` (Go 版 `logfile.go`; 手机上没有 stderr 可看)。
//!
//! 超过 5MB 时启动先轮转为 `.old`, 只保留一份旧日志。日志里不记录凭据与邮件内容。

use std::fs::{File, OpenOptions};
use std::path::Path;
use std::sync::{Mutex, Once};

const MAX_LOG_BYTES: u64 = 5 << 20;

/// 装上全局日志。重复调用 (或别处已经装过) 时什么也不做。
pub(crate) fn init(data_dir: &Path) {
    let Some(file) = open_log(&data_dir.join("czlmail.log")) else {
        return;
    };
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(Mutex::new(file))
        .try_init();
    log_panics();
}

/// panic 的内容与位置记进日志: 入口把 panic 截成报错后只剩 `2996 <方法>: panic`, 手机上又看不到 stderr。
fn log_panics() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            tracing::error!(panic = %info, "panic");
            previous(info);
        }));
    });
}

fn open_log(path: &Path) -> Option<File> {
    if std::fs::metadata(path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES) {
        let mut old = path.as_os_str().to_owned();
        old.push(".old");
        // 轮转失败就接着往原文件追加, 不影响启动。
        let _ = std::fs::rename(path, old);
    }
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_large_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("czlmail.log");
        std::fs::write(
            &path,
            vec![b'x'; usize::try_from(MAX_LOG_BYTES).unwrap() + 1],
        )
        .unwrap();
        let file = open_log(&path).unwrap();
        assert_eq!(file.metadata().unwrap().len(), 0);
        assert!(dir.path().join("czlmail.log.old").exists());
    }
}
