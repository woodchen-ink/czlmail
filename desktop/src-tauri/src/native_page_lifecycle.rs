//! Native adapter for the opt-in, synthetic local-home watchdog.
use czlmail_preview::{
    Request,
    page_lifecycle::{HOME, Ticket, Watchdog, WindowSample, is_home, queued_home_reload},
};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};
use tauri::{Url, WebviewWindow, async_runtime::JoinHandle};

#[derive(Default)]
struct Frame {
    policy: Watchdog,
    timer: Option<JoinHandle<()>>,
}

impl Frame {
    fn cancel_timer(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
    }
}

pub struct NativeWatchdog {
    clock: Instant,
    frame: Mutex<Frame>,
}

impl NativeWatchdog {
    pub fn new() -> Self {
        Self {
            clock: Instant::now(),
            frame: Mutex::new(Frame::default()),
        }
    }

    pub fn started(&self, url: &str) {
        if let Ok(mut frame) = self.frame.lock() {
            frame.cancel_timer();
            frame.policy.started(url);
        }
    }

    pub fn finished(self: &Arc<Self>, window: WebviewWindow, url: &str) {
        if let Ok(mut frame) = self.frame.lock() {
            if !is_home(url) {
                frame.policy.hidden_or_left();
                frame.cancel_timer();
                return;
            }
            if let Some(ticket) = frame.policy.finished(url, self.clock.elapsed()) {
                let guard = Arc::clone(self);
                let delay = ticket.deadline.saturating_sub(guard.clock.elapsed());
                frame.timer = Some(tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(delay).await;
                    guard.expire(window, ticket);
                }));
            }
        }
    }

    fn expire(self: &Arc<Self>, window: WebviewWindow, ticket: Ticket) {
        let guard = Arc::clone(self);
        let sample_window = window.clone();
        let nav_window = window.clone();
        let job = queued_home_reload(
            move || WindowSample {
                visible: sample_window.is_visible().unwrap_or(false),
                minimized: sample_window.is_minimized().unwrap_or(true),
                local_home: sample_window.url().is_ok_and(|url| is_home(url.as_str())),
            },
            move |eligible| {
                guard.frame.lock().is_ok_and(|mut frame| {
                    frame.policy.claim(ticket, guard.clock.elapsed(), eligible)
                })
            },
            move || {
                if let Ok(home) = Url::parse(HOME) {
                    // Never navigate to an IPC or event URL, even if it was local.
                    let _ = nav_window.navigate(home);
                }
            },
        );
        // Sample and claim on the GUI thread, after any queued native
        // close/hide/navigation; do not hold the policy mutex for native calls.
        let _ = window.run_on_main_thread(job);
    }

    pub fn on_report(&self, window: &WebviewWindow, request: &Request) {
        let relevant = match request {
            Request::ReportPageLoad(_, url) | Request::ReportPageLeave((url,)) => is_home(url),
            Request::OfflinePageHidden([]) => true,
            _ => false,
        };
        if !relevant || !window.url().is_ok_and(|url| is_home(url.as_str())) {
            return;
        }
        if let Ok(mut frame) = self.frame.lock() {
            match request {
                Request::ReportPageLoad(_, url) => frame.policy.reported_ready(url),
                _ => frame.policy.hidden_or_left(),
            }
            frame.cancel_timer();
        }
    }

    pub fn closed(&self) {
        if let Ok(mut frame) = self.frame.lock() {
            frame.policy.closed();
            frame.cancel_timer();
        }
    }
}
