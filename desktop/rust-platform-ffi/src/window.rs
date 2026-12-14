//! 主窗口的位置记忆与抢前台 (Windows), 对应 Go 版 `internal/platform/placement_windows.go` 与 `window_windows.go`。
//!
//! 用 GetWindowPlacement / SetWindowPlacement 而不是窗口框架的取位置 / 设位置: 后两者在 Windows 上坐标系不一致
//! (读的是屏幕坐标, 写的是相对当前显示器工作区), 多显示器时还原会落到别的屏幕上; 而且窗口最大化时它们拿到的是
//! 最大化后的尺寸, 还原后再点「向下还原」窗口就没有原来的大小可回了。WINDOWPLACEMENT 里的 rcNormalPosition
//! 正是「向下还原」时的位置与大小, 最大化、最小化时也保持不变。
//!
//! 窗口句柄由调用方 (壳) 从窗口框架取得, 以整数传入; 句柄无效时系统调用失败, 这里按读不到 / 没做处理。

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromRect};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowPlacement, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, IsZoomed, SPI_GETWORKAREA, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWMINIMIZED,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetForegroundWindow, SetWindowPlacement, ShowWindow,
    SystemParametersInfoW, WINDOWPLACEMENT, WINDOWPLACEMENT_FLAGS, WPF_RESTORETOMAXIMIZED,
};

/// 标题栏至少这么高的一条要落在某个显示器上, 窗口才算还能被抓回来。
const TITLE_STRIP: i32 = 32;

/// 窗口外框 (工作区坐标, 物理像素)。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    fn empty(&self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    fn from_win(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }

    fn to_win(self) -> RECT {
        RECT {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }
}

/// 主窗口此刻的状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Placement {
    /// 「向下还原」时的位置与大小。
    pub normal: Rect,
    /// 窗口最大化 (藏在托盘或最小化时指唤出 / 还原后是否最大化)。
    pub maximized: bool,
    pub visible: bool,
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

fn placement_of(h: HWND) -> Option<WINDOWPLACEMENT> {
    let mut wp = WINDOWPLACEMENT {
        length: u32::try_from(size_of::<WINDOWPLACEMENT>()).unwrap_or(0),
        ..WINDOWPLACEMENT::default()
    };
    // SAFETY: `wp` 是本函数栈上的有效结构, length 已按要求填好; 句柄无效时调用只是失败。
    unsafe { GetWindowPlacement(h, &mut wp) }.ok()?;
    Some(wp)
}

/// 主窗口「向下还原」时的位置与大小、是否最大化、是否可见。窗口藏在托盘或最小化时也照样有效。
pub fn main_window_placement(raw: isize) -> Option<Placement> {
    let h = hwnd(raw);
    let wp = placement_of(h)?;
    let normal = Rect::from_win(wp.rcNormalPosition);
    if normal.empty() {
        return None;
    }
    // IsZoomed 看的是 WS_MAXIMIZE 样式, 窗口隐藏 (缩到托盘) 后依旧准确;
    // 最大化后再最小化的窗口要看 WPF_RESTORETOMAXIMIZED。
    // SAFETY: 只读窗口状态的调用, 句柄无效时返回 false。
    let zoomed = unsafe { IsZoomed(h) }.as_bool();
    // SAFETY: 同上。
    let visible = unsafe { IsWindowVisible(h) }.as_bool();
    let restore_max = u32::try_from(SW_SHOWMINIMIZED.0).is_ok_and(|v| v == wp.showCmd)
        && wp.flags.contains(WPF_RESTORETOMAXIMIZED);
    Some(Placement {
        normal,
        maximized: zoomed || restore_max,
        visible,
    })
}

/// 把主窗口「向下还原」时的位置与大小设为 `r`, 不改变窗口当前是否可见。
/// `r` 已不在任何显示器上 (拔了外接屏、改了分辨率) 时什么也不做, 窗口留在原处, 返回 false。
pub fn place_window(raw: isize, r: Rect) -> bool {
    if r.empty() || !on_some_monitor(r) {
        return false;
    }
    let h = hwnd(raw);
    let Some(mut wp) = placement_of(h) else {
        return false;
    };
    // 隐藏窗口的 GetWindowPlacement 照样报 SW_SHOWNORMAL, 原样写回会把窗口显示出来;
    // 启动时窗口还没显示 (等页面加载完才显示), 必须保持隐藏。
    // SAFETY: 只读窗口状态的调用。
    if !unsafe { IsWindowVisible(h) }.as_bool() {
        wp.showCmd = u32::try_from(SW_HIDE.0).unwrap_or(0);
    }
    wp.flags = WINDOWPLACEMENT_FLAGS(0);
    wp.rcNormalPosition = r.to_win();
    // SAFETY: `wp` 是由 GetWindowPlacement 填好、只改了几个字段的有效结构。
    unsafe { SetWindowPlacement(h, &wp) }.is_ok()
}

/// 判断 `r` (工作区坐标) 的标题栏是否落在某个显示器上。工作区坐标以主显示器的工作区左上角为原点,
/// MonitorFromRect 收的是屏幕坐标: 任务栏在主屏顶部或左侧时两者差一个任务栏的宽度, 要先换算。
fn on_some_monitor(r: Rect) -> bool {
    let mut work = RECT::default();
    // SAFETY: SPI_GETWORKAREA 把一个 RECT 写进 pvparam, 这里给的是本函数栈上的 RECT。
    let got = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&raw mut work).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if got.is_err() {
        work = RECT::default();
    }
    let top = r.top.saturating_add(work.top);
    let strip = RECT {
        left: r.left.saturating_add(work.left),
        top,
        right: r.right.saturating_add(work.left),
        bottom: r
            .bottom
            .saturating_add(work.top)
            .min(top.saturating_add(TITLE_STRIP)),
    };
    // SAFETY: `strip` 是本函数栈上的有效 RECT。
    let monitor = unsafe { MonitorFromRect(&strip, MONITOR_DEFAULTTONULL) };
    !monitor.is_invalid()
}

/// 显示窗口并把它切到前台, 不改变窗口的 Z 序属性 (不会「永远盖在别的程序上面」)。
///
/// Windows 不让后台进程随便抢前台: 光调 SetForegroundWindow 往往只闪一下任务栏。常见的偷懒写法是把窗口设成
/// TOPMOST 再取消 —— 只要「取消」那一步没落地, 窗口就会一直压在所有程序上面。这里全程不碰 WS_EX_TOPMOST,
/// 改用 AttachThreadInput: 把当前线程挂到前台窗口所属线程的输入队列上, 前台权限检查便会通过。
/// AttachThreadInput 作用于调用线程, 整段在同一个系统线程上完成。
pub fn raise_to_foreground(raw: isize) {
    let h = hwnd(raw);
    // 同步显示一次: 对隐藏窗口 SetForegroundWindow 不生效。最小化时才还原, 最大化的窗口不变回普通大小。
    // SAFETY: 窗口状态调用, 句柄无效时只是失败。
    unsafe {
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        } else {
            let _ = ShowWindow(h, SW_SHOW);
        }
    }
    // SAFETY: 无参数的查询。
    let fg = unsafe { GetForegroundWindow() };
    if fg == h {
        return;
    }
    // SAFETY: 无参数的查询。
    let cur = unsafe { GetCurrentThreadId() };
    let fg_thread = if fg.is_invalid() {
        0
    } else {
        // SAFETY: 不取进程号 (传 None), 句柄无效时返回 0。
        unsafe { GetWindowThreadProcessId(fg, None) }
    };
    let attached = fg_thread != 0 && fg_thread != cur && {
        // SAFETY: 两个都是有效线程号; 下面同一线程上再解除。
        unsafe { AttachThreadInput(cur, fg_thread, true) }.as_bool()
    };
    // SAFETY: 窗口状态调用, 句柄无效时只是失败。
    unsafe {
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
    }
    if attached {
        // SAFETY: 解除上面在同一线程上建立的挂接。
        unsafe {
            let _ = AttachThreadInput(cur, fg_thread, false);
        }
    }
}
