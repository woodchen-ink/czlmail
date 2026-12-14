//! 转成阅读栏用的邮件详情。
//!
//! 字段与 JSON 写法照 Go 的 `store.EmailDetail` (内嵌 `EmailSummary`)。缓存层的邮件类型还没移植,
//! 先在这里定义同样形状的结构; 缓存层移植后应改为直接产出那边的类型。

use jiff::Timestamp;
use serde::Serialize;

use super::{Address, Message, is_signature_part};

/// 阅读视图的邮件, JSON 与 Go 的 `store.EmailDetail` 逐字段相同。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Detail {
    pub account_id: String,
    pub id: String,
    pub thread_id: String,
    pub subject: String,
    pub from: Vec<Address>,
    pub to: Vec<Address>,
    #[serde(serialize_with = "crate::go_time::serialize")]
    pub received_at: Option<Timestamp>,
    pub preview: String,
    pub has_attachment: bool,
    pub signed: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachment_names: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub code: String,
    pub size: i64,
    pub is_unread: bool,
    pub is_flagged: bool,
    pub is_draft: bool,
    pub is_pinned: bool,
    pub is_completed: bool,
    /// Go 里是 nil 切片, JSON 为 null。
    pub labels: Option<Vec<String>>,
    pub thread_count: i64,
    pub draft_count: i64,
    #[serde(rename = "mailboxIds", skip_serializing_if = "Vec::is_empty")]
    pub mailbox_ids: Vec<String>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub blob_id: String,
    pub message_id: String,
    pub in_reply_to: String,
    pub attachments: Vec<Attachment>,
    pub body_text: String,
    pub body_html: String,
    pub body_fetched: bool,
    /// List-Unsubscribe 解析结果; `None` (JSON null) 表示还没检查过。
    pub unsubscribe: Option<Unsubscribe>,
    pub mdn_sent: bool,
}

/// 附件清单的一项, JSON 与 Go 的 `store.Attachment` 相同。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub blob_id: String,
    pub part_id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub content_type: String,
    pub size: i64,
    /// 非空的是内嵌在 HTML 正文里的图片 (cid: 引用), 界面上不单独列出。
    pub cid: String,
    pub inline: bool,
}

/// 退订方式 (RFC 2369 / RFC 8058), JSON 与 Go 的 `store.Unsubscribe` 相同。三项都为空表示没有退订头。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Unsubscribe {
    pub http: String,
    pub mailto: String,
    pub one_click: bool,
    pub receipt_to: String,
}

impl Message {
    /// 转成阅读栏用的邮件详情。`id` 是邮件的本地标识, `blob_id(i)` 给出第 i 个部件的标识, `raw` 是原文的标识。
    pub fn detail(
        &self,
        account_id: &str,
        id: &str,
        raw: &str,
        blob_id: impl Fn(usize) -> String,
    ) -> Detail {
        let mut d = Detail {
            account_id: account_id.to_owned(),
            id: id.to_owned(),
            subject: self.subject.clone(),
            from: self.from.clone(),
            to: self.to.clone(),
            received_at: self.date,
            preview: preview(&self.text),
            signed: self.signed,
            size: i64::try_from(self.raw.len()).unwrap_or(i64::MAX),
            cc: self.cc.clone(),
            bcc: self.bcc.clone(),
            reply_to: self.reply_to.clone(),
            blob_id: raw.to_owned(),
            message_id: self.message_id.clone(),
            in_reply_to: self.in_reply_to.clone(),
            body_text: self.text.clone(),
            body_html: self.html.clone(),
            body_fetched: true,
            attachments: Vec::with_capacity(self.parts.len()),
            // 文件里的邮件没有地方记 $mdnsent, 也不该替它发已读回执。
            mdn_sent: true,
            ..Detail::default()
        };
        for (i, p) in self.parts.iter().enumerate() {
            d.attachments.push(Attachment {
                blob_id: blob_id(i),
                part_id: String::new(),
                name: p.name.clone(),
                content_type: p.content_type.clone(),
                size: i64::try_from(p.data.len()).unwrap_or(i64::MAX),
                cid: p.cid.clone(),
                inline: p.inline,
            });
            if !p.inline && !is_signature_part(&p.content_type) {
                d.has_attachment = true;
                if !p.name.is_empty() {
                    d.attachment_names.push(p.name.clone());
                }
            }
        }
        d
    }
}

/// 摘要: 空白合并成一个空格, 最多 200 个字符。
fn preview(text: &str) -> String {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.chars().take(200).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_json_matches_go_field_names() {
        let d = Detail::default();
        let v = serde_json::to_value(&d).expect("json");
        assert_eq!(v["receivedAt"], crate::go_time::ZERO);
        assert!(v["labels"].is_null());
        assert!(v["unsubscribe"].is_null());
        assert!(v.get("attachmentNames").is_none());
        assert!(v.get("code").is_none());
        assert!(v.get("mailboxIds").is_none());
        for key in [
            "accountId",
            "threadId",
            "hasAttachment",
            "isUnread",
            "threadCount",
            "draftCount",
            "replyTo",
            "blobId",
            "messageId",
            "inReplyTo",
            "bodyText",
            "bodyHtml",
            "bodyFetched",
            "mdnSent",
        ] {
            assert!(v.get(key).is_some(), "missing {key}");
        }
        let a = serde_json::to_value(Attachment::default()).expect("json");
        assert!(a.get("type").is_some() && a.get("partId").is_some());
        let addr = serde_json::to_value(Address::default()).expect("json");
        assert_eq!(addr, serde_json::json!({}));
    }

    #[test]
    fn preview_limits_to_200_chars() {
        let long = "字 ".repeat(300);
        let p = preview(&long);
        assert_eq!(p.chars().count(), 200);
        assert_eq!(preview(" a \n\t b "), "a b");
    }
}
