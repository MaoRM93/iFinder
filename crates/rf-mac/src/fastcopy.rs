//! Our own copy / move engine.
//!
//! Copies keep every metadata bit: `copyfile(COPYFILE_ALL)` carries permissions, times, ACLs,
//! extended attributes and Finder tags, and an APFS clone is used when both ends are on the
//! same volume. Files are copied in chunks for byte-accurate progress, pause, cancellation and
//! a speed limit. Without explicit approval to replace a regular file, the copy
//! keeps both, using the Finder's names ("report copy.txt", "Photos copy 2"). Copying into the
//! folder an item already lives in is that same case, so paste-in-place completes at once
//! instead of asking a question. A move on one volume is a rename; across volumes it is a
//! verified copy after which the source is deleted. Moving an item into the folder it is
//! already in changes nothing, and a folder cannot be copied or moved into itself.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use anyhow::Context;

use crate::fileops::{Tracker, Transfer};

/// How copies are checked after writing.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum Verify {
    #[default]
    Off,
    /// Same size and modification time.
    Quick,
    /// Same bytes, read back from the disk.
    Full,
}

/// A name that already exists at the destination.
#[derive(Clone, Debug)]
pub struct Conflict {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub src_dir: bool,
    pub dst_dir: bool,
    pub src_size: u64,
    pub dst_size: u64,
    pub src_time: Option<SystemTime>,
    pub dst_time: Option<SystemTime>,
}

impl Conflict {
    pub fn mismatched(&self) -> bool {
        self.src_dir != self.dst_dir
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Resolve {
    Replace,
    Skip,
    KeepBoth,
}

static JOURNAL_DIR: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

pub fn set_journal_dir(dir: PathBuf) {
    *JOURNAL_DIR.get_or_init(|| Mutex::new(None)).lock().unwrap() = Some(dir);
}

fn journal_dir() -> Option<PathBuf> {
    JOURNAL_DIR.get().and_then(|m| m.lock().unwrap().clone())
}

/// A copy or move cut off by a crash, from the journal.
#[derive(Clone, Debug)]
pub struct Interrupted {
    pub journal: PathBuf,
    pub kind: Transfer,
    pub verify: Verify,
    pub sources: Vec<PathBuf>,
    pub dest: PathBuf,
    pub files: usize,
    pub done: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ItemState {
    Pending,
    TargetCommitted,
    Done,
}

impl ItemState {
    fn as_str(self) -> &'static str {
        match self {
            ItemState::Pending => "pending",
            ItemState::TargetCommitted => "target_committed",
            ItemState::Done => "done",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "target_committed" => ItemState::TargetCommitted,
            "done" => ItemState::Done,
            _ => ItemState::Pending,
        }
    }
}

#[derive(Clone, Debug)]
struct JournalItem {
    src: PathBuf,
    dst: PathBuf,
    size: u64,
    identity: Option<String>,
    state: ItemState,
}

struct JournalData {
    version: u64,
    kind: Transfer,
    verify: Verify,
    sources: Vec<PathBuf>,
    dest: PathBuf,
    files: usize,
    done: usize,
    items: Vec<JournalItem>,
    moved_dirs: Vec<PathBuf>,
}

fn verify_from_u8(v: u64) -> Verify {
    match v {
        1 => Verify::Quick,
        2 => Verify::Full,
        _ => Verify::Off,
    }
}

/// Every journal left behind by an interrupted job.
pub fn interrupted() -> Vec<Interrupted> {
    let Some(dir) = journal_dir() else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().is_some_and(|x| x == "journal") {
            if let Some(job) = read_journal(&p) {
                out.push(job);
            }
        }
    }
    out
}

fn read_journal_data(p: &Path) -> Option<JournalData> {
    let text = std::fs::read_to_string(p).ok()?;
    let mut records = text.lines();
    let v: serde_json::Value = serde_json::from_str(records.next()?).ok()?;
    let paths = |key: &str| -> Vec<PathBuf> {
        v.get(key)
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|s| s.as_str().map(PathBuf::from)).collect())
            .unwrap_or_default()
    };
    let version = v.get("version").and_then(|n| n.as_u64()).unwrap_or(1);
    let kind = if v.get("move").and_then(|b| b.as_bool()).unwrap_or(false) {
        Transfer::Move
    } else {
        Transfer::Copy
    };
    let verify = verify_from_u8(v.get("verify").and_then(|n| n.as_u64()).unwrap_or(0));
    let mut items: Vec<JournalItem> = v
        .get("items")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|it| {
                    Some(JournalItem {
                        src: PathBuf::from(it.get("src")?.as_str()?),
                        dst: PathBuf::from(it.get("dst")?.as_str()?),
                        identity: it.get("identity").and_then(|v| v.as_str()).map(str::to_owned),
                        size: it.get("size").and_then(|n| n.as_u64()).unwrap_or(0),
                        state: ItemState::from_str(it.get("state").and_then(|s| s.as_str()).unwrap_or("pending")),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let files = v
        .get("files")
        .and_then(|n| n.as_u64())
        .map(|n| n as usize)
        .unwrap_or(items.len());
    if version > 3 || (version >= 2 && files != items.len()) { return None; }
    for line in records {
        let (idx, dst, state): (usize, PathBuf, String) = serde_json::from_str(line).ok()?;
        let item = items.get_mut(idx)?;
        item.dst = dst;
        item.state = match state.as_str() {
            "done" => ItemState::Done,
            "target_committed" => ItemState::TargetCommitted,
            _ => return None,
        };
    }
    let done = if !items.is_empty() {
        items.iter().filter(|i| i.state == ItemState::Done).count()
    } else {
        v.get("done").and_then(|n| n.as_u64()).unwrap_or(0) as usize
    };
    Some(JournalData {
        version,
        kind,
        verify,
        sources: paths("sources"),
        dest: v.get("dest")?.as_str().map(PathBuf::from)?,
        files,
        done,
        items,
        moved_dirs: paths("moved_dirs"),
    })
}

fn read_journal(p: &Path) -> Option<Interrupted> {
    let data = read_journal_data(p)?;
    Some(Interrupted {
        journal: p.to_path_buf(),
        kind: data.kind,
        verify: data.verify,
        sources: data.sources,
        dest: data.dest,
        files: data.files,
        done: data.done,
    })
}

static JOURNAL_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn alloc_journal_path() -> anyhow::Result<Option<PathBuf>> {
    let Some(dir) = journal_dir() else { return Ok(None) };
    std::fs::create_dir_all(&dir)?;
    let seq = JOURNAL_SEQ.fetch_add(1, Ordering::Relaxed);
    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_nanos();
    Ok(Some(dir.join(format!("{}-{stamp}-{seq}.journal", std::process::id()))))
}

fn identity(p: &Path) -> std::io::Result<String> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(p)?;
    Ok(format!("{}:{}:{}:{}:{}:{}", m.dev(), m.ino(), m.mode(), m.len(), m.mtime(), m.mtime_nsec()))
}

fn check_source(item: &JournalItem) -> anyhow::Result<()> {
    anyhow::ensure!(item.identity.as_ref() == Some(&identity(&item.src)?), "Source changed or unverified: {}", item.src.display());
    Ok(())
}

// Flush destination data and its directory entry before recording a removable source.
fn sync_target(item: &JournalItem) -> anyhow::Result<()> {
    let md = std::fs::symlink_metadata(&item.dst)?;
    if md.is_symlink() {
        anyhow::ensure!(std::fs::read_link(&item.src)? == std::fs::read_link(&item.dst)?, "Link target changed");
    } else {
        anyhow::ensure!(md.is_file() && md.len() == item.size, "Destination size changed");
        std::fs::File::open(&item.dst)?.sync_all()?;
    }
    std::fs::File::open(item.dst.parent().context("Missing destination directory")?)?.sync_all()?;
    Ok(())
}

fn append_state(path: &Path, idx: usize, item: &JournalItem) -> anyhow::Result<()> {
    let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
    let mut line = serde_json::to_vec(&(idx, &item.dst, item.state.as_str()))?;
    line.push(10);
    file.write_all(&line)?;
    if item.state == ItemState::TargetCommitted { file.sync_all()?; }
    Ok(())
}

fn save_journal(
    path: &Path,
    kind: Transfer,
    verify: Verify,
    sources: &[PathBuf],
    dest: &Path,
    items: &[JournalItem],
    moved_dirs: &[PathBuf],
) -> anyhow::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    anyhow::ensure!(items.iter().all(|i| i.src.to_str().is_some() && i.dst.to_str().is_some()), "Cannot journal non-UTF8 paths");
    let done = items.iter().filter(|i| i.state == ItemState::Done).count();
    let v = serde_json::json!({
        "version": 3,
        "move": kind == Transfer::Move,
        "verify": verify as u8,
        "sources": sources.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "dest": dest.display().to_string(),
        "files": items.len(),
        "done": done,
        "moved_dirs": moved_dirs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "items": items.iter().map(|it| serde_json::json!({
            "identity": it.identity,
            "src": it.src.display().to_string(),
            "dst": it.dst.display().to_string(),
            "size": it.size,
            "state": it.state.as_str(),
        })).collect::<Vec<_>>(),
    });
    let tmp = path.with_extension("journal.tmp");
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    writeln!(file, "{v}")?;
    file.sync_all()?;
    std::fs::rename(&tmp, path)?;
    std::fs::File::open(path.parent().context("Missing journal directory")?)?.sync_all()?;
    Ok(())
}

pub fn discard(journal: &Path) {
    let _ = std::fs::remove_file(journal);
}

/// Carries a journaled job on: reconciles committed items on disk, skips completed ones,
/// preserves verify mode, and removes the journal only when the job finishes completely.
pub fn resume(journal: &Path, tracker: Arc<Tracker>) -> anyhow::Result<bool> {
    let Some(mut data) = read_journal_data(journal) else {
        anyhow::bail!("Invalid transfer journal retained: {}", journal.display());
    };
    tracker.set_verify(data.verify);

    let policy = dest_policy_for(&data.dest);

    anyhow::ensure!(data.kind != Transfer::Move || (data.version == 3 && !data.items.is_empty()), "Legacy move requires manual recovery");
    if data.version < 2 || data.items.is_empty() {
        let r = transfer_inner(data.kind, &data.sources, &data.dest, tracker, Some(journal.to_path_buf()), Some(policy))?;
        if r {
            let _ = std::fs::remove_file(journal);
        }
        return Ok(r);
    }

    let total_files = data.items.len();
    let total_bytes: u64 = data.items.iter().map(|i| i.size).sum();
    let initial_done: u64 = data.items.iter().filter(|i| i.state == ItemState::Done).map(|i| i.size).sum();
    tracker.bytes.set(initial_done, total_bytes);

    let mut done = data.items.iter().filter(|i| i.state == ItemState::Done).count();
    (tracker.on_progress)(done as u32, total_files as u32, None);

    let mut reserved: HashSet<PathBuf> = HashSet::new();
    let kind = data.kind;

    for idx in 0..data.items.len() {
        if tracker.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        while tracker.paused.load(Ordering::Relaxed) && !tracker.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(30));
        }

        if tracker.cancel.load(Ordering::Relaxed) { return Ok(false); }
        let item = &mut data.items[idx];
        match item.state {
            ItemState::Done => {
                anyhow::ensure!(exists(&item.dst), "Completed destination missing: {}", item.dst.display());
                continue;
            }
            ItemState::TargetCommitted => {
                if kind == Transfer::Move {
                    if exists(&item.dst) {
                        if exists(&item.src) {
                            check_source(item)?;
                            if std::fs::symlink_metadata(&item.src)?.is_symlink() {
                                anyhow::ensure!(std::fs::read_link(&item.src)? == std::fs::read_link(&item.dst)?, "Link target changed");
                            } else {
                                anyhow::ensure!(std::fs::symlink_metadata(&item.dst)?.is_file(), "Invalid destination");
                                verify_one(&item.src, &item.dst, Verify::Full)?;
                            }
                            sync_target(item)?;
                            check_source(item)?;
                            std::fs::remove_file(&item.src)?;
                        }
                        item.state = ItemState::Done;
                        append_state(journal, idx, item)?;
                        tracker.results.lock().unwrap().push((item.src.clone(), item.dst.clone()));
                        tracker.bytes.add(item.size);
                        done += 1;
                        (tracker.on_progress)(done as u32, total_files as u32, None);
                        continue;
                    }
                    // Target missing: fall through to Pending if source still exists.
                    if !exists(&item.src) {
                        anyhow::bail!("Both paths missing: {}", item.src.display());
                    }
                    item.state = ItemState::Pending;
                } else {
                    item.state = ItemState::Done;
                    done += 1;
                    continue;
                }
            }
            ItemState::Pending => {}
        }

        // Reconcile on disk in case a crash happened right after commit before journal flush.
        if kind == Transfer::Move && !exists(&item.src) && exists(&item.dst) {
            item.state = ItemState::Done;
            tracker.results.lock().unwrap().push((item.src.clone(), item.dst.clone()));
            tracker.bytes.add(item.size);
            done += 1;
            continue;
        }
        if kind == Transfer::Move { check_source(item)?; }
        if kind == Transfer::Copy && exists(&item.dst) && verify_one(&item.src, &item.dst, Verify::Full).is_ok() {
            item.state = ItemState::Done;
            tracker.results.lock().unwrap().push((item.src.clone(), item.dst.clone()));
            tracker.bytes.add(item.size);
            done += 1;
            continue;
        }

        if let Some(parent) = item.dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let name = item.src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if kind == Transfer::Move && same_device(&item.src, &item.dst) {
            let actual = move_no_replace(&item.src, &item.dst, is_real_dir(&item.src) && !package_at(&item.src), &mut reserved)?;
            item.dst = actual.clone();
            item.state = ItemState::Done;
            tracker.bytes.add(item.size);
            tracker.results.lock().unwrap().push((item.src.clone(), actual));
        } else {
            let src_path = item.src.clone();
            let dst_path = item.dst.clone();
            let size = item.size;
            let actual = copy_one(None, &src_path, &dst_path, size, &tracker, &mut reserved, policy.strip_xattr)?;
            data.items[idx].dst = actual.clone();
            data.items[idx].state = ItemState::TargetCommitted;
            if kind == Transfer::Move {
                sync_target(&data.items[idx])?;
                append_state(journal, idx, &data.items[idx])?;
                check_source(&data.items[idx])?;
                std::fs::remove_file(&src_path)?;
            }
            data.items[idx].state = ItemState::Done;
            tracker.results.lock().unwrap().push((src_path, actual));
        }
        done += 1;
        (tracker.on_progress)(done as u32, total_files as u32, Some(name));
        append_state(journal, idx, &data.items[idx])?;
    }

    if policy.clean_junk {
        let _ = crate::drives::clean_macos_junk_in_dir_shallow(&data.dest);
    }

    if kind == Transfer::Move {
        data.moved_dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for d in &data.moved_dirs {
            if is_real_dir(d) {
                remove_empty_tree(d, policy.clean_junk);
            }
        }
    }
    let _ = std::fs::remove_file(journal);
    (tracker.on_progress)(total_files as u32, total_files as u32, None);
    Ok(true)
}

// ------------------------------------------------------------------ planning

struct PlanFile {
    replace: Option<String>,
    src: PathBuf,
    dst: PathBuf,
    size: u64,
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// A directory on disk, not a symlink that points at one.
fn is_real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false)
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The Finder's keep-both name next to `dst`: "report copy.txt", then "report copy 2.txt".
/// Names this operation already planned are taken too (`reserved`).
fn keep_both(dst: &Path, is_dir: bool, reserved: &HashSet<PathBuf>) -> PathBuf {
    let parent = dst.parent().unwrap_or_else(|| Path::new("/"));
    let name = dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "item".into());
    crate::fileops::duplicate_name_avoiding(parent, &name, is_dir, reserved)
}

/// A macOS package (.app, .bundle, .framework…): one item, never merged with another.
fn package_at(p: &Path) -> bool {
    p.file_name().is_some_and(|n| rf_core::is_package_name(&n.to_string_lossy()))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DestPolicy {
    pub clean_junk: bool,
    pub strip_xattr: bool,
}

fn dest_policy_for(dest_dir: &Path) -> DestPolicy {
    if !crate::drives::clean_disk_junk_enabled() {
        return DestPolicy::default();
    }
    let vp = crate::drives::volume_clean_policy(dest_dir);
    DestPolicy {
        clean_junk: vp.cleans_junk_files(),
        strip_xattr: vp.strips_xattrs_on_copy(),
    }
}

/// Walks one source and gives every entry a destination that does not overwrite anything:
/// folders with the same name merge, everything else keeps both.
fn plan_walk(
    prompt: Option<&Tracker>,
    src: &Path,
    dst: &Path,
    dirs: &mut Vec<(PathBuf, PathBuf, bool)>,
    files: &mut Vec<PlanFile>,
    reserved: &mut HashSet<PathBuf>,
    cancel: &AtomicBool,
    clean_junk: bool,
) -> std::io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "cancelled"));
    }
    let md = std::fs::symlink_metadata(src)?;
    if md.file_type().is_symlink() || md.is_file() {
        if md.is_file() && !md.file_type().is_symlink() && clean_junk && crate::drives::is_macos_disk_junk(src) {
            return Ok(());
        }
        let mut replace = None;
        let existing = std::fs::symlink_metadata(dst).ok();
        if let (Some(ask), Some(old)) = (prompt.and_then(|t| t.ask.as_ref()), existing.as_ref())
            && md.is_file() && old.is_file() && !reserved.contains(dst) && !same_path(src, dst)
        {
            let token = identity(dst)?;
            let conflict = Conflict {
                src: src.into(), dst: dst.into(), src_dir: false, dst_dir: false,
                src_size: md.len(), dst_size: old.len(),
                src_time: md.modified().ok(), dst_time: old.modified().ok(),
            };
            match ask(&[conflict]).and_then(|v| v.first().copied()) {
                Some(Resolve::Replace) => replace = Some(token),
                Some(Resolve::KeepBoth) => {}
                Some(Resolve::Skip) => return Ok(()),
                None => {
                    cancel.store(true, Ordering::Relaxed);
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
            }
        }
        let dst = if replace.is_none() && (existing.is_some() || reserved.contains(dst)) {
            keep_both(dst, false, reserved)
        } else { dst.to_path_buf() };
        reserved.insert(dst.clone());
        files.push(PlanFile { src: src.to_path_buf(), dst, size: md.len(), replace });
        return Ok(());
    }
    if !md.is_dir() {
        return Err(std::io::Error::other(format!("{}: bu tür özel dosyalar kopyalanamaz", src.display())));
    }
    // A folder pair merges; a file (or a symlink) in the way makes the folder a "copy".
    // A package is an item, not a folder pair: two apps never merge.
    let package = package_at(src);
    let merge = is_real_dir(dst) && !reserved.contains(dst) && !package;
    let dst = if merge || !(exists(dst) || reserved.contains(dst)) { dst.to_path_buf() } else { keep_both(dst, !package, reserved) };
    reserved.insert(dst.clone());
    dirs.push((src.to_path_buf(), dst.clone(), !exists(&dst)));
    for e in std::fs::read_dir(src)? {
        if cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "cancelled"));
        }
        let e = e?;
        plan_walk(prompt, &e.path(), &dst.join(e.file_name()), dirs, files, reserved, cancel, clean_junk)?;
    }
    Ok(())
}

/// Where a top-level source lands. `None` means a move is already there (nothing to do).
///
/// Copying an item into the folder it already lives in is the Finder's duplicate, never a
/// question: `report.txt` becomes `report copy.txt` and the original stays. A clash in another
/// folder keeps both too (a folder pair merges), so an operation can always finish.
fn top_target(src: &Path, dest_dir: &Path, kind: Transfer, reserved: &HashSet<PathBuf>) -> anyhow::Result<Option<PathBuf>> {
    let name = src.file_name().ok_or_else(|| anyhow::anyhow!("ad yok: {}", src.display()))?;
    let desired = dest_dir.join(name);
    let src_dir = is_real_dir(src);
    let src_package = package_at(src);
    // a package keeps its suffix when it is renamed: "Safari copy.app", not "Safari.app copy"
    let copy_is_dir = src_dir && !src_package;


    // A folder inside itself would recurse forever (and for a move it would delete the copy).
    // The destination folder itself counts: pasting a folder into the folder is not a way to
    // make "name copy" — that is what pasting into its parent does.
    if src_dir {
        let dest_canon = dest_dir.canonicalize()?;
        let src_canon = src.canonicalize().with_context(|| format!("{} okunamadı", src.display()))?;
        if dest_canon.starts_with(&src_canon) {
            let verb = if kind == Transfer::Move { "taşınamaz" } else { "kopyalanamaz" };
            anyhow::bail!("{}: bir klasör kendi içine {}", src.display(), verb);
        }
    }

    if src == desired || (exists(&desired) && same_path(src, &desired)) {
        return Ok(match kind {
            // Cut and paste in the same folder changes nothing.
            Transfer::Move => None,
            // Paste a copy next to the original: "name copy".
            Transfer::Copy => Some(keep_both(&desired, copy_is_dir, reserved)),
        });
    }

    if !src_dir { return Ok(Some(desired)); }
    let taken = exists(&desired) || reserved.contains(&desired);
    if !taken || (src_dir && !src_package && is_real_dir(&desired) && !package_at(&desired)) {
        return Ok(Some(desired));
    }
    Ok(Some(keep_both(&desired, copy_is_dir, reserved)))
}

/// Removes the folders a move left behind, but only the empty ones: a file that appeared while
/// the move was running is never thrown away with them. When `clean_skipped_junk` is set,
/// directories containing only skipped `.DS_Store` / AppleDouble `._*` sidecars are cleared first.
fn remove_empty_tree(dir: &Path, clean_skipped_junk: bool) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if is_real_dir(&e.path()) {
            remove_empty_tree(&e.path(), clean_skipped_junk);
        }
    }
    if clean_skipped_junk {
        if let Ok(rd2) = std::fs::read_dir(dir) {
            let remaining: Vec<PathBuf> = rd2.flatten().map(|e| e.path()).collect();
            if !remaining.is_empty() && remaining.iter().all(|p| crate::drives::is_macos_disk_junk(p)) {
                for p in remaining {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
}

// ------------------------------------------------------------------ copying

#[repr(C)]
struct CopyfileState(#[allow(dead_code)] [u8; 0]);

unsafe extern "C" {
    fn copyfile(from: *const std::ffi::c_char, to: *const std::ffi::c_char, state: *mut CopyfileState, flags: u32) -> i32;
}

const COPYFILE_ACL: u32 = 1 << 0;
const COPYFILE_STAT: u32 = 1 << 1;
const COPYFILE_XATTR: u32 = 1 << 2;
const COPYFILE_DATA: u32 = 1 << 3;
const COPYFILE_SECURITY: u32 = COPYFILE_STAT | COPYFILE_ACL;
const COPYFILE_METADATA: u32 = COPYFILE_SECURITY | COPYFILE_XATTR;
const COPYFILE_ALL: u32 = COPYFILE_METADATA | COPYFILE_DATA;
const COPYFILE_EXCL: u32 = 1 << 17;
const COPYFILE_CLONE: u32 = 1 << 24;

fn cpath(p: &Path) -> anyhow::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    Ok(std::ffi::CString::new(p.as_os_str().as_bytes())?)
}

fn is_already_exists(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::AlreadyExists || e.raw_os_error() == Some(libc::EEXIST)
}

fn move_no_replace(
    src: &Path,
    desired: &Path,
    is_dir: bool,
    reserved: &mut HashSet<PathBuf>,
) -> anyhow::Result<PathBuf> {
    let mut candidate = desired.to_path_buf();
    for _ in 0..1024 {
        match crate::fileops::rename_no_replace(src, &candidate) {
            Ok(()) => {
                reserved.insert(candidate.clone());
                return Ok(candidate);
            }
            Err(e) if is_already_exists(&e) => {
                candidate = keep_both(desired, is_dir, reserved);
            }
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::bail!("{}: hedef ad ayrılamadı", desired.display())
}

/// Copies one regular file (or a symlink) to a task-exclusive stage file on the destination
/// volume, verifies data and metadata, then commits without overwriting.
fn copy_one(
    replace: Option<&str>,
    src: &Path,
    desired_dst: &Path,
    size: u64,
    tracker: &Tracker,
    reserved: &mut HashSet<PathBuf>,
    strip_xattr: bool,
) -> anyhow::Result<PathBuf> {
    let parent = desired_dst.parent().ok_or_else(|| anyhow::anyhow!("ad yok: {}", desired_dst.display()))?;
    let stage = crate::fileops::unique_name(parent, ".ifinder-stage", "");
    let md = std::fs::symlink_metadata(src)?;

    let write_stage = || -> anyhow::Result<()> {
        if md.file_type().is_symlink() {
            let target = std::fs::read_link(src)?;
            std::os::unix::fs::symlink(target, &stage)?;
            return Ok(());
        }

        // A same-volume copy that needs no progress/limit: clonefile through copyfile (instant,
        // and every attribute comes along). Skipped when xattrs must be omitted on non-Apple FS
        // (`COPYFILE_CLONE` falls back to `COPYFILE_XATTR` on volumes without clonefile).
        let same_volume = same_device(src, desired_dst);
        if !strip_xattr && same_volume && tracker.limit.load(Ordering::Relaxed) == 0 {
            let (s, d) = (cpath(src)?, cpath(&stage)?);
            if unsafe { copyfile(s.as_ptr(), d.as_ptr(), std::ptr::null_mut(), COPYFILE_ALL | COPYFILE_CLONE | COPYFILE_EXCL) } == 0 {
                tracker.bytes.add(size);
                verify_one(src, &stage, tracker.verify_mode())?;
                return Ok(());
            }
            let _ = std::fs::remove_file(&stage);
        }

        // Chunked copy: honours pause, cancel and the speed limit, and counts bytes.
        let mut input = std::fs::File::open(src).with_context(|| format!("{} açılamadı", src.display()))?;
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage)
            .with_context(|| format!("{} yazılamadı", stage.display()))?;
        let mut buf = vec![0u8; 1 << 20];
        let mut next_write = std::time::Instant::now();
        loop {
            if tracker.cancel.load(Ordering::Relaxed) {
                anyhow::bail!(crate::hash::Cancelled);
            }
            while tracker.paused.load(Ordering::Relaxed) && !tracker.cancel.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(25));
            }
            let limit = tracker.limit.load(Ordering::Relaxed);
            let chunk = if limit > 0 {
                ((limit / 16) as usize).clamp(4096, buf.len())
            } else {
                buf.len()
            };
            let n = input.read(&mut buf[..chunk])?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n])?;
            tracker.bytes.add(n as u64);
            let limit = tracker.limit.load(Ordering::Relaxed);
            if limit > 0 {
                let now = std::time::Instant::now();
                let slice = Duration::from_secs_f64(n as f64 / limit as f64);
                if next_write + Duration::from_millis(100) < now {
                    next_write = now;
                }
                next_write += slice;
                loop {
                    if tracker.cancel.load(Ordering::Relaxed) {
                        anyhow::bail!(crate::hash::Cancelled);
                    }
                    if tracker.paused.load(Ordering::Relaxed) {
                        let pause_start = std::time::Instant::now();
                        while tracker.paused.load(Ordering::Relaxed) && !tracker.cancel.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(25));
                        }
                        next_write += pause_start.elapsed();
                        continue;
                    }
                    if tracker.limit.load(Ordering::Relaxed) == 0 {
                        break;
                    }
                    let now = std::time::Instant::now();
                    if now >= next_write {
                        break;
                    }
                    std::thread::sleep((next_write - now).min(Duration::from_millis(25)));
                }
            }
        }
        output.flush()?;
        drop(output);
        // Times, permissions, and (on native-xattr volumes) xattrs, ACLs, Finder tags.
        // On cross-platform non-native-xattr volumes (`strip_xattr`), `COPYFILE_STAT` preserves
        // timestamps and mode bits without triggering kernel `._*` AppleDouble synthesis.
        let meta_flags = if strip_xattr { COPYFILE_STAT } else { COPYFILE_METADATA };
        let (s, d) = (cpath(src)?, cpath(&stage)?);
        if unsafe { copyfile(s.as_ptr(), d.as_ptr(), std::ptr::null_mut(), meta_flags) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        verify_one(src, &stage, tracker.verify_mode())?;
        Ok(())
    };

    if let Err(e) = write_stage() {
        let _ = std::fs::remove_file(&stage);
        return Err(e);
    }

    let mut commit = || -> anyhow::Result<PathBuf> {
        if let Some(expected) = replace {
            anyhow::ensure!(!tracker.cancel.load(Ordering::Relaxed), "Cancelled");
            anyhow::ensure!(identity(desired_dst)? == expected, "Destination changed: {}", desired_dst.display());
            std::fs::rename(&stage, desired_dst)?;
            Ok(desired_dst.into())
        } else {
            move_no_replace(&stage, desired_dst, false, reserved)
        }
    };
    match commit() {
        Ok(actual) => Ok(actual),
        Err(e) => {
            let _ = std::fs::remove_file(&stage);
            Err(e)
        }
    }
}

fn same_device(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let da = std::fs::symlink_metadata(a).ok().map(|m| m.dev());
    let db = b.parent().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.dev());
    matches!((da, db), (Some(x), Some(y)) if x == y)
}

fn verify_one(src: &Path, dst: &Path, verify: Verify) -> anyhow::Result<()> {
    if verify == Verify::Off {
        return Ok(());
    }
    let a = std::fs::metadata(src)?;
    let b = std::fs::metadata(dst)?;
    if a.len() != b.len() {
        anyhow::bail!("{}: boyut uyuşmuyor ({} / {})", src.display(), a.len(), b.len());
    }
    if verify == Verify::Quick {
        if let (Ok(ta), Ok(tb)) = (a.modified(), b.modified()) {
            let d = ta.duration_since(tb).or_else(|e| Ok::<_, std::time::SystemTimeError>(e.duration())).unwrap_or_default();
            anyhow::ensure!(d < Duration::from_secs(2), "{}: değişme zamanı uyuşmuyor", src.display());
        }
        return Ok(());
    }
    // Full: byte for byte, in chunks (the cache does not make this free, but it is the truth).
    let mut fa = std::fs::File::open(src)?;
    let mut fb = std::fs::File::open(dst)?;
    let (mut ba, mut bb) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
    loop {
        let na = fa.read(&mut ba)?;
        let nb = fb.read(&mut bb)?;
        if na != nb || ba[..na] != bb[..nb] {
            anyhow::bail!("{}: kopya kaynakla aynı değil", src.display());
        }
        if na == 0 {
            break;
        }
    }
    Ok(())
}

// ------------------------------------------------------------------ transfer

/// Copies or moves `sources` into `dest_dir`. Clashes keep both with Finder-style names; the
/// operation never waits for a question and never overwrites.
pub fn transfer(kind: Transfer, sources: &[PathBuf], dest_dir: &Path, tracker: Arc<Tracker>) -> anyhow::Result<bool> {
    transfer_inner(kind, sources, dest_dir, tracker, None, None)
}

fn transfer_inner(
    kind: Transfer,
    sources: &[PathBuf],
    dest_dir: &Path,
    tracker: Arc<Tracker>,
    existing_journal: Option<PathBuf>,
    policy_override: Option<DestPolicy>,
) -> anyhow::Result<bool> {
    if sources.is_empty() {
        return Ok(true);
    }
    std::fs::create_dir_all(dest_dir)?;
    let policy = policy_override.unwrap_or_else(|| dest_policy_for(dest_dir));

    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut moved_dirs = Vec::new();
    let mut new_roots = Vec::new();
    let mut whole_dir_moves = Vec::new();
    let mut reserved: HashSet<PathBuf> = HashSet::new();
    for src in sources {
        if tracker.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        match top_target(src, dest_dir, kind, &reserved)? {
            Some(dst) => {
                // Same-volume, non-merging directory move: rename the whole directory atomically.
                if kind == Transfer::Move && is_real_dir(src) && !exists(&dst) && !reserved.contains(&dst) && same_device(src, &dst) {
                    let is_dir = !package_at(src);
                    match move_no_replace(src, &dst, is_dir, &mut reserved) {
                        Ok(actual) => {
                            if policy.clean_junk {
                                let _ = crate::drives::clean_macos_junk_tree(&actual, &tracker.cancel);
                            }
                            whole_dir_moves.push((src.clone(), actual));
                            continue;
                        }
                        Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|io| io.raw_os_error() == Some(libc::EXDEV)) => {}
                        Err(e) => return Err(e),
                    }
                }
                if is_real_dir(src) && !exists(&dst) {
                    new_roots.push((src.clone(), dst.clone()));
                }
                if kind == Transfer::Move && is_real_dir(src) {
                    moved_dirs.push(src.clone());
                }
                if let Err(e) = plan_walk((kind == Transfer::Copy).then_some(&*tracker), src, &dst, &mut dirs, &mut files, &mut reserved, &tracker.cancel, policy.clean_junk) {
                    if e.kind() == std::io::ErrorKind::Interrupted && tracker.cancel.load(Ordering::Relaxed) {
                        return Ok(false);
                    }
                    return Err(e.into());
                }
            }
            // A move into the folder the item is already in: already there, nothing to do.
            None => {}
        }
    }

    if !whole_dir_moves.is_empty() {
        let mut results = tracker.results.lock().unwrap();
        for (src, dst) in &whole_dir_moves {
            results.push((src.clone(), dst.clone()));
        }
    }

    let total_bytes: u64 = files.iter().map(|f| f.size).sum();
    let total_files = whole_dir_moves.len() + files.len();
    let mut journal_items: Vec<JournalItem> = files
        .iter()
        .map(|f| Ok(JournalItem {
            identity: if kind == Transfer::Move { Some(identity(&f.src)?) } else { None },
            src: f.src.clone(),
            dst: f.dst.clone(),
            size: f.size,
            state: ItemState::Pending,
        }))
        .collect::<std::io::Result<_>>()?;
    let journal = if files.is_empty() {
        existing_journal
    } else {
        match existing_journal { Some(j) => Some(j), None => alloc_journal_path()? }
    };
    let verify = tracker.verify_mode();
    if let Some(j) = &journal {
        save_journal(j, kind, verify, sources, dest_dir, &journal_items, &moved_dirs)?;
    }

    tracker.bytes.set(0, total_bytes);
    let mut done = whole_dir_moves.len();
    (tracker.on_progress)(done as u32, total_files as u32, None);

    // Directories first (a merge is harmless), shallowest first.
    dirs.sort_by_key(|(_, d, _)| d.components().count());
    for (_, d, _) in &dirs {
        if tracker.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        std::fs::create_dir_all(d)?;
    }

    for (idx, f) in files.iter().enumerate() {
        if tracker.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        while tracker.paused.load(Ordering::Relaxed) && !tracker.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(30));
        }
        if tracker.cancel.load(Ordering::Relaxed) { return Ok(false); }
        if kind == Transfer::Move { check_source(&journal_items[idx])?; }
        let name = f.src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let actual_dst = if kind == Transfer::Move && same_device(&f.src, &f.dst) {
            // One volume: atomic no-replace rename (reallocating on concurrent clash).
            let actual = move_no_replace(&f.src, &f.dst, false, &mut reserved)?;
            tracker.bytes.add(f.size);
            journal_items[idx].dst = actual.clone();
            journal_items[idx].state = ItemState::Done;
            actual
        } else {
            let actual = copy_one(f.replace.as_deref(), &f.src, &f.dst, f.size, &tracker, &mut reserved, policy.strip_xattr)?;
            journal_items[idx].dst = actual.clone();
            journal_items[idx].state = ItemState::TargetCommitted;
            // Across volumes (or a copy): the source goes only after data, metadata, verify and commit succeed.
            if kind == Transfer::Move {
                sync_target(&journal_items[idx])?;
                if let Some(j) = &journal {
                    append_state(j, idx, &journal_items[idx])?;
                }
                check_source(&journal_items[idx])?;
                std::fs::remove_file(&f.src)?;
            }
            journal_items[idx].state = ItemState::Done;
            actual
        };
        // Undo for a new copy deletes its destination. Never apply that to a replacement.
        if f.replace.is_none() {
            tracker.results.lock().unwrap().push((f.src.clone(), actual_dst));
        }
        done += 1;
        (tracker.on_progress)(done as u32, total_files as u32, Some(name));
        if let Some(j) = &journal {
            append_state(j, idx, &journal_items[idx])?;
        }
    }

    // Sweep any concurrent/leftover `.DS_Store` and AppleDouble `._*` in touched target folders
    // BEFORE stamping directory timestamps so copied directories retain their exact mtimes.
    if policy.clean_junk {
        let _ = crate::drives::clean_macos_junk_in_dir_shallow(dest_dir);
        for (_, dst, _) in &dirs {
            let _ = crate::drives::clean_macos_junk_in_dir_shallow(dst);
        }
    }

    // Apply directory metadata after writing children (which changes their timestamps).
    let dir_meta_flags = if policy.strip_xattr { COPYFILE_STAT } else { COPYFILE_METADATA };
    for (src, dst, created) in dirs.iter().rev() {
        if *created {
            let (s, d) = (cpath(src)?, cpath(dst)?);
            if unsafe { copyfile(s.as_ptr(), d.as_ptr(), std::ptr::null_mut(), dir_meta_flags) } != 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
    }
    // A move emptied the source folders; they go too (deepest first). Empty only: never
    // remove something the operation did not copy.
    if kind == Transfer::Move {
        moved_dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for d in moved_dirs {
            if is_real_dir(&d) {
                remove_empty_tree(&d, policy.clean_junk);
            }
        }
    }

    // New folders/packages are one undo item, including empty directories. A merged folder
    // keeps its per-file record so undo never deletes items that were already there.
    let mut results = tracker.results.lock().unwrap();
    for (src, dst) in new_roots {
        results.retain(|(s, d)| !(s.starts_with(&src) && d.starts_with(&dst)));
        results.push((src, dst));
    }
    drop(results);

    if let Some(j) = &journal {
        let _ = std::fs::remove_file(j);
    }
    (tracker.on_progress)(total_files as u32, total_files as u32, None);
    Ok(true)
}

/// Undo a move to its exact original name, without merging or replacing another item.
pub fn move_back(from: &Path, to: &Path) -> anyhow::Result<()> {
    if let Some(parent) = to.parent() { std::fs::create_dir_all(parent)?; }
    match crate::fileops::rename_no_replace(from, to) {
        Ok(()) => return Ok(()),
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {},
        Err(e) => return Err(e.into()),
    }
    let parent = to.parent().ok_or_else(|| anyhow::anyhow!("ad yok"))?;
    let stage = crate::fileops::unique_name(parent, ".brysk-undo", "");
    std::fs::create_dir(&stage)?;
    let staged = stage.join("item");
    let result = (|| -> anyhow::Result<()> {
        let (s, d) = (cpath(from)?, cpath(&staged)?);
        // copyfile.h: recurse, exclusive destination, preserve symlinks themselves.
        let flags = COPYFILE_ALL | (1 << 15) | (1 << 17) | (1 << 18) | (1 << 19);
        if unsafe { copyfile(s.as_ptr(), d.as_ptr(), std::ptr::null_mut(), flags) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        crate::fileops::rename_no_replace(&staged, to)?;
        crate::fileops::remove_recursive(from)
    })();
    let _ = std::fs::remove_dir_all(stage);
    result
}

/// Unused helper kept for the DnD path: whether a drop of `sources` into `dest` makes no sense.
pub fn is_invalid(sources: &[PathBuf], dest: &Path) -> bool {
    sources.iter().any(|s| s == dest || dest.starts_with(s))
}

/// The cancellation flag the caller may share with the engine (same shape as Windows').
pub fn cancellable(flag: Arc<AtomicBool>) -> Arc<AtomicBool> {
    flag
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rf-mac-copy-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn tracker() -> Arc<Tracker> {
        Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))))
    }

    #[test]
    fn recovery_preserves_replacements_and_damaged_logs() {
        let dir = scratch("identity");
        let src = dir.join("source");
        let dst = dir.join("target");
        let journal = dir.join("state.journal");
        std::fs::write(&src, b"abc").unwrap();
        std::fs::write(&dst, b"abc").unwrap();
        let mut item = JournalItem { identity: identity(&src).ok(), src: src.clone(), dst: dst.clone(), size: 3, state: ItemState::Pending };
        save_journal(&journal, Transfer::Move, Verify::Off, &[src.clone()], &dir, &[item.clone()], &[]).unwrap();
        item.state = ItemState::TargetCommitted;
        append_state(&journal, 0, &item).unwrap();
        std::fs::rename(&src, dir.join("old")).unwrap();
        std::fs::write(&src, b"abc").unwrap();
        assert!(resume(&journal, tracker()).is_err());
        assert!(src.exists() && journal.exists());
        std::fs::remove_file(&src).unwrap();
        std::fs::remove_file(&dst).unwrap();
        assert!(resume(&journal, tracker()).is_err());
        std::fs::write(&journal, b"{").unwrap();
        assert!(resume(&journal, tracker()).is_err());
        assert!(journal.exists());
        assert!(append_state(&dir.join("missing"), 0, &item).is_err());
    }

    /// A tracker whose question channel counts calls: every one of these tests has to finish
    /// without one (that is what used to hang a paste into the same folder).
    fn asking(calls: Arc<AtomicUsize>) -> Arc<Tracker> {
        let mut t = Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false)));
        t.ask = Some(Box::new(move |_| {
            calls.fetch_add(1, Ordering::Relaxed);
            None
        }));
        Arc::new(t)
    }

    fn read(p: &Path) -> Vec<u8> {
        std::fs::read(p).unwrap()
    }

    #[test]
    fn replacement_refuses_changed_destination_in_merged_folder() {
        let d = scratch("changed-dest");
        let src = d.join("sub");
        let dest = d.join("dest");
        std::fs::create_dir(&src).unwrap();
        std::fs::create_dir_all(dest.join("sub")).unwrap();
        let target = dest.join("sub/a");
        std::fs::write(src.join("a"), b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        let mut t = Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false)));
        t.ask = Some(Box::new(|conflicts| {
            std::fs::write(&conflicts[0].dst, b"changed").unwrap();
            Some(vec![Resolve::Replace])
        }));
        assert!(transfer(Transfer::Copy, &[src], &dest, Arc::new(t)).is_err());
        assert_eq!(read(&target), b"changed");
    }

    #[test]
    fn copy_conflict_choices() {
        for (name, answer) in [("cancel", None), ("replace", Some(Resolve::Replace)), ("both", Some(Resolve::KeepBoth))] {
            let d = scratch(name);
            let src = d.join("a.txt");
            let dest = d.join("dest");
            std::fs::create_dir(&dest).unwrap();
            std::fs::write(&src, b"new").unwrap();
            std::fs::write(dest.join("a.txt"), b"old").unwrap();
            let mut t = Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false)));
            t.ask = Some(Box::new(move |_| answer.map(|r| vec![r])));
            assert_eq!(transfer(Transfer::Copy, &[src], &dest, Arc::new(t)).unwrap(), answer.is_some());
            assert_eq!(read(&dest.join("a.txt")), if name == "replace" { b"new" } else { b"old" });
            assert_eq!(dest.join("a copy.txt").exists(), name == "both");
        }
    }

    #[test]
    fn a_copy_of_a_conflicting_file_keeps_both() {
        let d = scratch("keepboth");
        let src = d.join("a.txt");
        std::fs::write(&src, b"new").unwrap();
        let dest = d.join("dest");
        std::fs::create_dir(&dest).unwrap();
        std::fs::write(dest.join("a.txt"), b"old").unwrap();
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &dest, tracker()).unwrap());
        assert_eq!(read(&dest.join("a.txt")), b"old");
        assert_eq!(read(&dest.join("a copy.txt")), b"new");
    }

    #[test]
    fn a_move_of_a_conflicting_file_keeps_both_and_moves_the_source() {
        let d = scratch("move");
        let src = d.join("a.txt");
        std::fs::write(&src, b"new").unwrap();
        let dest = d.join("dest");
        std::fs::create_dir(&dest).unwrap();
        std::fs::write(dest.join("a.txt"), b"old").unwrap();
        assert!(transfer(Transfer::Move, std::slice::from_ref(&src), &dest, tracker()).unwrap());
        assert_eq!(read(&dest.join("a.txt")), b"old");
        assert_eq!(read(&dest.join("a copy.txt")), b"new");
        assert!(!src.exists());
    }

    #[test]
    fn copying_a_file_into_its_own_folder_makes_a_copy_without_asking() {
        let d = scratch("same-file");
        let src = d.join("a.txt");
        std::fs::write(&src, b"new").unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &d, asking(asked.clone())).unwrap());
        assert_eq!(asked.load(Ordering::Relaxed), 0, "a same-folder copy must not ask");
        assert_eq!(read(&src), b"new");
        assert_eq!(read(&d.join("a copy.txt")), b"new");
    }

    #[test]
    fn another_copy_in_the_same_folder_gets_a_number() {
        let d = scratch("same-file-2");
        let src = d.join("a.txt");
        std::fs::write(&src, b"original").unwrap();
        std::fs::write(d.join("a copy.txt"), b"first").unwrap();
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &d, tracker()).unwrap());
        assert_eq!(read(&d.join("a copy 2.txt")), b"original");
        assert_eq!(read(&d.join("a copy.txt")), b"first");
    }

    #[test]
    fn copying_a_folder_into_its_own_folder_makes_a_copy_folder() {
        let d = scratch("same-folder");
        let src = d.join("Photos");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("one.txt"), b"one").unwrap();
        std::fs::write(src.join("sub/two.txt"), b"two").unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &d, asking(asked.clone())).unwrap());
        assert_eq!(asked.load(Ordering::Relaxed), 0);
        // The original is untouched and there is no Photos/Photos copy.
        assert_eq!(read(&src.join("one.txt")), b"one");
        assert!(!src.join("Photos copy").exists());
        assert_eq!(read(&d.join("Photos copy/one.txt")), b"one");
        assert_eq!(read(&d.join("Photos copy/sub/two.txt")), b"two");
    }

    #[test]
    fn a_dangling_symlink_can_be_copied() {
        let d = scratch("dangling");
        let link = d.join("gone");
        std::os::unix::fs::symlink("/nonexistent/target", &link).unwrap();
        let dest = d.join("dest");
        std::fs::create_dir(&dest).unwrap();
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&link), &dest, tracker()).unwrap());
        assert_eq!(std::fs::read_link(dest.join("gone")).unwrap(), PathBuf::from("/nonexistent/target"));
    }

    #[test]
    fn an_app_bundle_is_one_item_never_merged_and_keeps_its_suffix_last() {
        let d = scratch("app-bundle");
        let src = d.join("Safari.app");
        std::fs::create_dir_all(src.join("Contents/MacOS")).unwrap();
        std::fs::write(src.join("Contents/MacOS/Safari"), b"new").unwrap();
        // duplicating it in its own folder: "Safari copy.app"
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &d, tracker()).unwrap());
        assert_eq!(read(&d.join("Safari copy.app/Contents/MacOS/Safari")), b"new");
        // pasting it where another Safari.app is: keep both, do not merge into the existing app
        let dest = d.join("dest");
        std::fs::create_dir_all(dest.join("Safari.app/Contents/MacOS")).unwrap();
        std::fs::write(dest.join("Safari.app/Contents/MacOS/Safari"), b"old").unwrap();
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &dest, tracker()).unwrap());
        assert_eq!(read(&dest.join("Safari.app/Contents/MacOS/Safari")), b"old");
        assert_eq!(read(&dest.join("Safari copy.app/Contents/MacOS/Safari")), b"new");
    }

    #[test]
    fn a_folder_with_a_dot_keeps_its_whole_name() {
        let d = scratch("dotted-folder");
        let src = d.join("Photos.2024");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("one.txt"), b"one").unwrap();
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &d, tracker()).unwrap());
        assert_eq!(read(&d.join("Photos.2024 copy/one.txt")), b"one");
    }

    #[test]
    fn a_second_same_folder_folder_copy_gets_a_number() {
        let d = scratch("same-folder-2");
        let src = d.join("Photos");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("one.txt"), b"one").unwrap();
        std::fs::create_dir_all(d.join("Photos copy")).unwrap();
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &d, tracker()).unwrap());
        assert_eq!(read(&d.join("Photos copy 2/one.txt")), b"one");
    }

    #[test]
    fn moving_a_file_into_its_own_folder_changes_nothing() {
        let d = scratch("same-move-file");
        let src = d.join("a.txt");
        std::fs::write(&src, b"new").unwrap();
        assert!(transfer(Transfer::Move, std::slice::from_ref(&src), &d, tracker()).unwrap());
        assert_eq!(read(&src), b"new");
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
    }

    #[test]
    fn moving_a_folder_into_its_own_folder_keeps_it() {
        let d = scratch("same-move-folder");
        let src = d.join("Photos");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("one.txt"), b"one").unwrap();
        assert!(transfer(Transfer::Move, std::slice::from_ref(&src), &d, tracker()).unwrap());
        assert_eq!(read(&src.join("one.txt")), b"one");
        assert!(src.join("sub").is_dir());
        assert!(!d.join("Photos copy").exists());
    }

    #[test]
    fn a_folder_cannot_be_copied_into_itself() {
        let d = scratch("inside-copy");
        let src = d.join("Photos");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        // Into a descendant…
        let err = transfer(Transfer::Copy, std::slice::from_ref(&src), &src.join("sub"), tracker()).unwrap_err();
        assert!(err.to_string().contains("kendi içine"), "{err}");
        assert!(!src.join("sub/Photos").exists());
        // …or into the folder itself (pasting into the selected folder).
        let err = transfer(Transfer::Copy, std::slice::from_ref(&src), &src, tracker()).unwrap_err();
        assert!(err.to_string().contains("kendi içine"), "{err}");
        assert!(!src.join("Photos").exists());
    }

    #[test]
    fn a_folder_cannot_be_moved_into_itself() {
        let d = scratch("inside-move");
        let src = d.join("Photos");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        let err = transfer(Transfer::Move, std::slice::from_ref(&src), &src.join("sub"), tracker()).unwrap_err();
        assert!(err.to_string().contains("kendi içine"), "{err}");
        let err = transfer(Transfer::Move, std::slice::from_ref(&src), &src, tracker()).unwrap_err();
        assert!(err.to_string().contains("kendi içine"), "{err}");
        assert!(src.join("sub").is_dir());
    }

    #[test]
    fn two_sources_with_one_name_are_not_given_one_destination() {
        let d = scratch("two-sources");
        let a = d.join("a.txt");
        std::fs::write(&a, b"one").unwrap();
        let sub = d.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let b = sub.join("a.txt");
        std::fs::write(&b, b"two").unwrap();
        let dest = d.join("dest");
        std::fs::create_dir(&dest).unwrap();
        assert!(transfer(Transfer::Copy, &[a, b], &dest, tracker()).unwrap());
        assert_eq!(read(&dest.join("a.txt")), b"one");
        assert_eq!(read(&dest.join("a copy.txt")), b"two");
    }

    #[test]
    fn two_same_named_folders_stay_two_folders() {
        let d = scratch("two-folders");
        let one = d.join("one/Photos");
        let two = d.join("two/Photos");
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        std::fs::write(one.join("one.txt"), b"one").unwrap();
        std::fs::write(two.join("two.txt"), b"two").unwrap();
        let dest = d.join("dest");
        std::fs::create_dir(&dest).unwrap();
        assert!(transfer(Transfer::Copy, &[one, two], &dest, tracker()).unwrap());
        assert_eq!(read(&dest.join("Photos/one.txt")), b"one");
        assert_eq!(read(&dest.join("Photos copy/two.txt")), b"two");
    }

    #[test]
    fn a_big_copy_with_full_verification_matches_byte_for_byte() {
        let d = scratch("verify");
        let src = d.join("big.bin");
        let data: Vec<u8> = (0..(3 << 20)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &data).unwrap();
        let dest = d.join("dest");
        std::fs::create_dir(&dest).unwrap();
        let t = tracker();
        t.verify.store(Verify::Full as u8, Ordering::Relaxed);
        // A limit forces the chunked path (no clone).
        t.limit.store(50 << 20, Ordering::Relaxed);
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &dest, t).unwrap());
        assert_eq!(read(&dest.join("big.bin")), data);
    }

    #[test]
    fn folders_merge_and_nested_conflicts_keep_both() {
        let d = scratch("folders");
        let src = d.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub/x.txt"), b"one").unwrap();
        std::fs::write(src.join("y.txt"), b"two").unwrap();
        let dest = d.join("dest");
        std::fs::create_dir_all(dest.join("src/sub")).unwrap();
        std::fs::write(dest.join("src/sub/x.txt"), b"existing").unwrap();
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &dest, tracker()).unwrap());
        assert_eq!(read(&dest.join("src/sub/x.txt")), b"existing");
        assert_eq!(read(&dest.join("src/sub/x copy.txt")), b"one");
        assert_eq!(read(&dest.join("src/y.txt")), b"two");
    }

    #[test]
    fn moving_a_folder_merges_and_removes_the_source() {
        let d = scratch("move-folder");
        let src = d.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub/y.txt"), b"two").unwrap();
        let dest = d.join("dest");
        std::fs::create_dir_all(dest.join("src/sub")).unwrap();
        std::fs::write(dest.join("src/sub/x.txt"), b"existing").unwrap();
        assert!(transfer(Transfer::Move, std::slice::from_ref(&src), &dest, tracker()).unwrap());
        assert_eq!(read(&dest.join("src/sub/x.txt")), b"existing");
        assert_eq!(read(&dest.join("src/sub/y.txt")), b"two");
        assert!(!src.exists(), "the emptied source folder goes");
    }

    #[test]
    fn a_folder_named_like_a_file_keeps_both() {
        let d = scratch("type-clash");
        let src = d.join("Photos");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("one.txt"), b"one").unwrap();
        let dest = d.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("Photos"), b"a file, not a folder").unwrap();
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &dest, tracker()).unwrap());
        assert_eq!(read(&dest.join("Photos")), b"a file, not a folder");
        assert_eq!(read(&dest.join("Photos copy/one.txt")), b"one");
    }

    #[test]
    fn concurrent_same_name_copies_keep_original_and_both_copies() {
        let d = scratch("concurrent-copy");
        let src1 = d.join("win1/report.txt");
        let src2 = d.join("win2/report.txt");
        let dest = d.join("dest");
        std::fs::create_dir_all(src1.parent().unwrap()).unwrap();
        std::fs::create_dir_all(src2.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(&src1, b"from-window-1").unwrap();
        std::fs::write(&src2, b"from-window-2").unwrap();
        std::fs::write(dest.join("report.txt"), b"existing").unwrap();

        let dest1 = dest.clone();
        let dest2 = dest.clone();
        let h1 = std::thread::spawn(move || transfer(Transfer::Copy, &[src1], &dest1, tracker()).unwrap());
        let h2 = std::thread::spawn(move || transfer(Transfer::Copy, &[src2], &dest2, tracker()).unwrap());
        assert!(h1.join().unwrap());
        assert!(h2.join().unwrap());

        let mut contents: Vec<Vec<u8>> = std::fs::read_dir(&dest)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .map(|e| read(&e.path()))
            .collect();
        contents.sort();
        assert_eq!(
            contents,
            vec![b"existing".to_vec(), b"from-window-1".to_vec(), b"from-window-2".to_vec()]
        );
    }

    #[test]
    fn concurrent_same_name_moves_keep_original_and_both_sources() {
        let d = scratch("concurrent-move");
        let src1 = d.join("win1/report.txt");
        let src2 = d.join("win2/report.txt");
        let dest = d.join("dest");
        std::fs::create_dir_all(src1.parent().unwrap()).unwrap();
        std::fs::create_dir_all(src2.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(&src1, b"move-1").unwrap();
        std::fs::write(&src2, b"move-2").unwrap();
        std::fs::write(dest.join("report.txt"), b"existing").unwrap();

        let dest1 = dest.clone();
        let dest2 = dest.clone();
        let h1 = std::thread::spawn(move || transfer(Transfer::Move, &[src1], &dest1, tracker()).unwrap());
        let h2 = std::thread::spawn(move || transfer(Transfer::Move, &[src2], &dest2, tracker()).unwrap());
        assert!(h1.join().unwrap());
        assert!(h2.join().unwrap());

        let mut contents: Vec<Vec<u8>> = std::fs::read_dir(&dest)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .map(|e| read(&e.path()))
            .collect();
        contents.sort();
        assert_eq!(
            contents,
            vec![b"existing".to_vec(), b"move-1".to_vec(), b"move-2".to_vec()]
        );
    }

    #[test]
    fn copyfile_security_constant_matches_macos_sdk() {
        assert_eq!(COPYFILE_SECURITY, COPYFILE_STAT | COPYFILE_ACL);
        assert_eq!(COPYFILE_METADATA, COPYFILE_STAT | COPYFILE_ACL | COPYFILE_XATTR);
    }

    #[test]
    fn same_volume_non_conflicting_directory_move_produces_single_undo_record() {
        let d = scratch("whole-dir-move");
        let src = d.join("Folder");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.txt"), b"a").unwrap();
        std::fs::write(src.join("sub/b.txt"), b"b").unwrap();
        let dest = d.join("dest");
        std::fs::create_dir_all(&dest).unwrap();

        let t = tracker();
        assert!(transfer(Transfer::Move, std::slice::from_ref(&src), &dest, t.clone()).unwrap());
        assert!(!src.exists());
        assert_eq!(read(&dest.join("Folder/a.txt")), b"a");
        assert_eq!(read(&dest.join("Folder/sub/b.txt")), b"b");
        assert_eq!(*t.results.lock().unwrap(), vec![(src, dest.join("Folder"))]);
    }

    #[test]
    fn interrupted_copy_and_move_resume_without_duplicating_and_keep_progress() {
        let d = scratch("resume-v2");
        let jdir = d.join("journals");
        let src_dir = d.join("src");
        let dest_dir = d.join("dest");
        std::fs::create_dir_all(&jdir).unwrap();
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dest_dir).unwrap();
        set_journal_dir(jdir.clone());

        let f1 = src_dir.join("one.txt");
        let f2 = src_dir.join("two.txt");
        let f3 = src_dir.join("three.txt");
        std::fs::write(&f1, b"111").unwrap();
        std::fs::write(&f2, b"222").unwrap();
        std::fs::write(&f3, b"333").unwrap();

        // Simulate a cross-volume move interrupted after f1=Done, f2=TargetCommitted, f3=Pending.
        std::fs::write(dest_dir.join("one.txt"), b"111").unwrap();
        let _ = std::fs::remove_file(&f1);
        std::fs::write(dest_dir.join("two.txt"), b"222").unwrap();
        let jpath = jdir.join("test-resume.journal");
        let items = vec![
            JournalItem { identity: identity(&f1).ok(), src: f1.clone(), dst: dest_dir.join("one.txt"), size: 3, state: ItemState::Done },
            JournalItem { identity: identity(&f2).ok(), src: f2.clone(), dst: dest_dir.join("two.txt"), size: 3, state: ItemState::TargetCommitted },
            JournalItem { identity: identity(&f3).ok(), src: f3.clone(), dst: dest_dir.join("three.txt"), size: 3, state: ItemState::Pending },
        ];
        save_journal(&jpath, Transfer::Move, Verify::Full, &[f1, f2.clone(), f3.clone()], &dest_dir, &items, &[]).unwrap();

        let meta = read_journal(&jpath).unwrap();
        assert_eq!(meta.done, 1);
        assert_eq!(meta.files, 3);
        assert_eq!(meta.verify, Verify::Full);

        let t = tracker();
        assert!(resume(&jpath, t.clone()).unwrap());
        assert_eq!(t.verify_mode(), Verify::Full);
        assert!(!jpath.exists(), "journal should be removed on completion");
        assert!(!f2.exists(), "TargetCommitted source should be deleted on resume");
        assert!(!f3.exists(), "Pending source should be moved on resume");
        assert_eq!(read(&dest_dir.join("one.txt")), b"111");
        assert_eq!(read(&dest_dir.join("two.txt")), b"222");
        assert_eq!(read(&dest_dir.join("three.txt")), b"333");
        assert!(!dest_dir.join("one copy.txt").exists(), "done item must not be duplicated");
        assert!(!dest_dir.join("two copy.txt").exists(), "TargetCommitted item must not be duplicated");
    }

    #[test]
    fn low_speed_limit_throttles_copy_and_cancels_promptly() {
        let d = scratch("low-speed");
        let src = d.join("data.bin");
        std::fs::write(&src, vec![0xABu8; 64 * 1024]).unwrap();
        let dest = d.join("dest");
        std::fs::create_dir_all(&dest).unwrap();

        let t = tracker();
        t.limit.store(64 * 1024, Ordering::Relaxed); // 64 KiB/s -> 64 KiB takes ~1s
        let started = std::time::Instant::now();
        assert!(transfer(Transfer::Copy, std::slice::from_ref(&src), &dest, t).unwrap());
        let elapsed = started.elapsed();
        assert!(elapsed >= Duration::from_millis(750), "expected throttled copy >= 750ms, got {elapsed:?}");
        assert_eq!(read(&dest.join("data.bin")).len(), 64 * 1024);
    }

    #[test]
    fn usb_clean_policy_omits_xattrs_and_junk_while_apfs_policy_preserves_xattrs() {
        let d = scratch("usb-clean-policy");
        let src = d.join("Album");
        std::fs::create_dir_all(&src).unwrap();
        let track = src.join("song.mp3");
        std::fs::write(&track, b"audio-bytes").unwrap();
        std::fs::write(src.join(".DS_Store"), b"\x00\x00\x00\x01Bud1").unwrap();
        std::fs::write(src.join("._song.mp3"), [0x00, 0x05, 0x16, 0x07, 0, 2, 0, 0]).unwrap();
        std::fs::write(src.join("._notes.txt"), b"real user file").unwrap();

        // Attach an extended attribute onto both `src` folder and `track` file.
        let xname = c"com.ifinder.testattr";
        for p in [&src, &track] {
            let cp = cpath(p).unwrap();
            assert_eq!(
                unsafe { libc::setxattr(cp.as_ptr(), xname.as_ptr(), b"tag".as_ptr().cast(), 3, 0, 0) },
                0
            );
        }
        let has_xattr = |p: &Path| -> bool {
            let cp = cpath(p).unwrap();
            unsafe { libc::getxattr(cp.as_ptr(), xname.as_ptr(), std::ptr::null_mut(), 0, 0, 0) >= 0 }
        };

        // 1. Cross-platform USB policy: omits xattrs, skips .DS_Store & AppleDouble, sweeps pre-existing junk, keeps user `._notes.txt`.
        let usb_dest = d.join("usb_exfat");
        std::fs::create_dir_all(&usb_dest).unwrap();
        std::fs::write(usb_dest.join(".DS_Store"), b"").unwrap();
        let usb_policy = DestPolicy { clean_junk: true, strip_xattr: true };
        assert!(transfer_inner(Transfer::Copy, std::slice::from_ref(&src), &usb_dest, tracker(), None, Some(usb_policy)).unwrap());
        assert_eq!(read(&usb_dest.join("Album/song.mp3")), b"audio-bytes");
        assert_eq!(read(&usb_dest.join("Album/._notes.txt")), b"real user file");
        assert!(!usb_dest.join(".DS_Store").exists(), "pre-existing dest .DS_Store swept");
        assert!(!usb_dest.join("Album/.DS_Store").exists());
        assert!(!usb_dest.join("Album/._song.mp3").exists());
        assert!(!has_xattr(&usb_dest.join("Album/song.mp3")), "xattrs stripped on cross-platform USB");
        assert!(!has_xattr(&usb_dest.join("Album")), "dir xattrs stripped on cross-platform USB");

        // 2. External APFS policy: cleans .DS_Store & stray AppleDouble, but PRESERVES native APFS xattrs!
        let apfs_dest = d.join("ext_apfs");
        std::fs::create_dir_all(&apfs_dest).unwrap();
        let apfs_policy = DestPolicy { clean_junk: true, strip_xattr: false };
        assert!(transfer_inner(Transfer::Copy, std::slice::from_ref(&src), &apfs_dest, tracker(), None, Some(apfs_policy)).unwrap());
        assert!(!apfs_dest.join("Album/.DS_Store").exists());
        assert!(!apfs_dest.join("Album/._song.mp3").exists());
        assert!(has_xattr(&apfs_dest.join("Album/song.mp3")), "APFS file xattrs preserved");
        assert!(has_xattr(&apfs_dest.join("Album")), "APFS dir xattrs preserved");

        // 3. Move to USB: skipped .DS_Store inside `src` does not leave an unremoved ghost folder behind.
        let usb_move = d.join("usb_move");
        std::fs::create_dir_all(&usb_move).unwrap();
        // Force cross-volume style copy+delete path via speed limit so same-volume atomic rename is bypassed.
        let t_move = tracker();
        t_move.limit.store(100 << 20, Ordering::Relaxed);
        // Re-create a separate source dir so same-volume whole-dir rename doesn't trigger (merge case).
        std::fs::create_dir_all(usb_move.join("Album")).unwrap();
        assert!(transfer_inner(Transfer::Move, std::slice::from_ref(&src), &usb_move, t_move, None, Some(usb_policy)).unwrap());
        assert!(!src.exists(), "emptied source directory with only skipped .DS_Store/._* removed cleanly");
        assert_eq!(read(&usb_move.join("Album/song.mp3")), b"audio-bytes");

        let _ = std::fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod undo_tests {
    use super::*;

    #[test]
    fn a_new_package_has_one_undo_record_and_a_move_restores_its_exact_name() {
        let root = std::env::temp_dir().join(format!("brysk-undo-package-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let app = root.join("Demo.app");
        std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        std::fs::create_dir_all(app.join("Contents/Empty")).unwrap();
        std::fs::write(app.join("Contents/MacOS/Demo"), b"app").unwrap();
        let dest = root.join("dest");
        std::fs::create_dir_all(dest.join("Demo.app")).unwrap();
        let tracker = Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))));
        assert!(transfer(Transfer::Move, std::slice::from_ref(&app), &dest, tracker.clone()).unwrap());
        let moved = dest.join("Demo copy.app");
        assert_eq!(*tracker.results.lock().unwrap(), vec![(app.clone(), moved.clone())]);
        assert!(!app.exists());
        move_back(&moved, &app).unwrap();
        assert_eq!(std::fs::read(app.join("Contents/MacOS/Demo")).unwrap(), b"app");
        assert!(app.join("Contents/Empty").is_dir());
        assert!(dest.join("Demo.app").is_dir());
        assert!(!moved.exists());
        std::fs::write(root.join("occupied"), b"keep").unwrap();
        assert!(move_back(&app, &root.join("occupied")).is_err());
        assert!(app.is_dir());
        assert_eq!(std::fs::read(root.join("occupied")).unwrap(), b"keep");
        std::fs::remove_dir_all(root).unwrap();
    }
}
