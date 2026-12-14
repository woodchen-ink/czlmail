//! 邮箱 (文件夹)。

use std::collections::{BTreeMap, HashSet};

use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

use crate::gostrings::to_lower;

use super::{
    Store, StoreError, StoreResult,
    mailbox_kind::{KIND_CUSTOM, infer_mailbox_kind},
};

/// 邮箱(文件夹)行。`role` 为 JMAP 语义角色, 可能为空(用户自建文件夹)。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Mailbox {
    pub id: String,
    pub parent_id: String,
    pub name: String,
    pub role: String,
    /// 界面据以分类的类别: 服务器给了 role 就用 role, 否则按名称识别。
    /// 不落库, 读取时计算 —— 识别规则会演进, 存下来的旧结果会过时。
    pub kind: String,
    pub sort_order: i64,
    pub total_emails: i64,
    pub unread_emails: i64,
    pub total_threads: i64,
    pub unread_threads: i64,
    /// 与 Go 的 `map[string]bool` 一致: 没有时存 / 给界面的都是 `null`。
    pub my_rights: Option<BTreeMap<String, bool>>,
    pub is_subscribed: bool,
}

/// 批量写入邮箱。
pub fn upsert_mailboxes(
    tx: &Transaction<'_>,
    account_id: &str,
    boxes: &[Mailbox],
) -> StoreResult<()> {
    if boxes.is_empty() {
        return Ok(());
    }
    let mut stmt = tx
        .prepare(
            "INSERT INTO mailboxes (
                account_id, id, parent_id, name, role, sort_order,
                total_emails, unread_emails, total_threads, unread_threads,
                my_rights, is_subscribed
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            ON CONFLICT (account_id, id) DO UPDATE SET
                parent_id      = excluded.parent_id,
                name           = excluded.name,
                role           = excluded.role,
                sort_order     = excluded.sort_order,
                total_emails   = excluded.total_emails,
                unread_emails  = excluded.unread_emails,
                total_threads  = excluded.total_threads,
                unread_threads = excluded.unread_threads,
                my_rights      = excluded.my_rights,
                is_subscribed  = excluded.is_subscribed",
        )
        .map_err(StoreError::query)?;

    for b in boxes {
        let rights = serde_json::to_string(&b.my_rights).map_err(StoreError::Encode)?;
        // 顶层邮箱的 parentId 在 JMAP 里是 null, 存 NULL 而非空串,
        // 否则 parent_id = '' 会被当成一个真实存在的父节点参与建树。
        let parent = (!b.parent_id.is_empty()).then_some(b.parent_id.as_str());
        stmt.execute(params![
            account_id,
            b.id,
            parent,
            b.name,
            b.role,
            b.sort_order,
            b.total_emails,
            b.unread_emails,
            b.total_threads,
            b.unread_threads,
            rights,
            b.is_subscribed,
        ])
        .map_err(StoreError::query)?;
    }
    Ok(())
}

/// 删除邮箱本身。
///
/// 不级联删除 email_mailboxes 中的关联行: 服务端删除一个邮箱时, 其中的邮件要么
/// 被移入其他邮箱(会以 Email 的更新推送过来), 要么被销毁(会以 Email/changes 的
/// destroyed 推送过来)。两种情况都由邮件侧的同步负责, 在此提前清理反而会让
/// 尚未收到邮件侧变更的窗口期内出现无归属的孤儿邮件。
pub fn delete_mailboxes(tx: &Transaction<'_>, account_id: &str, ids: &[String]) -> StoreResult<()> {
    for id in ids {
        tx.execute(
            "DELETE FROM mailboxes WHERE account_id = ?1 AND id = ?2",
            params![account_id, id],
        )
        .map_err(StoreError::query)?;
    }
    Ok(())
}

impl Store {
    /// 读出某账号的全部邮箱, 按 sort_order 再按名称排序。
    /// 建树由上层完成, 本层只负责按稳定顺序吐出平表。
    pub fn mailboxes(&self, account_id: &str) -> StoreResult<Vec<Mailbox>> {
        self.read(|db| {
            let mut stmt = db
                .prepare(
                    "SELECT id, COALESCE(parent_id, ''), name, COALESCE(role, ''), sort_order,
                            total_emails, unread_emails, total_threads, unread_threads,
                            my_rights, is_subscribed
                     FROM mailboxes
                     WHERE account_id = ?1
                     ORDER BY sort_order, name",
                )
                .map_err(StoreError::query)?;
            let mut rows = stmt.query([account_id]).map_err(StoreError::query)?;
            let mut out = Vec::new();
            while let Some(r) = rows.next().map_err(StoreError::query)? {
                let rights: String = r.get(9).map_err(StoreError::query)?;
                let subscribed: i64 = r.get(10).map_err(StoreError::query)?;
                out.push(Mailbox {
                    id: r.get(0).map_err(StoreError::query)?,
                    parent_id: r.get(1).map_err(StoreError::query)?,
                    name: r.get(2).map_err(StoreError::query)?,
                    role: r.get(3).map_err(StoreError::query)?,
                    kind: String::new(),
                    sort_order: r.get(4).map_err(StoreError::query)?,
                    total_emails: r.get(5).map_err(StoreError::query)?,
                    unread_emails: r.get(6).map_err(StoreError::query)?,
                    total_threads: r.get(7).map_err(StoreError::query)?,
                    unread_threads: r.get(8).map_err(StoreError::query)?,
                    my_rights: serde_json::from_str(&rights).map_err(StoreError::Decode)?,
                    is_subscribed: subscribed != 0,
                });
            }
            assign_kinds(&mut out);
            Ok(out)
        })
    }
}

/// 为每个邮箱确定类别。
///
/// 按名称推断出的类别只在该类别尚无服务器声明的邮箱时生效: 服务器已经把
/// "Deleted Items" 标为 trash 时, 另一个叫 "Trash" 的自建文件夹不应再被当成
/// 回收站, 否则删除操作可能把邮件移进错误的那个。
fn assign_kinds(boxes: &mut [Mailbox]) {
    let declared: HashSet<String> = boxes
        .iter()
        .filter(|b| !b.role.is_empty())
        .map(|b| to_lower(&b.role))
        .collect();

    let mut claimed = HashSet::new();
    for b in boxes.iter_mut() {
        if !b.role.is_empty() {
            b.kind = to_lower(&b.role);
            continue;
        }
        let kind = infer_mailbox_kind("", &b.name);
        // 同一类别只认第一个按名称推断出的邮箱, 理由同上。
        if kind != KIND_CUSTOM && !declared.contains(&kind) && !claimed.contains(&kind) {
            claimed.insert(kind.clone());
            b.kind = kind;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{Mailbox, assign_kinds, upsert_mailboxes};
    use crate::store::{
        StoreError,
        mailbox_kind::{KIND_CUSTOM, KIND_JUNK, KIND_TRASH},
        testing,
    };

    fn named(id: &str, name: &str, role: &str) -> Mailbox {
        Mailbox {
            id: id.into(),
            name: name.into(),
            role: role.into(),
            ..Mailbox::default()
        }
    }

    /// 服务器已声明某类别时, 同名推断不得再生效, 否则删除可能移进错误的回收站。
    #[test]
    fn assign_kinds_declared_role_wins() {
        let mut boxes = vec![
            named("1", "Deleted Items", "trash"),
            named("2", "Trash", ""),
            named("3", "Spam", ""),
            named("4", "Junk", ""),
        ];
        assign_kinds(&mut boxes);
        let want = [KIND_TRASH, KIND_CUSTOM, KIND_JUNK, KIND_CUSTOM];
        for (b, w) in boxes.iter().zip(want) {
            assert_eq!(b.kind, w, "mailbox {} ({})", b.id, b.name);
        }
    }

    /// 顶层邮箱的 parentId 必须落 NULL, 否则空串会被当作真实父节点参与建树。
    #[test]
    fn top_level_mailbox_parent_is_null() {
        let (s, _dir) = testing::open();
        let mut inbox = named("mb1", "Inbox", "inbox");
        inbox.my_rights = Some(BTreeMap::from([("mayRead".to_owned(), true)]));
        let mut sub = named("mb2", "Sub", "");
        sub.parent_id = "mb1".into();
        sub.my_rights = Some(BTreeMap::new());
        s.write(|tx| upsert_mailboxes(tx, "c", &[inbox, sub]))
            .unwrap();

        let nulls: i64 = s
            .read(|db| {
                db.query_row(
                    "SELECT COUNT(*) FROM mailboxes WHERE account_id='c' AND parent_id IS NULL",
                    [],
                    |r| r.get(0),
                )
                .map_err(StoreError::query)
            })
            .unwrap();
        assert_eq!(nulls, 1);
        assert_eq!(s.mailboxes("c").unwrap().len(), 2);
    }
}
