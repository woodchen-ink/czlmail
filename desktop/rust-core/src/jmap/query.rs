//! /query 的条件与排序。日历、通讯录、文件的条件字段各不相同且还在扩展,
//! 直接传 [`serde_json::Value`]; 邮件的条件用得多, 给一个带类型的写法。

use serde::Serialize;
use serde_json::Value;

/// 排序项 (RFC 8620 §5.5)。`keyword` 是 Email/query 按关键字排序时用的 (RFC 8621 §4.4.2)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Comparator {
    pub property: String,
    pub is_ascending: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyword: Option<String>,
}

impl Comparator {
    pub fn asc(property: &str) -> Self {
        Self::new(property, true)
    }

    pub fn desc(property: &str) -> Self {
        Self::new(property, false)
    }

    fn new(property: &str, is_ascending: bool) -> Self {
        Self {
            property: property.to_owned(),
            is_ascending,
            collation: None,
            keyword: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum FilterOperator {
    And,
    Or,
    Not,
}

/// Email/query 的条件 (RFC 8621 §4.4.1), 没设的字段不发。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailFilterCondition {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_mailbox: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_mailbox_other_than: Option<Vec<String>>,
    /// UTCDate, 如 `2026-01-01T00:00:00Z`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_in_thread_have_keyword: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub some_in_thread_have_keyword: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub none_in_thread_have_keyword: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_keyword: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_keyword: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_attachment: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bcc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// `[头名]` 或 `[头名, 值]`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub header: Option<Vec<String>>,
}

/// 条件或条件的组合。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum EmailFilter {
    Condition(Box<EmailFilterCondition>),
    Operator {
        operator: FilterOperator,
        conditions: Vec<EmailFilter>,
    },
}

impl EmailFilter {
    pub fn and(conditions: Vec<EmailFilter>) -> Self {
        Self::Operator {
            operator: FilterOperator::And,
            conditions,
        }
    }

    pub fn or(conditions: Vec<EmailFilter>) -> Self {
        Self::Operator {
            operator: FilterOperator::Or,
            conditions,
        }
    }

    pub fn not(conditions: Vec<EmailFilter>) -> Self {
        Self::Operator {
            operator: FilterOperator::Not,
            conditions,
        }
    }
}

impl From<EmailFilterCondition> for EmailFilter {
    fn from(condition: EmailFilterCondition) -> Self {
        Self::Condition(Box::new(condition))
    }
}

// 这几个类型只有字符串、数字、布尔与它们的列表, 序列化成 Value 不会失败;
// 写成 From 让 `Call::filter` / `Call::sort` 直接收。
impl From<EmailFilter> for Value {
    fn from(filter: EmailFilter) -> Self {
        serde_json::to_value(filter).unwrap_or_default()
    }
}

impl From<EmailFilterCondition> for Value {
    fn from(condition: EmailFilterCondition) -> Self {
        serde_json::to_value(condition).unwrap_or_default()
    }
}

impl From<Comparator> for Value {
    fn from(comparator: Comparator) -> Self {
        serde_json::to_value(comparator).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_email_filter_json() {
        let filter = EmailFilter::and(vec![
            EmailFilterCondition {
                in_mailbox: Some("m1".into()),
                ..Default::default()
            }
            .into(),
            EmailFilter::not(vec![
                EmailFilterCondition {
                    has_keyword: Some("$seen".into()),
                    ..Default::default()
                }
                .into(),
            ]),
        ]);
        assert_eq!(
            Value::from(filter),
            json!({"operator": "AND", "conditions": [
                {"inMailbox": "m1"},
                {"operator": "NOT", "conditions": [{"hasKeyword": "$seen"}]}
            ]})
        );
        assert_eq!(
            Value::from(Comparator::desc("receivedAt")),
            json!({"property": "receivedAt", "isAscending": false})
        );
    }
}
