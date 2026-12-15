use crate::AppError;

pub type StoreResult<T> = Result<T, StoreError>;

/// 缓存层错误, 码占用 1000–1099, 与 Go 版一致。
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("open database failed")]
    Open(#[source] rusqlite::Error),
    #[error("schema migration failed")]
    Migrate(#[source] rusqlite::Error),
    #[error("query failed")]
    Query(#[source] rusqlite::Error),
    #[error("transaction failed")]
    Transaction(#[source] rusqlite::Error),
    #[error("encode column value failed")]
    Encode(#[source] serde_json::Error),
    #[error("decode column value failed")]
    Decode(#[source] serde_json::Error),
    #[error("record not found")]
    NotFound,
    /// 按前缀删附加登录的数据时给了空前缀: 主登录没有前缀, 空前缀会命中它。
    #[error("remove sign-in data: the primary sign-in has no prefix")]
    EmptySignInPrefix,
}

impl StoreError {
    pub(crate) fn open(err: rusqlite::Error) -> Self {
        Self::Open(err)
    }

    pub(crate) fn migrate(err: rusqlite::Error) -> Self {
        Self::Migrate(err)
    }

    /// 查询出错。`QueryReturnedNoRows` 归为 [`StoreError::NotFound`], 调用方按变体判断, 不比文字。
    pub(crate) fn query(err: rusqlite::Error) -> Self {
        match err {
            rusqlite::Error::QueryReturnedNoRows => Self::NotFound,
            other => Self::Query(other),
        }
    }

    pub(crate) fn transaction(err: rusqlite::Error) -> Self {
        Self::Transaction(err)
    }

    pub fn code(&self) -> u16 {
        match self {
            Self::Open(_) => 1001,
            Self::Migrate(_) => 1002,
            Self::Query(_) => 1003,
            Self::Transaction(_) => 1004,
            Self::Encode(_) => 1005,
            Self::Decode(_) => 1006,
            Self::NotFound => 1007,
            Self::EmptySignInPrefix => 1003,
        }
    }
}

/// 给界面的只有码与固定短语; SQL 原因记日志。
impl From<StoreError> for AppError {
    fn from(err: StoreError) -> Self {
        if !matches!(err, StoreError::NotFound) {
            tracing::error!(error = %err, cause = ?std::error::Error::source(&err), "store");
        }
        AppError::new(err.code(), err.to_string())
    }
}
