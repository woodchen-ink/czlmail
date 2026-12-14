//! 集成测试打真实服务器, 默认跳过。凭据只从环境变量读, 不落仓库:
//!
//! ```text
//! CZLMAIL_TEST_SESSION=https://mail.example.net/.well-known/jmap
//! CZLMAIL_TEST_USER=user@example.net
//! CZLMAIL_TEST_PASS=<app password>
//! ```

use std::sync::Arc;

use rusqlite::params;

use super::testing::open_store;
use super::{PullProgress, Syncer};
use crate::auth::Credentials;
use crate::jmap::{AuthError, AuthFuture, Authenticator, Client, capability};
use crate::store::{Store, StoreError};

/// 应用专用密码的 Basic 认证。
struct Basic(Credentials);

impl Authenticator for Basic {
    fn authorization(&self) -> AuthFuture<'_> {
        Box::pin(async move {
            self.0
                .authorization()
                .await
                .map_err(|err| AuthError::Unavailable(Box::new(err)))
        })
    }

    fn on_unauthorized(&self) {}
}

/// 没设环境变量时返回 None, 测试直接跳过。
async fn test_syncer() -> Option<(Syncer, Arc<Store>, tempfile::TempDir)> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let (Some(endpoint), Some(user), Some(pass)) = (
        var("CZLMAIL_TEST_SESSION"),
        var("CZLMAIL_TEST_USER"),
        var("CZLMAIL_TEST_PASS"),
    ) else {
        eprintln!("set CZLMAIL_TEST_SESSION / _USER / _PASS to run integration tests");
        return None;
    };
    let auth = Arc::new(Basic(Credentials::Basic {
        username: user,
        password: pass,
    }));
    let client = Client::connect(&endpoint, auth)
        .await
        .expect("authenticate");
    let (st, dir) = open_store();
    Some((Syncer::new(client, st.clone()), st, dir))
}

fn email_count(st: &Store, account: &str) -> i64 {
    st.read(|db| {
        db.query_row(
            "SELECT COUNT(*) FROM emails WHERE account_id = ?1",
            params![account],
            |r| r.get(0),
        )
        .map_err(StoreError::query)
    })
    .unwrap()
}

// 首次同步走引导路径, 应拉回邮箱树与最近一个窗口的邮件, 并记录 state token。
#[tokio::test]
async fn test_integration_bootstrap() {
    let Some((s, st, _dir)) = test_syncer().await else {
        return;
    };
    assert!(!s.accounts().is_empty(), "session reported no accounts");
    // 个人账号是 mail 能力的 primary account。
    let account = s
        .session()
        .primary_account(capability::MAIL)
        .expect("no primary mail account")
        .to_owned();

    s.sync_account(&account).await.expect("sync");
    let boxes = st.mailboxes(&account).unwrap();
    assert!(!boxes.is_empty(), "no mailboxes after bootstrap");
    let count = email_count(&st, &account);
    assert!(count > 0, "no emails after bootstrap");
    let state = st.state(&account, crate::store::DataType::Email).unwrap();
    assert!(!state.is_empty(), "email state not recorded");

    // 第二次同步走增量路径。此时无变化, 应当既不报错也不重复插入。
    s.sync_account(&account).await.expect("incremental sync");
    assert_eq!(
        email_count(&st, &account),
        count,
        "email count changed on no-op incremental sync"
    );
}

// 共享邮箱与个人邮箱走同一条路径, 逐个账号验证不会因权限差异炸掉。
#[tokio::test]
async fn test_integration_all_accounts() {
    let Some((s, st, _dir)) = test_syncer().await else {
        return;
    };
    for account in s.accounts() {
        if let Err(err) = s.sync_account(&account).await {
            panic!("account {account}: {err}");
        }
        eprintln!("account {account}: {} emails", email_count(&st, &account));
    }
}

// 引导窗口之外的邮箱 (典型如归档) 翻页时应从服务端补齐, 整夹拉取应把本地数量补到服务端总数。
#[tokio::test]
async fn test_integration_fill_and_pull() {
    let Some((s, st, _dir)) = test_syncer().await else {
        return;
    };
    for account in s.accounts() {
        s.sync_account(&account).await.expect("sync");
    }
    // 找本地覆盖最差的邮箱: 服务端有邮件而本地缺得最多的那个。
    let mut best: Option<(String, String, i64)> = None;
    for account in s.accounts() {
        for b in st.mailboxes(&account).unwrap() {
            let (local, total) = st.mailbox_coverage(&account, &b.id).unwrap();
            // 限制规模, 免得测试把几万封的收件箱整个拉一遍。
            if total - local > best.as_ref().map_or(0, |x| x.2) && total <= 3000 {
                best = Some((account.clone(), b.id.clone(), total - local));
            }
        }
    }
    let Some((account, mailbox, _)) = best else {
        eprintln!("every mailbox is already fully cached");
        return;
    };
    let (_, total) = st.mailbox_coverage(&account, &mailbox).unwrap();
    s.fill_mailbox_page(&account, &mailbox, 0, 50)
        .await
        .expect("fill page");
    let page = st.emails_by_mailbox(&account, &mailbox, 50, 0).unwrap();
    assert!(
        page.len() as i64 >= total.min(50),
        "first page after fill has {} emails",
        page.len()
    );

    let mut last = PullProgress::default();
    s.pull_mailbox(&account, &mailbox, |p| last = p)
        .await
        .expect("pull");
    let (local, total) = st.mailbox_coverage(&account, &mailbox).unwrap();
    assert!(
        local >= total,
        "local {local} < total {total} after full pull ({last:?})"
    );
}

// 日历、通讯录、文件的引导与增量应能跑通。
#[tokio::test]
async fn test_integration_pim() {
    let Some((s, st, _dir)) = test_syncer().await else {
        return;
    };
    for _ in 0..2 {
        // 第二次同步走 /changes 路径。
        for account in s.accounts() {
            s.sync_account(&account).await.expect("sync");
        }
    }
    let cals = st.calendars().unwrap();
    assert!(!cals.is_empty(), "no calendars");
    let contacts = st.contacts("", "", "", 10_000).unwrap();
    let events = st.events_in_range(&[], 0, 1 << 40).unwrap();
    eprintln!(
        "calendars={} books={} contacts={} events={}",
        cals.len(),
        st.address_books().unwrap().len(),
        contacts.len(),
        events.len()
    );
    assert!(
        !contacts.is_empty() && !events.is_empty(),
        "expected contacts and events on the reference server"
    );
}
