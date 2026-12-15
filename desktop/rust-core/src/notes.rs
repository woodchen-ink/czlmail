//! 本地优先的 Markdown 笔记库。
//!
//! 原文存在独立的 `notes.db` (FULL 同步): 那是用户写的原稿, 不是可以重新拉取的缓存。
//! 远端是个人账号 FileNode 的 `Notes` 目录, 写入一律带 `ifInState` 条件; 冲突不覆盖,
//! 两边都留着由界面并排对比。设计与限制见 `docs/notes-v1-requirements-and-design.md`。
//!
//! 库文件与 Go 版共用: 两张表的建表语句与记录的 JSON 格式逐字照 Go。
//!
//! 并发: 本地编辑与同步共用一把编辑锁 (`inner`), 网络请求从不持有它; 同一时间只跑一轮同步
//! (`sync`, 同时守着同步专用的远端视图)。SQLite 接口是同步的, 每次只写一两条记录。

mod attachments;
mod conflict;
mod edit;
mod error;
mod export;
mod failure;
mod ids;
mod journal;
mod link;
mod model;
mod moving;
mod preview;
mod remote;
mod search;
mod sniff;
mod sync;
mod text;
mod trash;

#[cfg(test)]
mod testing;

/// 测试用的内存远端 (有一个 id 为 `root` 的目录), 给 App 层的测试绑定笔记库用。
#[cfg(test)]
pub(crate) fn testing_remote() -> Arc<dyn Remote> {
    testing::FakeRemote::new()
}

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use tokio::sync::{OwnedRwLockReadGuard, RwLock};

pub use attachments::{AttachmentResult, ImportResult, ImportedFile};
pub use error::{NoteError, NoteResult};
pub use failure::{
    FAIL_FORBIDDEN, FAIL_MISSING, FAIL_QUOTA, FAIL_REJECTED, FAIL_TEMPORARY, FAIL_TOO_LARGE,
    Problem,
};
pub use journal::{expand_template, format_date};
pub use model::{Config, Diff, Edit, Entry, MAX_ATTACHMENT, MAX_TEXT, Node, Snapshot, Vault};
pub use preview::preview_type;
pub use remote::{Changer, Delta, Inspector, Remote};
pub use sync::Round;

use error::storage;
use failure::RemoteFailure;
use ids::go_json;
use sync::RemoteView;

/// 记录有变化时通知界面 (只是一个信号, 不经事件总线发送任何笔记内容)。
pub type ChangeListener = Box<dyn Fn() + Send + Sync>;

/// 一个登录 (服务器 + 用户) 的笔记服务。
pub struct Service {
    inner: Mutex<Inner>,
    /// MCP 调用持读锁; 改权限要等进行中的调用结束。
    access: Arc<RwLock<()>>,
    /// 同一时间只跑一轮同步; 远端视图只归同步使用。
    sync: tokio::sync::Mutex<HashMap<String, RemoteView>>,
    /// 库目录; 附件按内容寻址存在 `blobs/` 下。
    root: PathBuf,
}

/// 编辑锁守着的全部状态。调用这里的方法时调用方已持锁。
struct Inner {
    db: Connection,
    config: Config,
    vaults: HashMap<String, Vault>,
    entries: HashMap<String, Entry>,
    remote: Option<Arc<dyn Remote>>,
    changed: Option<ChangeListener>,
    /// 下载失败、本地还没有对应条目的远端文件, 按远端 id 记。
    remote_fail: HashMap<String, RemoteFailure>,
}

/// MCP 调用期间持有的许可; 丢弃即释放。
pub struct McpPermit {
    _guard: OwnedRwLockReadGuard<()>,
}

const BUSY_TIMEOUT: Duration = Duration::from_millis(5000);

impl Service {
    /// 恢复本地持久的覆盖层, 不连接任何远端账号。
    pub fn open(root: &Path, changed: Option<ChangeListener>) -> NoteResult<Self> {
        create_private_dir(root)?;
        let db = Connection::open(root.join("notes.db")).map_err(storage)?;
        db.busy_timeout(BUSY_TIMEOUT).map_err(storage)?;
        db.pragma_update(None, "journal_mode", "WAL")
            .map_err(storage)?;
        db.pragma_update(None, "synchronous", "FULL")
            .map_err(storage)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS records (kind TEXT NOT NULL,id TEXT NOT NULL,value TEXT NOT NULL,PRIMARY KEY(kind,id)); CREATE TABLE IF NOT EXISTS requests (key TEXT PRIMARY KEY, digest TEXT NOT NULL, result TEXT NOT NULL);",
        )
        .map_err(storage)?;
        let mut config = Config::initial();
        let mut vaults = HashMap::new();
        let mut entries = HashMap::new();
        {
            let mut stmt = db
                .prepare("SELECT kind,id,value FROM records")
                .map_err(storage)?;
            let mut rows = stmt.query([]).map_err(storage)?;
            while let Some(row) = rows.next().map_err(storage)? {
                let kind: String = row.get(0).map_err(storage)?;
                let id: String = row.get(1).map_err(storage)?;
                let value: String = row.get(2).map_err(storage)?;
                match kind.as_str() {
                    "config" => config = Config::from_record(&value).map_err(storage)?,
                    "vault" => {
                        vaults.insert(id, serde_json::from_str(&value).map_err(storage)?);
                    }
                    "entry" => {
                        entries.insert(id, serde_json::from_str(&value).map_err(storage)?);
                    }
                    _ => {}
                }
            }
        }
        Ok(Self {
            inner: Mutex::new(Inner {
                db,
                config,
                vaults,
                entries,
                remote: None,
                changed,
                remote_fail: HashMap::new(),
            }),
            access: Arc::new(RwLock::new(())),
            sync: tokio::sync::Mutex::new(HashMap::new()),
            root: root.to_path_buf(),
        })
    }

    /// 换上会话的远端; `None` 时完全离线编辑。
    pub fn set_remote(&self, remote: Option<Arc<dyn Remote>>) {
        self.lock().remote = remote;
    }

    /// 本机的模块与 MCP 开关。
    pub fn config(&self) -> Config {
        self.lock().config
    }

    /// 在这次调用结束前固定住权限; 关闭权限要等进行中的调用结束。
    pub async fn acquire_mcp(&self, write: bool) -> NoteResult<McpPermit> {
        let guard = Arc::clone(&self.access).read_owned().await;
        let c = self.config();
        if !c.enabled {
            return Err(NoteError::Disabled);
        }
        if !c.allow_read || write && !c.allow_write {
            return Err(NoteError::Forbidden);
        }
        Ok(McpPermit { _guard: guard })
    }

    /// 先落库再通知界面; 已保存的数据不动。
    pub async fn configure(&self, c: Config) -> NoteResult<()> {
        let _gate = self.access.write().await;
        let mut g = self.lock();
        g.put("config", "settings", &c)?;
        g.config = c;
        g.notify();
        Ok(())
    }

    /// 持锁线程 panic 后状态仍是一致的 (每次修改都是先落库再改内存), 所以中毒的锁照常取用。
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Inner {
    /// 通知界面版本变了。
    fn notify(&self) {
        if let Some(changed) = &self.changed {
            changed();
        }
    }

    /// 原子地持久化一条记录; 调用方只在成功后更新内存。
    fn put<T: Serialize + ?Sized>(&self, kind: &str, id: &str, value: &T) -> NoteResult<()> {
        let data = go_json(value)?;
        self.db
            .execute(
                "INSERT INTO records(kind,id,value) VALUES(?,?,?) ON CONFLICT(kind,id) DO UPDATE SET value=excluded.value",
                params![kind, id, data],
            )
            .map_err(storage)?;
        Ok(())
    }

    /// 在一个事务里保存这次编辑与 (可选的) 幂等响应。
    fn commit(&mut self, e: Entry, key: &str, digest: &str) -> NoteResult<()> {
        let data = go_json(&e)?;
        let tx = self.db.transaction().map_err(storage)?;
        tx.execute(
            "INSERT INTO records(kind,id,value) VALUES('entry',?,?) ON CONFLICT(kind,id) DO UPDATE SET value=excluded.value",
            params![e.id, data],
        )
        .map_err(storage)?;
        if !key.is_empty() {
            tx.execute(
                "INSERT INTO requests(key,digest,result) VALUES(?,?,?)",
                params![key, digest, data],
            )
            .map_err(storage)?;
        }
        tx.commit().map_err(storage)?;
        self.entries.insert(e.id.clone(), e);
        self.notify();
        Ok(())
    }

    /// 重试返回最初接受的响应; 同一个键换了内容不能改动新数据。
    fn retry(&self, key: &str, digest: &str) -> NoteResult<Option<Entry>> {
        if key.is_empty() {
            return Ok(None);
        }
        let found: Option<(String, String)> = self
            .db
            .query_row(
                "SELECT digest,result FROM requests WHERE key=?",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(storage)?;
        let Some((hash, data)) = found else {
            return Ok(None);
        };
        if hash != digest {
            return Err(NoteError::Invalid);
        }
        serde_json::from_str(&data).map(Some).map_err(storage)
    }

    /// 保存同步核对的结果, 出错时本地版本保持不变。
    fn save_entry(&mut self, e: Entry) -> NoteResult<()> {
        self.put("entry", &e.id, &e)?;
        self.entries.insert(e.id.clone(), e);
        self.notify();
        Ok(())
    }
}

#[cfg(unix)]
fn create_private_dir(path: &Path) -> NoteResult<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(storage)
}

#[cfg(not(unix))]
fn create_private_dir(path: &Path) -> NoteResult<()> {
    std::fs::create_dir_all(path).map_err(storage)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::testing::{Device, FakeRemote, must_sync, vault_id};
    use super::*;

    /// TestTwoDevices: 干净的一方自动拉取, 两边都改了成为冲突, 并能实时比较。
    #[tokio::test]
    async fn two_devices() {
        let r = FakeRemote::new();
        let a = Device::bound(r.clone()).await;
        let b = Device::bound(r.clone()).await;
        let (av, bv) = (vault_id(&a), vault_id(&b));
        let note = a
            .create(
                Edit {
                    vault_id: av.clone(),
                    name: "中文".into(),
                    content: "first".into(),
                    ..Edit::default()
                },
                false,
            )
            .unwrap();
        must_sync(&a).await;
        must_sync(&b).await;
        let list = b.list(&bv, "", "", false).unwrap();
        assert_eq!(list.len(), 1, "got {} notes", list.len());
        let mut bn = b.read(&bv, &list[0].id).unwrap();
        assert_eq!(bn.content, "first", "initial pull");
        let an = a.read(&av, &note.id).unwrap();
        a.update(Edit {
            vault_id: av.clone(),
            id: an.id.clone(),
            expected_revision: an.revision,
            content: "from A".into(),
            ..Edit::default()
        })
        .unwrap();
        must_sync(&a).await;
        must_sync(&b).await;
        bn = b.read(&bv, &bn.id).unwrap();
        assert_eq!(bn.content, "from A", "clean B did not pull A");
        let an = a.read(&av, &note.id).unwrap();
        a.update(Edit {
            vault_id: av.clone(),
            id: an.id.clone(),
            expected_revision: an.revision,
            content: "A again".into(),
            ..Edit::default()
        })
        .unwrap();
        b.update(Edit {
            vault_id: bv.clone(),
            id: bn.id.clone(),
            expected_revision: bn.revision,
            content: "B local".into(),
            ..Edit::default()
        })
        .unwrap();
        must_sync(&a).await;
        must_sync(&b).await;
        bn = b.read(&bv, &bn.id).unwrap();
        assert!(
            bn.status == "conflict" && bn.content == "B local" && bn.remote_content == "A again",
            "lost side: {bn:?}"
        );
        let d = b.compare(&bv, &bn.id).await.unwrap();
        assert!(!d.stale && d.remote_content == "A again", "diff {d:?}");
    }

    /// TestPullRace: 下载期间接受的输入不会被下载结果覆盖。
    #[tokio::test]
    async fn pull_race() {
        let r = FakeRemote::new();
        let s = Device::bound(r.clone()).await;
        let v = vault_id(&s);
        let n = s
            .create(
                Edit {
                    vault_id: v.clone(),
                    name: "race".into(),
                    content: "old".into(),
                    ..Edit::default()
                },
                false,
            )
            .unwrap();
        must_sync(&s).await;
        let n = s.read(&v, &n.id).unwrap();
        let mut remote = r.node(&n.remote_id).unwrap();
        remote.blob_id = r.upload("a", b"remote").await.unwrap();
        let snap = r.snapshot("a").await.unwrap();
        r.set("a", &snap.state, &remote.id.clone(), remote)
            .await
            .unwrap();
        let service = Arc::clone(&s.service);
        let (vault, id, revision) = (v.clone(), n.id.clone(), n.revision);
        r.on_download(Box::new(move || {
            service
                .update(Edit {
                    vault_id: vault,
                    id,
                    expected_revision: revision,
                    content: "typing".into(),
                    ..Edit::default()
                })
                .unwrap();
        }));
        let _ = s.sync().await;
        let got = s.read(&v, &n.id).unwrap();
        assert_eq!(got.content, "typing", "download overwrote input");
    }

    /// TestPersistenceGateAndRetry: 原稿持久、开关生效、幂等创建跨重启不重复。
    #[tokio::test]
    async fn persistence_gate_and_retry() {
        let dir = tempfile::tempdir().unwrap();
        let s = Service::open(dir.path(), None).unwrap();
        let r = FakeRemote::new();
        s.set_remote(Some(r.clone()));
        let v = s.bind("a", "root").await.unwrap();
        let input = Edit {
            vault_id: v.id.clone(),
            name: "one".into(),
            content: "untouched\n".into(),
            idempotency_key: "request".into(),
            ..Edit::default()
        };
        let n = s.create(input.clone(), false).unwrap();
        let again = s.create(input.clone(), false).unwrap();
        assert_eq!(again.id, n.id, "duplicate create");
        s.configure(Config::default()).await.unwrap();
        assert_eq!(
            s.read(&v.id, &n.id),
            Err(NoteError::Disabled),
            "gate bypass"
        );
        drop(s);
        let s = Service::open(dir.path(), None).unwrap();
        assert!(!s.config().enabled, "lost config");
        s.configure(Config {
            enabled: true,
            allow_read: true,
            allow_write: false,
        })
        .await
        .unwrap();
        let got = s.read(&v.id, &n.id).unwrap();
        assert_eq!(got.content, input.content, "lost offline content");
        let stale = s.update(Edit {
            vault_id: v.id.clone(),
            id: n.id.clone(),
            content: "stale".into(),
            expected_revision: 0,
            ..Edit::default()
        });
        assert_eq!(stale, Err(NoteError::Revision), "stale write accepted");
    }

    /// TestImportAndAttachments: 保留原始字节, 禁止越出库目录的路径。
    #[tokio::test]
    async fn import_and_attachments() {
        let s = Device::bound(FakeRemote::new()).await;
        let v = vault_id(&s);
        let files = vec![
            ImportedFile {
                path: "公司/资料.md".into(),
                data: "![图](assets/图.png)\n".into(),
            },
            ImportedFile {
                path: "公司/assets/图.png".into(),
                data: b"image bytes".to_vec(),
            },
        ];
        let out = s.import(&v, &files).unwrap();
        assert_eq!(out.imported, 2, "{out:?}");
        let out = s.import(&v, &files).unwrap();
        assert_eq!(out.skipped, 2, "{out:?}");
        let list = s.list(&v, "", "资料", false).unwrap();
        assert_eq!(list.len(), 1, "{list:?}");
        let (data, _) = s
            .attachment(&v, &list[0].id, "assets/图.png")
            .await
            .unwrap();
        assert_eq!(data, b"image bytes", "attachment");
        let traversal = s.import(
            &v,
            &[ImportedFile {
                path: "../../secret.md".into(),
                data: b"bad".to_vec(),
            }],
        );
        assert_eq!(traversal.unwrap_err(), NoteError::Invalid, "traversal");
        assert!(
            s.attachment(&v, &list[0].id, "../../secret").await.is_err(),
            "attachment escape"
        );
        must_sync(&s).await;
    }

    /// TestPermissionChangeDrainsCalls: 关闭权限有明确的完成边界。
    #[tokio::test]
    async fn permission_change_drains_calls() {
        let dir = tempfile::tempdir().unwrap();
        let s = Arc::new(Service::open(dir.path(), None).unwrap());
        s.configure(Config {
            enabled: true,
            allow_read: true,
            allow_write: true,
        })
        .await
        .unwrap();
        let release = s.acquire_mcp(true).await.unwrap();
        let other = Arc::clone(&s);
        let done = tokio::spawn(async move {
            other
                .configure(Config {
                    enabled: true,
                    allow_read: true,
                    allow_write: false,
                })
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            !done.is_finished(),
            "permission change completed before active write drained"
        );
        drop(release);
        done.await.unwrap().unwrap();
        assert!(
            matches!(s.acquire_mcp(true).await, Err(NoteError::Forbidden)),
            "write accepted after permission was disabled"
        );
    }

    /// 新建 Notes 时网盘里别的文件刚好变了 (state 不符): 重读再建, 不把整个网盘的版本变化报成失败。
    #[tokio::test]
    async fn bind_retries_when_drive_state_changes() {
        let dir = tempfile::tempdir().unwrap();
        let s = Service::open(dir.path(), None).unwrap();
        let fake = FakeRemote::new();
        fake.destroy("root");
        let r = crate::notes::testing::FlakyRemote::new(fake.clone());
        {
            let mut k = r.knobs();
            k.set_err = Some(NoteError::StateChanged);
            k.set_err_name = "Notes".into();
        }
        s.set_remote(Some(r.clone()));
        let v = s.bind("a", "").await.unwrap();
        assert_eq!(v.name, "Notes");
        assert!(fake.node(&v.root_id).is_some_and(|n| n.directory));
        assert_eq!(r.knobs().sets.get("Notes"), Some(&2));
    }

    /// 同步与远端调用的 future 能交给多线程运行时。
    #[test]
    fn futures_are_send() {
        fn send<T: Send>(_: &T) {}
        let dir = tempfile::tempdir().unwrap();
        let s = Service::open(dir.path(), None).unwrap();
        send(&s.sync());
        send(&s.sync_now());
        send(&s.bind("a", ""));
        send(&s.compare("v", "id"));
        send(&s.export("v", dir.path()));
    }
}
