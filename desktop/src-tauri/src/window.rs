//! 主窗口: 创建、显示与抢前台、关闭只隐藏。
//!
//! 窗口没有独立的系统标题栏 (Go 版 `window_frame.go`): Windows 无边框但保留系统阴影与圆角,
//! 最小化 / 最大化 / 关闭由界面画在右上角; macOS 保留红绿灯, 只隐藏标题栏; Linux 用系统标题栏。
//! 拖动窗口靠各栏顶行的空白处 (`--wails-draggable: drag`, 由 boot.js 转成拖动)。

use std::path::PathBuf;

use tauri::{
    AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder, Wry,
    webview::{PageLoadEvent, PageLoadPayload},
};

use crate::{
    bridge,
    host::Shell,
    logging,
    window_state::{self, StartOptions, WindowMemory},
};

pub(crate) const LABEL: &str = "main";

/// 界面与本地路径所在的自定义协议。名字与源都沿用 Wails (`http://wails.localhost` /
/// `wails://wails`): 源不变, WebView 里按源存放的 localStorage (主题、栏宽、快捷键、签名核验结果等)
/// 升级后原样可用, 不需要迁移。
pub(crate) const SCHEME: &str = "wails";

/// 应用首页。Windows 上 WebView2 不支持自定义协议名, 经 `http://<协议>.localhost` 访问。
pub(crate) fn home_url() -> Url {
    #[cfg(windows)]
    let home = "http://wails.localhost/";
    #[cfg(not(windows))]
    let home = "wails://wails/";
    // 两个常量都是合法地址。
    Url::parse(home).unwrap_or_else(|_| unreachable!("home url is a valid constant"))
}

/// 主页面只能停在应用自己的源上: 其它导航 (拖进来的链接、正文里漏网的跳转) 一律拦下。
pub(crate) fn is_app_url(url: &Url) -> bool {
    // 不比 `Url::origin()`: 自定义协议 (`wails://`) 的源是不透明的, 两个不透明源永远不相等。
    let home = home_url();
    url.scheme() == home.scheme() && url.host_str() == home.host_str() && url.port() == home.port()
}

/// 关闭窗口时只隐藏, 常驻托盘 (macOS 为菜单栏与 Dock) 继续收信。
/// 只有托盘可用的平台才能这样做, 否则窗口隐藏后用户再也找不回来; Linux 暂无托盘。
pub(crate) const HIDE_ON_CLOSE: bool = cfg!(any(windows, target_os = "macos"));

const DEFAULT_SIZE: StartOptions = StartOptions {
    width: 1400.0,
    height: 900.0,
    maximized: false,
};
const MIN_SIZE: (f64, f64) = (960.0, 600.0);

/// WebView2 的用户数据目录。Wails 用 `%APPDATA%\<exe 名>` (WebView2 在其中建 `EBWebView`),
/// 这里沿用同一个目录, 与上面的源一起保证 localStorage 原样可用。开发实例 (`CZLMAIL_INSTANCE`)
/// 用 `czlmail-<实例>.exe`, 与 `wails dev` 出来的 exe 名一致, 不碰正式版的数据。
fn webview_data_dir() -> Option<PathBuf> {
    if !cfg!(windows) {
        // macOS 与 Wails 一样用 WKWebView 的默认数据存储 (按 bundle id), 不用指定。
        return None;
    }
    let base = std::env::var_os("APPDATA").map(PathBuf::from)?;
    Some(base.join(format!("{}.exe", czlmail_core::paths::dir_name())))
}

/// 建主窗口。窗口先不显示: 页面加载完 ([`on_page_load`]) 才显示, 同 Wails, 免得白屏一闪。
pub(crate) fn build(
    app: &AppHandle<Wry>,
    memory: &WindowMemory,
) -> tauri::Result<WebviewWindow<Wry>> {
    let start = memory.start_options(DEFAULT_SIZE, MIN_SIZE);
    let mut builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::CustomProtocol(home_url()))
        .title("CZL Mail")
        .inner_size(start.width, start.height)
        .min_inner_size(MIN_SIZE.0, MIN_SIZE.1)
        .center()
        .visible(false)
        // 绑定脚本要赶在页面脚本之前注入, 只进主页面 (邮件正文的 iframe 里没有它)。
        .initialization_script(bridge::BOOT_SCRIPT)
        // Tauri 自己的文件拖放在 Windows 上会换掉 WebView2 的拖放目标, 界面里的 HTML5 拖动
        // (邮件拖到文件夹、排序) 全部失灵。系统拖入的文件改由 boot.js 在页面里接住 (见 drop.rs)。
        .disable_drag_drop_handler()
        .on_navigation(|url| {
            let allowed = is_app_url(url);
            if !allowed {
                tracing::warn!(url = %url, "blocked main frame navigation");
            }
            allowed
        })
        .on_page_load(on_page_load)
        // 写信正文的右键「粘贴」与 Shift+Insert 经 navigator.clipboard.read() 读剪贴板 (含截图);
        // 不放行时 WebView2 弹出浏览器式的授权条「http://wails.localhost 想要查看剪贴板」。
        // 只放行读剪贴板, 其余权限照 WebView2 默认。邮件正文的 iframe 不跑邮件里的脚本 (见 security.md)。
        .on_permission_request(|_, kind| match kind {
            tauri::webview::PermissionKind::ClipboardRead => {
                tauri::webview::PermissionResponse::Allow
            }
            _ => tauri::webview::PermissionResponse::Default,
        });
    if let Some(dir) = webview_data_dir() {
        builder = builder.data_directory(dir);
    }
    #[cfg(windows)]
    {
        // 不要系统标题栏; 保留系统的阴影与圆角, 贴边调整大小由 Tauri 处理。
        builder = builder.decorations(false).shadow(true);
    }
    #[cfg(target_os = "macos")]
    {
        // 对应 Wails 的 TitleBarHidden: 标题栏透明、内容铺到顶、红绿灯保留。
        // 不用带 NSToolbar 的样式 (Wails 的 TitleBarHiddenInset): 工具栏会截走窗口顶部 38px 的点击,
        // 顶行按钮点不动。Overlay 不带工具栏, 这片区域除红绿灯外都交给网页。
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true);
    }
    // 关掉 WebView2 自带的浏览器快捷键 (F5 / Ctrl+R 刷新、Ctrl+F、Ctrl+P 等, 同 Wails 的默认):
    // 界面的快捷键表 (lib/shortcuts.ts) 按这些键可自由绑定来设计; 复制粘贴不受影响。
    let builder = builder.browser_accelerator_keys(false);
    let window = builder.build()?;
    // 先把窗口挪回上次的位置: 这时窗口已创建, 还没显示。
    memory.restore(&window);
    #[cfg(windows)]
    watch_process_failed(&window);
    Ok(window)
}

/// 渲染进程退出时主页面变成 WebView2 的错误页, 没有导航完成事件, 看门狗发现不了: 接 WebView2 的
/// `ProcessFailed`, 交给看门狗按种类决定是否导航回首页 (Go 版由 Wails 记日志、`wails_log.go` 补重载)。
#[cfg(windows)]
fn watch_process_failed(window: &WebviewWindow<Wry>) {
    let dog = std::sync::Arc::clone(window.state::<Shell>().watchdog());
    let res = window.with_webview(move |webview| {
        let registered =
            czlmail_platform_ffi::webview::on_process_failed(&webview.controller(), move |kind| {
                dog.process_failed(kind);
            });
        if let Err(err) = registered {
            tracing::warn!(%err, "watch webview process failures");
        }
    });
    if let Err(err) = res {
        tracing::warn!(%err, "watch webview process failures");
    }
}

/// 主页面每次导航完成时: 记日志、第一次时显示窗口、交给看门狗。
fn on_page_load(window: WebviewWindow<Wry>, payload: PageLoadPayload<'_>) {
    if payload.event() != PageLoadEvent::Finished {
        return;
    }
    tracing::info!(url = %payload.url(), since_start = ?logging::since_start(), "dom ready");
    let shell = window.state::<Shell>();
    if shell.first_page_load() {
        shell.window_memory().dom_ready(shell.start_hidden());
        if !shell.start_hidden() {
            if start_maximized(&shell) {
                let _ = window.maximize();
            }
            let _ = window.show();
            let _ = window.set_focus();
        }
    }
    shell.watchdog().navigated();
}

fn start_maximized(shell: &Shell) -> bool {
    shell
        .window_memory()
        .start_options(DEFAULT_SIZE, MIN_SIZE)
        .maximized
}

/// 恢复被隐藏或最小化的窗口并置前 (Go 版 `showWindow`)。
pub(crate) fn show(app: &AppHandle<Wry>) {
    let Some(window) = app.get_webview_window(LABEL) else {
        return;
    };
    window.state::<Shell>().window_memory().mark_seen();
    // 只在最小化时还原: 无条件还原 (Windows 的 SW_RESTORE) 会把最大化的窗口变回普通大小。
    if window.is_minimized().unwrap_or(false) {
        let _ = window.unminimize();
    }
    let _ = window.show();
    // 抢前台: Windows 上挂到前台线程的输入队列再 SetForegroundWindow (见 window_state::raise)。
    // 不用「置顶再取消」那一套: 取消没落地时窗口会一直压在别的程序上面。
    window_state::raise(&window);
}

/// 主页面导航回应用首页 (看门狗与宿主的 reload)。
pub(crate) fn reload(app: &AppHandle<Wry>) {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.navigate(home_url());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_app_origin_is_allowed() {
        let home = home_url();
        assert!(is_app_url(&home));
        assert!(is_app_url(&home.join("index.html?x=1#top").unwrap()));
        assert!(!is_app_url(&Url::parse("https://example.com/").unwrap()));
        assert!(!is_app_url(&Url::parse("http://evil.localhost/").unwrap()));
        assert!(!is_app_url(&Url::parse("file:///C:/mail.eml").unwrap()));
    }

    #[cfg(windows)]
    #[test]
    fn home_is_the_wails_origin() {
        assert_eq!(home_url().as_str(), "http://wails.localhost/");
    }
}
