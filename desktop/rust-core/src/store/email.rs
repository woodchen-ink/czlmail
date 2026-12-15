//! 邮件元数据与正文的写入。

use std::collections::HashMap;

use jiff::Timestamp;
use rusqlite::{Transaction, params};
use serde::{Deserialize, Serialize};

use super::{
    Store, StoreError, StoreResult,
    query::Unsubscribe,
    sql_util::{collect_strings, count},
};

/// 邮件地址的存储形态, 与 JMAP 的 EmailAddress 同构。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub email: String,
}

/// 邮件的元数据行。正文不在此结构内: 列表视图只消费元数据,
/// 正文由 [`set_email_body`] 在用户真正打开某封信时单独落库。
#[derive(Debug, Clone, PartialEq)]
pub struct Email {
    pub id: String,
    pub blob_id: String,
    pub thread_id: String,
    pub subject: String,
    pub from: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub sent_at: Option<Timestamp>,
    pub received_at: Timestamp,
    pub size: i64,
    pub preview: String,
    pub has_attachment: bool,
    /// 邮件带 S/MIME 签名 (multipart/signed)。
    pub signed: bool,
    /// 附件文件名 (不含内嵌图片与签名部件); `None` 表示这次没取到结构, 保留库里原值。
    pub attachment_names: Option<Vec<String>>,
    pub message_id: String,
    pub in_reply_to: String,
    pub mailbox_ids: Vec<String>,
    pub keywords: Vec<String>,
}

impl Default for Email {
    fn default() -> Self {
        Self {
            id: String::new(),
            blob_id: String::new(),
            thread_id: String::new(),
            subject: String::new(),
            from: Vec::new(),
            to: Vec::new(),
            cc: Vec::new(),
            bcc: Vec::new(),
            reply_to: Vec::new(),
            sent_at: None,
            received_at: Timestamp::UNIX_EPOCH,
            size: 0,
            preview: String::new(),
            has_attachment: false,
            signed: false,
            attachment_names: None,
            message_id: String::new(),
            in_reply_to: String::new(),
            mailbox_ids: Vec::new(),
            keywords: Vec::new(),
        }
    }
}

/// 批量写入邮件元数据, 以及它们与邮箱、关键字的关联。
///
/// 刻意不触碰 body_text / body_html / body_fetched_at: 一封邮件的元数据会因为
/// 标记已读、移动邮箱等操作被反复更新, 而正文是不变的。若在元数据同步时一并写入
/// 这三列, 已缓存的正文会被空值覆盖, 用户每次收到一个标志位变更都要重新下载全文。
pub fn upsert_emails(tx: &Transaction<'_>, account_id: &str, emails: &[Email]) -> StoreResult<()> {
    if emails.is_empty() {
        return Ok(());
    }
    let mut upsert = tx
        .prepare(
            "INSERT INTO emails (
                account_id, id, blob_id, thread_id, subject,
                from_json, to_json, cc_json, bcc_json, reply_to_json,
                sent_at, received_at, size, preview, has_attachment,
                message_id, in_reply_to, signed, attachment_names
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
            ON CONFLICT (account_id, id) DO UPDATE SET
                blob_id        = excluded.blob_id,
                thread_id      = excluded.thread_id,
                subject        = excluded.subject,
                from_json      = excluded.from_json,
                to_json        = excluded.to_json,
                cc_json        = excluded.cc_json,
                bcc_json       = excluded.bcc_json,
                reply_to_json  = excluded.reply_to_json,
                sent_at        = excluded.sent_at,
                received_at    = excluded.received_at,
                size           = excluded.size,
                preview        = excluded.preview,
                has_attachment = excluded.has_attachment,
                message_id     = excluded.message_id,
                in_reply_to    = excluded.in_reply_to,
                signed         = excluded.signed,
                attachment_names = COALESCE(excluded.attachment_names, emails.attachment_names)",
        )
        .map_err(StoreError::query)?;

    for e in emails {
        let [from, to, cc, bcc, reply_to] = encode_address_lists(e)?;
        upsert
            .execute(params![
                account_id,
                e.id,
                e.blob_id,
                e.thread_id,
                e.subject,
                from,
                to,
                cc,
                bcc,
                reply_to,
                e.sent_at.map(Timestamp::as_second),
                e.received_at.as_second(),
                e.size,
                e.preview,
                e.has_attachment,
                e.message_id,
                e.in_reply_to,
                e.signed,
                encode_names(e.attachment_names.as_deref())?,
            ])
            .map_err(StoreError::query)?;

        // 邮箱归属与关键字都是集合语义: 服务端每次给的是全量, 不是增量。
        // 先删后插, 否则取消标记星标、移出某邮箱这类操作在本地永远不会消失。
        replace_email_mailboxes(tx, account_id, &e.id, &e.mailbox_ids)?;
        replace_email_keywords(tx, account_id, &e.id, &e.keywords)?;
    }
    Ok(())
}

fn replace_email_mailboxes(
    tx: &Transaction<'_>,
    account_id: &str,
    email_id: &str,
    mailbox_ids: &[String],
) -> StoreResult<()> {
    tx.execute(
        "DELETE FROM email_mailboxes WHERE account_id = ?1 AND email_id = ?2",
        params![account_id, email_id],
    )
    .map_err(StoreError::query)?;
    for mid in mailbox_ids {
        tx.execute(
            "INSERT INTO email_mailboxes (account_id, email_id, mailbox_id) VALUES (?1, ?2, ?3)",
            params![account_id, email_id, mid],
        )
        .map_err(StoreError::query)?;
    }
    Ok(())
}

fn replace_email_keywords(
    tx: &Transaction<'_>,
    account_id: &str,
    email_id: &str,
    keywords: &[String],
) -> StoreResult<()> {
    tx.execute(
        "DELETE FROM email_keywords WHERE account_id = ?1 AND email_id = ?2",
        params![account_id, email_id],
    )
    .map_err(StoreError::query)?;
    for kw in keywords {
        tx.execute(
            "INSERT INTO email_keywords (account_id, email_id, keyword) VALUES (?1, ?2, ?3)",
            params![account_id, email_id, kw],
        )
        .map_err(StoreError::query)?;
    }
    Ok(())
}

/// 清除邮件及其全部关联行。
pub fn delete_emails(tx: &Transaction<'_>, account_id: &str, ids: &[String]) -> StoreResult<()> {
    for id in ids {
        for sql in [
            "DELETE FROM email_keywords  WHERE account_id = ?1 AND email_id = ?2",
            "DELETE FROM email_mailboxes WHERE account_id = ?1 AND email_id = ?2",
            "DELETE FROM emails          WHERE account_id = ?1 AND id = ?2",
        ] {
            tx.execute(sql, params![account_id, id])
                .map_err(StoreError::query)?;
        }
    }
    Ok(())
}

/// 邮件附件的元数据。内容本身留在服务器上, 按 blob_id 按需下载。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Attachment {
    pub blob_id: String,
    pub part_id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub size: i64,
    /// 非空的是内嵌在 HTML 正文里的图片(cid: 引用), 界面上不单独列出。
    pub cid: String,
    pub inline: bool,
}

/// 写入按需拉取到的正文。body_fetched_at 非空即表示正文已缓存。
pub fn set_email_body(
    tx: &Transaction<'_>,
    account_id: &str,
    email_id: &str,
    text: &str,
    html: &str,
    structure: &str,
) -> StoreResult<()> {
    set_email_content(tx, account_id, email_id, text, html, structure, &[])
}

/// 写入正文与附件清单。
pub fn set_email_content(
    tx: &Transaction<'_>,
    account_id: &str,
    email_id: &str,
    text: &str,
    html: &str,
    structure: &str,
    attachments: &[Attachment],
) -> StoreResult<()> {
    let raw = serde_json::to_string(attachments).map_err(StoreError::Encode)?;
    tx.execute(
        "UPDATE emails
         SET body_text = ?1, body_html = ?2, body_structure = ?3, attachments_json = ?4, body_fetched_at = ?5
         WHERE account_id = ?6 AND id = ?7",
        params![
            text,
            html,
            structure,
            raw,
            Timestamp::now().as_second(),
            account_id,
            email_id
        ],
    )
    .map_err(StoreError::query)?;
    Ok(())
}

/// 写入退订信息。`u` 为空值时存空串, 表示已检查过、没有退订头。
pub fn set_email_unsubscribe(
    tx: &Transaction<'_>,
    account_id: &str,
    email_id: &str,
    u: &Unsubscribe,
) -> StoreResult<()> {
    let raw = if *u == Unsubscribe::default() {
        String::new()
    } else {
        serde_json::to_string(u).map_err(StoreError::Encode)?
    };
    tx.execute(
        "UPDATE emails SET list_unsubscribe = ?1 WHERE account_id = ?2 AND id = ?3",
        params![raw, account_id, email_id],
    )
    .map_err(StoreError::query)?;
    Ok(())
}

/// 按 from/to/cc/bcc/replyTo 的固定顺序序列化地址列表。
fn encode_address_lists(e: &Email) -> StoreResult<[String; 5]> {
    // 与 Go json.Marshal 逐字节相同 (`<` `>` `&` 写成 \u 转义): 发件人筛选直接对这几列做 LIKE,
    // 两个版本写的行要能被同一个条件匹配。
    let encode = |list: &[Address]| crate::gojson::to_string(list).map_err(StoreError::Encode);
    Ok([
        encode(&e.from)?,
        encode(&e.to)?,
        encode(&e.cc)?,
        encode(&e.bcc)?,
        encode(&e.reply_to)?,
    ])
}

/// 把附件名编码成 JSON; `None` 写 NULL, 让 upsert 保留库里原值。
fn encode_names(names: Option<&[String]>) -> StoreResult<Option<String>> {
    names
        .map(|n| serde_json::to_string(n).map_err(StoreError::Encode))
        .transpose()
}

impl Store {
    /// 列出带附件、但还没有附件名的邮件 (升级前缓存的), 最多 limit 封。
    pub fn emails_missing_attachment_names(
        &self,
        account_id: &str,
        limit: usize,
    ) -> StoreResult<Vec<String>> {
        self.read(|db| {
            collect_strings(
                db,
                "SELECT id FROM emails
                 WHERE account_id = ?1 AND has_attachment = 1 AND attachment_names IS NULL
                 ORDER BY received_at DESC
                 LIMIT ?2",
                params![account_id, count(limit)],
            )
        })
    }

    /// 写入附件名。names 里没有的 id 写空数组: 服务器上已经没有这封,
    /// 不写的话下一轮还会再查它。
    pub fn set_attachment_names(
        &self,
        account_id: &str,
        ids: &[String],
        names: &HashMap<String, Vec<String>>,
    ) -> StoreResult<()> {
        self.write(|tx| {
            let mut stmt = tx
                .prepare(
                    "UPDATE emails SET attachment_names = ?1 WHERE account_id = ?2 AND id = ?3",
                )
                .map_err(StoreError::query)?;
            for id in ids {
                let n = names.get(id).map_or(&[][..], Vec::as_slice);
                stmt.execute(params![encode_names(Some(n))?, account_id, id])
                    .map_err(StoreError::query)?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{Address, Email, set_email_body, upsert_emails};
    use crate::store::{
        StoreError,
        test_util::{at, mail},
        testing,
    };

    /// 元数据的重复同步不得清掉已缓存的正文 —— 标记已读这类操作会反复触发元数据更新。
    #[test]
    fn upsert_emails_preserves_body() {
        let (s, _dir) = testing::open();
        let mut msg = Email {
            thread_id: "t1".into(),
            subject: "hello".into(),
            blob_id: "b1".into(),
            from: vec![Address {
                name: "wood".into(),
                email: "user@example.net".into(),
            }],
            ..mail("e1", &["mb1"], at(0), &["$seen"])
        };
        s.write(|tx| {
            upsert_emails(tx, "c", std::slice::from_ref(&msg))?;
            set_email_body(tx, "c", "e1", "plain text", "<p>html</p>", "{}")
        })
        .unwrap();

        // 模拟一次只改标志位的元数据同步。
        msg.keywords = vec!["$seen".into(), "$flagged".into()];
        msg.subject = "hello (updated)".into();
        s.write(|tx| upsert_emails(tx, "c", std::slice::from_ref(&msg)))
            .unwrap();

        let (subject, text, html, fetched_at): (String, String, String, Option<i64>) = s
            .read(|db| {
                db.query_row(
                    "SELECT subject, COALESCE(body_text,''), COALESCE(body_html,''), body_fetched_at
                     FROM emails WHERE account_id = ?1 AND id = ?2",
                    ["c", "e1"],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .map_err(StoreError::query)
            })
            .unwrap();
        assert_eq!(
            subject, "hello (updated)",
            "subject should take the resynced value"
        );
        assert_eq!(text, "plain text", "body was clobbered by metadata resync");
        assert_eq!(html, "<p>html</p>", "body was clobbered by metadata resync");
        assert!(
            fetched_at.is_some(),
            "body_fetched_at was reset by metadata resync"
        );
    }

    /// 关键字与邮箱归属是集合语义, 取消标记后本地必须同步消失。
    #[test]
    fn upsert_emails_replaces_sets() {
        let (s, _dir) = testing::open();
        let mut msg = mail("e1", &["mb1", "mb2"], at(0), &["$seen", "$flagged"]);
        s.write(|tx| upsert_emails(tx, "c", std::slice::from_ref(&msg)))
            .unwrap();

        // 取消星标并移出 mb2。
        msg.mailbox_ids = vec!["mb1".into()];
        msg.keywords = vec!["$seen".into()];
        s.write(|tx| upsert_emails(tx, "c", std::slice::from_ref(&msg)))
            .unwrap();

        let (kw, mb): (i64, i64) = s
            .read(|db| {
                db.query_row(
                    "SELECT (SELECT COUNT(*) FROM email_keywords  WHERE account_id='c' AND email_id='e1'),
                            (SELECT COUNT(*) FROM email_mailboxes WHERE account_id='c' AND email_id='e1')",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(StoreError::query)
            })
            .unwrap();
        assert_eq!(kw, 1, "stale keyword not removed");
        assert_eq!(mb, 1, "stale mailbox link not removed");
    }

    /// 附件名随元数据落库并出现在摘要里; 后续没带结构的更新 (None) 不能把它清掉。
    /// 没取过的 (NULL) 由补齐流程找出, 补齐时服务器没返回的写空数组, 不再被找出。
    #[test]
    fn attachment_names() {
        let (s, _dir) = testing::open();
        let attached = |id: &str, i: i64, names: Option<&[&str]>| Email {
            has_attachment: true,
            attachment_names: names.map(|n| n.iter().map(|s| (*s).to_owned()).collect()),
            ..mail(id, &["inbox"], at(i), &[])
        };
        s.write(|tx| {
            upsert_emails(
                tx,
                "acc",
                &[
                    attached("a", 0, Some(&["invoice.pdf", "photo.jpg"])),
                    attached("b", -60, None),
                    attached("c", -120, None),
                    Email {
                        subject: "Your verification code is 482913".into(),
                        ..mail("d", &["inbox"], at(-180), &[])
                    },
                ],
            )
        })
        .unwrap();
        // 标记已读之类的更新也走 upsert; 这里模拟一次不带结构树的写入。
        s.write(|tx| upsert_emails(tx, "acc", &[attached("a", 0, None)]))
            .unwrap();

        let list = s.emails_by_mailbox("acc", "inbox", 10, 0).unwrap();
        let a = list.iter().find(|e| e.id == "a").unwrap();
        assert_eq!(a.attachment_names.join(","), "invoice.pdf,photo.jpg");
        let d = list.iter().find(|e| e.id == "d").unwrap();
        assert_eq!(d.code, "482913", "d code");

        let missing = s.emails_missing_attachment_names("acc", 10).unwrap();
        assert_eq!(missing.join(","), "b,c");
        let names = HashMap::from([("b".to_owned(), vec!["report.xlsx".to_owned()])]);
        s.set_attachment_names("acc", &missing, &names).unwrap();
        let still = s.emails_missing_attachment_names("acc", 10).unwrap();
        assert!(still.is_empty(), "still missing {still:?}");
    }

    /// 地址列与 Go json.Marshal 逐字节相同: 发件人筛选对这几列做 LIKE, 两个版本写的行要一样。
    #[test]
    fn address_lists_encode_like_go() {
        let e = Email {
            from: vec![Address {
                name: "AT&T <billing>".into(),
                email: "a@b.c".into(),
            }],
            ..Email::default()
        };
        let [from, to, ..] = super::encode_address_lists(&e).unwrap();
        assert_eq!(
            from,
            r#"[{"name":"AT\u0026T \u003cbilling\u003e","email":"a@b.c"}]"#
        );
        assert_eq!(to, "[]");
    }
}
