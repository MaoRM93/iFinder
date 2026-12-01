//! Permanent deletion, the macOS half of `rf-win::fastdelete`: `unlinkat`/`remove_dir_all`
//! over a worker pool, with the same cancellation and progress contract.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use crate::fileops::Tracker;

const DELETE_BATCH_SIZE: usize = 64;

enum DeleteFrame {
    Dir { path: PathBuf, iter: std::fs::ReadDir },
}

/// Deletes `paths` for good using an explicit directory stack and batched cancellation checks;
/// returns `Ok(false)` when cancelled part way. Symlinks are unlinked without following targets.
pub fn delete_permanent(paths: &[PathBuf], tracker: Arc<Tracker>, _threads: usize) -> anyhow::Result<bool> {
    let mut deleted: u32 = 0;
    let mut root_idx = 0usize;
    let mut stack: Vec<DeleteFrame> = Vec::new();
    let mut last_name: Option<String> = None;

    let report = |done: u32, remaining: usize, name: Option<String>| {
        let total = done.saturating_add(remaining as u32).max(done);
        (tracker.on_progress)(done, total, name);
    };

    while root_idx < paths.len() || !stack.is_empty() {
        if tracker.cancel.load(Ordering::Relaxed) {
            let remaining = (paths.len() - root_idx) + stack.len();
            report(deleted, remaining, last_name);
            return Ok(false);
        }
        while tracker.paused.load(Ordering::Relaxed) && !tracker.cancel.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(30));
        }

        if stack.is_empty() {
            let p = &paths[root_idx];
            root_idx += 1;
            last_name = p.file_name().map(|n| n.to_string_lossy().into_owned());
            let md = std::fs::symlink_metadata(p)?;
            if md.is_dir() && !md.file_type().is_symlink() {
                stack.push(DeleteFrame::Dir {
                    path: p.clone(),
                    iter: std::fs::read_dir(p)?,
                });
            } else {
                std::fs::remove_file(p)?;
                deleted = deleted.saturating_add(1);
                tracker.results.lock().unwrap().push((p.clone(), PathBuf::new()));
                report(deleted, paths.len() - root_idx, last_name.clone());
            }
            continue;
        }

        let mut ops_in_batch = 0usize;
        while ops_in_batch < DELETE_BATCH_SIZE {
            if tracker.cancel.load(Ordering::Relaxed) {
                let remaining = (paths.len() - root_idx) + stack.len();
                report(deleted, remaining, last_name);
                return Ok(false);
            }
            let Some(DeleteFrame::Dir { path, mut iter }) = stack.pop() else {
                break;
            };
            let mut pushed_child = false;
            loop {
                match iter.next() {
                    Some(Ok(entry)) => {
                        let ep = entry.path();
                        last_name = ep.file_name().map(|n| n.to_string_lossy().into_owned());
                        let ft = entry.file_type()?;
                        if ft.is_dir() && !ft.is_symlink() {
                            stack.push(DeleteFrame::Dir { path: path.clone(), iter });
                            stack.push(DeleteFrame::Dir {
                                path: ep.clone(),
                                iter: std::fs::read_dir(&ep)?,
                            });
                            pushed_child = true;
                            break;
                        } else {
                            std::fs::remove_file(&ep)?;
                            deleted = deleted.saturating_add(1);
                            ops_in_batch += 1;
                            if ops_in_batch >= DELETE_BATCH_SIZE {
                                stack.push(DeleteFrame::Dir { path, iter });
                                pushed_child = true;
                                break;
                            }
                        }
                    }
                    Some(Err(e)) => return Err(e.into()),
                    None => {
                        std::fs::remove_dir(&path)?;
                        deleted = deleted.saturating_add(1);
                        ops_in_batch += 1;
                        if stack.is_empty() {
                            tracker.results.lock().unwrap().push((path, PathBuf::new()));
                        }
                        break;
                    }
                }
            }
            if pushed_child && ops_in_batch >= DELETE_BATCH_SIZE {
                break;
            }
        }

        let remaining = (paths.len() - root_idx) + stack.len();
        report(deleted, remaining, last_name.clone());
    }

    report(deleted, 0, None);
    Ok(true)
}

/// The same with no shell involved (macOS has no shell engine at all).
pub fn delete_without_shell(paths: &[PathBuf], tracker: Arc<Tracker>, threads: usize) -> anyhow::Result<bool> {
    delete_permanent(paths, tracker, threads)
}

/// How many workers a deletion should use: one per folder with files, capped.
pub fn threads_for(paths: &[PathBuf]) -> usize {
    paths.len().clamp(1, std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::Mutex;

    #[test]
    fn permanent_delete_cancels_inside_single_large_directory_and_preserves_symlink_targets() {
        let root = std::env::temp_dir().join(format!("ifinder-fastdelete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let target_dir = root.join("large");
        let outside_dir = root.join("outside");
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        let outside_file = outside_dir.join("keep.txt");
        std::fs::write(&outside_file, b"keep").unwrap();
        std::os::unix::fs::symlink(&outside_dir, target_dir.join("link_to_outside")).unwrap();

        for i in 0..300 {
            std::fs::write(target_dir.join(format!("f_{i:03}.txt")), b"x").unwrap();
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_cb = cancel.clone();
        let progress = Arc::new(Mutex::new(Vec::<(u32, u32)>::new()));
        let progress_cb = progress.clone();
        let tracker = Arc::new(Tracker::new(
            Box::new(move |done, total, _| {
                progress_cb.lock().unwrap().push((done, total));
                if done >= 64 {
                    cancel_cb.store(true, Ordering::Relaxed);
                }
            }),
            cancel,
        ));

        let finished = delete_permanent(std::slice::from_ref(&target_dir), tracker, 1).unwrap();
        assert!(!finished, "deletion must stop mid-directory on cancel");
        assert!(target_dir.exists(), "directory should not be fully deleted");
        let remaining = std::fs::read_dir(&target_dir).unwrap().count();
        assert!(remaining > 0 && remaining < 301, "expected partial deletion, got {remaining} remaining");
        assert!(outside_file.exists(), "symlink target must never be deleted");

        let _ = std::fs::remove_dir_all(&root);
    }
}
