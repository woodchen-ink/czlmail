//! 移动类操作之前邮件所在的位置, 供「撤销」放回去。

use std::collections::HashMap;

use rusqlite::params_from_iter;
use serde::{Deserialize, Serialize};

use super::{Store, StoreError, StoreResult, sql_util::placeholders};

/// 一封邮件在移动类操作(删除、移动、归档、垃圾邮件)之前所在的位置,
/// 界面「撤销」时据此把它放回去。
/// 读界面传回的 JSON 时缺字段或 `null` 按零值 (同 Go)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EmailPlacement {
    pub id: String,
    pub mailbox_ids: Vec<String>,
    /// `$junk` / `$notjunk` 关键字。标记垃圾邮件会改动它们, 撤销时一并还原。
    pub junk: bool,
    pub not_junk: bool,
}

impl Store {
    /// 读出邮件当前所在的文件夹与垃圾邮件标记, 按 email_ids 的顺序返回。
    /// 本地缓存里没有的邮件不出现在结果里: 不知道原来在哪, 也就无从撤销。
    pub fn email_placements(
        &self,
        account_id: &str,
        email_ids: &[String],
    ) -> StoreResult<Vec<EmailPlacement>> {
        if email_ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids = placeholders(email_ids.len(), ",");
        let args = || std::iter::once(account_id).chain(email_ids.iter().map(String::as_str));

        let (links, junk_flags) = self.read(|db| {
            let mut stmt = db
                .prepare(&format!(
                    "SELECT email_id, mailbox_id FROM email_mailboxes
                     WHERE account_id = ? AND email_id IN ({ids})
                     ORDER BY email_id, mailbox_id"
                ))
                .map_err(StoreError::query)?;
            let links = stmt
                .query_map(params_from_iter(args()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(StoreError::query)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::query)?;

            let mut stmt = db
                .prepare(&format!(
                    "SELECT email_id, keyword FROM email_keywords
                     WHERE account_id = ? AND keyword IN ('$junk', '$notjunk') AND email_id IN ({ids})"
                ))
                .map_err(StoreError::query)?;
            let junk_flags = stmt
                .query_map(params_from_iter(args()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(StoreError::query)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::query)?;
            Ok((links, junk_flags))
        })?;

        let mut by_id: HashMap<String, EmailPlacement> = HashMap::new();
        for (id, mailbox) in links {
            by_id
                .entry(id.clone())
                .or_insert_with(|| EmailPlacement {
                    id,
                    ..EmailPlacement::default()
                })
                .mailbox_ids
                .push(mailbox);
        }
        for (id, keyword) in junk_flags {
            if let Some(p) = by_id.get_mut(&id) {
                p.junk = p.junk || keyword == "$junk";
                p.not_junk = p.not_junk || keyword == "$notjunk";
            }
        }

        // 同一个 id 传了两次时只出现一次。
        Ok(email_ids.iter().filter_map(|id| by_id.remove(id)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::EmailPlacement;
    use crate::store::{
        email::upsert_emails,
        mailbox::upsert_mailboxes,
        test_util::{at, boxes, mail},
        testing,
    };

    #[test]
    fn email_placements() {
        let (s, _dir) = testing::open();
        let mailboxes = boxes(&[
            ("inbox", "Inbox", "inbox"),
            ("junk", "Junk", "junk"),
            ("work", "工作", ""),
        ]);
        let msgs = [
            mail("a", &["inbox"], at(0), &["$seen", "$notjunk"]),
            mail("b", &["work", "inbox"], at(0), &[]),
            mail("c", &["junk"], at(0), &["$junk"]),
        ];
        s.write(|tx| {
            upsert_mailboxes(tx, "acc", &mailboxes)?;
            upsert_emails(tx, "acc", &msgs)
        })
        .unwrap();

        let wanted = ["a", "b", "c", "missing"].map(String::from);
        let got = s.email_placements("acc", &wanted).unwrap();
        let place = |id: &str, boxes: &[&str], junk: bool, not_junk: bool| EmailPlacement {
            id: id.into(),
            mailbox_ids: boxes.iter().map(|b| (*b).to_owned()).collect(),
            junk,
            not_junk,
        };
        let want = vec![
            place("a", &["inbox"], false, true),
            place("b", &["inbox", "work"], false, false),
            place("c", &["junk"], true, false),
        ];
        assert_eq!(got, want);

        // 别的账号里同 id 的邮件不算。
        let other = s.email_placements("other", &["a".to_owned()]).unwrap();
        assert!(other.is_empty(), "other account: got {other:?}");
    }
}
