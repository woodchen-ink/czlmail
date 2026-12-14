//! 生成与解析邮件过滤规则脚本。
//!
//! 脚本开头用注释块保存规则的 JSON 元数据, 格式与 Bulwark 相同:
//!
//! ```text
//! /* @metadata:begin
//! {"version":1,"rules":[...]}
//! @metadata:end */
//! ```
//!
//! 这样两个客户端编辑的是同一套规则, 互相都能读回来。
//! 没有元数据块的脚本 (手写或其它客户端生成) 只能用原始编辑器修改。
//! 生成的脚本与 Go 版逐字节一致 (元数据按 Go `json.Marshal` 的转义写出)。

mod error;
mod generate;
mod rule;

pub use error::{GenerateError, ParseError, RuleProblem};
pub use generate::generate;
pub use rule::{Action, Condition, Rule, StringOrArr};

use serde::Deserialize;

const META_BEGIN: &str = "/* @metadata:begin";
const META_END: &str = "@metadata:end */";

/// 只读 `rules`; `version` 仍按类型校验 (Go 解码时类型不符同样报错), `vacation` 忽略。
#[derive(Deserialize)]
struct Metadata {
    #[serde(
        rename = "version",
        default,
        deserialize_with = "crate::gojson::null_default"
    )]
    _version: i64,
    #[serde(default, deserialize_with = "crate::gojson::null_default")]
    rules: Vec<Rule>,
}

/// 从脚本中读出规则。空脚本没有规则; 没有元数据块的脚本报 [`ParseError::NoMetadata`]。
pub fn parse(script: &str) -> Result<Vec<Rule>, ParseError> {
    let start = script.find(META_BEGIN);
    let end = script.find(META_END);
    let (Some(start), Some(end)) = (start, end) else {
        return no_metadata(script);
    };
    if end < start {
        return no_metadata(script);
    }
    // 起止标记重叠 ("/* @metadata:begin" 与 "@metadata:end */" 共用字符) 时 Go 会越界崩溃;
    // 这里按没有元数据处理。
    let Some(body) = script.get(start + META_BEGIN.len()..end) else {
        return no_metadata(script);
    };
    let meta: Metadata = serde_json::from_str(body.trim()).map_err(ParseError::Metadata)?;
    Ok(meta.rules)
}

fn no_metadata(script: &str) -> Result<Vec<Rule>, ParseError> {
    if script.trim().is_empty() {
        return Ok(Vec::new());
    }
    Err(ParseError::NoMetadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bulwark 写入的真实脚本应能读回规则。
    const BULWARK_SCRIPT: &str = r#"/* @metadata:begin
{"version":1,"rules":[{"id":"1cbed157","name":"垃圾邮件","enabled":true,"matchType":"any","conditions":[{"field":"from","comparator":"contains","value":"17728013197"}],"actions":[{"type":"discard"}],"stopProcessing":false}]}
@metadata:end */

require ["imap4flags"];

# Rule: 垃圾邮件
if header :contains "From" "17728013197" {
    discard;
}"#;

    #[test]
    fn test_parse_bulwark() {
        let rules = parse(BULWARK_SCRIPT).unwrap();
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].name, "垃圾邮件");
        assert_eq!(rules[0].conditions[0].value.values()[0], "17728013197");
        assert!(matches!(
            parse("if true { keep; }"),
            Err(ParseError::NoMetadata)
        ));
    }

    #[test]
    fn test_generate_round_trip() {
        let rules = vec![
            Rule {
                id: "a".into(),
                name: "发票".into(),
                enabled: true,
                match_type: "all".into(),
                conditions: vec![
                    Condition {
                        field: "subject".into(),
                        comparator: "contains".into(),
                        value: StringOrArr::from(vec!["发票".to_owned()]),
                        header_name: String::new(),
                    },
                    Condition {
                        field: "from".into(),
                        comparator: "ends_with".into(),
                        value: StringOrArr::from(vec!["@a.com".to_owned(), "@b.com".to_owned()]),
                        header_name: String::new(),
                    },
                ],
                actions: vec![
                    Action {
                        kind: "move".into(),
                        value: "财务".into(),
                    },
                    Action {
                        kind: "mark_read".into(),
                        value: String::new(),
                    },
                ],
                stop_processing: true,
            },
            Rule {
                id: "b".into(),
                name: "停用".into(),
                enabled: false,
                match_type: "any".into(),
                conditions: vec![Condition {
                    field: "body".into(),
                    comparator: "contains".into(),
                    value: StringOrArr::from(vec!["x".to_owned()]),
                    header_name: String::new(),
                }],
                actions: vec![Action {
                    kind: "discard".into(),
                    value: String::new(),
                }],
                stop_processing: false,
            },
        ];
        let script = generate(&rules).unwrap();
        for want in [
            r#"require ["fileinto", "imap4flags"];"#,
            r#"if allof (header :contains "Subject" "发票", header :matches "From" ["*@a.com", "*@b.com"]) {"#,
            r#"fileinto "财务";"#,
            r#"addflag "\\Seen";"#,
            "stop;",
        ] {
            assert!(script.contains(want), "missing {want:?} in:\n{script}");
        }
        assert!(
            !script.contains("body :contains"),
            "disabled rule must not be emitted"
        );
        let back = parse(&script).unwrap();
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].conditions[1].value.values()[1], "@b.com");
        assert!(!back[1].enabled);
        // 单值条件在元数据里仍是字符串, 与 Bulwark 写入的格式一致。
        assert!(
            script.contains(r#""value":"发票""#),
            "single value should stay a JSON string"
        );
    }
}
