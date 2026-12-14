//! 笔记的界面方法与同步调度 (Go `notes.go` / `api_notes.go`)。
//!
//! 笔记库是本地优先的 (`crate::notes`): 原稿在独立的 `notes.db` 里, 只跟主登录走,
//! 按「会话地址 + 用户名」分库, 换了人看不到上一个人的笔记。会话连上后 [`App::start_notes`]
//! 给笔记库挂上同步器作为远端, 并跑调度循环: 先拉后推、编辑等输入停下再传、远端变化与手动操作立即同步,
//! 每分钟兜底对账一次; 一轮没有进展时不立刻续跑, 卡住的条目不会让循环空转。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock},
    time::Duration,
};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::{
    sync::mpsc,
    task::AbortHandle,
    time::{Instant, sleep, sleep_until, timeout},
};

use super::{App, Args, LocalMethod, args::reply};
use crate::{
    AppResult,
    notes::{self, Config, Edit, ImportedFile, NoteError, Service},
    shell::DesktopHost,
    syncer::Syncer,
};

/// 笔记库有变化 (只是一个信号, 不带内容)。
pub(super) const EVENT_NOTES_CHANGED: &str = "notes:changed";
/// 笔记的本机开关变了, 参数是新的设置。
const EVENT_NOTES_CONFIG_CHANGED: &str = "notes:config-changed";

/// 输入停下这么久后上传。
const EDIT_QUIET: Duration = Duration::from_secs(3);
/// 但一次编辑最多压这么久。
const EDIT_LIMIT: Duration = Duration::from_secs(15);
/// 让一阵通知合并成一轮。
const SETTLE: Duration = Duration::from_millis(750);
/// 定时核对, 补上漏掉的推送。
const RECONCILE: Duration = Duration::from_secs(60);
/// 一轮的上限; 每次上传另有更短的限制。
const ROUND_LIMIT: Duration = Duration::from_secs(600);
/// 同步器停了 (会话换掉、退出) 时调度循环多久内察觉。
const STOP_POLL: Duration = Duration::from_millis(500);

/// 笔记的进程内状态 (Go 的 `noteState`): 按登录分开的笔记库, 与调度循环的唤醒通道。
#[derive(Default)]
pub(crate) struct NoteState {
    inner: Mutex<NoteInner>,
    /// 文件对话框 (导入、导出笔记库)。
    // 待接: App 级的宿主能力 (DesktopHost) 还没有统一的挂载点, 先由装载内核的一方经 `set_note_host` 挂上。
    host: RwLock<Option<Arc<dyn DesktopHost>>>,
}

#[derive(Default)]
struct NoteInner {
    services: HashMap<String, Arc<Service>>,
    /// 正在跑的调度循环的唤醒通道; 没有循环时为 `None`, 唤醒就丢弃。
    wake: Option<Wakers>,
    /// 每个调度循环的编号, 退出时只清自己的通道。
    generation: u64,
}

struct Wakers {
    generation: u64,
    /// 编辑: 等输入停下。
    edit: mpsc::Sender<()>,
    /// 其它一切 (远端变化、离开笔记、手动操作): 尽快。
    urgent: mpsc::Sender<()>,
}

impl NoteState {
    fn lock(&self) -> MutexGuard<'_, NoteInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn host(&self) -> Option<Arc<dyn DesktopHost>> {
        self.host
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

pub(super) fn method(name: &str) -> Option<LocalMethod> {
    Some(match name {
        "GetNoteConfig" => |a, _| reply(a.note_service()?.config()),
        "ListNoteVaults" => |a, _| reply(a.note_service()?.vaults()?),
        "ListNotes" => |a, args| {
            reply(a.note_service()?.list(
                &args.get::<Option<String>>(0)?.unwrap_or_default(),
                &args.get::<Option<String>>(1)?.unwrap_or_default(),
                &args.get::<Option<String>>(2)?.unwrap_or_default(),
                args.get::<Option<bool>>(3)?.unwrap_or_default(),
            )?)
        },
        "ReadNote" => |a, args| {
            reply(
                a.note_service()?
                    .read(&string_arg(args, 0)?, &string_arg(args, 1)?)?,
            )
        },
        "CreateNote" => |a, args| {
            let edit = edit_arg(args, 0)?;
            let directory = args.get::<Option<bool>>(1)?.unwrap_or_default();
            let e = a.note_service()?.create(edit, directory)?;
            // 新笔记通常马上改名; 按编辑等一等, 只传一次。
            a.wake_notes(false);
            reply(e)
        },
        "UpdateNote" => |a, args| {
            let e = a.note_service()?.update(edit_arg(args, 0)?)?;
            a.wake_notes(false);
            reply(e)
        },
        // 输入期间被替换掉的版本上敲的字: 这篇转成冲突, 输入不丢。
        "StashNote" => |a, args| reply(a.note_service()?.stash(edit_arg(args, 0)?)?),
        "MoveNote" => |a, args| {
            let e = a.note_service()?.move_entry(edit_arg(args, 0)?)?;
            a.wake_notes(true);
            reply(e)
        },
        // 只进回收站或恢复, 从不调 FileNode/destroy。
        "TrashNote" => |a, args| {
            let e = a.note_service()?.trash(
                &string_arg(args, 0)?,
                &string_arg(args, 1)?,
                args.get::<Option<i64>>(2)?.unwrap_or_default(),
                args.get::<Option<bool>>(3)?.unwrap_or_default(),
            )?;
            a.wake_notes(true);
            reply(e)
        },
        "ListNoteProblems" => |a, args| reply(a.note_service()?.problems(&string_arg(args, 0)?)?),
        "RetryNote" => |a, args| {
            a.note_service()?
                .retry(&string_arg(args, 0)?, &string_arg(args, 1)?)?;
            a.wake_notes(true);
            Ok(Value::Null)
        },
        // 界面离开一篇笔记时调: 排队的编辑立刻上传, 不等输入停下。
        "NudgeNotes" => |a, _| {
            a.wake_notes(true);
            Ok(Value::Null)
        },
        "ImportNoteFiles" => |a, args| {
            let files = args.get::<Option<Vec<ImportedFile>>>(1)?;
            reply(a.import_note_files(&string_arg(args, 0)?, &files.unwrap_or_default())?)
        },
        _ => return None,
    })
}

#[cfg(test)]
pub(super) const ASYNC_METHODS: &[&str] = &[
    "SetNoteConfig",
    "BindNoteVault",
    "CompareNote",
    "ResolveNote",
    "SyncNotes",
];

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "SetNoteConfig" => set_note_config(app, args).await,
        "BindNoteVault" => bind_note_vault(app, args).await,
        "CompareNote" => compare_note(app, args).await,
        "ResolveNote" => resolve_note(app, args).await,
        "SyncNotes" => sync_notes(app).await,
        _ => return None,
    })
}

/// 字符串参数; 界面传 `null` 按空串 (Go 绑定取零值)。
pub(super) fn string_arg(args: &Args, index: usize) -> AppResult<String> {
    Ok(args.get::<Option<String>>(index)?.unwrap_or_default())
}

fn edit_arg(args: &Args, index: usize) -> AppResult<Edit> {
    Ok(args.get::<Option<Edit>>(index)?.unwrap_or_default())
}

/// 笔记库的目录名: 会话地址与用户名的 SHA-256 (Go 版相同), 换了服务器或用户就是另一个库。
fn notes_key(endpoint: &str, username: &str) -> String {
    let sum = Sha256::digest(format!("{endpoint}\0{username}").as_bytes());
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

/// 同步器 (会话) 作为笔记库的远端。
fn remote_of(syncer: Arc<Syncer>) -> Arc<dyn notes::Remote> {
    syncer
}

impl App {
    /// 主登录的笔记库, 第一次用时打开 (Go 的 `noteService`)。与网络无关: 离线也能编辑。
    /// 缓存库没开好或主登录没配置时报 2205。
    pub(crate) fn note_service(&self) -> AppResult<Arc<Service>> {
        let (endpoint, username, ready) = {
            let st = self.read_state();
            (
                st.primary.cfg.session_endpoint.clone(),
                st.primary.cfg.username.clone(),
                st.store.is_some() && st.primary.cfg.configured(),
            )
        };
        if !ready {
            return Err(NoteError::Unavailable.into());
        }
        let key = notes_key(&endpoint, &username);
        let mut g = self.notes.lock();
        if let Some(service) = g.services.get(&key) {
            return Ok(Arc::clone(service));
        }
        let events = Arc::clone(&self.events);
        let changed: notes::ChangeListener =
            Box::new(move || events.emit(EVENT_NOTES_CHANGED, Vec::new()));
        let root = self.data_dir.join("notes").join(&key);
        // 打开库在笔记自己的锁里做, 同一个库不会被打开两次。
        let service = Arc::new(Service::open(&root, Some(changed))?);
        g.services.insert(key, Arc::clone(&service));
        Ok(service)
    }

    /// 挂上文件对话框等宿主能力 (导入、导出笔记库用)。
    pub(crate) fn set_note_host(&self, host: Arc<dyn DesktopHost>) {
        *self
            .notes
            .host
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(host);
    }

    /// 让调度循环尽快同步一轮 (Go 的 `wakeNotes`)。编辑 (`urgent` 为假) 等输入停下, 免得边写边传;
    /// 其它 (远端变化、离开笔记、手动操作、回到前台) 都是急的。请求会合并, 不会同时跑两个循环。
    /// 会话侧在网盘 (FileNode) 有变化时、移动端回到前台时调 `wake_notes(true)`。
    pub(crate) fn wake_notes(&self, urgent: bool) {
        let sender = {
            let g = self.notes.lock();
            g.wake.as_ref().map(|w| {
                if urgent {
                    w.urgent.clone()
                } else {
                    w.edit.clone()
                }
            })
        };
        if let Some(sender) = sender {
            let _ = sender.try_send(());
        }
    }

    /// 主登录的会话连上后调用 (Go `connect` 里的 `go a.runNotes`): 给笔记库挂上同步器作为远端,
    /// 在后台跑调度循环, 直到同步器停下 (会话换掉、退出) 或调用方中止返回的句柄。
    /// 笔记库打不开 (缓存库未就绪、没有配置) 时不启动, 返回 `None`。
    pub(crate) fn start_notes(self: &Arc<Self>, syncer: Arc<Syncer>) -> Option<AbortHandle> {
        let service = match self.note_service() {
            Ok(service) => service,
            Err(err) => {
                tracing::debug!(%err, "notes not started");
                return None;
            }
        };
        service.set_remote(Some(remote_of(Arc::clone(&syncer))));
        // 新版本也许能传出旧版本传不出的东西: 记下的失败重试一次。
        if let Err(err) = service.reset_failures_once(&self.version) {
            tracing::warn!(%err, "notes failure reset");
        }
        let (edit_tx, edit_rx) = mpsc::channel(1);
        let (urgent_tx, urgent_rx) = mpsc::channel(1);
        let generation = {
            let mut g = self.notes.lock();
            g.generation += 1;
            let generation = g.generation;
            g.wake = Some(Wakers {
                generation,
                edit: edit_tx,
                urgent: urgent_tx,
            });
            generation
        };
        let guard = WakeGuard {
            app: Arc::downgrade(self),
            generation,
        };
        let task = tokio::spawn(run_notes(service, syncer, edit_rx, urgent_rx, guard));
        Some(task.abort_handle())
    }

    /// 界面与 MCP 共用的导入: 不论成败都唤醒同步 (已导入的那些要上传)。
    pub(super) fn import_note_files(
        &self,
        vault: &str,
        files: &[ImportedFile],
    ) -> AppResult<notes::ImportResult> {
        let (result, outcome) = self.import_note_files_counted(vault, files)?;
        outcome?;
        Ok(result)
    }

    /// 同上, 中途失败时也给出已导入与跳过的数目。
    pub(super) fn import_note_files_counted(
        &self,
        vault: &str,
        files: &[ImportedFile],
    ) -> AppResult<(notes::ImportResult, Result<(), NoteError>)> {
        let service = self.note_service()?;
        let counted = service.import_counted(vault, files);
        self.wake_notes(true);
        Ok(counted)
    }
}

/// 调度循环退出 (含被中止) 时撤掉自己的唤醒通道; 已经换上新循环的不动。
struct WakeGuard {
    app: std::sync::Weak<App>,
    generation: u64,
}

impl Drop for WakeGuard {
    fn drop(&mut self) {
        if let Some(app) = self.app.upgrade() {
            let mut g = app.notes.lock();
            if g.wake.as_ref().map(|w| w.generation) == Some(self.generation) {
                g.wake = None;
            }
        }
    }
}

/// 同步器停下时返回。
async fn stopped(syncer: &Syncer) {
    while !syncer.stopped() {
        sleep(STOP_POLL).await;
    }
}

/// 调度循环 (Go 的 `runNotes`): 推送带来的变化与定时核对, 笔记界面隐藏时也照常跑。
async fn run_notes(
    service: Arc<Service>,
    syncer: Arc<Syncer>,
    mut edit: mpsc::Receiver<()>,
    mut urgent: mpsc::Receiver<()>,
    _guard: WakeGuard,
) {
    let mut next = Instant::now();
    loop {
        let delay = tokio::select! {
            () = stopped(&syncer) => return,
            Some(()) = edit.recv() => EDIT_QUIET,
            Some(()) = urgent.recv() => SETTLE,
            () = sleep_until(next) => Duration::ZERO,
        };
        // 等这一阵过去: 再来的编辑往后推 (有上限), 急的往前拉。
        let start = Instant::now();
        let mut due = start + delay;
        while Instant::now() < due {
            tokio::select! {
                () = stopped(&syncer) => return,
                () = sleep_until(due) => {}
                Some(()) = edit.recv() => {
                    due = due.max(Instant::now() + EDIT_QUIET).min(start + EDIT_LIMIT);
                }
                Some(()) = urgent.recv() => {
                    due = due.min(Instant::now() + SETTLE);
                }
            }
        }
        let mut pause = RECONCILE;
        if service.config().enabled {
            match timeout(ROUND_LIMIT, service.sync_round(false)).await {
                Err(_) => tracing::warn!("notes sync round timed out"),
                Ok((round, result)) => {
                    if syncer.stopped() {
                        return;
                    }
                    if let Err(err) = &result {
                        tracing::warn!(%err, "notes sync incomplete");
                    }
                    // 有实际进展才马上续跑; 没动的一轮等下一次变化、到期的重试或定时核对,
                    // 卡住的条目不会让循环空转。
                    if result.is_ok() && round.more {
                        pause = Duration::ZERO;
                    } else if round.retry_at > 0 {
                        let until = round.retry_at - jiff::Timestamp::now().as_millisecond();
                        let until = Duration::from_millis(u64::try_from(until).unwrap_or(0));
                        if until < pause {
                            pause = until.max(Duration::from_secs(1));
                        }
                    }
                }
            }
        }
        next = Instant::now() + pause;
    }
}

/// 写本机开关后通知界面, 再按新开关重启 MCP。
async fn set_note_config(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let config = args.get::<Option<Config>>(0)?.unwrap_or_default();
    let service = app.blocking(App::note_service).await?;
    service.configure(config).await?;
    app.emit(
        EVENT_NOTES_CONFIG_CHANGED,
        vec![serde_json::to_value(config).unwrap_or(Value::Null)],
    );
    app.wake_notes(true);
    // 待接: mcp.restart — Go 在这里 stopMCP, 开着 MCP (`mcpEnabled`) 时再 startMCP, 让笔记工具按新权限出现或消失。
    Ok(Value::Null)
}

/// 绑定个人账号里一个可写的目录作为笔记库。
async fn bind_note_vault(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let account = string_arg(args, 0)?;
    let root = string_arg(args, 1)?;
    let check = account.clone();
    let service = app
        .blocking(move |a| {
            let accounts = super::session::list_accounts(a)?;
            if !accounts
                .iter()
                .any(|acc| acc.id == check && acc.is_personal)
            {
                return Err(NoteError::Forbidden.into());
            }
            a.note_service()
        })
        .await?;
    let bound = timeout(Duration::from_secs(60), service.bind(&account, &root))
        .await
        .unwrap_or(Err(NoteError::Unavailable));
    app.wake_notes(true);
    reply(bound?)
}

/// 区分实时的远端差异与离线时缓存的差异。
async fn compare_note(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let (vault, id) = (string_arg(args, 0)?, string_arg(args, 1)?);
    let service = app.blocking(App::note_service).await?;
    let diff = timeout(Duration::from_secs(30), service.compare(&vault, &id))
        .await
        .unwrap_or(Err(NoteError::Unavailable))?;
    reply(diff)
}

/// 解决版本冲突前先存一份本机恢复副本。
async fn resolve_note(app: &Arc<App>, args: &Args) -> AppResult<Value> {
    let vault = string_arg(args, 0)?;
    let id = string_arg(args, 1)?;
    let revision = args.get::<Option<i64>>(2)?.unwrap_or_default();
    let remote_version = string_arg(args, 3)?;
    let strategy = string_arg(args, 4)?;
    let content = string_arg(args, 5)?;
    let service = app.blocking(App::note_service).await?;
    let resolved = timeout(
        Duration::from_secs(30),
        service.resolve(&vault, &id, revision, &remote_version, &strategy, &content),
    )
    .await
    .unwrap_or(Err(NoteError::Unavailable))?;
    app.wake_notes(true);
    reply(resolved)
}

/// 手动同步按钮: 等正在跑的那一轮, 失败的全部重试, 一直跑到没有进展, 返回还需要处理的条目数。
/// 整个账号的问题 (离线、未登录) 作为错误返回。
async fn sync_notes(app: &Arc<App>) -> AppResult<Value> {
    let service = app.blocking(App::note_service).await?;
    timeout(ROUND_LIMIT, service.sync_now())
        .await
        .unwrap_or(Err(NoteError::Unavailable))?;
    let vaults = service.vaults()?;
    let problems: i64 = vaults.iter().map(|v| v.problems).sum();
    reply(problems)
}

/// 测试用: 主登录 (密码登录) 配置好、缓存库开着的 App, 笔记库能打开。
#[cfg(test)]
pub(super) fn notes_app() -> crate::app::testing::TestApp {
    let t = crate::app::testing::TestApp::with_sign_ins(&[]);
    crate::config::AUTH_PASSWORD.clone_into(&mut t.app.write_state().primary.cfg.auth_method);
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::testing::TestApp;

    /// 连上假 JMAP 服务器的同步器 (个人账号 `a`, 能力由 `caps` 给出)。
    async fn syncer_for(
        t: &TestApp,
        caps: &[&str],
    ) -> (
        crate::jmaptest::Server,
        crate::jmaptest::Account,
        Arc<Syncer>,
    ) {
        use crate::jmaptest::{BasicAuth, Server};
        let srv = Server::new().await.unwrap();
        let user = srv.add_user("me@example", "pw");
        let acc = srv.add_account("a", "me@example", caps);
        user.grant(&acc, true);
        let client = crate::jmap::Client::connect(
            &srv.session_url(),
            Arc::new(BasicAuth::new("me@example", "pw")),
        )
        .await
        .unwrap();
        t.accounts(&[("a", true, true)]);
        (srv, acc, Arc::new(Syncer::new(client, t.store())))
    }

    /// 等到条件成立, 最多 10 秒。
    async fn eventually(mut ok: impl FnMut() -> bool) -> bool {
        for _ in 0..200 {
            if ok() {
                return true;
            }
            sleep(Duration::from_millis(50)).await;
        }
        false
    }

    /// 会话连上后调度循环给笔记库挂上远端: 绑定、新建、离开笔记时上传, 手动同步没有遗留问题;
    /// 同步器停下后循环退出, 唤醒通道撤掉。
    #[tokio::test]
    async fn scheduler_uploads_through_the_session() {
        let t = notes_app();
        let (_srv, acc, syncer) = syncer_for(&t, crate::jmaptest::ALL_CAPS).await;
        let handle = t.app.start_notes(Arc::clone(&syncer)).unwrap();
        let vault = t
            .app
            .call("BindNoteVault", vec!["a".into(), "".into()])
            .await
            .unwrap();
        assert_eq!(vault["name"], "Notes");
        let v = vault["id"].as_str().unwrap().to_owned();
        let note = t
            .app
            .call(
                "CreateNote",
                vec![
                    serde_json::json!({"vaultId": v, "name": "上传.md", "content": "hello"}),
                    false.into(),
                ],
            )
            .await
            .unwrap();
        assert_eq!(note["status"], "pending");
        t.app.call("NudgeNotes", vec![]).await.unwrap();
        let service = t.app.note_service().unwrap();
        let id = note["id"].as_str().unwrap().to_owned();
        assert!(
            eventually(|| service.read(&v, &id).is_ok_and(|e| e.status == "synced")).await,
            "note was not uploaded: {:?}",
            service.read(&v, &id)
        );
        let remote_id = service.read(&v, &id).unwrap().remote_id;
        assert_eq!(
            acc.object("FileNode", &remote_id).unwrap()["name"],
            "上传.md"
        );
        assert_eq!(
            t.app.call("SyncNotes", vec![]).await.unwrap(),
            serde_json::json!(0)
        );
        let problems = t
            .app
            .call("ListNoteProblems", vec![v.clone().into()])
            .await
            .unwrap();
        assert_eq!(problems, serde_json::json!([]));

        syncer.stop();
        assert!(
            eventually(|| t.app.notes.lock().wake.is_none()).await,
            "loop did not exit after the syncer stopped"
        );
        handle.abort();
    }

    /// 服务器明确没有文件存储: 绑定报 2280 (服务器不支持) 而不是 2205 (离线)。
    #[tokio::test]
    async fn bind_without_file_storage_is_unsupported() {
        let t = notes_app();
        let (_srv, _acc, syncer) = syncer_for(&t, crate::jmaptest::DEFAULT_CAPS).await;
        let handle = t.app.start_notes(syncer).unwrap();
        let err = t
            .app
            .call("BindNoteVault", vec!["a".into(), "".into()])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2280, "{err}");
        handle.abort();
    }

    #[tokio::test]
    async fn service_needs_a_configured_primary_sign_in() {
        let t = TestApp::new();
        let err = t.app.call("GetNoteConfig", vec![]).await.unwrap_err();
        assert_eq!(err.code, 2205);
        let t = notes_app();
        let got = t.app.call("GetNoteConfig", vec![]).await.unwrap();
        assert_eq!(
            got,
            serde_json::json!({"enabled": true, "allowRead": true, "allowWrite": false})
        );
        // 库按会话地址 + 用户名分开, 与 Go 的目录名相同。
        let key = notes_key("https://mail.example/jmap", "me@example");
        assert!(
            t.dir
                .path()
                .join("notes")
                .join(key)
                .join("notes.db")
                .exists()
        );
    }

    #[tokio::test]
    async fn set_note_config_emits_and_persists() {
        let t = notes_app();
        t.events.clear();
        t.app
            .call(
                "SetNoteConfig",
                vec![serde_json::json!({"enabled": true, "allowRead": null, "allowWrite": true})],
            )
            .await
            .unwrap();
        assert_eq!(
            t.events.names(),
            vec!["notes:changed", "notes:config-changed"]
        );
        let got = t.app.call("GetNoteConfig", vec![]).await.unwrap();
        assert_eq!(
            got,
            serde_json::json!({"enabled": true, "allowRead": false, "allowWrite": true})
        );
    }

    #[tokio::test]
    async fn vaults_and_notes_without_a_session() {
        let t = notes_app();
        assert_eq!(
            t.app.call("ListNoteVaults", vec![]).await.unwrap(),
            serde_json::json!([])
        );
        // 没有远端 (会话没连上) 时绑定报不可用; 不是个人账号的报无权限。
        t.accounts(&[("c", true, true), ("shared", false, false)]);
        let err = t
            .app
            .call("BindNoteVault", vec!["shared".into(), "".into()])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2207);
        let err = t
            .app
            .call("BindNoteVault", vec!["c".into(), "".into()])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2205);
        let err = t
            .app
            .call("ReadNote", vec!["v".into(), Value::Null])
            .await
            .unwrap_err();
        assert_eq!(err.code, 2204);
        // 没有调度循环时唤醒什么也不做。
        assert_eq!(t.app.call("NudgeNotes", vec![]).await.unwrap(), Value::Null);
        let err = t.app.call("SyncNotes", vec![]).await.unwrap_err();
        assert_eq!(err.code, 2205);
    }
}
