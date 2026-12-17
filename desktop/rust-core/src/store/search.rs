//! 本地全文检索 (FTS5 trigram) 与按 id 取列表行。

use rusqlite::{params, params_from_iter, types::Value};

use super::{
    Store, StoreError, StoreResult,
    query::{EmailSummary, list_columns, paged_list_sql, query_summaries},
    sql_util::{count, escape_like, placeholders, text},
    unified::{EmailFilter, MailboxRef, filter_conds, filter_where},
};

/// trigram 分词器能处理的最短查询。
/// 短于三个字符时 FTS5 直接返回空集, 此处改走子串匹配, 免得用户以为搜索坏了。
const MIN_SEARCH_LENGTH: usize = 3;

/// 搜索的文字: `text` 是搜索框里的 (主题、摘要、正文、收发件人), `body` 是搜索面板的「包含字词」(摘要、正文)。
/// 两者都可以为空, 这时只按条件列出。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchText {
    pub text: String,
    pub body: String,
}

fn too_short_for_fts(q: &str) -> bool {
    q.chars().count() < MIN_SEARCH_LENGTH
}

fn like_pattern(q: &str) -> String {
    format!("%{}%", escape_like(q))
}

impl Store {
    /// 在本地缓存里做全文检索, 结果按收件时间倒序。
    ///
    /// 命中范围是主题、摘要、已缓存的正文与收发件人的姓名和地址, 不分大小写与变音符号
    /// (「novak」找得到「Nováková」)。未拉取过正文的邮件只能靠主题与摘要命中 ——
    /// 这是按需拉正文的必然代价, 界面上不必解释, 但要知道搜不到不等于没有。
    ///
    /// 不按 bm25 相关度排: 邮件检索里相关度几乎没有意义(同一个单号在通知邮件里出现几次
    /// 纯属偶然), 而时间有 —— 用户搜一个单号是想看最新那封。超出 limit 时留最新的一批。
    pub fn search_emails(
        &self,
        account_id: &str,
        query: &str,
        limit: usize,
    ) -> StoreResult<Vec<EmailSummary>> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        if too_short_for_fts(query) {
            return self.search_by_prefix(account_id, query, limit);
        }
        let sql = paged_list_sql(
            "FROM emails_fts f
             JOIN emails e ON e.rowid = f.rowid
             WHERE emails_fts MATCH ?1 AND e.account_id = ?2",
            false,
            "LIMIT ?3",
        );
        self.read(|db| {
            query_summaries(
                db,
                &sql,
                params![fts_quote(query), account_id, count(limit)],
            )
        })
    }

    /// 处理过短的查询, 只在主题与发件人上做子串匹配。
    fn search_by_prefix(
        &self,
        account_id: &str,
        query: &str,
        limit: usize,
    ) -> StoreResult<Vec<EmailSummary>> {
        let pattern = like_pattern(query);
        let sql = paged_list_sql(
            r"FROM emails e
             WHERE e.account_id = ?1
               AND (e.subject LIKE ?2 ESCAPE '\' OR e.from_json LIKE ?2 ESCAPE '\')",
            false,
            "LIMIT ?3",
        );
        self.read(|db| query_summaries(db, &sql, params![account_id, pattern, count(limit)]))
    }

    /// 在本地缓存里搜索满足 q 与全部 filters 的邮件, 按收件时间倒序。
    /// boxes 不为空时只在这些文件夹里找 (可以跨账号), 否则在 account_id 整个账号里找; 两者都没有时没有结果。
    ///
    /// 文字按 [`Store::search_emails`] 的规则: 三个字符以上走全文索引, 更短的在主题与发件人
    /// (「包含字词」在摘要与正文) 上做子串匹配。
    pub fn search_filtered(
        &self,
        account_id: &str,
        boxes: &[MailboxRef],
        filters: &[EmailFilter],
        q: &SearchText,
        limit: usize,
    ) -> StoreResult<Vec<EmailSummary>> {
        if boxes.is_empty() && account_id.is_empty() {
            return Ok(Vec::new());
        }
        let (mut wheres, mut args) = scope_where(account_id, boxes, filters);

        let mut matches = Vec::new();
        let query = q.text.trim();
        if !query.is_empty() {
            if too_short_for_fts(query) {
                wheres
                    .push(r"(e.subject LIKE ? ESCAPE '\' OR e.from_json LIKE ? ESCAPE '\')".into());
                args.push(text(&like_pattern(query)));
                args.push(text(&like_pattern(query)));
            } else {
                matches.push(fts_quote(query));
            }
        }
        let body = q.body.trim();
        if !body.is_empty() {
            if too_short_for_fts(body) {
                wheres
                    .push(r"(e.preview LIKE ? ESCAPE '\' OR e.body_text LIKE ? ESCAPE '\')".into());
                args.push(text(&like_pattern(body)));
                args.push(text(&like_pattern(body)));
            } else {
                matches.push(format!("{{preview body_text}} : {}", fts_quote(body)));
            }
        }

        let mut from = "FROM emails e";
        if !matches.is_empty() {
            from = "FROM emails_fts f JOIN emails e ON e.rowid = f.rowid";
            wheres.insert(0, "emails_fts MATCH ?".into());
            args.insert(0, text(&matches.join(" AND ")));
        }
        args.push(count(limit));
        let sql = paged_list_sql(
            &format!("{from}\n WHERE {}", wheres.join("\n\t\t  AND ")),
            false,
            "LIMIT ?",
        );
        self.read(|db| query_summaries(db, &sql, params_from_iter(args)))
    }

    /// 这些 id 里满足全部 filters (且 boxes 不为空时在其中) 的列表行, 按收件时间倒序。
    /// 服务端检索命中的邮件用它按本地能判断的条件再过一遍。
    pub fn filter_email_ids(
        &self,
        account_id: &str,
        ids: &[String],
        boxes: &[MailboxRef],
        filters: &[EmailFilter],
    ) -> StoreResult<Vec<EmailSummary>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let (mut wheres, mut args) = scope_where(account_id, boxes, filters);
        wheres.push("e.account_id = ?".into());
        wheres.push(format!("e.id IN ({})", placeholders(ids.len(), ",")));
        args.push(text(account_id));
        args.extend(ids.iter().map(|id| text(id)));
        let sql = format!(
            "SELECT {}
             FROM emails e
             WHERE {}
             ORDER BY e.received_at DESC",
            list_columns(),
            wheres.join("\n\t\t  AND ")
        );
        self.read(|db| query_summaries(db, &sql, params_from_iter(args)))
    }

    /// 这些 id 的列表行, 本地没有的跳过, 结果按收件时间倒序。
    pub fn emails_by_ids(
        &self,
        account_id: &str,
        ids: &[String],
    ) -> StoreResult<Vec<EmailSummary>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let args = std::iter::once(account_id).chain(ids.iter().map(String::as_str));
        let sql = format!(
            "SELECT {}
             FROM emails e
             WHERE e.account_id = ? AND e.id IN ({})
             ORDER BY e.received_at DESC",
            list_columns(),
            placeholders(ids.len(), ",")
        );
        self.read(|db| query_summaries(db, &sql, params_from_iter(args)))
    }

    /// 给搜索结果填上所在文件夹。
    pub fn fill_mailbox_ids(&self, account_id: &str, list: &mut [EmailSummary]) -> StoreResult<()> {
        if list.is_empty() {
            return Ok(());
        }
        let sql = format!(
            "SELECT email_id, mailbox_id FROM email_mailboxes
             WHERE account_id = ? AND email_id IN ({})",
            placeholders(list.len(), ",")
        );
        let links: Vec<(String, String)> = self.read(|db| {
            let args = std::iter::once(account_id).chain(list.iter().map(|e| e.id.as_str()));
            let mut stmt = db.prepare(&sql).map_err(StoreError::query)?;
            let rows = stmt
                .query_map(params_from_iter(args), |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(StoreError::query)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::query)
        })?;
        // 同一个 id 出现多次时与 Go 一样记在最后一个上。
        for (email_id, mailbox_id) in links {
            if let Some(e) = list.iter_mut().rev().find(|e| e.id == email_id) {
                e.mailbox_ids.push(mailbox_id);
            }
        }
        Ok(())
    }
}

/// "在这些文件夹里 (为空时在 account_id 整个账号里) 且满足全部 filters"的条件。
fn scope_where(
    account_id: &str,
    boxes: &[MailboxRef],
    filters: &[EmailFilter],
) -> (Vec<String>, Vec<Value>) {
    let mut wheres = Vec::new();
    let mut args = Vec::new();
    if boxes.is_empty() {
        wheres.push("e.account_id = ?".to_owned());
        args.push(text(account_id));
    } else {
        let (w, a) = filter_where(boxes, &EmailFilter::default());
        wheres.push(w);
        args.extend(a);
    }
    for f in filters {
        let (w, a) = filter_conds(f);
        wheres.extend(w);
        args.extend(a);
    }
    (wheres, args)
}

/// 把用户输入当作一个短语字面量。
///
/// FTS5 的 MATCH 有自己的查询语法(AND / OR / NEAR / 前缀星号等), 用户随手输入的
/// 引号或星号会被当成语法而不是内容, 轻则搜不到, 重则直接语法错误。整体加引号
/// 变成短语查询, 内部的引号按 FTS5 规则双写转义。
fn fts_quote(q: &str) -> String {
    format!("\"{}\"", q.replace('"', "\"\""))
}

/// 只在 `columns` (空格分隔的 emails_fts 列名) 里找 `value` 的 MATCH 表达式;
/// `value` 短于 trigram 能匹配的长度时为 `None`。
pub(super) fn fts_column_match(columns: &str, value: &str) -> Option<String> {
    (!too_short_for_fts(value)).then(|| format!("{{{columns}}} : {}", fts_quote(value)))
}

#[cfg(test)]
mod tests {
    use super::SearchText;
    use crate::store::{
        email::{Email, delete_emails, upsert_emails},
        query::EmailSummary,
        test_util::{at, ids, mail, refs, seed_for_search},
        testing,
        unified::EmailFilter,
    };

    /// trigram 分词器必须能对中文做子串匹配 —— 默认的 unicode61 做不到。
    #[test]
    fn search_chinese_substring() {
        let (s, _dir) = testing::open();
        seed_for_search(&s);
        let got = s.search_emails("c", "发票申请", 20).unwrap();
        assert_eq!(ids(&got), ["e1"], "搜索「发票申请」应只命中 e1");
    }

    /// 正文要参与检索, 且只有已缓存正文的邮件能靠正文命中。
    #[test]
    fn search_matches_cached_body() {
        let (s, _dir) = testing::open();
        seed_for_search(&s);
        let got = s.search_emails("c", "磁盘空间", 20).unwrap();
        assert_eq!(ids(&got), ["e3"], "正文检索应命中 e3");
    }

    /// 英文照常工作。
    #[test]
    fn search_english() {
        let (s, _dir) = testing::open();
        seed_for_search(&s);
        let got = s.search_emails("c", "invoice", 20).unwrap();
        assert_eq!(ids(&got), ["e2"], "英文检索应命中 e2");
    }

    /// 短查询走子串路径, 不得因 trigram 的三字下限返回空集。
    #[test]
    fn search_short_query_falls_back() {
        let (s, _dir) = testing::open();
        seed_for_search(&s);
        let got = s.search_emails("c", "告警", 20).unwrap();
        assert_eq!(ids(&got), ["e3"], "两字查询应回落到子串匹配并命中 e3");
    }

    /// 用户输入里的 FTS5 语法字符必须按字面处理, 不能变成查询语法或语法错误。
    #[test]
    fn search_quotes_are_literal() {
        let (s, _dir) = testing::open();
        seed_for_search(&s);
        s.search_emails("c", r#"invoice" OR "x"#, 20)
            .expect("含引号的查询不应报错");
        s.search_emails("c", "foo* AND bar", 20)
            .expect("含通配符的查询不应报错");
    }

    /// 删除邮件后索引必须同步清理, 否则搜索会返回已不存在的行。
    #[test]
    fn search_index_follows_deletes() {
        let (s, _dir) = testing::open();
        seed_for_search(&s);
        s.write(|tx| delete_emails(tx, "c", &["e1".to_owned()]))
            .unwrap();
        let got = s.search_emails("c", "发票申请", 20).unwrap();
        assert!(got.is_empty(), "已删除的邮件仍被搜到: {:?}", ids(&got));
    }

    /// 服务端检索命中的 id 按收件时间倒序取回, 本地没有的跳过; 搜索结果要能标出所在文件夹。
    #[test]
    fn emails_by_ids_and_mailboxes() {
        let (s, _dir) = testing::open();
        let msgs = [
            Email {
                subject: "old".into(),
                ..mail("a", &["archive"], at(1), &[])
            },
            Email {
                subject: "new".into(),
                ..mail("b", &["inbox", "work"], at(2), &[])
            },
        ];
        s.write(|tx| upsert_emails(tx, "c", &msgs)).unwrap();

        let wanted = ["a", "missing", "b"].map(String::from);
        let mut got = s.emails_by_ids("c", &wanted).unwrap();
        assert_eq!(ids(&got), ["b", "a"], "应按时间倒序返回 b, a");
        s.fill_mailbox_ids("c", &mut got).unwrap();
        assert_eq!(got[0].mailbox_ids.len(), 2);
        assert_eq!(got[1].mailbox_ids, ["archive"]);
    }

    /// 搜索范围「当前文件夹」: 只在给定的文件夹里找, 可以跨账号, 并带上视图的条件; 短查询走子串匹配。
    #[test]
    fn search_filtered() {
        let (s, _dir) = testing::open();
        let subject = |e: Email, subject: &str| Email {
            subject: subject.into(),
            ..e
        };
        s.write(|tx| {
            upsert_emails(
                tx,
                "c",
                &[
                    subject(mail("in", &["inbox"], at(3), &[]), "Faktura za prosinec"),
                    subject(
                        mail("arch", &["archive"], at(2), &["$seen"]),
                        "Faktura za listopad",
                    ),
                    subject(mail("sub", &["inbox-sub"], at(1), &[]), "Faktura za říjen"),
                ],
            )?;
            upsert_emails(
                tx,
                "f",
                &[subject(
                    mail("in", &["inbox"], at(4), &["$seen"]),
                    "Faktura sdílená",
                )],
            )
        })
        .unwrap();
        let keys = |list: &[EmailSummary]| {
            list.iter()
                .map(|e| format!("{}/{}", e.account_id, e.id))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let faktura = SearchText {
            text: "faktura".into(),
            ..SearchText::default()
        };

        let got = s
            .search_filtered("", &refs(&[("c", "inbox")]), &[], &faktura, 20)
            .unwrap();
        assert_eq!(keys(&got), "c/in", "one folder");
        let got = s
            .search_filtered(
                "",
                &refs(&[("c", "inbox"), ("c", "inbox-sub"), ("f", "inbox")]),
                &[],
                &faktura,
                20,
            )
            .unwrap();
        assert_eq!(keys(&got), "f/in c/in c/sub", "folders across accounts");
        let unread = EmailFilter {
            unread: true,
            ..EmailFilter::default()
        };
        let got = s
            .search_filtered(
                "",
                &refs(&[("c", "inbox"), ("f", "inbox")]),
                &[unread],
                &faktura,
                20,
            )
            .unwrap();
        assert_eq!(keys(&got), "c/in", "unread only");
        let short = SearchText {
            text: "li".into(),
            ..SearchText::default()
        };
        let got = s
            .search_filtered("", &refs(&[("c", "archive")]), &[], &short, 20)
            .unwrap();
        assert_eq!(keys(&got), "c/arch", "short query");
        let got = s.search_filtered("", &[], &[], &faktura, 20).unwrap();
        assert!(got.is_empty(), "no folders: {}", keys(&got));
    }

    /// FTS5 是否可用决定本地全文搜索能不能做; bundled SQLite 必须编进该扩展。
    #[test]
    fn fts5_availability() {
        let (s, _dir) = testing::open();
        s.write(|tx| {
            tx.execute("CREATE VIRTUAL TABLE fts_probe USING fts5(body)", [])
                .map_err(crate::store::StoreError::query)
        })
        .unwrap();
    }
    /// 不分大小写与变音符号: 「novak」找得到发件人「Nováková」, 「jicin」找得到「Jičín」。
    #[test]
    fn search_ignores_accents() {
        use crate::store::email::Address;
        let (s, _dir) = testing::open();
        let jana = Email {
            subject: "Smlouva Jičín".into(),
            from: vec![Address {
                name: "Jana Nováková".into(),
                email: "jana@example.test".into(),
            }],
            ..mail("j", &["inbox"], at(2), &[])
        };
        let other = Email {
            subject: "Nový rok".into(),
            ..mail("o", &["inbox"], at(1), &[])
        };
        s.write(|tx| upsert_emails(tx, "c", &[jana, other]))
            .unwrap();
        for q in ["novak", "NOVÁKOVÁ", "jicin", "JIČÍN", "ana@example"] {
            assert_eq!(ids(&s.search_emails("c", q, 20).unwrap()), ["j"], "{q}");
            let got = s
                .search_filtered(
                    "c",
                    &[],
                    &[],
                    &SearchText {
                        text: q.into(),
                        ..SearchText::default()
                    },
                    20,
                )
                .unwrap();
            assert_eq!(ids(&got), ["j"], "filtered {q}");
        }
        let by = |f: EmailFilter| {
            let got = s
                .search_filtered("c", &[], &[f], &SearchText::default(), 20)
                .unwrap();
            ids(&got)
        };
        assert_eq!(
            by(EmailFilter {
                from: "novakova".into(),
                ..EmailFilter::default()
            }),
            ["j"]
        );
        assert_eq!(
            by(EmailFilter {
                subject: "jicin".into(),
                ..EmailFilter::default()
            }),
            ["j"]
        );
        assert_eq!(ids(&s.search_emails("c", "novy", 20).unwrap()), ["o"]);
        // 索引里是姓名与地址, 不是存它们的 JSON: 键名不算命中。
        for key in ["name", "email", "mail"] {
            assert!(s.search_emails("c", key, 20).unwrap().is_empty(), "{key}");
            assert!(
                by(EmailFilter {
                    from: key.into(),
                    ..EmailFilter::default()
                })
                .is_empty(),
                "from {key}"
            );
        }
        // 发件人改了, 索引跟着换; 只改旗标不动索引。
        let renamed = Email {
            subject: "Smlouva Jičín".into(),
            from: vec![Address {
                name: "Petr Svoboda".into(),
                email: "petr@example.test".into(),
            }],
            ..mail("j", &["inbox"], at(2), &["$seen"])
        };
        s.write(|tx| upsert_emails(tx, "c", &[renamed])).unwrap();
        assert!(s.search_emails("c", "novak", 20).unwrap().is_empty());
        assert_eq!(ids(&s.search_emails("c", "svoboda", 20).unwrap()), ["j"]);
        // 两个字符 trigram 匹配不了, 走子串匹配, 变音符号按原样比。
        assert_eq!(ids(&s.search_emails("c", "ji", 20).unwrap()), ["j"]);
        assert_eq!(
            by(EmailFilter {
                subject: "čí".into(),
                ..EmailFilter::default()
            }),
            ["j"]
        );
    }
}
