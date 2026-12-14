//! 记住主窗口的位置、大小与是否最大化, 下次启动时还原 (Go 版 `window_state.go`)。
//!
//! 待替换: 数据结构与读写另在 `czlmail-core` 的 window_state 模块移植, 那边好了以后这里只留
//! 读写窗口的部分。文件格式与 Go 版相同, 升级后沿用原来的 `window.json`。
//!
//! 存在数据目录的 window.json 而不是 config.json: 这是这台机器、这块屏幕的事,
//! 与账号无关, 「退出登录」也不该把它清掉。
//!
//! 每隔几秒比对一次、有变化才写盘, 而不是只在退出时保存: 关机、注销时
//! 托盘里的程序是被系统直接结束的, 走不到退出流程。

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, LogicalSize, Manager, PhysicalPosition, Runtime, WebviewWindow};

use crate::window::LABEL;

const FILE_NAME: &str = "window.json";

/// 比对窗口位置的间隔。读一次位置只是几个系统调用, 没变化不写盘。
const CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// 「向下还原」时的外框 (物理像素)。字段同 Go 版 `platform.WindowRect`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WindowRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl WindowRect {
    fn empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WindowState {
    /// 窗口未最大化时的大小 (逻辑像素)。
    #[serde(default, skip_serializing_if = "is_zero")]
    width: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    height: u32,
    /// 为 true 时下次启动直接最大化。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    maximized: bool,
    /// 「向下还原」时的外框, 含位置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    normal: Option<WindowRect>,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// 启动时的大小与是否最大化。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StartOptions {
    pub(crate) width: f64,
    pub(crate) height: f64,
    pub(crate) maximized: bool,
}

impl WindowState {
    /// 把保存的大小与最大化状态填进启动参数。位置要等窗口创建后再设 ([`WindowMemory::restore`])。
    pub(crate) fn start_options(&self, defaults: StartOptions, min: (f64, f64)) -> StartOptions {
        let mut out = defaults;
        // 太小的值 (旧版本、手改的文件) 交给最小尺寸兜底之前先丢掉, 免得窗口一启动就缩成一团。
        let (width, height) = (f64::from(self.width), f64::from(self.height));
        if width >= min.0 && height >= min.1 {
            out.width = width;
            out.height = height;
        }
        if self.maximized {
            out.maximized = true;
        }
        out
    }
}

pub(crate) struct WindowMemory {
    path: Option<PathBuf>,
    state: Mutex<WindowState>,
    /// 窗口本次运行中已经显示过。显示之前 (等页面加载完才显示, 开机自启时一直藏在托盘里)
    /// 窗口还没按上次的状态最大化, 这时读到的「未最大化」不能覆盖保存的状态。
    seen: AtomicBool,
}

impl WindowMemory {
    /// 读取上次保存的状态。文件不存在或损坏时为默认值, 窗口按默认大小居中。
    pub(crate) fn load(data_dir: Option<&Path>) -> Self {
        let path = data_dir.map(|dir| dir.join(FILE_NAME));
        let state = path
            .as_deref()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|data| {
                serde_json::from_slice(&data)
                    .inspect_err(|err| tracing::warn!(%err, "parse window state"))
                    .ok()
            })
            .unwrap_or_default();
        Self {
            path,
            state: Mutex::new(state),
            seen: AtomicBool::new(false),
        }
    }

    pub(crate) fn state(&self) -> WindowState {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_default()
    }

    /// 窗口创建后 (还没显示) 把它挪回上次的位置, 然后开始跟踪变化。
    pub(crate) fn restore<R: Runtime>(&self, window: &WebviewWindow<R>) {
        let state = self.state();
        let Some(normal) = state.normal.filter(|rect| !rect.empty()) else {
            return;
        };
        if !on_some_monitor(window, normal) {
            return;
        }
        // 上次的位置在另一块缩放比例不同的屏幕上时, 第一次挪过去会触发 DPI 变化,
        // 系统按新比例改掉窗口大小; 挪过去之后再按逻辑大小设一次。
        let _ = window.set_position(PhysicalPosition::new(normal.left, normal.top));
        if state.width > 0 && state.height > 0 {
            let _ = window.set_size(LogicalSize::new(state.width, state.height));
        }
    }

    /// 窗口第一次显示或从托盘唤出时调用。
    pub(crate) fn mark_seen(&self) {
        self.seen.store(true, Ordering::SeqCst);
    }

    /// 定时比对, 直到主窗口不在了。
    pub(crate) fn track<R: Runtime>(self: &Arc<Self>, handle: AppHandle<R>) {
        let this = Arc::clone(self);
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(CHECK_INTERVAL);
                let Some(window) = handle.get_webview_window(LABEL) else {
                    return;
                };
                this.save(&window);
            }
        });
    }

    /// 读取窗口当前状态, 与上次保存的不同才写盘。
    pub(crate) fn save<R: Runtime>(&self, window: &WebviewWindow<R>) {
        if window.is_visible().unwrap_or(false) {
            self.mark_seen();
        }
        if !self.seen.load(Ordering::SeqCst) {
            return;
        }
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        let mut next = state.clone();
        next.maximized = window.is_maximized().unwrap_or(next.maximized);
        // 最大化、最小化时窗口大小不是「向下还原」后的大小, 只在普通状态下更新。
        let minimized = window.is_minimized().unwrap_or(true);
        if !next.maximized
            && !minimized
            && let (Ok(scale), Ok(inner), Ok(position), Ok(outer)) = (
                window.scale_factor(),
                window.inner_size(),
                window.outer_position(),
                window.outer_size(),
            )
        {
            let logical = inner.to_logical::<f64>(scale);
            next.width = logical.width.round() as u32;
            next.height = logical.height.round() as u32;
            next.normal = Some(WindowRect {
                left: position.x,
                top: position.y,
                right: position.x.saturating_add_unsigned(outer.width),
                bottom: position.y.saturating_add_unsigned(outer.height),
            });
        }
        if next == *state {
            return;
        }
        let Some(path) = self.path.as_deref() else {
            return;
        };
        if let Err(err) = write_atomic(path, &next) {
            tracing::warn!(%err, "save window state");
            return;
        }
        *state = next;
    }
}

/// 窗口顶部一条 (标题栏所在) 落在某块显示器上才挪过去: 显示器拔掉后不把窗口放到看不见的地方。
fn on_some_monitor<R: Runtime>(window: &WebviewWindow<R>, rect: WindowRect) -> bool {
    let Ok(monitors) = window.available_monitors() else {
        return false;
    };
    let strip_bottom = rect.top.saturating_add(40).min(rect.bottom);
    monitors.iter().any(|monitor| {
        let pos = monitor.position();
        let size = monitor.size();
        let right = pos.x.saturating_add_unsigned(size.width);
        let bottom = pos.y.saturating_add_unsigned(size.height);
        rect.left < right && rect.right > pos.x && rect.top < bottom && strip_bottom > pos.y
    })
}

fn write_atomic(path: &Path, state: &WindowState) -> std::io::Result<()> {
    let data = serde_json::to_vec(state).map_err(std::io::Error::other)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path)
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

    /// 对应 Go 的 TestWindowStateStartOptions。
    #[test]
    fn window_state_start_options() {
        assert_eq!(
            WindowState::default().start_options(DEFAULTS, MIN),
            DEFAULTS
        );

        let saved = WindowState {
            width: 1600,
            height: 1000,
            maximized: true,
            normal: None,
        };
        assert_eq!(
            saved.start_options(DEFAULTS, MIN),
            StartOptions {
                width: 1600.0,
                height: 1000.0,
                maximized: true
            }
        );

        // 小于最小尺寸的值 (手改、旧文件) 不用, 保留默认大小。
        let small = WindowState {
            width: 200,
            height: 100,
            ..WindowState::default()
        };
        assert_eq!(small.start_options(DEFAULTS, MIN), DEFAULTS);
    }

    /// 对应 Go 的 TestWindowStateEqual。
    #[test]
    fn window_state_equal() {
        let rect = WindowRect {
            left: 1,
            top: 2,
            right: 3,
            bottom: 4,
        };
        let a = WindowState {
            width: 1400,
            height: 900,
            maximized: false,
            normal: Some(rect),
        };
        let mut b = a.clone();
        assert_eq!(a, b);
        b.normal = Some(WindowRect { right: 5, ..rect });
        assert_ne!(a, b);
        assert_ne!(
            a,
            WindowState {
                width: 1400,
                height: 900,
                ..WindowState::default()
            }
        );
    }

    /// 读得懂 Go 版写下的文件, 写出的格式也与它相同 (omitempty)。
    #[test]
    fn json_matches_go() {
        let go = r#"{"width":1446,"height":975,"normal":{"left":502,"top":234,"right":1948,"bottom":1209}}"#;
        let state: WindowState = serde_json::from_str(go).unwrap();
        assert_eq!(state.width, 1446);
        assert!(!state.maximized);
        assert_eq!(serde_json::to_string(&state).unwrap(), go);
        assert_eq!(
            serde_json::to_string(&WindowState::default()).unwrap(),
            "{}"
        );
    }

    #[test]
    fn load_missing_or_broken_file_is_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            WindowMemory::load(Some(dir.path())).state(),
            WindowState::default()
        );
        std::fs::write(dir.path().join(FILE_NAME), b"{not json").unwrap();
        assert_eq!(
            WindowMemory::load(Some(dir.path())).state(),
            WindowState::default()
        );
        assert_eq!(WindowMemory::load(None).state(), WindowState::default());
    }
}
