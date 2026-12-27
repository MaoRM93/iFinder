//! Folder sizes: the Size column, the preview pane and
//! Properties share one cache, and measuring walks the tree on background threads.

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

mod bulk;
pub use crate::hash::Cancelled;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderSize {
    pub bytes: u64,
    pub files: u64,
    pub dirs: u64,
    pub allocated: Option<u64>,
}

impl Default for FolderSize {
    fn default() -> Self {
        Self { bytes: 0, files: 0, dirs: 0, allocated: None }
    }
}

fn key(dir: &Path) -> String {
    let s = dir.to_string_lossy();
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() && s.starts_with('/') {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn dir_mtime(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).and_then(|m| m.modified()).ok()
}

struct CacheEntry {
    mtime: Option<SystemTime>,
    size: FolderSize,
    seq: u64,
    provisional: bool,
}

pub struct FolderSizeCache {
    map: Mutex<HashMap<String, CacheEntry>>,
    seq: AtomicU64,
    capacity: usize,
    path: Mutex<Option<PathBuf>>,
    /// Something was added or removed since the last write; `save_cv` wakes the saver thread
    /// only when dirty instead of waking on a 30s sleep loop forever when idle.
    dirty: AtomicBool,
    save_wake: (Mutex<bool>, Condvar),
}

impl Default for FolderSizeCache {
    fn default() -> Self {
        Self::new(PERSIST_LIMIT)
    }
}

pub const PERSIST_LIMIT: usize = 5_000;

impl FolderSizeCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            map: Mutex::new(HashMap::new()),
            seq: AtomicU64::new(1),
            capacity: capacity.max(16),
            path: Mutex::new(None),
            dirty: AtomicBool::new(false),
            save_wake: (Mutex::new(false), Condvar::new()),
        }
    }

    fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        let mut pending = self.save_wake.0.lock().unwrap();
        if !*pending {
            *pending = true;
            self.save_wake.1.notify_one();
        }
    }

    pub fn get(&self, dir: &Path) -> Option<FolderSize> {
        let (expected, size) = {
            let map = self.map.lock().unwrap();
            let entry = map.get(&key(dir))?;
            if entry.provisional {
                return None;
            }
            (entry.mtime?, entry.size)
        };
        (dir_mtime(dir)? == expected).then_some(size)
    }

    /// Display only. A nested change need not update the root mtime, so
    /// always refresh this estimate in the background.
    pub fn estimate(&self, dir: &Path) -> Option<FolderSize> {
        self.map.try_lock().ok()?.get(&key(dir)).map(|e| e.size)
    }

    pub fn provisional(&self, dir: &Path) -> Option<FolderSize> {
        let map = self.map.lock().unwrap();
        map.get(&key(dir)).filter(|e| e.provisional).map(|e| e.size)
    }

    pub fn insert(&self, dir: &Path, size: FolderSize) {
        self.insert_at(dir, size, dir_mtime(dir), false);
    }

    fn insert_at(&self, dir: &Path, size: FolderSize, mtime: Option<SystemTime>, provisional: bool) {
        let mut map = self.map.lock().unwrap();
        if map.len() >= self.capacity {
            let mut seqs: Vec<u64> = map.values().map(|e| e.seq).collect();
            seqs.sort_unstable();
            let cut = seqs[seqs.len() / 2];
            map.retain(|_, e| e.seq > cut);
        }
        map.insert(key(dir), CacheEntry { mtime, size, seq: self.seq.fetch_add(1, Ordering::Relaxed), provisional });
        drop(map);
        self.mark_dirty();
    }

    pub fn invalidate(&self, dir: &Path) {
        let k = key(dir);
        let prefix = if k == "/" { "/".to_string() } else { format!("{k}/") };
        let mut ancestors = Vec::new();
        let mut cur = dir.parent();
        while let Some(anc) = cur {
            let ak = key(anc);
            if ak.is_empty() {
                break;
            }
            ancestors.push(ak);
            cur = anc.parent();
        }
        let mut map = self.map.lock().unwrap();
        self.seq.fetch_add(1, Ordering::Relaxed);
        let before = map.len();
        map.retain(|p, _| *p != k && !p.starts_with(&prefix) && !ancestors.contains(p));
        let changed = map.len() != before;
        drop(map);
        if changed {
            self.mark_dirty();
        }
    }

    pub fn clear(&self) {
        let mut map = self.map.lock().unwrap();
        self.seq.fetch_add(1, Ordering::Relaxed);
        map.clear();
        map.shrink_to_fit();
        drop(map);
        self.mark_dirty();
    }

    pub fn get_or_compute(
        &self,
        dir: &Path,
        cancelled: &dyn Fn() -> bool,
        progress: &mut dyn FnMut(&FolderSize),
    ) -> anyhow::Result<FolderSize> {
        if let Some(s) = self.get(dir) {
            progress(&s);
            return Ok(s);
        }
        let before = dir_mtime(dir);
        let size = folder_size(dir, cancelled, progress)?;
        self.insert_at(dir, size, before, false);
        Ok(size)
    }

    /// Where the cache lives: loaded now, written on a timer when something changed.
    pub fn persist(&'static self, path: PathBuf) {
        *self.path.lock().unwrap() = Some(path.clone());
        std::thread::Builder::new().name("foldersize-save".into()).spawn(move || {
            if let Some(rows) = read_cache(&path) {
                let mut restored = HashMap::new();
                let skip = rows.len().saturating_sub(self.capacity);
                for (seq, (k, size)) in rows.into_iter().skip(skip).enumerate() {
                    restored.insert(k, CacheEntry {
                        mtime: None, size, seq: seq as u64, provisional: true,
                    });
                }
                let mut map = self.map.lock().unwrap();
                // A measurement, invalidation or clear since launch takes precedence.
                if self.seq.load(Ordering::Relaxed) == 1 && !self.dirty.load(Ordering::Relaxed) {
                    self.seq.store(restored.len() as u64 + 1, Ordering::Relaxed);
                    *map = restored;
                }
            }
            loop {
                // Park completely when clean (0 idle wakeups/sec).
                {
                    let (mu, cv) = &self.save_wake;
                    let mut pending = mu.lock().unwrap();
                    while !*pending && !self.dirty.load(Ordering::Relaxed) {
                        pending = cv.wait(pending).unwrap();
                    }
                    *pending = false;
                }
                // Coalesce bursts before writing once.
                std::thread::sleep(Duration::from_secs(30));
                if !self.dirty.swap(false, Ordering::Relaxed) {
                    continue;
                }
                if let Some(p) = self.path.lock().unwrap().clone()
                    && self.save_to(&p, PERSIST_LIMIT).is_err()
                {
                    self.mark_dirty();
                }
            }
        }).ok();
    }

    pub fn save_to(&self, path: &Path, limit: usize) -> std::io::Result<()> {
        let rows: Vec<(u64, String, FolderSize)> = {
            let map = self.map.lock().unwrap();
            map.iter().map(|(k, e)| (e.seq, k.clone(), e.size)).collect()
        };
        let mut rows = rows;
        rows.sort_unstable_by_key(|r| r.0);
        let skip = rows.len().saturating_sub(limit);
        let mut text = String::from("iFinder foldersizes 2\n");
        for (_, k, s) in rows[skip..].iter() {
            let _ = std::fmt::Write::write_fmt(
                &mut text,
                format_args!("{}\t{}\t{}\t{}\t{}\n", s.bytes, s.files, s.dirs, s.allocated.unwrap_or(0), k),
            );
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::write(path, text)?;
        Ok(())
    }
}

fn read_cache(path: &Path) -> Option<Vec<(String, FolderSize)>> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    if lines.next()? != "iFinder foldersizes 2" {
        return None;
    }
    let mut out = Vec::new();
    for line in lines {
        let mut it = line.splitn(5, '\t');
        let bytes = it.next()?.parse().ok()?;
        let files = it.next()?.parse().ok()?;
        let dirs = it.next()?.parse().ok()?;
        let allocated = it.next()?.parse::<u64>().ok()?;
        let k = it.next()?.to_string();
        out.push((k, FolderSize { bytes, files, dirs, allocated: (allocated > 0).then_some(allocated) }));
    }
    Some(out)
}

/// Folder sizes shared by the Size column, the preview pane and Properties.
pub fn shared_cache() -> &'static FolderSizeCache {
    static CACHE: OnceLock<FolderSizeCache> = OnceLock::new();
    CACHE.get_or_init(FolderSizeCache::default)
}

/// State of one folder in a [`SizeBatch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeState {
    Partial(u64),
    Provisional(FolderSize),
    Done(FolderSize),
}

/// Measures at most this many folders at once. A folder with a hundred subfolders starts a
/// hundred walks; on one disk they mostly take turns and make the fans spin for no gain.
struct WalkGate {
    free: Mutex<usize>,
    cv: Condvar,
}

impl WalkGate {
    fn enter(&self) -> WalkPermit<'_> {
        let mut free = self.free.lock().unwrap();
        while *free == 0 {
            free = self.cv.wait(free).unwrap();
        }
        *free -= 1;
        WalkPermit { gate: self }
    }
}

struct WalkPermit<'a> {
    gate: &'a WalkGate,
}

impl Drop for WalkPermit<'_> {
    fn drop(&mut self) {
        *self.gate.free.lock().unwrap() += 1;
        self.gate.cv.notify_one();
    }
}

fn walk_gate() -> &'static WalkGate {
    static G: OnceLock<WalkGate> = OnceLock::new();
    G.get_or_init(|| {
        let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        WalkGate { free: Mutex::new((n / 2).clamp(2, 4)), cv: Condvar::new() }
    })
}

struct Slot {
    bytes: AtomicU64,
    done: AtomicBool,
    seed: Option<FolderSize>,
    result: Mutex<Option<FolderSize>>,
}

/// Sizes of several folders, measured together by background threads.
pub struct SizeBatch {
    slots: Vec<Slot>,
    stop: AtomicBool,
}

impl SizeBatch {
    pub fn start(dirs: Vec<PathBuf>) -> Arc<Self> {
        Self::schedule(dirs, 4)
    }

    /// Leave workers free for the current viewport and explicit previews.
    pub fn prefetch(dirs: Vec<PathBuf>) -> Arc<Self> {
        Self::schedule(dirs, 2)
    }

    fn schedule(dirs: Vec<PathBuf>, parallelism: usize) -> Arc<Self> {
        static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
        let pool = POOL.get_or_init(|| rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .thread_name(|i| format!("foldersize-{i}"))
            .build().expect("folder size workers"));
        let b = Arc::new(SizeBatch {
            slots: dirs.iter().map(|d| Slot { bytes: AtomicU64::new(0), done: AtomicBool::new(false), seed: shared_cache().estimate(d), result: Mutex::new(None) }).collect(),
            stop: AtomicBool::new(false),
        });
        let dirs = Arc::new(dirs);
        let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let workers = dirs.len().min(parallelism);
        for _ in 0..workers {
            let batch = b.clone();
            let dirs = dirs.clone();
            let next = next.clone();
            pool.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(dir) = dirs.get(i) else { break };
                    if batch.stop.load(Ordering::Relaxed) { break; }
                    let _permit = walk_gate().enter();
                    if batch.stop.load(Ordering::Relaxed) { break; }
                    let mut size = FolderSize::default();
                    walk(dir, &mut size, &batch, &batch.slots[i].bytes);
                    if batch.stop.load(Ordering::Relaxed) { break; }
                    shared_cache().insert(dir, size);
                    batch.slots[i].bytes.store(size.bytes, Ordering::Relaxed);
                    *batch.slots[i].result.lock().unwrap() = Some(size);
                    batch.slots[i].done.store(true, Ordering::Release);
                }
            });
        }
        b
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn state(&self, i: usize) -> SizeState {
        let s = &self.slots[i];
        if s.done.load(Ordering::Acquire) {
            SizeState::Done(self.totals(i))
        } else if let Some(seed) = s.seed {
            SizeState::Provisional(seed)
        } else {
            SizeState::Partial(s.bytes.load(Ordering::Relaxed))
        }
    }

    pub fn totals(&self, i: usize) -> FolderSize {
        let s = &self.slots[i];
        s.result.lock().unwrap().unwrap_or(FolderSize { bytes: s.bytes.load(Ordering::Relaxed), ..FolderSize::default() })
    }

    pub fn remaining(&self) -> usize {
        self.slots.iter().filter(|slot| !slot.done.load(Ordering::Acquire)).count()
    }

    pub fn finished(&self) -> bool {
        self.slots.iter().all(|s| s.done.load(Ordering::Acquire))
    }

    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn walk(root: &Path, size: &mut FolderSize, batch: &SizeBatch, live_bytes: &AtomicU64) {
    if batch.stop.load(Ordering::Relaxed) {
        return;
    }
    let root_dev = std::fs::metadata(root).ok().map(|m| m.dev());
    let mut seen_hardlinks: HashSet<(u64, u64)> = HashSet::new();
    let mut stack = vec![root.to_path_buf()];
    let mut steps: u32 = 0;
    let mut scratch = bulk::Scratch::default();
    while let Some(dir) = stack.pop() {
        if batch.stop.load(Ordering::Relaxed) {
            return;
        }
        if let Some(dev) = root_dev
            && scratch.scan(&dir, dev, &batch.stop, live_bytes, size, &mut stack, &mut seen_hardlinks).is_some() {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            if batch.stop.load(Ordering::Relaxed) {
                return;
            }
            let p = e.path();
            let Ok(md) = std::fs::symlink_metadata(&p) else { continue };
            if let Some(rd_dev) = root_dev && md.dev() != rd_dev {
                continue;
            }
            if md.is_dir() && !md.file_type().is_symlink() {
                size.dirs += 1;
                stack.push(p);
            } else {
                size.files += 1;
                if md.nlink() <= 1 || seen_hardlinks.insert((md.dev(), md.ino())) {
                    size.bytes += md.len();
                    size.allocated = Some(size.allocated.unwrap_or(0) + md.blocks() * 512);
                }
            }
            steps = steps.wrapping_add(1);
            if steps & 0xFF == 0 {
                live_bytes.store(size.bytes, Ordering::Relaxed);
            }
        }
    }
    live_bytes.store(size.bytes, Ordering::Relaxed);
}

/// Totals for everything under `dir` (blocking: call off the UI thread).
pub fn folder_size(dir: &Path, cancelled: &dyn Fn() -> bool, progress: &mut dyn FnMut(&FolderSize)) -> anyhow::Result<FolderSize> {
    anyhow::ensure!(dir.is_dir(), "Klasör bulunamadı: {}", dir.display());
    shared_cache().invalidate(dir);
    let b = SizeBatch::start(vec![dir.to_path_buf()]);
    let mut since = std::time::Instant::now();
    while !b.finished() {
        if cancelled() {
            b.cancel();
            return Err(Cancelled.into());
        }
        std::thread::sleep(Duration::from_millis(50));
        if since.elapsed() >= Duration::from_millis(100) {
            since = std::time::Instant::now();
            progress(&b.totals(0));
        }
    }
    let total = b.totals(0);
    progress(&total);
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cache has a ceiling (the Size column can see every folder of a huge tree) and says
    /// when it has something new to write; the file it writes reads back.
    #[test]
    fn the_cache_is_bounded_and_only_dirty_when_it_changes() {
        let cache = FolderSizeCache::new(16);
        assert!(!cache.dirty.load(Ordering::Relaxed));
        for i in 0..40 {
            cache.insert(Path::new(&format!("/tmp/rf-size-{i}")), FolderSize { bytes: i, files: 1, dirs: 0, allocated: None });
        }
        assert!(cache.dirty.load(Ordering::Relaxed), "an insert is a change");
        assert!(cache.map.lock().unwrap().len() <= 16, "the cache grew past its capacity");
        assert!(cache.get(Path::new("/tmp/rf-size-39")).is_none(), "a folder that does not exist has no mtime to trust");

        let d = std::env::temp_dir().join(format!("rf-size-cache-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        let cache = FolderSizeCache::new(16);
        cache.insert(Path::new(&d), FolderSize { bytes: 123, files: 4, dirs: 2, allocated: Some(4096) });
        let file = d.join("foldersizes.bin");
        cache.save_to(&file, PERSIST_LIMIT).unwrap();
        let loaded = read_cache(&file).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].1.bytes, 123);
        assert_eq!(loaded[0].1.allocated, Some(4096));

        cache.invalidate(Path::new(&d));
        assert!(cache.dirty.load(Ordering::Relaxed), "removing an entry is a change");
        assert!(cache.map.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The gate lets a batch run wider than one walk but never its whole fan-out at once.
    #[test]
    fn the_walk_gate_bounds_the_fan_out() {
        let gate = walk_gate();
        let limit = *gate.free.lock().unwrap();
        assert!((1..=4).contains(&limit), "{limit}");
        let held: Vec<_> = (0..limit).map(|_| gate.enter()).collect();
        assert_eq!(*gate.free.lock().unwrap(), 0);
        drop(held);
        assert_eq!(*gate.free.lock().unwrap(), limit);
    }
}

#[cfg(test)]
mod auto_size_tests {
    use super::*;

    #[test]
    fn bulk_metadata_matches_stat_across_pages_and_hard_links() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let child = root.join("文件夹");
        std::fs::create_dir(&child).unwrap();
        let mut want = FolderSize { dirs: 1, ..Default::default() };
        for i in 0..1100 {
            let path = root.join(format!("文件_{i}.txt"));
            std::fs::write(&path, vec![0x41; i % 513]).unwrap();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            want.bytes += meta.len();
            want.files += 1;
            *want.allocated.get_or_insert(0) += meta.blocks()*512;
        }
        std::fs::hard_link(root.join("文件_2.txt"),child.join("link")).unwrap();
        let mut seen = HashSet::new();
        let mut got = FolderSize::default();
        let mut stack = Vec::new();
        let mut scratch = bulk::Scratch::default();
        for dir in [root,child.as_path()] {
            scratch.scan(dir, dir.metadata().unwrap().dev(), &AtomicBool::new(false),
                &AtomicU64::new(0), &mut got, &mut stack, &mut seen).expect("bulk read");
        }
        want.files += 1;
        assert_eq!(stack, vec![child]);
        assert_eq!(want,got);
    }

    #[test]
    fn symlink_fallback_counts_link_without_following_or_double_counting() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::write(root.join("real"),b"abc").unwrap();
        std::os::unix::fs::symlink(".",root.join("loop")).unwrap();
        let batch = SizeBatch { slots:vec![], stop: AtomicBool::new(false) };
        let mut got = FolderSize::default();
        walk(root, &mut got, &batch, &AtomicU64::new(0));
        assert_eq!((got.files,got.bytes,got.dirs), (2,4,0));
    }
}
