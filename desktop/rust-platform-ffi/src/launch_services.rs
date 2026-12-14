//! macOS LaunchServices: 登记本程序的协议与文件类型, 查询与设置默认邮件 / 日历应用。
//!
//! 这组函数在新系统上标记为弃用, 但仍然有效, 且不需要 UniformTypeIdentifiers (macOS 11+) 与签名;
//! NSWorkspace 的替代接口要 macOS 12 并会弹系统确认框。
//!
//! **本文件只在 macOS 上编译**, 在 Windows 上写成, 由 Mac 上的构建验证。

use core_foundation::base::TCFType;
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::{CFURL, CFURLRef};
use core_foundation_sys::bundle::{
    CFBundleCopyBundleURL, CFBundleGetIdentifier, CFBundleGetMainBundle,
};

type OSStatus = i32;
type Boolean = u8;
type LSRolesMask = u32;

const K_LS_ROLES_ALL: LSRolesMask = 0xFFFF_FFFF;
/// .ics 的 UTI。
const ICS_CONTENT_TYPE: &str = "com.apple.ical.ics";

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSRegisterURL(in_url: CFURLRef, in_update: Boolean) -> OSStatus;
    fn LSCopyDefaultHandlerForURLScheme(in_url_scheme: CFStringRef) -> CFStringRef;
    fn LSCopyDefaultRoleHandlerForContentType(
        in_content_type: CFStringRef,
        in_role: LSRolesMask,
    ) -> CFStringRef;
    fn LSSetDefaultHandlerForURLScheme(
        in_url_scheme: CFStringRef,
        in_handler_bundle_id: CFStringRef,
    ) -> OSStatus;
    fn LSSetDefaultRoleHandlerForContentType(
        in_content_type: CFStringRef,
        in_role: LSRolesMask,
        in_handler_bundle_id: CFStringRef,
    ) -> OSStatus;
}

/// 本程序的 bundle id; 不是从 .app 包运行 (开发时直接跑可执行文件) 时为 None。
pub fn main_bundle_id() -> Option<String> {
    // SAFETY: 无参数; 返回值按 Get 规则由系统持有, 可能为空。
    let bundle = unsafe { CFBundleGetMainBundle() };
    if bundle.is_null() {
        return None;
    }
    // SAFETY: `bundle` 非空且由系统持有; 返回值按 Get 规则, 可能为空。
    let id = unsafe { CFBundleGetIdentifier(bundle) };
    if id.is_null() {
        return None;
    }
    // SAFETY: `id` 是非空的 CFStringRef; Get 规则下 wrap_under_get_rule 会另外 retain 一次, 释放时配对。
    Some(unsafe { CFString::wrap_under_get_rule(id) }.to_string())
}

/// 让 LaunchServices 重新读取本程序的 Info.plist (协议与 .ics 声明)。失败时给出 OSStatus,
/// 找不到 .app 包时为 -1。
pub fn register_main_bundle() -> Result<(), i32> {
    // SAFETY: 同 [`main_bundle_id`]。
    let bundle = unsafe { CFBundleGetMainBundle() };
    if bundle.is_null() {
        return Err(-1);
    }
    // SAFETY: `bundle` 非空; 返回值按 Create 规则归我们所有, 可能为空。
    let url = unsafe { CFBundleCopyBundleURL(bundle) };
    if url.is_null() {
        return Err(-1);
    }
    // SAFETY: `url` 非空且按 Create 规则归我们所有, 交给 CFURL 在离开作用域时释放。
    let url = unsafe { CFURL::wrap_under_create_rule(url) };
    // SAFETY: `url` 在调用期间存活; inUpdate 为真表示重新读取已登记的包。
    let status = unsafe { LSRegisterURL(url.as_concrete_TypeRef(), 1) };
    if status == 0 { Ok(()) } else { Err(status) }
}

/// 当前默认的 mailto 处理程序 (`calendar` 为 false) 或 .ics 处理程序是不是 `bundle_id`。
pub fn is_default_handler(calendar: bool, bundle_id: &str) -> bool {
    let handler = if calendar {
        let content_type = CFString::from_static_string(ICS_CONTENT_TYPE);
        // SAFETY: `content_type` 在调用期间存活; 返回值按 Copy 规则归我们所有, 可能为空。
        unsafe {
            LSCopyDefaultRoleHandlerForContentType(
                content_type.as_concrete_TypeRef(),
                K_LS_ROLES_ALL,
            )
        }
    } else {
        let scheme = CFString::from_static_string("mailto");
        // SAFETY: 同上。
        unsafe { LSCopyDefaultHandlerForURLScheme(scheme.as_concrete_TypeRef()) }
    };
    if handler.is_null() {
        return false;
    }
    // SAFETY: `handler` 非空且按 Copy 规则归我们所有, 交给 CFString 释放。
    let handler = unsafe { CFString::wrap_under_create_rule(handler) }.to_string();
    // Go 版用 NSString caseInsensitiveCompare。
    handler.to_lowercase() == bundle_id.to_lowercase()
}

/// 把 `bundle_id` 设为 mailto、webcal 与 .ics 的默认处理程序。按顺序设置, 第一个失败的 OSStatus 作为错误。
pub fn set_default_handlers(bundle_id: &str) -> Result<(), i32> {
    let bid = CFString::new(bundle_id);
    for scheme in ["mailto", "webcal"] {
        let scheme = CFString::from_static_string(scheme);
        // SAFETY: 两个 CFString 在调用期间存活; 函数不接管它们的所有权。
        let status = unsafe {
            LSSetDefaultHandlerForURLScheme(scheme.as_concrete_TypeRef(), bid.as_concrete_TypeRef())
        };
        if status != 0 {
            return Err(status);
        }
    }
    let content_type = CFString::from_static_string(ICS_CONTENT_TYPE);
    // SAFETY: 同上。
    let status = unsafe {
        LSSetDefaultRoleHandlerForContentType(
            content_type.as_concrete_TypeRef(),
            K_LS_ROLES_ALL,
            bid.as_concrete_TypeRef(),
        )
    };
    if status == 0 { Ok(()) } else { Err(status) }
}
