//! macOS 系统通知: 把内核的通知交给 UNUserNotificationCenter (`czlmail_platform_ffi::user_notifications`),
//! 用户点开时把 ActionID 经 `notify::activated` 送回内核 (进打开请求队列、跳到日历等, 与 Windows 相同)。
//!
//! 同 Go 版: 通知的标识就是 ActionID (同一封信的通知互相替换); 汇总类通知没有 ActionID,
//! 用带序号的标识保证每条都留在通知中心, 点开时还原成空 ActionID (内核不处理空的)。
//! 不是从 .app 包运行时不登记, 内核退回 osascript。

use std::sync::atomic::{AtomicU64, Ordering};

/// 没有 ActionID 的通知用的标识前缀。ActionID 不会以 `#` 开头 (`<账号>/<邮件>`、`event:`、`task:` 等)。
const ANONYMOUS_PREFIX: &str = "#czlmail-";

static SEQ: AtomicU64 = AtomicU64::new(0);

/// 通知请求的标识。
fn request_id(action_id: &str) -> String {
    if !action_id.is_empty() {
        return action_id.to_owned();
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    format!("{ANONYMOUS_PREFIX}{nanos:x}-{seq}")
}

/// 点开的通知标识还原成 ActionID。
fn action_id(request_id: &str) -> &str {
    if request_id.starts_with(ANONYMOUS_PREFIX) {
        ""
    } else {
        request_id
    }
}

/// 登记 macOS 的通知发送实现。必须在内核发出第一条通知之前调用。
#[cfg(target_os = "macos")]
pub fn register() {
    use std::sync::Arc;

    use czlmail_core::notify;
    use czlmail_platform_ffi::user_notifications;

    if !user_notifications::init(|id| notify::activated(action_id(&id))) {
        tracing::info!("not running from an app bundle; notifications fall back to osascript");
        return;
    }
    notify::set_poster(Arc::new(|n: &notify::Notification| {
        user_notifications::post(&request_id(&n.action_id), &n.title, &n.body).map_err(Into::into)
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_id_round_trips_through_request_id() {
        for action in [
            "acc/M1",
            "s2~acc/M1",
            "event:acc/E1",
            "task:acc/T1",
            "update:",
        ] {
            assert_eq!(action_id(&request_id(action)), action);
        }
    }

    #[test]
    fn anonymous_notifications_get_distinct_ids_and_no_action() {
        let a = request_id("");
        let b = request_id("");
        assert_ne!(a, b, "汇总通知不能互相替换");
        assert_eq!(action_id(&a), "");
        assert_eq!(action_id(&b), "");
    }
}
