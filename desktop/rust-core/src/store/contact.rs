//! 通讯录容器、联系人, 以及收件人补全的两个来源 (通讯录与最近往来)。

use std::collections::HashMap;

use rusqlite::{Transaction, params, params_from_iter, types::Value};
use serde::{Deserialize, Serialize};

use crate::gojson;
use crate::gostrings::to_lower;

use super::{
    SETTING_HIDDEN_RECIPIENTS, Store, StoreError, StoreResult, TRUSTED_SENDERS_BOOK,
    normalize_address,
    pim_objects::{MyRights, RawObject, decode_rights, encode_rights, raw_objects},
    sql_util::escape_like,
};

/// 通讯录容器。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressBook {
    pub account_id: String,
    pub id: String,
    pub name: String,
    pub description: String,
    pub sort_order: i64,
    pub is_subscribed: bool,
    pub is_default: bool,
    pub my_rights: MyRights,
}

/// 联系人落库的形态。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContactRow {
    pub id: String,
    pub address_book_ids: Vec<String>,
    pub uid: String,
    pub kind: String,
    pub display_name: String,
    pub sort_name: String,
    /// 按偏好排序。
    pub emails: Vec<ContactEmailRow>,
    pub phones: Vec<String>,
    pub organization: String,
    pub keywords: Vec<String>,
    pub has_photo: bool,
    pub raw: String,
    pub updated_at: i64,
}

/// 与 `is_in_address_book` 的 `$.email` 路径对应。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactEmailRow {
    #[serde(default)]
    pub email: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

/// 联系人列表的一行。数组字段读不出时为 `null`, 与 Go 的 nil 切片相同。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactSummary {
    pub account_id: String,
    pub id: String,
    pub address_book_ids: Option<Vec<String>>,
    pub display_name: String,
    pub organization: String,
    pub email: String,
    pub phone: String,
    pub kind: String,
    pub keywords: Option<Vec<String>>,
    pub has_photo: bool,
    /// 排序键 (小写), 列表按它分组, 与 ORDER BY sort_name 一致。
    pub sort_name: String,
}

/// 收件人补全的候选。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Recipient {
    pub name: String,
    pub email: String,
    /// 只来自最近往来 (不在通讯录、目录里): 界面上可以从候选中移除。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub recent: bool,
}

/// 用全量列表替换某账号的通讯录。
pub fn replace_address_books(
    tx: &Transaction<'_>,
    account_id: &str,
    list: &[AddressBook],
) -> StoreResult<()> {
    tx.execute(
        "DELETE FROM address_books WHERE account_id = ?",
        params![account_id],
    )
    .map_err(StoreError::query)?;
    let mut stmt = tx
        .prepare(
            "INSERT INTO address_books (account_id, id, name, description, sort_order, is_subscribed, is_default, my_rights)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .map_err(StoreError::query)?;
    for b in list {
        stmt.execute(params![
            account_id,
            b.id,
            b.name,
            b.description,
            b.sort_order,
            i64::from(b.is_subscribed),
            i64::from(b.is_default),
            encode_rights(&b.my_rights)?,
        ])
        .map_err(StoreError::query)?;
    }
    Ok(())
}

/// 写入联系人。
pub fn upsert_contacts(
    tx: &Transaction<'_>,
    account_id: &str,
    list: &[ContactRow],
) -> StoreResult<()> {
    if list.is_empty() {
        return Ok(());
    }
    let mut stmt = tx
        .prepare(
            "INSERT INTO contacts (account_id, id, address_book_ids, uid, kind, display_name, sort_name,
                                   emails_json, phones_json, organization, raw_json, updated_at, search_text,
                                   keywords_json, has_photo)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (account_id, id) DO UPDATE SET
                address_book_ids = excluded.address_book_ids, uid = excluded.uid, kind = excluded.kind,
                display_name = excluded.display_name, sort_name = excluded.sort_name,
                emails_json = excluded.emails_json, phones_json = excluded.phones_json,
                organization = excluded.organization, raw_json = excluded.raw_json,
                updated_at = excluded.updated_at, search_text = excluded.search_text,
                keywords_json = excluded.keywords_json, has_photo = excluded.has_photo",
        )
        .map_err(StoreError::query)?;
    for c in list {
        // 与 Go json.Marshal 逐字节相同, 两个版本写的行对同一个 LIKE 条件结果一致。
        let books = gojson::to_string(&c.address_book_ids).map_err(StoreError::Encode)?;
        let emails = gojson::to_string(&c.emails).map_err(StoreError::Encode)?;
        let phones = gojson::to_string(&c.phones).map_err(StoreError::Encode)?;
        let keywords = gojson::to_string(&c.keywords).map_err(StoreError::Encode)?;

        stmt.execute(params![
            account_id,
            c.id,
            books,
            c.uid,
            c.kind,
            c.display_name,
            c.sort_name,
            emails,
            phones,
            c.organization,
            c.raw,
            c.updated_at,
            search_text(c),
            keywords,
            i64::from(c.has_photo),
        ])
        .map_err(StoreError::query)?;
    }
    Ok(())
}

/// 联系人的检索文字 (小写): 显示名、组织、邮箱、电话与类别。
fn search_text(c: &ContactRow) -> String {
    let parts: Vec<&str> = [c.display_name.as_str(), c.organization.as_str()]
        .into_iter()
        .chain(c.emails.iter().map(|e| e.email.as_str()))
        .chain(c.phones.iter().map(String::as_str))
        .chain(c.keywords.iter().map(String::as_str))
        .collect();
    to_lower(&parts.join(" "))
}

/// [`Store::recompute_contact_names`] 里一行要改成的样子。
struct Renamed {
    account_id: String,
    id: String,
    display_name: String,
    sort_name: String,
    search_text: String,
}

impl Store {
    /// 列出全部账号的通讯录。
    pub fn address_books(&self) -> StoreResult<Vec<AddressBook>> {
        self.read(|db| {
            let mut stmt = db
                .prepare(
                    "SELECT b.account_id, b.id, b.name, b.description, b.sort_order, b.is_subscribed, b.is_default, b.my_rights
                     FROM address_books b
                     LEFT JOIN accounts a ON a.id = b.account_id
                     ORDER BY COALESCE(a.is_personal, 0) DESC, b.account_id, b.is_default DESC, b.sort_order, b.name",
                )
                .map_err(StoreError::query)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(AddressBook {
                        account_id: row.get(0)?,
                        id: row.get(1)?,
                        name: row.get(2)?,
                        description: row.get(3)?,
                        sort_order: row.get(4)?,
                        is_subscribed: row.get::<_, i64>(5)? != 0,
                        is_default: row.get::<_, i64>(6)? != 0,
                        my_rights: decode_rights(&row.get::<_, String>(7)?),
                    })
                })
                .map_err(StoreError::query)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::query)
        })
    }

    /// 列出联系人。`account_id` / `book_id` 为空表示不按其过滤; `query` 为空表示不检索。
    pub fn contacts(
        &self,
        account_id: &str,
        book_id: &str,
        query: &str,
        limit: i64,
    ) -> StoreResult<Vec<ContactSummary>> {
        let mut sql = String::from(
            "SELECT account_id, id, address_book_ids, display_name, organization, emails_json, phones_json,
                    kind, keywords_json, has_photo, sort_name
             FROM contacts c WHERE 1 = 1",
        );
        let mut args = Vec::new();
        if !account_id.is_empty() {
            sql.push_str(" AND account_id = ?");
            args.push(Value::Text(account_id.to_owned()));
        }
        if !book_id.is_empty() {
            sql.push_str(
                " AND EXISTS (SELECT 1 FROM json_each(c.address_book_ids) WHERE value = ?)",
            );
            args.push(Value::Text(book_id.to_owned()));
        }
        let q = query.trim();
        if !q.is_empty() {
            sql.push_str(r" AND search_text LIKE ? ESCAPE '\'");
            args.push(Value::Text(format!("%{}%", escape_like(&to_lower(q)))));
        }
        sql.push_str(" ORDER BY sort_name LIMIT ?");
        args.push(Value::Integer(limit));

        self.read(|db| {
            let mut stmt = db.prepare(&sql).map_err(StoreError::query)?;
            let rows = stmt
                .query_map(params_from_iter(args), contact_summary)
                .map_err(StoreError::query)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::query)
        })
    }

    /// 有这个邮箱地址的联系人 (卡片的任一邮箱相同, 不分大小写, 不做子串匹配)。
    ///
    /// 只在信任发件人通讯录里的卡片不算: 那是放行远程图片时自动记下的地址, 不是联系人;
    /// 邮件里点开地址问「这个人在不在通讯录」时, 不该把它当成已有的联系人去编辑。
    pub fn contacts_with_email(&self, address: &str) -> StoreResult<Vec<ContactSummary>> {
        let addr = normalize_address(address);
        if addr.is_empty() {
            return Ok(Vec::new());
        }
        self.read(|db| {
            let mut stmt = db
                .prepare(
                    "SELECT account_id, id, address_book_ids, display_name, organization, emails_json, phones_json,
                            kind, keywords_json, has_photo, sort_name
                     FROM contacts c
                     WHERE EXISTS (SELECT 1 FROM json_each(c.emails_json) e
                                   WHERE LOWER(TRIM(json_extract(e.value, '$.email'))) = ?1)
                       AND (json_array_length(c.address_book_ids) = 0 OR EXISTS (
                             SELECT 1 FROM json_each(c.address_book_ids) j
                             LEFT JOIN address_books b ON b.account_id = c.account_id AND b.id = j.value
                             WHERE b.name IS NULL OR b.name != ?2))
                     ORDER BY sort_name",
                )
                .map_err(StoreError::query)?;
            let rows = stmt
                .query_map(params![addr, TRUSTED_SENDERS_BOOK], contact_summary)
                .map_err(StoreError::query)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::query)
        })
    }

    /// id → uid (只含存在的联系人)。
    pub fn contact_uids(&self, account_id: &str) -> StoreResult<HashMap<String, String>> {
        self.read(|db| {
            let mut stmt = db
                .prepare("SELECT id, uid FROM contacts WHERE account_id = ?")
                .map_err(StoreError::query)?;
            let rows = stmt
                .query_map(params![account_id], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(StoreError::query)?;
            rows.collect::<Result<_, _>>().map_err(StoreError::query)
        })
    }

    /// 读单个联系人原文, 没有时返回 [`StoreError::NotFound`]。
    pub fn contact(&self, account_id: &str, id: &str) -> StoreResult<String> {
        self.read(|db| {
            db.query_row(
                "SELECT raw_json FROM contacts WHERE account_id = ? AND id = ?",
                params![account_id, id],
                |row| row.get(0),
            )
            .map_err(StoreError::query)
        })
    }

    /// 按 `row_from` (原文 → 落库形态) 重算全部联系人的显示名与排序键, 检索文字跟着更新; 返回有变化的账号 (已排序)。
    ///
    /// 只改这三列, 且只改算出来不一样的行。读与写在同一个写事务里, 原文逐行读、不整批留在内存 (原文带照片):
    /// 同步写入的行排在它前面或后面, 不会被这里用旧原文盖掉。
    pub fn recompute_contact_names(
        &self,
        row_from: impl Fn(&str) -> Option<ContactRow>,
    ) -> StoreResult<Vec<String>> {
        self.write(|tx| {
            let mut renamed = Vec::new();
            {
                let mut stmt = tx
                    .prepare(
                        "SELECT account_id, id, raw_json, display_name, sort_name FROM contacts",
                    )
                    .map_err(StoreError::query)?;
                let mut rows = stmt.query([]).map_err(StoreError::query)?;
                while let Some(row) = rows.next().map_err(StoreError::query)? {
                    let raw: String = row.get(2).map_err(StoreError::query)?;
                    let Some(c) = row_from(&raw) else {
                        continue;
                    };
                    let display: Option<String> = row.get(3).map_err(StoreError::query)?;
                    let sort: Option<String> = row.get(4).map_err(StoreError::query)?;
                    if display.as_deref() == Some(c.display_name.as_str())
                        && sort.as_deref() == Some(c.sort_name.as_str())
                    {
                        continue;
                    }
                    renamed.push(Renamed {
                        account_id: row.get(0).map_err(StoreError::query)?,
                        id: row.get(1).map_err(StoreError::query)?,
                        search_text: search_text(&c),
                        display_name: c.display_name,
                        sort_name: c.sort_name,
                    });
                }
            }
            let mut stmt = tx
                .prepare(
                    "UPDATE contacts SET display_name = ?, sort_name = ?, search_text = ?
                     WHERE account_id = ? AND id = ?",
                )
                .map_err(StoreError::query)?;
            for r in &renamed {
                stmt.execute(params![
                    r.display_name,
                    r.sort_name,
                    r.search_text,
                    r.account_id,
                    r.id
                ])
                .map_err(StoreError::query)?;
            }
            let mut accounts: Vec<String> = renamed.into_iter().map(|r| r.account_id).collect();
            accounts.sort();
            accounts.dedup();
            Ok(accounts)
        })
    }

    /// 全部联系人的原文 (含群组卡片)。
    pub fn all_contact_objects(&self) -> StoreResult<Vec<RawObject>> {
        self.read(|db| raw_objects(db, "SELECT account_id, id, raw_json FROM contacts", []))
    }

    /// 在最近的往来邮件里找地址 (发件人、收件人、抄送), 按出现次数排序。
    /// 通讯录只收了少数人, 平时写信的对象大多只存在于往来记录里。
    ///
    /// 同一地址在不同邮件里常带着不同的显示名 (对方手机里的 "Novi kontakt [a@b]"、"姓 名" / "名 姓"、昵称)。
    /// 取出现次数最多的那个, 一样多时取最近的; 含 "@" 的显示名 (多半是把地址又抄了一遍) 排在最后。
    /// 以前用 MAX(name), 结果是字母序最靠后的那个, 一封邮件里的怪名字就能盖过几十封里的真名。
    ///
    /// 用户从候选中移除过的地址 ([`Store::hide_recipient`]) 不再列出, 直到它又出现在更新的邮件里。
    pub fn search_correspondents(&self, query: &str, limit: i64) -> StoreResult<Vec<Recipient>> {
        let q = to_lower(query.trim());
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let hidden = self.hidden_recipients();
        let like = format!("%{}%", escape_like(&q));
        let prefix = format!("{}%", escape_like(&q));
        let fetch = limit.saturating_add(i64::try_from(hidden.len()).unwrap_or(i64::MAX));
        self.read(|db| {
            let mut stmt = db
                .prepare(
                    r"WITH recent AS (
                        SELECT from_json, to_json, cc_json, received_at FROM emails ORDER BY received_at DESC LIMIT 5000
                    ), addrs AS (
                        SELECT NULLIF(TRIM(json_extract(a.value, '$.name')), '') AS name,
                            LOWER(json_extract(a.value, '$.email')) AS email, r.received_at AS at
                        FROM recent r, json_each(r.from_json) a
                        UNION ALL
                        SELECT NULLIF(TRIM(json_extract(a.value, '$.name')), ''), LOWER(json_extract(a.value, '$.email')), r.received_at
                        FROM recent r, json_each(r.to_json) a
                        UNION ALL
                        SELECT NULLIF(TRIM(json_extract(a.value, '$.name')), ''), LOWER(json_extract(a.value, '$.email')), r.received_at
                        FROM recent r, json_each(r.cc_json) a
                    ), hits AS (
                        SELECT email, COUNT(*) AS n, MAX(at) AS last
                        FROM addrs
                        WHERE email IN (
                            SELECT email FROM addrs
                            WHERE email LIKE ?1 ESCAPE '\' OR LOWER(COALESCE(name, '')) LIKE ?1 ESCAPE '\'
                        )
                        GROUP BY email
                    ), names AS (
                        SELECT email, name, ROW_NUMBER() OVER (
                            PARTITION BY email ORDER BY INSTR(name, '@') > 0, COUNT(*) DESC, MAX(at) DESC
                        ) AS rank
                        FROM addrs
                        WHERE name IS NOT NULL AND LOWER(name) <> email AND email IN (SELECT email FROM hits)
                        GROUP BY email, name
                    )
                    SELECT COALESCE(names.name, ''), hits.email, hits.last
                    FROM hits LEFT JOIN names ON names.email = hits.email AND names.rank = 1
                    ORDER BY CASE WHEN hits.email LIKE ?2 ESCAPE '\' THEN 0 ELSE 1 END, hits.n DESC
                    LIMIT ?3",
                )
                .map_err(StoreError::query)?;
            let rows = stmt
                .query_map(params![like, prefix, fetch], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                    ))
                })
                .map_err(StoreError::query)?;
            let mut out = Vec::new();
            for row in rows {
                let (name, email, last) = row.map_err(StoreError::query)?;
                let Some(email) = email.filter(|e| e.contains('@')) else {
                    continue;
                };
                if hidden
                    .get(&email)
                    .is_some_and(|at| *at >= last.unwrap_or(0))
                {
                    continue;
                }
                out.push(Recipient {
                    name,
                    email,
                    recent: true,
                });
                if i64::try_from(out.len()).unwrap_or(i64::MAX) >= limit {
                    break;
                }
            }
            Ok(out)
        })
    }

    /// 从收件人候选中移除一个只来自往来记录的地址 (写错的地址、不再用的旧地址)。
    /// 只记下地址和移除时间, 不动邮件; 以后的邮件里再出现这个地址时它会回到候选中。
    pub fn hide_recipient(&self, email: &str) -> StoreResult<()> {
        let email = to_lower(email.trim());
        if email.is_empty() {
            return Ok(());
        }
        let mut hidden = self.hidden_recipients();
        hidden.insert(email, jiff::Timestamp::now().as_second());
        let data = gojson::to_string(&hidden).unwrap_or_default();
        self.set_string_setting(SETTING_HIDDEN_RECIPIENTS, &data)
    }

    /// 地址 → 从候选中移除的时间 (Unix 秒)。没有设置或内容损坏时为空。
    fn hidden_recipients(&self) -> HashMap<String, i64> {
        self.string_setting(SETTING_HIDDEN_RECIPIENTS)
            .ok()
            .and_then(|raw| {
                serde_json::from_str::<Option<HashMap<String, i64>>>(&raw)
                    .ok()
                    .flatten()
            })
            .unwrap_or_default()
    }

    /// 在全部账号的联系人里按姓名或地址前缀/子串检索邮箱, 供收件人补全。
    pub fn search_recipients(&self, query: &str, limit: i64) -> StoreResult<Vec<Recipient>> {
        let q = to_lower(query.trim());
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let like = format!("%{}%", escape_like(&q));
        let prefix = format!("{}%", escape_like(&q));
        self.read(|db| {
            let mut stmt = db
                .prepare(
                    r"SELECT DISTINCT c.display_name, json_extract(e.value, '$.email') AS email
                    FROM contacts c, json_each(c.emails_json) e
                    WHERE LOWER(c.display_name) LIKE ?1 ESCAPE '\' OR LOWER(json_extract(e.value, '$.email')) LIKE ?1 ESCAPE '\'
                    ORDER BY
                        CASE WHEN LOWER(json_extract(e.value, '$.email')) LIKE ?2 ESCAPE '\' THEN 0
                             WHEN LOWER(c.display_name) LIKE ?2 ESCAPE '\' THEN 1 ELSE 2 END,
                        c.sort_name
                    LIMIT ?3",
                )
                .map_err(StoreError::query)?;
            let rows = stmt
                .query_map(params![like, prefix, limit], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })
                .map_err(StoreError::query)?;
            let mut out = Vec::new();
            for row in rows {
                let (name, email) = row.map_err(StoreError::query)?;
                match email {
                    Some(email) if !email.is_empty() => out.push(Recipient {
                        name,
                        email,
                        recent: false,
                    }),
                    _ => {}
                }
            }
            Ok(out)
        })
    }
}

/// 列表查询的一行 (列的先后见 [`Store::contacts`])。
fn contact_summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<ContactSummary> {
    let books: String = row.get(2)?;
    let emails: String = row.get(5)?;
    let phones: String = row.get(6)?;
    let keywords: String = row.get(8)?;
    Ok(ContactSummary {
        account_id: row.get(0)?,
        id: row.get(1)?,
        address_book_ids: serde_json::from_str(&books).ok().flatten(),
        display_name: row.get(3)?,
        organization: row.get(4)?,
        email: first_email(&emails),
        phone: first_phone(&phones),
        kind: row.get(7)?,
        keywords: serde_json::from_str(&keywords).ok().flatten(),
        has_photo: row.get::<_, i64>(9)? != 0,
        sort_name: row.get::<_, Option<String>>(10)?.unwrap_or_default(),
    })
}

fn first_email(emails_json: &str) -> String {
    serde_json::from_str::<Option<Vec<ContactEmailRow>>>(emails_json)
        .ok()
        .flatten()
        .and_then(|list| list.into_iter().next())
        .map(|e| e.email)
        .unwrap_or_default()
}

fn first_phone(phones_json: &str) -> String {
    serde_json::from_str::<Option<Vec<String>>>(phones_json)
        .ok()
        .flatten()
        .and_then(|list| list.into_iter().next())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use rusqlite::params;

    use super::{AddressBook, ContactEmailRow, ContactRow, replace_address_books, upsert_contacts};
    use crate::store::{StoreError, testing};

    fn contact(id: &str, name: &str, email: &str, book: &str) -> ContactRow {
        ContactRow {
            id: id.to_owned(),
            address_book_ids: vec![book.to_owned()],
            uid: format!("uid-{id}"),
            display_name: name.to_owned(),
            sort_name: name.to_owned(),
            emails: vec![ContactEmailRow {
                email: email.to_owned(),
                label: String::new(),
            }],
            phones: vec!["+420 123".to_owned()],
            raw: "{}".to_owned(),
            ..ContactRow::default()
        }
    }

    #[test]
    fn contacts_filter_and_search() {
        let (store, _dir) = testing::open();
        store
            .write(|tx| {
                replace_address_books(
                    tx,
                    "a",
                    &[AddressBook {
                        id: "b1".to_owned(),
                        name: "Main".to_owned(),
                        ..AddressBook::default()
                    }],
                )?;
                upsert_contacts(
                    tx,
                    "a",
                    &[
                        contact("c1", "Alice", "alice@example.com", "b1"),
                        contact("c2", "Bob", "bob@example.com", "b2"),
                    ],
                )
            })
            .unwrap();

        let all = store.contacts("", "", "", 100).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].email, "alice@example.com");
        assert_eq!(all[0].phone, "+420 123");
        assert_eq!(all[0].keywords, Some(Vec::new()));
        assert_eq!(store.contacts("a", "b2", "", 100).unwrap()[0].id, "c2");
        assert_eq!(store.contacts("", "", "ALICE@", 100).unwrap().len(), 1);
        assert_eq!(store.contacts("", "", "%", 100).unwrap().len(), 0);
        assert_eq!(store.contact_uids("a").unwrap()["c1"], "uid-c1");
        assert_eq!(store.contact("a", "c1").unwrap(), "{}");
        assert!(matches!(store.contact("a", "x"), Err(StoreError::NotFound)));

        let found = store.search_recipients("bo", 10).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].email, "bob@example.com");
        assert!(store.search_recipients("  ", 10).unwrap().is_empty());

        let json = serde_json::to_value(&all[0]).unwrap();
        assert_eq!(json["addressBookIds"][0], "b1");
        assert_eq!(json["hasPhoto"], false);
    }

    /// 重算显示名: 只动算出来不一样的行, 检索文字跟着换, 原文与别的列不碰。
    #[test]
    fn recompute_contact_names_updates_changed_rows_only() {
        let (store, _dir) = testing::open();
        store
            .write(|tx| {
                upsert_contacts(
                    tx,
                    "a",
                    &[contact("c1", "Nováková Jana", "jana@example.com", "b1")],
                )?;
                upsert_contacts(tx, "b", &[contact("c2", "Bob", "bob@example.com", "b1")])
            })
            .unwrap();
        let rename = |raw: &str| {
            assert_eq!(raw, "{}");
            Some(ContactRow {
                display_name: "Jana Nováková".to_owned(),
                sort_name: "jana nováková".to_owned(),
                emails: vec![ContactEmailRow {
                    email: "jana@example.com".to_owned(),
                    label: String::new(),
                }],
                ..ContactRow::default()
            })
        };
        // c2 也会被改名 (闭包不看原文), 所以两个账号都有变化。
        assert_eq!(store.recompute_contact_names(rename).unwrap(), ["a", "b"]);
        let got = store.contacts("a", "", "", 10).unwrap();
        assert_eq!(got[0].display_name, "Jana Nováková");
        assert_eq!(got[0].sort_name, "jana nováková");
        assert_eq!(got[0].email, "jana@example.com");
        assert_eq!(store.contacts("", "", "jana nov", 10).unwrap().len(), 2);
        assert_eq!(store.contact_uids("a").unwrap()["c1"], "uid-c1");
        // 再算一遍没有变化; 解析不了的行原样留着。
        assert!(store.recompute_contact_names(rename).unwrap().is_empty());
        assert!(store.recompute_contact_names(|_| None).unwrap().is_empty());
        assert_eq!(store.contacts("", "", "", 10).unwrap().len(), 2);
    }

    // 往来邮件与收件人补全都用 LIKE ... ESCAPE '\'; 转义符丢了时 SQLite 直接报错,
    // 通讯录点开联系人就是 "SQL logic error: ESCAPE expression must be a single character"。
    // (Go 的 TestCorrespondentQueries 中属于本模块的部分; 邮件由 SQL 直接写入。)
    #[test]
    fn correspondent_queries() {
        let (store, _dir) = testing::open();
        store
            .write(|tx| {
                for (id, from, at) in [
                    (
                        "m1",
                        r#"[{"name":"Zhang_Wei","email":"zhang_wei@example.com"}]"#,
                        1_700_000_002_i64,
                    ),
                    (
                        "m2",
                        r#"[{"name":"Li","email":"zhangxwei@example.com"}]"#,
                        1_700_000_001,
                    ),
                ] {
                    tx.execute(
                        "INSERT INTO emails (account_id, id, from_json, received_at) VALUES ('c', ?1, ?2, ?3)",
                        params![id, from, at],
                    )
                    .map_err(StoreError::query)?;
                }
                Ok(())
            })
            .unwrap();

        let got = store.search_correspondents("zhang_", 10).unwrap();
        // 下划线按字面匹配, 不能把 zhangxwei 也算进来。
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].email, "zhang_wei@example.com");
        assert_eq!(got[0].name, "Zhang_Wei");
    }

    /// 显示名取出现最多的 (一样多取最近的), 不取字母序最大的; 移除的地址在出现新邮件前不再列出。
    #[test]
    fn correspondent_name_and_hidden() {
        let (store, _dir) = testing::open();
        let insert = |id: &str, to: &str, at: i64| {
            store
                .write(|tx| {
                    tx.execute(
                        "INSERT INTO emails (account_id, id, to_json, received_at) VALUES ('c', ?1, ?2, ?3)",
                        params![id, to, at],
                    )
                    .map_err(StoreError::query)?;
                    Ok(())
                })
                .unwrap();
        };
        let erika = |name: &str| format!(r#"[{{"name":"{name}","email":"Erika@Example.com"}}]"#);
        insert("m1", &erika("Erika K"), 100);
        insert("m2", &erika("Erika K"), 101);
        insert("m3", &erika("Novi kontakt [erika@example.com]"), 102);
        insert("m4", &erika("Novi kontakt [erika@example.com]"), 103);
        insert("m5", &erika("Novi kontakt [erika@example.com]"), 104);
        insert("m6", &erika("Kubeckova Erika"), 105);
        insert(
            "m7",
            r#"[{"name":"","email":"erika.typo@example.com"}]"#,
            106,
        );

        let got = store.search_correspondents("erik", 10).unwrap();
        let pairs: Vec<(&str, &str)> = got
            .iter()
            .map(|r| (r.name.as_str(), r.email.as_str()))
            .collect();
        // 含 "@" 的名字即使次数最多也排在后面; "Erika K" 与 "Kubeckova Erika" 之间比次数。
        assert_eq!(
            pairs,
            [
                ("Erika K", "erika@example.com"),
                ("", "erika.typo@example.com")
            ]
        );
        assert!(got.iter().all(|r| r.recent));

        store.hide_recipient(" Erika.Typo@example.com ").unwrap();
        let got = store.search_correspondents("erik", 10).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].email, "erika@example.com");

        // 之后又有邮件用到这个地址, 它回到候选中。
        let later = jiff::Timestamp::now().as_second() + 60;
        insert(
            "m8",
            r#"[{"name":"","email":"erika.typo@example.com"}]"#,
            later,
        );
        let got = store.search_correspondents("typo", 10).unwrap();
        assert_eq!(got.len(), 1);
    }

    /// 邮件里点开地址时按邮箱找联系人: 任一邮箱完全相同才算 (不是子串), 不分大小写,
    /// 只在信任发件人通讯录里的卡片不算联系人 (Go `TestContactsWithEmail`)。
    #[test]
    fn contacts_with_email() {
        let (s, _dir) = testing::open();
        let row = |id: &str, book: &str, name: &str, sort: &str, emails: &[&str]| ContactRow {
            id: id.to_owned(),
            address_book_ids: vec![book.to_owned()],
            display_name: name.to_owned(),
            sort_name: sort.to_owned(),
            emails: emails
                .iter()
                .map(|e| ContactEmailRow {
                    email: (*e).to_owned(),
                    label: String::new(),
                })
                .collect(),
            raw: "{}".to_owned(),
            ..ContactRow::default()
        };
        s.write(|tx| {
            replace_address_books(
                tx,
                "a",
                &[
                    AddressBook {
                        id: "b1".to_owned(),
                        name: "Personal".to_owned(),
                        is_default: true,
                        ..AddressBook::default()
                    },
                    AddressBook {
                        id: "bt".to_owned(),
                        name: crate::store::TRUSTED_SENDERS_BOOK.to_owned(),
                        ..AddressBook::default()
                    },
                ],
            )?;
            upsert_contacts(
                tx,
                "a",
                &[
                    row(
                        "c1",
                        "b1",
                        "Jan Novák",
                        "novak",
                        &["jan@firma.cz", "Jan.Novak@Example.com"],
                    ),
                    row("c2", "b1", "Robert", "robert", &["rob.novak@example.com"]),
                    row("t1", "bt", "", "", &["jan.novak@example.com"]),
                ],
            )
        })
        .unwrap();

        let got = s.contacts_with_email(" JAN.NOVAK@example.com ").unwrap();
        let ids: Vec<&str> = got.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["c1"], "second address, trusted card skipped");
        assert!(
            s.contacts_with_email("novak@example.com")
                .unwrap()
                .is_empty(),
            "substring matched"
        );
        assert!(
            s.contacts_with_email("").unwrap().is_empty(),
            "empty address matched"
        );
    }
}
