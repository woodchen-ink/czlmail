//! 界面与内核之间的桥。
//!
//! 界面代码经 Wails 生成的 `wailsjs/go/main/App` 与 `wailsjs/runtime/runtime` 调后端,
//! 这两个文件读的是 `window.go.main.App` 与 `window.runtime`。[`BOOT_SCRIPT`] 在页面脚本
//! 之前把这两个对象装上并转给下面的命令, 界面代码不用为 Tauri 分支
//! (移动端的 `lib/native-bridge.ts` 是同一个做法)。

use std::sync::Arc;

use czlmail_core::{App, EventSink};
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};

use crate::{host::Shell, window};

pub(crate) const BOOT_SCRIPT: &str = include_str!("boot.js");

/// 事件统一走一个 Tauri 事件, 名字与参数放在载荷里, 由绑定脚本分发给订阅者。
const EVENT: &str = "czl:event";

#[derive(Clone, Serialize)]
struct EventPayload {
    name: String,
    args: Vec<Value>,
}

pub(crate) struct WebviewEvents {
    handle: AppHandle,
}

impl WebviewEvents {
    pub(crate) fn new(handle: AppHandle) -> Self {
        Self { handle }
    }
}

impl EventSink for WebviewEvents {
    fn emit(&self, name: &str, args: Vec<Value>) {
        emit(&self.handle, name, args);
    }
}

/// 发给全部窗口 (主窗口与弹出窗口) 的界面, 由绑定脚本按名字分发。
pub(crate) fn emit(handle: &AppHandle, name: &str, args: Vec<Value>) {
    let payload = EventPayload {
        name: name.to_owned(),
        args,
    };
    if let Err(err) = handle.emit(EVENT, payload) {
        tracing::warn!(%err, name, "emit event to webview");
    }
}

/// 调内核的方法。失败时返回 `<码> <英文>` 文本, 与 Wails 绑定 reject 的内容相同。
///
/// 少数 Go 版 `App` 方法其实是窗口操作, 由壳自己处理: 关闭窗口、打开弹出窗口、把附件拖出窗口与主页面看门狗的报到。
#[tauri::command]
pub(crate) async fn czl_call(
    core: State<'_, Arc<App>>,
    shell: State<'_, Shell>,
    window: WebviewWindow,
    method: String,
    args: Vec<Value>,
) -> Result<Value, String> {
    match method.as_str() {
        // 界面自绘的关闭按钮: 与点系统标题栏的关闭按钮相同 (缩到托盘还是退出见 window.rs)。
        // 弹出窗口里是页面自己要关 (写信窗口已存好草稿), 直接关掉, 不再问页面。
        "CloseWindow" => {
            let closed = if window::is_popout(window.label()) {
                window::close_popout(&window)
            } else {
                window.close()
            };
            closed.map_err(|err| {
                tracing::warn!(%err, "close window");
                "2996 window action failed".to_owned()
            })?;
            return Ok(Value::Null);
        }
        // 在新窗口中打开邮件、把写信挪到新窗口。
        "OpenWindow" => {
            let request = window::PopoutRequest::from_args(args)
                .ok_or_else(|| "2993 invalid window request".to_owned())?;
            window::open_popout(window.app_handle(), &request).map_err(|err| {
                tracing::warn!(%err, "open popout window");
                "2996 window action failed".to_owned()
            })?;
            return Ok(Value::Null);
        }
        // 把附件拖到文件夹 / 桌面: 内核先落地并给出路径, 壳再开始系统的拖动。
        // 第 4 个参数: 界面此刻是否还按着鼠标 (从列表拖出时先取了邮件详情, 期间可能已经松开)。
        "DragAttachment" => {
            let held = args.get(3).and_then(Value::as_bool).unwrap_or(true);
            let hold = crate::drag_out::Hold::start(held);
            let path = core
                .call(&method, args)
                .await
                .map_err(|err| err.to_string())?;
            let Some(path) = path.as_str().filter(|p| !p.is_empty()) else {
                return Err(crate::drag_out::FAILED.to_owned());
            };
            let outcome = crate::drag_out::drag_file(&window, path.into(), hold).await?;
            return Ok(Value::from(outcome.as_str()));
        }
        // 把已经开着的弹出窗口置前 (按窗口标签): 返回是否找到了这个窗口。
        "FocusWindow" => {
            let label = args
                .first()
                .and_then(Value::as_str)
                .ok_or_else(|| "2993 invalid window request".to_owned())?;
            return Ok(Value::Bool(window::focus_popout(
                window.app_handle(),
                label,
            )));
        }
        // 报到照样交给内核记日志 (带导航类型与地址)。看门狗只看主页面, 弹出窗口不报到。
        "ReportPageLoad" if window.label() == window::LABEL => shell.watchdog().report(),
        _ => {}
    }
    core.call(&method, args)
        .await
        .map_err(|err| err.to_string())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum WindowAction {
    Minimise,
    ToggleMaximise,
    IsMaximised,
    /// macOS 全屏时红绿灯消失, 界面据此取消左上角的让位。
    IsFullscreen,
    /// 在 `--wails-draggable: drag` 的区域按住鼠标拖动 (boot.js 判断)。
    StartDrag,
}

/// Wails 运行时里界面用到的窗口操作。
#[tauri::command]
pub(crate) fn czl_window(window: WebviewWindow, action: WindowAction) -> Result<bool, String> {
    let result = match action {
        WindowAction::Minimise => window.minimize().map(|()| false),
        WindowAction::ToggleMaximise => window.is_maximized().and_then(|maximized| {
            if maximized {
                window.unmaximize()
            } else {
                window.maximize()
            }
            .map(|()| !maximized)
        }),
        WindowAction::IsMaximised => window.is_maximized(),
        WindowAction::IsFullscreen => window.is_fullscreen(),
        WindowAction::StartDrag => window.start_dragging().map(|()| false),
    };
    result.map_err(|err| {
        tracing::warn!(%err, "window action");
        "2996 window action failed".to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::BOOT_SCRIPT;

    /// WebView2 把初始化脚本也注入子框架: 绑定脚本必须在邮件正文的 iframe 里直接退出,
    /// 否则正文里有 window.go, 还会以 null 源向壳订阅事件 (界面冒烟测试实测)。
    #[test]
    fn boot_script_skips_subframes() {
        let guard = "if (tauri && window.top !== window.self) {";
        let guard_at = BOOT_SCRIPT.find(guard).unwrap_or(usize::MAX);
        let install_at = BOOT_SCRIPT.find("window.go = {").unwrap_or(0);
        // 子框架的分支在装绑定之前, 并且直接返回。
        assert!(guard_at < install_at);
        let branch = BOOT_SCRIPT.get(guard_at..install_at).unwrap_or_default();
        let end = branch.find("\n  }\n").unwrap_or(0);
        assert!(
            branch.get(..end).unwrap_or_default().contains("return;"),
            "{branch}"
        );
    }
}

/// 用系统浏览器打开链接。只放行 http / https / mailto: 界面里的地址可能来自邮件正文。
#[tauri::command]
pub(crate) fn czl_open_url(url: String) -> Result<(), String> {
    let allowed = ["http://", "https://", "mailto:"].iter().any(|scheme| {
        url.get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
    });
    if !allowed {
        return Err("2995 refused to open this link".to_owned());
    }
    open::that_detached(&url).map_err(|err| {
        tracing::warn!(%err, "open link");
        "2994 open link failed".to_owned()
    })
}
