//! 阅读栏「显示详情」: 发件认证、垃圾评分、投递地址等只在邮件头里的信息。
//! 不落库 —— 只在用户展开详情时现取一次, 缓存它得给每封邮件多存几 KB 邮件头。

use std::collections::HashMap;

use serde::Serialize;

use super::body::{receipt_address, unfold};
use super::wire::{Header, WireEmail, to_store_addresses};
use super::{SyncError, SyncResult, Syncer};
use crate::jmap::{Call, DataType, GetResponse, Request};
use crate::store::Address;

/// Authentication-Results 里的一项 (RFC 8601)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AuthResult {
    /// spf / dkim / dmarc / iprev / arc 等, 小写。
    pub method: String,
    /// pass / fail / softfail / neutral / none / temperror / permerror 等, 小写。
    pub result: String,
    /// 界面上跟在结果后面的说明: SPF 的发信地址、DKIM 的签名域、iprev 的 IP。
    pub detail: String,
    /// 只有 DMARC 有: 发件域公布的策略 (none / quarantine / reject)。
    pub policy: String,
}

/// 邮件详情面板的数据。列表字段没有值时给界面的是 `null` (同 Go 的 nil 切片)。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeaderInfo {
    /// 服务器给的原文 (RFC 3339)。
    pub sent_at: Option<String>,
    pub sender: Option<Vec<Address>>,
    pub references: Option<Vec<String>>,
    /// 投递时的实际收件地址 (Delivered-To / X-Original-To):
    /// 密送与邮件列表转来的邮件, 收件人一栏里没有自己的地址, 只有这里看得出发到了哪个邮箱。
    pub delivered_to: Option<Vec<String>>,
    pub content_type: String,
    /// 写 Authentication-Results 的服务器 (authserv-id)。
    pub auth_server: String,
    pub auth: Option<Vec<AuthResult>>,
    /// spam / ham, 空表示邮件头里没有垃圾评分。
    pub spam_verdict: String,
    pub spam_score: String,
}

impl Syncer {
    /// 从服务器取邮件头并解析成详情面板的数据。
    pub async fn fetch_header_info(
        &self,
        account_id: &str,
        email_id: &str,
    ) -> SyncResult<HeaderInfo> {
        let mut req = Request::new();
        let h = req.invoke(
            Call::get(DataType::Email, &self.server(account_id))
                .ids(vec![email_id.to_owned()])
                .properties(["id", "headers", "sentAt", "sender", "references"]),
        );
        let resp = self.call(&req).await?;
        let got: GetResponse<WireEmail> = resp
            .get(&h)
            .map_err(|_| SyncError::Unhandled("email not found on server"))?;
        let Some(e) = got.list.into_iter().next() else {
            return Err(SyncError::Unhandled("email not found on server"));
        };
        let mut info = parse_header_info(&e.headers);
        info.sent_at = e.sent_at;
        info.references = e.references;
        let sender = to_store_addresses(&e.sender);
        if !sender.is_empty() {
            info.sender = Some(sender);
        }
        Ok(info)
    }
}

/// 解析认证结果、垃圾评分、投递地址与正文类型。
///
/// 邮件头按从上到下排列, 最上面的是最后一跳 (自己的服务器) 加的。认证结果与垃圾评分
/// 只取第一条: 下面的可能是发件方自己写的, 伪造起来毫无成本。
pub fn parse_header_info(headers: &[Header]) -> HeaderInfo {
    let mut info = HeaderInfo::default();
    let mut auth: Vec<AuthResult> = Vec::new();
    let mut delivered: Vec<String> = Vec::new();
    let (mut have_auth, mut have_spam_status) = (false, false);
    let mut received_spf = String::new();
    let mut spam_flag = String::new();
    for h in headers {
        let v = unfold(&h.value);
        match h.name.to_lowercase().as_str() {
            "authentication-results" => {
                if !have_auth {
                    have_auth = true;
                    (info.auth_server, auth) = parse_auth_results(&v);
                }
            }
            "received-spf" => {
                if received_spf.is_empty() {
                    received_spf = v;
                }
            }
            "x-spam-status" => {
                if !have_spam_status {
                    have_spam_status = true;
                    (info.spam_verdict, info.spam_score) = parse_spam_status(&v);
                }
            }
            "x-spam-score" => {
                if info.spam_score.is_empty() {
                    v.trim().clone_into(&mut info.spam_score);
                }
            }
            "x-spam-flag" => {
                if spam_flag.is_empty() {
                    spam_flag = v.trim().to_lowercase();
                }
            }
            "delivered-to" | "x-original-to" => {
                let addr = receipt_address(&v).trim().to_owned();
                if !addr.is_empty() && !delivered.iter().any(|d| d.eq_ignore_ascii_case(&addr)) {
                    delivered.push(addr);
                }
            }
            "content-type" if info.content_type.is_empty() => {
                info.content_type = media_type(&v);
            }
            _ => {}
        }
    }
    if info.spam_verdict.is_empty() {
        match spam_flag.as_str() {
            "yes" => info.spam_verdict = "spam".into(),
            "no" => info.spam_verdict = "ham".into(),
            _ => {}
        }
    }
    if info.spam_verdict.is_empty() && !info.spam_score.is_empty() {
        info.spam_verdict = "ham".into();
    }
    // 没有 Authentication-Results 或其中缺 SPF 时, 退回 Received-SPF。
    if !received_spf.is_empty() && !auth.iter().any(|r| r.method == "spf") {
        let r = parse_received_spf(&received_spf);
        if !r.result.is_empty() {
            auth.insert(0, r);
        }
    }
    if !auth.is_empty() {
        info.auth = Some(auth);
    }
    if !delivered.is_empty() {
        info.delivered_to = Some(delivered);
    }
    info
}

/// 正文类型: 分号前的媒体类型, 小写 (Go 用 mime.ParseMediaType, 解析成功与失败得到的都是这个值)。
fn media_type(v: &str) -> String {
    v.split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

/// 解析 "authserv-id; method=result (comment) ptype.prop=value; ..."。
fn parse_auth_results(v: &str) -> (String, Vec<AuthResult>) {
    let parts = split_outside(v, ';');
    let Some((head, rest)) = parts.split_first() else {
        return (String::new(), Vec::new());
    };
    let server_id = strip_comments(head, None)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned();
    let mut out = Vec::new();
    for part in rest {
        let mut comments = Vec::new();
        let stripped = strip_comments(part, Some(&mut comments));
        let fields: Vec<&str> = stripped.split_whitespace().collect();
        let Some((first, props_fields)) = fields.split_first() else {
            continue;
        };
        let Some((method, result)) = first.split_once('=') else {
            continue;
        };
        if method.eq_ignore_ascii_case("none") {
            continue;
        }
        let mut r = AuthResult {
            method: method.to_lowercase(),
            result: result.to_lowercase(),
            ..AuthResult::default()
        };
        let mut props: HashMap<String, String> = HashMap::new();
        for f in props_fields {
            if let Some((k, val)) = f.split_once('=') {
                props.insert(k.to_lowercase(), val.trim_matches('"').to_owned());
            }
        }
        let prop = |k: &str| props.get(k).cloned().unwrap_or_default();
        match r.method.as_str() {
            "spf" => r.detail = first_of(&[prop("smtp.mailfrom"), prop("smtp.helo")]),
            "dkim" | "domainkeys" => r.detail = first_of(&[prop("header.d"), prop("header.i")]),
            "dmarc" => {
                r.detail = prop("header.from");
                r.policy = prop("policy.dmarc");
                if r.policy.is_empty() {
                    r.policy = comment_value(&comments, "p");
                }
            }
            "iprev" => r.detail = first_of(&[prop("policy.iprev"), prop("smtp.remote-ip")]),
            "arc" => r.detail = prop("header.oldest-pass"),
            _ => {}
        }
        out.push(r);
    }
    (server_id, out)
}

/// 解析 "pass (comment) key=value; ..." (RFC 7208 §9.1)。
fn parse_received_spf(v: &str) -> AuthResult {
    let stripped = strip_comments(v, None);
    let Some(first) = stripped.split_whitespace().next() else {
        return AuthResult::default();
    };
    let mut r = AuthResult {
        method: "spf".into(),
        result: first.to_lowercase(),
        ..AuthResult::default()
    };
    for f in v.split([';', ' ']).filter(|f| !f.is_empty()) {
        if let Some((k, val)) = f.split_once('=')
            && k.eq_ignore_ascii_case("envelope-from")
        {
            r.detail = val
                .trim_matches(|c| c == '"' || c == '<' || c == '>')
                .to_owned();
        }
    }
    r
}

/// 解析 "Yes/No, score=-2.9 required=5.0 ..." (SpamAssassin / Stalwart)。
fn parse_spam_status(v: &str) -> (String, String) {
    let (head, rest) = v.split_once(',').unwrap_or((v, ""));
    let verdict = match head.trim().to_lowercase().as_str() {
        "yes" => "spam",
        "no" => "ham",
        _ => "",
    }
    .to_owned();
    let mut score = String::new();
    for f in rest.split_whitespace() {
        if let Some((k, val)) = f.split_once('=')
            && k.eq_ignore_ascii_case("score")
        {
            score = val.trim_end_matches(',').to_owned();
            // "-2.90" 显示成 "-2.9"; 解析不了就原样保留。
            if let Ok(n) = score.parse::<f64>() {
                score = format_float(n);
            }
        }
    }
    (verdict, score)
}

/// 同 Go 的 `strconv.FormatFloat(n, 'f', -1, 64)`: 最短能还原的十进制, 不用科学计数法 (Rust 的 f64 显示正是如此)。
fn format_float(n: f64) -> String {
    n.to_string()
}

/// 去掉 RFC 5322 注释 (可嵌套的圆括号), 注释内容收进 comments。
fn strip_comments(v: &str, mut comments: Option<&mut Vec<String>>) -> String {
    let (mut b, mut c) = (String::new(), String::new());
    let mut depth = 0;
    let mut quoted = false;
    for r in v.chars() {
        if r == '"' && depth == 0 {
            quoted = !quoted;
            b.push(r);
        } else if r == '(' && !quoted {
            if depth > 0 {
                c.push(r);
            }
            depth += 1;
        } else if r == ')' && !quoted && depth > 0 {
            depth -= 1;
            if depth == 0 {
                if let Some(list) = comments.as_deref_mut() {
                    list.push(std::mem::take(&mut c));
                }
                c.clear();
                b.push(' ');
            } else {
                c.push(r);
            }
        } else if depth > 0 {
            c.push(r);
        } else {
            b.push(r);
        }
    }
    b
}

/// 按分隔符切分, 引号与注释内的不切。
fn split_outside(v: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut b = String::new();
    let mut quoted = false;
    let mut depth = 0;
    for r in v.chars() {
        if r == '"' && depth == 0 {
            quoted = !quoted;
            b.push(r);
        } else if r == '(' && !quoted {
            depth += 1;
            b.push(r);
        } else if r == ')' && !quoted && depth > 0 {
            depth -= 1;
            b.push(r);
        } else if r == sep && !quoted && depth == 0 {
            out.push(b.trim().to_owned());
            b.clear();
        } else {
            b.push(r);
        }
    }
    let last = b.trim();
    if !last.is_empty() {
        out.push(last.to_owned());
    }
    out
}

/// 从注释里取 "key=value" (如 DMARC 的 "(p=none dis=none)")。
fn comment_value(comments: &[String], key: &str) -> String {
    for c in comments {
        for f in c.split_whitespace() {
            if let Some((k, val)) = f.split_once('=')
                && k.eq_ignore_ascii_case(key)
            {
                return val
                    .trim_matches(|c| c == '"' || c == ';' || c == ',')
                    .to_lowercase();
            }
        }
    }
    String::new()
}

fn first_of(values: &[String]) -> String {
    values
        .iter()
        .find(|v| !v.is_empty())
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ar(method: &str, result: &str, detail: &str, policy: &str) -> AuthResult {
        AuthResult {
            method: method.into(),
            result: result.into(),
            detail: detail.into(),
            policy: policy.into(),
        }
    }

    #[test]
    fn test_parse_header_info() {
        let headers = vec![
            Header::new("Delivered-To", " me@example.com"),
            Header::new(
                "Authentication-Results",
                " mail.example.com;\r\n\tdkim=pass header.d=mailer.example header.s=sel header.b=abc;\r\n\tspf=pass (mail.example.com: domain of noreply@vendor.example designates 192.0.2.22 as permitted sender) smtp.mailfrom=noreply@vendor.example;\r\n\tdmarc=pass header.from=vendor.example policy.dmarc=none;\r\n\tiprev=pass policy.iprev=192.0.2.22",
            ),
            Header::new("X-Spam-Status", " No, score=-2.90"),
            // 发件方自己写的认证结果不能用。
            Header::new(
                "Authentication-Results",
                " evil.example; spf=fail smtp.mailfrom=x@y",
            ),
            Header::new("Content-Type", r#" multipart/alternative; boundary="b1""#),
        ];
        let info = parse_header_info(&headers);
        assert_eq!(info.auth_server, "mail.example.com");
        assert_eq!(
            info.auth.unwrap(),
            vec![
                ar("dkim", "pass", "mailer.example", ""),
                ar("spf", "pass", "noreply@vendor.example", ""),
                ar("dmarc", "pass", "vendor.example", "none"),
                ar("iprev", "pass", "192.0.2.22", ""),
            ]
        );
        assert_eq!(
            (info.spam_verdict.as_str(), info.spam_score.as_str()),
            ("ham", "-2.9")
        );
        assert_eq!(info.delivered_to.unwrap(), vec!["me@example.com"]);
        assert_eq!(info.content_type, "multipart/alternative");
    }

    #[test]
    fn test_parse_header_info_fallbacks() {
        let headers = vec![
            Header::new(
                "Received-SPF",
                " softfail (example.com: transitioning) client-ip=192.0.2.4; envelope-from=\"a@b.example\";",
            ),
            Header::new(
                "Authentication-Results",
                " mx.example; dmarc=fail (p=REJECT sp=none) header.from=b.example",
            ),
            Header::new("X-Spam-Flag", "YES"),
        ];
        let info = parse_header_info(&headers);
        let auth = info.auth.unwrap();
        assert_eq!(auth.len(), 2, "{auth:?}");
        assert_eq!(auth[0], ar("spf", "softfail", "a@b.example", ""));
        assert_eq!(auth[1].policy, "reject");
        assert_eq!(info.spam_verdict, "spam");
    }

    #[test]
    fn test_header_info_json_nulls() {
        let v = serde_json::to_value(parse_header_info(&[])).unwrap();
        assert!(v["auth"].is_null() && v["deliveredTo"].is_null() && v["sentAt"].is_null());
        assert_eq!(format_float(-2.0), "-2");
        assert_eq!(format_float(5.25), "5.25");
    }
}
