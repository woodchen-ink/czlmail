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
use tauri::{AppHandle, Emitter, State, WebviewWindow};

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
        let payload = EventPayload {
            name: name.to_owned(),
            args,
        };
        if let Err(err) = self.handle.emit(EVENT, payload) {
            tracing::warn!(%err, name, "emit event to webview");
        }
    }
}

/// 调内核的方法。失败时返回 `<码> <英文>` 文本, 与 Wails 绑定 reject 的内容相同。
#[tauri::command]
pub(crate) async fn czl_call(
    core: State<'_, Arc<App>>,
    method: String,
    args: Vec<Value>,
) -> Result<Value, String> {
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
    };
    result.map_err(|err| {
        tracing::warn!(%err, "window action");
        "2996 window action failed".to_owned()
    })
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
