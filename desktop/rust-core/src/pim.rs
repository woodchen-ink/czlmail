//! 解析日历事件 (JSCalendar) 与联系人 (JSContact), 并把重复事件展开成具体的发生次。
//!
//! 与协议层分开: 这里只管对象语义, 不碰网络与数据库, 便于单测。对象原文保持 JSON
//! (写回服务器时只发补丁), 读时抽出本客户端用到的字段。
//!
//! 时间换算与 Go 版逐一对齐: 墙上时间落到时区里 (夏令时跳过或重复的那段) 的取法照搬
//! Go `time.Date` 的算法 (见 [`datetime`]), 重复规则的展开按 rrule-go 的顺序处理
//! until / count (见 `recurrence`)。

mod alert;
mod contact;
mod contact_name;
pub mod datetime;
mod duration;
mod error;
mod event;
mod expand;
mod recurrence;
mod rrule;

pub use alert::{Alert, parse_alerts};
pub use contact::{Card, ContactEmail, ContactPhone, parse_card};
pub use contact_name::{NameParts, NameStyle, full_is_automatic};
pub use datetime::{LOCAL_DATE_TIME, format_local, parse_local_in};
pub use duration::{format_duration, parse_duration};
pub use error::PimError;
pub use event::{Event, NDay, RecurrenceRule, parse_event};
pub use expand::Occurrence;
pub use rrule::to_rrule;
