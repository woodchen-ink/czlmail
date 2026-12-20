//! 移动端原生壳的接入 (Go `host_mobile.go`、`host_ios.go`、`host_android.go`、`push_ios.go` 里经 `hostRequest`
//! 的部分, 以及 `mobile_core.go` 的 `CzlResume`)。
//!
//! 装载内核的一方 (`desktop/rust-mobile`) 只提供宿主请求的通道 ([`NativeHost`]); 请求类型与载荷在这里定,
//! 与 iOS 壳的 `HostHandler.swift`、Android 壳的 `HostHandler.java` 一一对应, 改动各端一起改:
//!
//! | 请求 | 载荷 | 答复 | 平台 |
//! |---|---|---|---|
//! | `scheduleReminders` | `{"items":[{id,title,body,actionId,at}]}` | 无 | 两端 |
//! | `pushInfo` | `{}` | `{token,sandbox,p256dh,auth,deviceId}` | iOS |
//! | `pushDecrypt` | `{"body","signIn"}` | 明文字符串 | iOS |
//! | `pushSignIns` | `{"signIns":[前缀…]}` | 无 | iOS |
//! | `uiLocale` | `{"locale","newMail","noSubject","more"}` | 无 | iOS |
//! | `installPackage` | `{"path"}` | 无 | Android |
//! | `systemSyncPermission` | `{"kind":"calendars"\|"contacts"}` | 无 (没授权时报错) | Android |
//! | `syncSystemCalendars` | `{"enabled","calendars":[…],"events":[…]}` | 无 | Android |
//! | `syncSystemContacts` | `{"enabled","contacts":[…]}` | 无 | Android |
//!
//! 文件选择、保存目录、通知、凭据、打开文件、授权页这些宿主能力由装载方直接实现内核的 trait
//! ([`crate::shell::DesktopHost`] 等), 不经这里。

use std::{
    path::Path,
    sync::{Arc, OnceLock},
};

use async_trait::async_trait;
use serde_json::{Value, json};

use super::{
    App,
    push_relay::{PushDeps, PushInfo, PushNative},
    reminder_loop::ReminderHost,
    reminders::ScheduledReminder,
};
use crate::{AppError, AppResult};

/// 原生壳的宿主请求通道 (Go `hostRequest`)。
///
/// 每个请求原生壳都答复一次: 成功时是结果 JSON (没有结果时为 null), 失败时是原生壳给的 `<码> <英文>`,
/// 实现要把它原样变成 [`AppError`] (码不丢), 内核据此交给界面或记日志。
#[async_trait]
pub trait NativeHost: Send + Sync {
    async fn request(&self, kind: &str, payload: Value) -> AppResult<Value>;
}

/// 原生壳所在的系统: 两端的宿主请求不完全一样。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MobileOs {
    Ios,
    Android,
}

impl MobileOs {
    /// 本程序编译的目标。桌面目标上 (只为编译检查与单元测试编 `rust-mobile`) 按 Android 处理。
    fn current() -> Self {
        if cfg!(target_os = "ios") {
            Self::Ios
        } else {
            Self::Android
        }
    }
}

/// 挂上的原生壳。桌面端与测试里没有。
#[derive(Default)]
pub(crate) struct Mobile {
    native: OnceLock<(Arc<dyn NativeHost>, MobileOs)>,
}

impl App {
    /// 移动端原生壳启动内核后交出宿主请求通道 (Go `CzlStart` 里登记的 `reminderHost`、`pushDeps`)。
    /// 要在 tokio 运行时里调用 (启动提醒轮询), 在恢复会话之前调用: 会话连上时的推送对齐要用到原生壳。
    ///
    /// 做的事: 推送接上 `pushInfo` / `pushDecrypt` / `pushSignIns` (只有 iOS 开推送),
    /// 启动日程提醒轮询并把提醒表交给原生壳登记成系统定时通知。只认第一次。
    pub fn attach_mobile(self: &Arc<Self>, native: Arc<dyn NativeHost>) {
        self.attach_native(native, MobileOs::current());
    }

    pub(super) fn attach_native(self: &Arc<Self>, native: Arc<dyn NativeHost>, os: MobileOs) {
        if self.mobile.native.set((Arc::clone(&native), os)).is_err() {
            tracing::warn!("native host attached twice");
            return;
        }
        self.set_push_deps(PushDeps {
            native: Some(Arc::new(NativePush(Arc::clone(&native)))),
            ..PushDeps::default()
        });
        self.start_reminder_loop_with(Some(Arc::new(NativeReminders(native))));
    }

    fn native_host(&self) -> Option<(Arc<dyn NativeHost>, MobileOs)> {
        self.mobile
            .native
            .get()
            .map(|(native, os)| (Arc::clone(native), *os))
    }

    /// Android 原生壳的宿主请求通道; 别的平台 (含 iOS) 没有。
    pub(super) fn android_host(&self) -> Option<Arc<dyn NativeHost>> {
        match self.native_host() {
            Some((native, MobileOs::Android)) => Some(native),
            _ => None,
        }
    }

    /// 程序回到前台 (Go `CzlResume`): 续期推送订阅 (程序挂起期间计时器不走, 服务端订阅会过期)、
    /// 笔记立刻同步一轮 (挂起期间的定时对账与退避重试都没有走)、重新登记日程提醒 (系统那边的可能被清掉了)、
    /// 系统日历 / 通讯录重新对一遍 (用户可能在系统设置里删了账号或收回了权限)。
    /// 要在 tokio 运行时里调用。
    pub fn resume(&self) {
        self.wake_push();
        self.wake_notes(true);
        self.plan_reminders_soon(true);
        self.system_sync_soon(None);
    }

    /// 把界面语言与推送要用的几句译文交给 iOS 原生壳存进 App Group (Go `host_ios.go` 的 `reportUILocale`):
    /// 通知扩展是另一个进程, 不带内核, 读不到语言文件。`more` 里的 {0} 由扩展换成多出来的封数。
    /// Android 不需要 (通知由内核自己发)。不等结果, 失败只记日志。
    pub(super) fn report_ui_locale(&self, locale: &str) {
        let Some((native, MobileOs::Ios)) = self.native_host() else {
            return;
        };
        let texts = json!({
            "locale": locale,
            "newMail": self.t("新邮件", &[]),
            "noSubject": self.t("(无主题)", &[]),
            "more": self.t("另有 {0} 封新邮件", &[]),
        });
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            tracing::debug!("ui locale not reported: no runtime");
            return;
        };
        rt.spawn(async move {
            if let Err(err) = native.request("uiLocale", texts).await {
                tracing::debug!(%err, "report ui locale");
            }
        });
    }

    /// 把下载校验过的 APK 交给 Android 的系统安装器 (Go `host_android.go` 的 `installPackage`)。
    /// 首次使用时系统会让用户允许本程序安装应用。原生壳的报错原样返回, 由调用方包成 2154。
    pub(super) async fn install_package(&self, path: &Path) -> AppResult<()> {
        match self.native_host() {
            Some((native, MobileOs::Android)) => native
                .request("installPackage", json!({ "path": path.to_string_lossy() }))
                .await
                .map(drop),
            _ => Err(AppError::new(
                2154,
                "self-update is not supported on this platform",
            )),
        }
    }
}

/// 日程提醒交给系统定时 (Go `host_mobile.go` 的 `reminderHost`): 原生壳清掉上一批定时通知, 登记这一批。
struct NativeReminders(Arc<dyn NativeHost>);

#[async_trait]
impl ReminderHost for NativeReminders {
    async fn schedule(&self, list: &[ScheduledReminder]) -> AppResult<()> {
        self.0
            .request("scheduleReminders", json!({ "items": list }))
            .await
            .map(drop)
    }
}

/// 推送用到的原生壳能力 (Go `push_ios.go` 的 `pushDeps`): 原生壳管设备令牌、推送密钥与解密。
struct NativePush(Arc<dyn NativeHost>);

#[async_trait]
impl PushNative for NativePush {
    async fn device_info(&self) -> AppResult<PushInfo> {
        let raw = self.0.request("pushInfo", json!({})).await?;
        serde_json::from_value(raw).map_err(|_| AppError::new(2290, "bad device info"))
    }

    async fn decrypt(&self, body: &str, sign_in: &str) -> AppResult<String> {
        let raw = self
            .0
            .request("pushDecrypt", json!({ "body": body, "signIn": sign_in }))
            .await?;
        match raw {
            Value::String(text) => Ok(text),
            _ => Err(AppError::new(2290, "bad decrypted push message")),
        }
    }

    async fn sign_ins(&self, prefixes: &[String]) -> AppResult<()> {
        self.0
            .request("pushSignIns", json!({ "signIns": prefixes }))
            .await
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;
    use crate::app::testing::TestApp;

    /// 记下收到的请求, 按类型给出预设的答复 (没有预设时答复 null)。
    #[derive(Default)]
    struct FakeNative {
        requests: Mutex<Vec<(String, Value)>>,
        replies: Mutex<Vec<(String, AppResult<Value>)>>,
    }

    impl FakeNative {
        fn reply(&self, kind: &str, reply: AppResult<Value>) {
            self.replies.lock().unwrap().push((kind.to_owned(), reply));
        }

        fn requests(&self, kind: &str) -> Vec<Value> {
            self.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|(k, _)| k == kind)
                .map(|(_, v)| v.clone())
                .collect()
        }
    }

    #[async_trait]
    impl NativeHost for FakeNative {
        async fn request(&self, kind: &str, payload: Value) -> AppResult<Value> {
            self.requests
                .lock()
                .unwrap()
                .push((kind.to_owned(), payload));
            let replies = self.replies.lock().unwrap();
            Ok(replies
                .iter()
                .rev()
                .find(|(k, _)| k == kind)
                .map(|(_, r)| r.clone())
                .transpose()?
                .unwrap_or(Value::Null))
        }
    }

    async fn wait_for(native: &FakeNative, kind: &str) -> Vec<Value> {
        crate::wait::until(&format!("{kind} request"), || {
            !native.requests(kind).is_empty()
        })
        .await;
        native.requests(kind)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn push_requests_match_native_shell() {
        let native = Arc::new(FakeNative::default());
        native.reply(
            "pushInfo",
            Ok(json!({"token":"t","sandbox":true,"p256dh":"p","auth":"a","deviceId":"d"})),
        );
        native.reply("pushDecrypt", Ok(json!("plain")));
        let push = NativePush(native.clone());

        let info = push.device_info().await.unwrap();
        assert_eq!(
            (info.token.as_str(), info.sandbox, info.device_id.as_str()),
            ("t", true, "d")
        );
        assert_eq!(push.decrypt("cipher", "s2").await.unwrap(), "plain");
        push.sign_ins(&["s2".to_owned()]).await.unwrap();

        assert_eq!(native.requests("pushInfo"), vec![json!({})]);
        assert_eq!(
            native.requests("pushDecrypt"),
            vec![json!({"body":"cipher","signIn":"s2"})]
        );
        assert_eq!(
            native.requests("pushSignIns"),
            vec![json!({"signIns":["s2"]})]
        );

        // 原生壳的错误码原样带回 (没有通知权限等)。
        native.reply("pushInfo", Err(AppError::new(2291, "push not authorized")));
        let err = push.device_info().await.unwrap_err();
        assert_eq!(err.to_string(), "2291 push not authorized");
        native.reply("pushInfo", Ok(json!("nonsense")));
        assert_eq!(push.device_info().await.unwrap_err().code, 2290);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reminders_are_scheduled_as_items() {
        let native = Arc::new(FakeNative::default());
        let list = vec![ScheduledReminder {
            id: "abc".to_owned(),
            title: "会议".to_owned(),
            body: "10:00".to_owned(),
            action_id: "event:a/1".to_owned(),
            at: 1_800_000_000,
        }];
        NativeReminders(native.clone())
            .schedule(&list)
            .await
            .unwrap();
        assert_eq!(
            native.requests("scheduleReminders"),
            vec![
                json!({"items":[{"id":"abc","title":"会议","body":"10:00","actionId":"event:a/1","at":1_800_000_000}]})
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn attach_starts_reminder_registration() {
        let t = TestApp::new();
        let native = Arc::new(FakeNative::default());
        t.app.attach_native(native.clone(), MobileOs::Android);
        // 提醒轮询一启动就登记一次 (空表: 没有登录), 回到前台再强制登记一次。
        let first = wait_for(&native, "scheduleReminders").await;
        assert_eq!(first[0], json!({"items": []}));
        t.app.resume();
        crate::wait::until("resume to re-register reminders", || {
            native.requests("scheduleReminders").len() >= 2
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn ui_locale_reported_on_ios_only() {
        let t = TestApp::with_locales(Arc::new(crate::app::tray::EmbeddedLocales));
        let native = Arc::new(FakeNative::default());
        t.app.attach_native(native.clone(), MobileOs::Ios);
        t.app.call("SetUILocale", vec![json!("en")]).await.unwrap();
        let got = wait_for(&native, "uiLocale").await;
        assert_eq!(
            got[0],
            json!({"locale":"en","newMail":"New email","noSubject":"(No subject)","more":"+{0} more new emails"})
        );

        let t = TestApp::new();
        let native = Arc::new(FakeNative::default());
        t.app.attach_native(native.clone(), MobileOs::Android);
        t.app.call("SetUILocale", vec![json!("en")]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(native.requests("uiLocale").is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn install_package_on_android_only() {
        let t = TestApp::new();
        let err = t
            .app
            .install_package(Path::new("/x/czlmail-android.apk"))
            .await
            .unwrap_err();
        assert_eq!(err.code, 2154);

        let native = Arc::new(FakeNative::default());
        t.app.attach_native(native.clone(), MobileOs::Android);
        t.app
            .install_package(Path::new("/x/czlmail-android.apk"))
            .await
            .unwrap();
        assert_eq!(
            native.requests("installPackage"),
            vec![json!({"path":"/x/czlmail-android.apk"})]
        );
        native.reply(
            "installPackage",
            Err(AppError::new(2273, "cannot start installer")),
        );
        let err = t
            .app
            .install_package(Path::new("/x/czlmail-android.apk"))
            .await
            .unwrap_err();
        assert_eq!(err.code, 2273);
    }
}
