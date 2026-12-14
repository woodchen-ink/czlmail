//! 测试用的内存远端与设备 (Go 版 notes_test.go / sync_failure_test.go 里的 fakeRemote、
//! flakyRemote、incrementalRemote)。它们实现真实的 state 前提与不可变 blob, 两台设备的用例可以确定地重现。

use std::{
    collections::HashMap,
    ops::Deref,
    sync::{Arc, Mutex, MutexGuard},
};

use async_trait::async_trait;

use super::{
    Delta, Edit, Entry, Node, NoteError, NoteResult, Remote, Service, Snapshot,
    ids::digest_text,
    remote::{Changer, Inspector},
};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

pub(super) struct FakeState {
    pub(super) state: i64,
    pub(super) nodes: HashMap<String, Node>,
    pub(super) blobs: HashMap<String, Vec<u8>>,
    next: i64,
}

type Hook = Box<dyn FnOnce() + Send>;

/// fakeRemote: 真实的 state 前提与不可变 blob。
pub(super) struct FakeRemote {
    inner: Mutex<FakeState>,
    on_download: Mutex<Option<Hook>>,
}

impl FakeRemote {
    pub(super) fn new() -> Arc<Self> {
        let root = Node {
            id: "root".into(),
            name: "Notes".into(),
            directory: true,
            ..Node::default()
        };
        Arc::new(Self {
            inner: Mutex::new(FakeState {
                state: 1,
                nodes: HashMap::from([("root".to_string(), root)]),
                blobs: HashMap::new(),
                next: 0,
            }),
            on_download: Mutex::new(None),
        })
    }

    /// 直接改服务器上的数据 (Go 测试里的 `r.mu.Lock()` 段)。
    pub(super) fn state(&self) -> MutexGuard<'_, FakeState> {
        lock(&self.inner)
    }

    pub(super) fn node(&self, id: &str) -> Option<Node> {
        self.state().nodes.get(id).cloned()
    }

    /// 在别处删掉一个节点。
    pub(super) fn destroy(&self, id: &str) {
        let mut st = self.state();
        st.nodes.remove(id);
        st.state += 1;
    }

    /// 下一次下载返回前执行一次。
    pub(super) fn on_download(&self, hook: Hook) {
        *lock(&self.on_download) = Some(hook);
    }

    /// 服务器上各名字出现的次数。
    pub(super) fn names(&self) -> HashMap<String, usize> {
        let mut out = HashMap::new();
        for n in self.state().nodes.values() {
            *out.entry(n.name.clone()).or_default() += 1;
        }
        out
    }

    fn listing(&self) -> Snapshot {
        let st = self.state();
        Snapshot {
            state: st.state.to_string(),
            nodes: st.nodes.values().cloned().collect(),
        }
    }
}

#[async_trait]
impl Remote for FakeRemote {
    async fn snapshot(&self, _account: &str) -> NoteResult<Snapshot> {
        Ok(self.listing())
    }

    async fn download(&self, _account: &str, blob: &str, _limit: usize) -> NoteResult<Vec<u8>> {
        let data = self.state().blobs.get(blob).cloned().unwrap_or_default();
        let hook = lock(&self.on_download).take();
        if let Some(hook) = hook {
            hook();
        }
        Ok(data)
    }

    async fn upload(&self, _account: &str, data: &[u8]) -> NoteResult<String> {
        let id = digest_text(&String::from_utf8_lossy(data));
        self.state().blobs.insert(id.clone(), data.to_vec());
        Ok(id)
    }

    async fn set(&self, _account: &str, state: &str, id: &str, mut n: Node) -> NoteResult<Node> {
        let mut st = self.state();
        if state != st.state.to_string() {
            return Err(NoteError::StateChanged);
        }
        let id = if id.is_empty() {
            st.next += 1;
            format!("node{}", st.next)
        } else {
            if n.blob_id.is_empty() {
                n.blob_id = st
                    .nodes
                    .get(id)
                    .map(|old| old.blob_id.clone())
                    .unwrap_or_default();
            }
            id.to_string()
        };
        n.id = id.clone();
        st.nodes.insert(id, n.clone());
        st.state += 1;
        Ok(n)
    }
}

/// flakyRemote 的开关: 真实服务器与网络会出的各种失败。
#[derive(Default)]
pub(super) struct Knobs {
    /// Set 拒绝这个名字, 像服务器不认这个对象。
    pub(super) reject_name: String,
    /// 下一次 Set 返回的错误。
    pub(super) set_err: Option<NoteError>,
    /// 与 set_err 一起: 只有这个名字的 Set 拿到它。
    pub(super) set_err_name: String,
    /// 与 set_err 一起: 写入其实生效了, 服务器还换了 blob 名。
    pub(super) apply_lost: bool,
    /// 设置期间每次 Upload 都返回它。
    pub(super) upload_err: Option<NoteError>,
    /// 内容是这段文字的 blob 下载失败。
    pub(super) download_fail: String,
    pub(super) sets: HashMap<String, usize>,
    pub(super) uploads: usize,
    pub(super) snapshots: usize,
    history: HashMap<String, HashMap<String, Node>>,
}

pub(super) struct FlakyRemote {
    pub(super) fake: Arc<FakeRemote>,
    knobs: Mutex<Knobs>,
}

impl FlakyRemote {
    pub(super) fn new(fake: Arc<FakeRemote>) -> Arc<Self> {
        Arc::new(Self {
            fake,
            knobs: Mutex::new(Knobs::default()),
        })
    }

    pub(super) fn knobs(&self) -> MutexGuard<'_, Knobs> {
        lock(&self.knobs)
    }

    fn remember(&self, snap: &Snapshot) {
        let nodes = snap
            .nodes
            .iter()
            .map(|n| (n.id.clone(), n.clone()))
            .collect();
        self.knobs().history.insert(snap.state.clone(), nodes);
    }
}

#[async_trait]
impl Remote for FlakyRemote {
    async fn snapshot(&self, account: &str) -> NoteResult<Snapshot> {
        self.knobs().snapshots += 1;
        let snap = self.fake.snapshot(account).await?;
        self.remember(&snap);
        Ok(snap)
    }

    async fn download(&self, account: &str, blob: &str, limit: usize) -> NoteResult<Vec<u8>> {
        let data = self.fake.download(account, blob, limit).await?;
        let fail = self.knobs().download_fail.clone();
        if !fail.is_empty() && data == fail.as_bytes() {
            return Err(NoteError::Unavailable);
        }
        Ok(data)
    }

    async fn upload(&self, account: &str, data: &[u8]) -> NoteResult<String> {
        {
            let mut k = self.knobs();
            if let Some(err) = &k.upload_err {
                return Err(err.clone());
            }
            k.uploads += 1;
        }
        self.fake.upload(account, data).await
    }

    async fn set(&self, account: &str, state: &str, id: &str, mut n: Node) -> NoteResult<Node> {
        let lost = {
            let mut k = self.knobs();
            *k.sets.entry(n.name.clone()).or_default() += 1;
            if !k.reject_name.is_empty() && n.name == k.reject_name {
                return Err(NoteError::Rejected(
                    "invalidProperties: Invalid property. (type)".into(),
                ));
            }
            if k.set_err.is_some() && (k.set_err_name.is_empty() || n.name == k.set_err_name) {
                k.set_err.take().map(|err| (err, k.apply_lost))
            } else {
                None
            }
        };
        let Some((err, apply)) = lost else {
            return self.fake.set(account, state, id, n).await;
        };
        if apply {
            if !n.blob_id.is_empty() {
                // 服务器在 blob 挂到节点上之后用自己的标识存它。
                let kept = format!("kept-{}", n.blob_id);
                {
                    let mut st = self.fake.state();
                    let data = st.blobs.get(&n.blob_id).cloned().unwrap_or_default();
                    st.blobs.insert(kept.clone(), data);
                }
                n.blob_id = kept;
            }
            let _ = self.fake.set(account, state, id, n).await;
        }
        Err(err)
    }
}

/// incrementalRemote: 加上 Changes 与 Inspect; 单用 FlakyRemote 走整表列出的退路。
pub(super) struct IncrementalRemote(pub(super) Arc<FlakyRemote>);

#[async_trait]
impl Remote for IncrementalRemote {
    async fn snapshot(&self, account: &str) -> NoteResult<Snapshot> {
        self.0.snapshot(account).await
    }

    async fn download(&self, account: &str, blob: &str, limit: usize) -> NoteResult<Vec<u8>> {
        self.0.download(account, blob, limit).await
    }

    async fn upload(&self, account: &str, data: &[u8]) -> NoteResult<String> {
        self.0.upload(account, data).await
    }

    async fn set(&self, account: &str, state: &str, id: &str, n: Node) -> NoteResult<Node> {
        self.0.set(account, state, id, n).await
    }

    fn changer(&self) -> Option<&dyn Changer> {
        Some(self)
    }

    fn inspector(&self) -> Option<&dyn Inspector> {
        Some(self)
    }
}

#[async_trait]
impl Changer for IncrementalRemote {
    async fn changes(&self, _account: &str, since: &str) -> NoteResult<Delta> {
        let Some(old) = self.0.knobs().history.get(since).cloned() else {
            return Err(NoteError::Unavailable);
        };
        let snap = self.0.fake.listing();
        self.0.remember(&snap);
        let now: HashMap<String, Node> = snap
            .nodes
            .iter()
            .map(|n| (n.id.clone(), n.clone()))
            .collect();
        let mut d = Delta {
            state: snap.state,
            ..Delta::default()
        };
        for (id, n) in &now {
            if old.get(id) != Some(n) {
                d.changed.push(n.clone());
            }
        }
        for id in old.keys() {
            if !now.contains_key(id) {
                d.destroyed.push(id.clone());
            }
        }
        Ok(d)
    }
}

#[async_trait]
impl Inspector for IncrementalRemote {
    /// 像真实的传输层那样, 每次写入前读一个对象与 state。
    async fn inspect(&self, _account: &str, id: &str) -> NoteResult<Snapshot> {
        let snap = self.0.fake.listing();
        Ok(Snapshot {
            state: snap.state,
            nodes: snap.nodes.into_iter().filter(|n| n.id == id).collect(),
        })
    }
}

/// 一台设备: 自己的库目录与服务。
pub(super) struct Device {
    pub(super) service: Arc<Service>,
    _dir: tempfile::TempDir,
}

impl Deref for Device {
    type Target = Service;
    fn deref(&self) -> &Service {
        &self.service
    }
}

impl Device {
    /// testService: 新设备绑定到已有的远端笔记库。
    pub(super) async fn bound(r: Arc<dyn Remote>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let service = Service::open(&dir.path().join("library"), None).unwrap();
        service.set_remote(Some(r));
        service.bind("a", "root").await.unwrap();
        Self {
            service: Arc::new(service),
            _dir: dir,
        }
    }

    /// flakyService: 先用内存远端绑定, 再换成会出错的包装。
    pub(super) async fn flaky() -> (Self, Arc<FlakyRemote>, String) {
        let fake = FakeRemote::new();
        let s = Self::bound(fake.clone()).await;
        let r = FlakyRemote::new(fake);
        s.set_remote(Some(r.clone()));
        let v = vault_id(&s);
        (s, r, v)
    }
}

pub(super) fn vault_id(s: &Service) -> String {
    s.vaults().unwrap()[0].id.clone()
}

pub(super) async fn must_sync(s: &Service) {
    for _ in 0..4 {
        s.sync().await.unwrap();
    }
}

/// rounds: 像调度器那样跑几轮, 不管退避期限; 返回最后一轮的结果。
pub(super) async fn rounds(s: &Service, n: usize) -> NoteResult<()> {
    let mut last = Ok(());
    for _ in 0..n {
        last = s.sync_round(false).await.map(|_| ());
    }
    last
}

pub(super) fn must_create(
    s: &Service,
    vault: &str,
    parent: &str,
    name: &str,
    content: &str,
    directory: bool,
) -> Entry {
    s.create(
        Edit {
            vault_id: vault.into(),
            parent_id: parent.into(),
            name: name.into(),
            content: content.into(),
            ..Edit::default()
        },
        directory,
    )
    .unwrap()
}

pub(super) fn must_read(s: &Service, vault: &str, id: &str) -> Entry {
    s.read(vault, id).unwrap()
}

/// 带内容的更新, 期望版本取当前的。
pub(super) fn must_update(s: &Service, vault: &str, id: &str, content: &str) -> Entry {
    let cur = must_read(s, vault, id);
    s.update(Edit {
        vault_id: vault.into(),
        id: id.into(),
        expected_revision: cur.revision,
        content: content.into(),
        ..Edit::default()
    })
    .unwrap()
}

/// childNames: parent 下活着的条目按名字, 每条读完整内容。
pub(super) fn child_names(s: &Service, vault: &str, parent: &str) -> HashMap<String, Entry> {
    s.list(vault, parent, "", false)
        .unwrap()
        .into_iter()
        .map(|e| (e.name.clone(), must_read(s, vault, &e.id)))
        .collect()
}

/// 排好序的名字。
pub(super) fn keys(m: &HashMap<String, Entry>) -> Vec<String> {
    let mut out: Vec<String> = m.keys().cloned().collect();
    out.sort();
    out
}
