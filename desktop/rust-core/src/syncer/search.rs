//! 服务端检索: 本地缓存只有首次引导的最近一批与翻过的页, 归档里的旧邮件多半不在本地。

use std::collections::HashSet;

use jiff::Timestamp;
use serde_json::{Map, Value, json};

use super::mail::newest_first;
use super::page::email_query;
use super::{SyncError, SyncResult, Syncer};
use crate::jmap::{QueryResponse, Request};

/// 服务端 Email/query 的条件子集, 各项之间为"且"。零值字段不参与过滤。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EmailFilter {
    pub text: String,
    pub from: String,
    pub to: String,
    pub subject: String,
    pub mailbox_id: String,
    pub after: Option<Timestamp>,
    pub before: Option<Timestamp>,
    /// 为真时才过滤, 不能表达"必须没有"。
    pub unread: bool,
    pub flagged: bool,
    pub has_attachment: bool,
    /// 必须有的关键字 (标签、$completed 等); 与 flagged 同时给时以 flagged 为准。
    pub keyword: String,
    /// 只要已读 ($seen)。
    pub read: bool,
    /// 这些关键字一个都不能有。
    pub not_keywords: Vec<String>,
    /// 排除只在这些文件夹里的邮件 (如垃圾邮件与已删除)。
    pub not_only_in: Vec<String>,
    /// 抄送 (名字或地址) 里要包含的文字。
    pub cc: String,
    /// 正文里要包含的文字。
    pub body: String,
    /// 邮件大小 (字节) 的下限与上限, 0 不限。
    pub min_size: i64,
    pub max_size: i64,
}

impl EmailFilter {
    /// 没有任何条件, 这时查询等于列出整个账号, 调用方应拒绝。
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// 对应的单个 Email/query 条件, 字段顺序同 go-jmap 的 `FilterCondition` (零值省略)。
    fn condition(&self) -> Map<String, Value> {
        let mut cond = Map::new();
        let mut put = |k: &str, v: Value| {
            cond.insert(k.to_owned(), v);
        };
        if !self.mailbox_id.is_empty() {
            put("inMailbox", json!(self.mailbox_id));
        }
        if !self.not_only_in.is_empty() {
            put("inMailboxOtherThan", json!(self.not_only_in));
        }
        if let Some(t) = self.before {
            put("before", json!(utc_date(t)));
        }
        if let Some(t) = self.after {
            put("after", json!(utc_date(t)));
        }
        if self.min_size > 0 {
            put("minSize", json!(self.min_size));
        }
        if self.max_size > 0 {
            put("maxSize", json!(self.max_size));
        }
        let mut has_keyword = "";
        if self.read {
            has_keyword = "$seen";
        }
        if !self.keyword.is_empty() {
            has_keyword = &self.keyword;
        }
        if self.flagged {
            has_keyword = "$flagged";
        }
        if !has_keyword.is_empty() {
            put("hasKeyword", json!(has_keyword));
        }
        if self.unread {
            put("notKeyword", json!("$seen"));
        }
        if self.has_attachment {
            put("hasAttachment", json!(true));
        }
        for (k, v) in [
            ("text", &self.text),
            ("from", &self.from),
            ("to", &self.to),
            ("cc", &self.cc),
            ("subject", &self.subject),
            ("body", &self.body),
        ] {
            if !v.is_empty() {
                put(k, json!(v));
            }
        }
        cond
    }

    /// 完整的条件。一个条件里 hasKeyword、notKeyword 各只能有一个, 放不下的用 AND 接在后面;
    /// 放得下时不用 AND, 少依赖服务器对组合条件的支持。
    pub(crate) fn filter(&self) -> Value {
        let mut cond = self.condition();
        let mut rest = Vec::new();
        if self.read && cond.get("hasKeyword").and_then(Value::as_str) != Some("$seen") {
            rest.push(json!({"hasKeyword": "$seen"}));
        }
        for kw in &self.not_keywords {
            if !cond.contains_key("notKeyword") {
                cond.insert("notKeyword".into(), json!(kw));
                continue;
            }
            rest.push(json!({"notKeyword": kw}));
        }
        if rest.is_empty() {
            return Value::Object(cond);
        }
        let mut and = vec![Value::Object(cond)];
        and.extend(rest);
        json!({"operator": "AND", "conditions": and})
    }
}

/// UTCDate (RFC 8620 §1.4): 秒精度、以 Z 结尾。
fn utc_date(t: Timestamp) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

impl Syncer {
    /// 按条件查询服务端, 只在 mailbox_ids 这些文件夹里找; 为空时在整个账号里找。
    ///
    /// 本地缓存只有首次引导的最近一批与翻过的页, 归档里的旧邮件多半不在本地, 只搜本地就会搜不到;
    /// 服务端还能命中没拉过正文的邮件。语义同 [`Syncer::query_server`]: 命中而本地没有的补元数据进缓存
    /// (不写 state、不拿同步锁), 返回命中的 id (去重, 顺序不保证, 调用方按本地的收件时间重排)。
    ///
    /// filters 是几组条件, 满足任意一组即可 (如「收件人或抄送」)。每组条件在每个文件夹里各发一个 Email/query,
    /// 不用 OR 组合条件: 网关后面的 Exchange、Gmail 未必支持, inMailbox 是都支持的。
    /// 一个请求放不下时 (服务器的 maxCallsInRequest) 分成几个请求。
    pub async fn search_server(
        &self,
        account_id: &str,
        filters: &[EmailFilter],
        mailbox_ids: &[String],
        limit: u64,
    ) -> SyncResult<Vec<String>> {
        let mut queries = Vec::new();
        for f in filters {
            if mailbox_ids.is_empty() {
                queries.push(f.clone());
            }
            for b in mailbox_ids {
                let mut f = f.clone();
                b.clone_into(&mut f.mailbox_id);
                queries.push(f);
            }
        }
        let sid = self.server(account_id);
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        for group in queries.chunks(self.max_calls_in_request.max(1)) {
            let mut req = Request::new();
            let handles: Vec<_> = group
                .iter()
                .map(|f| {
                    req.invoke(
                        email_query(&sid, Some(f.filter()), 0, limit, false).sort(newest_first()),
                    )
                })
                .collect();
            let resp = self.call(&req).await?;
            for h in &handles {
                let q: QueryResponse = resp
                    .get(h)
                    .map_err(|_| SyncError::Unhandled("unexpected response to Email/query"))?;
                for id in q.ids {
                    if seen.insert(id.clone()) {
                        ids.push(id);
                    }
                }
            }
        }
        self.cache_missing(account_id, &ids).await?;
        Ok(ids)
    }

    /// 按条件查询服务端, 语义同 [`Syncer::search_server`]: 命中而本地没有的补元数据进缓存, 返回 id 按收件时间倒序。
    pub async fn query_server(
        &self,
        account_id: &str,
        f: &EmailFilter,
        limit: u64,
    ) -> SyncResult<Vec<String>> {
        self.query_server_counted(account_id, f, limit)
            .await
            .map(|(ids, _)| ids)
    }

    /// 同 [`Syncer::query_server`], 只为把本地缺的邮件补进缓存, 返回补进了几封。
    pub async fn fill_from_server(
        &self,
        account_id: &str,
        f: &EmailFilter,
        limit: u64,
    ) -> SyncResult<u64> {
        self.query_server_counted(account_id, f, limit)
            .await
            .map(|(_, added)| added)
    }

    async fn query_server_counted(
        &self,
        account_id: &str,
        f: &EmailFilter,
        limit: u64,
    ) -> SyncResult<(Vec<String>, u64)> {
        let mut req = Request::new();
        let h = req.invoke(
            email_query(&self.server(account_id), Some(f.filter()), 0, limit, false)
                .sort(newest_first()),
        );
        let resp = self.call(&req).await?;
        let q: QueryResponse = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("unexpected response to Email/query"))?;
        let added = self.cache_missing(account_id, &q.ids).await?;
        Ok((q.ids, added))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 搜索面板的条件进 Email/query: 正文、大小、已读; 一个条件里只能有一个 hasKeyword, 旗标占用它。
    #[test]
    fn test_email_filter_condition() {
        let after: Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
        let c = EmailFilter {
            text: "x".into(),
            body: "faktura".into(),
            min_size: 1 << 20,
            max_size: 5 << 20,
            read: true,
            after: Some(after),
            mailbox_id: "m".into(),
            ..EmailFilter::default()
        }
        .condition();
        assert_eq!(
            Value::Object(c),
            json!({"inMailbox": "m", "after": "2026-12-01T00:00:00Z", "minSize": 1 << 20,
                   "maxSize": 5 << 20, "hasKeyword": "$seen", "text": "x", "body": "faktura"})
        );
        let c = EmailFilter {
            read: true,
            flagged: true,
            ..EmailFilter::default()
        }
        .condition();
        assert_eq!(c["hasKeyword"], "$flagged");
        let c = EmailFilter {
            unread: true,
            ..EmailFilter::default()
        }
        .condition();
        assert_eq!(c["notKeyword"], "$seen");
        assert!(!c.contains_key("hasKeyword"));
    }

    // 一个条件放不下的关键字用 AND 接在后面; 放得下时不用 AND。
    #[test]
    fn test_email_filter_combined() {
        let cases = [
            (
                "one label",
                EmailFilter {
                    not_keywords: vec!["work".into()],
                    ..EmailFilter::default()
                },
                json!({"notKeyword": "work"}),
            ),
            (
                "read",
                EmailFilter {
                    read: true,
                    ..EmailFilter::default()
                },
                json!({"hasKeyword": "$seen"}),
            ),
            (
                "read and flagged",
                EmailFilter {
                    read: true,
                    flagged: true,
                    ..EmailFilter::default()
                },
                json!({"operator": "AND", "conditions": [{"hasKeyword": "$flagged"}, {"hasKeyword": "$seen"}]}),
            ),
            (
                "unread without labels",
                EmailFilter {
                    unread: true,
                    not_keywords: vec!["a".into(), "b".into()],
                    ..EmailFilter::default()
                },
                json!({"operator": "AND", "conditions": [{"notKeyword": "$seen"}, {"notKeyword": "a"}, {"notKeyword": "b"}]}),
            ),
            (
                "cc outside junk",
                EmailFilter {
                    cc: "eva".into(),
                    not_only_in: vec!["junk".into(), "trash".into()],
                    ..EmailFilter::default()
                },
                json!({"inMailboxOtherThan": ["junk", "trash"], "cc": "eva"}),
            ),
        ];
        for (name, f, want) in cases {
            assert_eq!(f.filter(), want, "{name}");
        }
        assert!(EmailFilter::default().is_empty());
        assert!(
            !EmailFilter {
                read: true,
                ..EmailFilter::default()
            }
            .is_empty()
        );
    }
}
