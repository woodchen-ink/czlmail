//! 记住主窗口的位置、大小与是否最大化, 下次启动时还原。对应 Go 版 `window_state.go` 的数据部分;
//! 读窗口状态、设置窗口位置由壳做 (需要窗口句柄), 结果经 [`WindowObservation`] 交给这里。
//!
//! 存在数据目录的 window.json 而不是 config.json: 这是这台机器、这块屏幕的事,
//! 与账号无关, 「退出登录」也不该把它清掉。
//!
//! 每隔几秒比对一次、有变化才写盘, 而不是只在退出时保存: 关机、注销时
//! 托盘里的程序是被系统直接结束的, 走不到退出流程。

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const WINDOW_STATE_FILE: &str = "window.json";

/// 比对窗口位置的间隔。读一次位置只是一个系统调用, 没变化不写盘。
pub const WINDOW_CHECK_INTERVAL: Duration = Duration::from_secs(5);

/// 窗口外框, 单位为物理像素。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRect {
    #[serde(default)]
    pub left: i32,
    #[serde(default)]
    pub top: i32,
    #[serde(default)]
    pub right: i32,
    #[serde(default)]
    pub bottom: i32,
}

impl WindowRect {
    pub fn is_empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }
}

/// 主窗口此刻的状态 (Windows 上由壳经 GetWindowPlacement 读出)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowPlacement {
    /// 「向下还原」时的位置与大小 (工作区坐标, 物理像素), 最大化、最小化时也保持不变。
    pub normal: WindowRect,
    /// 窗口最大化 (藏在托盘或最小化时指唤出 / 还原后是否最大化)。
    pub maximized: bool,
    /// false 表示窗口还藏着: 启动时还没显示, 或缩在托盘里。
    pub visible: bool,
}

/// 保存在 window.json 里的窗口状态。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowState {
    /// 窗口未最大化时的大小 (逻辑像素)。
    #[serde(default, skip_serializing_if = "is_zero")]
    pub width: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub height: i64,
    /// 为 true 时下次启动直接最大化。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub maximized: bool,
    /// Windows 上「向下还原」时的外框, 含位置。其他平台没有, 只还原大小。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<WindowRect>,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

/// 创建窗口时的大小参数 (对应 Wails `options.App` 里用到的几项)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StartOptions {
    pub width: i64,
    pub height: i64,
    pub min_width: i64,
    pub min_height: i64,
    pub maximized: bool,
}

impl WindowState {
    /// 把保存的大小与最大化状态填进启动参数。位置要等窗口创建后再设。
    pub fn apply_start_options(&self, o: &mut StartOptions) {
        // 太小的值 (旧版本、手改的文件) 交给最小尺寸兜底之前先丢掉, 免得窗口一启动就缩成一团。
        if self.width >= o.min_width && self.height >= o.min_height {
            o.width = self.width;
            o.height = self.height;
        }
        if self.maximized {
            o.maximized = true;
        }
    }
}

/// 壳在一次比对时观察到的窗口状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowObservation {
    /// 系统接口读到的窗口状态 (目前只有 Windows), 读不到时为 None。
    pub placement: Option<WindowPlacement>,
    /// 窗口框架报告的状态; 退出前的最后一次保存不调窗口框架 (macOS 上那些调用要派发到主线程,
    /// 而退出回调本身就在主线程上), 这时为 None。
    pub runtime: Option<RuntimeWindow>,
}

/// 窗口框架 (Tauri) 报告的状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RuntimeWindow {
    pub maximized: bool,
    /// 窗口处于普通状态 (未最大化、未最小化) 时的大小 (逻辑像素), 否则为 None:
    /// 最大化、最小化时窗口大小不是「向下还原」后的大小。
    pub normal_size: Option<(i64, i64)>,
}

/// 主窗口的位置记忆。单实例锁保证每个进程一个主窗口。
#[derive(Debug)]
pub struct WindowMemory {
    path: PathBuf,
    state: Mutex<WindowState>,
    /// 窗口本次运行中已经显示过。显示之前 (等页面加载完才显示, 开机自启时一直藏在托盘里)
    /// 窗口还没按上次的状态最大化, 这时读到的「未最大化」不能覆盖保存的状态。
    /// 有系统接口时看窗口是否真的可见; 没有时以 `shown` (dom_ready / mark_seen 标记) 为准。
    seen: AtomicBool,
    shown: AtomicBool,
}

impl WindowMemory {
    /// 数据目录下的 window.json。
    pub fn app() -> crate::AppResult<Self> {
        Ok(Self::at(crate::paths::data_dir()?.join(WINDOW_STATE_FILE)))
    }

    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            state: Mutex::new(WindowState::default()),
            seen: AtomicBool::new(false),
            shown: AtomicBool::new(false),
        }
    }

    /// 读取上次保存的状态。文件不存在或损坏时返回零值, 窗口按默认大小居中。
    pub fn load(&self) -> WindowState {
        let Ok(data) = std::fs::read(&self.path) else {
            return WindowState::default();
        };
        match serde_json::from_slice::<WindowState>(&data) {
            Ok(state) => {
                if let Ok(mut current) = self.state.lock() {
                    *current = state.clone();
                }
                state
            }
            Err(err) => {
                tracing::warn!(%err, "parse window state");
                WindowState::default()
            }
        }
    }

    /// 页面第一次加载完时调用, 窗口随即显示; 开机自启时窗口留在托盘, 等 [`WindowMemory::mark_seen`]。
    pub fn dom_ready(&self, start_hidden: bool) {
        if !start_hidden {
            self.shown.store(true, Ordering::Relaxed);
        }
    }

    /// 窗口从托盘被唤出时调用。
    pub fn mark_seen(&self) {
        self.shown.store(true, Ordering::Relaxed);
    }

    /// 按观察到的窗口状态更新, 与上次保存的不同才写盘。返回是否写了盘。
    /// `final_save` 用于退出前的最后一次保存: 这时只用系统接口读到的状态。
    pub fn save(&self, obs: WindowObservation, final_save: bool) -> bool {
        let visible = match obs.placement {
            Some(p) => p.visible,
            None => self.shown.load(Ordering::Relaxed),
        };
        if visible {
            self.seen.store(true, Ordering::Relaxed);
        }
        if !self.seen.load(Ordering::Relaxed) {
            return false;
        }
        let Ok(mut state) = self.state.lock() else {
            return false;
        };

        let mut next = state.clone();
        if let Some(p) = obs.placement {
            next.normal = Some(p.normal);
            next.maximized = p.maximized;
        } else if final_save {
            return false;
        } else if let Some(rt) = obs.runtime {
            next.maximized = rt.maximized;
        } else {
            return false;
        }
        if !final_save && let Some((w, h)) = obs.runtime.and_then(|rt| rt.normal_size) {
            next.width = w;
            next.height = h;
        }
        if next == *state {
            return false;
        }
        if let Err(err) = write_file_atomic(&self.path, &next) {
            tracing::warn!(%err, "save window state");
            return false;
        }
        *state = next;
        true
    }
}

/// 先写临时文件再改名, 写到一半被结束时不留下半个文件。
fn write_file_atomic(path: &Path, value: &WindowState) -> std::io::Result<()> {
    let data = serde_json::to_vec(value)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&tmp)?.write_all(&data)?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_state_start_options() {
        let base = || StartOptions {
            width: 1400,
            height: 900,
            min_width: 960,
            min_height: 600,
            maximized: false,
        };

        let mut o = base();
        WindowState::default().apply_start_options(&mut o);
        assert_eq!(o, base(), "empty state changed defaults");

        let mut o = base();
        WindowState {
            width: 1600,
            height: 1000,
            maximized: true,
            normal: None,
        }
        .apply_start_options(&mut o);
        assert!(o.width == 1600 && o.height == 1000 && o.maximized, "{o:?}");

        // 小于最小尺寸的值 (手改、旧文件) 不用, 保留默认大小。
        let mut o = base();
        WindowState {
            width: 200,
            height: 100,
            ..Default::default()
        }
        .apply_start_options(&mut o);
        assert!(o.width == 1400 && o.height == 900, "{o:?}");
    }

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
            normal: Some(rect),
            ..Default::default()
        };
        let mut b = a.clone();
        assert_eq!(a, b);
        if let Some(n) = b.normal.as_mut() {
            n.right = 5;
        }
        assert_ne!(a, b, "different rect should not be equal");
        assert_ne!(
            a,
            WindowState {
                width: 1400,
                height: 900,
                ..Default::default()
            },
            "missing rect should not be equal"
        );
    }

    #[test]
    fn window_state_json_matches_go() {
        let state = WindowState {
            width: 1400,
            height: 900,
            maximized: true,
            normal: Some(WindowRect {
                left: -8,
                top: 0,
                right: 1392,
                bottom: 900,
            }),
        };
        assert_eq!(
            serde_json::to_string(&state).unwrap(),
            r#"{"width":1400,"height":900,"maximized":true,"normal":{"left":-8,"top":0,"right":1392,"bottom":900}}"#
        );
        assert_eq!(
            serde_json::to_string(&WindowState::default()).unwrap(),
            "{}"
        );
    }

    /// 窗口显示之前读到的状态不保存; 显示后有变化才写盘, 退出时只认系统接口。
    #[test]
    fn save_only_after_window_was_seen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(WINDOW_STATE_FILE);
        let memory = WindowMemory::at(&path);
        assert_eq!(memory.load(), WindowState::default());

        let normal = WindowRect {
            left: 10,
            top: 20,
            right: 1410,
            bottom: 920,
        };
        let hidden = WindowObservation {
            placement: Some(WindowPlacement {
                normal,
                maximized: false,
                visible: false,
            }),
            runtime: Some(RuntimeWindow {
                maximized: false,
                normal_size: Some((1400, 900)),
            }),
        };
        assert!(!memory.save(hidden, false));
        assert!(!path.exists());

        let mut visible = hidden;
        if let Some(p) = visible.placement.as_mut() {
            p.visible = true;
        }
        assert!(memory.save(visible, false));
        assert!(
            !memory.save(visible, false),
            "unchanged state rewrote the file"
        );
        let saved = WindowMemory::at(&path).load();
        assert_eq!(
            saved,
            WindowState {
                width: 1400,
                height: 900,
                maximized: false,
                normal: Some(normal),
            }
        );

        // 退出前的最后一次保存: 最大化了, 但大小不从窗口框架取。
        let final_obs = WindowObservation {
            placement: Some(WindowPlacement {
                normal,
                maximized: true,
                visible: false,
            }),
            runtime: None,
        };
        assert!(memory.save(final_obs, true));
        assert!(WindowMemory::at(&path).load().maximized);
    }

    /// 没有系统接口的平台以 dom_ready / mark_seen 为准; 退出时不保存。
    #[test]
    fn save_without_native_placement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(WINDOW_STATE_FILE);
        let memory = WindowMemory::at(&path);
        let obs = WindowObservation {
            placement: None,
            runtime: Some(RuntimeWindow {
                maximized: true,
                normal_size: None,
            }),
        };
        memory.dom_ready(true);
        assert!(!memory.save(obs, false));
        memory.mark_seen();
        assert!(memory.save(obs, false));
        assert!(!memory.save(WindowObservation::default(), true));
        assert_eq!(
            WindowMemory::at(&path).load(),
            WindowState {
                maximized: true,
                ..Default::default()
            }
        );
    }
}
