//! 按需拉取正文与退订信息。

use super::wire::{BodyPart, Header, WireEmail};
use super::{SyncError, SyncResult, Syncer};
use crate::htmltext;
use crate::jmap::{Call, DataType, GetResponse, Request};
use crate::store::{self, Attachment, Unsubscribe};

/// 单封邮件取回的正文上限。
///
/// 营销邮件的 HTML 正文动辄几 MB, 而阅读窗格根本渲染不完。截断后仍然可读,
/// 需要完整原文的场景走下载 blob, 不走这条路径。
const MAX_BODY_BYTES: u64 = 1 << 20;

/// 一次请求取回的正文封数。正文单封上限 1 MiB, 批次过大会让单个响应动辄十几 MB。
const BODY_BATCH: usize = 10;

impl Syncer {
    /// 按需拉取单封邮件的正文并写入缓存。
    ///
    /// 只在用户真正打开某封邮件时调用。元数据同步刻意不带正文, 否则一次增量同步
    /// 会从几十 KB 膨胀到几十 MB。
    pub async fn fetch_body(&self, account_id: &str, email_id: &str) -> SyncResult<()> {
        let n = self
            .fetch_bodies(account_id, &[email_id.to_owned()])
            .await?;
        if n == 0 {
            return Err(SyncError::Unhandled("email not found on server"));
        }
        Ok(())
    }

    /// 批量拉取正文并写入缓存, 返回实际写入的封数。用于打开邮件与后台预取。
    pub async fn fetch_bodies(&self, account_id: &str, email_ids: &[String]) -> SyncResult<usize> {
        let mut written = 0;
        for batch in email_ids.chunks(BODY_BATCH) {
            let mut req = Request::new();
            let h = req.invoke(
                Call::get(DataType::Email, &self.server(account_id))
                    .ids(batch.to_vec())
                    .properties([
                        "id",
                        "bodyStructure",
                        "textBody",
                        "htmlBody",
                        "bodyValues",
                        "attachments",
                        "headers",
                    ])
                    .arg("fetchTextBodyValues", true)
                    .arg("fetchHTMLBodyValues", true)
                    .arg("maxBodyValueBytes", MAX_BODY_BYTES),
            );
            let resp = self.call(&req).await?;
            let got: GetResponse<WireEmail> = resp.get(&h).map_err(SyncError::Request)?;
            let rows: Vec<BodyRow> = got.list.iter().map(BodyRow::from_email).collect();
            let n = rows.len();
            let account = account_id.to_owned();
            self.write(move |tx| {
                for r in &rows {
                    store::set_email_content(
                        tx,
                        &account,
                        &r.id,
                        &r.text,
                        &r.html,
                        &r.structure,
                        &r.attachments,
                    )?;
                    store::set_email_unsubscribe(tx, &account, &r.id, &r.unsubscribe)?;
                }
                Ok(())
            })
            .await?;
            written += n;
        }
        Ok(written)
    }

    /// 只取邮件头来补齐退订信息, 用于正文在加这项功能之前就已缓存的邮件。
    pub async fn fetch_list_headers(
        &self,
        account_id: &str,
        email_id: &str,
    ) -> SyncResult<Unsubscribe> {
        let mut req = Request::new();
        let h = req.invoke(
            Call::get(DataType::Email, &self.server(account_id))
                .ids(vec![email_id.to_owned()])
                .properties(["id", "headers"]),
        );
        let resp = self.call(&req).await?;
        let got: GetResponse<WireEmail> = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("email not found on server"))?;
        let Some(first) = got.list.first() else {
            return Err(SyncError::Unhandled("email not found on server"));
        };
        let u = parse_unsubscribe(&first.headers);
        let (account, id, saved) = (account_id.to_owned(), email_id.to_owned(), u.clone());
        self.write(move |tx| store::set_email_unsubscribe(tx, &account, &id, &saved))
            .await?;
        Ok(u)
    }
}

/// 一封邮件要落库的正文与附件清单。
struct BodyRow {
    id: String,
    text: String,
    html: String,
    structure: String,
    attachments: Vec<Attachment>,
    unsubscribe: Unsubscribe,
}

impl BodyRow {
    fn from_email(msg: &WireEmail) -> Self {
        let structure = msg
            .body_structure
            .as_ref()
            .and_then(|bs| crate::gojson::to_string(bs).ok())
            .unwrap_or_else(|| "{}".to_owned());
        let (text, html) = bodies(msg);
        Self {
            id: msg.id.clone(),
            text,
            html,
            structure,
            attachments: to_store_attachments(&msg.attachments),
            unsubscribe: parse_unsubscribe(&msg.headers),
        }
    }
}

/// 取出要落库的纯文本与 HTML 正文。
///
/// 两列都按部件类型取: JMAP 在缺少某一种时会拿另一种顶替 (见 [`join_body_values`])。
/// 邮件只有 HTML 时, body_text 由 HTML 转换得到 —— 这一列是 FTS 索引的内容,
/// 直接存 HTML 源码等于把标签和内联样式一起搜进去; 喂给模型的正文也取这一列。
fn bodies(msg: &WireEmail) -> (String, String) {
    let mut text = join_body_values(msg, &msg.text_body, "text/plain");
    let html = join_body_values(msg, &msg.html_body, "text/html");
    if text.is_empty() && !html.is_empty() {
        text = htmltext::convert(&html);
    }
    (text, html)
}

/// 把 JMAP 的 attachments 属性转成存储形态。
///
/// JMAP 的 attachments 包含"不属于正文"的全部部件, 其中有内嵌在 HTML 里的
/// cid 图片。它们要保留 (正文渲染时需要按 cid 找到 blob), 但标为 inline,
/// 界面据此不在附件栏里重复列出。
fn to_store_attachments(parts: &[Option<BodyPart>]) -> Vec<Attachment> {
    parts
        .iter()
        .flatten()
        .filter(|p| !p.blob_id.is_empty())
        .map(|p| {
            let cid = p.cid.trim_matches(|c| c == '<' || c == '>').to_owned();
            Attachment {
                blob_id: p.blob_id.clone(),
                part_id: p.part_id.clone(),
                name: p.name.clone(),
                kind: p.kind.to_lowercase(),
                size: i64::try_from(p.size).unwrap_or(i64::MAX),
                inline: !cid.is_empty() && p.disposition != "attachment",
                cid,
            }
        })
        .collect()
}

/// 按 parts 给出的顺序拼接正文片段, `only_type` 非空时只收该类型的部件。
///
/// JMAP 把正文拆成若干 part, bodyValues 以 partId 为键单独返回。一封邮件的
/// textBody 可能由多段组成 (例如正文加签名), 只取第一段会丢内容。
///
/// htmlBody 必须按类型过滤: RFC 8621 规定邮件没有 text/html 部件时, 服务器在
/// htmlBody 里返回 text/plain 部件。照单全收会把纯文本邮件当 HTML 渲染 ——
/// 换行被 HTML 折叠成一整段, 正是 GitHub 这类纯文本通知邮件"丢格式"的原因。
fn join_body_values(msg: &WireEmail, parts: &[Option<BodyPart>], only_type: &str) -> String {
    let mut out = String::new();
    for part in parts.iter().flatten() {
        if part.part_id.is_empty() {
            continue;
        }
        if !only_type.is_empty() && !part.kind.eq_ignore_ascii_case(only_type) {
            continue;
        }
        let Some(Some(val)) = msg.body_values.get(&part.part_id) else {
            continue;
        };
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&val.value);
    }
    out
}

/// 从原始邮件头解析 List-Unsubscribe 与 List-Unsubscribe-Post。
/// 只接受 https (或 http) 与 mailto 两种地址; 一键退订 (RFC 8058) 要求 https。
pub fn parse_unsubscribe(headers: &[Header]) -> Unsubscribe {
    let mut u = Unsubscribe::default();
    let mut post = false;
    for h in headers {
        match h.name.to_lowercase().as_str() {
            "list-unsubscribe" => {
                for part in unfold(&h.value).split(',') {
                    let v = part.trim();
                    let v = v.strip_prefix('<').unwrap_or(v);
                    let v = v.strip_suffix('>').unwrap_or(v);
                    let lower = v.to_lowercase();
                    if u.http.is_empty()
                        && (lower.starts_with("https://") || lower.starts_with("http://"))
                    {
                        v.clone_into(&mut u.http);
                    } else if u.mailto.is_empty() && lower.starts_with("mailto:") {
                        v.clone_into(&mut u.mailto);
                    }
                }
            }
            "disposition-notification-to" => {
                if u.receipt_to.is_empty() {
                    u.receipt_to = receipt_address(&unfold(&h.value));
                }
            }
            "list-unsubscribe-post" => {
                post = unfold(&h.value)
                    .to_lowercase()
                    .contains("list-unsubscribe=one-click");
            }
            _ => {}
        }
    }
    u.one_click = post && u.http.to_lowercase().starts_with("https://");
    u
}

/// 把折行与连续空白合成一个空格 (同 Go 的 `strings.Join(strings.Fields(v), " ")`)。
pub(super) fn unfold(v: &str) -> String {
    v.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// 从 "Name <addr>" 或裸地址里取出邮箱。
pub(super) fn receipt_address(v: &str) -> String {
    let mut v = v;
    if let Some(i) = v.rfind('<') {
        let rest = v.get(i..).unwrap_or_default();
        if let Some(j) = rest.find('>').filter(|j| *j > 0) {
            v = v.get(i + 1..i + j).unwrap_or_default();
        }
    }
    let v = v.split(',').next().unwrap_or_default().trim();
    if !v.contains('@') || v.contains([' ', '<', '>']) {
        return String::new();
    }
    v.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syncer::wire::BodyValue;

    fn value(v: &str) -> Option<BodyValue> {
        Some(BodyValue { value: v.into() })
    }

    fn body_part(id: &str, kind: &str) -> Option<BodyPart> {
        Some(BodyPart {
            part_id: id.into(),
            kind: kind.into(),
            ..BodyPart::default()
        })
    }

    // 纯文本邮件没有 text/html 部件时, 服务器会把 text/plain 部件放进 htmlBody。
    // 取到的 HTML 必须为空, 否则界面会按 HTML 渲染, 换行全被折叠。
    #[test]
    fn test_join_body_values_skips_plain_text_in_html_body() {
        let msg = WireEmail {
            text_body: vec![body_part("1", "text/plain")],
            html_body: vec![body_part("1", "text/plain")],
            body_values: [("1".to_owned(), value("第一行\n第二行"))].into(),
            ..WireEmail::default()
        };
        assert_eq!(join_body_values(&msg, &msg.text_body, ""), "第一行\n第二行");
        assert_eq!(join_body_values(&msg, &msg.html_body, "text/html"), "");
    }

    #[test]
    fn test_join_body_values_joins_html_parts() {
        let msg = WireEmail {
            html_body: vec![
                body_part("1", "text/html"),
                body_part("2", "image/png"),
                body_part("3", "TEXT/HTML"),
            ],
            body_values: [
                ("1".to_owned(), value("<p>正文</p>")),
                ("2".to_owned(), value("二进制")),
                ("3".to_owned(), value("<p>签名</p>")),
            ]
            .into(),
            ..WireEmail::default()
        };
        assert_eq!(
            join_body_values(&msg, &msg.html_body, "text/html"),
            "<p>正文</p>\n<p>签名</p>"
        );
    }

    #[test]
    fn test_parse_unsubscribe() {
        let cases = [
            (vec![], Unsubscribe::default()),
            (
                vec![
                    Header::new(
                        "List-Unsubscribe",
                        " <mailto:u@list.example?subject=unsub>,\r\n <https://list.example/u/1>",
                    ),
                    Header::new("List-Unsubscribe-Post", " List-Unsubscribe=One-Click"),
                ],
                Unsubscribe {
                    http: "https://list.example/u/1".into(),
                    mailto: "mailto:u@list.example?subject=unsub".into(),
                    one_click: true,
                    ..Unsubscribe::default()
                },
            ),
            // 一键退订只接受 https。
            (
                vec![
                    Header::new("list-unsubscribe", "<http://list.example/u>"),
                    Header::new("List-Unsubscribe-Post", "List-Unsubscribe=One-Click"),
                ],
                Unsubscribe {
                    http: "http://list.example/u".into(),
                    ..Unsubscribe::default()
                },
            ),
        ];
        for (i, (headers, want)) in cases.into_iter().enumerate() {
            assert_eq!(parse_unsubscribe(&headers), want, "case {i}");
        }
    }

    #[test]
    fn test_receipt_address() {
        for (input, want) in [
            ("Alice <alice@example.com>", "alice@example.com"),
            ("bob@example.com", "bob@example.com"),
            ("not an address", ""),
        ] {
            assert_eq!(receipt_address(input), want, "{input:?}");
        }
    }

    #[test]
    fn test_to_store_attachments() {
        let parts = vec![
            Some(BodyPart {
                blob_id: "b1".into(),
                kind: "Image/PNG".into(),
                cid: "<logo@x>".into(),
                disposition: "inline".into(),
                ..BodyPart::default()
            }),
            None,
            Some(BodyPart {
                blob_id: String::new(),
                ..BodyPart::default()
            }),
            Some(BodyPart {
                blob_id: "b2".into(),
                kind: "application/pdf".into(),
                cid: "x".into(),
                disposition: "attachment".into(),
                ..BodyPart::default()
            }),
        ];
        let got = to_store_attachments(&parts);
        assert_eq!(got.len(), 2);
        assert_eq!(
            (got[0].kind.as_str(), got[0].cid.as_str(), got[0].inline),
            ("image/png", "logo@x", true)
        );
        assert!(!got[1].inline);
    }

    #[test]
    fn test_bodies_html_only_converts_to_text() {
        let msg = WireEmail {
            html_body: vec![body_part("1", "text/html")],
            body_values: [("1".to_owned(), value("<p>你好</p>"))].into(),
            ..WireEmail::default()
        };
        let (text, html) = bodies(&msg);
        assert_eq!(html, "<p>你好</p>");
        assert_eq!(text, htmltext::convert("<p>你好</p>"));
    }
}
