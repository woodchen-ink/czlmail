//! 同步器的错误。码占用 1100–1199 (与 Go 版 `internal/syncer/errors.go` 相同), 另有几处沿用
//! 别的模块的码: 网盘同步文件被别处改过 2176、服务器不支持某能力 2280、身份不可改 2442、
//! 笔记远端的 22xx。

use crate::AppError;
use crate::capability::UnsupportedError;
use crate::jmap::{JmapError, SetError};
use crate::notes::NoteError;
use crate::store::StoreError;
use crate::upstream::{MethodError, UpstreamError};

pub type SyncResult<T> = Result<T, SyncError>;

pub const CODE_SESSION: u16 = 1101;
pub const CODE_REQUEST: u16 = 1102;
pub const CODE_METHOD: u16 = 1103;
pub const CODE_UNHANDLED: u16 = 1104;
pub const CODE_PUSH: u16 = 1105;
/// 同步器已停用后再调用它的错误码 (见 `lifetime`)。
pub const CODE_STOPPED: u16 = 1106;

#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// 同步器已停用 (退出登录、凭据失效、换上新会话、移除登录): 不再发请求、不再写库。
    #[error("sync session closed")]
    Stopped,
    /// 重读会话失败。
    #[error("refresh session failed")]
    Session(#[source] JmapError),
    /// 重读会话超时。
    #[error("refresh session timed out")]
    SessionTimeout,
    /// 重读到的会话没有个人账号, 不换上。
    #[error("session has no personal account, keeping the previous one")]
    NoPersonalAccount,
    /// 请求没有成功 (网络、HTTP 状态、响应读不懂、响应里缺调用)。码取自 [`JmapError::code`]。
    #[error("jmap request failed")]
    Request(#[source] JmapError),
    /// 方法级错误: 请求整体 200, 失败的方法在 methodResponses 里换成 `error`。
    #[error("jmap method returned an error")]
    Method(#[source] MethodError),
    /// /set 的某一项被拒 (notCreated / notUpdated / notDestroyed)。
    #[error("set rejected for {id}: {}{}", .error.error_type, desc(&.error.description))]
    SetRejected { id: String, error: SetError },
    /// 通用 /set (日历、通讯录、文件、推送订阅) 的某一项被拒。
    #[error("{what} rejected: {error}")]
    Rejected { what: String, error: SetError },
    /// 服务器的回应形状不对 (缺少应有的结果)。
    #[error("{0}")]
    Unhandled(&'static str),
    /// 推送流断开。
    #[error("event source failed")]
    Push(#[source] JmapError),
    /// 上传或下载 blob 失败。
    #[error("{what} failed")]
    Blob {
        what: &'static str,
        #[source]
        source: JmapError,
    },
    #[error("cache failed")]
    Store(#[source] StoreError),
    /// 后台读写缓存库的任务没有正常结束 (运行时关闭)。
    #[error("background task failed")]
    Background,
    #[error(transparent)]
    Unsupported(#[from] UnsupportedError),
    /// 读与写之间网盘变了 (ifInState 不符, 或要新建的文件已被别人建出来), 重读后重试。
    #[error("the personal files changed while syncing; retrying")]
    FilesChanged,
    #[error(transparent)]
    Note(#[from] NoteError),
    /// 服务器不让改这个发件身份 (共享邮箱的身份常常如此)。
    #[error("identity is read-only")]
    IdentityReadOnly,
    /// 发送前签名失败: 原样交回签名方的错误, 绝不在用户要求签名时发出未签名的邮件。
    #[error("sign message failed")]
    Sign(#[source] AppError),
    #[error("target mailbox is empty")]
    NoTargetMailbox,
    #[error("no sending identity selected")]
    NoIdentity,
    #[error("no recipients")]
    NoRecipients,
    #[error("drafts mailbox not found")]
    NoDraftsMailbox,
    #[error("scheduled time must be in the future")]
    ScheduleInPast,
    #[error("scheduled time is later than the server allows")]
    ScheduleTooLate,
    #[error("sender address is required for scheduled send")]
    ScheduleNoSender,
    #[error("sending identity not found")]
    IdentityNotFound,
    #[error("email has no blob id")]
    NoBlobId,
    #[error("message exceeds {0} MB")]
    MessageTooLarge(u64),
    #[error("keyword is empty")]
    EmptyKeyword,
}

fn desc(description: &Option<String>) -> String {
    match description {
        Some(d) => format!(": {d}"),
        None => String::new(),
    }
}

impl SyncError {
    pub fn code(&self) -> u16 {
        match self {
            Self::Stopped => CODE_STOPPED,
            Self::Session(_) | Self::SessionTimeout | Self::NoPersonalAccount => CODE_SESSION,
            Self::Request(err) => err.code(),
            Self::Method(_) | Self::SetRejected { .. } | Self::Rejected { .. } => CODE_METHOD,
            Self::Unhandled(_) | Self::Background => CODE_UNHANDLED,
            Self::Push(_) => CODE_PUSH,
            Self::Blob { .. } => CODE_REQUEST,
            Self::Store(err) => err.code(),
            Self::Unsupported(err) => err.code(),
            Self::FilesChanged => 2176,
            Self::Note(err) => err.code(),
            Self::IdentityReadOnly => 2442,
            Self::Sign(err) => err.code,
            Self::NoTargetMailbox => 1110,
            Self::NoIdentity => 1120,
            Self::NoRecipients => 1121,
            Self::NoDraftsMailbox => 1122,
            Self::ScheduleInPast => 1123,
            Self::ScheduleTooLate => 1124,
            Self::ScheduleNoSender => 1125,
            Self::IdentityNotFound => 1126,
            Self::NoBlobId => 1130,
            Self::MessageTooLarge(_) => 1131,
            Self::EmptyKeyword => 1132,
        }
    }

    /// JMAP 方法错误的类型名, 不是方法错误时为 None。
    pub fn method_error_type(&self) -> Option<&str> {
        match self {
            Self::Method(me) => Some(me.kind.as_str()),
            _ => None,
        }
    }

    /// 网关的上游原因 (上游邮箱暂时不可用), 不是时为 None。
    pub fn upstream(&self) -> Option<&UpstreamError> {
        match self {
            Self::Method(me) => me.upstream(),
            _ => None,
        }
    }
}

impl From<StoreError> for SyncError {
    fn from(err: StoreError) -> Self {
        Self::Store(err)
    }
}

/// 给界面的只有码与固定英文; 底层原因 (HTTP 原文、方法错误描述、SQL) 记日志。
impl From<SyncError> for AppError {
    fn from(err: SyncError) -> Self {
        match err {
            SyncError::Request(e) | SyncError::Session(e) => AppError::from(e),
            SyncError::Store(e) => AppError::from(e),
            SyncError::Unsupported(e) => AppError::from(e),
            SyncError::Note(e) => AppError::from(e),
            SyncError::Sign(e) => e,
            other => {
                tracing::warn!(error = %other, cause = ?std::error::Error::source(&other), "sync");
                AppError::new(other.code(), other.to_string())
            }
        }
    }
}
