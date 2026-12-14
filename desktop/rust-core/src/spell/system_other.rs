//! 其他平台沿用 WebView 自带的拼写检查。

use super::{Misspelling, SpellError};

pub fn supported() -> bool {
    false
}

pub fn languages() -> Result<Vec<String>, SpellError> {
    Err(SpellError::Unsupported)
}

pub fn check(_text: &str, _langs: &[String]) -> Result<Vec<Misspelling>, SpellError> {
    Err(SpellError::Unsupported)
}

pub fn suggest(_word: &str, _langs: &[String], _limit: usize) -> Result<Vec<String>, SpellError> {
    Err(SpellError::Unsupported)
}

pub fn add(_word: &str, _langs: &[String]) -> Result<(), SpellError> {
    Err(SpellError::Unsupported)
}

pub fn ignore(_word: &str, _langs: &[String]) -> Result<(), SpellError> {
    Err(SpellError::Unsupported)
}
