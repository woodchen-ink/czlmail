//! 同步循环: 推送长连接 + 断线重连。

use std::time::Duration;

use super::{RoundStatus, SyncError, SyncResult, Syncer};
use crate::jmap::{EventSourceOptions, PushEvent};

/// 断线重连的退避区间。上限取 1 分钟: 邮件客户端可以容忍一分钟的延迟,
/// 但不能在服务端维护期间把重连打成一场 DDoS。
const RECONNECT_MIN_DELAY: Duration = Duration::from_secs(1);
const RECONNECT_MAX_DELAY: Duration = Duration::from_secs(60);

impl Syncer {
    /// 运行同步循环, 不返回; 丢弃这个 future 即停止 (推送连接随之断开, 服务器上不留连接)。
    ///
    /// 每次 (重) 连成功后都会先做一次全账号同步, 再开始消费推送。这不是多余的:
    /// EventSource 没有断点续传, 断线期间发生的 StateChange 不会补发, 只靠推送会
    /// 永久漏掉这段空窗内到达的邮件。重连后的这次同步是唯一的兜底。
    pub async fn run(&self) {
        tokio::select! {
            () = self.watch_session() => {}
            () = self.sync_loop() => {}
        }
    }

    async fn sync_loop(&self) {
        let mut delay = RECONNECT_MIN_DELAY;
        let mut first = true;
        loop {
            // 连上时刚读过会话; 重连时重读一次, 断线期间新共享或撤销的账号这一轮就能对上。
            if !first && let Err(err) = self.refresh_session().await {
                tracing::warn!(error = %err, "refresh session before resync");
            }
            first = false;

            if let Err(err) = self.sync_all_accounts().await {
                tracing::error!(error = %err, "initial sync failed");
            }

            // 流被对端正常关闭与出错都意味着推送已经断了, 必须同等对待, 不能当成"正常结束"。
            match self.listen().await {
                Ok(()) => tracing::info!(retry_in = ?delay, "push stream closed by server"),
                Err(err) => tracing::warn!(error = %err, retry_in = ?delay, "push stream dropped"),
            }

            tokio::time::sleep(jitter(delay)).await;
            delay = (delay * 2).min(RECONNECT_MAX_DELAY);
        }
    }

    /// 建立一次 EventSource 连接并消费到断开为止。
    async fn listen(&self) -> SyncResult<()> {
        let options = EventSourceOptions {
            // 30 秒心跳。中间的反向代理通常在 60 秒空闲后掐连接,
            // 留一半余量, 避免在无新邮件的深夜被反复断开重连。
            ping: 30,
            ..EventSourceOptions::default()
        };
        let mut stream = self
            .client
            .event_source(&options)
            .await
            .map_err(SyncError::Push)?;
        tracing::info!("push stream connected");
        loop {
            match stream.next().await.map_err(SyncError::Push)? {
                Some(PushEvent::State(change)) => self.apply_state_change(&change).await,
                Some(PushEvent::Ping) => {}
                None => return Ok(()),
            }
        }
    }

    pub(super) async fn sync_all_accounts(&self) -> SyncResult<()> {
        let accounts = self.ordered_accounts();
        let mut status = RoundStatus {
            running: true,
            total: accounts.len(),
            ..RoundStatus::default()
        };
        self.set_round(&status);

        let mut first_err = None;
        for account_id in &accounts {
            let mut mail_done = false;
            let result = self
                .sync_account_then(account_id, || {
                    mail_done = true;
                    status.done += 1;
                    self.set_round(&status);
                })
                .await;
            match result {
                Ok(()) => {}
                // 网关的上游邮箱暂时不可用 (要重新授权、连不上、首次导入中、已暂停): 这是账号的状态, 不是这一轮失败,
                // 界面按账号能力里的上游状态显示, 其它账号照常同步。
                Err(err) if err.upstream().is_some() => {
                    tracing::info!(account = %account_id, error = %err, "sync account skipped: upstream mailbox unavailable");
                }
                Err(err) => {
                    tracing::error!(account = %account_id, error = %err, cause = ?std::error::Error::source(&err), "sync account");
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
            // 失败的账号也算处理过, 进度条不该停在半路。
            if !mail_done {
                status.done += 1;
                self.set_round(&status);
            }
        }

        status.running = false;
        if let Some(err) = &first_err {
            status.error = format!("{} {err}", err.code());
        }
        self.set_round(&status);
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

/// 给退避加上 ±25% 的抖动, 避免多个账号/多台设备在服务端恢复的同一刻齐步重连。
fn jitter(d: Duration) -> Duration {
    let spread = d.as_secs_f64() * 0.25;
    Duration::from_secs_f64(d.as_secs_f64() - spread + fastrand::f64() * 2.0 * spread)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_jitter_bounds() {
        for _ in 0..100 {
            let d = jitter(Duration::from_secs(4));
            assert!(
                d >= Duration::from_secs(3) && d <= Duration::from_secs(5),
                "{d:?}"
            );
        }
    }
}
