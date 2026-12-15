//! 从通讯录或链接打开邮件时, 找出它该在哪个文件夹的列表里、排第几。

use std::collections::HashMap;

use rusqlite::{Connection, Params, params};
use serde::Serialize;

use super::{
    Store, StoreError, StoreResult,
    mailbox_kind::{KIND_INBOX, KIND_JUNK, KIND_TRASH},
    sql_util::collect_strings,
};

/// 某封邮件在列表里的位置。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailLocation {
    pub mailbox_id: String,
    /// 邮件在 emails_by_mailbox 的顺序里的下标(置顶在前, 其余按收件时间倒序)。
    /// 界面据此知道要加载到第几页才能看见它, 再滚动过去。
    pub index: i64,
}

impl Store {
    /// 找出一封邮件该在哪个文件夹的列表里、排第几。本地没有它或它不在任何文件夹里时为
    /// [`StoreError::NotFound`]。
    ///
    /// 从通讯录或链接打开邮件时, 光设置选中 id 不够: 邮件可能在别的文件夹, 或在当前
    /// 文件夹里靠后、还没翻到那一页, 列表就会停在原处不动。prefer 非空且邮件确实在其中
    /// 时优先选它, 免得从当前文件夹里打开邮件反而被切走。
    ///
    /// 同一秒收到的邮件之间没有稳定次序, 下标可能差一两位; 界面只用它决定加载深度,
    /// 找到具体那一行仍按 id。
    pub fn locate_email(
        &self,
        account_id: &str,
        email_id: &str,
        prefer: &str,
    ) -> StoreResult<EmailLocation> {
        let (received_at, pinned) = self.read(|db| {
            db.query_row(
                "SELECT e.received_at,
                        EXISTS (SELECT 1 FROM email_keywords k
                                WHERE k.account_id = e.account_id AND k.email_id = e.id AND k.keyword = '$pinned')
                 FROM emails e
                 WHERE e.account_id = ?1 AND e.id = ?2",
                params![account_id, email_id],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)? != 0)),
            )
            .map_err(StoreError::query)
        })?;

        let box_id = self.mailbox_for_email(account_id, email_id, prefer)?;
        if box_id.is_empty() {
            return Err(StoreError::NotFound);
        }
        let index =
            self.read(|db| rank_in_mailbox(db, account_id, &box_id, received_at, pinned))?;
        Ok(EmailLocation {
            mailbox_id: box_id,
            index,
        })
    }

    /// 在邮件所属的文件夹里挑一个给界面显示。
    /// 优先 prefer, 其次收件箱, 再次任何不是垃圾邮件/回收站的文件夹。
    fn mailbox_for_email(
        &self,
        account_id: &str,
        email_id: &str,
        prefer: &str,
    ) -> StoreResult<String> {
        let ids = self.read(|db| {
            collect_strings(
                db,
                "SELECT mailbox_id FROM email_mailboxes
                 WHERE account_id = ?1 AND email_id = ?2",
                params![account_id, email_id],
            )
        })?;
        if let Some(id) = ids.iter().find(|id| *id == prefer) {
            return Ok(id.clone());
        }
        let Some(first) = ids.first() else {
            return Ok(String::new());
        };

        let kinds: HashMap<String, String> = self
            .mailboxes(account_id)?
            .into_iter()
            .map(|b| (b.id, b.kind))
            .collect();
        let mut fallback = None;
        for id in &ids {
            match kinds.get(id).map(String::as_str) {
                Some(KIND_INBOX) => return Ok(id.clone()),
                Some(KIND_JUNK | KIND_TRASH) => {}
                _ => {
                    fallback.get_or_insert(id);
                }
            }
        }
        Ok(fallback.unwrap_or(first).clone())
    }
}

fn count(db: &Connection, sql: &str, params: impl Params) -> StoreResult<i64> {
    db.query_row(sql, params, |r| r.get(0))
        .map_err(StoreError::query)
}

/// 数出文件夹列表里排在这封邮件前面的邮件数。
fn rank_in_mailbox(
    db: &Connection,
    account_id: &str,
    mailbox_id: &str,
    received_at: i64,
    pinned: bool,
) -> StoreResult<i64> {
    // 置顶的邮件只排在其它置顶邮件之后。
    if pinned {
        return count(
            db,
            "SELECT COUNT(*) FROM email_keywords p
             JOIN email_mailboxes m ON m.account_id = p.account_id AND m.email_id = p.email_id
             JOIN emails e ON e.account_id = p.account_id AND e.id = p.email_id
             WHERE p.account_id = ?1 AND p.keyword = '$pinned' AND m.mailbox_id = ?2 AND e.received_at > ?3",
            params![account_id, mailbox_id, received_at],
        );
    }

    // 未置顶的排在全部置顶邮件之后, 再按时间算。
    let ahead = count(
        db,
        "SELECT COUNT(*) FROM email_keywords p
         JOIN email_mailboxes m ON m.account_id = p.account_id AND m.email_id = p.email_id
         WHERE p.account_id = ?1 AND p.keyword = '$pinned' AND m.mailbox_id = ?2",
        params![account_id, mailbox_id],
    )?;
    let newer = count(
        db,
        "SELECT COUNT(*) FROM emails e
         JOIN email_mailboxes m ON m.account_id = e.account_id AND m.email_id = e.id
         WHERE e.account_id = ?1 AND m.mailbox_id = ?2 AND e.received_at > ?3
           AND NOT EXISTS (SELECT 1 FROM email_keywords p
                           WHERE p.account_id = e.account_id AND p.email_id = e.id AND p.keyword = '$pinned')",
        params![account_id, mailbox_id, received_at],
    )?;
    Ok(ahead + newer)
}

#[cfg(test)]
mod tests {
    use crate::store::{
        Store, StoreError,
        email::upsert_emails,
        mailbox::upsert_mailboxes,
        test_util::{at, boxes, mail, pinned_batch},
        testing,
    };

    fn seed_for_locate(s: &Store) {
        let mailboxes = boxes(&[
            ("inbox", "Inbox", "inbox"),
            ("archive", "Archive", "archive"),
            ("trash", "Trash", "trash"),
            ("work", "工作", ""),
        ]);
        // 与 emails_by_mailbox_pinned_first 相同的一批: 顺序是 c e a b d。
        let mut msgs = pinned_batch();
        msgs.push(mail("both", &["archive", "inbox"], at(0), &[]));
        msgs.push(mail("gone", &["trash", "work"], at(0), &[]));
        s.write(|tx| {
            upsert_mailboxes(tx, "acc", &mailboxes)?;
            upsert_emails(tx, "acc", &msgs)
        })
        .unwrap();
    }

    /// 下标必须与 emails_by_mailbox 的顺序一致, 否则界面加载到的那一页里没有这封邮件。
    #[test]
    fn locate_email_index_matches_list() {
        let (s, _dir) = testing::open();
        seed_for_locate(&s);
        let list = s.emails_by_mailbox("acc", "inbox", 100, 0).unwrap();
        for (want, e) in list.iter().enumerate() {
            let loc = s.locate_email("acc", &e.id, "inbox").unwrap();
            assert_eq!(loc.mailbox_id, "inbox", "{}", e.id);
            assert_eq!(loc.index, want as i64, "{}", e.id);
        }
    }

    /// 邮件在多个文件夹里时: 优先界面当前打开的那个, 其次收件箱, 垃圾邮件与回收站排最后。
    #[test]
    fn locate_email_picks_mailbox() {
        let (s, _dir) = testing::open();
        seed_for_locate(&s);
        let cases = [
            ("both", "", "inbox"),
            ("both", "archive", "archive"),
            ("both", "work", "inbox"), // prefer 不含这封邮件时忽略
            ("gone", "", "work"),
            ("gone", "trash", "trash"),
        ];
        for (id, prefer, want) in cases {
            let loc = s.locate_email("acc", id, prefer).unwrap();
            assert_eq!(loc.mailbox_id, want, "locate {id} prefer {prefer:?}");
        }
        assert!(matches!(
            s.locate_email("acc", "missing", ""),
            Err(StoreError::NotFound)
        ));
    }
}
