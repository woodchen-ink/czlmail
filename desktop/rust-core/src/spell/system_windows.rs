//! Windows 拼写检查 API。COM 调用与专用线程在 `czlmail-platform-ffi`, 这里只做多语言合并。

use czlmail_platform_ffi::spell as ffi;

use super::{Action, Misspelling, SpellError, by_closeness, merge, merge_suggestions};

pub fn supported() -> bool {
    ffi::supported()
}

/// Windows 能检查的语言, 为 BCP 47 标记 ("cs-CZ", "en-US")。
pub fn languages() -> Result<Vec<String>, SpellError> {
    ffi::languages().map_err(SpellError::System)
}

/// 文字里没有任何语言认可的范围。Windows 检查不了的语言会跳过; 一种都不剩时什么也不报。
pub fn check(text: &str, langs: &[String]) -> Result<Vec<Misspelling>, SpellError> {
    let per_lang: Vec<Vec<Misspelling>> = ffi::check(text, langs)
        .map_err(SpellError::System)?
        .into_iter()
        .map(|errs| {
            errs.into_iter()
                .map(|e| Misspelling {
                    start: e.start,
                    length: e.length,
                    action: Action(e.action),
                    replacement: e.replacement,
                })
                .collect()
        })
        .collect();
    Ok(merge(&per_lang))
}

/// 一个词在所有语言里的改法, 最好的在前。
pub fn suggest(word: &str, langs: &[String], limit: usize) -> Result<Vec<String>, SpellError> {
    let per_lang = ffi::suggest(word, langs, limit).map_err(SpellError::System)?;
    Ok(merge_suggestions(&by_closeness(word, per_lang), limit))
}

/// 把词加进用户 Windows 里每种语言的词典 (与其他程序共用)。
pub fn add(word: &str, langs: &[String]) -> Result<(), SpellError> {
    ffi::add(word, langs).map_err(SpellError::System)
}

/// 在程序退出前认可这个词。
pub fn ignore(word: &str, langs: &[String]) -> Result<(), SpellError> {
    ffi::ignore(word, langs).map_err(SpellError::System)
}
