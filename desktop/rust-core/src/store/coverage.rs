//! 本地缓存覆盖了服务端的多少: 决定翻页时是否向服务端补取、后台预取哪些正文。

use std::collections::HashSet;

use rusqlite::{params, params_from_iter};

use super::{
    Store, StoreError, StoreResult,
    sql_util::{collect_strings, count, placeholders},
};

impl Store {
    /// 某邮箱本地已缓存的邮件数与服务端公布的总数。
    ///
    /// 首次引导只取整个账号最近的一个窗口, 归档这类以旧邮件为主的邮箱本地几乎是空的;
    /// 调用方据此判断翻页时要不要向服务端补取。
    pub fn mailbox_coverage(&self, account_id: &str, mailbox_id: &str) -> StoreResult<(i64, i64)> {
        self.read(|db| {
            db.query_row(
                "SELECT
                    (SELECT COUNT(*) FROM email_mailboxes WHERE account_id = ?1 AND mailbox_id = ?2),
                    COALESCE((SELECT total_emails FROM mailboxes WHERE account_id = ?1 AND id = ?2), 0)",
                params![account_id, mailbox_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(StoreError::query)
        })
    }

    /// ids 中本地尚未缓存的部分, 保持原顺序。
    pub fn missing_email_ids(&self, account_id: &str, ids: &[String]) -> StoreResult<Vec<String>> {
        let have = self.ids_where(account_id, "", ids)?;
        Ok(ids
            .iter()
            .filter(|id| !have.contains(*id))
            .cloned()
            .collect())
    }

    /// 某账号最近收到、尚未缓存正文的邮件 id, 供后台预取。
    /// 只看收件箱类文件夹之外也无妨: 按收件时间取最新的, 用户最可能打开的就是这些。
    pub fn emails_without_body(
        &self,
        account_id: &str,
        since: i64,
        limit: usize,
    ) -> StoreResult<Vec<String>> {
        self.read(|db| {
            collect_strings(
                db,
                "SELECT id FROM emails
                 WHERE account_id = ?1 AND body_fetched_at IS NULL AND received_at >= ?2
                 ORDER BY received_at DESC LIMIT ?3",
                params![account_id, since, count(limit)],
            )
        })
    }

    /// ids 中已缓存正文的集合。
    pub fn body_cached(&self, account_id: &str, ids: &[String]) -> StoreResult<HashSet<String>> {
        self.ids_where(account_id, "AND body_fetched_at IS NOT NULL", ids)
    }

    /// 某账号本地缓存的全部邮件 id。
    pub fn local_email_ids(&self, account_id: &str) -> StoreResult<Vec<String>> {
        self.read(|db| {
            collect_strings(
                db,
                "SELECT id FROM emails WHERE account_id = ?1",
                [account_id],
            )
        })
    }

    /// ids 里本地有、且满足附加条件 `extra` (固定的 SQL 片段) 的邮件。
    fn ids_where(
        &self,
        account_id: &str,
        extra: &str,
        ids: &[String],
    ) -> StoreResult<HashSet<String>> {
        if ids.is_empty() {
            return Ok(HashSet::new());
        }
        let sql = format!(
            "SELECT id FROM emails WHERE account_id = ? {extra} AND id IN ({})",
            placeholders(ids.len(), ",")
        );
        let args = std::iter::once(account_id).chain(ids.iter().map(String::as_str));
        self.read(|db| {
            collect_strings(db, &sql, params_from_iter(args))
                .map(|found| found.into_iter().collect())
        })
    }
}
