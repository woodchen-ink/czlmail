//! 把本地文件拖出应用 (Windows), 例如把邮件附件拖到资源管理器的文件夹或桌面上。
//!
//! 用资源管理器自己的数据对象 (文件的 IShellItem → IDataObject) 交给 SHDoDragDrop:
//! 目标拿到的与从资源管理器里拖出同一个文件完全相同 (CF_HDROP、外壳 ID 列表等),
//! 拖动时的图标也由系统按文件类型画好。只给「复制」: 拖走的是本地附件目录里的缓存副本,
//! 移走后再点附件就得重新下载。
//!
//! 必须在窗口所在的界面线程 (已初始化 OLE 的 STA) 上调用; 调用期间系统跑自己的消息循环,
//! 直到用户松开鼠标或按 Esc 才返回。

use std::path::Path;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_NONE, IDropSource, OleInitialize};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::Shell::{
    BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
use windows::core::HSTRING;

/// 拖出失败: 文件交不给外壳, 或系统拒绝开始拖动。
#[derive(Debug)]
pub struct DragError(windows::core::Error);

impl std::fmt::Display for DragError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "drag file: {}", self.0)
    }
}

impl std::error::Error for DragError {}

/// 主按键 (左手习惯交换了左右键时是物理右键) 此刻是否按着。
pub fn primary_button_down() -> bool {
    // SAFETY: 两个调用都只读系统状态, 没有指针参数。
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    let key = if swapped { VK_RBUTTON } else { VK_LBUTTON };
    // SAFETY: 同上; 返回值最高位表示按键此刻按下。
    let state = unsafe { GetAsyncKeyState(i32::from(key.0)) };
    state < 0
}

/// 从窗口 `hwnd` 开始拖动文件 `path`, 用户放下或取消后返回。返回 `None` 表示没有开始拖动,
/// 否则表示文件是否被放到了某处。
///
/// 准备文件 (下载附件) 期间用户可能已经松开了鼠标: 这时不再开始拖动,
/// 免得系统把文件「放」在光标当前所在的位置。这里只看得到此刻的按键; 松开后又为别的事按下的情形,
/// 由调用方在准备期间持续盯着 [`primary_button_down`]。
pub fn drag_file(hwnd: isize, path: &Path) -> Result<Option<bool>, DragError> {
    if !primary_button_down() {
        return Ok(None);
    }
    // SAFETY: 在调用方保证的界面线程上初始化 OLE; 已初始化时返回 S_FALSE, 不改变线程状态。
    // 不配对 OleUninitialize: 界面线程整个进程期间都要用 OLE (窗口框架的拖入也靠它)。
    unsafe { OleInitialize(None) }.map_err(DragError)?;
    let wide = HSTRING::from(path.as_os_str());
    // SAFETY: `wide` 在调用期间有效; 不传绑定上下文。
    let item: IShellItem =
        unsafe { SHCreateItemFromParsingName(&wide, None) }.map_err(DragError)?;
    // SAFETY: BHID_DataObject 是系统定义的常量 GUID, 指针在调用期间有效。
    let data: IDataObject =
        unsafe { item.BindToHandler(None, &BHID_DataObject) }.map_err(DragError)?;
    // SAFETY: 句柄由壳从窗口框架取得; 数据对象在调用期间由本函数持有; 不给拖动源时系统用默认的
    // (按开始拖动时按下的键判断放下与取消), 并按数据对象画拖动图标。
    let effect = unsafe {
        SHDoDragDrop(
            Some(HWND(hwnd as *mut core::ffi::c_void)),
            &data,
            None::<&IDropSource>,
            DROPEFFECT_COPY,
        )
    }
    .map_err(DragError)?;
    Ok(Some(effect != DROPEFFECT_NONE))
}
