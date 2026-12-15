//! 清理进程 (`czlmail purge`) 的启动与等待主程序退出。

use std::process::Command;
use std::time::Duration;

/// 让清理进程脱离主程序: 主程序退出后它继续运行, 不弹控制台窗口。
#[cfg(windows)]
pub fn detach_process(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

/// 让清理进程脱离主程序。Go 版用 setsid; 安全接口只有 `process_group`,
/// 新进程组同样不随主程序的终端信号退出。
#[cfg(unix)]
pub fn detach_process(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;

    cmd.process_group(0);
}

/// 等进程退出, 最多 `timeout`。
#[cfg(windows)]
pub fn wait_process_exit(pid: u32, timeout: Duration) {
    if !czlmail_platform_ffi::process::wait_process_exit(pid, timeout) {
        return; // 已经退出
    }
    // WebView 子进程晚于主进程退出, 再等一会儿再删它的数据目录。
    std::thread::sleep(Duration::from_secs(1));
}

/// 轮询进程是否还在 (信号 0 只检查存在性)。
#[cfg(unix)]
pub fn wait_process_exit(pid: u32, timeout: Duration) {
    let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return;
    };
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if rustix::process::test_kill_process(pid).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 已经退出的进程不等待。
    #[test]
    fn wait_process_exit_returns_for_exited_process() {
        let mut child = Command::new(if cfg!(windows) { "cmd" } else { "true" })
            .args(if cfg!(windows) {
                &["/C", "exit"][..]
            } else {
                &[][..]
            })
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        let start = std::time::Instant::now();
        wait_process_exit(pid, Duration::from_secs(10));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// 还在运行的进程等到超时为止。
    #[test]
    fn wait_process_exit_waits_for_running_process() {
        let mut child = Command::new(if cfg!(windows) { "cmd" } else { "sleep" })
            .args(if cfg!(windows) {
                &["/C", "ping -n 30 127.0.0.1 >NUL"][..]
            } else {
                &["30"][..]
            })
            .spawn()
            .unwrap();
        let start = std::time::Instant::now();
        wait_process_exit(child.id(), Duration::from_millis(400));
        assert!(start.elapsed() >= Duration::from_millis(400));
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
