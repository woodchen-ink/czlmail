//! Monotonic, per-navigation watchdog policy for the synthetic desktop shell.
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(15);
const COOLDOWN: Duration = Duration::from_secs(60);

#[cfg(target_os = "windows")]
pub const HOME: &str = "http://tauri.localhost/";
#[cfg(not(target_os = "windows"))]
pub const HOME: &str = "tauri://localhost/";

pub fn is_home(url: &str) -> bool {
    url == HOME || url.strip_prefix(HOME) == Some("index.html")
}

#[derive(Debug, Eq, PartialEq, Copy, Clone)]
enum Phase {
    Idle,
    Loading,
    Armed(Ticket),
    Closed,
}

#[derive(Debug, Eq, PartialEq, Copy, Clone)]
pub struct Ticket {
    generation: u64,
    pub deadline: Duration,
}

pub struct Watchdog {
    phase: Phase,
    generation: u64,
    last_reload: Option<Duration>,
}

impl Default for Watchdog {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            generation: 0,
            last_reload: None,
        }
    }
}

impl Watchdog {
    pub fn started(&mut self, url: &str) {
        if self.phase == Phase::Closed {
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        self.phase = if is_home(url) {
            Phase::Loading
        } else {
            Phase::Idle
        };
    }

    pub fn finished(&mut self, url: &str, now: Duration) -> Option<Ticket> {
        if !is_home(url) {
            self.hidden_or_left();
            return None;
        }
        if self.phase != Phase::Loading {
            return None;
        }
        let ticket = Ticket {
            generation: self.generation,
            deadline: now.checked_add(WAIT)?,
        };
        self.phase = Phase::Armed(ticket);
        Some(ticket)
    }

    pub fn reported_ready(&mut self, url: &str) {
        if is_home(url) {
            self.hidden_or_left();
        }
    }

    pub fn hidden_or_left(&mut self) {
        if self.phase != Phase::Closed {
            self.phase = Phase::Idle;
        }
    }

    pub fn closed(&mut self) {
        self.phase = Phase::Closed;
    }

    /// One claim for the same visible window and home navigation; the caller
    /// can then load only HOME. Errors/false visibility fail closed.
    pub fn claim(&mut self, ticket: Ticket, now: Duration, visible_home: bool) -> bool {
        if self.phase != Phase::Armed(ticket) || now < ticket.deadline {
            return false;
        }
        self.phase = Phase::Idle;
        if !visible_home
            || self
                .last_reload
                .is_some_and(|last| now.saturating_sub(last) < COOLDOWN)
        {
            return false;
        }
        self.last_reload = Some(now);
        true
    }
}

/// Eligibility is sampled inside the queued GUI job, not at enqueue time.
pub struct WindowSample {
    pub visible: bool,
    pub minimized: bool,
    pub local_home: bool,
}

pub fn queued_home_reload(
    sample: impl FnOnce() -> WindowSample + Send + 'static,
    claim: impl FnOnce(bool) -> bool + Send + 'static,
    navigate: impl FnOnce() + Send + 'static,
) -> impl FnOnce() + Send + 'static {
    move || {
        let state = sample();
        let eligible = state.visible && !state.minimized && state.local_home;
        // Claim retires an invalid ticket too; native getters and navigation
        // both run outside the policy lock owned by the claim closure.
        if claim(eligible) && eligible {
            navigate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(s: u64) -> Duration {
        Duration::from_secs(s)
    }

    #[test]
    fn exact_home_allowlist_never_accepts_alternate_urls_or_paths() {
        assert!(is_home(HOME));
        assert!(is_home(&format!("{HOME}index.html")));
        for invalid in [
            "tauri://localhosT/",
            "tauri://localhost:80/",
            "tauri://user@localhost/",
            "http://tauri.localhost.evil.invalid/",
            "https://outside.invalid/",
            "about:blank",
            "data:text/html,example",
        ] {
            assert!(!is_home(invalid), "{invalid}");
        }
        for suffix in ["other.html", "index.html?x", "index.html#f", "?x", "#f"] {
            assert!(!is_home(&format!("{HOME}{suffix}")));
        }
    }

    #[test]
    fn only_one_reload_per_deadline_and_shared_monotonic_cooldown() {
        let mut frame = Watchdog::default();
        frame.started(HOME);
        let first = frame.finished(HOME, secs(1)).unwrap();
        assert!(frame.finished(HOME, secs(2)).is_none());
        assert!(!frame.claim(first, secs(15), true));
        assert!(frame.claim(first, secs(16), true));
        assert!(!frame.claim(first, secs(16), true));

        frame.started(HOME);
        let next = frame.finished(HOME, secs(60)).unwrap();
        assert!(!frame.claim(next, secs(75), true));
        frame.started(HOME);
        let after = frame.finished(HOME, secs(61)).unwrap();
        assert!(frame.claim(after, secs(76), true));
    }

    #[test]
    fn ready_hide_close_and_next_navigation_cancel_without_rearming_old_work() {
        let mut frame = Watchdog::default();
        frame.started(HOME);
        frame.reported_ready(HOME);
        assert!(frame.finished(HOME, secs(0)).is_none());
        frame.started(HOME);
        let hidden = frame.finished(HOME, secs(0)).unwrap();
        frame.hidden_or_left();
        assert!(!frame.claim(hidden, secs(20), true));
        frame.started(HOME);
        let old = frame.finished(HOME, secs(21)).unwrap();
        frame.started(HOME);
        let active = frame.finished(HOME, secs(22)).unwrap();
        assert!(!frame.claim(old, secs(40), true));
        assert!(!frame.claim(active, secs(40), false));
        frame.started(HOME);
        let last = frame.finished(HOME, secs(41)).unwrap();
        frame.closed();
        assert!(!frame.claim(last, secs(80), true));
        frame.started(HOME);
        assert!(frame.finished(HOME, secs(81)).is_none());
    }

    #[test]
    fn foreign_navigation_and_untrusted_report_do_not_buy_a_reload() {
        let mut frame = Watchdog::default();
        frame.started("about:blank");
        assert!(frame.finished(HOME, secs(0)).is_none());
        frame.started(HOME);
        let ticket = frame.finished(HOME, secs(1)).unwrap();
        frame.reported_ready("https://outside.invalid/");
        assert!(frame.claim(ticket, secs(16), true));
        frame.started(HOME);
        let later = frame.finished(HOME, secs(65)).unwrap();
        assert!(frame.finished("about:blank", secs(66)).is_none());
        assert!(!frame.claim(later, secs(81), true));
    }

    #[test]
    fn queued_callback_samples_hide_minimize_and_url_after_enqueue() {
        use std::sync::{
            Arc, Mutex,
            atomic::{AtomicU8, Ordering::Relaxed},
        };
        const VISIBLE: u8 = 0b001;
        const MINIMIZED: u8 = 0b010;
        const LOCAL: u8 = 0b100;

        for (at_dispatch, should_reload) in [
            (LOCAL, false),                       // hidden after enqueue
            (VISIBLE | MINIMIZED | LOCAL, false), // minimized after enqueue
            (VISIBLE, false),                     // foreign or failed URL getter
            (VISIBLE | LOCAL, true),              // still visible at local home
        ] {
            let state = Arc::new(AtomicU8::new(VISIBLE | LOCAL));
            let samples = Arc::new(AtomicU8::new(0));
            let loads = Arc::new(AtomicU8::new(0));
            let mut policy = Watchdog::default();
            policy.started(HOME);
            let ticket = policy.finished(HOME, secs(0)).unwrap();
            let policy = Arc::new(Mutex::new(policy));

            let sample_state = Arc::clone(&state);
            let sample_count = Arc::clone(&samples);
            let claim = Arc::clone(&policy);
            let count = Arc::clone(&loads);
            let queued = queued_home_reload(
                move || {
                    sample_count.fetch_add(1, Relaxed);
                    let s = sample_state.load(Relaxed);
                    WindowSample {
                        visible: s & VISIBLE != 0,
                        minimized: s & MINIMIZED != 0,
                        local_home: s & LOCAL != 0,
                    }
                },
                move |eligible| claim.lock().unwrap().claim(ticket, secs(15), eligible),
                move || {
                    count.fetch_add(1, Relaxed);
                },
            );

            assert_eq!(samples.load(Relaxed), 0);
            state.store(at_dispatch, Relaxed);
            queued();
            assert_eq!(samples.load(Relaxed), 1);
            assert_eq!(loads.load(Relaxed), u8::from(should_reload));
            assert!(!policy.lock().unwrap().claim(ticket, secs(16), true));
        }
    }
}
