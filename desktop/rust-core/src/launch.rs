//! 进程启动时刻。启动各阶段的日志 (`startup done` / `dom ready` / `frontend asked session status`)
//! 带上距此的耗时, 白屏时据此区分程序慢还是系统慢。壳在入口第一行调用 [`mark_process_start`]。

use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

static PROCESS_START: OnceLock<Instant> = OnceLock::new();

/// 记下进程启动时刻; 只有第一次调用生效。
pub fn mark_process_start() {
    PROCESS_START.get_or_init(Instant::now);
}

/// 距进程启动的耗时, 精确到毫秒 (没记过时从第一次调用算起)。
pub fn since_start() -> Duration {
    let elapsed = PROCESS_START.get_or_init(Instant::now).elapsed();
    Duration::from_millis(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
}
