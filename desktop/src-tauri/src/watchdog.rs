//! 主页面看门狗 (Go 版 `page_report.go`): 窗口里显示的必须是应用本身。
//!
//! 主页面被导航到别处 (WebView2 自带的 failed + Reload 错误页等) 时不会有进程崩溃事件,
//! 只有一次「导航完成」。每次导航完成后等前端报到 (`ReportPageLoad`), 等不到就说明窗口里
//! 不是应用, 导航回首页。
//!
//! 主页面的渲染进程退出 (WebView2 `ProcessFailed`, kind 1) 时也没有导航完成事件, WebView2 显示错误页;
//! 由 [`Watchdog::render_process_exited`] 等错误页出来后导航回首页 (Go 版 `wails_log.go`)。两条共用冷却。

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// 导航完成后等前端报到的时间。前端报到在挂载时发出, 不等会话恢复。
const PAGE_LOAD_TIMEOUT: Duration = Duration::from_secs(15);

/// 这段时间内只自动重载一次: 一加载就出问题时留在原处, 不来回重载。
const RELOAD_COOLDOWN: Duration = Duration::from_secs(60);

/// 渲染进程退出后等多久再导航回首页 (等错误页出来, 同 Go)。
const RENDER_EXIT_DELAY: Duration = Duration::from_secs(1);

/// `COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED`。
const RENDER_PROCESS_EXITED: i32 = 1;

#[derive(Default)]
struct Frame {
    /// 主页面导航完成的次数。
    navs: u64,
    /// 前端最近一次报到。
    last_report: Option<Instant>,
    last_reload: Option<Instant>,
}

pub(crate) struct Watchdog {
    timeout: Duration,
    /// 渲染进程退出后等多久再重载。
    exit_delay: Duration,
    frame: Mutex<Frame>,
    /// 把主页面导航回应用首页。
    reload: Box<dyn Fn() + Send + Sync>,
}

impl Watchdog {
    pub(crate) fn new(reload: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Self::with_timeout(PAGE_LOAD_TIMEOUT, RENDER_EXIT_DELAY, reload)
    }

    fn with_timeout(
        timeout: Duration,
        exit_delay: Duration,
        reload: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            timeout,
            exit_delay,
            frame: Mutex::new(Frame::default()),
            reload: Box::new(reload),
        })
    }

    /// 前端每次加载时报到。
    pub(crate) fn report(&self) {
        if let Ok(mut frame) = self.frame.lock() {
            frame.last_report = Some(Instant::now());
        }
    }

    /// 主页面每次导航完成时调用。前端报到可能早于导航完成事件 (脚本在 load 之前就跑了),
    /// 所以按时间判断: 导航完成前后 timeout 内有过报到就算应用加载了。
    pub(crate) fn navigated(self: &Arc<Self>) {
        let Ok(mut frame) = self.frame.lock() else {
            return;
        };
        frame.navs += 1;
        let nav = frame.navs;
        drop(frame);
        let at = Instant::now();
        let this = Arc::clone(self);
        std::thread::spawn(move || {
            std::thread::sleep(this.timeout);
            let Ok(frame) = this.frame.lock() else {
                return;
            };
            // 之后又导航过, 由那次的计时判断。
            let stale = frame.navs != nav;
            let since = at.checked_sub(this.timeout).unwrap_or(at);
            let loaded = frame.last_report.is_some_and(|report| report > since);
            drop(frame);
            if !stale && !loaded {
                this.reload_main_frame("main frame navigated but the app did not load");
            }
        });
    }

    /// WebView2 报告进程失败 (`kind` 即 `COREWEBVIEW2_PROCESS_FAILED_KIND`)。只有主页面的渲染进程退出 (1)
    /// 才重载: 浏览器进程退出 (0, 系统关机时也会出现) 时 WebView 已不能用; 子框架 (邮件正文 iframe)
    /// 崩溃不影响整页; 渲染进程卡死时页面里的脚本跑不了, 重载也发不出去 (同 Go `wails_log.go`)。
    /// 在 WebView 的线程上被调用, 不能阻塞: 等待放到别的线程上。
    pub(crate) fn process_failed(self: &Arc<Self>, kind: i32) {
        tracing::error!(kind, "webview process failed");
        if kind != RENDER_PROCESS_EXITED {
            return;
        }
        let this = Arc::clone(self);
        std::thread::spawn(move || {
            std::thread::sleep(this.exit_delay);
            this.reload_main_frame("render process exited");
        });
    }

    /// 把主页面导航回应用首页, 冷却期内只做一次。
    fn reload_main_frame(&self, reason: &str) {
        let Ok(mut frame) = self.frame.lock() else {
            return;
        };
        if frame
            .last_reload
            .is_some_and(|last| last.elapsed() < RELOAD_COOLDOWN)
        {
            tracing::warn!(
                reason,
                "main frame failed again within a minute, not reloading"
            );
            return;
        }
        frame.last_reload = Some(Instant::now());
        drop(frame);
        tracing::warn!(reason, "reloading main frame");
        (self.reload)();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// 对应 Go 的 TestMainFrameWatch。
    fn watchdog() -> (Arc<Watchdog>, Arc<AtomicU32>) {
        let reloads = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&reloads);
        let dog = Watchdog::with_timeout(Duration::from_millis(50), Duration::ZERO, move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        (dog, reloads)
    }

    /// 给看门狗足够的时间 (不该重载的情形: 等过了期限仍没有重载)。
    fn wait() {
        std::thread::sleep(Duration::from_millis(150));
    }

    /// 等到重载了 `n` 次; 慢机器上计时线程可能晚醒, 不按固定时长判断。
    fn wait_reloads(reloads: &AtomicU32, n: u32) {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while reloads.load(Ordering::SeqCst) < n {
            assert!(std::time::Instant::now() < deadline, "never reloaded");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn report_after_navigation() {
        let (dog, reloads) = watchdog();
        dog.navigated();
        dog.report();
        wait();
        assert_eq!(
            reloads.load(Ordering::SeqCst),
            0,
            "reloaded although the app loaded"
        );
    }

    #[test]
    fn report_before_navigation_completes() {
        let (dog, reloads) = watchdog();
        dog.report();
        dog.navigated();
        wait();
        assert_eq!(
            reloads.load(Ordering::SeqCst),
            0,
            "reloaded although the app loaded"
        );
    }

    #[test]
    fn navigated_to_an_error_page() {
        let (dog, reloads) = watchdog();
        dog.navigated();
        wait_reloads(&reloads, 1);
        assert_eq!(reloads.load(Ordering::SeqCst), 1);
        // 一分钟内再跳走不再重载。
        dog.navigated();
        wait();
        assert_eq!(
            reloads.load(Ordering::SeqCst),
            1,
            "reloaded again within the cooldown"
        );
    }

    /// 渲染进程退出 (kind 1) 时导航回首页, 与看门狗共用一分钟冷却; 其它种类 (含 kind 0 浏览器进程退出) 不重载。
    #[test]
    fn render_process_exit_reloads_once_per_cooldown() {
        let (dog, reloads) = watchdog();
        for kind in [0, 2, 3, 6, -1] {
            dog.process_failed(kind);
        }
        wait();
        assert_eq!(
            reloads.load(Ordering::SeqCst),
            0,
            "reloaded for another kind"
        );

        dog.process_failed(RENDER_PROCESS_EXITED);
        wait_reloads(&reloads, 1);
        dog.process_failed(RENDER_PROCESS_EXITED);
        dog.navigated();
        wait();
        assert_eq!(
            reloads.load(Ordering::SeqCst),
            1,
            "reloaded again within the cooldown"
        );
    }
}
