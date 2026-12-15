//! 用操作系统自带的拼写检查器同时按多种语言检查拼写。对应 Go 版 `internal/spell` 与 `spellcheck.go`。
//!
//! WebView2 自带的检查只认一种语言。用两种语言写信的人 (常常一封信里就有两种),
//! 需要一个词在任一语言里正确就不标, 还要能把一段文字标成某一种语言。Windows 拼写检查 API
//! 用 Windows 已有的词典 (含用户自己加的词) 就能做到。
//!
//! 位置一律是 UTF-16 码元, 与 JavaScript 字符串下标一致, 编辑器可以直接用。

mod error;
mod merge;
mod settings;

#[cfg(windows)]
mod system_windows;
#[cfg(windows)]
use system_windows as system;

#[cfg(not(windows))]
mod system_other;
#[cfg(not(windows))]
use system_other as system;

pub use error::SpellError;
pub use merge::{by_closeness, merge, merge_suggestions};
pub use settings::{SPELLCHECK_FILE, SpellCheckItem, SpellcheckSettings, SpellcheckStore};
pub use system::{add, check, ignore, languages, suggest, supported};

use serde::Serialize;

/// 拼写检查器对一处错误给出的处理方式 (Windows 里的 CORRECTIVE_ACTION), JSON 里是数字。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Action(pub i32);

impl Action {
    pub const NONE: Self = Self(0);
    /// 词不认识, 向 [`suggest`] 要改法。
    pub const SUGGEST: Self = Self(1);
    /// 用 `replacement` 替换这个词 (常见拼错, 只有一种改法)。
    pub const REPLACE: Self = Self(2);
    /// 删掉这段文字 (重复的词)。
    pub const DELETE: Self = Self(3);
}

/// 被检查文字里的一处拼写错误范围 (Go 版 `spell.Error`)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Misspelling {
    /// `start` 与 `length` 以 UTF-16 码元计。
    pub start: u32,
    pub length: u32,
    pub action: Action,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub replacement: String,
}
