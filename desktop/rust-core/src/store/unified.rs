//! 跨账号、跨文件夹的列表: 统一视图、筛选文件夹、待办里的旗标邮件。

use std::collections::HashMap;

use jiff::Timestamp;
use rusqlite::{params_from_iter, types::Value};
use serde::Serialize;

use super::{
    Store, StoreError, StoreResult,
    query::{EmailSummary, paged_list_sql, query_summaries},
    search::fts_column_match,
    sql_util::{count, escape_like, int, placeholders, text},
};

/// 指定某个账号的一个文件夹。
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct MailboxRef {
    pub account_id: String,
    pub mailbox_id: String,
}

/// 筛选文件夹的条件, 各条件同时满足; 零值不筛选。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmailFilter {
    /// 只列未读。
    pub unread: bool,
    /// 待办旗标: "flagged" 待办 (`$flagged`), "completed" 已完成 (`$completed` 且没有 `$flagged`), 空串不限。
    pub flag: String,
    /// 标签 (关键字), 有其中任意一个即可。
    pub keywords: Vec<String>,
    /// 只列有附件的。
    pub attachment: bool,
    /// 发件人 (名字或地址) 里要包含的文字, 不分大小写 (仅 ASCII 字母)。
    pub from: String,

    // 以下是搜索面板的条件 (筛选文件夹不用)。
    /// 只列已读; 与 unread 同时给时没有结果。
    pub read: bool,
    /// 收件人或抄送 (名字或地址) 里要包含的文字, 规则同 from。
    pub to: String,
    /// 主题里要包含的文字, 规则同 from。
    pub subject: String,
    /// 收件时间的下限 (含), `None` 不限。
    pub after: Option<Timestamp>,
    /// 收件时间的上限 (不含), `None` 不限。
    pub before: Option<Timestamp>,
    /// 邮件大小 (字节) 的下限 (含), 0 不限。
    pub min_size: i64,
    /// 邮件大小 (字节) 的上限 (不含), 0 不限。
    pub max_size: i64,
    /// 这些关键字一个都不能有 (界面上的「无标签」传入全部标签的关键字)。
    pub not_keywords: Vec<String>,
}

/// 一个账号里满足条件的邮件数与其中的未读数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct FilteredCount {
    pub total: i64,
    pub unread: i64,
}

/// "邮件 e 有关键字 kw"的条件; kw 只来自本模块的常量。
fn has_keyword_sql(kw: &str) -> String {
    format!(
        "EXISTS (SELECT 1 FROM email_keywords k
        WHERE k.account_id = e.account_id AND k.email_id = e.id AND k.keyword = '{kw}')"
    )
}

/// 在 boxes 里、满足 f 的邮件 (表别名 e) 的 WHERE 条件与参数。
pub(super) fn filter_where(boxes: &[MailboxRef], f: &EmailFilter) -> (String, Vec<Value>) {
    let conds = vec!["(m.account_id = ? AND m.mailbox_id = ?)"; boxes.len()].join(" OR ");
    let mut args = Vec::with_capacity(boxes.len() * 2);
    for b in boxes {
        args.push(text(&b.account_id));
        args.push(text(&b.mailbox_id));
    }
    let mut wheres = vec![format!(
        "EXISTS (SELECT 1 FROM email_mailboxes m
                  WHERE m.account_id = e.account_id AND m.email_id = e.id
                    AND ({conds}))"
    )];
    let (more, more_args) = filter_conds(f);
    wheres.extend(more);
    args.extend(more_args);
    (wheres.join("\n\t\t  AND "), args)
}

/// f 的各条件 (表别名 e), 不含在哪些文件夹里。
pub(super) fn filter_conds(f: &EmailFilter) -> (Vec<String>, Vec<Value>) {
    let mut wheres = Vec::new();
    let mut args = Vec::new();
    if f.unread {
        wheres.push(format!("NOT {}", has_keyword_sql("$seen")));
    }
    match f.flag.as_str() {
        "flagged" => wheres.push(has_keyword_sql("$flagged")),
        "completed" => {
            wheres.push(has_keyword_sql("$completed"));
            wheres.push(format!("NOT {}", has_keyword_sql("$flagged")));
        }
        _ => {}
    }
    if !f.keywords.is_empty() {
        wheres.push(format!(
            "EXISTS (SELECT 1 FROM email_keywords k
            WHERE k.account_id = e.account_id AND k.email_id = e.id
              AND k.keyword IN ({}))",
            placeholders(f.keywords.len(), ", ")
        ));
        args.extend(f.keywords.iter().map(|kw| text(kw)));
    }
    if f.attachment {
        wheres.push("e.has_attachment = 1".to_owned());
    }
    // 姓名、地址与主题: 三个字符起走全文索引, 不分大小写与变音符号 (「novak」找得到
    // 「Nováková」); 更短的 trigram 匹配不了, 做子串匹配。
    let mut contains = |value: &str, fts_columns: &str, columns: &[&str]| {
        if let Some(m) = fts_column_match(fts_columns, value) {
            wheres
                .push("e.rowid IN (SELECT rowid FROM emails_fts WHERE emails_fts MATCH ?)".into());
            args.push(text(&m));
            return;
        }
        let likes: Vec<String> = columns
            .iter()
            .map(|c| format!(r"e.{c} LIKE ? ESCAPE '\'"))
            .collect();
        wheres.push(format!("({})", likes.join(" OR ")));
        let pattern = format!("%{}%", escape_like(value));
        args.extend(columns.iter().map(|_| text(&pattern)));
    };
    let from = f.from.trim();
    if !from.is_empty() {
        contains(from, "from_json", &["from_json"]);
    }
    let to = f.to.trim();
    if !to.is_empty() {
        contains(to, "to_json cc_json", &["to_json", "cc_json"]);
    }
    let subject = f.subject.trim();
    if !subject.is_empty() {
        contains(subject, "subject", &["subject"]);
    }
    if f.read {
        wheres.push(has_keyword_sql("$seen"));
    }
    if let Some(after) = f.after {
        wheres.push("e.received_at >= ?".to_owned());
        args.push(int(after.as_second()));
    }
    if let Some(before) = f.before {
        wheres.push("e.received_at < ?".to_owned());
        args.push(int(before.as_second()));
    }
    if f.min_size > 0 {
        wheres.push("e.size >= ?".to_owned());
        args.push(int(f.min_size));
    }
    if f.max_size > 0 {
        wheres.push("e.size < ?".to_owned());
        args.push(int(f.max_size));
    }
    if !f.not_keywords.is_empty() {
        wheres.push(format!(
            "NOT EXISTS (SELECT 1 FROM email_keywords k
            WHERE k.account_id = e.account_id AND k.email_id = e.id
              AND k.keyword IN ({}))",
            placeholders(f.not_keywords.len(), ", ")
        ));
        args.extend(f.not_keywords.iter().map(|kw| text(kw)));
    }
    (wheres, args)
}

impl Store {
    /// 这些文件夹里带 `$flagged` 的邮件 (待办里的旗标邮件), 按收件时间倒序, 最多 limit 封。
    pub fn flagged_in_mailboxes(
        &self,
        boxes: &[MailboxRef],
        limit: usize,
    ) -> StoreResult<Vec<EmailSummary>> {
        if boxes.is_empty() {
            return Ok(Vec::new());
        }
        let conds = vec!["(m.account_id = ? AND m.mailbox_id = ?)"; boxes.len()].join(" OR ");
        let mut args = Vec::with_capacity(boxes.len() * 2 + 1);
        for b in boxes {
            args.push(text(&b.account_id));
            args.push(text(&b.mailbox_id));
        }
        args.push(count(limit));
        let sql = paged_list_sql(
            &format!(
                "FROM emails e
                 WHERE EXISTS (SELECT 1 FROM email_keywords k
                               WHERE k.account_id = e.account_id AND k.email_id = e.id AND k.keyword = '$flagged')
                   AND EXISTS (SELECT 1 FROM email_mailboxes m
                               WHERE m.account_id = e.account_id AND m.email_id = e.id
                                 AND ({conds}))"
            ),
            true,
            "LIMIT ?",
        );
        self.read(|db| query_summaries(db, &sql, params_from_iter(args)))
    }

    /// 跨账号列出若干文件夹里的邮件, 按收件时间倒序, 供统一视图使用。
    /// 同一封邮件在多个文件夹里只出现一次; unread_only 只列未读。
    ///
    /// 不像单个文件夹那样把置顶的排在前面: 统一视图是各账号的邮件按时间合流,
    /// 某个共享邮箱的置顶邮件压在所有账号前面反而打乱阅读顺序。
    pub fn emails_in_mailboxes(
        &self,
        boxes: &[MailboxRef],
        unread_only: bool,
        limit: usize,
        offset: usize,
    ) -> StoreResult<Vec<EmailSummary>> {
        let filter = EmailFilter {
            unread: unread_only,
            ..EmailFilter::default()
        };
        self.filtered_emails(boxes, &filter, limit, offset)
    }

    /// 跨账号列出若干文件夹里满足 f 的邮件, 按收件时间倒序; 同一封邮件只出现一次。
    /// 只看本地缓存, 与统一视图的「未读」一样。
    pub fn filtered_emails(
        &self,
        boxes: &[MailboxRef],
        f: &EmailFilter,
        limit: usize,
        offset: usize,
    ) -> StoreResult<Vec<EmailSummary>> {
        if boxes.is_empty() {
            return Ok(Vec::new());
        }
        let (wheres, mut args) = filter_where(boxes, f);
        args.push(count(limit));
        args.push(count(offset));
        let sql = paged_list_sql(
            &format!("FROM emails e WHERE {wheres}"),
            true,
            "LIMIT ? OFFSET ?",
        );
        self.read(|db| query_summaries(db, &sql, params_from_iter(args)))
    }

    /// 按账号数出若干文件夹里满足 f 的邮件 (同一封只算一次) 与其中的未读数; 没有的账号不出现。
    pub fn count_filtered_emails(
        &self,
        boxes: &[MailboxRef],
        f: &EmailFilter,
    ) -> StoreResult<HashMap<String, FilteredCount>> {
        if boxes.is_empty() {
            return Ok(HashMap::new());
        }
        let (wheres, args) = filter_where(boxes, f);
        let sql = format!(
            "SELECT e.account_id, COUNT(*), COALESCE(SUM(NOT {}), 0)
             FROM emails e
             WHERE {wheres}
             GROUP BY e.account_id",
            has_keyword_sql("$seen")
        );
        self.read(|db| {
            let mut stmt = db.prepare(&sql).map_err(StoreError::query)?;
            let rows = stmt
                .query_map(params_from_iter(args), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        FilteredCount {
                            total: r.get(1)?,
                            unread: r.get(2)?,
                        },
                    ))
                })
                .map_err(StoreError::query)?;
            rows.collect::<Result<HashMap<_, _>, _>>()
                .map_err(StoreError::query)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{EmailFilter, FilteredCount, MailboxRef};
    use crate::store::{
        email::{Address, Email, upsert_emails},
        query::EmailSummary,
        test_util::{at, mail, refs},
        testing,
    };

    fn keys(list: &[EmailSummary]) -> String {
        list.iter()
            .map(|e| format!("{}/{}", e.account_id, e.id))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn emails_in_mailboxes_across_accounts() {
        let (s, _dir) = testing::open();
        // 两个账号的收件箱 id 相同(Stalwart 就是这样), 邮件 id 也有重复。
        let personal = [
            mail("x", &["a"], at(5), &["$seen"]),
            mail("y", &["a", "h"], at(3), &[]),
            mail("z", &["b"], at(9), &[]),
        ];
        let shared = [
            mail("x", &["a"], at(4), &[]),
            mail("w", &["a"], at(6), &["$seen"]),
        ];
        s.write(|tx| {
            upsert_emails(tx, "c", &personal)?;
            upsert_emails(tx, "f", &shared)
        })
        .unwrap();

        let inboxes = refs(&[("c", "a"), ("f", "a")]);
        let mut all = Vec::new();
        for offset in (0..6).step_by(2) {
            all.extend(s.emails_in_mailboxes(&inboxes, false, 2, offset).unwrap());
        }
        assert_eq!(keys(&all), "f/w c/x f/x c/y", "inbox");

        // 同一封邮件在两个被选中的文件夹里只出现一次。
        let both = s
            .emails_in_mailboxes(&refs(&[("c", "a"), ("c", "h")]), false, 10, 0)
            .unwrap();
        assert_eq!(keys(&both), "c/x c/y", "dedupe");

        let unread = s.emails_in_mailboxes(&inboxes, true, 10, 0).unwrap();
        assert_eq!(keys(&unread), "f/x c/y", "unread");
    }

    /// 先排键再回表的分页: 同一时刻的邮件按账号、id 排, 逐页翻下来不重复不遗漏, 摘要列照常填好。
    #[test]
    fn paging_keeps_tie_order() {
        let (s, _dir) = testing::open();
        s.write(|tx| {
            upsert_emails(
                tx,
                "c",
                &[
                    mail("b", &["a"], at(5), &["$seen"]),
                    mail("a", &["a"], at(5), &[]),
                    mail("z", &["a"], at(7), &[]),
                ],
            )?;
            upsert_emails(tx, "b", &[mail("m", &["a"], at(5), &["$flagged"])])
        })
        .unwrap();
        let inboxes = refs(&[("c", "a"), ("b", "a")]);
        let mut all = Vec::new();
        for offset in 0..5 {
            all.extend(s.emails_in_mailboxes(&inboxes, false, 1, offset).unwrap());
        }
        assert_eq!(keys(&all), "c/z b/m c/a c/b");
        assert!(all[1].is_flagged && all[1].is_unread);
        assert!(!all[3].is_unread);
    }

    #[test]
    fn filtered_emails() {
        let (s, _dir) = testing::open();
        let boss = vec![Address {
            name: "Šéf Novák".into(),
            email: "boss@example.cz".into(),
        }];
        let with = |mut e: Email, from: &[Address], attachment: bool| {
            e.from = from.to_vec();
            e.has_attachment = attachment;
            e
        };
        let personal = [
            mail("a", &["in"], at(9), &["$flagged"]),
            with(
                mail("b", &["in"], at(8), &["$seen", "$flagged", "faktury"]),
                &boss,
                false,
            ),
            with(
                mail("c", &["in"], at(7), &["$seen", "$completed"]),
                &[],
                true,
            ),
            with(mail("d", &["in", "arch"], at(6), &["projekt"]), &boss, true),
            mail("e", &["arch"], at(5), &["$flagged", "$completed"]),
        ];
        let shared = [
            mail("a", &["in"], at(4), &["$seen", "$flagged", "projekt"]),
            with(
                mail("x", &["in"], at(3), &[]),
                &[Address {
                    name: "100% jistota_".into(),
                    email: "x@example.cz".into(),
                }],
                false,
            ),
        ];
        s.write(|tx| {
            upsert_emails(tx, "c", &personal)?;
            upsert_emails(tx, "f", &shared)
        })
        .unwrap();

        let boxes = refs(&[("c", "in"), ("c", "arch"), ("f", "in")]);
        let kw = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let cases: Vec<(&str, EmailFilter, &str, i64)> = vec![
            (
                "all",
                EmailFilter::default(),
                "c/a c/b c/c c/d c/e f/a f/x",
                4,
            ),
            (
                "unread",
                EmailFilter {
                    unread: true,
                    ..Default::default()
                },
                "c/a c/d c/e f/x",
                4,
            ),
            (
                "flagged",
                EmailFilter {
                    flag: "flagged".into(),
                    ..Default::default()
                },
                "c/a c/b c/e f/a",
                2,
            ),
            (
                "flagged unread",
                EmailFilter {
                    flag: "flagged".into(),
                    unread: true,
                    ..Default::default()
                },
                "c/a c/e",
                2,
            ),
            (
                "completed",
                EmailFilter {
                    flag: "completed".into(),
                    ..Default::default()
                },
                "c/c",
                0,
            ),
            (
                "tags any",
                EmailFilter {
                    keywords: kw(&["projekt", "faktury"]),
                    ..Default::default()
                },
                "c/b c/d f/a",
                1,
            ),
            (
                "tag and flag",
                EmailFilter {
                    keywords: kw(&["projekt"]),
                    flag: "flagged".into(),
                    ..Default::default()
                },
                "f/a",
                0,
            ),
            (
                "attachment",
                EmailFilter {
                    attachment: true,
                    ..Default::default()
                },
                "c/c c/d",
                1,
            ),
            (
                "from ascii any case",
                EmailFilter {
                    from: "BOSS@".into(),
                    ..Default::default()
                },
                "c/b c/d",
                1,
            ),
            (
                "from name",
                EmailFilter {
                    from: "Novák".into(),
                    ..Default::default()
                },
                "c/b c/d",
                1,
            ),
            (
                "from literal wildcards",
                EmailFilter {
                    from: "100%".into(),
                    ..Default::default()
                },
                "f/x",
                1,
            ),
            (
                "from underscore is literal",
                EmailFilter {
                    from: "a_".into(),
                    ..Default::default()
                },
                "f/x",
                1,
            ),
            (
                "no match",
                EmailFilter {
                    from: "nikdo".into(),
                    ..Default::default()
                },
                "",
                0,
            ),
        ];
        for (name, f, want, want_unread) in cases {
            let list = s.filtered_emails(&boxes, &f, 50, 0).unwrap();
            assert_eq!(keys(&list), want, "{name}");
            let counts = s.count_filtered_emails(&boxes, &f).unwrap();
            let total: i64 = counts.values().map(|c| c.total).sum();
            let unread: i64 = counts.values().map(|c| c.unread).sum();
            assert_eq!(total, list.len() as i64, "{name}: total");
            assert_eq!(unread, want_unread, "{name}: unread");
        }
        // 只在给定的文件夹里找; 两个文件夹里都有的邮件只算一次。
        let archive = s
            .filtered_emails(&refs(&[("c", "arch")]), &EmailFilter::default(), 50, 0)
            .unwrap();
        assert_eq!(keys(&archive), "c/d c/e", "archive only");
        let flagged = EmailFilter {
            flag: "flagged".into(),
            ..Default::default()
        };
        let counts = s.count_filtered_emails(&boxes, &flagged).unwrap();
        assert_eq!(
            counts["c"],
            FilteredCount {
                total: 3,
                unread: 2
            }
        );
        assert_eq!(
            counts["f"],
            FilteredCount {
                total: 1,
                unread: 0
            }
        );
        let none: [MailboxRef; 0] = [];
        assert!(
            s.count_filtered_emails(&none, &EmailFilter::default())
                .unwrap()
                .is_empty()
        );
    }
}
