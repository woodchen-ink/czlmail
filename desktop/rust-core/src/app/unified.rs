//! 统一视图 (Go `api_unified.go`): 所有账号 (个人 + 共享) 的同类文件夹合成一个列表, 不用逐个点进共享邮箱查看。
//!
//! 设置里排除的账号不进文件夹列表与「未读」; 统一搜索仍覆盖全部账号 —— 被排除的多是归档这类平时不看、要查时才搜的邮箱。
//! view 是文件夹类别 (inbox/drafts/...), [`UNIFIED_UNREAD`] 表示各账号所有需要处理的未读,
//! 或 "smart:" + id 表示一个筛选文件夹。后面接 "@" + 本机账号 id 时只看那一个账号
//! (侧栏里「未读」与筛选文件夹按账号展开的行)。

use std::{collections::BTreeMap, sync::Arc};

use serde_json::Value;

use super::{
    App, Args, args::reply, mail_local::FILL_PAGE_TIMEOUT, settings::SETTING_UNIFIED_EXCLUDED,
    smart_folders::SMART_VIEW_PREFIX,
};
use crate::{
    AppError, AppResult,
    store::{
        EmailSummary, KIND_ARCHIVE, KIND_DRAFTS, KIND_INBOX, KIND_JUNK, KIND_SCHEDULED, KIND_SENT,
        KIND_TRASH, MailboxRef,
    },
};

pub(super) const UNIFIED_UNREAD: &str = "unread";

/// 可以合并查看的文件夹类别, 自建文件夹各账号互不对应, 不参与。
const UNIFIED_KINDS: [&str; 7] = [
    KIND_INBOX,
    KIND_DRAFTS,
    KIND_SCHEDULED,
    KIND_SENT,
    KIND_ARCHIVE,
    KIND_JUNK,
    KIND_TRASH,
];

/// 分隔统一视图与单个账号: "unread@s2~a" 是 s2~a 这个账号里的「未读」。JMAP 的 id 与登录前缀里都没有 "@"。
const VIEW_ACCOUNT_SEPARATOR: char = '@';

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &["ListUnified"];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "ListUnified" => list_unified(app, args).await,
        _ => return None,
    })
}

async fn list_unified(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let view: String = args.get(0)?;
    let limit: i64 = args.get(1)?;
    let offset: i64 = args.get(2)?;
    reply(app.list_unified(view, limit, offset).await?)
}

/// 拆出统一视图与限定的本机账号 id (没有限定时为空)。
pub(super) fn split_view_account(view: &str) -> (&str, &str) {
    view.split_once(VIEW_ACCOUNT_SEPARATOR)
        .unwrap_or((view, ""))
}

/// 单页上限: 前端传入一个大数时不把整个邮箱拉进内存。
pub(super) fn page_bounds(limit: i64, offset: i64) -> (usize, usize) {
    let limit = if (1..=200).contains(&limit) {
        limit
    } else {
        50
    };
    (
        usize::try_from(limit).unwrap_or(50),
        usize::try_from(offset.max(0)).unwrap_or(0),
    )
}

impl App {
    /// 分页列出统一视图里的邮件, 按收件时间倒序。
    ///
    /// 各账号的文件夹本地都可能只缓存了一部分。按文件夹视图的做法先让每个账号补齐自己的
    /// [offset, offset+limit) 页: 从第一页依次翻下来时, 每个账号的前 offset+limit 封都已在本地,
    /// 合并后的这一页只会取自这些邮件, 不会因为某个账号缓存得少而漏掉中间的邮件。
    /// 未读视图按账号让服务端按「这些文件夹里没有 $seen」补齐同一段, 否则大文件夹里窗口之外的旧未读
    /// 算进了角标 (服务端的 unreadEmails) 却不出现在列表里。离线或超时退回本地结果。
    pub(super) async fn list_unified(
        self: &Arc<Self>,
        view: String,
        limit: i64,
        offset: i64,
    ) -> AppResult<Vec<EmailSummary>> {
        self.store()?;
        let (limit, offset) = page_bounds(limit, offset);
        let (base, only) = split_view_account(&view);
        let (base, only) = (base.to_owned(), only.to_owned());
        if let Some(id) = base.strip_prefix(SMART_VIEW_PREFIX) {
            let id = id.to_owned();
            return self
                .blocking(move |a| {
                    a.list_smart_folder(&id, &only, limit, offset)
                        .map(super::mail_local::with_codes)
                })
                .await;
        }
        let view_kind = base.clone();
        let boxes = self
            .blocking(move |a| {
                let mut boxes = a.unified_mailboxes(&view_kind)?;
                if !only.is_empty() {
                    boxes.retain(|b| b.account_id == only);
                }
                Ok(boxes)
            })
            .await?;
        let unread = base == UNIFIED_UNREAD;
        let mut fills = tokio::task::JoinSet::new();
        if unread {
            let mut by_account: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for b in &boxes {
                by_account
                    .entry(b.account_id.clone())
                    .or_default()
                    .push(b.mailbox_id.clone());
            }
            for (acc, ids) in by_account {
                let app = Arc::clone(self);
                fills.spawn(async move { app.fill_unread_page(acc, ids, limit, offset).await });
            }
        } else {
            for b in &boxes {
                let app = Arc::clone(self);
                let (acc, mailbox) = (b.account_id.clone(), b.mailbox_id.clone());
                fills
                    .spawn(async move { app.fill_mailbox_page(acc, mailbox, limit, offset).await });
            }
        }
        fills.join_all().await;
        self.blocking(move |a| {
            let list = a
                .store()?
                .emails_in_mailboxes(&boxes, unread, limit, offset)?;
            Ok(super::mail_local::with_codes(list))
        })
        .await
    }

    /// 各账号里属于该视图的文件夹。
    pub(super) fn unified_mailboxes(&self, view: &str) -> AppResult<Vec<MailboxRef>> {
        if view != UNIFIED_UNREAD && !UNIFIED_KINDS.contains(&view) {
            tracing::debug!(view, "unknown unified view");
            return Err(AppError::new(2250, "unknown unified view"));
        }
        let store = self.store()?;
        let excluded = self.account_list_setting(SETTING_UNIFIED_EXCLUDED);
        let unread = self.unread_folders();
        let mut out = Vec::new();
        for acc in store.accounts()? {
            let acc = acc.account.id;
            if excluded.contains(&acc) {
                continue;
            }
            for b in store.mailboxes(&acc)? {
                let matched = if view == UNIFIED_UNREAD {
                    unread.has(&acc, &b)
                } else {
                    b.kind == view
                };
                if matched {
                    out.push(MailboxRef {
                        account_id: acc.clone(),
                        mailbox_id: b.id,
                    });
                }
            }
        }
        Ok(out)
    }

    /// 让服务端补齐一个账号「未读」的 [offset, offset+limit)。只问本地没缓存全、又有未读的文件夹:
    /// 缓存全了的文件夹里的未读本地都有, 都缓存全时不发请求。失败只记日志。
    async fn fill_unread_page(
        self: &Arc<Self>,
        account_id: String,
        mailbox_ids: Vec<String>,
        limit: usize,
        offset: usize,
    ) {
        let acc = account_id.clone();
        let partial = self
            .blocking(move |a| {
                let store = a.store()?;
                let unread: BTreeMap<String, i64> = store
                    .mailboxes(&acc)?
                    .into_iter()
                    .map(|b| (b.id, b.unread_emails))
                    .collect();
                Ok(mailbox_ids
                    .into_iter()
                    .filter(|id| unread.get(id).copied().unwrap_or(0) != 0)
                    .filter(|id| {
                        store
                            .mailbox_coverage(&acc, id)
                            .is_ok_and(|(local, total)| local < total)
                    })
                    .collect::<Vec<_>>())
            })
            .await
            .unwrap_or_default();
        if partial.is_empty() {
            return;
        }
        let Ok(route) = self.route(&account_id).await else {
            return;
        };
        let fill = route
            .session
            .fill_unread_page(&account_id, &partial, offset, limit);
        match tokio::time::timeout(FILL_PAGE_TIMEOUT, fill).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::warn!(account = %account_id, offset, error = %err, "fill unread page")
            }
            Err(_) => tracing::warn!(account = %account_id, offset, "fill unread page timed out"),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::json;

    use crate::app::testing::TestApp;

    /// ListUnified 的结果写成 "账号/id" 的序列。
    pub(crate) async fn list_keys(t: &TestApp, view: &str) -> String {
        let got = t
            .app
            .call("ListUnified", vec![json!(view), json!(50), json!(0)])
            .await
            .unwrap();
        got.as_array()
            .unwrap()
            .iter()
            .map(|e| {
                format!(
                    "{}/{}",
                    e["accountId"].as_str().unwrap(),
                    e["id"].as_str().unwrap()
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[tokio::test]
    async fn unified_views_and_exclusions() {
        let t = crate::app::smart_folders::tests::smart_folder_test_app();
        assert_eq!(list_keys(&t, "inbox").await, "c/1 c/5 s2~g/1");
        assert_eq!(list_keys(&t, "inbox@s2~g").await, "s2~g/1");
        assert_eq!(list_keys(&t, "sent").await, "c/3");
        t.store()
            .set_string_setting("unifiedExcludedAccounts", r#"["s2~g"]"#)
            .unwrap();
        assert_eq!(list_keys(&t, "inbox").await, "c/1 c/5");
        let err = t
            .app
            .call("ListUnified", vec![json!("custom"), json!(50), json!(0)])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2250);
    }
}
