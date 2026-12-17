//! 记住主窗口的位置、大小与是否最大化, 下次启动时还原 (Go 版 `window_state.go`)。
//!
//! 数据与写盘在内核 ([`czlmail_core::window_state`]), 这里只读写窗口: Windows 上经 GetWindowPlacement /
//! SetWindowPlacement (见 `czlmail-platform-ffi`), 其它平台只还原大小。文件格式与 Go 版相同, 升级后沿用 `window.json`。

use std::{path::Path, sync::Arc};

use czlmail_core::window_state::{
    self as core, RuntimeWindow, WINDOW_CHECK_INTERVAL, WINDOW_STATE_FILE, WindowObservation,
    WindowState,
};
use tauri::{AppHandle, LogicalSize, Manager, Runtime, WebviewWindow};

use crate::window::LABEL;

/// 启动时的大小与是否最大化 (逻辑像素)。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StartOptions {
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) maximized: bool,
}

pub(crate) struct WindowMemory {
    /// 没有数据目录时 (取不到 `%APPDATA%`) 为空: 不记也不还原。
    inner: Option<core::WindowMemory>,
    /// 启动时读到的状态。
    state: WindowState,
}

/// 逻辑像素在窗口参数里是浮点, 文件里是整数; 窗口大小远在 i64 / f64 的精确范围内。
fn to_px(v: f64) -> i64 {
    v.round() as i64
}

impl WindowMemory {
    /// 读取上次保存的状态。文件不存在或损坏时为默认值, 窗口按默认大小居中。
    pub(crate) fn load(data_dir: Option<&Path>) -> Self {
        Self::load_file(data_dir, WINDOW_STATE_FILE)
    }

    /// 同 [`WindowMemory::load`], 存在数据目录下的另一个文件里 (弹出窗口各自的位置, 见 window.rs)。
    pub(crate) fn load_file(data_dir: Option<&Path>, file: &str) -> Self {
        let inner = data_dir.map(|dir| core::WindowMemory::at(dir.join(file)));
        let state = inner
            .as_ref()
            .map(core::WindowMemory::load)
            .unwrap_or_default();
        Self { inner, state }
    }

    /// 把保存的大小与最大化状态填进启动参数。位置要等窗口创建后再设 ([`WindowMemory::restore`])。
    pub(crate) fn start_options(&self, defaults: StartOptions, min: (f64, f64)) -> StartOptions {
        let mut o = core::StartOptions {
            width: to_px(defaults.width),
            height: to_px(defaults.height),
            min_width: to_px(min.0),
            min_height: to_px(min.1),
            maximized: defaults.maximized,
        };
        self.state.apply_start_options(&mut o);
        StartOptions {
            width: o.width as f64,
            height: o.height as f64,
            maximized: o.maximized,
        }
    }

    /// 窗口创建后 (还没显示) 把它挪回上次的位置。Windows 上上次的位置已不在任何显示器上时留在原处。
    pub(crate) fn restore<R: Runtime>(&self, window: &WebviewWindow<R>) {
        #[cfg(windows)]
        if let (Some(n), Some(hwnd)) = (
            self.state.normal.filter(|n| !n.is_empty()),
            window_handle(window),
        ) {
            czlmail_platform_ffi::window::place_window(
                hwnd,
                czlmail_platform_ffi::window::Rect {
                    left: n.left,
                    top: n.top,
                    right: n.right,
                    bottom: n.bottom,
                },
            );
            return;
        }
        if self.state.width > 0 && self.state.height > 0 {
            let _ = window.set_size(LogicalSize::new(
                self.state.width as f64,
                self.state.height as f64,
            ));
        }
    }

    /// 记着上次的位置 (只有 Windows 记位置, 其它平台只记大小)。
    pub(crate) fn has_position(&self) -> bool {
        cfg!(windows) && self.state.normal.is_some_and(|n| !n.is_empty())
    }

    /// 页面第一次加载完时调用 (开机自启时窗口留在托盘, 等唤出时 [`WindowMemory::mark_seen`])。
    pub(crate) fn dom_ready(&self, start_hidden: bool) {
        if let Some(m) = &self.inner {
            m.dom_ready(start_hidden);
        }
    }

    /// 窗口从托盘唤出时调用。
    pub(crate) fn mark_seen(&self) {
        if let Some(m) = &self.inner {
            m.mark_seen();
        }
    }

    /// 定时比对, 直到主窗口不在了。
    pub(crate) fn track<R: Runtime>(self: &Arc<Self>, handle: AppHandle<R>) {
        let this = Arc::clone(self);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(WINDOW_CHECK_INTERVAL);
                let Some(window) = handle.get_webview_window(LABEL) else {
                    return;
                };
                this.save(&window, false);
            }
        });
    }

    /// 读取窗口当前状态交给内核, 与上次保存的不同才写盘。`final_save` 是退出前的最后一次:
    /// 只用系统接口读到的状态 (窗口框架这时可能已在收尾)。
    pub(crate) fn save<R: Runtime>(&self, window: &WebviewWindow<R>, final_save: bool) {
        let Some(m) = &self.inner else {
            return;
        };
        let runtime = if final_save {
            None
        } else {
            runtime_window(window)
        };
        m.save(
            WindowObservation {
                placement: placement(window),
                runtime,
            },
            final_save,
        );
    }
}

fn runtime_window<R: Runtime>(window: &WebviewWindow<R>) -> Option<RuntimeWindow> {
    let maximized = window.is_maximized().ok()?;
    // 最大化、最小化时窗口大小不是「向下还原」后的大小。
    let minimized = window.is_minimized().unwrap_or(true);
    let normal_size = if !maximized && !minimized {
        let scale = window.scale_factor().ok()?;
        let logical = window.inner_size().ok()?.to_logical::<f64>(scale);
        Some((to_px(logical.width), to_px(logical.height)))
    } else {
        None
    };
    Some(RuntimeWindow {
        maximized,
        normal_size,
    })
}

#[cfg(windows)]
fn window_handle<R: Runtime>(window: &WebviewWindow<R>) -> Option<isize> {
    window.hwnd().ok().map(|h| h.0 as isize)
}

#[cfg(windows)]
fn placement<R: Runtime>(window: &WebviewWindow<R>) -> Option<core::WindowPlacement> {
    let p = czlmail_platform_ffi::window::main_window_placement(window_handle(window)?)?;
    Some(core::WindowPlacement {
        normal: core::WindowRect {
            left: p.normal.left,
            top: p.normal.top,
            right: p.normal.right,
            bottom: p.normal.bottom,
        },
        maximized: p.maximized,
        visible: p.visible,
    })
}

#[cfg(not(windows))]
fn placement<R: Runtime>(_: &WebviewWindow<R>) -> Option<core::WindowPlacement> {
    None
}

/// 把窗口切到前台。Windows 上用 AttachThreadInput (Go 的 `RaiseToForeground`), 不用「置顶再取消」:
/// 取消那一步没落地时窗口会一直压在别的程序上面。其它平台交给窗口框架。
pub(crate) fn raise<R: Runtime>(window: &WebviewWindow<R>) {
    #[cfg(windows)]
    if let Some(hwnd) = window_handle(window) {
        czlmail_platform_ffi::window::raise_to_foreground(hwnd);
        return;
    }
    let _ = window.set_focus();
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEFAULTS: StartOptions = StartOptions {
        width: 1400.0,
        height: 900.0,
        maximized: false,
    };
    const MIN: (f64, f64) = (960.0, 600.0);

    /// 读得懂 Go 版写下的文件, 启动参数按它来; 文件缺失或损坏时用默认值。
    #[test]
    fn start_options_follow_saved_state() {
        let dir = tempfile::tempdir().unwrap();
        let load = || WindowMemory::load(Some(dir.path())).start_options(DEFAULTS, MIN);
        assert_eq!(load(), DEFAULTS);
        std::fs::write(
            dir.path().join(WINDOW_STATE_FILE),
            br#"{"width":1446,"height":975,"maximized":true,"normal":{"left":502,"top":234,"right":1948,"bottom":1209}}"#,
        )
        .unwrap();
        assert_eq!(
            load(),
            StartOptions {
                width: 1446.0,
                height: 975.0,
                maximized: true
            }
        );
        std::fs::write(dir.path().join(WINDOW_STATE_FILE), b"{not json").unwrap();
        assert_eq!(load(), DEFAULTS);
        assert_eq!(
            WindowMemory::load(None).start_options(DEFAULTS, MIN),
            DEFAULTS
        );
    }
}
