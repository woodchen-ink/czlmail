//! 按进程号等待进程退出 (Windows)。

use std::time::Duration;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};

/// 等进程 `pid` 退出, 最多 `timeout`。进程已不存在 (打不开) 时立即返回 false, 否则等完返回 true。
pub fn wait_process_exit(pid: u32, timeout: Duration) -> bool {
    // SAFETY: 只申请 SYNCHRONIZE 权限, 不继承句柄; 失败时没有句柄需要释放。
    let Ok(handle) = (unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) }) else {
        return false;
    };
    let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
    // SAFETY: `handle` 是上面打开的有效进程句柄, 带 SYNCHRONIZE 权限。
    unsafe { WaitForSingleObject(handle, ms) };
    // SAFETY: `handle` 由本函数打开, 只在这里关闭一次。
    let _ = unsafe { CloseHandle(handle) };
    true
}
