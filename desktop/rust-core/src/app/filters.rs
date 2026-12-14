//! 邮件过滤器 (Go `api_filters.go`) 里不碰服务器的部分: 脚本与规则互转。
//!
//! 读写服务器上的 SieveScript (`GetFilters` / `SaveFilters` / `SaveSieveScript`) 在 `filters_api`:
//! 读到的脚本经 [`filter_state`] 给界面, 界面给的规则经 [`filter_script`] 生成脚本。

use serde::Serialize;

use crate::{
    AppError, AppResult,
    sieve::{self, ParseError, Rule},
};

/// 过滤器页面的数据。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct FilterState {
    /// 为假表示现有脚本不是规则编辑器生成的, 只能用原始编辑器修改。
    pub(crate) managed: bool,
    /// Go 里 managed 为假时是 nil, 给界面的是 null。
    pub(crate) rules: Option<Vec<Rule>>,
    pub(crate) script: String,
}

/// 规则编辑器写的元数据块读不懂。Go 版把解析错误原样交给界面 (不带码), 这里新编 2199;
/// 不能用 2180: 那是 Go 版的「SieveScript/get 响应异常」, 界面按码显示说明会说错。
pub(crate) const CODE_BAD_METADATA: u16 = 2199;

/// 服务器上的脚本 (没有脚本时为空串) 转成界面的数据; 元数据块损坏时报 [`CODE_BAD_METADATA`]。
pub(crate) fn filter_state(script: String) -> AppResult<FilterState> {
    match sieve::parse(&script) {
        Ok(rules) => Ok(FilterState {
            managed: true,
            rules: Some(rules),
            script,
        }),
        Err(ParseError::NoMetadata) => Ok(FilterState {
            managed: false,
            rules: None,
            script,
        }),
        Err(err) => {
            tracing::warn!(error = %err, "read filter rules");
            Err(AppError::new(
                CODE_BAD_METADATA,
                "filter rules in the script cannot be read",
            ))
        }
    }
}

/// 按规则生成要保存的脚本; 规则写不成 Sieve 时报 2181。
pub(crate) fn filter_script(rules: &[Rule]) -> AppResult<String> {
    Ok(sieve::generate(rules)?)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rules_round_trip_through_the_script() {
        let rules: Vec<Rule> = serde_json::from_value(json!([{
            "id": "r1", "name": "Faktury", "enabled": true, "matchType": "all",
            "conditions": [{"field": "from", "comparator": "contains", "value": "billing@"}],
            "actions": [{"type": "move", "value": "Faktury"}], "stopProcessing": false,
        }]))
        .unwrap();
        let script = filter_script(&rules).unwrap();
        let state = filter_state(script.clone()).unwrap();
        assert!(state.managed);
        assert_eq!(state.rules.as_deref(), Some(rules.as_slice()));
        assert_eq!(state.script, script);

        // 空脚本没有规则; 别的客户端写的脚本只能用原始编辑器。
        assert_eq!(filter_state(String::new()).unwrap().rules, Some(Vec::new()));
        // 元数据块损坏: 2199, 不与 SieveScript/get 响应异常的 2180 混用。
        let broken = script.replacen("\"r1\"", "r1", 1);
        assert_ne!(broken, script);
        assert_eq!(filter_state(broken).unwrap_err().code, CODE_BAD_METADATA);
        assert_ne!(CODE_BAD_METADATA, 2180);
        let raw = filter_state("require \"fileinto\";\nfileinto \"x\";".into()).unwrap();
        assert_eq!(
            serde_json::to_value(&raw).unwrap(),
            json!({"managed": false, "rules": null, "script": "require \"fileinto\";\nfileinto \"x\";"})
        );
    }
}
