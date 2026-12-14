//! JMAP 客户端: 内核访问邮件服务器的唯一通道。
//!
//! Go 版由第三方库 go-jmap 加自己的 `internal/jmapx` (日历 / 通讯录 / FileNode 的通用方法) 与
//! `internal/jmaplimit` (并发限额) 组成; Rust 没有对应的库, 三者的职责都在本模块:
//!
//! - 会话 ([`Session`]): 取并解析会话资源 (RFC 8620 §2)。能力一律保留原始 JSON ——
//!   go-jmap 解析会话时丢掉不认识的会话级能力, 网关的上游状态因此只能放在账号级能力里。
//! - 请求 ([`Request`] / [`Call`] / [`Response`]): 一次请求带多个方法调用, 支持结果引用,
//!   `using` 按用到的能力自动收集。对象本体保持 [`serde_json::Value`]: JSCalendar / JSContact /
//!   FileNode 字段深且开放, 服务端还在扩展, 写死结构体既写不全, 也会在往返时丢掉不认识的字段。
//! - 并发限额 (`limit`): 同时在途的 API 请求不超过 maxConcurrentRequests, 服务器仍说超限时退避重试。
//! - Blob 上传下载 (`blob`) 与 EventSource 推送 (`push`)。
//! - 认证可插拔 ([`Authenticator`]): Basic 与 OAuth 的实现在 `auth` 模块。

mod auth;
mod blob;
mod client;
mod error;
mod limit;
mod objects;
mod push;
mod query;
mod request;
mod response;
mod serde_util;
mod session;
#[cfg(test)]
pub(crate) mod test_support;

pub use auth::{AuthError, AuthFuture, Authenticator};
pub use blob::{Download, UploadResponse};
pub use client::Client;
pub use error::{JmapError, JmapResult, Problem};
pub use objects::{EmailAddress, Identity, Mailbox, MailboxRights, Thread};
pub use push::{EventSource, EventSourceOptions, PushEvent, StateChange};
pub use query::{Comparator, EmailFilter, EmailFilterCondition, FilterOperator};
pub use request::{Call, CallHandle, DataType, Request, ResultRef};
pub use response::{
    AddedItem, BlobCopyResponse, ChangesResponse, CreatedId, GetResponse, ImportResponse,
    MethodError, ParseResponse, QueryChangesResponse, QueryResponse, Response, SetError,
    SetResponse, ValidateResponse, method_error, set_error,
};
pub use session::{Account, CoreCapability, Session};

/// 能力 URI。取值与 Stalwart 会话里公布的一致。
pub mod capability {
    pub const CORE: &str = "urn:ietf:params:jmap:core";
    pub const MAIL: &str = "urn:ietf:params:jmap:mail";
    pub const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
    pub const VACATION_RESPONSE: &str = "urn:ietf:params:jmap:vacationresponse";
    pub const MDN: &str = "urn:ietf:params:jmap:mdn";
    pub const SMIME_VERIFY: &str = "urn:ietf:params:jmap:smimeverify";
    /// Blob 扩展 (RFC 9404): Blob/get、Blob/lookup、Blob/upload。Blob/copy 属于核心规范。
    pub const BLOB: &str = "urn:ietf:params:jmap:blob";

    pub const CALENDARS: &str = "urn:ietf:params:jmap:calendars";
    pub const CONTACTS: &str = "urn:ietf:params:jmap:contacts";
    pub const FILENODE: &str = "urn:ietf:params:jmap:filenode";

    pub const SIEVE: &str = "urn:ietf:params:jmap:sieve";
    pub const PRINCIPALS: &str = "urn:ietf:params:jmap:principals";
    pub const CALENDARS_PARSE: &str = "urn:ietf:params:jmap:calendars:parse";
    pub const CONTACTS_PARSE: &str = "urn:ietf:params:jmap:contacts:parse";

    /// 新邮件推送扩展 (draft-ietf-jmap-emailpush): 推送里直接带邮件属性。
    pub const EMAIL_PUSH: &str = "urn:ietf:params:jmap:emailpush";
}
