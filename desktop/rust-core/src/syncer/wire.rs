//! 邮件对象 (RFC 8621 Email) 在线路上的形态。属性按请求的 properties 变化, 没请求的为零值。
//!
//! 序列化与 go-jmap 的结构体一致 (零值字段省略), `body_structure` 列存的就是它序列化后的 JSON。

use std::collections::BTreeMap;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::gojson::null_default;
use crate::jmap::EmailAddress;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireEmail {
    #[serde(default, deserialize_with = "null_default")]
    pub id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub blob_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub thread_id: String,
    #[serde(default, deserialize_with = "null_default")]
    pub mailbox_ids: BTreeMap<String, bool>,
    #[serde(default, deserialize_with = "null_default")]
    pub keywords: BTreeMap<String, bool>,
    #[serde(default, deserialize_with = "null_default")]
    pub size: u64,
    #[serde(default)]
    pub received_at: Option<Timestamp>,
    #[serde(default)]
    pub sent_at: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub headers: Vec<Header>,
    #[serde(default, deserialize_with = "null_default")]
    pub message_id: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    pub in_reply_to: Vec<String>,
    #[serde(default)]
    pub references: Option<Vec<String>>,
    #[serde(default, deserialize_with = "null_default")]
    pub sender: Vec<Option<EmailAddress>>,
    #[serde(default, deserialize_with = "null_default")]
    pub from: Vec<Option<EmailAddress>>,
    #[serde(default, deserialize_with = "null_default")]
    pub to: Vec<Option<EmailAddress>>,
    #[serde(default, deserialize_with = "null_default")]
    pub cc: Vec<Option<EmailAddress>>,
    #[serde(default, deserialize_with = "null_default")]
    pub bcc: Vec<Option<EmailAddress>>,
    #[serde(default, deserialize_with = "null_default")]
    pub reply_to: Vec<Option<EmailAddress>>,
    #[serde(default, deserialize_with = "null_default")]
    pub subject: String,
    #[serde(default)]
    pub body_structure: Option<BodyPart>,
    #[serde(default, deserialize_with = "null_default")]
    pub body_values: BTreeMap<String, Option<BodyValue>>,
    #[serde(default, deserialize_with = "null_default")]
    pub text_body: Vec<Option<BodyPart>>,
    #[serde(default, deserialize_with = "null_default")]
    pub html_body: Vec<Option<BodyPart>>,
    #[serde(default, deserialize_with = "null_default")]
    pub attachments: Vec<Option<BodyPart>>,
    #[serde(default, deserialize_with = "null_default")]
    pub has_attachment: bool,
    #[serde(default, deserialize_with = "null_default")]
    pub preview: String,
}

/// 邮件头的一行, 值保持原文 (含折行)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct Header {
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub name: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub value: String,
}

impl Header {
    #[cfg(test)]
    pub(crate) fn new(name: &str, value: &str) -> Self {
        Self {
            name: name.to_owned(),
            value: value.to_owned(),
        }
    }
}

/// 邮件的一个部件 (bodyStructure / textBody / htmlBody / attachments 的元素)。
/// 字段顺序与省略规则同 go-jmap 的 `email.BodyPart`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BodyPart {
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub part_id: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub blob_id: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "is_zero"
    )]
    pub size: u64,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub headers: Vec<Header>,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub name: String,
    #[serde(
        rename = "type",
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub kind: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub charset: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub disposition: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub cid: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub language: Vec<String>,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub location: String,
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub sub_parts: Vec<BodyPart>,
}

impl BodyPart {
    #[cfg(test)]
    pub(crate) fn typed(kind: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            ..Self::default()
        }
    }
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// bodyValues 的一项。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BodyValue {
    #[serde(default, deserialize_with = "null_default")]
    pub value: String,
    /// 超过 maxBodyValueBytes 被服务器截短。
    #[serde(default, deserialize_with = "null_default")]
    pub is_truncated: bool,
}

/// 把 JMAP 地址列表转成存储形态, 跳过 null。
pub(crate) fn to_store_addresses(list: &[Option<EmailAddress>]) -> Vec<crate::store::Address> {
    list.iter()
        .flatten()
        .map(|a| crate::store::Address {
            name: a.name.clone().unwrap_or_default(),
            email: a.email.clone(),
        })
        .collect()
}
