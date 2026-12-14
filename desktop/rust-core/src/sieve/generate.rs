//! 规则 → Sieve 脚本。

use std::collections::BTreeSet;

use serde::Serialize;

use super::error::{GenerateError, RuleProblem};
use super::rule::{Action, Condition, Rule};
use super::{META_BEGIN, META_END};

#[derive(Serialize)]
struct Metadata<'a> {
    version: i64,
    rules: &'a [Rule],
}

/// 生成完整脚本。停用的规则只保存在元数据里。
pub fn generate(rules: &[Rule]) -> Result<String, GenerateError> {
    let meta =
        crate::gojson::to_string(&Metadata { version: 1, rules }).map_err(GenerateError::Encode)?;

    let mut requires: BTreeSet<&str> = BTreeSet::new();
    let mut body: Vec<String> = Vec::new();
    for r in rules {
        if !r.enabled || r.conditions.is_empty() || r.actions.is_empty() {
            continue;
        }
        let mut conds = Vec::with_capacity(r.conditions.len());
        for c in &r.conditions {
            let s = condition(c).map_err(|reason| GenerateError::InvalidRule {
                rule: r.name.clone(),
                reason,
            })?;
            match c.field.as_str() {
                "body" => {
                    requires.insert("body");
                }
                "attachment" => {
                    requires.insert("mime");
                }
                _ => {}
            }
            conds.push(s);
        }
        let test = if conds.len() > 1 {
            let op = if r.match_type == "any" {
                "anyof"
            } else {
                "allof"
            };
            format!("{op} ({})", conds.join(", "))
        } else {
            conds.concat()
        };
        let mut acts = Vec::with_capacity(r.actions.len() + 1);
        for a in &r.actions {
            let Some((s, req)) = action(a) else { continue };
            requires.extend(req);
            acts.push(format!("    {s}"));
        }
        if r.stop_processing {
            acts.push("    stop;".to_owned());
        }
        body.push(String::new());
        body.push(format!("# Rule: {}", r.name.replace('\n', " ")));
        body.push(format!("if {test} {{"));
        body.push(acts.join("\n"));
        body.push("}".to_owned());
    }

    let mut lines = vec![
        META_BEGIN.to_owned(),
        meta,
        META_END.to_owned(),
        String::new(),
    ];
    if !requires.is_empty() {
        let list: Vec<String> = requires.iter().map(|r| quote(r)).collect();
        lines.push(format!("require [{}];", list.join(", ")));
    }
    lines.extend(body);
    Ok(lines.join("\n") + "\n")
}

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        if c == '\\' || c == '"' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// 一个值写成字符串, 多个 (或零个) 写成列表。空值跳过。
fn string_arg(values: &[String], transform: impl Fn(&str) -> String) -> String {
    let out: Vec<String> = values
        .iter()
        .filter(|v| !v.is_empty())
        .map(|v| quote(&transform(v)))
        .collect();
    match out.as_slice() {
        [one] => one.clone(),
        _ => format!("[{}]", out.join(", ")),
    }
}

fn as_is(v: &str) -> String {
    v.to_owned()
}

fn condition(c: &Condition) -> Result<String, RuleProblem> {
    let values = c.value.values();
    match c.field.as_str() {
        "size" => {
            let first = values.first().ok_or(RuleProblem::SizeNeedsValue)?;
            let op = if c.comparator == "greater_than" {
                ":over"
            } else {
                ":under"
            };
            return Ok(format!("size {op} {}", first.trim()));
        }
        "body" => {
            let m = if c.comparator == "is" {
                ":is"
            } else {
                ":contains"
            };
            return Ok(format!("body {m} {}", string_arg(values, as_is)));
        }
        "attachment" => {
            if c.comparator == "has_any" {
                return Ok(
                    r#"header :mime :anychild :contains "Content-Disposition" "attachment""#
                        .to_owned(),
                );
            }
            let arg = string_arg(values, |ext| {
                format!("*.{}*", ext.trim_start_matches(['.', '*']))
            });
            return Ok(format!(
                r#"header :mime :anychild :matches ["Content-Disposition", "Content-Type"] {arg}"#
            ));
        }
        _ => {}
    }
    if values.is_empty() {
        return Err(RuleProblem::NeedsValue(c.field.clone()));
    }
    let header = match c.field.as_str() {
        "from" => "From",
        "to" => "To",
        "cc" => "Cc",
        "subject" => "Subject",
        "header" if c.header_name.is_empty() => "X-Unknown",
        "header" => c.header_name.as_str(),
        _ => return Err(RuleProblem::UnknownField(c.field.clone())),
    };
    let h = quote(header);
    Ok(match c.comparator.as_str() {
        "not_contains" => format!("not header :contains {h} {}", string_arg(values, as_is)),
        "is" => format!("header :is {h} {}", string_arg(values, as_is)),
        "not_is" => format!("not header :is {h} {}", string_arg(values, as_is)),
        "starts_with" => format!(
            "header :matches {h} {}",
            string_arg(values, |v| format!("{v}*"))
        ),
        "ends_with" => format!(
            "header :matches {h} {}",
            string_arg(values, |v| format!("*{v}"))
        ),
        "matches" => format!("header :matches {h} {}", string_arg(values, as_is)),
        _ => format!("header :contains {h} {}", string_arg(values, as_is)),
    })
}

/// 动作对应的 Sieve 语句与需要的扩展; 不认识的动作跳过。
fn action(a: &Action) -> Option<(String, &'static [&'static str])> {
    Some(match a.kind.as_str() {
        "move" => (format!("fileinto {};", quote(&a.value)), &["fileinto"]),
        "copy" => (
            format!("fileinto :copy {};", quote(&a.value)),
            &["fileinto", "copy"],
        ),
        "forward" => (format!("redirect {};", quote(&a.value)), &[]),
        "mark_read" => (r#"addflag "\\Seen";"#.to_owned(), &["imap4flags"]),
        "star" => (r#"addflag "\\Flagged";"#.to_owned(), &["imap4flags"]),
        "add_label" => (
            format!("addflag {};", quote(&format!("$label:{}", a.value))),
            &["imap4flags"],
        ),
        "discard" => ("discard;".to_owned(), &[]),
        "reject" => (format!("reject {};", quote(&a.value)), &["reject"]),
        "keep" => ("keep;".to_owned(), &[]),
        "stop" => ("stop;".to_owned(), &[]),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sieve::StringOrArr;

    fn cond(field: &str, comparator: &str, values: &[&str]) -> Condition {
        Condition {
            field: field.into(),
            comparator: comparator.into(),
            value: StringOrArr::from(values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>()),
            header_name: String::new(),
        }
    }

    // 期望脚本由 Go 版 sieve.Generate 对同一组规则生成, 逐字节比较。
    #[test]
    fn generate_matches_go_bytes() {
        let rules = vec![
            Rule {
                id: "r1".into(),
                name: "a\n<b> & \"c\"".into(),
                enabled: true,
                match_type: "any".into(),
                conditions: vec![
                    cond("size", "greater_than", &[" 100K "]),
                    cond("attachment", "has_type", &[".pdf", "*.zip"]),
                    Condition {
                        header_name: "X-Spam".into(),
                        ..cond("header", "not_is", &["yes", ""])
                    },
                    cond("body", "is", &["x\\y"]),
                ],
                actions: vec![
                    Action {
                        kind: "copy".into(),
                        value: "A/B".into(),
                    },
                    Action {
                        kind: "add_label".into(),
                        value: "work".into(),
                    },
                    Action {
                        kind: "unknown".into(),
                        value: String::new(),
                    },
                    Action {
                        kind: "reject".into(),
                        value: "no \"thanks\"".into(),
                    },
                ],
                stop_processing: false,
            },
            Rule {
                id: "r2".into(),
                name: "附件".into(),
                enabled: true,
                match_type: "all".into(),
                conditions: vec![cond("attachment", "has_any", &[])],
                actions: vec![Action {
                    kind: "star".into(),
                    value: String::new(),
                }],
                stop_processing: true,
            },
        ];
        let want = "/* @metadata:begin\n{\"version\":1,\"rules\":[{\"id\":\"r1\",\"name\":\"a\\n\\u003cb\\u003e \\u0026 \\\"c\\\"\",\"enabled\":true,\"matchType\":\"any\",\"conditions\":[{\"field\":\"size\",\"comparator\":\"greater_than\",\"value\":\" 100K \"},{\"field\":\"attachment\",\"comparator\":\"has_type\",\"value\":[\".pdf\",\"*.zip\"]},{\"field\":\"header\",\"comparator\":\"not_is\",\"value\":[\"yes\",\"\"],\"headerName\":\"X-Spam\"},{\"field\":\"body\",\"comparator\":\"is\",\"value\":\"x\\\\y\"}],\"actions\":[{\"type\":\"copy\",\"value\":\"A/B\"},{\"type\":\"add_label\",\"value\":\"work\"},{\"type\":\"unknown\"},{\"type\":\"reject\",\"value\":\"no \\\"thanks\\\"\"}],\"stopProcessing\":false},{\"id\":\"r2\",\"name\":\"附件\",\"enabled\":true,\"matchType\":\"all\",\"conditions\":[{\"field\":\"attachment\",\"comparator\":\"has_any\",\"value\":[]}],\"actions\":[{\"type\":\"star\"}],\"stopProcessing\":true}]}\n@metadata:end */\n\nrequire [\"body\", \"copy\", \"fileinto\", \"imap4flags\", \"mime\", \"reject\"];\n\n# Rule: a <b> & \"c\"\nif anyof (size :over 100K, header :mime :anychild :matches [\"Content-Disposition\", \"Content-Type\"] [\"*.pdf*\", \"*.zip*\"], not header :is \"X-Spam\" \"yes\", body :is \"x\\\\y\") {\n    fileinto :copy \"A/B\";\n    addflag \"$label:work\";\n    reject \"no \\\"thanks\\\"\";\n}\n\n# Rule: 附件\nif header :mime :anychild :contains \"Content-Disposition\" \"attachment\" {\n    addflag \"\\\\Flagged\";\n    stop;\n}\n";
        assert_eq!(generate(&rules).unwrap(), want);
    }

    #[test]
    fn generate_empty() {
        assert_eq!(
            generate(&[]).unwrap(),
            "/* @metadata:begin\n{\"version\":1,\"rules\":[]}\n@metadata:end */\n\n"
        );
    }

    #[test]
    fn invalid_rules() {
        let rule = |c: Condition| Rule {
            name: "x".into(),
            enabled: true,
            conditions: vec![c],
            actions: vec![Action {
                kind: "keep".into(),
                value: String::new(),
            }],
            ..Rule::default()
        };
        let err = |c| match generate(&[rule(c)]) {
            Err(GenerateError::InvalidRule { reason, .. }) => Some(reason),
            _ => None,
        };
        assert_eq!(
            err(cond("size", "less_than", &[])),
            Some(RuleProblem::SizeNeedsValue)
        );
        assert_eq!(
            err(cond("from", "is", &[])),
            Some(RuleProblem::NeedsValue("from".into()))
        );
        assert_eq!(
            err(cond("bcc", "is", &["a"])),
            Some(RuleProblem::UnknownField("bcc".into()))
        );
    }
}
