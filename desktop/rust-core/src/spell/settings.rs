//! 拼写检查的语言选择, 以及界面调用的检查入口 (Go 版 `spellcheck.go` 中不依赖 App 的部分)。
//!
//! Windows 上 WebView2 自带的拼写检查只认一种语言 (跟着 Windows 显示语言), 也没有接口改它。
//! 用户选了语言时, 编辑器关掉 WebView2 的检查, 改由 Windows 拼写检查 API 按所选的几种语言检查,
//! 一个词在任一语言里正确就不标; 不选时照旧用 WebView2 自带的检查。
//! 不去改 WebView2 的 Preferences (intl.accept_languages): 它同时决定 navigator.languages,
//! 会带偏界面的「跟随系统语言」。
//!
//! 选择存在数据目录的 spellcheck.json 而不是缓存库: 与窗口位置一样是这台机器的事。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Misspelling, SpellError};
use crate::gojson::null_default;

pub const SPELLCHECK_FILE: &str = "spellcheck.json";

/// 一个词最多给几条改法。
const SUGGESTION_LIMIT: usize = 8;

#[derive(Debug, Default, Serialize, Deserialize)]
struct SpellcheckState {
    /// 自己检查拼写用的语言 (Windows 拼写检查 API); 非空时编辑器关掉 WebView2 的检查。
    #[serde(
        default,
        deserialize_with = "null_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    languages: Vec<String>,
}

/// 设置界面看到的拼写检查语言。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpellcheckSettings {
    /// 只在 Windows 上为真; 其他平台的 WebView 用系统自己的拼写检查设置。
    pub supported: bool,
    /// 多语言检查选中的语言。
    pub languages: Vec<String>,
    /// Windows 能检查的全部语言 (BCP 47)。
    pub available: Vec<String>,
}

/// 编辑器送来检查的一段文字; `langs` 为空时用设置里的语言。
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct SpellCheckItem {
    #[serde(default, deserialize_with = "null_default")]
    pub text: String,
    #[serde(default, deserialize_with = "null_default")]
    pub langs: Vec<String>,
}

/// 一份 spellcheck.json。程序里指向数据目录, 测试指向临时目录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpellcheckStore {
    path: PathBuf,
}

impl SpellcheckStore {
    /// 数据目录下的 spellcheck.json。
    pub fn app() -> crate::AppResult<Self> {
        Ok(Self::at(crate::paths::data_dir()?.join(SPELLCHECK_FILE)))
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// 读不到或读不懂时为空 (跟随 WebView2 自带的检查)。
    fn load(&self) -> SpellcheckState {
        std::fs::read(&self.path)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default()
    }

    fn save(&self, state: &SpellcheckState) -> Result<(), SpellError> {
        let data = serde_json::to_vec(state).map_err(|e| SpellError::Save(e.into()))?;
        write_private(&self.path, &data).map_err(SpellError::Save)
    }

    /// 设置页的拼写检查状态。读不到 Windows 的语言时只记日志, 列表留空。
    pub fn settings(&self) -> SpellcheckSettings {
        let mut out = SpellcheckSettings {
            supported: cfg!(windows),
            languages: Vec::new(),
            available: Vec::new(),
        };
        if !out.supported {
            return out;
        }
        match super::languages() {
            Ok(langs) => {
                // 带私用子标记的不是给人选的语言: 中文输入法装的拼音词典报成 "zh-Latn-CN-x-ext"。
                out.available = langs
                    .into_iter()
                    .filter(|l| !l.to_lowercase().contains("-x-"))
                    .collect();
                out.languages = self.load().languages;
            }
            Err(err) => tracing::warn!(%err, "spell checker languages"),
        }
        out
    }

    /// 选定多语言检查的语言; 空列表回到 WebView2 自带的单语言检查。
    /// 保存成功后由调用方通知界面 (`spellcheck:changed`)。
    pub fn set_languages(&self, langs: &[String]) -> Result<(), SpellError> {
        let mut clean = Vec::with_capacity(langs.len());
        for l in langs {
            let l = l.trim();
            if l.is_empty() || !valid_language(l) {
                return Err(SpellError::InvalidLanguage);
            }
            clean.push(l.to_owned());
        }
        let mut state = self.load();
        state.languages = clean;
        self.save(&state)
    }

    /// 一段文字要用的语言: 编辑器标了语言的用标的, 否则用设置里的。
    fn langs_for(&self, langs: &[String]) -> Vec<String> {
        if langs.is_empty() {
            self.load().languages
        } else {
            langs.to_vec()
        }
    }

    /// 检查编辑器里的若干段文字, 返回每段里没有一种语言认可的范围 (UTF-16 下标)。
    pub fn check_items(
        &self,
        items: &[SpellCheckItem],
    ) -> Result<Vec<Vec<Misspelling>>, SpellError> {
        items
            .iter()
            .map(|it| super::check(&it.text, &self.langs_for(&it.langs)))
            .collect()
    }

    /// 一个词在这些语言里的改法, 最多 8 个。
    pub fn suggestions(&self, word: &str, langs: &[String]) -> Result<Vec<String>, SpellError> {
        super::suggest(word, &self.langs_for(langs), SUGGESTION_LIMIT)
    }

    /// 把词加进 Windows 的用户词典 (每种语言各一份, 其他程序也用)。
    pub fn add_word(&self, word: &str, langs: &[String]) -> Result<(), SpellError> {
        super::add(word, &self.langs_for(langs))
    }

    /// 在本次运行里不再标这个词。
    pub fn ignore_word(&self, word: &str, langs: &[String]) -> Result<(), SpellError> {
        super::ignore(word, &self.langs_for(langs))
    }
}

/// 接受 BCP 47 形式的语言标记 ("cs"、"en-US"), 空串表示跟随 Windows。
fn valid_language(lang: &str) -> bool {
    lang.len() <= 16 && lang.chars().all(|c| c.is_ascii_alphabetic() || c == '-')
}

/// 写文件, Unix 上权限 0600 (同 Go 版 `os.WriteFile(path, data, 0o600)`)。
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_spellcheck_language() {
        for ok in ["", "cs", "en-US"] {
            assert!(valid_language(ok), "{ok:?} rejected");
        }
        let long = "a".repeat(20);
        for bad in ["cs,en", "../x", "cs\n", long.as_str()] {
            assert!(!valid_language(bad), "{bad:?} accepted");
        }
    }

    #[test]
    fn languages_round_trip_through_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = SpellcheckStore::at(dir.path().join(SPELLCHECK_FILE));
        assert!(store.langs_for(&[]).is_empty());

        store
            .set_languages(&[" cs-CZ ".to_owned(), "en-US".to_owned()])
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(SPELLCHECK_FILE)).unwrap(),
            r#"{"languages":["cs-CZ","en-US"]}"#
        );
        assert_eq!(store.langs_for(&[]), vec!["cs-CZ", "en-US"]);
        // 编辑器标了语言的段落用标的语言。
        assert_eq!(store.langs_for(&["ru".to_owned()]), vec!["ru"]);

        let err = store.set_languages(&["cs,en".to_owned()]).unwrap_err();
        assert_eq!(err.code(), 2245);
        // 空串也不收 (TrimSpace 后为空)。
        assert!(store.set_languages(&["  ".to_owned()]).is_err());
        assert_eq!(store.langs_for(&[]), vec!["cs-CZ", "en-US"]);

        // 清空后文件里不写 languages (omitempty)。
        store.set_languages(&[]).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(SPELLCHECK_FILE)).unwrap(),
            "{}"
        );
    }

    #[test]
    fn damaged_file_reads_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SPELLCHECK_FILE);
        std::fs::write(&path, b"{").unwrap();
        assert!(SpellcheckStore::at(&path).langs_for(&[]).is_empty());
        std::fs::write(&path, br#"{"languages":null}"#).unwrap();
        assert!(SpellcheckStore::at(&path).langs_for(&[]).is_empty());
    }

    #[test]
    fn settings_json_shape() {
        let dir = tempfile::tempdir().unwrap();
        let settings = SpellcheckStore::at(dir.path().join(SPELLCHECK_FILE)).settings();
        assert_eq!(settings.supported, cfg!(windows));
        assert!(
            settings
                .available
                .iter()
                .all(|l| !l.to_lowercase().contains("-x-"))
        );
        let json = serde_json::to_value(&settings).unwrap();
        assert!(json["languages"].is_array() && json["available"].is_array());
    }

    /// 真实的 Windows 拼写检查: 英文里拼错的词被标出, 正确的词不标; 编辑器的 UTF-16 下标。
    #[cfg(windows)]
    #[test]
    fn windows_checks_real_text() {
        if !super::super::supported() {
            eprintln!("skipped: Windows spell checker unavailable");
            return;
        }
        let langs = super::super::languages().unwrap();
        let Some(en) = langs.iter().find(|l| l.starts_with("en")).cloned() else {
            eprintln!("skipped: no English dictionary");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let store = SpellcheckStore::at(dir.path().join(SPELLCHECK_FILE));
        let got = store
            .check_items(&[SpellCheckItem {
                text: "čau this is speling".to_owned(),
                langs: vec![en.clone()],
            }])
            .unwrap();
        assert_eq!(got.len(), 1);
        assert!(
            got[0].iter().any(|e| e.start == 12 && e.length == 7),
            "{got:?}"
        );
        let suggestions = store.suggestions("speling", &[en]).unwrap();
        assert!(suggestions.len() <= SUGGESTION_LIMIT);
        assert!(
            suggestions.iter().any(|s| s == "spelling"),
            "{suggestions:?}"
        );
    }
}
