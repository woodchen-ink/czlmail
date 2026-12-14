//! 收件箱未读总数 (Go `tray_badge.go` 的计数部分): 托盘角标与左侧导航的邮件图标共用同一个数。
//!
//! 托盘怎么画由宿主管; 这里只负责合并短时间内的多次变化后重新统计, 数变了发 `mail:unread`。

use std::{
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use serde_json::Value;

use super::{App, LocalMethod, args::reply};
use crate::store::KIND_INBOX;

/// 各账号收件箱未读总数变了 (不含静音账号), 负载为总数。
pub(super) const EVENT_UNREAD: &str = "mail:unread";
/// 合并一轮同步里多个账号的变更。
const REFRESH_DELAY: Duration = Duration::from_millis(500);

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetUnreadTotal" => |a, _| reply(a.unread.last()),
        _ => return None,
    })
}

/// 上次统计出的未读数。
#[derive(Default)]
pub(crate) struct Badge {
    last: Mutex<Count>,
    /// 每次请求重新统计加一, 只有最后一次请求的计时到点才真的统计。
    generation: AtomicU64,
}

#[derive(Default, Clone, Copy)]
struct Count {
    value: i64,
    /// 第一次统计完成后为真; 之前 value 还不是真实未读数, 不能拿来重画。
    counted: bool,
}

impl Badge {
    pub(crate) fn last(&self) -> i64 {
        self.last
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .value
    }

    /// 已统计过时给出上次的数 (界面换语言时宿主按它重画)。
    pub(crate) fn counted(&self) -> Option<i64> {
        let c = *self.last.lock().unwrap_or_else(PoisonError::into_inner);
        c.counted.then_some(c.value)
    }

    /// 记下新数, 返回是否变了。
    fn set(&self, value: i64) -> bool {
        let mut c = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let changed = c.value != value;
        *c = Count {
            value,
            counted: true,
        };
        changed
    }
}

impl App {
    /// 各账号收件箱的未读数之和, 跳过静音的账号。读不了缓存时为 0。
    pub(crate) fn unread_total(&self) -> i64 {
        let Ok(store) = self.store() else {
            return 0;
        };
        let Ok(accounts) = store.accounts() else {
            return 0;
        };
        let mut total = 0;
        for acc in accounts.iter().map(|a| &a.account) {
            if self.mail_muted(&acc.id) {
                continue;
            }
            let Ok(boxes) = store.mailboxes(&acc.id) else {
                continue;
            };
            total += boxes
                .iter()
                .filter(|b| b.kind == KIND_INBOX)
                .map(|b| b.unread_emails)
                .sum::<i64>();
        }
        total
    }

    /// 合并短时间内的多次变化 (同步一轮会触发多个账号的变更) 后重新统计; 数变了发 `mail:unread`。
    /// 不在异步运行时里 (测试、启动早期) 时当场统计。
    pub(crate) fn refresh_unread_soon(&self) {
        let generation = self.unread.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let Some(app) = self.arc() else {
            self.recount_unread();
            return;
        };
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                handle.spawn(async move {
                    tokio::time::sleep(REFRESH_DELAY).await;
                    if app.unread.generation.load(Ordering::Acquire) != generation {
                        return;
                    }
                    let _ = app
                        .blocking(|a| {
                            a.recount_unread();
                            Ok(())
                        })
                        .await;
                });
            }
            Err(_) => app.recount_unread(),
        }
    }

    fn recount_unread(&self) {
        let n = self.unread_total();
        if self.unread.set(n) {
            self.draw_tray_unread(n);
            self.emit(EVENT_UNREAD, vec![Value::from(n)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{
        app::testing::TestApp,
        store::{Mailbox, upsert_mailboxes},
    };

    #[tokio::test]
    async fn unread_total_skips_muted_accounts() {
        let t = TestApp::new();
        t.accounts(&[("c", true, true), ("shared", false, false)]);
        for (acc, unread) in [("c", 3), ("shared", 5)] {
            let boxes = vec![
                Mailbox {
                    id: "in".into(),
                    role: "inbox".into(),
                    unread_emails: unread,
                    ..Mailbox::default()
                },
                Mailbox {
                    id: "arch".into(),
                    role: "archive".into(),
                    unread_emails: 7,
                    ..Mailbox::default()
                },
            ];
            t.store()
                .write(|tx| upsert_mailboxes(tx, acc, &boxes))
                .unwrap();
        }
        assert_eq!(t.app.unread_total(), 8);
        t.store()
            .set_string_setting("mutedMailAccounts", r#"["shared"]"#)
            .unwrap();
        assert_eq!(t.app.unread_total(), 3);

        assert_eq!(
            t.app.call("GetUnreadTotal", vec![]).await.unwrap(),
            json!(0)
        );
        assert_eq!(t.app.unread.counted(), None);
        t.app.refresh_unread_soon();
        tokio::time::sleep(std::time::Duration::from_millis(900)).await;
        assert_eq!(
            t.app.call("GetUnreadTotal", vec![]).await.unwrap(),
            json!(3)
        );
        assert!(t.events.names().contains(&"mail:unread".to_owned()));
    }
}
