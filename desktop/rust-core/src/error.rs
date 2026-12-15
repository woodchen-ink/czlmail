//! 对界面的报错: 数字码 + 英文短语。
//!
//! 界面按码显示本地化说明 (`frontend/lib/api.ts` 的 `ERROR_MESSAGES`), 所以码是契约,
//! 沿用 Go 版已有的区段。各模块定义自己的错误枚举, 在模块内 `impl From<..> for AppError`
//! 映射成码; 底层原因 (SQL、HTTP 原文) 只进日志, 不拼进 `message`。

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppError {
    pub code: u16,
    pub message: String,
}

pub type AppResult<T> = Result<T, AppError>;

impl AppError {
    pub fn new(code: u16, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// 界面调了内核还没有的方法。迁移完成后这个码不应再出现。
    pub fn not_implemented(method: &str) -> Self {
        Self::new(2999, format!("method not implemented: {method}"))
    }

    /// 参数个数或类型与方法签名不符, 属于界面与内核的契约错误。
    pub fn bad_arguments(method: &str) -> Self {
        Self::new(2998, format!("invalid arguments for {method}"))
    }
}

/// 与 Go 版 `error.Error()` 给界面的文本相同: `<码> <英文>`。
impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.code, self.message)
    }
}

impl std::error::Error for AppError {}
