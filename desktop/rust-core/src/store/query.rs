//! 邮件列表与阅读视图的查询。

use std::sync::LazyLock;

use jiff::Timestamp;
use rusqlite::{Connection, OptionalExtension, Params, Row, params};
use serde::{Deserialize, Serialize};

use crate::{go_time, otp};

use super::{
    Store, StoreError, StoreResult,
    email::{Address, Attachment},
    sql_util::count,
};

/// 列表视图的一行。刻意不含正文与收件人列表 ——
/// 列表只渲染这些字段, 多取的每一列都要乘以一屏的行数。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailSummary {
    /// 邮件所属账号。统一视图里各账号的邮件混在一个列表, id 只在账号内唯一。
    pub account_id: String,
    pub id: String,
    pub thread_id: String,
    pub subject: String,
    pub from: Vec<Address>,
    /// 供已发送、草稿这类文件夹在列表里显示收件人(发件人都是自己)。
    pub to: Vec<Address>,
    #[serde(serialize_with = "crate::go_time::serialize_local")]
    pub received_at: Timestamp,
    pub preview: String,
    pub has_attachment: bool,
    /// 邮件带 S/MIME 签名, 列表里显示盾牌。
    pub signed: bool,
    /// 附件文件名, 列表里显示成文件标签; 升级前缓存、还没补齐的邮件为空, 只显示回形针。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachment_names: Vec<String>,
    /// 从主题与摘要 (阅读视图里是正文) 认出的验证码, 认不出为空。查询时由 [`crate::otp`] 填上。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
    pub size: i64,
    pub is_unread: bool,
    pub is_flagged: bool,
    pub is_draft: bool,
    /// `$pinned` 关键字(与 Bulwark 相同), 置顶的邮件在列表里排在最前。
    pub is_pinned: bool,
    /// `$completed` 关键字: 已完成的待办 (同 Outlook 的「标记为已完成」)。
    /// 待办的旗标就是 `$flagged` (别的客户端里显示为旗标或星标); 完成时去掉 `$flagged`、打上 `$completed`,
    /// 别的客户端里旗标随之消失, 与 Outlook 经 IMAP 完成待办的效果一样。
    pub is_completed: bool,
    /// 邮件上的标签 (自定义关键字), 不含 `$` 开头的系统标志与 junk 类判定; 已排序。
    pub labels: Vec<String>,
    /// 同一会话的邮件总数(跨文件夹); 只有列表查询会填, 其它查询为 0。
    pub thread_count: i64,
    /// 同一会话里的草稿数(跨文件夹, 筛选同 thread_count, 含本行自己); 只有列表查询会填。
    /// 界面据此在收件箱、已发送等文件夹的会话行上标出还有没写完的回复。
    pub draft_count: i64,
    /// 邮件所在的文件夹; 只有搜索结果与会话成员会填, 界面据此标出邮件在哪、「移动到」排除所在文件夹。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mailbox_ids: Vec<String>,
}

/// 阅读视图。正文可能为空, 表示尚未拉取。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailDetail {
    #[serde(flatten)]
    pub summary: EmailSummary,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub blob_id: String,
    /// 邮件头里的 Message-ID, 回复时填进 In-Reply-To。
    /// 不能用 JMAP 的 id 代替 —— 那是服务器内部标识, 对方客户端不认识。
    pub message_id: String,
    pub in_reply_to: String,
    /// 在正文拉取后才有内容。
    pub attachments: Vec<Attachment>,
    pub body_text: String,
    pub body_html: String,
    pub body_fetched: bool,
    /// List-Unsubscribe 解析结果; `None` 表示还没检查过。
    pub unsubscribe: Option<Unsubscribe>,
    /// 已回复或已忽略已读回执请求(`$mdnsent`)。
    pub mdn_sent: bool,
}

/// 邮件的退订方式(RFC 2369 / RFC 8058)。三个字段都为空表示邮件没有退订头。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Unsubscribe {
    pub http: String,
    pub mailto: String,
    pub one_click: bool,
    /// 发件人请求已读回执的地址(Disposition-Notification-To), 与退订信息一起从邮件头解析。
    pub receipt_to: String,
}

/// 验证码识别。列表与阅读视图的查询读出来时已按 [`crate::otp::extract`] 填好 (同 Go 版在查询里调 `otp.Extract`);
/// 想换一种识别 (或给不经查询拼出的摘要补上) 时经 [`EmailSummary::fill_code`] / [`EmailDetail::fill_code`] 重填。
/// [`crate::otp::extract`] 本身就实现了这个 trait。
pub trait CodeExtractor {
    /// 主题优先, 其次 `text` (摘要或正文); 认不出时为空串。
    fn extract(&self, subject: &str, text: &str) -> String;
}

impl<F: Fn(&str, &str) -> String> CodeExtractor for F {
    fn extract(&self, subject: &str, text: &str) -> String {
        self(subject, text)
    }
}

impl EmailSummary {
    /// 按主题与摘要认验证码。
    pub fn fill_code(&mut self, otp: &dyn CodeExtractor) {
        self.code = otp.extract(&self.subject, &self.preview);
    }
}

impl EmailDetail {
    /// 正文拉过时按正文认, 摘要只有开头一两百字, 验证码可能在更后面。
    pub fn fill_code(&mut self, otp: &dyn CodeExtractor) {
        let text = if self.body_text.is_empty() {
            &self.summary.preview
        } else {
            &self.body_text
        };
        self.summary.code = otp.extract(&self.summary.subject, text);
    }
}

/// 选出可以当标签显示的关键字 (表别名 k): `$` 开头的是系统标志;
/// junk / nonjunk / notjunk 是 Thunderbird 等客户端不带 `$` 的垃圾邮件判定, 也不是用户打的标签。
pub(super) const LABEL_KEYWORD_SQL: &str =
    "k.keyword NOT LIKE '$%' AND lower(k.keyword) NOT IN ('junk', 'nonjunk', 'notjunk')";

/// group_concat 拼接标签用的分隔符 (char(31)); 关键字只能是可见 ASCII, 不会含它。
const LABEL_SEPARATOR: char = '\x1f';

/// 已读与星标是"某个 keyword 是否存在", 用 EXISTS 子查询而不是 JOIN 聚合:
/// 一封邮件可以有任意多个自定义标签, JOIN 后再 GROUP BY 会让排序无法走
/// idx_emails_received, 在万级邮箱上直接退化成全表扫描。
static KEYWORD_FLAGS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "
    NOT EXISTS (SELECT 1 FROM email_keywords k
                WHERE k.account_id = e.account_id AND k.email_id = e.id AND k.keyword = '$seen')    AS is_unread,
        EXISTS (SELECT 1 FROM email_keywords k
                WHERE k.account_id = e.account_id AND k.email_id = e.id AND k.keyword = '$flagged') AS is_flagged,
        EXISTS (SELECT 1 FROM email_keywords k
                WHERE k.account_id = e.account_id AND k.email_id = e.id AND k.keyword = '$draft')   AS is_draft,
        EXISTS (SELECT 1 FROM email_keywords k
                WHERE k.account_id = e.account_id AND k.email_id = e.id AND k.keyword = '$pinned')  AS is_pinned,
        EXISTS (SELECT 1 FROM email_keywords k
                WHERE k.account_id = e.account_id AND k.email_id = e.id AND k.keyword = '$completed') AS is_completed,
        (SELECT group_concat(k.keyword, char(31)) FROM email_keywords k
         WHERE k.account_id = e.account_id AND k.email_id = e.id AND {LABEL_KEYWORD_SQL}) AS labels"
    )
});

/// 邮件摘要的列, 顺序与 [`summary_from_row`] 一致。
pub(super) static SUMMARY_COLUMNS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "e.account_id, e.id, e.thread_id, e.subject, e.from_json, e.to_json, e.received_at,
           e.preview, e.has_attachment, e.signed, e.size, e.attachment_names,{}",
        *KEYWORD_FLAGS
    )
});

/// SUMMARY_COLUMNS 的列数; 多出的两列是会话的邮件数与草稿数。
const SUMMARY_COLUMN_COUNT: usize = 18;

/// 「邮件只在回收站/垃圾邮件里」的条件, alias 为 emails 表的别名。
/// 按服务器 role 判断, 不含按名称推断的类别(那要在代码里算, 没法放进列表查询)。
pub(super) fn discarded_sql(alias: &str) -> String {
    "NOT EXISTS (
        SELECT 1 FROM email_mailboxes dm
        LEFT JOIN mailboxes db ON db.account_id = dm.account_id AND db.id = dm.mailbox_id
        WHERE dm.account_id = @.account_id AND dm.email_id = @.id
          AND COALESCE(LOWER(db.role), '') NOT IN ('trash', 'junk'))"
        .replace('@', alias)
}

/// 附加在列表查询末尾, [`query_summaries`] 按列数识别。
/// 删掉的往来不计: 收件箱里的会话行不该因为回收站里的几封而显示成多封; 行本身在回收站/垃圾邮件里时全部计入。
/// 与 thread_emails 的筛选一致, 封数才对得上展开后的行数。
/// 第二列是会话里的草稿数, 筛选相同 (删到回收站的草稿不算), 展开后标着「[草稿]」的行数与它一致。
pub(super) static THREAD_COUNT_COLUMN: LazyLock<String> = LazyLock::new(|| {
    let e = discarded_sql("e");
    let t = discarded_sql("t");
    format!(
        ",
    (SELECT COUNT(*) FROM emails t WHERE t.account_id = e.account_id AND t.thread_id = e.thread_id AND e.thread_id != ''
       AND ({e} OR NOT {t})),
    (SELECT COUNT(*) FROM emails t
       JOIN email_keywords dk ON dk.account_id = t.account_id AND dk.email_id = t.id AND dk.keyword = '$draft'
       WHERE t.account_id = e.account_id AND t.thread_id = e.thread_id AND e.thread_id != ''
       AND ({e} OR NOT {t}))"
    )
});

/// 摘要列加会话计数列, 列表查询的 SELECT 部分。
pub(super) fn list_columns() -> String {
    format!("{}{}", *SUMMARY_COLUMNS, *THREAD_COUNT_COLUMN)
}

/// 按收件时间分页的列表查询: 先只排出这一页的键, 再回表算摘要列。
///
/// SQLite 把结果列算好才放进排序器: 一步写成 `SELECT 摘要列 … ORDER BY … LIMIT` 时, 每封符合条件的邮件
/// (统一收件箱、整库搜索是上万封) 都要算一遍关键字与会话计数的子查询, 排完再丢掉页外的。
/// `source` 是 `FROM … WHERE …` (邮件表别名 e), `tie` 为真时同一时刻的按账号、id 排 (与一步写法的
/// `ORDER BY e.received_at DESC, e.account_id, e.id` 相同), 否则只按时间; `page` 是 LIMIT / OFFSET 子句。
pub(super) fn paged_list_sql(source: &str, tie: bool, page: &str) -> String {
    let (inner, outer) = if tie {
        (
            "e.received_at DESC, e.account_id, e.id",
            "page.page_at DESC, page.page_account, page.page_id",
        )
    } else {
        ("e.received_at DESC", "page.page_at DESC")
    };
    format!(
        "SELECT {}
         FROM (SELECT e.account_id AS page_account, e.id AS page_id, e.received_at AS page_at
               {source}
               ORDER BY {inner}
               {page}) AS page
         CROSS JOIN emails e ON e.account_id = page.page_account AND e.id = page.page_id
         ORDER BY {outer}",
        list_columns()
    )
}

/// 拆开 group_concat 拼起来的标签并排序。
fn split_labels(v: Option<String>) -> Vec<String> {
    let mut out: Vec<String> = match v {
        Some(s) if !s.is_empty() => s.split(LABEL_SEPARATOR).map(str::to_owned).collect(),
        _ => Vec::new(),
    };
    out.sort();
    out
}

pub(super) fn decode_addresses(raw: &str) -> StoreResult<Vec<Address>> {
    serde_json::from_str::<Option<Vec<Address>>>(raw)
        .map(Option::unwrap_or_default)
        .map_err(StoreError::Decode)
}

fn flag(row: &Row<'_>, index: usize) -> StoreResult<bool> {
    row.get::<_, i64>(index)
        .map(|v| v != 0)
        .map_err(StoreError::query)
}

fn summary_from_row(row: &Row<'_>, with_thread: bool) -> StoreResult<EmailSummary> {
    let get_s = |i: usize| row.get::<_, String>(i).map_err(StoreError::query);
    let has_attachment = flag(row, 8)?;
    let names: Option<String> = row.get(11).map_err(StoreError::query)?;
    let attachment_names = match names {
        // 读不懂的附件名当作没有, 与 Go 忽略解码错误一致。
        Some(raw) if has_attachment => serde_json::from_str::<Option<Vec<String>>>(&raw)
            .ok()
            .flatten()
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    let (thread_count, draft_count) = if with_thread {
        (
            row.get(18).map_err(StoreError::query)?,
            row.get(19).map_err(StoreError::query)?,
        )
    } else {
        (0, 0)
    };
    let mut e = EmailSummary {
        account_id: get_s(0)?,
        id: get_s(1)?,
        thread_id: get_s(2)?,
        subject: get_s(3)?,
        from: decode_addresses(&get_s(4)?)?,
        to: decode_addresses(&get_s(5)?)?,
        received_at: go_time::from_unix(row.get(6).map_err(StoreError::query)?),
        preview: get_s(7)?,
        has_attachment,
        signed: flag(row, 9)?,
        size: row.get(10).map_err(StoreError::query)?,
        attachment_names,
        code: String::new(),
        is_unread: flag(row, 12)?,
        is_flagged: flag(row, 13)?,
        is_draft: flag(row, 14)?,
        is_pinned: flag(row, 15)?,
        is_completed: flag(row, 16)?,
        labels: split_labels(row.get(17).map_err(StoreError::query)?),
        thread_count,
        draft_count,
        mailbox_ids: Vec::new(),
    };
    e.fill_code(&otp::extract);
    Ok(e)
}

/// 执行一条选出摘要列的查询。带会话计数列与否按列数识别。
pub(super) fn query_summaries(
    db: &Connection,
    sql: &str,
    params: impl Params,
) -> StoreResult<Vec<EmailSummary>> {
    let mut stmt = db.prepare(sql).map_err(StoreError::query)?;
    let with_thread = stmt.column_count() > SUMMARY_COLUMN_COUNT;
    let mut rows = stmt.query(params).map_err(StoreError::query)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(StoreError::query)? {
        out.push(summary_from_row(row, with_thread)?);
    }
    Ok(out)
}

impl Store {
    /// 分页取某邮箱的邮件: 置顶的在最前, 其余按收件时间倒序。
    ///
    /// 不在一条 SQL 里 ORDER BY is_pinned: 那样要对整个邮箱逐封算关键字再排序, 用不上
    /// idx_emails_received。置顶的邮件很少, 单独查出来拼在前面, offset 仍按合并后的顺序计。
    pub fn emails_by_mailbox(
        &self,
        account_id: &str,
        mailbox_id: &str,
        limit: usize,
        offset: usize,
    ) -> StoreResult<Vec<EmailSummary>> {
        self.read(|db| {
            let pinned = pinned_in_mailbox(db, account_id, mailbox_id)?;
            let (mut out, limit, offset) = if offset < pinned.len() {
                let end = pinned.len().min(offset.saturating_add(limit));
                let page: Vec<EmailSummary> = pinned.into_iter().take(end).skip(offset).collect();
                let rest = limit - page.len();
                (page, rest, 0)
            } else {
                (Vec::new(), limit, offset - pinned.len())
            };
            if limit == 0 {
                return Ok(out);
            }
            let rest = query_summaries(
                db,
                &format!(
                    "SELECT {}
                     FROM emails e
                     JOIN email_mailboxes m
                       ON m.account_id = e.account_id AND m.email_id = e.id
                     WHERE e.account_id = ?1 AND m.mailbox_id = ?2
                       AND NOT EXISTS (SELECT 1 FROM email_keywords p
                                       WHERE p.account_id = e.account_id AND p.email_id = e.id AND p.keyword = '$pinned')
                     ORDER BY e.received_at DESC
                     LIMIT ?3 OFFSET ?4",
                    list_columns()
                ),
                params![account_id, mailbox_id, count(limit), count(offset)],
            )?;
            out.extend(rest);
            Ok(out)
        })
    }

    /// 会话里最新一封邮件的 id, 不在回收站/垃圾邮件里的优先; 本地没有时为空。
    pub fn latest_in_thread(&self, account_id: &str, thread_id: &str) -> StoreResult<String> {
        self.read(|db| {
            let id: Option<String> = db
                .query_row(
                    &format!(
                        "SELECT e.id FROM emails e
                         WHERE e.account_id = ?1 AND e.thread_id = ?2
                         ORDER BY {} ASC, e.received_at DESC
                         LIMIT 1",
                        discarded_sql("e")
                    ),
                    params![account_id, thread_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(StoreError::query)?;
            Ok(id.unwrap_or_default())
        })
    }

    /// 按时间正序列出 anchor 所在会话的邮件(跨文件夹), 最多 limit 封。
    /// anchor 是界面上代表会话的那封: 它不在回收站/垃圾邮件里时, 只在那里的往来不列出
    /// (否则刚删掉的邮件仍留在展开区, 看起来像没删掉); 它本身在回收站里时全部列出。
    pub fn thread_emails(
        &self,
        account_id: &str,
        anchor_id: &str,
        limit: usize,
    ) -> StoreResult<Vec<EmailSummary>> {
        self.read(|db| {
            query_summaries(
                db,
                &format!(
                    "SELECT {}
                     FROM emails a
                     JOIN emails e ON e.account_id = a.account_id AND e.thread_id = a.thread_id
                     WHERE a.account_id = ?1 AND a.id = ?2 AND a.thread_id != ''
                       AND ({} OR NOT {})
                     ORDER BY e.received_at ASC
                     LIMIT ?3",
                    *SUMMARY_COLUMNS,
                    discarded_sql("a"),
                    discarded_sql("e")
                ),
                params![account_id, anchor_id, count(limit)],
            )
        })
    }

    /// 读单封邮件的完整信息。正文未缓存时 body_fetched 为 false,
    /// 调用方据此决定是否发起一次按需拉取。本地没有时为 [`StoreError::NotFound`]。
    pub fn email(&self, account_id: &str, email_id: &str) -> StoreResult<EmailDetail> {
        self.read(|db| {
            db.query_row(
                &format!(
                    "SELECT e.id, e.thread_id, e.subject, e.from_json, e.received_at,
                            e.preview, e.has_attachment, e.signed, e.size,{},
                            e.to_json, e.cc_json, e.bcc_json, e.reply_to_json,
                            e.blob_id, e.message_id, e.in_reply_to, e.attachments_json,
                            e.body_text, e.body_html, e.body_fetched_at, e.list_unsubscribe,
                            EXISTS (SELECT 1 FROM email_keywords k
                                    WHERE k.account_id = e.account_id AND k.email_id = e.id AND k.keyword = '$mdnsent'),
                            e.body_structure
                     FROM emails e
                     WHERE e.account_id = ?1 AND e.id = ?2",
                    *KEYWORD_FLAGS
                ),
                params![account_id, email_id],
                |row| Ok(detail_from_row(row, account_id)),
            )
            .map_err(StoreError::query)?
        })
    }

    /// 账号内出现过的全部自定义标签。
    pub fn labels(&self, account_id: &str) -> StoreResult<Vec<String>> {
        self.read(|db| {
            super::sql_util::collect_strings(
                db,
                &format!(
                    "SELECT DISTINCT k.keyword FROM email_keywords k
                     WHERE k.account_id = ?1 AND {LABEL_KEYWORD_SQL}
                     ORDER BY k.keyword"
                ),
                [account_id],
            )
        })
    }
}

/// 置顶的邮件, 按收件时间倒序。
///
/// CROSS JOIN 固定从关键字索引出发: 库里没有 ANALYZE 统计, 写成普通 JOIN 时查询规划器为省掉排序
/// 改为按 idx_emails_received 逐封扫整个账号再回查关键字, 万封的收件箱里没有置顶邮件也要几十毫秒。
fn pinned_in_mailbox(
    db: &Connection,
    account_id: &str,
    mailbox_id: &str,
) -> StoreResult<Vec<EmailSummary>> {
    query_summaries(db, &pinned_sql(), params![account_id, mailbox_id])
}

fn pinned_sql() -> String {
    format!(
        "SELECT {}
         FROM email_keywords p
         CROSS JOIN email_mailboxes m
           ON m.account_id = p.account_id AND m.email_id = p.email_id
         CROSS JOIN emails e
           ON e.account_id = p.account_id AND e.id = p.email_id
         WHERE p.account_id = ?1 AND p.keyword = '$pinned' AND m.mailbox_id = ?2
         ORDER BY e.received_at DESC",
        list_columns()
    )
}

fn detail_from_row(row: &Row<'_>, account_id: &str) -> StoreResult<EmailDetail> {
    let get_s = |i: usize| row.get::<_, String>(i).map_err(StoreError::query);
    let body_text: Option<String> = row.get(23).map_err(StoreError::query)?;
    let body_html: Option<String> = row.get(24).map_err(StoreError::query)?;
    let body_fetched_at: Option<i64> = row.get(25).map_err(StoreError::query)?;
    let unsubscribe: Option<String> = row.get(26).map_err(StoreError::query)?;

    let body_text = body_text.unwrap_or_default();
    let mut body_html = body_html.unwrap_or_default();
    // 旧缓存里纯文本邮件的 body_html 是同一份纯文本(见同步器 joinBodyValues 的说明),
    // 当 HTML 渲染会丢掉全部换行。正文不重新拉取, 读的时候顺手丢掉这份假 HTML。
    if body_html == body_text && !looks_like_html(&body_html) {
        body_html.clear();
    }
    let attachments: Option<Vec<Attachment>> =
        serde_json::from_str(&get_s(22)?).map_err(StoreError::Decode)?;

    let mut d = EmailDetail {
        summary: EmailSummary {
            account_id: account_id.to_owned(),
            id: get_s(0)?,
            thread_id: get_s(1)?,
            subject: get_s(2)?,
            from: decode_addresses(&get_s(3)?)?,
            to: decode_addresses(&get_s(15)?)?,
            received_at: go_time::from_unix(row.get(4).map_err(StoreError::query)?),
            preview: get_s(5)?,
            has_attachment: flag(row, 6)?,
            signed: flag(row, 7)?,
            size: row.get(8).map_err(StoreError::query)?,
            attachment_names: Vec::new(),
            code: String::new(),
            is_unread: flag(row, 9)?,
            is_flagged: flag(row, 10)?,
            is_draft: flag(row, 11)?,
            is_pinned: flag(row, 12)?,
            is_completed: flag(row, 13)?,
            labels: split_labels(row.get(14).map_err(StoreError::query)?),
            thread_count: 0,
            draft_count: 0,
            mailbox_ids: Vec::new(),
        },
        cc: decode_addresses(&get_s(16)?)?,
        bcc: decode_addresses(&get_s(17)?)?,
        reply_to: decode_addresses(&get_s(18)?)?,
        blob_id: get_s(19)?,
        message_id: get_s(20)?,
        in_reply_to: get_s(21)?,
        attachments: attachments.unwrap_or_default(),
        body_text,
        body_html,
        body_fetched: body_fetched_at.is_some(),
        // 存的是空串表示检查过、没有退订头; 读不懂的同样当作没有, 与 Go 忽略解码错误一致。
        unsubscribe: unsubscribe.map(|raw| serde_json::from_str(&raw).unwrap_or_default()),
        mdn_sent: flag(row, 27)?,
    };
    // 旧版本缓存的正文丢了夹在文字之间的图片 (见同步器的 inline_media_html), 附件清单里也没有。
    // 当作没拉过正文, 让调用方重新拉一次; 拉完图片进了附件清单, 下次就不再满足条件。
    let structure: Option<String> = row.get(28).map_err(StoreError::query)?;
    if d.body_fetched
        && missing_inline_media(structure.as_deref().unwrap_or_default(), &d.attachments)
    {
        d.body_fetched = false;
    }
    d.fill_code(&otp::extract);
    Ok(d)
}

/// 缓存的 bodyStructure 里判断内嵌图片需要的字段。
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct StructurePart {
    part_id: String,
    #[serde(rename = "type")]
    kind: String,
    disposition: String,
    sub_parts: Vec<StructurePart>,
}

/// 结构树里有没有附件清单缺少的内联图片。
///
/// 看 multipart/mixed 这类容器里直接放着的图片, 以及整封只有一张图片的邮件: RFC 8621 把它们放进 textBody 与
/// htmlBody 而不是 attachments; multipart/related 里的图片由 HTML 以 cid 引用,
/// 本来就在 attachments 里。
fn missing_inline_media(structure: &str, atts: &[Attachment]) -> bool {
    if structure.is_empty() || !structure.to_lowercase().contains("image/") {
        return false;
    }
    let Ok(root) = serde_json::from_str::<StructurePart>(structure) else {
        return false;
    };
    let have: std::collections::HashSet<&str> = atts.iter().map(|a| a.part_id.as_str()).collect();
    // 整封邮件就是一张图片 (没有 multipart 容器): 同样只进 textBody / htmlBody。
    if root.kind.to_lowercase().starts_with("image/") {
        return !root.disposition.eq_ignore_ascii_case("attachment")
            && !root.part_id.is_empty()
            && !have.contains(root.part_id.as_str());
    }
    fn walk(p: &StructurePart, have: &std::collections::HashSet<&str>) -> bool {
        let container = p.kind.to_lowercase();
        for c in &p.sub_parts {
            let kind = c.kind.to_lowercase();
            if kind.starts_with("multipart/") {
                if walk(c, have) {
                    return true;
                }
                continue;
            }
            if container == "multipart/related" || container == "multipart/alternative" {
                continue;
            }
            if kind.starts_with("image/")
                && !c.disposition.eq_ignore_ascii_case("attachment")
                && !c.part_id.is_empty()
                && !have.contains(c.part_id.as_str())
            {
                return true;
            }
        }
        false
    }
    walk(&root, &have)
}

/// 判断文本里有没有成形的 HTML 标签。写得严是为了不把纯文本误判成 HTML:
/// "<zn@czl.net>"、"<https://…>" 与 "a < b" 都不算标签。
///
/// 等价于 Go 版的正则 `<(?:/[a-zA-Z]|!--|[a-zA-Z][a-zA-Z0-9]*(?:\s[^<>]*)?/?>)`。
pub(super) fn looks_like_html(s: &str) -> bool {
    let b = s.as_bytes();
    b.iter()
        .enumerate()
        .filter(|&(_, &c)| c == b'<')
        .any(|(i, _)| tag_at(&b[i + 1..]))
}

/// `rest` 是 `<` 之后的内容, 判断这里是否开始一个标签。
fn tag_at(rest: &[u8]) -> bool {
    match rest {
        [b'/', c, ..] if c.is_ascii_alphabetic() => true,
        [b'!', b'-', b'-', ..] => true,
        [c, tail @ ..] if c.is_ascii_alphabetic() => {
            let name_end = tail
                .iter()
                .position(|c| !c.is_ascii_alphanumeric())
                .unwrap_or(tail.len());
            match &tail[name_end..] {
                [b'>', ..] | [b'/', b'>', ..] => true,
                // RE2 的 \s: 空格、\t、\n、\f、\r。之后到下一个 < 或 > 之前可以是任何字符。
                [b' ' | b'\t' | b'\n' | b'\x0c' | b'\r', attrs @ ..] => attrs
                    .iter()
                    .find(|&&c| c == b'<' || c == b'>')
                    .is_some_and(|&c| c == b'>'),
                _ => false,
            }
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::looks_like_html;
    use crate::store::{
        email::{Email, upsert_emails},
        mailbox::upsert_mailboxes,
        test_util::{at, boxes, ids, mail, pinned_batch},
        testing,
    };

    /// 置顶的邮件排在最前, 分页 offset 按合并后的顺序计, 不重复不遗漏。
    #[test]
    fn emails_by_mailbox_pinned_first() {
        let (s, _dir) = testing::open();
        s.write(|tx| upsert_emails(tx, "acc", &pinned_batch()))
            .unwrap();
        let mut got = Vec::new();
        for offset in (0..10).step_by(2) {
            for e in s.emails_by_mailbox("acc", "inbox", 2, offset).unwrap() {
                assert_eq!(e.is_pinned, e.id == "c" || e.id == "e", "{} pinned", e.id);
                got.push(e.id);
            }
        }
        assert_eq!(got.join(" "), "c e a b d");
    }

    /// 找置顶邮件从关键字索引出发, 不按时间扫整个账号 (没有 ANALYZE 统计时规划器曾这样选)。
    #[test]
    fn pinned_lookup_starts_from_keyword_index() {
        let (s, _dir) = testing::open();
        let plan: Vec<String> = s
            .read(|db| {
                let sql = format!(
                    "EXPLAIN QUERY PLAN {}",
                    super::pinned_sql()
                        .replace("?1", "'acc'")
                        .replace("?2", "'inbox'")
                );
                let mut stmt = db.prepare(&sql).unwrap();
                let rows = stmt
                    .query_map([], |r| r.get::<_, String>(3))
                    .unwrap()
                    .collect::<Result<Vec<_>, _>>()
                    .unwrap();
                Ok(rows)
            })
            .unwrap();
        let first = plan
            .iter()
            .find(|l| l.starts_with("SEARCH") || l.starts_with("SCAN"));
        assert!(
            first.is_some_and(|l| l.contains("idx_email_keywords_kw")),
            "{plan:?}"
        );
    }

    /// 收件箱里的会话不列出、不计入已删到回收站的往来; 从回收站里看时全部列出。
    #[test]
    fn thread_excludes_discarded() {
        let (s, _dir) = testing::open();
        let mailboxes = boxes(&[
            ("inbox", "Inbox", "inbox"),
            ("sent", "Sent", "sent"),
            ("trash", "Trash", "trash"),
        ]);
        let in_thread = |id: &str, mailbox: &str, i: i64| Email {
            thread_id: "t".into(),
            ..mail(id, &[mailbox], at(i), &[])
        };
        let msgs = [
            in_thread("q", "inbox", 0),
            in_thread("r1", "sent", 1),
            in_thread("r2", "trash", 2),
            in_thread("r3", "trash", 3),
        ];
        s.write(|tx| {
            upsert_mailboxes(tx, "acc", &mailboxes)?;
            upsert_emails(tx, "acc", &msgs)
        })
        .unwrap();

        let thread = |anchor: &str| ids(&s.thread_emails("acc", anchor, 100).unwrap());
        assert_eq!(thread("q"), ["q", "r1"], "from inbox");
        assert_eq!(thread("r2").len(), 4, "from trash");

        let count =
            |mailbox: &str| s.emails_by_mailbox("acc", mailbox, 10, 0).unwrap()[0].thread_count;
        assert_eq!(count("inbox"), 2, "inbox thread count");
        assert_eq!(count("trash"), 4, "trash thread count");

        assert_eq!(s.latest_in_thread("acc", "t").unwrap(), "r1");
    }

    /// 会话行带上会话里的草稿数 (跨文件夹); 删到回收站的草稿与 thread_count 一样不算, 从回收站里看时都算。
    #[test]
    fn thread_draft_count() {
        let (s, _dir) = testing::open();
        let mailboxes = boxes(&[
            ("inbox", "Inbox", "inbox"),
            ("drafts", "Drafts", "drafts"),
            ("trash", "Trash", "trash"),
        ]);
        let draft: &[&str] = &["$draft", "$seen"];
        let in_thread = |id: &str, thread: &str, mailbox: &str, i: i64, kw: &[&str]| Email {
            thread_id: thread.into(),
            ..mail(id, &[mailbox], at(i), kw)
        };
        let msgs = [
            in_thread("q", "t", "inbox", 0, &[]),
            in_thread("d1", "t", "drafts", 1, draft),
            in_thread("d2", "t", "drafts", 2, draft),
            in_thread("d3", "t", "trash", 3, draft),
            in_thread("other", "u", "inbox", 4, &[]),
        ];
        s.write(|tx| {
            upsert_mailboxes(tx, "acc", &mailboxes)?;
            upsert_emails(tx, "acc", &msgs)
        })
        .unwrap();

        let drafts = |mailbox: &str| -> HashMap<String, i64> {
            s.emails_by_mailbox("acc", mailbox, 10, 0)
                .unwrap()
                .into_iter()
                .map(|e| (e.id, e.draft_count))
                .collect()
        };
        let inbox = drafts("inbox");
        assert_eq!((inbox["q"], inbox["other"]), (2, 0), "inbox draft counts");
        let in_drafts = drafts("drafts");
        assert_eq!(
            (in_drafts["d1"], in_drafts["d2"]),
            (2, 2),
            "drafts draft counts"
        );
        assert_eq!(drafts("trash")["d3"], 3, "trash draft counts");

        let by_id = s.emails_by_ids("acc", &["q".to_owned()]).unwrap();
        assert_eq!(by_id.len(), 1);
        assert_eq!(by_id[0].draft_count, 2, "by ids");
    }

    #[test]
    fn looks_like_html_cases() {
        let html = [
            "<p>hi</p>",
            "<div class=\"a\">x</div>",
            "<br/>",
            "<!-- c -->",
            "x<BR>y",
        ];
        let text = [
            "",
            "hi",
            "reply to <zn@czl.net>",
            "see <https://czl.net>",
            "if a < b then c",
            "1 <2> 3",
        ];
        for s in html {
            assert!(looks_like_html(s), "{s:?} should look like HTML");
        }
        for s in text {
            assert!(!looks_like_html(s), "{s:?} should not look like HTML");
        }
    }
}

#[cfg(test)]
mod inline_media_tests {
    use super::*;

    fn att(part: &str) -> Attachment {
        Attachment {
            blob_id: String::new(),
            part_id: part.into(),
            name: String::new(),
            kind: String::new(),
            size: 0,
            cid: String::new(),
            inline: true,
        }
    }

    #[test]
    fn test_missing_inline_media() {
        let iphone = r#"{"type":"multipart/mixed","subParts":[{"partId":"1","type":"text/plain"},{"partId":"2","type":"image/png","disposition":"inline"},{"partId":"3","type":"text/plain"}]}"#;
        let related = r#"{"type":"multipart/related","subParts":[{"partId":"1","type":"text/html"},{"partId":"2","type":"image/png","cid":"logo@x"}]}"#;
        let attached = r#"{"type":"multipart/mixed","subParts":[{"partId":"1","type":"text/plain"},{"partId":"2","type":"image/png","disposition":"attachment"}]}"#;
        assert!(missing_inline_media(iphone, &[]));
        assert!(!missing_inline_media(iphone, &[att("2")]));
        assert!(!missing_inline_media(related, &[]));
        assert!(!missing_inline_media(attached, &[]));
        assert!(!missing_inline_media("", &[]));
        assert!(!missing_inline_media(r#"{"type":"image/png""#, &[]));
        // 整封就是一张图片的邮件。
        let single = r#"{"partId":"1","type":"image/jpeg"}"#;
        assert!(missing_inline_media(single, &[]));
        assert!(!missing_inline_media(single, &[att("1")]));
    }
}
