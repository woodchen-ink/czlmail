use crate::AppError;

/// 读脚本里的规则出错。Go 版没有给这两种情况编码: 界面对 [`ParseError::NoMetadata`]
/// 改走原始脚本编辑器, 元数据损坏的原文直接交给调用方。
#[derive(Debug, thiserror::Error)]
pub enum ParseError {
    /// 脚本不是规则编辑器生成的。
    #[error("script has no rule metadata")]
    NoMetadata,
    #[error("parse rule metadata")]
    Metadata(#[source] serde_json::Error),
}

/// 按规则生成脚本出错, 码 2181 (与 Go 版 `SaveFilters` 给的码相同)。
#[derive(Debug, thiserror::Error)]
pub enum GenerateError {
    #[error("rule {rule:?}: {reason}")]
    InvalidRule { rule: String, reason: RuleProblem },
    #[error("encode rule metadata")]
    Encode(#[source] serde_json::Error),
}

/// 规则里哪一项写不成 Sieve。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RuleProblem {
    #[error("size condition needs a value")]
    SizeNeedsValue,
    #[error("condition on {0} needs a value")]
    NeedsValue(String),
    #[error("unknown field {0:?}")]
    UnknownField(String),
}

impl GenerateError {
    pub fn code(&self) -> u16 {
        2181
    }
}

impl From<GenerateError> for AppError {
    fn from(err: GenerateError) -> Self {
        tracing::warn!(error = %err, "sieve: generate script failed");
        AppError::new(err.code(), "invalid filter rule")
    }
}
