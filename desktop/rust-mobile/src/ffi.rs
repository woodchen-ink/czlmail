//! C ABI (iOS 的 Swift 壳经 `include/czlmail.h` 调用)。函数名、参数与语义同 Go 版 `mobile_core.go` 的导出,
//! Swift 侧的 `Core.swift` 不用改:
//!
//! - `CzlStart`     启动内核 (读配置、开缓存库、恢复会话), 在后台队列调用
//! - `CzlCall`      调界面方法, 参数数组与结果都是 JSON
//! - `CzlServe`     处理 `/czl-*` 本地路径
//! - `CzlHostReply` 原生壳答复内核发起的请求
//! - `CzlOpenURL` / `CzlNotificationActivated` / `CzlResume`  系统交来的链接、通知点击、回到前台
//! - `CzlSetenv`    在 `CzlStart` 之前设环境变量
//!
//! 返回给原生壳的字符串与字节都用 `malloc` 分配 (同 Go 的 `C.CString` / `C.CBytes`), 用完调 `CzlFree`
//! (或直接 `free`) 释放。入口里的 panic 一律截住, 不让它越过 FFI 边界。

use std::ffi::{CStr, c_char, c_int, c_void};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use crate::bridge::{BRIDGE, Native};
use crate::kernel;

/// 事件推给界面: `name` 为事件名, `args` 为参数数组的 JSON。
pub type CzlEventFn = Option<unsafe extern "C" fn(name: *const c_char, args: *const c_char)>;

/// 内核向原生壳发起请求: `kind` 为请求类型, `payload` 为 JSON。原生壳必须以同一 id 调 `CzlHostReply`。
pub type CzlHostFn =
    Option<unsafe extern "C" fn(id: i64, kind: *const c_char, payload: *const c_char)>;

/// 原生壳以 C 函数指针注册的回调。
struct CCallbacks {
    event: CzlEventFn,
    host: CzlHostFn,
}

impl Native for CCallbacks {
    fn emit(&self, name: &str, args: &str) {
        let Some(event) = self.event else {
            return;
        };
        let (name, args) = (c_string(name), c_string(args));
        // SAFETY: 回调由原生壳在 CzlStart 时给出, 约定在进程内一直有效且可在任意线程调用;
        // 两个指针指向本函数持有的、以 0 结尾的字符串, 回调只在调用期间读取。
        unsafe { event(name.as_ptr(), args.as_ptr()) }
    }

    fn host(&self, id: i64, kind: &str, payload: &str) {
        let Some(host) = self.host else {
            return;
        };
        let (kind, payload) = (c_string(kind), c_string(payload));
        // SAFETY: 同上; 原生壳要的话自己复制字符串 (Swift 的 String(cString:))。
        unsafe { host(id, kind.as_ptr(), payload.as_ptr()) }
    }
}

/// 转成 C 字符串; 中间有 0 字节时截在那里 (同 C 字符串的读法)。JSON 里不会出现裸的 0 字节。
fn c_string(s: &str) -> std::ffi::CString {
    let bytes = s.as_bytes();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    std::ffi::CString::new(bytes.get(..end).unwrap_or_default()).unwrap_or_default()
}

/// 读原生壳交来的 C 字符串; 空指针为空串, 非 UTF-8 的字节按替换字符处理。
///
/// # Safety
/// `p` 为空或指向以 0 结尾、调用期间有效的字符串。
unsafe fn read_str(p: *const c_char) -> String {
    if p.is_null() {
        return String::new();
    }
    // SAFETY: 调用方保证 p 指向以 0 结尾的有效字符串。
    unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
}

/// 用 malloc 复制出以 0 结尾的字符串 (原生壳用 `CzlFree` / `free` 释放)。分配失败时为空指针。
fn malloc_string(s: &str) -> *mut c_char {
    let bytes = s.as_bytes();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let bytes = bytes.get(..end).unwrap_or_default();
    let p = malloc_copy(bytes, 1).cast::<c_char>();
    if !p.is_null() {
        // SAFETY: malloc_copy 分配了 len + 1 字节, 最后一个字节在范围内。
        unsafe { p.add(bytes.len()).write(0) };
    }
    p
}

/// 用 malloc 分配 `bytes.len() + extra` 字节并复制 `bytes`; 分配失败时为空指针。
fn malloc_copy(bytes: &[u8], extra: usize) -> *mut c_void {
    let Some(size) = bytes.len().checked_add(extra) else {
        return std::ptr::null_mut();
    };
    // SAFETY: malloc 对任意大小都安全; 返回值在用之前检查。
    let p = unsafe { libc::malloc(size.max(1)) };
    if !p.is_null() && !bytes.is_empty() {
        // SAFETY: p 至少有 bytes.len() 字节且是新分配的, 与 bytes 不重叠。
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast::<u8>(), bytes.len()) };
    }
    p
}

/// 启动内核。只有第一次调用生效。
#[unsafe(no_mangle)]
pub extern "C" fn CzlStart(event: CzlEventFn, host: CzlHostFn) {
    let started = catch_unwind(|| kernel::start(Arc::new(CCallbacks { event, host })));
    if started.is_err() {
        tracing::error!("panic while starting core");
    }
}

/// 在 `CzlStart` 之前设置环境变量 (Android 的 HOME / TMPDIR / TZ 等)。
///
/// # Safety
/// `key` / `value` 指向以 0 结尾的字符串; 调用时不能有别的线程在读写环境变量
/// (原生壳只在加载内核后、启动前调用, 那时内核还没有线程)。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlSetenv(key: *const c_char, value: *const c_char) {
    // SAFETY: 调用方保证两个指针有效。
    let (key, value) = unsafe { (read_str(key), read_str(value)) };
    if key.is_empty() || key.contains('=') {
        return;
    }
    // SAFETY: 调用方保证此时没有别的线程读写环境变量 (见上)。
    unsafe { std::env::set_var(key, value) };
}

/// 调界面方法。返回结果 JSON (成功) 或错误文本 (失败, `*failed` 置 1); 返回值由 malloc 分配。
///
/// # Safety
/// `method` / `args` 指向以 0 结尾的字符串, `failed` 指向可写的 int (可为空)。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlCall(
    method: *const c_char,
    args: *const c_char,
    failed: *mut c_int,
) -> *mut c_char {
    // SAFETY: 调用方保证两个指针有效。
    let (method, args) = unsafe { (read_str(method), read_str(args)) };
    let result = catch_unwind(AssertUnwindSafe(|| match kernel::get() {
        Some(k) => k.call(&method, &args),
        None => Err(kernel::NOT_STARTED.to_owned()),
    }))
    .unwrap_or_else(|_| Err(format!("2996 {method}: panic")));
    let (flag, text) = match result {
        Ok(out) => (0, out),
        Err(err) => (1, err),
    };
    if !failed.is_null() {
        // SAFETY: 调用方保证非空的 failed 指向可写的 int。
        unsafe { failed.write(flag) };
    }
    malloc_string(&text)
}

/// 释放内核返回的字符串与字节。
///
/// # Safety
/// `p` 为空或是本库返回的、还没释放过的指针。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlFree(p: *mut c_void) {
    // SAFETY: 本库返回的指针都由 libc::malloc 分配; free(NULL) 是合法的空操作。
    unsafe { libc::free(p) }
}

/// 原生壳答复 id 号请求, `reply` 为 `{"result":...}` 或 `{"error":"<码> <英文>"}`。
///
/// # Safety
/// `reply` 指向以 0 结尾的字符串。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlHostReply(id: i64, reply: *const c_char) {
    // SAFETY: 调用方保证指针有效。
    let reply = unsafe { read_str(reply) };
    let _ = catch_unwind(AssertUnwindSafe(|| BRIDGE.deliver(id, &reply)));
}

/// 程序回到前台。
#[unsafe(no_mangle)]
pub extern "C" fn CzlResume() {
    let _ = catch_unwind(|| {
        if let Some(k) = kernel::get() {
            k.resume();
        }
    });
}

/// 系统交来的链接 (`czlmail://`、`mailto:`)。
///
/// # Safety
/// `url` 指向以 0 结尾的字符串。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlOpenURL(url: *const c_char) {
    // SAFETY: 调用方保证指针有效。
    let url = unsafe { read_str(url) };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(k) = kernel::get() {
            k.open_url(&url);
        }
    }));
}

/// 用户点开了本程序发出的通知。
///
/// # Safety
/// `action_id` 指向以 0 结尾的字符串。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlNotificationActivated(action_id: *const c_char) {
    // SAFETY: 调用方保证指针有效。
    let action_id = unsafe { read_str(action_id) };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(k) = kernel::get() {
            k.notification_activated(&action_id);
        }
    }));
}

/// 处理一次本地路径请求。`url` 为完整地址 (如 `czl-local://app/czl-blob?...`), 只取路径与查询;
/// `headers` 为请求头 JSON 对象。状态码、响应头 JSON (malloc) 与响应体 (malloc, 空时为空指针) 经出参交回。
/// 请求体目前没有路径用到, 忽略。
///
/// # Safety
/// 三个字符串指针指向以 0 结尾的字符串; 出参指针都指向可写的位置 (可为空, 为空的出参不写)。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn CzlServe(
    method: *const c_char,
    url: *const c_char,
    headers: *const c_char,
    _body: *const c_void,
    _body_len: c_int,
    status: *mut c_int,
    resp_headers: *mut *mut c_char,
    resp_body: *mut *mut c_void,
    resp_len: *mut c_int,
) {
    // SAFETY: 调用方保证三个指针有效。
    let (method, url, headers) = unsafe { (read_str(method), read_str(url), read_str(headers)) };
    let response = catch_unwind(AssertUnwindSafe(|| match kernel::get() {
        Some(k) => k.serve(&method, &url, &headers),
        None => kernel::serve_without_kernel(),
    }))
    .unwrap_or_else(|_| czlmail_core::local_http::LocalResponse::empty(500));

    let header_json = crate::local::headers_json(&response);
    // 响应体超过 int 能表示的长度时不交出 (本地路径的响应远小于此: 附件预览上限几十 MB)。
    let len = c_int::try_from(response.body.len()).unwrap_or(0);
    let body = if len == 0 {
        std::ptr::null_mut()
    } else {
        malloc_copy(&response.body, 0)
    };
    // SAFETY: 调用方保证非空的出参指针可写; 写入的指针由 malloc 分配, 原生壳负责释放。
    unsafe {
        if !status.is_null() {
            status.write(c_int::from(response.status));
        }
        if !resp_headers.is_null() {
            resp_headers.write(malloc_string(&header_json));
        }
        if !resp_body.is_null() {
            resp_body.write(body);
        } else if !body.is_null() {
            libc::free(body);
        }
        if !resp_len.is_null() {
            resp_len.write(if body.is_null() { 0 } else { len });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn strings_round_trip_through_malloc() {
        let p = malloc_string("结果 🔑 {\"a\":1}");
        // SAFETY: p 是刚由 malloc_string 返回的、以 0 结尾的字符串。
        let back = unsafe { read_str(p) };
        assert_eq!(back, "结果 🔑 {\"a\":1}");
        // SAFETY: p 由本库分配, 只释放一次。
        unsafe { CzlFree(p.cast()) };
        // SAFETY: free(NULL) 是空操作。
        unsafe { CzlFree(std::ptr::null_mut()) };
        assert_eq!(c_string("a\0b").as_bytes(), b"a");
    }

    #[test]
    fn call_before_start_fails_with_2261() {
        let method = CString::new("GetVersion").unwrap();
        let args = CString::new("[]").unwrap();
        let mut failed: c_int = 0;
        // SAFETY: 参数都是有效的 C 字符串与可写的 int。
        let out = unsafe { CzlCall(method.as_ptr(), args.as_ptr(), &mut failed) };
        // SAFETY: out 是本库返回的字符串。
        let text = unsafe { read_str(out) };
        // SAFETY: out 由本库分配, 只释放一次。
        unsafe { CzlFree(out.cast()) };
        assert_eq!(failed, 1);
        assert_eq!(text, "2261 core not started");
    }

    #[test]
    fn serve_before_start_is_503() {
        let method = CString::new("GET").unwrap();
        let url = CString::new("czl-local://app/czl-blob").unwrap();
        let headers = CString::new("{}").unwrap();
        let mut status: c_int = 0;
        let mut hs: *mut c_char = std::ptr::null_mut();
        let mut body: *mut c_void = std::ptr::null_mut();
        let mut len: c_int = 0;
        // SAFETY: 输入是有效的 C 字符串, 出参指向本栈上的变量。
        unsafe {
            CzlServe(
                method.as_ptr(),
                url.as_ptr(),
                headers.as_ptr(),
                std::ptr::null(),
                0,
                &mut status,
                &mut hs,
                &mut body,
                &mut len,
            );
        }
        assert_eq!(status, 503);
        // SAFETY: hs 是本库返回的字符串。
        let json = unsafe { read_str(hs) };
        assert!(json.contains("no-store"));
        assert!(!body.is_null());
        // SAFETY: body 有 len 字节, 由本库分配。
        let bytes =
            unsafe { std::slice::from_raw_parts(body.cast::<u8>(), usize::try_from(len).unwrap()) };
        assert_eq!(bytes, b"core not started\n");
        // SAFETY: 两个指针都由本库分配, 各释放一次。
        unsafe {
            CzlFree(hs.cast());
            CzlFree(body);
        }
    }

    static SEEN: Mutex<Vec<(i64, String, String)>> = Mutex::new(Vec::new());

    unsafe extern "C" fn record_host(id: i64, kind: *const c_char, payload: *const c_char) {
        // SAFETY: 本库传来的是以 0 结尾的字符串。
        let (kind, payload) = unsafe { (read_str(kind), read_str(payload)) };
        SEEN.lock().unwrap().push((id, kind, payload));
    }

    #[test]
    fn c_callbacks_forward_requests() {
        let callbacks = CCallbacks {
            event: None,
            host: Some(record_host),
        };
        callbacks.host(7, "badge", r#"{"count":2}"#);
        callbacks.emit("ignored", "[]");
        assert_eq!(
            SEEN.lock().unwrap().as_slice(),
            &[(7, "badge".to_owned(), r#"{"count":2}"#.to_owned())]
        );
    }
}
