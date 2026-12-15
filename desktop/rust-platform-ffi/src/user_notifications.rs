//! macOS 系统通知 (UNUserNotificationCenter): 通知归属本应用 (显示本应用的图标与名字,
//! 「系统设置 → 通知」里有独立条目), 用户点开时把通知标识交回给登记的回调。
//!
//! 同 Go 版 (Wails 的封装): 必须以 .app 包运行、Info.plist 里有 CFBundleIdentifier ——
//! 否则 `currentNotificationCenter` 直接抛 Objective-C 异常让进程退出, 所以 [`init`] 先查 bundle id,
//! 没有就返回 false, 由调用方退回别的发法。
//!
//! **本文件只在 macOS 上编译**, 在 Windows 上写成, 由 Mac 上的构建验证。

use std::sync::{Arc, OnceLock};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, define_class, msg_send};
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSound, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};

/// 点开通知本体时系统给的动作标识 (`UNNotificationDefaultActionIdentifier` 的值)。
/// 直接比字符串, 不去读外部静态量。
const DEFAULT_ACTION: &str = "com.apple.UNNotificationDefaultActionIdentifier";

type Handler = Arc<dyn Fn(String) + Send + Sync>;

/// 点开通知时的回调; [`init`] 成功后才有。
static HANDLER: OnceLock<Handler> = OnceLock::new();
/// [`init`] 的结果, 只做一次。
static READY: OnceLock<bool> = OnceLock::new();

define_class!(
    // SAFETY: NSObject 没有子类化的额外要求; 本类不加实例变量, 也不覆盖 dealloc。
    #[unsafe(super(NSObject))]
    #[name = "CZLMailNotificationDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: 两个方法的签名与 UNUserNotificationCenterDelegate 的声明一致 (由 objc2 的类型检查保证)。
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        /// 应用在前台时也照常显示 (默认在前台时不显示)。
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion_handler: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion_handler.call((UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion_handler: &block2::DynBlock<dyn Fn()>,
        ) {
            let action = response.actionIdentifier().to_string();
            let id = response.notification().request().identifier().to_string();
            // 系统要求尽快调用完成回调; 业务回调放在之后, 不让它等。
            completion_handler.call(());
            if action != DEFAULT_ACTION {
                return;
            }
            if let Some(handler) = HANDLER.get() {
                handler(id);
            }
        }
    }
);

impl Delegate {
    fn new() -> Retained<Self> {
        // SAFETY: 本类没有实例变量, NSObject 的 init 即完整初始化。
        unsafe { msg_send![Self::alloc(), init] }
    }
}

/// 登记通知中心的代理与点击回调, 并在后台申请通知权限 (首次运行时系统弹窗询问,
/// 用户可能半天不点, 不能挡住调用方; 允许或拒绝过的立即返回, 不再弹)。
///
/// 不是从 .app 包运行时返回 false, 什么都不做。只有第一次调用生效。
pub fn init(on_click: impl Fn(String) + Send + Sync + 'static) -> bool {
    *READY.get_or_init(|| {
        if NSBundle::mainBundle().bundleIdentifier().is_none() {
            return false;
        }
        let _ = HANDLER.set(Arc::new(on_click));
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let delegate = Delegate::new();
        center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        // 通知中心对代理是弱引用: 代理要活到进程结束。
        std::mem::forget(delegate);

        let done = RcBlock::new(|_granted: Bool, _error: *mut NSError| {});
        center.requestAuthorizationWithOptions_completionHandler(
            UNAuthorizationOptions::Alert
                | UNAuthorizationOptions::Sound
                | UNAuthorizationOptions::Badge,
            &done,
        );
        true
    })
}

/// 发一条通知。`id` 相同的通知互相替换; 用户点开时 `id` 原样交给 [`init`] 登记的回调。
/// 系统拒绝 (比如用户关掉了通知) 只在完成回调里报告, 这里不等。
pub fn post(id: &str, title: &str, body: &str) -> Result<(), String> {
    if READY.get() != Some(&true) {
        return Err("notification center not initialised".to_owned());
    }
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(title));
    content.setBody(&NSString::from_str(body));
    content.setSound(Some(&UNNotificationSound::defaultSound()));
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(id),
        &content,
        None,
    );
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let done = RcBlock::new(|_error: *mut NSError| {});
    center.addNotificationRequest_withCompletionHandler(&request, Some(&done));
    Ok(())
}
