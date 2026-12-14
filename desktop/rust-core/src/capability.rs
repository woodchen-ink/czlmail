//! 把账号公布的 JMAP 能力归纳成界面与同步关心的功能开关。
//!
//! 只看账号级能力 (`Session.accounts[].accountCapabilities`): Go 版的 go-jmap 解析会话时丢掉它不认识的会话级能力,
//! 日历、通讯录、网盘、Sieve 在会话级能力里永远查不到, 缓存库里存的也一直是账号级能力。
//! 只认服务器公布的能力, 不按服务器品牌或域名猜。

use serde::Serialize;
use serde_json::{Map, Value};

use crate::AppError;

// 能力 URI。日历、通讯录、网盘等在 Go 版里定义在 jmapx, 那个包移植之前先放在这里。
pub const MAIL_URI: &str = "urn:ietf:params:jmap:mail";
pub const SUBMISSION_URI: &str = "urn:ietf:params:jmap:submission";
pub const VACATION_URI: &str = "urn:ietf:params:jmap:vacationresponse";
pub const CALENDARS_URI: &str = "urn:ietf:params:jmap:calendars";
pub const CONTACTS_URI: &str = "urn:ietf:params:jmap:contacts";
pub const FILE_NODE_URI: &str = "urn:ietf:params:jmap:filenode";
pub const SIEVE_URI: &str = "urn:ietf:params:jmap:sieve";
pub const PRINCIPALS_URI: &str = "urn:ietf:params:jmap:principals";
pub const CALENDARS_PARSE_URI: &str = "urn:ietf:params:jmap:calendars:parse";
pub const CONTACTS_PARSE_URI: &str = "urn:ietf:params:jmap:contacts:parse";

/// 账号的原始能力表: 能力 URI → 能力对象。
pub type Capabilities = Map<String, Value>;

/// 一个账号能用的功能。
///
/// 已读回执与 S/MIME 不在这里: 回执是一封普通邮件 (依赖 Submission), 签名与验签在本机完成, 都不需要服务器另外支持。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Features {
    /// 能发信 (含已读回执); 没有时也没有发件身份。
    pub submission: bool,
    /// 允许的最长定时发送秒数, 0 表示不支持定时发送。
    pub max_delayed_send: i64,
    pub calendars: bool,
    pub contacts: bool,
    pub files: bool,
    pub sieve: bool,
    pub vacation: bool,
    /// 同邮局成员目录 (Principals)。
    pub directory: bool,
    /// 导入 .ics / .vcf 与解析邮件里日历邀请用的服务端解析。
    pub calendar_parse: bool,
    pub contact_parse: bool,
}

impl Features {
    /// 能力未知 (从没连上过这个账号) 时的取值: 全部当作支持, 不因为离线把功能藏掉。
    pub fn all() -> Self {
        Self {
            submission: true,
            max_delayed_send: 0,
            calendars: true,
            contacts: true,
            files: true,
            sieve: true,
            vacation: true,
            directory: true,
            calendar_parse: true,
            contact_parse: true,
        }
    }
}

/// 从账号的原始能力表推出功能。
pub fn of(caps: &Capabilities) -> Features {
    let has = |uri: &str| caps.contains_key(uri);
    let submission = caps.get(SUBMISSION_URI);
    Features {
        submission: submission.is_some(),
        max_delayed_send: submission.map_or(0, max_delayed_send),
        calendars: has(CALENDARS_URI),
        contacts: has(CONTACTS_URI),
        files: has(FILE_NODE_URI),
        sieve: has(SIEVE_URI),
        vacation: has(VACATION_URI),
        directory: has(PRINCIPALS_URI),
        calendar_parse: has(CALENDARS_URI) && has(CALENDARS_PARSE_URI),
        contact_parse: has(CONTACTS_URI) && has(CONTACTS_PARSE_URI),
    }
}

/// 从 submission 能力对象 (RFC 8621 §1.3.2) 读出最长定时发送秒数, 读不出时为 0。
///
/// 与 Go 版解析进 `int` 相同: 不是整数 (小数、指数写法、字符串) 或为负时都是 0。
pub fn max_delayed_send(raw: &Value) -> i64 {
    raw.get("maxDelayedSend")
        .and_then(Value::as_i64)
        .filter(|n| *n >= 0)
        .unwrap_or(0)
}

/// 把原始能力表编码后存进缓存库, 离线时据此还原上次已知的功能。
pub fn encode(caps: &Capabilities) -> Result<String, serde_json::Error> {
    serde_json::to_string(caps)
}

/// 还原缓存库里存的能力。
///
/// 认两种写法: 现在的 URI → 能力对象, 与旧版只存的 URI 数组 (没有能力对象, 定时发送上限读不出, 连上后即被重写)。
/// 空值或读不出时返回 [`Features::all`]: 一个真实会话里的账号至少有邮件能力, 什么都没有只说明不知道。
pub fn decode(stored: &str) -> Features {
    let caps = match serde_json::from_str::<Value>(stored) {
        Ok(Value::Object(caps)) => caps,
        Ok(Value::Array(list)) => {
            let mut caps = Capabilities::new();
            for uri in list {
                match uri {
                    Value::String(uri) => {
                        caps.insert(uri, Value::Object(Map::new()));
                    }
                    Value::Null => {}
                    _ => return Features::all(),
                }
            }
            caps
        }
        _ => return Features::all(),
    };
    if caps.is_empty() {
        return Features::all();
    }
    of(&caps)
}

// 功能名, 用在报错里。
pub const FEATURE_SUBMISSION: &str = "sending mail";
pub const FEATURE_CALENDARS: &str = "calendars";
pub const FEATURE_CONTACTS: &str = "contacts";
pub const FEATURE_FILES: &str = "file storage";
pub const FEATURE_SIEVE: &str = "mail filters";
pub const FEATURE_VACATION: &str = "vacation replies";
pub const FEATURE_PARSE: &str = "importing calendar or contact files";

/// 某能力对应的功能名; 不认识的能力原样返回 URI。
pub fn feature_of(uri: &str) -> &str {
    match uri {
        SUBMISSION_URI => FEATURE_SUBMISSION,
        CALENDARS_URI => FEATURE_CALENDARS,
        CONTACTS_URI => FEATURE_CONTACTS,
        FILE_NODE_URI => FEATURE_FILES,
        SIEVE_URI => FEATURE_SIEVE,
        VACATION_URI => FEATURE_VACATION,
        CALENDARS_PARSE_URI | CONTACTS_PARSE_URI => FEATURE_PARSE,
        other => other,
    }
}

/// 账号所在的服务器没有公布这项功能需要的能力。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the mail server of this account does not support {feature}")]
pub struct UnsupportedError {
    pub feature: String,
}

impl UnsupportedError {
    pub fn new(feature: impl Into<String>) -> Self {
        Self {
            feature: feature.into(),
        }
    }

    pub fn code(&self) -> u16 {
        2280
    }
}

impl From<UnsupportedError> for AppError {
    fn from(err: UnsupportedError) -> Self {
        AppError::new(err.code(), err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(pairs: &[(&str, &str)]) -> Capabilities {
        pairs
            .iter()
            .map(|(uri, obj)| {
                let value = serde_json::from_str(obj).unwrap();
                ((*uri).to_owned(), value)
            })
            .collect()
    }

    /// 只有邮件能力的服务器 (如经 JMAP 代理接入的 Gmail) 只剩邮件与发信。
    #[test]
    fn of_mail_only_proxy() {
        let f = of(&raw(&[
            ("urn:ietf:params:jmap:mail", "{}"),
            (
                "urn:ietf:params:jmap:submission",
                r#"{"maxDelayedSend":0,"submissionExtensions":{}}"#,
            ),
        ]));
        let want = Features {
            submission: true,
            ..Features::default()
        };
        assert_eq!(f, want);
    }

    /// 公布全部能力的服务器 (Stalwart) 所有功能都在, 定时发送上限取自 submission 能力。
    #[test]
    fn of_full_server() {
        let f = of(&raw(&[
            ("urn:ietf:params:jmap:mail", "{}"),
            (
                "urn:ietf:params:jmap:submission",
                r#"{"maxDelayedSend":2592000}"#,
            ),
            ("urn:ietf:params:jmap:vacationresponse", "{}"),
            ("urn:ietf:params:jmap:sieve", "{}"),
            ("urn:ietf:params:jmap:calendars", "{}"),
            ("urn:ietf:params:jmap:calendars:parse", "{}"),
            ("urn:ietf:params:jmap:contacts", "{}"),
            ("urn:ietf:params:jmap:contacts:parse", "{}"),
            ("urn:ietf:params:jmap:filenode", "{}"),
            ("urn:ietf:params:jmap:principals", "{}"),
        ]));
        let want = Features {
            max_delayed_send: 2592000,
            ..Features::all()
        };
        assert_eq!(f, want);
    }

    /// 只公布 parse 而没有日历/通讯录本身时不算能导入。
    #[test]
    fn of_parse_needs_base() {
        let f = of(&raw(&[
            ("urn:ietf:params:jmap:calendars:parse", "{}"),
            ("urn:ietf:params:jmap:contacts:parse", "{}"),
        ]));
        assert!(!f.calendar_parse && !f.contact_parse, "{f:?}");
    }

    #[test]
    fn encode_decode_round_trip() {
        let caps = raw(&[
            ("urn:ietf:params:jmap:mail", "{}"),
            (
                "urn:ietf:params:jmap:submission",
                r#"{"maxDelayedSend":60}"#,
            ),
            ("urn:ietf:params:jmap:filenode", "{}"),
        ]);
        let stored = encode(&caps).unwrap();
        assert_eq!(decode(&stored), of(&caps));
    }

    /// 旧版存的是 URI 数组: 功能照认, 定时发送上限读不出为 0。
    #[test]
    fn decode_legacy_array() {
        let f = decode(
            r#"["urn:ietf:params:jmap:mail","urn:ietf:params:jmap:submission","urn:ietf:params:jmap:calendars"]"#,
        );
        let want = Features {
            submission: true,
            calendars: true,
            ..Features::default()
        };
        assert_eq!(f, want);
    }

    /// 没存过或读不出的能力当作全部支持, 不因为离线把功能藏掉。
    #[test]
    fn decode_unknown() {
        for s in ["", "[]", "{}", "null", "not json"] {
            assert_eq!(decode(s), Features::all(), "decode({s:?})");
        }
    }

    #[test]
    fn unsupported_error_code() {
        let err = AppError::from(UnsupportedError::new(feature_of(
            "urn:ietf:params:jmap:calendars",
        )));
        let text = err.to_string();
        assert!(
            text.starts_with("2280 ") && text.contains("calendars"),
            "{text}"
        );
    }

    /// 定时发送上限只认非负整数, 与 Go 解析进 int 的结果相同。
    #[test]
    fn max_delayed_send_rejects_non_integers() {
        for (raw, want) in [
            (r#"{"maxDelayedSend":60}"#, 60),
            (r#"{"maxDelayedSend":-5}"#, 0),
            (r#"{"maxDelayedSend":1.5}"#, 0),
            (r#"{"maxDelayedSend":"60"}"#, 0),
            (r#"{}"#, 0),
            ("[]", 0),
        ] {
            let value: Value = serde_json::from_str(raw).unwrap();
            assert_eq!(max_delayed_send(&value), want, "{raw}");
        }
    }
}
