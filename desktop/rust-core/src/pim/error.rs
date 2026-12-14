/// 解析日历 / 联系人对象出错。Go 版没有给这些错误编码 (调用方各自包装或跳过该对象),
/// 所以这里不提供到 `AppError` 的映射, 由调用方决定码。
#[derive(Debug, thiserror::Error)]
pub enum PimError {
    #[error("decode event")]
    DecodeEvent(#[source] serde_json::Error),
    #[error("decode card")]
    DecodeCard(#[source] serde_json::Error),
    #[error("invalid date-time {0:?}")]
    InvalidDateTime(String),
    #[error("invalid duration {0:?}")]
    InvalidDuration(String),
}
