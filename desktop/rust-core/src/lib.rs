//! CZL Mail 后端内核。
//!
//! 界面经 [`App::call`] 按方法名调用 (方法名、参数顺序、返回 JSON 与原 Go 版的
//! `App` 绑定一致), 后端经 [`EventSink`] 向界面推事件。本库不依赖窗口框架:
//! 桌面端由 `src-tauri` 装进 Tauri, 移动端由各自的原生壳装载。

pub mod accountid;
mod app;
pub mod auth;
pub mod avatar;
pub mod capability;
pub mod config;
pub mod emlfile;
mod error;
mod events;
mod go_time;
mod gojson;
mod gostrings;
pub mod htmltext;
pub mod i18n;
pub mod imgcache;
pub mod jmap;
#[cfg(any(test, feature = "test-support"))]
pub mod jmaptest;
pub mod keychain;
pub mod launch;
pub mod local_http;
// `czlmail mcp` 的 stdio 桥只有桌面端有。
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub mod mcpbridge;
pub mod notes;
pub mod notify;
pub mod otp;
pub mod paths;
pub mod pim;
pub mod platform;
pub mod purge;
pub mod safehttp;
pub mod shell;
pub mod sieve;
pub mod smime;
pub mod spell;
pub mod store;
pub mod syncer;
pub mod syncseal;
pub mod tray_badge;
pub mod update;
pub mod upstream;
#[cfg(test)]
mod wait;
pub mod window_state;

pub use app::{App, AppOptions, NativeHost};
pub use error::{AppError, AppResult};
pub use events::EventSink;
