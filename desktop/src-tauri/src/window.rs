//! 主窗口: 创建、显示与抢前台、关闭只隐藏。
//!
//! 窗口没有独立的系统标题栏 (Go 版 `window_frame.go`): Windows 无边框但保留系统阴影与圆角,
//! 最小化 / 最大化 / 关闭由界面画在右上角; macOS 保留红绿灯, 只隐藏标题栏; Linux 用系统标题栏。
//! 拖动窗口靠各栏顶行的空白处 (`--wails-draggable: drag`, 由 boot.js 转成拖动)。

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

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

/// 导航回调放行的地址: 应用自己的源, 加上 `about:srcdoc`。
///
/// WebKitGTK (Linux) 把 iframe 的导航也交给这个回调 (WebView2 与 WKWebView 只交主页面的),
/// 邮件正文与打印用的 srcdoc iframe 载入时地址是 `about:srcdoc`, 不放行就整片空白。
/// 只认这一个确切的地址: 顶层页面去不了 `about:srcdoc`, 所以不用按系统区分;
/// iframe 往别处的导航 (正文里漏网的跳转) 在 Linux 上照样拦下。
fn is_allowed_navigation(url: &Url) -> bool {
    is_app_url(url) || url.as_str() == "about:srcdoc"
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

/// macOS 红绿灯的位置 (逻辑像素)。`x` 是关闭按钮左缘; `y` 不是中线: 标题栏容器高 = 按钮高 + `y`,
/// 取 22 时按钮中线在 24px (同为 48px 顶行的 CZL AI 桌面端在 macOS 15 上实测), 即各栏顶行的中线。
/// 改这里或顶行高度时, 同步界面的让位 (app-shell.tsx 的模块栏、globals.css 的 `data-popout-frame`)。
#[cfg(target_os = "macos")]
const TRAFFIC_LIGHTS: tauri::LogicalPosition<f64> = tauri::LogicalPosition { x: 7.0, y: 22.0 };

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
    let builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::CustomProtocol(home_url()))
        .title("CZL Mail")
        .inner_size(start.width, start.height)
        .min_inner_size(MIN_SIZE.0, MIN_SIZE.1)
        .center()
        .visible(false)
        .on_page_load(on_page_load);
    let window = app_webview(builder).build()?;
    // 先把窗口挪回上次的位置: 这时窗口已创建, 还没显示。
    memory.restore(&window);
    #[cfg(windows)]
    watch_process_failed(&window);
    Ok(window)
}

type Builder<'a> = WebviewWindowBuilder<'a, Wry, AppHandle<Wry>>;

/// 主窗口与弹出窗口 (见 [`open_popout`]) 共用的设置: 同一个界面、同一个数据目录, 同样只停在应用自己的源上。
fn app_webview(builder: Builder<'_>) -> Builder<'_> {
    let mut builder = builder
        // 绑定脚本要赶在页面脚本之前注入, 只进主页面 (邮件正文的 iframe 里没有它)。
        .initialization_script(bridge::BOOT_SCRIPT)
        // Tauri 自己的文件拖放在 Windows 上会换掉 WebView2 的拖放目标, 界面里的 HTML5 拖动
        // (邮件拖到文件夹、排序) 全部失灵。系统拖入的文件改由 boot.js 在页面里接住 (见 drop.rs)。
        .disable_drag_drop_handler()
        .on_navigation(|url| {
            let allowed = is_allowed_navigation(url);
            if !allowed {
                tracing::warn!(url = %url, "blocked navigation");
            }
            allowed
        })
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
            .hidden_title(true)
            .traffic_light_position(TRAFFIC_LIGHTS);
    }
    // 关掉 WebView2 自带的浏览器快捷键 (F5 / Ctrl+R 刷新、Ctrl+F、Ctrl+P 等, 同 Wails 的默认):
    // 界面的快捷键表 (lib/shortcuts.ts) 按这些键可自由绑定来设计; 复制粘贴不受影响。
    builder.browser_accelerator_keys(false)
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

/* ---------- 弹出窗口: 在新窗口中打开邮件、把写信面板挪到新窗口 (同 Outlook) ---------- */

/// 弹出窗口的标签前缀。capabilities/main.json 按 `popout-*` 放行这些窗口订阅后端事件。
pub(crate) const POPOUT_PREFIX: &str = "popout-";

/// 第一次打开 (还没记住位置) 时的大小。
const POPOUT_DEFAULT: StartOptions = StartOptions {
    width: 1000.0,
    height: 820.0,
    maximized: false,
};
const POPOUT_MIN_SIZE: (f64, f64) = (560.0, 420.0);

/// 系统关闭弹出窗口之后多久内再关一次就不再等页面, 直接关掉 (见 [`popout_close_requested`])。
const CLOSE_RETRY: Duration = Duration::from_secs(5);

/// 弹出窗口里显示什么: 一封邮件, 或接着写一封草稿 (`id` 为空时是空白的新邮件)。
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PopoutKind {
    Message,
    Draft,
}

impl PopoutKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Draft => "draft",
        }
    }

    fn state_file(self) -> &'static str {
        match self {
            Self::Message => "popout-message-window.json",
            Self::Draft => "popout-draft-window.json",
        }
    }

    /// 从窗口标签认出种类 (见 [`popout_label`])。
    fn of_label(label: &str) -> Option<Self> {
        let rest = label.strip_prefix(POPOUT_PREFIX)?;
        [Self::Message, Self::Draft].into_iter().find(|kind| {
            rest.strip_prefix(kind.as_str())
                .is_some_and(|r| r.starts_with('-'))
        })
    }
}

/// 界面要打开的弹出窗口: 方法 `OpenWindow(kind, accountId, emailId, title)`。
#[derive(Debug)]
pub(crate) struct PopoutRequest {
    kind: PopoutKind,
    account_id: String,
    email_id: String,
    /// 任务栏与 Alt+Tab 里显示的标题 (邮件主题)。
    title: String,
}

impl PopoutRequest {
    /// 按位置读界面传来的参数; 认不出时为 `None`。
    pub(crate) fn from_args(args: Vec<serde_json::Value>) -> Option<Self> {
        let mut args = args.into_iter();
        let kind = serde_json::from_value(args.next()?).ok()?;
        let mut text = || args.next().and_then(|v| v.as_str().map(str::to_owned));
        let account_id = text()?;
        let email_id = text()?;
        let title = text().unwrap_or_default();
        (!account_id.is_empty()).then_some(Self {
            kind,
            account_id,
            email_id,
            title,
        })
    }
}

/// 弹出窗口的共享状态, 经 `app.manage` 共享。
pub(crate) struct Popouts {
    /// 数据目录: 阅读窗口与写信窗口各自记住上次关闭时的位置、大小与是否最大化 (同 Outlook)。
    data_dir: Option<PathBuf>,
    /// 空白新邮件的窗口各自一个编号 (同一封邮件、同一封草稿只开一个窗口, 再打开时置前)。
    next: AtomicU64,
    /// 已经请页面 (存好草稿后) 关闭的窗口与请求的时间, 见 [`popout_close_requested`]。
    closing: Mutex<HashMap<String, Instant>>,
}

impl Popouts {
    pub(crate) fn new(data_dir: Option<PathBuf>) -> Self {
        Self {
            data_dir,
            next: AtomicU64::new(0),
            closing: Mutex::new(HashMap::new()),
        }
    }

    /// 每次现读: 同一次运行里关掉一个窗口后再开的要用刚存下的位置。
    fn memory(&self, kind: PopoutKind) -> WindowMemory {
        WindowMemory::load_file(self.data_dir.as_deref(), kind.state_file())
    }
}

pub(crate) fn is_popout(label: &str) -> bool {
    label.starts_with(POPOUT_PREFIX)
}

/// 标签只能含字母、数字与 `-` `/` `:` `_`。JMAP 的 id 本来只有 `[A-Za-z0-9_-]`, 其余字符换成 `_`。
fn label_part(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn popout_label(request: &PopoutRequest, serial: u64) -> String {
    if request.kind == PopoutKind::Draft && request.email_id.is_empty() {
        return format!("{POPOUT_PREFIX}draft-new-{serial}");
    }
    format!(
        "{POPOUT_PREFIX}{}-{}-{}",
        request.kind.as_str(),
        label_part(&request.account_id),
        label_part(&request.email_id)
    )
}

/// 弹出窗口的地址: 应用首页带上要显示的内容 (界面在 lib/popout.ts 里读)。
fn popout_url(request: &PopoutRequest, label: &str) -> Url {
    let mut url = home_url();
    url.query_pairs_mut()
        .append_pair("popout", request.kind.as_str())
        .append_pair("account", &request.account_id)
        .append_pair("id", &request.email_id)
        .append_pair("label", label);
    url
}

/// 把已经开着的弹出窗口置前 (最小化的先还原)。
fn bring_to_front(window: &WebviewWindow<Wry>) {
    if window.is_minimized().unwrap_or(false) {
        let _ = window.unminimize();
    }
    let _ = window.show();
    window_state::raise(window);
}

/// 按标签把一个弹出窗口置前: 草稿在写信窗口里存过之后 id 变了 (存草稿是建新删旧),
/// 按新 id 算出的标签找不到它, 界面记着窗口自己报来的标签 (lib/popout.ts 的草稿窗口登记)。
/// 没有这个窗口时返回 `false`。
pub(crate) fn focus_popout(app: &AppHandle<Wry>, label: &str) -> bool {
    // 草稿开在主窗口的写信面板里时, 别的窗口请主窗口露面 (同从托盘恢复)。
    if label == LABEL {
        if app.get_webview_window(LABEL).is_none() {
            return false;
        }
        show(app);
        return true;
    }
    if !is_popout(label) {
        return false;
    }
    match app.get_webview_window(label) {
        Some(window) => {
            bring_to_front(&window);
            true
        }
        None => false,
    }
}

/// 打开弹出窗口; 这封邮件 (草稿) 已经开着窗口时把那个窗口置前。
/// 要在异步命令里调用: Windows 上同步命令里建窗口会死锁 (Tauri 的已知限制)。
pub(crate) fn open_popout(app: &AppHandle<Wry>, request: &PopoutRequest) -> tauri::Result<()> {
    let popouts = app.state::<Popouts>();
    let label = popout_label(request, popouts.next.fetch_add(1, Ordering::Relaxed));
    if let Some(window) = app.get_webview_window(&label) {
        bring_to_front(&window);
        return Ok(());
    }
    let title = match request.title.trim() {
        "" => "CZL Mail".to_owned(),
        subject => subject.chars().take(200).collect(),
    };
    let url = popout_url(request, &label);
    let memory = popouts.memory(request.kind);
    let start = memory.start_options(POPOUT_DEFAULT, POPOUT_MIN_SIZE);
    let builder = WebviewWindowBuilder::new(app, &label, WebviewUrl::CustomProtocol(url))
        .title(title)
        .inner_size(start.width, start.height)
        .min_inner_size(POPOUT_MIN_SIZE.0, POPOUT_MIN_SIZE.1)
        .center()
        .visible(false)
        .on_page_load(on_popout_load);
    let window = app_webview(builder).build()?;
    let open = app
        .webview_windows()
        .keys()
        .filter(|l| is_popout(l) && l.as_str() != label)
        .count();
    if memory.has_position() {
        // 回到上次关闭时的位置 (那里已不在任何显示器上时留在原处); 已经开着几个时依次错开。
        memory.restore(&window);
        cascade(&window, open);
    } else {
        place_popout(app, &window, open);
    }
    tracing::info!(kind = request.kind.as_str(), "opened popout window");
    Ok(())
}

/// 放在主窗口所在屏幕的中间 (多屏时不跑到别的屏幕上), 已经开着几个时依次错开一点, 同 Outlook。
fn place_popout(app: &AppHandle<Wry>, window: &WebviewWindow<Wry>, open: usize) {
    let Some(main) = app.get_webview_window(LABEL) else {
        return;
    };
    let (Ok(Some(monitor)), Ok(size)) = (main.current_monitor(), window.outer_size()) else {
        return;
    };
    let area = monitor.work_area();
    let step = cascade_step(monitor.scale_factor(), open);
    let width = i32::try_from(size.width).unwrap_or(i32::MAX);
    let height = i32::try_from(size.height).unwrap_or(i32::MAX);
    let area_width = i32::try_from(area.size.width).unwrap_or(i32::MAX);
    let area_height = i32::try_from(area.size.height).unwrap_or(i32::MAX);
    let x = area.position.x + ((area_width - width) / 2).max(0) + step;
    let y = area.position.y + ((area_height - height) / 2).max(0) + step;
    let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
}

/// 还原到记住的位置后, 已经开着别的弹出窗口时错开一点, 不正好盖在上面。
fn cascade(window: &WebviewWindow<Wry>, open: usize) {
    if open == 0 {
        return;
    }
    let (Ok(pos), Ok(scale)) = (window.outer_position(), window.scale_factor()) else {
        return;
    };
    let step = cascade_step(scale, open);
    let _ = window.set_position(tauri::PhysicalPosition::new(pos.x + step, pos.y + step));
}

fn cascade_step(scale: f64, open: usize) -> i32 {
    (CASCADE_STEP * scale).round() as i32 * (open % 8) as i32
}

/// 记下弹出窗口关闭时的位置、大小与是否最大化, 下次打开同类窗口时还原。
/// `final_save`: 退出程序时, 窗口框架可能已在收尾, 只用系统接口读到的状态。
pub(crate) fn remember_popout(window: &WebviewWindow<Wry>, final_save: bool) {
    let Some(kind) = PopoutKind::of_label(window.label()) else {
        return;
    };
    let memory = window.state::<Popouts>().memory(kind);
    // 关的是用户看着的窗口; 没有系统接口的平台要先标记显示过才会保存。
    memory.mark_seen();
    memory.save(window, final_save);
}

/// 退出程序时还开着的弹出窗口也记一下。
pub(crate) fn remember_open_popouts(app: &AppHandle<Wry>) {
    for (label, window) in app.webview_windows() {
        if is_popout(&label) {
            remember_popout(&window, true);
        }
    }
}

/// 依次打开的弹出窗口每个错开多少 (逻辑像素)。
const CASCADE_STEP: f64 = 28.0;

/// 弹出窗口的页面加载完才显示并置前, 同主窗口, 免得白屏一闪。
fn on_popout_load(window: WebviewWindow<Wry>, payload: PageLoadPayload<'_>) {
    if payload.event() != PageLoadEvent::Finished {
        return;
    }
    if !window.is_visible().unwrap_or(true) {
        let maximized = PopoutKind::of_label(window.label()).is_some_and(|kind| {
            window
                .state::<Popouts>()
                .memory(kind)
                .start_options(POPOUT_DEFAULT, POPOUT_MIN_SIZE)
                .maximized
        });
        if maximized {
            let _ = window.maximize();
        }
        let _ = window.show();
        window_state::raise(&window);
    }
}

/// 系统要关闭弹出窗口时 (Alt+F4、任务栏): 先交给页面, 写信时要先存草稿, 由页面自己关
/// (界面的 `CloseWindow`, 见 [`close_popout`])。返回 true 表示这次先不关。
/// 页面没响应 (还在加载、卡住) 时, 几秒内再关一次就直接关掉。
pub(crate) fn popout_close_requested(window: &tauri::Window<Wry>) -> bool {
    let label = window.label();
    let popouts = window.state::<Popouts>();
    let mut closing = popouts
        .closing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = Instant::now();
    if closing
        .get(label)
        .is_some_and(|asked| now.duration_since(*asked) < CLOSE_RETRY)
    {
        closing.remove(label);
        drop(closing);
        if let Some(webview) = window.get_webview_window(label) {
            remember_popout(&webview, false);
        }
        return false;
    }
    closing.insert(label.to_owned(), now);
    drop(closing);
    bridge::emit(
        window.app_handle(),
        CLOSE_REQUESTED_EVENT,
        vec![serde_json::Value::String(label.to_owned())],
    );
    true
}

/// 弹出窗口里的页面要关闭窗口 (界面自绘的关闭按钮、发送完、存好草稿之后): 不再经过 [`popout_close_requested`]。
pub(crate) fn close_popout(window: &WebviewWindow<Wry>) -> tauri::Result<()> {
    remember_popout(window, false);
    window
        .state::<Popouts>()
        .closing
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(window.label());
    window.destroy()
}

/// 请弹出窗口的页面关闭窗口 (写信时先存草稿), 参数是窗口标签 (界面: lib/popout.ts)。
const CLOSE_REQUESTED_EVENT: &str = "window:close-requested";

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

    #[test]
    fn navigation_allows_only_the_exact_srcdoc_url_besides_the_app() {
        let srcdoc = Url::parse("about:srcdoc").unwrap();
        assert!(!is_app_url(&srcdoc));
        assert!(is_allowed_navigation(&srcdoc));
        assert!(is_allowed_navigation(&home_url()));
        for url in ["about:blank", "about:srcdoc?x=1", "https://example.com/"] {
            assert!(!is_allowed_navigation(&Url::parse(url).unwrap()));
        }
    }

    fn request(kind: PopoutKind, account: &str, id: &str) -> PopoutRequest {
        PopoutRequest {
            kind,
            account_id: account.to_owned(),
            email_id: id.to_owned(),
            title: String::new(),
        }
    }

    #[test]
    fn popout_labels() {
        let message = request(PopoutKind::Message, "a1", "M-x_9");
        // 同一封邮件总是同一个标签: 再打开时置前已开着的窗口。
        assert_eq!(popout_label(&message, 1), "popout-message-a1-M-x_9");
        assert_eq!(popout_label(&message, 2), "popout-message-a1-M-x_9");
        assert_eq!(
            popout_label(&request(PopoutKind::Draft, "a b", "d/1"), 3),
            "popout-draft-a_b-d_1"
        );
        // 空白的新邮件每次一个新窗口。
        assert_eq!(
            popout_label(&request(PopoutKind::Draft, "a1", ""), 7),
            "popout-draft-new-7"
        );
        assert!(is_popout("popout-draft-new-7"));
        // 每类窗口记各自的位置。
        assert_eq!(
            PopoutKind::of_label("popout-draft-new-7"),
            Some(PopoutKind::Draft)
        );
        assert_eq!(
            PopoutKind::of_label("popout-message-a1-M-x_9"),
            Some(PopoutKind::Message)
        );
        assert_eq!(PopoutKind::of_label("popout-messages-a1"), None);
        assert_eq!(PopoutKind::of_label(LABEL), None);
        assert!(!is_popout(LABEL));
    }

    #[test]
    fn popout_url_stays_on_the_app_origin() {
        let message = request(PopoutKind::Message, "a1", "M&1");
        let url = popout_url(&message, "popout-message-a1-M_1");
        assert!(is_app_url(&url));
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(
            pairs,
            [
                ("popout".to_owned(), "message".to_owned()),
                ("account".to_owned(), "a1".to_owned()),
                ("id".to_owned(), "M&1".to_owned()),
                ("label".to_owned(), "popout-message-a1-M_1".to_owned()),
            ]
        );
    }

    #[test]
    fn popout_request_from_ui() {
        use serde_json::json;
        let parsed =
            PopoutRequest::from_args(vec![json!("draft"), json!("a1"), json!("")]).unwrap();
        assert_eq!(parsed.kind, PopoutKind::Draft);
        assert!(parsed.email_id.is_empty() && parsed.title.is_empty());
        let parsed = PopoutRequest::from_args(vec![
            json!("message"),
            json!("a1"),
            json!("M1"),
            json!("Hi"),
        ])
        .unwrap();
        assert_eq!(
            (parsed.kind, parsed.title.as_str()),
            (PopoutKind::Message, "Hi")
        );
        // 不认识的种类、缺账号都不开窗口。
        assert!(
            PopoutRequest::from_args(vec![json!("settings"), json!("a1"), json!("")]).is_none()
        );
        assert!(PopoutRequest::from_args(vec![json!("message"), json!(""), json!("M1")]).is_none());
        assert!(PopoutRequest::from_args(vec![json!("message")]).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn home_is_the_wails_origin() {
        assert_eq!(home_url().as_str(), "http://wails.localhost/");
    }
}
