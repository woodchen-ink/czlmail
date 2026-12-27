//! 桌面壳: 把内核装进 Tauri。只做组装, 业务都在 `czlmail-core`。
//!
//! - `bridge`: 界面调用内核与后端事件 (Wails 绑定的兼容层, 脚本在 boot.js)
//! - `window` / `window_state`: 主窗口、关闭只隐藏、位置大小的保存与还原
//! - `tray`: 托盘 / 菜单栏图标
//! - `instance`: 启动参数、单实例、系统转来的链接与文件
//! - `scheme`: 界面与本地路径所在的自定义协议
//! - `drop`: 系统拖入的文件
//! - `notification`: macOS 系统通知 (UNUserNotificationCenter)
//! - `watchdog`: 主页面看门狗
//! - `host`: 壳的共享状态与提供给内核的宿主能力

mod bridge;
mod drag_out;
mod drop;
mod host;
mod instance;
mod logging;
#[cfg(any(target_os = "macos", test))]
mod notification;
mod scheme;
mod tray;
mod watchdog;
mod window;
mod window_state;

use std::sync::Arc;

use czlmail_core::{
    App, AppError, AppOptions, local_http::LocalHttp, notify, purge, shell::ShellHooks,
};
use tauri::{AppHandle, Manager, RunEvent, WindowEvent, Wry};

use crate::{
    host::{Shell, ShellParts},
    watchdog::Watchdog,
    window_state::WindowMemory,
};

/// 构建时由发版脚本注入 (git tag), 本地构建为 `dev`。
const VERSION: &str = match option_env!("CZLMAIL_VERSION") {
    Some(version) => version,
    None => "dev",
};

/// Windows 通知上显示的应用图标 (同 Go 版 `notifyIcon`)。
const NOTIFY_ICON: &[u8] = include_bytes!("../../build/appicon.png");

pub fn run() {
    // `czlmail purge` 删除本机全部数据 (「删除所有数据」与卸载程序调用), `czlmail mcp` 作为 MCP stdio 桥运行:
    // 都不建窗口、不占单实例锁。
    let mut argv = std::env::args().skip(1);
    match argv.next().as_deref() {
        Some(purge::PURGE_ARG) => {
            let rest: Vec<String> = argv.collect();
            std::process::exit(purge::run_purge(&rest, &NotifyRegistration));
        }
        Some("mcp") => {
            std::process::exit(tauri::async_runtime::block_on(
                czlmail_core::mcpbridge::run(VERSION),
            ));
        }
        _ => {}
    }
    logging::mark_process_start();
    logging::init();
    if let Err(err) = run_app() {
        tracing::error!(%err, "tauri runtime exited with an error");
        std::process::exit(1);
    }
}

/// 删除数据时一并删掉系统通知的登记。
struct NotifyRegistration;

impl purge::NotificationRegistration for NotifyRegistration {
    fn unregister(&self, instance_id: &str) -> Result<(), AppError> {
        Ok(notify::unregister(instance_id)?)
    }
}

/// 通知归属的应用。测试实例在名字后标出实例名, 与正式版的通知一眼可分。
fn notify_app() -> notify::App {
    let id = czlmail_core::paths::instance_id();
    let name = match czlmail_core::paths::instance_name() {
        Some(instance) => format!("CZL Mail ({instance})"),
        None => "CZL Mail".to_owned(),
    };
    notify::App {
        id,
        name,
        icon: NOTIFY_ICON.to_vec(),
    }
}

fn run_app() -> tauri::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let start_hidden = instance::start_hidden(&args);
    let mut context = tauri::generate_context!();
    // 单实例锁的标识跟随实例名 (`CZLMAIL_INSTANCE`): 开发实例可与正式版同时运行。
    context.config_mut().identifier = czlmail_core::paths::instance_id();
    tracing::info!(version = VERSION, instance = ?czlmail_core::paths::instance_name(), "starting");

    let app = tauri::Builder::default()
        // 必须最先注册: 已有实例时在这里把参数转过去后直接退出。
        .plugin(tauri_plugin_single_instance::init(
            instance::on_second_instance,
        ))
        .register_asynchronous_uri_scheme_protocol(window::SCHEME, scheme::handle)
        .invoke_handler(tauri::generate_handler![
            bridge::czl_call,
            bridge::czl_window,
            bridge::czl_open_url,
            drop::czl_drop_file
        ])
        .on_window_event(on_window_event)
        .setup(move |app| {
            setup(app.handle(), start_hidden, args)?;
            Ok(())
        })
        .build(context)?;
    app.run(on_run_event);
    Ok(())
}

fn setup(
    handle: &AppHandle<Wry>,
    start_hidden: bool,
    args: Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = czlmail_core::paths::data_dir()?;
    let core = App::new(AppOptions::new(
        data_dir.clone(),
        VERSION.to_owned(),
        Arc::new(bridge::WebviewEvents::new(handle.clone())),
    ));
    handle.manage(Arc::clone(&core));
    // 内核发出第一条通知 (恢复会话后的新邮件) 之前登记好 macOS 的发送实现。
    #[cfg(target_os = "macos")]
    notification::register();
    let hooks: Arc<dyn ShellHooks> = core.clone();
    let local: Arc<dyn LocalHttp> = core.clone();

    let memory = Arc::new(WindowMemory::load(Some(&data_dir)));
    let reload_handle = handle.clone();
    let drop_root = drop::root(&handle.path().cache_dir()?);
    let shell = Shell::new(
        handle.clone(),
        ShellParts {
            memory: Arc::clone(&memory),
            watchdog: Watchdog::new(move || window::reload(&reload_handle)),
            hooks,
            local,
            drop_root: drop_root.clone(),
            start_hidden,
        },
    );
    handle.manage(shell.clone());
    handle.manage(window::Popouts::new(Some(data_dir.clone())));
    std::thread::spawn(move || drop::clean_old(&drop_root));

    if window::HIDE_ON_CLOSE {
        shell.tray().install(handle)?;
    }
    window::build(handle, &memory)?;
    memory.track(handle.clone());
    start_core(&core, &shell);

    // 从 mailto 链接、.eml / .ics 文件启动: 交给内核排进打开请求队列 (界面加载后取走)。
    let launch: Vec<String> = args
        .into_iter()
        .filter(|arg| arg != instance::BACKGROUND_FLAG)
        .collect();
    if !launch.is_empty() {
        shell.hooks().handle_args(&launch);
    }
    tracing::info!(since_start = ?logging::since_start(), start_hidden, "startup done");
    Ok(())
}

/// 内核的启动顺序 (Go `startup`): 读配置、开缓存库 → 在后台恢复各登录的会话 → 系统通知 →
/// 交出宿主能力 (托盘文字、协议登记、MCP、更新检查) → 日程提醒。读配置与开库放在窗口之外,
/// 界面查会话状态时会等它就绪。
fn start_core(core: &Arc<App>, shell: &Shell) {
    let core = Arc::clone(core);
    let host: Arc<dyn czlmail_core::shell::DesktopHost> = Arc::new(shell.clone());
    tauri::async_runtime::spawn(async move {
        let starting = Arc::clone(&core);
        let restore = match tauri::async_runtime::spawn_blocking(move || starting.startup()).await {
            Ok(restore) => restore,
            Err(err) => {
                tracing::error!(%err, "startup task failed");
                Vec::new()
            }
        };
        core.restore_sign_ins(restore);
        core.init_notifier(&notify_app());
        // S/MIME 发信签名用系统证书存储 (Windows 个人证书 / macOS 钥匙串), 私钥由系统持有。
        #[cfg(any(windows, target_os = "macos"))]
        core.set_certificate_store(Arc::new(czlmail_core::smime::SystemCertificates::new()));
        core.attach_desktop(host).await;
        core.start_reminder_loop();
    });
}

fn on_window_event(window: &tauri::Window<Wry>, event: &WindowEvent) {
    if window.label() != window::LABEL {
        // 写信的弹出窗口先存草稿再关 (见 window::popout_close_requested)。
        if let WindowEvent::CloseRequested { api, .. } = event
            && window::is_popout(window.label())
            && window::popout_close_requested(window)
        {
            api.prevent_close();
        }
        return;
    }
    if let WindowEvent::CloseRequested { api, .. } = event {
        let shell = window.state::<Shell>();
        if let Some(main) = window.get_webview_window(window::LABEL) {
            shell.window_memory().save(&main, false);
        }
        // 关闭窗口时缩到托盘 (macOS 为菜单栏) 继续收信; 真正退出走托盘菜单 (macOS 另有 ⌘Q)。
        if window::HIDE_ON_CLOSE {
            api.prevent_close();
            let _ = window.hide();
        }
    }
}

fn on_run_event(app: &AppHandle<Wry>, event: RunEvent) {
    match event {
        RunEvent::ExitRequested { .. } => {
            // 退出前最后保存一次窗口状态 (只用系统接口读到的状态)。
            if let Some(window) = app.get_webview_window(window::LABEL) {
                app.state::<Shell>().window_memory().save(&window, true);
            }
            window::remember_open_popouts(app);
        }
        RunEvent::Exit => {
            // 停掉 MCP 端点并删掉 mcp.json, 否则桥接进程会连一个已经不在的端点。
            let core = Arc::clone(&app.state::<Arc<App>>());
            tauri::async_runtime::block_on(core.before_exit());
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen {
            has_visible_windows,
            ..
        } => {
            // 窗口隐藏后点 Dock 图标找回来。
            if !has_visible_windows {
                window::show(app);
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Opened { urls } => {
            // macOS 不经命令行传链接与文件, 而是发 Apple 事件给已运行 (或刚启动) 的实例。
            let args = instance::opened_args(&urls);
            if !app.state::<Shell>().hooks().handle_args(&args) {
                window::show(app);
            }
        }
        _ => {}
    }
}
