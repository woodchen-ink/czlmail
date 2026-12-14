//! CZL Mail 后端内核。
//!
//! 界面经 [`App::call`] 按方法名调用 (方法名、参数顺序、返回 JSON 与原 Go 版的
//! `App` 绑定一致), 后端经 [`EventSink`] 向界面推事件。本库不依赖窗口框架:
//! 桌面端由 `src-tauri` 装进 Tauri, 移动端由各自的原生壳装载。

mod app;
pub mod auth;
pub mod avatar;
mod error;
mod events;
pub mod imgcache;
pub mod jmap;
pub mod paths;
pub mod safehttp;
pub mod store;

pub use app::{App, AppOptions};
pub use error::{AppError, AppResult};
pub use events::EventSink;
