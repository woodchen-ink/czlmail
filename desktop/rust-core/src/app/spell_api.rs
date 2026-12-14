//! 拼写检查的界面接口 (Go `spellcheck.go`): 多语言检查的语言选择与检查入口。
//! 规则与文件格式在 [`crate::spell`], 这里只接上数据目录与界面事件。

use serde_json::Value;

use super::{App, Args, LocalMethod, args::reply};
use crate::{
    AppResult,
    spell::{SPELLCHECK_FILE, SpellCheckItem, SpellcheckStore},
};

/// 拼写检查语言变了, 无负载。
const EVENT_SPELLCHECK_CHANGED: &str = "spellcheck:changed";

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetSpellcheckSettings" => |a, _| reply(a.spellcheck().settings()),
        "SetSpellcheckLanguages" => set_languages,
        "CheckSpelling" => |a, args| {
            let items: Option<Vec<SpellCheckItem>> = args.get(0)?;
            reply(a.spellcheck().check_items(&items.unwrap_or_default())?)
        },
        "SpellSuggestions" => |a, args| {
            let (word, langs) = word_and_langs(args)?;
            reply(a.spellcheck().suggestions(&word, &langs)?)
        },
        "SpellAddWord" => |a, args| {
            let (word, langs) = word_and_langs(args)?;
            a.spellcheck().add_word(&word, &langs)?;
            Ok(Value::Null)
        },
        "SpellIgnoreWord" => |a, args| {
            let (word, langs) = word_and_langs(args)?;
            a.spellcheck().ignore_word(&word, &langs)?;
            Ok(Value::Null)
        },
        _ => return None,
    })
}

fn word_and_langs(args: &Args) -> AppResult<(String, Vec<String>)> {
    let word: String = args.get(0)?;
    let langs: Option<Vec<String>> = args.get(1)?;
    Ok((word, langs.unwrap_or_default()))
}

/// 选定多语言检查的语言; 空列表回到 WebView2 自带的单语言检查。
fn set_languages(a: &App, args: &Args) -> AppResult<Value> {
    let langs: Option<Vec<String>> = args.get(0)?;
    a.spellcheck().set_languages(&langs.unwrap_or_default())?;
    a.emit(EVENT_SPELLCHECK_CHANGED, Vec::new());
    Ok(Value::Null)
}

impl App {
    /// 数据目录下的 spellcheck.json: 与窗口位置一样是这台机器的事, 不进缓存库。
    fn spellcheck(&self) -> SpellcheckStore {
        SpellcheckStore::at(self.data_dir.join(SPELLCHECK_FILE))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::app::testing::TestApp;

    #[tokio::test]
    async fn languages_through_call() {
        let t = TestApp::new();
        let got = t.app.call("GetSpellcheckSettings", vec![]).await.unwrap();
        assert_eq!(got["supported"], cfg!(windows));
        assert!(got["languages"].is_array() && got["available"].is_array());

        t.app
            .call("SetSpellcheckLanguages", vec![json!(["cs-CZ", " en-US "])])
            .await
            .unwrap();
        assert!(t.events.names().contains(&"spellcheck:changed".to_owned()));
        assert_eq!(
            std::fs::read_to_string(t.dir.path().join("spellcheck.json")).unwrap(),
            r#"{"languages":["cs-CZ","en-US"]}"#
        );
        let err = t
            .app
            .call("SetSpellcheckLanguages", vec![json!(["cs,en"])])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2245);

        // 空列表与 null 都清空选择。
        t.app
            .call("SetSpellcheckLanguages", vec![json!(null)])
            .await
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(t.dir.path().join("spellcheck.json")).unwrap(),
            "{}"
        );
        // 没有要检查的段落时是空数组。
        assert_eq!(
            t.app.call("CheckSpelling", vec![json!([])]).await.unwrap(),
            json!([])
        );
    }
}
