//! 模板占位符 `{{名字}}` 的提取与替换。

use std::collections::{HashMap, HashSet};

use jiff::{ZonedDateTime, civil::Weekday};

// 内置占位符, 套用模板时自动填充, 无需用户输入。
pub const PLACEHOLDER_DATE: &str = "date";
pub const PLACEHOLDER_DAY_OF_WEEK: &str = "day_of_week";
pub const PLACEHOLDER_SENDER_NAME: &str = "sender_name";
pub const PLACEHOLDER_RECIPIENT: &str = "recipient_name";

/// 供界面区分"自动填充"与"需要你填"。
pub const BUILTIN_PLACEHOLDERS: [&str; 4] = [
    PLACEHOLDER_DATE,
    PLACEHOLDER_DAY_OF_WEEK,
    PLACEHOLDER_SENDER_NAME,
    PLACEHOLDER_RECIPIENT,
];

/// 文本里的一个占位符: 整段 `{{name}}` 的字节范围与名字。
struct Placeholder<'a> {
    start: usize,
    end: usize,
    name: &'a str,
}

/// 只认 `{{标识符}}` (`[a-zA-Z_][a-zA-Z0-9_]*`), 中间不允许空格。
///
/// 严格匹配是有意的: 邮件正文里出现 {{ 的情况远不止模板变量(代码片段、
/// 模板引擎的原样示例都会), 放宽规则会让这些内容被意外替换掉。
/// 与 Go 版的正则一样从左到右找互不重叠的匹配。
fn placeholders(text: &str) -> Vec<Placeholder<'_>> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        if b[i] == b'{' && b[i + 1] == b'{' {
            let name_start = i + 2;
            let name_len = b[name_start..]
                .iter()
                .enumerate()
                .take_while(|&(k, c)| {
                    c.is_ascii_alphabetic() || *c == b'_' || (k > 0 && c.is_ascii_digit())
                })
                .count();
            let name_end = name_start + name_len;
            if name_len > 0 && b[name_end..].starts_with(b"}}") {
                out.push(Placeholder {
                    start: i,
                    end: name_end + 2,
                    // 名字只含 ASCII, 边界必在字符边界上。
                    name: &text[name_start..name_end],
                });
                i = name_end + 2;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// 取出模板里出现的全部占位符, 去重并保持首次出现的顺序。
pub fn extract_placeholders(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    placeholders(text)
        .into_iter()
        .filter(|p| seen.insert(p.name))
        .map(|p| p.name.to_owned())
        .collect()
}

/// 自动填充内置占位符所需的上下文。
#[derive(Debug, Clone, Default)]
pub struct PlaceholderContext {
    pub sender_name: String,
    pub recipient_name: String,
    /// 当前时间 (带时区, 日期按它的时区写); `None` 取本机现在。
    pub now: Option<ZonedDateTime>,
    /// 界面语言里的星期名, 空则用中文 (周一…)。
    pub day_of_week: String,
}

/// 替换文本中的占位符。
///
/// 未提供值的占位符**原样保留**而不是替换成空串: 一封发出去的信里留着
/// {{company}} 固然难看, 但比悄无声息地少了一段话要好 —— 前者用户能看见并修正。
pub fn apply_placeholders(
    text: &str,
    values: &HashMap<String, String>,
    ctx: &PlaceholderContext,
) -> String {
    let now = ctx.now.clone().unwrap_or_else(ZonedDateTime::now);
    let day_of_week = if ctx.day_of_week.is_empty() {
        weekday_zh(now.weekday()).to_owned()
    } else {
        ctx.day_of_week.clone()
    };
    let builtin: HashMap<&str, String> = HashMap::from([
        (PLACEHOLDER_DATE, now.strftime("%Y-%m-%d").to_string()),
        (PLACEHOLDER_DAY_OF_WEEK, day_of_week),
        (PLACEHOLDER_SENDER_NAME, ctx.sender_name.clone()),
        (PLACEHOLDER_RECIPIENT, ctx.recipient_name.clone()),
    ]);

    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for p in placeholders(text) {
        out.push_str(&text[last..p.start]);
        // 用户提供的值优先于内置值, 使得内置占位符也能被显式覆盖。
        let value = values
            .get(p.name)
            .filter(|v| !v.is_empty())
            .or_else(|| builtin.get(p.name).filter(|v| !v.is_empty()));
        out.push_str(value.map_or(&text[p.start..p.end], String::as_str));
        last = p.end;
    }
    out.push_str(&text[last..]);
    out
}

fn weekday_zh(d: Weekday) -> &'static str {
    match d {
        Weekday::Sunday => "周日",
        Weekday::Monday => "周一",
        Weekday::Tuesday => "周二",
        Weekday::Wednesday => "周三",
        Weekday::Thursday => "周四",
        Weekday::Friday => "周五",
        Weekday::Saturday => "周六",
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use jiff::{ZonedDateTime, civil::date, tz::TimeZone};

    use super::{PlaceholderContext, apply_placeholders, extract_placeholders};

    #[test]
    fn extract_placeholders_cases() {
        let cases: [(&str, &[&str]); 5] = [
            ("你好 {{name}}", &["name"]),
            (
                "{{greeting}} {{name}}, 欢迎来到 {{company}}",
                &["greeting", "name", "company"],
            ),
            ("{{name}} 与 {{name}}", &["name"]),
            // 带空格、单括号、空占位符都不算变量 —— 正文里出现 {{ 的场景很多,
            // 放宽规则会误伤代码片段一类的内容。
            ("{{}} {name} {{ name }}", &[]),
            ("没有占位符", &[]),
        ];
        for (input, want) in cases {
            assert_eq!(extract_placeholders(input), want, "{input:?}");
        }
    }

    #[test]
    fn apply_placeholders_builtins() {
        let mut ctx = PlaceholderContext {
            sender_name: "wood".into(),
            recipient_name: "客户".into(),
            // 周三
            now: Some(
                date(2026, 9, 16)
                    .at(10, 0, 0, 0)
                    .to_zoned_datetime(TimeZone::UTC)
                    .unwrap(),
            ),
            day_of_week: String::new(),
        };
        let got = apply_placeholders(
            "{{recipient_name}}你好，今天是 {{date}}（{{day_of_week}}），{{sender_name}}",
            &HashMap::new(),
            &ctx,
        );
        assert_eq!(got, "客户你好，今天是 2026-09-16（周三），wood");
        // 界面语言的星期名由调用方给出。
        ctx.day_of_week = "středa".into();
        assert_eq!(
            apply_placeholders("dnes je {{day_of_week}}", &HashMap::new(), &ctx),
            "dnes je středa"
        );
    }

    /// 未提供值的占位符必须原样保留 —— 替换成空串会让发出去的信悄悄少一段话。
    #[test]
    fn apply_placeholders_keeps_unknown() {
        let got = apply_placeholders(
            "合同编号 {{contract_no}}",
            &HashMap::new(),
            &PlaceholderContext::default(),
        );
        assert_eq!(got, "合同编号 {{contract_no}}", "未知占位符应原样保留");
    }

    /// 用户提供的值优先于内置值。
    #[test]
    fn apply_placeholders_user_overrides_builtin() {
        let ctx = PlaceholderContext {
            sender_name: "wood".into(),
            now: Some(ZonedDateTime::now()),
            ..PlaceholderContext::default()
        };
        let values = HashMap::from([("sender_name".to_owned(), "CZL 客服".to_owned())]);
        assert_eq!(
            apply_placeholders("{{sender_name}}", &values, &ctx),
            "CZL 客服"
        );
    }
}
