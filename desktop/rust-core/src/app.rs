//! 界面调用的入口与应用状态。
//!
//! 方法按领域分在 `app/<领域>.rs`。只读写本地 (缓存库、配置) 的方法由领域的 `method(名)` 给出一个同步函数,
//! 统一放到阻塞线程上执行; 要等服务器或计时的方法由领域的 `async fn dispatch` 处理。认得方法名就返回 `Some`,
//! 不认得返回 `None` 交给下一个领域。新增方法只动自己领域的文件。
//!
//! # 状态归属
//!
//! - 启动后不变的: 数据目录、版本、事件出口、`config.json` 的读写 ([`ConfigStore`])、
//!   密钥库 ([`Credentials`], 测试用自己的服务名)、词典 ([`LocaleCatalog`])。
//! - 缓存库 [`Store`]: 启动时先读配置再开库 ([`App::startup`]), 开好后放进 [`State`], 之后不换。
//!   库没开好时读缓存的方法报 2001; 界面启动时查会话状态 (`GetSessionStatus`) 先等启动就绪
//!   (Go 的 `waitReady`), 否则会把已登录的用户显示成登录页。
//! - 登录 (Go `signins.go` 的 `signIn`): 主登录与附加登录 (按添加顺序) 都在 [`State`] 里,
//!   各带配置、会话 ([`state::Session`], 由同步器实现)、失效原因与退出标记。访问服务器一律经 [`App::route`]
//!   按本机账号 id 找到所属登录的会话与服务器上的账号 id, 不自己拆账号 id 的前缀。
//! - 界面语言、打开着的 .eml、未读角标这类进程内的小状态各有自己的锁。
//!
//! # 锁的规则
//!
//! - [`State`] 由一把 `RwLock` 保护 (Go 的 `App.mu`)。持锁时只读写字段, 不做 I/O、不 `await`、
//!   不调会再取这把锁的方法。
//! - **回调在锁外执行**: 发事件 ([`EventSink`])、调钩子 ([`hooks`])、调会话 ([`state::Session`]) 一律先放锁。
//!   要在锁内决定、锁外执行时, 锁内把要用的值 (克隆的 `Arc`、字符串) 取出来再放锁。
//! - 缓存库的接口是同步的: 只读写本地的方法经 [`App::run_local`] 放到阻塞线程上执行,
//!   `async` 方法里读写库的部分经 [`App::blocking`]。
//!
//! # 留给别的模块的接口
//!
//! 同步器 (Go `internal/syncer`)、浏览器授权、网盘同步、托盘与宿主还在别处移植, 这里只定窄的 trait:
//! [`state::Session`] (一个登录的会话: 翻页补取、按 id 补取、服务端检索、停止),
//! [`hooks::ServerHooks`] (网盘同步文件、受信发件人通讯录), [`hooks::HostHooks`] (托盘、移动端宿主),
//! [`LocaleCatalog`] (词典)。接会话的人在连上时经 [`App::attach_session`] 挂上会话, 其余照 Go 填实现。

mod account_looks;
mod account_order;
mod ai;
mod ai_mcp;
// MCP 端点只在桌面端开 (手机上没有本机 AI 客户端可连), 移动端不链接 rmcp / axum。
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod ai_mcp_server;
mod ai_stream;
mod args;
mod attachment;
mod attachment_local;
mod calendar;
mod calendar_import;
mod calendar_invite;
mod calendar_support;
mod calendar_write;
mod compose;
mod compose_identities;
#[cfg(test)]
mod compose_testing;
mod compose_transfer;
mod contacts;
mod contacts_extra;
mod contacts_form;
mod contacts_patch;
mod drive_sync;
mod drive_sync_ai;
mod drive_sync_settings;
mod drive_sync_templates;
mod eml;
mod files;
mod files_local;
mod filters;
mod filters_api;
pub mod hooks;
mod image_cache;
mod integration;
mod local_paths;
mod mail_actions;
mod mail_body;
mod mail_directory;
mod mail_extras;
mod mail_local;
mod mail_refresh;
mod mail_server;
mod mailbox_admin;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod mcp_tools;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod mcp_tools_calendar;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod mcp_tools_compose;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod mcp_tools_contacts;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod mcp_tools_mail;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod mcp_tools_notes;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod mcp_tools_organize;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod mcp_tools_schema;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
mod mcp_tools_smart;
mod message_tags;
mod mobile;
mod notes_api;
mod notes_files;
mod notes_journal;
mod open_requests;
mod own_addresses;
mod pim_local;
mod purge_api;
mod push_relay;
mod reminder_loop;
mod reminders;
mod search_scope;
mod session;
mod session_guard;
mod settings;
mod signature_library;
mod signin;
mod signin_connect;
mod signin_hint;
mod signin_manage;
mod signin_runtime;
mod signin_sync;
mod smart_folders;
mod smime_api;
mod spell_api;
mod state;
mod sync_events;
mod system;
mod system_sync;
mod system_sync_contacts;
mod system_sync_events;
mod tasks;
mod templates;
mod tray;
mod trust;
mod unified;
mod unread;
mod unread_folders;
mod update_api;
mod wiring;

#[cfg(test)]
mod calendar_tests;
#[cfg(test)]
mod coverage;
#[cfg(test)]
mod e2e_tests;
#[cfg(test)]
mod mail_testing;
#[cfg(test)]
mod mcp_tools_tests;
#[cfg(test)]
mod signin_scenarios;
#[cfg(test)]
pub(crate) mod testing;

use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard},
};

use serde_json::Value;

use crate::{
    AppError, AppResult, EventSink,
    config::{ConfigStore, Credentials},
    keychain::Keychain,
    store::Store,
};

pub(crate) use args::Args;
pub use hooks::{LocaleCatalog, SOURCE_LOCALE};
pub use mobile::NativeHost;
pub(crate) use state::State;

pub struct AppOptions {
    /// 数据目录, 一般取 [`crate::paths::data_dir`]; 测试传临时目录。
    /// `config.json` 与 `cache.db` 都在这里。
    pub data_dir: PathBuf,
    /// 构建时注入的版本号 (git tag), 未注入时为 `dev`。
    pub version: String,
    pub events: Arc<dyn EventSink>,
    /// 凭据所在的密钥库, 一般是 [`Keychain::app`]; 测试用 `czlmail-rust-test`, 绝不能碰正式服务名。
    pub keychain: Keychain,
    /// 后端自己展示的文案 (通知、托盘) 用的词典。
    pub locales: Arc<dyn LocaleCatalog>,
}

impl AppOptions {
    /// 正式运行的选项: 本程序的密钥库服务名, 随程序编进来的词典。
    pub fn new(data_dir: PathBuf, version: String, events: Arc<dyn EventSink>) -> Self {
        Self {
            data_dir,
            version,
            events,
            keychain: Keychain::app(),
            locales: Arc::new(tray::EmbeddedLocales),
        }
    }
}

pub struct App {
    /// 自己的弱引用: 延时任务 (合并多次变化的重算) 要持有 App。
    this: std::sync::Weak<App>,
    pub(crate) data_dir: PathBuf,
    pub(crate) version: String,
    pub(crate) events: Arc<dyn EventSink>,
    pub(crate) config: ConfigStore,
    pub(crate) credentials: Credentials,
    pub(crate) locales: Arc<dyn LocaleCatalog>,
    /// 启动读完配置并打开缓存库后就绪。
    ready: state::Ready,
    state: RwLock<State>,
    /// 串行化界面语言的写入 (Go 的 `localeSave`)。
    locale_save: Mutex<()>,
    pub(crate) emls: eml::Registry,
    pub(crate) unread: unread::Badge,
    pub(crate) hooks: hooks::Hooks,
    /// 笔记库与笔记同步的调度 (Go 的 `noteState`)。
    pub(crate) notes: notes_api::NoteState,
    /// 写信、附件、本地路径共用的进程内状态 (宿主、图片缓存、头像、证书)。
    pub(crate) compose: compose::ComposeState,
    /// 邮件领域的进程内小状态 (桌面宿主、整夹拉取、目录缓存)。
    pub(crate) mail: mail_server::MailState,
    /// 会话侧的进程内状态 (通知、打开请求、自己的地址、授权流程), 见 `signin_runtime`。
    pub(crate) sessions: signin_runtime::Runtime,
    pub(crate) ai: ai::AiState,
    pub(crate) mcp: ai_mcp::McpState,
    pub(crate) update: update_api::UpdateState,
    pub(crate) desktop: tray::Desktop,
    pub(crate) integration_state: integration::IntegrationState,
    pub(crate) push: push_relay::PushState,
    /// 移动端原生壳的宿主请求通道, 见 `mobile`。
    pub(crate) mobile: mobile::Mobile,
    /// 同步到系统日历 / 通讯录的调度, 见 `system_sync`。
    pub(crate) system_sync: system_sync::SystemSync,
    /// 领域之间的接线 (提醒循环、正文预取), 见 `wiring`。
    pub(crate) wiring: wiring::Wiring,
}

impl App {
    pub fn new(options: AppOptions) -> Arc<Self> {
        let app = Arc::new_cyclic(|this| Self {
            this: this.clone(),
            config: ConfigStore::at(options.data_dir.join("config.json")),
            credentials: Credentials::new(options.keychain),
            data_dir: options.data_dir,
            version: options.version,
            events: options.events,
            locales: options.locales,
            ready: state::Ready::default(),
            state: RwLock::new(State::default()),
            locale_save: Mutex::new(()),
            emls: eml::Registry::default(),
            unread: unread::Badge::default(),
            notes: notes_api::NoteState::default(),
            compose: compose::ComposeState::default(),
            mail: mail_server::MailState::default(),
            sessions: signin_runtime::Runtime::default(),
            ai: ai::AiState::default(),
            mcp: ai_mcp::McpState::default(),
            update: update_api::UpdateState::default(),
            desktop: tray::Desktop::default(),
            integration_state: integration::IntegrationState::default(),
            push: push_relay::PushState::default(),
            mobile: mobile::Mobile::default(),
            system_sync: system_sync::SystemSync::default(),
            wiring: wiring::Wiring::default(),
            hooks: hooks::Hooks::new(this.clone()),
        });
        app.install_wiring();
        app
    }

    /// 按方法名调用。`args` 是按位置排列的参数, 返回值是该方法结果的 JSON
    /// (没有返回值的方法为 `null`)。
    pub async fn call(self: &Arc<Self>, method: &str, args: Vec<Value>) -> AppResult<Value> {
        let args = Args::new(method, args);
        if let Some(result) = system::dispatch(self, method, &args).await {
            return result;
        }
        if let Some(local) = local_method(method) {
            return self.run_local(&args, local).await;
        }
        if let Some(result) = self.dispatch_async(method, &args).await {
            return result;
        }
        tracing::warn!(method, "call to a method the core does not implement yet");
        Err(AppError::not_implemented(method))
    }

    async fn dispatch_async(
        self: &Arc<Self>,
        method: &str,
        args: &Args,
    ) -> Option<AppResult<Value>> {
        if let Some(result) = mail_local::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = unified::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = notes_api::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = notes_files::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = compose::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = search_scope::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = mail_actions::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = mailbox_admin::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = mail_body::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = mail_extras::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = mail_refresh::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = mail_directory::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = filters_api::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = signin::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = ai::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = ai_mcp::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = update_api::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = drive_sync::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = signin_sync::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = calendar::dispatch(self, method, args).await {
            return Some(result);
        }
        if let Some(result) = system_sync::dispatch(self, method, args).await {
            return Some(result);
        }
        None
    }

    /// 在阻塞线程上执行只读写本地 (缓存库、配置文件) 的方法: SQLite 接口是同步的, 不能占着异步运行时的线程。
    pub(crate) async fn run_local(
        self: &Arc<Self>,
        args: &Args,
        method: LocalMethod,
    ) -> AppResult<Value> {
        let args = args.clone();
        self.blocking(move |app| method(app, &args)).await
    }

    /// `async` 方法里读写缓存库的那一段, 放到阻塞线程上执行。
    pub(crate) async fn blocking<T: Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(&App) -> AppResult<T> + Send + 'static,
    ) -> AppResult<T> {
        let app = Arc::clone(self);
        tokio::task::spawn_blocking(move || work(&app))
            .await
            .map_err(|err| {
                tracing::error!(%err, "local task failed");
                AppError::new(2996, "internal task failed")
            })?
    }

    /// 取回自己的 `Arc` (延时任务要持有 App)。
    pub(crate) fn arc(&self) -> Option<Arc<App>> {
        self.this.upgrade()
    }

    pub(crate) fn emit(&self, name: &str, args: Vec<Value>) {
        self.events.emit(name, args);
    }

    /// 缓存库; 还没打开时报 2001, 界面据此显示启动中而不是空列表。
    pub(crate) fn store(&self) -> AppResult<Arc<Store>> {
        self.read_state()
            .store
            .clone()
            .ok_or_else(|| AppError::new(2001, "store not ready"))
    }

    pub(crate) fn read_state(&self) -> RwLockReadGuard<'_, State> {
        self.state.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn write_state(&self) -> RwLockWriteGuard<'_, State> {
        self.state.write().unwrap_or_else(PoisonError::into_inner)
    }
}

/// 只读写本地的方法: 在阻塞线程上执行, 参数按位置取。
pub(crate) type LocalMethod = fn(&App, &Args) -> AppResult<Value>;

/// 各领域里只读写本地的方法。
fn local_method(name: &str) -> Option<LocalMethod> {
    session::method(name)
        .or_else(|| account_looks::method(name))
        .or_else(|| settings::method(name))
        .or_else(|| templates::method(name))
        .or_else(|| message_tags::method(name))
        .or_else(|| signature_library::method(name))
        .or_else(|| smart_folders::method(name))
        .or_else(|| unread_folders::method(name))
        .or_else(|| mail_local::method(name))
        .or_else(|| trust::method(name))
        .or_else(|| eml::method(name))
        .or_else(|| unread::method(name))
        .or_else(|| pim_local::method(name))
        .or_else(|| notes_api::method(name))
        .or_else(|| notes_journal::method(name))
        .or_else(|| notes_files::method(name))
        .or_else(|| compose::method(name))
        .or_else(|| ai::method(name))
        .or_else(|| update_api::method(name))
        .or_else(|| integration::method(name))
        .or_else(|| spell_api::method(name))
        .or_else(|| purge_api::method(name))
        .or_else(|| calendar::method(name))
        .or_else(|| system_sync::method(name))
}

/// 已经接入的全部方法名 (测试列出 Go 方法的覆盖情况用)。
#[cfg(test)]
pub(crate) fn implemented(name: &str) -> bool {
    system::METHODS.contains(&name)
        || local_method(name).is_some()
        || mail_local::ASYNC_METHODS.contains(&name)
        || unified::ASYNC_METHODS.contains(&name)
        || search_scope::ASYNC_METHODS.contains(&name)
        || notes_api::ASYNC_METHODS.contains(&name)
        || notes_files::ASYNC_METHODS.contains(&name)
        || compose::is_async(name)
        || mail_actions::ASYNC_METHODS.contains(&name)
        || mailbox_admin::ASYNC_METHODS.contains(&name)
        || mail_body::ASYNC_METHODS.contains(&name)
        || mail_extras::ASYNC_METHODS.contains(&name)
        || mail_refresh::ASYNC_METHODS.contains(&name)
        || mail_directory::ASYNC_METHODS.contains(&name)
        || filters_api::ASYNC_METHODS.contains(&name)
        || signin::ASYNC_METHODS.contains(&name)
        || ai::ASYNC_METHODS.contains(&name)
        || ai_mcp::ASYNC_METHODS.contains(&name)
        || update_api::ASYNC_METHODS.contains(&name)
        || drive_sync::ASYNC_METHODS.contains(&name)
        || signin_sync::ASYNC_METHODS.contains(&name)
        || calendar::ASYNC_METHODS.contains(&name)
        || system_sync::ASYNC_METHODS.contains(&name)
}
