use std::{
    fmt::Write as _,
    fs::{self, File, FileTimes},
    io::{self, Write as _},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::SystemTime,
};

use sha2::{Digest, Sha256};

/// 默认容量上限。
pub const DEFAULT_MAX_BYTES: i64 = 500 << 20;

/// 缓存读写错误。Go 版这些错误只进日志 (清除失败由 App 层报 2240), 不直接给界面。
#[derive(Debug, thiserror::Error)]
pub enum ImgCacheError {
    #[error("invalid content type")]
    InvalidContentType,
    #[error("image cache io failed")]
    Io(#[from] io::Error),
}

/// 并发安全的磁盘缓存。
pub struct Cache {
    dir: PathBuf,
    max_bytes: i64,
    state: Mutex<State>,
}

struct State {
    size: i64,
    scanned: bool,
}

struct Entry {
    path: PathBuf,
    size: i64,
    modified: SystemTime,
}

impl Cache {
    /// 在 `dir` 下建缓存。目录按需创建。
    pub fn new(dir: impl Into<PathBuf>, max_bytes: i64) -> Self {
        Self {
            dir: dir.into(),
            max_bytes,
            state: Mutex::new(State {
                size: 0,
                scanned: false,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn path(&self, key: &str) -> PathBuf {
        let sum = Sha256::digest(key.as_bytes());
        let mut name = String::with_capacity(64);
        for b in sum.iter() {
            let _ = write!(name, "{b:02x}");
        }
        // 两级目录, 免得单个目录里堆几万个文件。
        let prefix = name.get(..2).unwrap_or_default().to_owned();
        self.dir.join(prefix).join(name)
    }

    /// 返回缓存的内容与类型。
    pub fn get(&self, key: &str) -> Option<(Vec<u8>, String)> {
        let p = self.path(key);
        let mut raw = fs::read(&p).ok()?;
        let nl = raw.iter().position(|&b| b == b'\n')?;
        let data = raw.split_off(nl + 1);
        raw.truncate(nl);
        let typ = String::from_utf8_lossy(&raw).into_owned();
        touch(&p);
        Some((data, typ))
    }

    /// 写入缓存, 超出容量时淘汰最久没用的。
    pub fn put(&self, key: &str, content_type: &str, data: &[u8]) -> Result<(), ImgCacheError> {
        if content_type.contains(['\r', '\n']) {
            return Err(ImgCacheError::InvalidContentType);
        }
        // 先统计再写: 首次统计放在写入之后, 新文件会被算两遍。
        self.scan(&mut self.lock());

        let p = self.path(key);
        let dir = p.parent().unwrap_or(&self.dir);
        create_dir(dir)?;
        let old = fs::metadata(&p).map_or(0, |m| len_i64(m.len()));
        // 先写临时文件再改名: 写到一半的文件不会被当成完整的图片读出去。
        // 失败时临时文件随 NamedTempFile 一起删掉。
        let mut tmp = tempfile::Builder::new()
            .prefix("")
            .suffix(".part")
            .tempfile_in(dir)?;
        {
            let mut w = io::BufWriter::new(tmp.as_file_mut());
            w.write_all(content_type.as_bytes())?;
            w.write_all(b"\n")?;
            w.write_all(data)?;
            w.flush()?;
        }
        tmp.persist(&p).map_err(|e| ImgCacheError::Io(e.error))?;

        let mut state = self.lock();
        state.size += len_i64(content_type.len() + 1 + data.len()) - old;
        if state.size > self.max_bytes {
            self.evict(&mut state);
        }
        Ok(())
    }

    /// 返回缓存占用的字节数。
    pub fn size(&self) -> i64 {
        let mut state = self.lock();
        state.scanned = false;
        self.scan(&mut state);
        state.size
    }

    /// 删除全部缓存。
    pub fn clear(&self) -> Result<(), ImgCacheError> {
        let mut state = self.lock();
        let result = match fs::remove_dir_all(&self.dir) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        };
        state.size = 0;
        state.scanned = true;
        if result.is_err() {
            // 个别文件被占用时不算失败, 重新统计剩下多少。
            state.scanned = false;
            self.scan(&mut state);
        }
        result.map_err(ImgCacheError::Io)
    }

    fn walk(&self) -> Vec<Entry> {
        let mut out = Vec::new();
        walk_dir(&self.dir, &mut out);
        out
    }

    /// 在首次使用时统计总量。调用方持锁。
    fn scan(&self, state: &mut State) {
        if state.scanned {
            return;
        }
        state.size = self.walk().iter().map(|e| e.size).sum();
        state.scanned = true;
    }

    /// 删到上限的 90%, 省得每写一张就淘汰一次。调用方持锁。
    fn evict(&self, state: &mut State) {
        let mut entries = self.walk();
        entries.sort_by_key(|e| e.modified);
        let mut total: i64 = entries.iter().map(|e| e.size).sum();
        let target = self.max_bytes / 10 * 9;
        for e in &entries {
            if total <= target {
                break;
            }
            if fs::remove_file(&e.path).is_ok() {
                total -= e.size;
            }
        }
        state.size = total;
    }
}

/// 刷新访问与修改时间 (同 Go 的 os.Chtimes), 失败不影响读取。
fn touch(p: &Path) {
    let now = SystemTime::now();
    if let Ok(f) = File::options().write(true).open(p) {
        let _ = f.set_times(FileTimes::new().set_accessed(now).set_modified(now));
    }
}

fn walk_dir(dir: &Path, out: &mut Vec<Entry>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            walk_dir(&entry.path(), out);
        } else if let Ok(modified) = meta.modified() {
            out.push(Entry {
                path: entry.path(),
                size: len_i64(meta.len()),
                modified,
            });
        }
    }
}

fn len_i64(n: impl TryInto<i64>) -> i64 {
    n.try_into().unwrap_or(i64::MAX)
}

#[cfg(unix)]
fn create_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(not(unix))]
fn create_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn test_put_get() {
        let dir = tempfile::tempdir().unwrap();
        let c = Cache::new(dir.path(), 1 << 20);
        assert!(c.get("a").is_none(), "empty cache hit");
        let data = b"\x89PNG\r\n\x1a\nrest\nwith newline";
        c.put("a", "image/png", data).unwrap();
        let (got, typ) = c.get("a").unwrap();
        assert_eq!(typ, "image/png");
        assert_eq!(got, data);
        assert_eq!(c.size(), len_i64("image/png".len() + 1 + data.len()));
        c.clear().unwrap();
        assert!(c.get("a").is_none(), "clear left data behind");
        assert_eq!(c.size(), 0);
    }

    #[test]
    fn test_evict_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let c = Cache::new(dir.path(), 1000);
        let blob = vec![b'x'; 300];
        let old = SystemTime::now() - Duration::from_secs(3600);
        for (i, k) in ["k1", "k2", "k3"].into_iter().enumerate() {
            c.put(k, "image/gif", &blob).unwrap();
            // 按写入顺序排出新旧, k1 最旧。
            let ts = old + Duration::from_secs(60 * i as u64);
            File::options()
                .write(true)
                .open(c.path(k))
                .unwrap()
                .set_times(FileTimes::new().set_accessed(ts).set_modified(ts))
                .unwrap();
        }
        // 读一次 k1, 它就变成最新的。
        c.get("k1");
        c.put("k4", "image/gif", &blob).unwrap();
        assert!(c.get("k2").is_none(), "k2 should be evicted first");
        assert!(c.get("k1").is_some(), "recently read k1 was evicted");
        assert!(c.get("k4").is_some(), "new entry was evicted");
        assert!(c.size() <= 900, "size {} over target", c.size());
    }

    /// 与 Go 版的文件格式与位置一致: 两级目录 + 键的 SHA-256, 首行类型。
    #[test]
    fn test_go_compatible_layout() {
        let dir = tempfile::tempdir().unwrap();
        let c = Cache::new(dir.path(), 1 << 20);
        // sha256("remote:x") 的十六进制小写, 与 Go 的 hex.EncodeToString(sha256.Sum256(..)) 相同。
        let name = "3d1e278c030a29a2cfe440e0d8e62825ea4e506bd9ec2a80defa1989ed6bae93";
        let p = c.path("remote:x");
        assert_eq!(p, dir.path().join("3d").join(name));

        // Go 写下的文件照读。
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, b"image/gif\nGIF89a").unwrap();
        let (data, typ) = c.get("remote:x").unwrap();
        assert_eq!(typ, "image/gif");
        assert_eq!(data, b"GIF89a");
        assert!(matches!(
            c.put("k", "image/png\r\nX-Evil: 1", b""),
            Err(ImgCacheError::InvalidContentType)
        ));
    }
}
