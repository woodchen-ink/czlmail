//! 旧缓存的 body_text 回填。

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, params};

use super::{Store, StoreError, StoreResult, query::looks_like_html, sql_util::count};

/// 标记"旧缓存的 body_text 已重写过"的设置键。
pub const SETTING_BODY_TEXT_BACKFILLED: &str = "bodyTextBackfilled";

/// 单个事务里重写的邮件数。批太大时一次提交要重建同样多的 FTS 行,
/// 会把写锁攥得太久, 挡住正在进行的同步。
const BACKFILL_BATCH: usize = 200;

/// HTML 正文转纯文本 (Go 的 `internal/htmltext.Convert`), 由另一个模块提供。
pub trait HtmlToText {
    fn convert(&self, html: &str) -> String;
}

impl<F: Fn(&str) -> String> HtmlToText for F {
    fn convert(&self, html: &str) -> String {
        self(html)
    }
}

impl Store {
    /// 把旧缓存里存成 HTML 源码的 body_text 重写成纯文本, 返回改写的封数。
    ///
    /// 邮件只有 text/html 部件时, JMAP 的 textBody 返回的就是那个 HTML 部件
    /// (见同步器的 joinBodyValues)。早先的版本照原样落库, 结果 body_text 里是 HTML 源码 ——
    /// FTS 索引的是这一列, 标签和内联样式一起进了索引; 喂给模型的正文也取这一列。
    /// 新同步的邮件在落库时就已转换, 这里只补历史数据, 整库跑一次后就不再跑。
    ///
    /// 只改 body_text: 正文不重新拉取, body_html 与 body_fetched_at 都不动。
    pub fn backfill_body_text(&self, html: &dyn HtmlToText) -> StoreResult<usize> {
        // 读不出标记时与 Go 一样当作没跑过: 重跑一遍只是多扫一次。
        let done = self
            .read(|db| setting(db, SETTING_BODY_TEXT_BACKFILLED))
            .ok()
            .flatten();
        if done.as_deref() == Some("1") {
            return Ok(0);
        }

        let mut total = 0;
        // 改过的行不再满足筛选条件, 会自动退出结果集; 转换后没有变化的行会一直留在里面,
        // 用 offset 跳过它们, 否则每一批都是同样那几行。
        let mut skipped = 0;
        loop {
            let (changed, seen) = self.backfill_body_text_batch(html, skipped)?;
            if seen == 0 {
                break;
            }
            total += changed;
            skipped += seen - changed;
        }
        self.write(|tx| {
            // 与 Go 的 SetStringSetting 相同的写法; 设置模块移植后改用它。
            tx.execute(
                "INSERT INTO app_settings (key, value, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
                params![SETTING_BODY_TEXT_BACKFILLED, "1", Timestamp::now().as_second()],
            )
            .map_err(StoreError::query)
        })?;
        Ok(total)
    }

    /// 处理一批, 返回改写的行数与看过的行数。
    fn backfill_body_text_batch(
        &self,
        html: &dyn HtmlToText,
        offset: usize,
    ) -> StoreResult<(usize, usize)> {
        // body_text = body_html 正是"没有 text/plain 部件"的特征: 两列取自同一个部件。
        let batch: Vec<(String, String, String)> = self.read(|db| {
            let mut stmt = db
                .prepare(
                    "SELECT account_id, id, body_text FROM emails
                     WHERE body_fetched_at IS NOT NULL
                       AND body_html IS NOT NULL AND body_html != ''
                       AND body_text = body_html
                     LIMIT ?1 OFFSET ?2",
                )
                .map_err(StoreError::query)?;
            let rows = stmt
                .query_map(params![count(BACKFILL_BATCH), count(offset)], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(StoreError::query)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::query)
        })?;

        let changed = self.write(|tx| {
            let mut changed = 0;
            for (account_id, id, body) in &batch {
                // 两列相同也可能是纯文本邮件(服务器把 text/plain 部件同时放进了 htmlBody),
                // 那种不能碰: 转换会顺手压掉它真实的空行与连续空格。
                if !looks_like_html(body) {
                    continue;
                }
                let text = html.convert(body);
                // 转换后没有变化的不写回: 写了也一样会被下一批查到。
                if text == *body {
                    continue;
                }
                tx.execute(
                    "UPDATE emails SET body_text = ?1 WHERE account_id = ?2 AND id = ?3",
                    params![text, account_id, id],
                )
                .map_err(StoreError::query)?;
                changed += 1;
            }
            Ok(changed)
        })?;
        Ok((changed, batch.len()))
    }
}

/// 读一个 app_settings 值, 没有时为 `None`。设置模块由另一子任务移植, 这里只要这一条最小查询。
fn setting(db: &Connection, key: &str) -> StoreResult<Option<String>> {
    db.query_row(
        "SELECT value FROM app_settings WHERE key = ?1",
        [key],
        |r| r.get(0),
    )
    .optional()
    .map_err(StoreError::query)
}

#[cfg(test)]
mod tests {
    use crate::store::{
        StoreError,
        email::{Email, set_email_body, upsert_emails},
        test_util::{at, ids, mail},
        testing,
    };

    /// 测试用的 HTML 转文本: 块级元素结束处换行, 其余标签去掉。
    /// 真实的转换在 htmltext 模块 (另一子任务), 这里只需覆盖用例里的这段 HTML。
    fn strip_tags(html: &str) -> String {
        let mut out = String::new();
        let mut in_tag = false;
        let mut tag = String::new();
        for c in html.chars() {
            match (in_tag, c) {
                (false, '<') => {
                    in_tag = true;
                    tag.clear();
                }
                (true, '>') => {
                    in_tag = false;
                    if tag == "/div" || tag == "/p" {
                        out.push('\n');
                    }
                }
                (true, c) => tag.push(c),
                (false, c) => out.push(c),
            }
        }
        out.trim().to_owned()
    }

    /// 旧缓存把只有 text/html 部件的邮件的 HTML 源码存进了 body_text。
    /// 回填要把它转成纯文本, 并且不碰另外两种邮件。
    #[test]
    fn backfill_body_text() {
        let (s, _dir) = testing::open();
        const HTML_BODY: &str = r#"<div style="color:#333">订单已发出</div><p>单号 SF123</p>"#;
        let bodies = [
            ("html-only", HTML_BODY, HTML_BODY), // 没有 text/plain 部件: 两列取自同一个部件
            ("plain-only", "第一行\n第二行", ""), // 纯文本邮件
            ("both", "订单已发出", HTML_BODY),   // 两种部件都有
        ];
        s.write(|tx| {
            let msgs: Vec<Email> = bodies
                .iter()
                .map(|(id, _, _)| Email {
                    subject: "订单".into(),
                    ..mail(id, &[], at(0), &[])
                })
                .collect();
            upsert_emails(tx, "c", &msgs)?;
            for (id, text, html) in bodies {
                set_email_body(tx, "c", id, text, html, "{}")?;
            }
            Ok(())
        })
        .unwrap();

        assert_eq!(s.backfill_body_text(&strip_tags).unwrap(), 1, "改写的封数");

        for (id, want) in [
            ("html-only", "订单已发出\n单号 SF123"),
            ("plain-only", "第一行\n第二行"),
            ("both", "订单已发出"),
        ] {
            let got: String = s
                .read(|db| {
                    db.query_row(
                        "SELECT body_text FROM emails WHERE account_id = 'c' AND id = ?1",
                        [id],
                        |r| r.get(0),
                    )
                    .map_err(StoreError::query)
                })
                .unwrap();
            assert_eq!(got, want, "{id}");
        }

        // FTS 是 external content 表, 改完正文必须靠触发器重建索引行。
        let got = s.search_emails("c", "单号 SF123", 20).unwrap();
        assert_eq!(ids(&got), ["html-only"], "搜正文应命中 html-only");

        // 跑过一次之后不再重复扫描。
        assert_eq!(s.backfill_body_text(&strip_tags).unwrap(), 0);
    }
}
