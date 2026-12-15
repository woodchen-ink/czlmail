use crate::{AppError, capability::UnsupportedError};

pub type NoteResult<T> = Result<T, NoteError>;

/// 笔记模块的错误, 码占用 2200–2211, 与 Go 版一致 (AI 用 2300 起, 曾共用 22xx 被界面认错)。
///
/// `Display` 与 Go 版 `err.Error()` 的文字相同 (`<码> <英文>`), 它会原样存进
/// `Vault.error` 与 `Entry.syncDetail`。只有 [`NoteError::Rejected`] 带服务器的原话。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NoteError {
    #[error("2200 notes_disabled")]
    Disabled,
    #[error("2201 note_revision_mismatch")]
    Revision,
    #[error("2202 note_conflict")]
    Conflict,
    #[error("2203 note_invalid_input")]
    Invalid,
    #[error("2204 note_not_found")]
    NotFound,
    #[error("2205 notes_unavailable")]
    Unavailable,
    #[error("2206 note_storage_failed")]
    Storage,
    /// 只表示没有写权限。
    #[error("2207 note_write_forbidden")]
    Forbidden,
    #[error("2208 note_remote_result_uncertain")]
    Uncertain,
    /// 服务器拒绝了这一次写入 (invalidProperties 之类); 参数是服务器的原话, 可以为空。
    #[error("2209 note_rejected_by_server{}", detail_suffix(.0))]
    Rejected(String),
    #[error("2210 note_over_quota")]
    Quota,
    #[error("2211 note_too_large")]
    TooLarge,
    /// 笔记库所在账号的服务器明确没有文件存储 (2280, 与 `capability::UnsupportedError` 相同):
    /// 笔记库显示「服务器不支持」而不是「离线」。文字同 Go 版 `err.Error()`。
    #[error("2280 {0}")]
    Unsupported(UnsupportedError),
    /// 读与写之间账号级的 FileNode state 变了 (别的文件变了)。在本轮内重试, 从不显示成笔记冲突。
    #[error("note_state_changed")]
    StateChanged,
}

fn detail_suffix(detail: &str) -> String {
    if detail.is_empty() {
        String::new()
    } else {
        format!(": {detail}")
    }
}

impl NoteError {
    pub fn code(&self) -> u16 {
        match self {
            Self::Disabled => 2200,
            Self::Revision => 2201,
            Self::Conflict => 2202,
            Self::Invalid => 2203,
            Self::NotFound => 2204,
            // state 竞争本应在内部重试掉; 万一到了界面 (如绑定笔记库时), 按暂时不可用处理。
            Self::Unavailable | Self::StateChanged => 2205,
            Self::Storage => 2206,
            Self::Forbidden => 2207,
            Self::Uncertain => 2208,
            Self::Rejected(_) => 2209,
            Self::Quota => 2210,
            Self::TooLarge => 2211,
            Self::Unsupported(err) => err.code(),
        }
    }

    /// 给界面的固定英文短语 (不带码, 不带服务器原话)。
    fn phrase(&self) -> &'static str {
        match self {
            Self::Disabled => "notes_disabled",
            Self::Revision => "note_revision_mismatch",
            Self::Conflict => "note_conflict",
            Self::Invalid => "note_invalid_input",
            Self::NotFound => "note_not_found",
            Self::Unavailable => "notes_unavailable",
            Self::Storage => "note_storage_failed",
            Self::Forbidden => "note_write_forbidden",
            Self::Uncertain => "note_remote_result_uncertain",
            Self::Rejected(_) => "note_rejected_by_server",
            Self::Quota => "note_over_quota",
            Self::TooLarge => "note_too_large",
            Self::StateChanged => "note_state_changed",
            // 带功能名的文字由 From 给出, 这里不会用到。
            Self::Unsupported(_) => "unsupported",
        }
    }

    /// 服务器拒绝写入, 不带原话。
    pub fn rejected() -> Self {
        Self::Rejected(String::new())
    }
}

/// 存储层的底层原因只进日志。
pub(super) fn storage(err: impl std::fmt::Display) -> NoteError {
    tracing::error!(error = %err, "notes storage");
    NoteError::Storage
}

impl From<NoteError> for AppError {
    fn from(err: NoteError) -> Self {
        if let NoteError::Unsupported(inner) = err {
            return AppError::from(inner);
        }
        if let NoteError::Rejected(detail) = &err
            && !detail.is_empty()
        {
            tracing::warn!(detail = %detail, "note rejected by server");
        }
        AppError::new(err.code(), err.phrase())
    }
}

#[cfg(test)]
mod tests {
    use super::NoteError;
    use crate::AppError;

    #[test]
    fn text_matches_go() {
        assert_eq!(
            NoteError::Revision.to_string(),
            "2201 note_revision_mismatch"
        );
        assert_eq!(
            NoteError::Rejected("invalidProperties".into()).to_string(),
            "2209 note_rejected_by_server: invalidProperties"
        );
        assert_eq!(
            NoteError::rejected().to_string(),
            "2209 note_rejected_by_server"
        );
        let app = AppError::from(NoteError::TooLarge);
        assert_eq!((app.code, app.message.as_str()), (2211, "note_too_large"));
        let unsupported = NoteError::Unsupported(crate::capability::UnsupportedError::new(
            crate::capability::FEATURE_FILES,
        ));
        assert_eq!(
            unsupported.to_string(),
            "2280 the mail server of this account does not support file storage"
        );
        let app = AppError::from(unsupported);
        assert_eq!(
            (app.code, app.message.as_str()),
            (
                2280,
                "the mail server of this account does not support file storage"
            )
        );
    }
}
