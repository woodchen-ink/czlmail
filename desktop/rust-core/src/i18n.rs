//! 后端与界面共用同一套语言文件 (`desktop/frontend/lib/i18n/<id>.json`)。
//!
//! 规则与界面的 `lib/i18n` 相同: 中文是源语言, 原文即 key; 译文里的 `{0}` `{1}` 按参数顺序替换,
//! 插入的值不再解释; 查不到的原文原样返回。同一个中文词按位置要不同译法时, 词典里另有
//! `原文|上下文` 键 ([`Catalog::t_context`]), 没有时退回原文的译文。
//!
//! 后端自己展示给用户的文案 (系统通知、托盘菜单、文件对话框) 写 `t("中文原文", ...)`, 新原文要同时加进
//! 每个 `<id>.json`: 测试经 `scan` 扫出全部原文核对 (缺了就会在通知、托盘里漏出中文)。

mod embedded;
#[cfg(any(test, feature = "test-support"))]
mod scan;

use std::collections::BTreeMap;
use std::fmt::Display;
use std::sync::LazyLock;

use crate::store::Translations;

#[cfg(any(test, feature = "test-support"))]
pub use scan::{SourceText, scan_sources};

/// 源语言 (中文) 的 id, 不需要词典。
pub const SOURCE: &str = "zh-CN";

/// 上下文键的分隔符: `已发送|folder` 是「已发送」作文件夹名时的译法 (gettext 的 msgctxt)。
/// 上下文是小写 ASCII 单词; 原文本身也必须是普通键。
pub const CONTEXT_SEPARATOR: &str = "|";

/// 没有任何支持的系统语言时用的语言 (同界面 `systemLocale`)。
const FALLBACK: &str = "en";

#[derive(Debug, thiserror::Error)]
pub enum I18nError {
    /// 语言文件不是 `{"原文": "译文"}` 形式的 JSON。词典随程序编进来, 坏了是构建问题。
    #[error("i18n {locale}.json")]
    Parse {
        locale: String,
        #[source]
        source: serde_json::Error,
    },
}

/// 加载好的全部词典, 只读, 可并发使用。
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    messages: BTreeMap<String, BTreeMap<String, String>>,
}

/// 随程序编进来的词典。解析失败 (构建问题, 测试会拦下) 时记日志并只用源语言, 不让程序起不来。
pub fn catalog() -> &'static Catalog {
    static CATALOG: LazyLock<Catalog> =
        LazyLock::new(|| match Catalog::load(embedded::FILES.iter().copied()) {
            Ok(c) => c,
            Err(err) => {
                tracing::error!(error = %err, "load embedded dictionaries");
                Catalog::default()
            }
        });
    &CATALOG
}

impl Catalog {
    /// 读取词典: `(语言 id, 文件内容)`。
    pub fn load<'a>(
        files: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, I18nError> {
        let mut messages = BTreeMap::new();
        for (locale, data) in files {
            let dict: BTreeMap<String, String> =
                serde_json::from_str(data).map_err(|source| I18nError::Parse {
                    locale: locale.to_owned(),
                    source,
                })?;
            messages.insert(locale.to_owned(), dict);
        }
        Ok(Self { messages })
    }

    /// 是否支持该语言 (源语言总是支持)。
    pub fn has(&self, locale: &str) -> bool {
        locale == SOURCE || self.messages.contains_key(locale)
    }

    /// 支持的语言 id: 源语言在前, 其余按 id 排序。
    pub fn locales(&self) -> Vec<&str> {
        std::iter::once(SOURCE)
            .chain(self.messages.keys().map(String::as_str))
            .collect()
    }

    /// 原文在该语言下的译文; 没有时为 None。
    pub fn lookup(&self, locale: &str, source: &str) -> Option<&str> {
        self.messages
            .get(locale)
            .and_then(|dict| dict.get(source))
            .map(String::as_str)
    }

    /// 没有词典的语言按源语言处理 (界面告知的语言经这里再用)。
    pub fn normalize<'a>(&self, locale: &'a str) -> &'a str {
        if self.has(locale) { locale } else { SOURCE }
    }

    /// 翻译原文并替换占位符。源语言或查不到时用原文本身作模板。
    pub fn t(&self, locale: &str, source: &str, values: &[&dyn Display]) -> String {
        let template = self.lookup(locale, source).unwrap_or(source);
        substitute(template, values)
    }

    /// 按上下文翻译 (`原文|上下文` 键), 没有这个键时同 [`Catalog::t`]。
    pub fn t_context(
        &self,
        locale: &str,
        context: &str,
        source: &str,
        values: &[&dyn Display],
    ) -> String {
        let key = format!("{source}{CONTEXT_SEPARATOR}{context}");
        match self.lookup(locale, &key) {
            Some(template) => substitute(template, values),
            None => self.t(locale, source, values),
        }
    }

    /// 跟随系统语言: 按系统语言列表的先后取第一个支持的 (只比主语言子标记, zh-TW 与 zh-CN 都对上中文);
    /// 都不支持时用英文, 列表为空时用源语言。规则同界面的 `systemLocale`。
    pub fn system_locale<S: AsRef<str>>(&self, languages: &[S]) -> String {
        if languages.is_empty() {
            return SOURCE.to_owned();
        }
        let locales = self.locales();
        for tag in languages {
            let language = primary_language(tag.as_ref());
            if let Some(found) = locales.iter().find(|id| primary_language(id) == language) {
                return (*found).to_owned();
            }
        }
        FALLBACK.to_owned()
    }

    /// 原文里在某个语言文件中没有译文的: `(语言, 原文)`。源语言不查。
    #[cfg(any(test, feature = "test-support"))]
    pub fn missing<'s>(&self, sources: &'s [SourceText]) -> Vec<(&str, &'s SourceText)> {
        let mut out = Vec::new();
        for (locale, dict) in &self.messages {
            for source in sources {
                if !dict.contains_key(&source.text) {
                    out.push((locale.as_str(), source));
                }
            }
        }
        out
    }
}

/// 换掉 `{n}`: n 小于参数个数时换成第 n 个参数, 否则原样保留; 插入的值不再解释。
fn substitute(template: &str, values: &[&dyn Display]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        let closed = digits > 0 && after.as_bytes().get(digits) == Some(&b'}');
        let value = if closed {
            after[..digits]
                .parse::<usize>()
                .ok()
                .and_then(|i| values.get(i))
        } else {
            None
        };
        match value {
            Some(v) => {
                out.push_str(&v.to_string());
                rest = &after[digits + 1..];
            }
            None if closed => {
                out.push_str(&rest[open..open + digits + 2]);
                rest = &after[digits + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 主语言子标记, 小写。
fn primary_language(tag: &str) -> String {
    tag.split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

/// 模板同步要认出各语言的「(未命名模板)」补名。源语言的 t 即原文。
impl Translations for Catalog {
    fn is_translation_of(&self, source: &str, text: &str) -> bool {
        self.locales()
            .into_iter()
            .any(|locale| self.t(locale, source, &[]) == text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::UNTITLED_TEMPLATE;

    #[test]
    fn t() {
        let c = Catalog::load([(
            "en",
            r#"{"收到 {0} 封新邮件":"{0} new emails","由{0}检查{1}":"{1} checked by {0}"}"#,
        )])
        .unwrap();
        let cases = [
            ("en", "收到 {0} 封新邮件", "3 new emails"),
            ("en", "由{0}检查{1}", "b checked by {0}"),
            ("zh-CN", "收到 {0} 封新邮件", "收到 3 封新邮件"),
            ("en", "没有译文", "没有译文"),
            ("fr", "收到 {0} 封新邮件", "收到 3 封新邮件"),
        ];
        for (locale, source, want) in cases {
            let got = if source == "由{0}检查{1}" {
                c.t(locale, source, &[&"{0}", &"b"])
            } else {
                c.t(locale, source, &[&3])
            };
            assert_eq!(got, want, "T({locale}, {source:?})");
        }
        assert!(c.has("en") && c.has(SOURCE) && !c.has("fr"), "Has");
    }

    #[test]
    fn placeholders_out_of_range_or_malformed_stay() {
        let c = Catalog::default();
        assert_eq!(c.t(SOURCE, "{1}{0}{x}{}{", &[&"a"]), "{1}a{x}{}{");
        assert_eq!(
            c.t(SOURCE, "{99999999999999999999999}", &[&"a"]),
            "{99999999999999999999999}"
        );
    }

    #[test]
    fn t_context_falls_back_to_plain() {
        let c = Catalog::load([("en", r#"{"已发送":"Sent!","已发送|folder":"Sent"}"#)]).unwrap();
        assert_eq!(c.t_context("en", "folder", "已发送", &[]), "Sent");
        assert_eq!(c.t_context("en", "other", "已发送", &[]), "Sent!");
        assert_eq!(c.t_context(SOURCE, "folder", "已发送", &[]), "已发送");
        assert_eq!(c.t_context("en", "folder", "没有", &[]), "没有");
    }

    #[test]
    fn system_locale_follows_first_supported() {
        let c = catalog();
        assert_eq!(c.system_locale::<&str>(&[]), SOURCE);
        assert_eq!(c.system_locale(&["de-DE", "cs-CZ", "en-US"]), "cs");
        assert_eq!(c.system_locale(&["zh-TW"]), SOURCE);
        assert_eq!(c.system_locale(&["RU_ru"]), "ru");
        assert_eq!(c.system_locale(&["de-DE", "fr"]), "en");
    }

    /// 界面告知了没有词典的语言时按源语言处理 (Go `SetUILocale`)。
    #[test]
    fn set_ui_locale_rejects_unknown() {
        let c = catalog();
        assert_eq!(c.normalize("en"), "en");
        assert_ne!(
            c.t(c.normalize("en"), "收到 {0} 封新邮件", &[&3]),
            "收到 3 封新邮件"
        );
        assert_eq!(c.normalize("fr"), SOURCE);
        assert_eq!(c.t(c.normalize("fr"), "新邮件", &[]), "新邮件");
    }

    /// 编进来的词典都能解析, 且目录里的每个 json 都登记了 (加语言时漏登记会在这里报出来)。
    #[test]
    fn embedded_files_match_directory() {
        for (locale, data) in embedded::FILES {
            Catalog::load([(*locale, *data)]).unwrap();
        }
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../frontend/lib/i18n");
        let mut on_disk: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| {
                let name = e.unwrap().file_name().into_string().unwrap();
                name.strip_suffix(".json").map(str::to_owned)
            })
            .collect();
        on_disk.sort();
        let mut embedded: Vec<String> = embedded::FILES
            .iter()
            .map(|(id, _)| (*id).to_owned())
            .collect();
        embedded.sort();
        assert_eq!(embedded, on_disk);
        assert_eq!(catalog().locales().len(), on_disk.len() + 1);
        assert!(catalog().lookup("cs", "登录已失效").is_some());
    }

    /// Go `TestUntitledPlaceholderNotUploaded` 依赖的识别: 各语言的补名都认得出来。
    #[test]
    fn untitled_placeholder_in_any_locale() {
        let c = catalog();
        for (name, want) in [
            (UNTITLED_TEMPLATE, true),
            ("(Untitled template)", true),
            (c.t("cs", UNTITLED_TEMPLATE, &[]).as_str(), true),
            ("Weekly report", false),
        ] {
            assert_eq!(c.is_translation_of(UNTITLED_TEMPLATE, name), want, "{name}");
        }
    }

    /// 后端经 `t("…")` 用到的原文, 每个语言文件都要有 (Go `TestBackendTextsTranslated` 的机制;
    /// 扫内核、桌面壳与移动端 FFI 的 `src` 下全部 `t("…")` / `t_context(…)` 调用)。
    #[test]
    fn backend_texts_translated() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut sources = Vec::new();
        for root in ["src", "../src-tauri/src", "../rust-mobile/src"] {
            sources.extend(scan_sources(&manifest.join(root)).unwrap());
        }
        // 扫描器坏了 (一条都认不出) 时上面的检查会空过: 原文数量有下限 (写下时约 57 条)。
        let distinct: std::collections::HashSet<&str> =
            sources.iter().map(|s| s.text.as_str()).collect();
        assert!(
            distinct.len() >= 45,
            "scan found only {} backend texts",
            distinct.len()
        );
        let missing = catalog().missing(&sources);
        let report: Vec<String> = missing
            .iter()
            .map(|(locale, s)| format!("{}: {:?} missing from {locale}.json", s.location, s.text))
            .collect();
        assert!(report.is_empty(), "{}", report.join("\n"));
    }
}
