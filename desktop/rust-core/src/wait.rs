//! 测试里等后台任务的条件成立。只按条件判断、不按固定时长猜: 本机全量并行跑与 CI 的 macOS runner
//! 都可能比开发时慢得多。上限只用来让真的卡住的测试失败, 取得很宽。

use std::time::{Duration, Instant};

/// 等待的上限。
pub(crate) const PATIENCE: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(10);

/// 等 `cond` 成立; 超过 [`PATIENCE`] 时以 `what` 失败。
pub(crate) async fn until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(POLL).await;
    }
}

/// 同 [`until`], 条件要 `await` (调后端方法)。
pub(crate) async fn until_async(what: &str, mut cond: impl AsyncFnMut() -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !cond().await {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(POLL).await;
    }
}
