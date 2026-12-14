//! WebView2 的进程失败事件 (Windows)。Wails 版由框架接 `ProcessFailed` 并只记一行日志 (Go `wails_log.go`),
//! Tauri / wry 没有接这个事件; 壳要在渲染进程退出时把主页面导航回应用, 经这里注册回调。
//!
//! 控制器由调用方从 Tauri 的 `with_webview` 取得, 注册必须在 WebView 所在的线程 (主线程) 上做,
//! 回调也在那条线程上调用。

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PROCESS_FAILED_KIND, ICoreWebView2Controller,
};
use webview2_com::ProcessFailedEventHandler;

/// 整个浏览器进程退出 (系统关机时也会出现); WebView 不能再用。
pub const BROWSER_PROCESS_EXITED: i32 = 0;
/// 主页面的渲染进程退出: WebView2 自动起新的渲染进程并显示错误页, 没有导航完成事件。
pub const RENDER_PROCESS_EXITED: i32 = 1;

/// 给 WebView 登记进程失败的回调, 参数是失败种类 (`COREWEBVIEW2_PROCESS_FAILED_KIND`, 读不出时为 -1)。
/// 只能在 WebView 所在的线程上调用 (Tauri 的 `with_webview` 回调里)。
pub fn on_process_failed(
    controller: &ICoreWebView2Controller,
    mut on_failed: impl FnMut(i32) + 'static,
) -> Result<(), String> {
    // SAFETY: `controller` 是 Tauri 交来的有效 COM 接口 (调用方持有引用计数), 本函数按约定在
    // WebView 所在的线程上调用; CoreWebView2 只读出一个接口指针, 失败时返回错误而不是无效指针。
    let core = unsafe { controller.CoreWebView2() }.map_err(|err| err.to_string())?;
    let handler = ProcessFailedEventHandler::create(Box::new(move |_sender, args| {
        let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND(-1);
        if let Some(args) = args {
            // SAFETY: `args` 是 WebView2 在本次回调期间传入的有效接口; `kind` 是本地变量,
            // 写入的是一个 i32 大小的枚举值。读失败时保持 -1。
            if unsafe { args.ProcessFailedKind(&mut kind) }.is_err() {
                kind = COREWEBVIEW2_PROCESS_FAILED_KIND(-1);
            }
        }
        on_failed(kind.0);
        Ok(())
    }));
    let mut token = 0i64;
    // SAFETY: `core` 有效, `handler` 是实现了事件接口的 COM 对象 (WebView2 自己加引用计数持有),
    // `token` 是本地变量的有效指针; 在 WebView 所在的线程上调用。不注销: 回调跟窗口同生命周期。
    unsafe { core.add_ProcessFailed(&handler, &mut token) }.map_err(|err| err.to_string())
}
