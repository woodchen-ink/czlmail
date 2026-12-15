//! 删除本机全部数据的界面入口 (Go `purge.go` 的 `DeleteAllData`)。
//!
//! 程序运行时缓存库和 WebView 数据目录都被占用删不掉, 所以启动一个独立的清理进程
//! (`czlmail purge --wait-pid <pid>`, 见 [`crate::purge`]) 后退出程序, 由它等本进程退出再删。

use serde_json::Value;

use super::{App, LocalMethod};
use crate::{AppError, AppResult, purge::PurgeError};

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "DeleteAllData" => delete_all_data,
        _ => return None,
    })
}

/// 启动清理进程后退出程序。
///
/// 先确认能退出 (挂着宿主) 再启动清理进程: 清理进程只等本进程 30 秒, 本进程不退就会在运行中删数据目录。
fn delete_all_data(a: &App, _: &super::Args) -> AppResult<Value> {
    let Some(host) = a.desktop_host() else {
        tracing::error!("delete all data: no host to quit the app");
        return Err(AppError::new(2231, "start cleanup"));
    };
    launch_cleanup()?;
    tracing::info!("delete all data requested, quitting");
    host.quit();
    Ok(Value::Null)
}

#[cfg(not(test))]
fn launch_cleanup() -> Result<(), PurgeError> {
    crate::purge::start_cleanup_process()
}

/// 测试绝不启动真正的清理进程 (它会删掉本机正式版的数据), 只记次数。
#[cfg(test)]
pub(super) static CLEANUPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(test)]
fn launch_cleanup() -> Result<(), PurgeError> {
    CLEANUPS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, atomic::Ordering};

    use super::CLEANUPS;
    use crate::app::{testing::TestApp, tray::tests::FakeHost};

    #[tokio::test]
    async fn delete_all_data_starts_cleanup_and_quits() {
        let t = TestApp::new();
        // 没有宿主时不启动清理进程。
        let before = CLEANUPS.load(Ordering::SeqCst);
        let err = t.app.call("DeleteAllData", vec![]).await.unwrap_err();
        assert_eq!(err.code, 2231);
        assert_eq!(CLEANUPS.load(Ordering::SeqCst), before);

        let host = Arc::new(FakeHost::default());
        t.app.set_desktop_host(host.clone());
        t.app.call("DeleteAllData", vec![]).await.unwrap();
        assert!(CLEANUPS.load(Ordering::SeqCst) > before);
        assert_eq!(host.calls(), vec!["quit".to_owned()]);
    }
}
