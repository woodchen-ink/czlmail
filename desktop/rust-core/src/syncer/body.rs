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

    /// 原样重存一封草稿前要向服务器核对的内容: References 头 (本地没存),
    /// 以及缓存的正文是不是被 [`MAX_BODY_BYTES`] 截短过 (截短的重存会丢掉后半段)。
    pub async fn fetch_draft_origin(
        &self,
        account_id: &str,
        email_id: &str,
    ) -> SyncResult<DraftOrigin> {
        let mut req = Request::new();
        let h = req.invoke(
            Call::get(DataType::Email, &self.server(account_id))
                .ids(vec![email_id.to_owned()])
                .properties(["id", "references", "textBody", "htmlBody", "bodyValues"])
                .arg("fetchTextBodyValues", true)
                .arg("fetchHTMLBodyValues", true)
                .arg("maxBodyValueBytes", MAX_BODY_BYTES),
        );
        let resp = self.call(&req).await?;
        let got: GetResponse<WireEmail> = resp.get(&h).map_err(SyncError::Request)?;
        let Some(e) = got.list.into_iter().next() else {
            return Err(SyncError::Unhandled("email not found on server"));
        };
        Ok(DraftOrigin {
            truncated: e.body_values.values().flatten().any(|v| v.is_truncated),
            references: e.references.unwrap_or_default(),
        })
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

/// 见 [`Syncer::fetch_draft_origin`]。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DraftOrigin {
    pub references: Vec<String>,
    pub truncated: bool,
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
        let (text, html, media) = bodies(msg);
        let mut attachments = to_store_attachments(&msg.attachments);
        attachments.extend(media);
        Self {
            id: msg.id.clone(),
            text,
            html,
            structure,
            attachments,
            unsubscribe: parse_unsubscribe(&msg.headers),
        }
    }
}

/// 取出要落库的纯文本与 HTML 正文, 以及要随正文显示的内嵌图片。
///
/// 两列都按部件类型取: JMAP 在缺少某一种时会拿另一种顶替 (见 [`join_body_values`])。
/// 邮件只有 HTML 时, body_text 由 HTML 转换得到 —— 这一列是 FTS 索引的内容,
/// 直接存 HTML 源码等于把标签和内联样式一起搜进去; 喂给模型的正文也取这一列。
///
/// htmlBody 里夹着图片等非文字部件时 (见 [`inline_media_html`]), 第三项是它们的附件条目;
/// 其中画得出的图片以 cid 引用, HTML 正文按部件顺序重新拼出。
fn bodies(msg: &WireEmail) -> (String, String, Vec<Attachment>) {
    let mut text = join_body_values(msg, &msg.text_body, "text/plain");
    let (html, media) = inline_media_html(msg);
    let html = html.unwrap_or_else(|| join_body_values(msg, &msg.html_body, "text/html"));
    if text.is_empty() && !html.is_empty() {
        text = htmltext::convert(&html);
    }
    (text, html, media)
}

/// 处理 htmlBody 里夹着非文字部件的邮件: 返回重新拼出的 HTML (不需要重拼时为 `None`) 与这些部件的附件条目。
///
/// RFC 8621 把 multipart/mixed 里内联显示的图片、音频、视频 (Content-Disposition 不是
/// attachment, 也没有被 HTML 以 cid 引用) 直接放进 textBody 与 htmlBody, 并且
/// 不放进 attachments。iPhone 自带邮件发照片就是这种结构: 文字、照片、文字依次
/// 排列, 照片多半没有 Content-ID。只拼文字部件的话, 照片既不在正文里也不在附件栏里,
/// 用户根本看不到。
///
/// 界面画得出的图片 ([`is_renderable_image`]) 放进正文: 按部件顺序拼出 HTML, text/html 原样,
/// text/plain 转义后保留换行, 图片换成 cid 引用 (没有 Content-ID 的用 partId 生成一个只在本机使用的 cid),
/// 附件条目标为 inline。画不出的 (HEIC、TIFF、音频、视频) 放进正文只是一张裂图, 作为普通附件列在附件栏里。
fn inline_media_html(msg: &WireEmail) -> (Option<String>, Vec<Attachment>) {
    let mut seen: std::collections::HashSet<&str> = msg
        .attachments
        .iter()
        .flatten()
        .map(|a| a.part_id.as_str())
        .collect();
    let mut media = Vec::new();
    // 要在正文里插入 <img> 的部件; 附件清单里已有的不算 (HTML 自己引用它, 或它本来就是附件)。
    let mut shown: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for p in msg.html_body.iter().flatten() {
        if !is_inline_media(p) || !seen.insert(p.part_id.as_str()) {
            continue;
        }
        let renderable = is_renderable_image(&p.kind);
        if renderable {
            shown.insert(p.part_id.as_str());
        }
        media.push(Attachment {
            blob_id: p.blob_id.clone(),
            part_id: p.part_id.clone(),
            name: p.name.clone(),
            kind: p.kind.to_lowercase(),
            size: i64::try_from(p.size).unwrap_or(i64::MAX),
            cid: if renderable {
                inline_part_cid(p)
            } else {
                String::new()
            },
            inline: renderable,
        });
    }
    if shown.is_empty() {
        return (None, media);
    }

    let own = join_body_values(msg, &msg.html_body, "text/html").to_lowercase();
    let mut out = String::new();
    for p in msg.html_body.iter().flatten() {
        if shown.contains(p.part_id.as_str()) {
            let cid = inline_part_cid(p);
            // HTML 部件自己已经引用了这张图, 不再重复插入。
            if own.contains(&format!("cid:{}", cid.to_lowercase())) {
                continue;
            }
            out.push_str(&format!(
                "<div><img src=\"cid:{}\" alt=\"{}\" style=\"max-width:100%;height:auto\"></div>\n",
                html_escape(&cid),
                html_escape(&p.name)
            ));
            continue;
        }
        let Some(Some(val)) = msg.body_values.get(&p.part_id) else {
            continue;
        };
        match p.kind.to_lowercase().as_str() {
            "text/html" => {
                out.push_str(&val.value);
                out.push('\n');
            }
            "text/plain" => {
                out.push_str("<div style=\"white-space:pre-wrap\">");
                out.push_str(&html_escape(&val.value));
                out.push_str("</div>\n");
            }
            _ => {}
        }
    }
    (Some(out), media)
}

/// htmlBody 里的部件是不是随正文内联的非文字内容 (图片、音频、视频)。
fn is_inline_media(p: &BodyPart) -> bool {
    let kind = p.kind.to_lowercase();
    !p.blob_id.is_empty()
        && !p.part_id.is_empty()
        && !kind.starts_with("text/")
        && !kind.starts_with("multipart/")
        && !p.disposition.eq_ignore_ascii_case("attachment")
}

/// WebView 的 `<img>` 画得出的图片类型。HEIC (iPhone 原图)、TIFF (扫描件) 等画不出来。
fn is_renderable_image(kind: &str) -> bool {
    matches!(
        kind.to_lowercase().as_str(),
        "image/jpeg"
            | "image/jpg"
            | "image/pjpeg"
            | "image/png"
            | "image/apng"
            | "image/gif"
            | "image/webp"
            | "image/avif"
            | "image/bmp"
            | "image/svg+xml"
            | "image/x-icon"
            | "image/vnd.microsoft.icon"
    )
}

/// 部件的 Content-ID; 没有时用 partId 生成一个。
fn inline_part_cid(p: &BodyPart) -> String {
    let cid = p.cid.trim_matches(|c| c == '<' || c == '>' || c == ' ');
    if cid.is_empty() {
        format!("czl-part-{}@local", p.part_id)
    } else {
        cid.to_owned()
    }
}

/// 同 Go 的 `html.EscapeString`。
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '"' => out.push_str("&#34;"),
            other => out.push(other),
        }
    }
    out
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
        Some(BodyValue {
            value: v.into(),
            is_truncated: false,
        })
    }

    fn body_part(id: &str, kind: &str) -> Option<BodyPart> {
        Some(BodyPart {
            part_id: id.into(),
            kind: kind.into(),
            ..BodyPart::default()
        })
    }

    fn image_part(id: &str, blob: &str, kind: &str, cid: &str) -> Option<BodyPart> {
        Some(BodyPart {
            part_id: id.into(),
            blob_id: blob.into(),
            kind: kind.into(),
            cid: cid.into(),
            ..BodyPart::default()
        })
    }

    // iPhone 邮件发照片: multipart/mixed 里依次是文字、没有 Content-ID 的图片、文字签名,
    // 没有 HTML 部件。图片只出现在 textBody / htmlBody, 不在 attachments 里。
    #[test]
    fn test_bodies_shows_inline_image_from_mixed() {
        let mut img = image_part("2", "b2", "image/png", "");
        if let Some(p) = img.as_mut() {
            p.disposition = "inline".into();
            p.name = "IMG_0001.PNG".into();
            p.size = 100;
        }
        let parts = vec![
            body_part("1", "text/plain"),
            img,
            body_part("3", "text/plain"),
        ];
        let msg = WireEmail {
            text_body: parts.clone(),
            html_body: parts,
            body_values: [
                ("1".to_owned(), value("Ahoj <svet>")),
                ("3".to_owned(), value("Odoslané z iPhonu")),
            ]
            .into(),
            ..WireEmail::default()
        };
        let (text, html, media) = bodies(&msg);
        assert_eq!(text, "Ahoj <svet>\nOdoslané z iPhonu");
        assert_eq!(
            html,
            "<div style=\"white-space:pre-wrap\">Ahoj &lt;svet&gt;</div>\n\
             <div><img src=\"cid:czl-part-2@local\" alt=\"IMG_0001.PNG\" style=\"max-width:100%;height:auto\"></div>\n\
             <div style=\"white-space:pre-wrap\">Odoslané z iPhonu</div>\n"
        );
        assert_eq!(media.len(), 1);
        assert_eq!(
            (
                media[0].blob_id.as_str(),
                media[0].cid.as_str(),
                media[0].kind.as_str(),
                media[0].inline
            ),
            ("b2", "czl-part-2@local", "image/png", true)
        );
    }

    // HTML 邮件里夹着的图片按原位置插入; 有 Content-ID 时沿用, 已被 HTML 引用的不重复插入。
    #[test]
    fn test_bodies_keeps_image_order_in_html() {
        let msg = WireEmail {
            html_body: vec![
                body_part("1", "text/html"),
                image_part("2", "b2", "image/jpeg", "<photo@x>"),
                image_part("3", "b3", "image/gif", "<logo@x>"),
                body_part("4", "text/html"),
            ],
            body_values: [
                ("1".to_owned(), value("<p>A</p>")),
                ("4".to_owned(), value("<p>B<img src=\"cid:logo@x\"></p>")),
            ]
            .into(),
            ..WireEmail::default()
        };
        let (_, html, media) = bodies(&msg);
        assert_eq!(
            html,
            "<p>A</p>\n\
             <div><img src=\"cid:photo@x\" alt=\"\" style=\"max-width:100%;height:auto\"></div>\n\
             <p>B<img src=\"cid:logo@x\"></p>\n"
        );
        let cids: Vec<&str> = media.iter().map(|m| m.cid.as_str()).collect();
        assert_eq!(cids, ["photo@x", "logo@x"]);
    }

    // 画不出的图片 (iPhone 原图 HEIC、扫描件 TIFF) 与音频不进正文, 作为普通附件列出; 只有这类部件时正文照旧。
    #[test]
    fn test_bodies_lists_unrenderable_media_as_attachments() {
        let msg = WireEmail {
            html_body: vec![
                body_part("1", "text/html"),
                image_part("2", "b2", "image/heic", ""),
                image_part("3", "b3", "audio/mpeg", ""),
            ],
            body_values: [("1".to_owned(), value("<p>A</p>"))].into(),
            ..WireEmail::default()
        };
        let (_, html, media) = bodies(&msg);
        assert_eq!(html, "<p>A</p>");
        let got: Vec<(&str, &str, bool)> = media
            .iter()
            .map(|m| (m.part_id.as_str(), m.cid.as_str(), m.inline))
            .collect();
        assert_eq!(got, [("2", "", false), ("3", "", false)]);

        // 与画得出的图片混在一起时, 只有后者插进正文。
        let msg = WireEmail {
            html_body: vec![
                body_part("1", "text/html"),
                image_part("2", "b2", "image/tiff", ""),
                image_part("3", "b3", "image/jpeg", ""),
            ],
            body_values: [("1".to_owned(), value("<p>A</p>"))].into(),
            ..WireEmail::default()
        };
        let (_, html, media) = bodies(&msg);
        assert_eq!(
            html,
            "<p>A</p>\n<div><img src=\"cid:czl-part-3@local\" alt=\"\" style=\"max-width:100%;height:auto\"></div>\n"
        );
        assert_eq!((media[0].inline, media[1].inline), (false, true));
    }

    // 附件栏里已有的部件 (例如 HTML 以 cid 引用的签名图) 不算夹在正文里的图片, 正文照旧。
    #[test]
    fn test_bodies_ignores_images_already_in_attachments() {
        let img = image_part("2", "b2", "image/png", "<logo@x>");
        let msg = WireEmail {
            html_body: vec![body_part("1", "text/html"), img.clone()],
            attachments: vec![img],
            body_values: [("1".to_owned(), value("<p>A</p>"))].into(),
            ..WireEmail::default()
        };
        let (_, html, media) = bodies(&msg);
        assert_eq!(html, "<p>A</p>");
        assert!(media.is_empty());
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
        let (text, html, _) = bodies(&msg);
        assert_eq!(html, "<p>你好</p>");
        assert_eq!(text, htmltext::convert("<p>你好</p>"));
    }
}
