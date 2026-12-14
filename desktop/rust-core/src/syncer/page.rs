//! 按邮箱补取历史邮件。
//!
//! 首次引导只取整个账号最近的一个窗口, 窗口之外的邮件只有经这里才会进缓存。
//! 做法是先取一段 id (很轻), 只对本地缺的那部分再 Email/get。
//!
//! 不写 state: 取回的是服务端当前的数据, 不会比本地 state 旧, 之后的增量对它们照常生效。
//! 也不拿同步锁, 否则翻页要等一轮同步结束。

use serde::Serialize;
use serde_json::{Value, json};

use super::mail::newest_first;
use super::{SyncError, SyncResult, Syncer};
use crate::jmap::{Call, DataType, QueryResponse, Request};
use crate::store;

/// 整夹拉取时每轮取的 id 数。取回元数据时还会按 maxObjectsInGet 再分批。
const PULL_BATCH: u64 = 500;

/// 整夹拉取的进度。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct PullProgress {
    pub scanned: u64,
    pub fetched: u64,
    pub total: u64,
}

/// Email/query, 参数照 go-jmap 的写法省略零值 (position 0、limit 0、calculateTotal 假都不发)。
/// 要排序的调用方自己加 `.sort(newest_first())`。
pub(super) fn email_query(
    account: &str,
    filter: Option<Value>,
    position: u64,
    limit: u64,
    calculate_total: bool,
) -> Call {
    let mut call = Call::query(DataType::Email, account);
    if let Some(filter) = filter {
        call = call.filter(filter);
    }
    if position > 0 {
        call = call.position(i64::try_from(position).unwrap_or(i64::MAX));
    }
    if limit > 0 {
        call = call.limit(limit);
    }
    if calculate_total {
        call = call.calculate_total(true);
    }
    call
}

impl Syncer {
    /// 保证某邮箱按收件时间倒序的 [position, position+limit) 区间已在本地。
    ///
    /// 不能只在"本地这一页不满"时才补: 移进归档的新邮件会让本地看起来满页,
    /// 实际中间缺着一段历史, 那一段从此永远翻不到。
    pub async fn fill_mailbox_page(
        &self,
        account_id: &str,
        mailbox_id: &str,
        position: u64,
        limit: u64,
    ) -> SyncResult<()> {
        self.fill_range(account_id, mailbox_id, position, limit, false)
            .await
            .map(|_| ())
    }

    /// 让服务端按「未读」的条件 (在这些文件夹里、没有 $seen) 取按收件时间倒序的第 [position, position+limit) 封,
    /// 本地没有的补元数据进缓存。本地「未读」只读缓存, 大文件夹里窗口之外的旧未读邮件只有经这里才会出现在列表里。
    /// 同 [`Syncer::fill_mailbox_page`]: 不写 state、不拿同步锁。
    pub async fn fill_unread_page(
        &self,
        account_id: &str,
        mailbox_ids: &[String],
        position: u64,
        limit: u64,
    ) -> SyncResult<()> {
        let mut conds: Vec<Value> = mailbox_ids
            .iter()
            .map(|id| json!({"inMailbox": id}))
            .collect();
        let where_ = match conds.len() {
            0 => return Ok(()),
            1 => conds.remove(0),
            _ => json!({"operator": "OR", "conditions": conds}),
        };
        let filter = json!({"operator": "AND", "conditions": [where_, {"notKeyword": "$seen"}]});
        let mut req = Request::new();
        let h = req.invoke(
            email_query(
                &self.server(account_id),
                Some(filter),
                position,
                limit,
                false,
            )
            .sort(newest_first()),
        );
        let resp = self.call(&req).await?;
        let q: QueryResponse = resp.get(&h).map_err(SyncError::Request)?;
        self.cache_missing(account_id, &q.ids).await.map(|_| ())
    }

    /// 把某邮箱在服务端的全部邮件元数据拉进本地。正文仍按需拉取 ——
    /// 万封邮件的正文是 GB 级, 而用户要的是能翻到、能搜到。
    ///
    /// `progress` 在每批落库后回调。中途失败时已落库的部分保留, 重试会跳过它们。
    pub async fn pull_mailbox(
        &self,
        account_id: &str,
        mailbox_id: &str,
        mut progress: impl FnMut(PullProgress),
    ) -> SyncResult<()> {
        let mut p = PullProgress::default();
        loop {
            let (ids, fetched, total) = self
                .fill_range(account_id, mailbox_id, p.scanned, PULL_BATCH, true)
                .await?;
            p.scanned += ids;
            p.fetched += fetched;
            p.total = total;
            progress(p);
            // 以服务端返回空页为终止条件, 而不是 total: 拉取期间有新邮件进出,
            // total 会变, 按它截断会漏掉末尾几封。
            if ids == 0 {
                return Ok(());
            }
        }
    }

    /// 返回服务端这一段的 id 数、实际新取回的封数与邮箱总数 (calculate_total 为假时为 0)。
    async fn fill_range(
        &self,
        account_id: &str,
        mailbox_id: &str,
        position: u64,
        limit: u64,
        calculate_total: bool,
    ) -> SyncResult<(u64, u64, u64)> {
        let mut req = Request::new();
        let h = req.invoke(
            email_query(
                &self.server(account_id),
                Some(json!({"inMailbox": mailbox_id})),
                position,
                limit,
                calculate_total,
            )
            .sort(newest_first()),
        );
        let resp = self.call(&req).await?;
        let q: QueryResponse = resp.get(&h).map_err(SyncError::Request)?;
        let fetched = self.cache_missing(account_id, &q.ids).await?;
        Ok((q.ids.len() as u64, fetched, q.total.unwrap_or(0)))
    }

    /// 把 ids 中本地没有的邮件元数据取回落库, 返回新取回的封数。
    pub(super) async fn cache_missing(&self, account_id: &str, ids: &[String]) -> SyncResult<u64> {
        let account = account_id.to_owned();
        let want = ids.to_vec();
        let missing = self
            .read(move |st| st.missing_email_ids(&account, &want))
            .await?;
        if missing.is_empty() {
            return Ok(0);
        }
        let emails = self.fetch_emails(account_id, &missing).await?;
        let n = emails.len() as u64;
        let account = account_id.to_owned();
        self.write(move |tx| store::upsert_emails(tx, &account, &emails))
            .await?;
        Ok(n)
    }

    /// 保证某封邮件的元数据在本地缓存里: 没有就按 id 向服务器取一次 (不写 state, 不拿同步锁)。
    /// 用于从通知、链接、MCP 等入口按 id 打开邮件 —— 移动端程序挂起时同步不跑, 通知可能先于本地缓存到达;
    /// 归档里的旧信也可能从没进过缓存。返回服务器上是否存在。
    pub async fn ensure_email(&self, account_id: &str, email_id: &str) -> SyncResult<bool> {
        let account = account_id.to_owned();
        let want = vec![email_id.to_owned()];
        let missing = self
            .read(move |st| st.missing_email_ids(&account, &want))
            .await?;
        if missing.is_empty() {
            return Ok(true);
        }
        let n = self
            .cache_missing(account_id, &[email_id.to_owned()])
            .await?;
        Ok(n > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_email_query_omits_zero_values() {
        let call = email_query("a", None, 0, 0, false);
        assert_eq!(
            Value::Object(call.args().clone()),
            json!({"accountId": "a"})
        );
        let call = email_query("a", Some(json!({"inMailbox": "m"})), 5, 50, true);
        assert_eq!(call.args()["position"], 5);
        assert_eq!(call.args()["limit"], 50);
        assert_eq!(call.args()["calculateTotal"], true);
    }
}
