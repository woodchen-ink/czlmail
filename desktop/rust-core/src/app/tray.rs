//! 桌面宿主的接入 (Go `tray_badge.go` 的 App 部分、`tray_windows.go` 的文字与角标、`api_locale.go` 换语言后的宿主刷新)。
//!
//! 壳 (Tauri) 启动后经 [`App::attach_desktop`] 交出 [`DesktopHost`]; 之后内核据此:
//! - 未读数变了 (合并 500ms 后重新统计, 见 `unread.rs`) 时换托盘图标的角标、改悬停提示, macOS 改菜单栏与 Dock 角标;
//! - 界面换语言时改托盘菜单与提示的文字, 重新登记系统「默认应用」里的说明;
//! - 后台启动 MCP 端点、在线更新检查。
//!
//! 后端自己展示的文案 (托盘、通知) 用随程序编进来的词典 ([`EmbeddedLocales`])。

use std::sync::{Arc, PoisonError, RwLock};

use super::{App, LocaleCatalog};
use crate::shell::DesktopHost;

/// 托盘默认的悬停提示 (没有未读时)。
const TRAY_TOOLTIP: &str = "CZL Mail";

/// 随程序编进来的词典 ([`crate::i18n::catalog`]), 正式运行用它。
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct EmbeddedLocales;

impl LocaleCatalog for EmbeddedLocales {
    fn has(&self, locale: &str) -> bool {
        crate::i18n::catalog().has(locale)
    }

    fn translate(&self, locale: &str, source: &str, values: &[&str]) -> String {
        let values: Vec<&dyn std::fmt::Display> =
            values.iter().map(|v| v as &dyn std::fmt::Display).collect();
        crate::i18n::catalog().t(locale, source, &values)
    }
}

/// 挂上的桌面宿主 (App 上唯一的宿主槽, 各领域都从 [`App::desktop_host`] 取); 移动端与测试里没有。
#[derive(Default)]
pub(crate) struct Desktop {
    host: RwLock<Option<Arc<dyn DesktopHost>>>,
}

impl App {
    /// 桌面壳的宿主能力 (文件对话框、唤出窗口、用系统浏览器打开、托盘)。
    /// 移动端与测试里没有, 要用对话框的方法报 2993。
    pub(crate) fn desktop_host(&self) -> Option<Arc<dyn DesktopHost>> {
        self.desktop
            .host
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 只挂上宿主, 不启动后台任务 (测试; 正式运行用 [`App::attach_desktop`])。
    pub fn set_desktop_host(&self, host: Arc<dyn DesktopHost>) {
        *self
            .desktop
            .host
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(host);
    }

    /// 壳启动后交出宿主能力。在异步运行时里调用 (启动后台任务); 不等缓存库: 要库的部分等启动就绪后再做。
    ///
    /// 做的事 (Go `startup` 里与宿主有关的部分): 托盘文字用界面语言、登记协议与文件关联、
    /// 统计一次未读数画到托盘、按设置启动 MCP 端点、开始定期检查更新。
    pub async fn attach_desktop(self: &Arc<Self>, host: Arc<dyn DesktopHost>) {
        self.set_desktop_host(host);
        self.set_tray_menu_text();
        let ready = self
            .blocking(|a| {
                a.wait_ready(super::state::ROUTE_WAIT);
                // 开发实例 (CZLMAIL_INSTANCE) 启动时不登记: 协议与文件关联是全用户共用的一份,
                // 登记了就把正式版的 mailto、czlmail:// 链接与 .eml 改指向开发构建。
                // 在开发实例里点「默认应用」设置时仍会登记 (用户明确要求)。
                if crate::paths::instance_name().is_some() {
                    tracing::info!("development instance, skip registering handlers");
                } else if let Err(err) = a.register_handlers() {
                    tracing::warn!(%err, "register handlers");
                }
                Ok(())
            })
            .await;
        if let Err(err) = ready {
            tracing::warn!(%err, "attach desktop");
        }
        self.refresh_unread_soon();
        self.restart_mcp_from_settings().await;
        self.start_update_checks();
    }

    /// 退出前的收尾: 停掉 MCP 端点并删掉 mcp.json (否则桥接进程会连一个已经不在的端点)。
    pub async fn before_exit(&self) {
        self.stop_mcp().await;
    }

    /// 按界面语言改托盘菜单的文字。
    pub(super) fn set_tray_menu_text(&self) {
        if let Some(host) = self.desktop_host() {
            host.set_tray_menu_labels(&self.t("打开 CZL Mail", &[]), &self.t("退出 CZL Mail", &[]));
        }
    }

    /// 未读数变了: 换托盘图标的角标与提示文字, macOS 另改菜单栏与 Dock 角标。没有桌面宿主时什么也不做。
    pub(crate) fn draw_tray_unread(&self, n: i64) {
        let Some(host) = self.desktop_host() else {
            return;
        };
        let count = u64::try_from(n).unwrap_or(0);
        if count > 0 {
            host.set_tray_icon(Some(crate::tray_badge::badge_icon(count)));
            host.set_tray_tooltip(&self.t("CZL Mail — {0} 封未读", &[&n.to_string()]));
        } else {
            host.set_tray_icon(None);
            host.set_tray_tooltip(TRAY_TOOLTIP);
        }
        host.set_unread_badge(u32::try_from(count).unwrap_or(u32::MAX));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{
        path::PathBuf,
        sync::{Mutex, PoisonError},
    };

    use super::*;
    use crate::{
        app::testing::TestApp,
        shell::{DialogError, FileDialog},
        store::{Mailbox, upsert_mailboxes},
    };

    /// 记下调用的假宿主。
    #[derive(Default)]
    pub(crate) struct FakeHost {
        calls: Mutex<Vec<String>>,
    }

    impl FakeHost {
        pub(crate) fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn push(&self, call: String) {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(call);
        }
    }

    #[async_trait::async_trait]
    impl DesktopHost for FakeHost {
        fn show_window(&self) {
            self.push("show".into());
        }
        fn quit(&self) {
            self.push("quit".into());
        }
        fn reload_window(&self) {
            self.push("reload".into());
        }
        fn open_url(&self, url: &str) {
            self.push(format!("open {url}"));
        }
        fn set_tray_icon(&self, icon: Option<Vec<u8>>) {
            self.push(format!("icon {}", icon.is_some()));
        }
        fn set_tray_tooltip(&self, text: &str) {
            self.push(format!("tooltip {text}"));
        }
        fn set_tray_menu_labels(&self, open: &str, quit: &str) {
            self.push(format!("labels {open} / {quit}"));
        }
        fn set_unread_badge(&self, count: u32) {
            self.push(format!("badge {count}"));
        }
        async fn save_file_dialog(&self, _: FileDialog) -> Result<Option<PathBuf>, DialogError> {
            Ok(None)
        }
        async fn open_file_dialog(&self, _: FileDialog) -> Result<Option<PathBuf>, DialogError> {
            Ok(None)
        }
        async fn open_files_dialog(&self, _: FileDialog) -> Result<Vec<PathBuf>, DialogError> {
            Ok(Vec::new())
        }
        async fn open_directory_dialog(
            &self,
            _: FileDialog,
        ) -> Result<Option<PathBuf>, DialogError> {
            Ok(None)
        }
    }

    #[test]
    fn embedded_locales_translate() {
        let l = EmbeddedLocales;
        assert!(l.has("zh-CN") && l.has("en") && !l.has("xx"));
        assert_eq!(
            l.translate("zh-CN", "CZL Mail — {0} 封未读", &["3"]),
            "CZL Mail — 3 封未读"
        );
        let en = l.translate("en", "CZL Mail — {0} 封未读", &["3"]);
        assert!(en.contains('3') && !en.contains("封"), "{en}");
    }

    /// 未读数变了时托盘换上角标与提示; 换语言后按新语言重画。
    #[tokio::test]
    async fn tray_follows_unread_and_locale() {
        let t = TestApp::new();
        let host = Arc::new(FakeHost::default());
        t.app.attach_desktop(host.clone()).await;
        assert!(
            host.calls()
                .iter()
                .any(|c| c == "labels 打开 CZL Mail / 退出 CZL Mail")
        );

        t.accounts(&[("c", true, true)]);
        let inbox = Mailbox {
            id: "in".into(),
            role: "inbox".into(),
            unread_emails: 4,
            ..Mailbox::default()
        };
        t.store()
            .write(|tx| upsert_mailboxes(tx, "c", std::slice::from_ref(&inbox)))
            .unwrap();
        t.app.refresh_unread_soon();
        crate::wait::until("tray badge", || {
            host.calls().contains(&"badge 4".to_owned())
        })
        .await;
        let calls = host.calls();
        assert!(calls.contains(&"icon true".to_owned()), "{calls:?}");
        assert!(
            calls.contains(&"tooltip CZL Mail — 4 封未读".to_owned()),
            "{calls:?}"
        );
        assert!(calls.contains(&"badge 4".to_owned()), "{calls:?}");

        // 界面告知语言 (TestApp 只有源语言的词典, 换语言即退回源语言, 不算变化)。
        let before = host.calls().len();
        t.app.ui_locale_told("zh-CN", true);
        let after = host.calls();
        assert!(after[before..].contains(&"tooltip CZL Mail — 4 封未读".to_owned()));
        t.app.before_exit().await;
    }
}
