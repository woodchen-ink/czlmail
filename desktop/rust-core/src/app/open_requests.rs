//! 外部打开请求 (Go `api_integration.go` 的 `handleArgs` / `TakeOpenRequests` 与 `notifications.go` 的点击处理):
//! mailto 链接、`czlmail://` 链接、webcal 订阅、.eml / .ics 文件, 以及点了系统通知。
//!
//! 请求先进队列再发 `app:open-request`: 冷启动时 (移动端点通知、从文件关联启动) 界面还没加载,
//! 直接发事件没人收; 队列里的请求由界面加载完后自己来取。

use std::{path::Path, sync::PoisonError};

use serde::Serialize;
use serde_json::Value;

use super::App;
use crate::{platform::LINK_SCHEME, shell::ShellHooks};

/// 有新的外部打开请求, 界面收到后调用 `TakeOpenRequests`。
pub(super) const EVENT_OPEN_REQUEST: &str = "app:open-request";
/// 点了「有新版本」的通知。
const EVENT_OPEN_UPDATE: &str = "update:open";
/// 点了日程提醒, 负载为 `<账号>/<事件 id>`。
const EVENT_OPEN_EVENT: &str = "calendar:open";
/// 「登录已失效」通知的动作标识, 点击只唤出窗口。
pub(super) const SIGN_IN_ACTION_ID: &str = "signin:";

/// 一个外部打开请求 (Go 的 `OpenRequest`, 字段全部输出, 没有 omitempty)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OpenRequest {
    /// compose / ics / eml / email / thread / task
    pub(crate) kind: String,
    pub(crate) to: String,
    pub(crate) cc: String,
    pub(crate) bcc: String,
    pub(crate) subject: String,
    pub(crate) body: String,
    /// 本地 .ics / .eml 文件, 或 webcal 订阅地址 (已转换为 https)。
    pub(crate) path: String,
    /// `czlmail://` 链接指向的邮件或会话, 或点了提醒的任务。
    pub(crate) account_id: String,
    pub(crate) id: String,
}

impl OpenRequest {
    fn target(kind: &str, account_id: &str, id: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            account_id: account_id.to_owned(),
            id: id.to_owned(),
            ..Self::default()
        }
    }
}

impl App {
    /// 排进打开请求队列并通知界面。
    fn queue_open_requests(&self, reqs: Vec<OpenRequest>) {
        self.sessions
            .opens
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(reqs);
        self.emit(EVENT_OPEN_REQUEST, Vec::new());
    }

    /// 解析命令行参数中的 mailto:、czlmail:// 链接、webcal、.ics 与 .eml, 入队并通知界面;
    /// 认出了要打开的东西时唤出窗口并返回 `true`。
    pub(crate) fn handle_args(&self, args: &[String]) -> bool {
        let reqs: Vec<OpenRequest> = args.iter().filter_map(|a| parse_arg(a)).collect();
        if reqs.is_empty() {
            return false;
        }
        self.sessions
            .opens
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(reqs);
        self.show_window();
        self.emit(EVENT_OPEN_REQUEST, Vec::new());
        true
    }

    /// 取出并清空待处理的外部打开请求; 没有时为 `null` (同 Go 的 nil 切片)。
    pub(super) fn take_open_requests(&self) -> Option<Vec<OpenRequest>> {
        let list = std::mem::take(
            &mut *self
                .sessions
                .opens
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        (!list.is_empty()).then_some(list)
    }

    /// 用户点了系统通知。ActionID 见各通知的发出处: 邮件是 `<本机账号 id>/<邮件 id>`。
    pub(crate) fn notification_activated(&self, action_id: &str) {
        // 窗口可能正缩在托盘里。
        self.show_window();
        if action_id == SIGN_IN_ACTION_ID {
            // 窗口出来就够了: 重新登录的提示已经在界面上。
            return;
        }
        if action_id == "update:" {
            self.emit(EVENT_OPEN_UPDATE, vec![Value::from("")]);
            return;
        }
        if let Some(r) = action_id.strip_prefix("event:") {
            self.emit(EVENT_OPEN_EVENT, vec![Value::from(r)]);
            return;
        }
        // 任务提醒同邮件走打开请求队列: 手机上点提醒常是冷启动, 直接发事件时界面还没加载, 会丢。
        if let Some(r) = action_id.strip_prefix("task:") {
            if let Some((acc, id)) = mail_action_target(r) {
                self.queue_open_requests(vec![OpenRequest::target("task", acc, id)]);
            }
            return;
        }
        // 邮件走与 czlmail:// 链接相同的打开队列。
        if let Some((acc, id)) = mail_action_target(action_id) {
            self.queue_open_requests(vec![OpenRequest::target("email", acc, id)]);
        }
    }
}

impl ShellHooks for App {
    fn handle_args(&self, args: &[String]) -> bool {
        App::handle_args(self, args)
    }
}

/// 解析邮件通知的 ActionID `<本机账号 id>/<邮件 id>`。同步弹的通知与 iOS 推送通知是同一格式;
/// 附加登录的账号 id 带前缀 (s2~c), 前缀里没有 "/"。
pub(super) fn mail_action_target(action_id: &str) -> Option<(&str, &str)> {
    let (acc, id) = action_id.split_once('/')?;
    (!acc.is_empty() && !id.is_empty()).then_some((acc, id))
}

fn parse_arg(arg: &str) -> Option<OpenRequest> {
    let lower = arg.to_lowercase();
    if lower.starts_with("mailto:") {
        return Some(parse_mailto(arg));
    }
    if lower.starts_with(&format!("{LINK_SCHEME}://")) {
        return parse_mail_link(arg);
    }
    if lower.starts_with("webcal://") || lower.starts_with("webcals://") {
        let rest = arg.split_once("://").map(|(_, r)| r).unwrap_or_default();
        return Some(OpenRequest {
            kind: "ics".to_owned(),
            path: format!("https://{rest}"),
            ..OpenRequest::default()
        });
    }
    let kind = if lower.ends_with(".eml") {
        "eml"
    } else if lower.ends_with(".ics") {
        "ics"
    } else {
        return None;
    };
    let abs = std::path::absolute(Path::new(arg)).ok()?;
    if !abs.exists() {
        return None;
    }
    Some(OpenRequest {
        kind: kind.to_owned(),
        path: abs.to_string_lossy().into_owned(),
        ..OpenRequest::default()
    })
}

/// 解析 `czlmail://email|thread/<账号>/<id>` 链接。
fn parse_mail_link(raw: &str) -> Option<OpenRequest> {
    let rest = raw.get(LINK_SCHEME.len() + 3..)?;
    let parts: Vec<&str> = rest.trim_matches('/').split('/').collect();
    let [kind, acc, id] = parts.as_slice() else {
        return None;
    };
    let kind = kind.to_lowercase();
    if kind != "email" && kind != "thread" {
        return None;
    }
    let acc = path_unescape(acc)?;
    let id = path_unescape(id)?;
    if acc.is_empty() || id.is_empty() {
        return None;
    }
    Some(OpenRequest::target(&kind, &acc, &id))
}

/// 解析 RFC 6068 mailto 链接。
pub(super) fn parse_mailto(raw: &str) -> OpenRequest {
    let mut req = OpenRequest {
        kind: "compose".to_owned(),
        ..OpenRequest::default()
    };
    let rest = raw.get("mailto:".len()..).unwrap_or_default();
    let (addr, query) = rest.split_once('?').unwrap_or((rest, ""));
    if let Some(to) = path_unescape(addr) {
        req.to = to;
    }
    // 同名参数合在一起 (Go 的 url.Values), 按首次出现的顺序处理。
    let mut values: Vec<(String, Vec<String>)> = Vec::new();
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        match values.iter_mut().find(|(key, _)| *key == k) {
            Some((_, list)) => list.push(v.into_owned()),
            None => values.push((k.into_owned(), vec![v.into_owned()])),
        }
    }
    for (k, v) in values {
        let Some(first) = v.first().cloned() else {
            continue;
        };
        let joined = v.join(", ");
        match k.to_lowercase().as_str() {
            "to" => {
                req.to = format!("{}, {joined}", req.to)
                    .trim_matches([',', ' '])
                    .to_owned();
            }
            "cc" => req.cc = joined,
            "bcc" => req.bcc = joined,
            "subject" => req.subject = first,
            "body" => req.body = first,
            _ => {}
        }
    }
    req
}

/// 同 Go 的 `url.PathUnescape`: 只解 `%XX`, `+` 原样保留; 转义不完整或不是 UTF-8 时为 `None`。
fn path_unescape(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::app::testing::TestApp;

    #[test]
    fn test_parse_mailto() {
        let r = parse_mailto(
            "mailto:a@example.com,b@example.com?cc=c@example.com&subject=%E4%BD%A0%E5%A5%BD&body=line1%0Aline2",
        );
        assert_eq!(r.to, "a@example.com,b@example.com");
        assert_eq!(r.cc, "c@example.com");
        assert_eq!(r.subject, "你好");
        assert_eq!(r.body, "line1\nline2");
        assert_eq!(parse_mailto("mailto:?to=x@example.com").to, "x@example.com");
    }

    #[test]
    fn test_parse_mail_link() {
        let r = parse_mail_link("czlmail://email/c/Mabc123").unwrap();
        assert_eq!(
            (r.kind.as_str(), r.account_id.as_str(), r.id.as_str()),
            ("email", "c", "Mabc123")
        );
        let r = parse_mail_link("czlmail://thread/a%2Fb/T1/").unwrap();
        assert_eq!(
            (r.kind.as_str(), r.account_id.as_str(), r.id.as_str()),
            ("thread", "a/b", "T1")
        );
        for bad in [
            "czlmail://email/c",
            "czlmail://file/c/x",
            "czlmail://email//x",
            "czlmail://email/c/x/y",
        ] {
            assert!(parse_mail_link(bad).is_none(), "accepted {bad}");
        }
    }

    // 附加登录的账号 id 带前缀, ActionID 照样拆得开。
    #[test]
    fn test_mail_action_target_prefixed() {
        assert_eq!(mail_action_target("s2~c/M1"), Some(("s2~c", "M1")));
        assert_eq!(mail_action_target("c/M1"), Some(("c", "M1")));
        assert_eq!(mail_action_target("c/"), None);
        assert_eq!(mail_action_target("noslash"), None);
    }

    /// 参数与点了通知都进队列, 发 `app:open-request`; 取走后队列为空, 再取是 null。
    #[tokio::test]
    async fn open_requests_queue_through_call() {
        let t = TestApp::new();
        let eml = t.dir.path().join("Mail.EML");
        std::fs::write(&eml, b"Subject: x\r\n\r\n").unwrap();
        assert!(!t.app.handle_args(&["--background".to_owned()]));
        assert!(
            t.app.handle_args(&[
                "mailto:a@example.com?subject=hi".to_owned(),
                eml.to_string_lossy().into_owned(),
                "webcal://cal.example/feed.ics".to_owned(),
                t.dir
                    .path()
                    .join("missing.ics")
                    .to_string_lossy()
                    .into_owned(),
            ])
        );
        t.app.notification_activated("s2~c/M1");
        t.app.notification_activated("task:c/T1");
        t.app.notification_activated("signin:");
        assert_eq!(
            t.events.names(),
            ["app:open-request", "app:open-request", "app:open-request"]
        );
        let got = t.app.call("TakeOpenRequests", vec![]).await.unwrap();
        let list = got.as_array().unwrap();
        assert_eq!(list.len(), 5);
        assert_eq!(
            list[0],
            json!({"kind": "compose", "to": "a@example.com", "cc": "", "bcc": "", "subject": "hi",
                   "body": "", "path": "", "accountId": "", "id": ""})
        );
        assert_eq!(list[1]["kind"], "eml");
        assert!(list[1]["path"].as_str().unwrap().ends_with("Mail.EML"));
        assert_eq!(list[2]["path"], "https://cal.example/feed.ics");
        assert_eq!(
            (&list[3]["kind"], &list[3]["accountId"]),
            (&json!("email"), &json!("s2~c"))
        );
        assert_eq!(
            (&list[4]["kind"], &list[4]["id"]),
            (&json!("task"), &json!("T1"))
        );
        assert_eq!(
            t.app.call("TakeOpenRequests", vec![]).await.unwrap(),
            json!(null)
        );
    }
}
