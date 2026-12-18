//! 在线更新的界面接口 (Go `api_update.go`)。启动 30 秒后与之后每 2 小时静默检查一次,
//! 有新版本时通知界面并弹一次系统通知; 安装由用户确认。
//!
//! 版本来源、下载校验与安装包形态在 [`crate::update`]: 没有 SHA256SUMS 或哈希不符一律拒装。

use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, PoisonError, RwLock},
    time::Duration,
};

use serde::Serialize;
use serde_json::{Value, json};

use super::{App, Args, LocalMethod, args::reply};
use crate::{
    AppError, AppResult,
    notify::Notification,
    update::{self, Release, UpdateError},
};

/// 发现新版本, 负载为 [`UpdateInfo`]。
const EVENT_UPDATE_AVAILABLE: &str = "update:available";
/// 下载进度, 负载为 `{done, total}`。
const EVENT_UPDATE_PROGRESS: &str = "update:progress";
/// 上次检查更新的时间 (Unix 秒)。
const SETTING_UPDATE_CHECKED_AT: &str = "updateCheckedAt";
/// 已经弹过系统通知的版本。
const SETTING_UPDATE_NOTIFIED: &str = "updateNotifiedVersion";
/// 通知被点开时回传的 ActionID (由通知领域发 `update:open`, 界面切到关于与更新)。
const UPDATE_ACTION: &str = "update:";

const FIRST_CHECK: Duration = Duration::from_secs(30);
const CHECK_INTERVAL: Duration = Duration::from_secs(2 * 60 * 60);
/// 留一点时间让界面收到安装请求的响应再退出。
const QUIT_DELAY: Duration = Duration::from_millis(300);

/// 检查结果。没有发布版本时 release 为 null, 提示文案由界面按语言给出。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct UpdateInfo {
    current: String,
    available: bool,
    release: Option<Release>,
}

type ReleaseFuture = Pin<Box<dyn Future<Output = Result<Release, UpdateError>> + Send>>;
/// 取最新发布的入口: 程序里是 GitHub Releases, 测试里换成假的 (测试不联网)。
type ReleaseSource = Arc<dyn Fn() -> ReleaseFuture + Send + Sync>;

pub(crate) struct UpdateState {
    /// 同一时刻只有一次安装。
    installing: tokio::sync::Mutex<()>,
    /// 最近一次检查发现的新版本。界面启动较晚或错过事件时由 GetPendingUpdate 取回。
    pending: Mutex<Option<UpdateInfo>>,
    source: RwLock<ReleaseSource>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            installing: tokio::sync::Mutex::new(()),
            pending: Mutex::new(None),
            source: RwLock::new(default_source()),
        }
    }
}

#[cfg(not(test))]
fn default_source() -> ReleaseSource {
    Arc::new(|| Box::pin(update::latest()))
}

/// 测试默认没有发布版本, 绝不访问 GitHub。
#[cfg(test)]
fn default_source() -> ReleaseSource {
    Arc::new(|| Box::pin(async { Err(UpdateError::NoRelease) }))
}

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetPendingUpdate" => |a, _| {
            reply(
                a.update
                    .pending
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone(),
            )
        },
        _ => return None,
    })
}

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &["CheckForUpdate", "InstallUpdate"];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    _args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "CheckForUpdate" => app.check_for_update().await.and_then(reply),
        "InstallUpdate" => install_update(app).await,
        _ => return None,
    })
}

impl App {
    #[cfg(test)]
    fn set_release_source(&self, source: ReleaseSource) {
        *self
            .update
            .source
            .write()
            .unwrap_or_else(PoisonError::into_inner) = source;
    }

    /// 立即检查更新。没有发布版本时 release 为 null。
    async fn check_for_update(self: &Arc<Self>) -> AppResult<UpdateInfo> {
        let source = Arc::clone(
            &self
                .update
                .source
                .read()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let latest = source().await;
        let _ = self
            .blocking(|a| {
                let now = jiff::Timestamp::now().as_second().to_string();
                a.store()?
                    .set_string_setting(SETTING_UPDATE_CHECKED_AT, &now)?;
                Ok(())
            })
            .await;
        let mut info = UpdateInfo {
            current: self.version.clone(),
            available: false,
            release: None,
        };
        match latest {
            Err(UpdateError::NoRelease) => Ok(info),
            Err(err) => Err(err.into()),
            Ok(rel) => {
                info.available = update::newer(&rel.version, &self.version);
                info.release = Some(rel);
                Ok(info)
            }
        }
    }

    /// 周期性检查更新: 启动 30 秒后一次, 之后每 2 小时。开发版本 (version 为 dev) 与 iOS 不检查
    /// (iOS 只能经 App Store / TestFlight 更新; Android 与桌面端一样查 GitHub Releases)。
    pub(crate) fn start_update_checks(self: &Arc<Self>) {
        if cfg!(target_os = "ios") || !is_release_version(&self.version) {
            return;
        }
        let app = Arc::downgrade(self);
        tokio::spawn(async move {
            let mut wait = FIRST_CHECK;
            loop {
                tokio::time::sleep(wait).await;
                wait = CHECK_INTERVAL;
                let Some(app) = app.upgrade() else {
                    return;
                };
                if let Ok(info) = app.check_for_update().await
                    && info.available
                {
                    *app.update
                        .pending
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = Some(info.clone());
                    match serde_json::to_value(&info) {
                        Ok(v) => app.emit(EVENT_UPDATE_AVAILABLE, vec![v]),
                        Err(err) => tracing::error!(%err, "encode update info"),
                    }
                    let _ = app
                        .blocking(move |a| {
                            a.notify_update_once(&info);
                            Ok(())
                        })
                        .await;
                }
            }
        });
    }

    /// 每个新版本只弹一次系统通知: 窗口缩在托盘里时界面上的提示看不到。
    fn notify_update_once(&self, info: &UpdateInfo) {
        let Some(rel) = &info.release else {
            return;
        };
        let Ok(store) = self.store() else {
            return;
        };
        if store
            .string_setting(SETTING_UPDATE_NOTIFIED)
            .is_ok_and(|last| last == rel.version)
        {
            return;
        }
        // App 的系统通知出口 (Go 的 `a.notifier`, 点击经 `update:` 回到界面); 没有时不弹也不记已通知。
        let Some(notifier) = self.sessions.notifier() else {
            return;
        };
        notifier.notify(&Notification {
            title: self.t("CZL Mail {0} 已发布", &[rel.version.as_str()]),
            body: self.t("打开「设置 → 关于与更新」一键更新", &[]),
            action_id: UPDATE_ACTION.to_owned(),
        });
        let _ = store.set_string_setting(SETTING_UPDATE_NOTIFIED, &rel.version);
    }
}

/// 是不是发布版本号 (dev 等不是)。
///
/// Go 版用 `Newer("v999.0.0", version)` 判断, 换成日期版本号 (v2026.x) 后它恒为假, 定期检查从此没再跑过;
/// 这里改成「比 v0.0.0 新」。
fn is_release_version(version: &str) -> bool {
    update::newer(version, "v0.0.0")
}

/// 下载并校验最新安装包, 安装后退出应用并自动重新打开 CZL Mail。
/// Windows 静默运行安装程序; macOS 解压 .app 的 zip 包原地替换; Linux 原地替换正在运行的 AppImage
/// (用 deb / rpm 装的改为打开下载页, 报 2156);
/// Android 把 APK 交给系统安装器 (用户确认后系统结束并替换本程序), 本进程不主动退出。
async fn install_update(app: &Arc<App>) -> AppResult<Value> {
    let Ok(_guard) = app.update.installing.try_lock() else {
        return Err(AppError::new(2151, "an update is already in progress"));
    };
    let info = app.check_for_update().await?;
    let Some(release) = info.release.filter(|_| info.available) else {
        return Err(AppError::new(2152, "no newer version available"));
    };
    if update::manual_install_only() {
        // Linux 上用 deb / rpm 装的: 程序换不了系统目录里的文件, 打开下载页让用户取新的安装包。
        app.open_url(&release.url);
        return Err(UpdateError::SystemPackage.into());
    }
    let progress = Arc::clone(app);
    let path = update::download(&release, move |done, total| {
        progress.emit(
            EVENT_UPDATE_PROGRESS,
            vec![json!({"done": done, "total": total})],
        );
    })
    .await?;
    if cfg!(target_os = "android") {
        // 经宿主请求 installPackage 交给系统安装器。
        if let Err(err) = app.install_package(&path).await {
            tracing::warn!(%err, "start installer");
            return Err(installer_error(&err));
        }
        return Ok(Value::Null);
    }
    app.blocking(move |_| Ok(update::install(&path)?)).await?;
    let quitting = Arc::clone(app);
    tokio::spawn(async move {
        tokio::time::sleep(QUIT_DELAY).await;
        match quitting.desktop_host() {
            Some(host) => host.quit(),
            None => tracing::warn!("update installed but there is no host to quit"),
        }
    });
    Ok(Value::Null)
}

/// 交给系统安装器失败 (Go `api_update.go`: `fmt.Errorf("2154 start installer: %w", err)`):
/// 码是 2154, 原生壳的原因 (还没允许安装未知应用时的 2272 ...) 跟在后面。界面按第一个登记过的码显示
/// 「安装更新失败」, 与 Go 版相同; 原因留在报错原文与日志里。
fn installer_error(err: &AppError) -> AppError {
    AppError::new(2154, format!("start installer: {err}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::app::testing::TestApp;

    #[tokio::test]
    async fn check_without_release() {
        let t = TestApp::new();
        assert_eq!(
            t.app.call("GetPendingUpdate", vec![]).await.unwrap(),
            Value::Null
        );
        let info = t.app.call("CheckForUpdate", vec![]).await.unwrap();
        assert_eq!(
            info,
            json!({"current":"v2026.12.0","available":false,"release":null})
        );
        assert!(t.store().string_setting(SETTING_UPDATE_CHECKED_AT).is_ok());

        let err = t.app.call("InstallUpdate", vec![]).await.unwrap_err();
        assert_eq!(err.to_string(), "2152 no newer version available");
    }

    #[tokio::test]
    async fn check_failure_is_2150() {
        let t = TestApp::new();
        t.app.set_release_source(Arc::new(|| {
            Box::pin(async { Err(UpdateError::CheckStatus(500)) })
        }));
        let err = t.app.call("CheckForUpdate", vec![]).await.unwrap_err();
        assert_eq!(err.code, 2150);
        let err = t.app.call("InstallUpdate", vec![]).await.unwrap_err();
        assert_eq!(err.code, 2150);
    }

    #[tokio::test]
    async fn one_install_at_a_time() {
        let t = TestApp::new();
        let _busy = t.app.update.installing.try_lock().unwrap();
        let err = t.app.call("InstallUpdate", vec![]).await.unwrap_err();
        assert_eq!(err.to_string(), "2151 an update is already in progress");
    }

    #[test]
    fn dev_builds_do_not_check() {
        assert!(!is_release_version("dev"));
        assert!(!is_release_version(""));
        assert!(is_release_version("v2026.12.0"));
        assert!(is_release_version("v1.0.2"));
    }

    /// 没允许安装未知应用: 报错与 Go 版逐字相同, 码是 2154, 原生壳的 2272 原因跟在后面。
    #[test]
    fn installer_error_keeps_native_reason_like_go() {
        let native = AppError::new(2272, "请先允许 CZL Mail 安装应用，然后再点一次更新");
        let err = installer_error(&native);
        assert_eq!(err.code, 2154);
        assert_eq!(
            err.to_string(),
            "2154 start installer: 2272 请先允许 CZL Mail 安装应用，然后再点一次更新"
        );
    }
}
