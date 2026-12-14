//! 日志: 同时写数据目录的 `czlmail.log` 与 stderr (Go 版 `logfile.go`)。
//!
//! 桌面程序没有控制台, 出问题时用户只能把这个文件发过来。日志里不记录凭据与邮件内容。

use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    path::Path,
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};

use tracing_subscriber::fmt::MakeWriter;

/// 超过后启动时把日志轮转为 `.old`, 只保留一份旧日志。
const MAX_LOG_BYTES: u64 = 5 << 20;

/// 进程启动时刻。启动各阶段的日志带上距此的耗时, 白屏时据此区分程序慢还是系统慢。
static PROCESS_START: OnceLock<Instant> = OnceLock::new();

/// 记下进程启动时刻; 在 `run` 的第一行调用。
pub(crate) fn mark_process_start() {
    PROCESS_START.get_or_init(Instant::now);
}

/// 距进程启动的耗时, 精确到毫秒。
pub(crate) fn since_start() -> Duration {
    let elapsed = PROCESS_START.get_or_init(Instant::now).elapsed();
    Duration::from_millis(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
}

pub(crate) fn init() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        // Tauri / wry 自己的日志只留警告以上 (同 Go 版只把 Wails 的 Warning 起记进文件)。
        tracing_subscriber::EnvFilter::new(
            "info,tauri=warn,tauri_runtime_wry=warn,wry=warn,tao=warn",
        )
    });
    let file = czlmail_core::paths::data_dir()
        .ok()
        .and_then(|dir| open_log(&dir.join("czlmail.log")));
    let sink = LogSink {
        file: file.map(Mutex::new),
    };
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(sink)
        .init();
}

/// 打开日志文件 (追加), 超过 [`MAX_LOG_BYTES`] 先轮转。打不开时只写 stderr。
fn open_log(path: &Path) -> Option<File> {
    rotate(path, MAX_LOG_BYTES);
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).ok()
}

fn rotate(path: &Path, max: u64) {
    if std::fs::metadata(path).is_ok_and(|meta| meta.len() > max) {
        let mut old = path.as_os_str().to_owned();
        old.push(".old");
        // 轮转失败就接着往原文件追加, 不影响启动。
        let _ = std::fs::rename(path, old);
    }
}

struct LogSink {
    file: Option<Mutex<File>>,
}

impl<'a> MakeWriter<'a> for LogSink {
    type Writer = LogLine<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        LogLine(self.file.as_ref().and_then(|file| file.lock().ok()))
    }
}

/// 一条日志: 文件在前, stderr 在后且忽略它的错误。GUI 程序 (开机自启、从托盘启动) 没有 stderr,
/// 写它必然失败; 让它的错误中断写入, 日志就一行都进不了文件。
struct LogLine<'a>(Option<MutexGuard<'a, File>>);

impl Write for LogLine<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(file) = self.0.as_mut() {
            let _ = file.write_all(buf);
        }
        let _ = io::stderr().write_all(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(file) = self.0.as_mut() {
            let _ = file.flush();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_only_past_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("czlmail.log");
        std::fs::write(&path, b"0123456789").unwrap();

        rotate(&path, 10);
        assert!(path.exists(), "a log at the limit stays");

        rotate(&path, 9);
        assert!(!path.exists());
        assert_eq!(
            std::fs::read(dir.path().join("czlmail.log.old")).unwrap(),
            b"0123456789"
        );
    }

    #[test]
    fn lines_go_to_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("czlmail.log");
        let sink = LogSink {
            file: open_log(&path).map(Mutex::new),
        };
        sink.make_writer().write_all(b"hello\n").unwrap();
        sink.make_writer().write_all(b"again\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello\nagain\n");
    }
}
