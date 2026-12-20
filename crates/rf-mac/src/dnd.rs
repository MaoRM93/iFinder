//! Drag and drop helpers.
//!
//! GPUI hands drops to the app as a list of paths on macOS too, so the transfer rules are the
//! same as the Windows ones and only the OLE drag-out is absent (GPUI's own drag source does
//! that job).

use std::path::{Path, PathBuf};

use crate::fileops::Transfer;

pub type DROPEFFECT = u32;
pub const DROPEFFECT_NONE: DROPEFFECT = 0;
pub const DROPEFFECT_COPY: DROPEFFECT = 1;
pub const DROPEFFECT_MOVE: DROPEFFECT = 2;
pub const DROPEFFECT_LINK: DROPEFFECT = 4;

/// Starts a native drag of `items` (Windows: OLE DoDragDrop). GPUI's drag source is what the
/// file list uses on macOS; nothing to start from here.
pub fn drag_out(_ui_thread: u32, _items: &[PathBuf]) -> anyhow::Result<DROPEFFECT> {
    Ok(DROPEFFECT_NONE)
}

pub fn drag_out_copy_only(_ui_thread: u32, _items: &[PathBuf]) -> anyhow::Result<DROPEFFECT> {
    Ok(DROPEFFECT_NONE)
}

/// An external drop onto `dest_dir`: Ctrl copies, Shift moves, otherwise the Windows rule
/// (same volume moves, another volume copies). macOS has no drive letters, so "same volume"
/// is the same mount point.
pub fn default_transfer(sources: &[PathBuf], dest_dir: &Path, ctrl: bool, shift: bool) -> Transfer {
    if ctrl {
        return Transfer::Copy;
    }
    if shift {
        return Transfer::Move;
    }
    let mount = |p: &Path| crate::drives::mount_of(p).map(|d| d.root);
    match (sources.first().and_then(|s| mount(s)), mount(dest_dir)) {
        (Some(a), Some(b)) if a == b => Transfer::Move,
        _ => Transfer::Copy,
    }
}

/// A drop that makes no sense: into itself or a folder below it, or into the folder it is
/// already in.
pub fn is_invalid_drop(sources: &[PathBuf], dest_dir: &Path) -> bool {
    sources.iter().any(|s| dest_dir == s || dest_dir.starts_with(s)) || sources.iter().all(|s| s.parent() == Some(dest_dir))
}

fn temporary_export(path: &Path) -> bool {
    path.starts_with("/private/var/folders") || path.starts_with("/var/folders")
        || path.starts_with("/private/tmp") || path.starts_with("/tmp")
}

fn chat_export(path: &Path) -> bool {
    path.components().any(|c| {
        let name = c.as_os_str().as_encoded_bytes();
        [b"com.tencent.xinWeChat".as_slice(), b"com.tencent.WeChat", b"xwechat_files", b"WeChat Files"]
            .iter().any(|id| name.eq_ignore_ascii_case(id))
    })
}

// GPUI supplies the legacy filenames at drag-enter. Some applications publish
// the actual URL only when the destination reads the pasteboard at drop time.
pub fn dropped_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    use objc2_app_kit::{NSPasteboard, NSPasteboardNameDrag, NSPasteboardTypeFileURL};
    use objc2_foundation::{NSString, NSURL};
    objc2::rc::autoreleasepool(|_| {
        let decode = |s: &NSString| {
            let url = NSURL::URLWithString(s)?;
            if !url.isFileURL() { return None; }
            url.path().map(|p| PathBuf::from(p.to_string()))
        };
        let mut items = None;
        paths.iter().enumerate().map(|(i, raw)| {
            let path = raw.to_str().filter(|s| s.starts_with("file://"))
                .and_then(|s| decode(&NSString::from_str(s))).unwrap_or_else(|| raw.clone());
            // Internal drags may leave an unrelated system pasteboard behind.
            // Never substitute another path for an ordinary local file.
            if !(chat_export(&path) || temporary_export(&path)) || std::fs::symlink_metadata(&path).is_ok() {
                return path;
            }
            let board = items.get_or_insert_with(|| {
                NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag }).pasteboardItems()
            });
            board.as_ref().filter(|v| v.len() == paths.len())
                .and_then(|v| v.objectAtIndex(i).stringForType(unsafe { NSPasteboardTypeFileURL }))
                .and_then(|s| decode(&s))
                .filter(|p| p.is_absolute() && chat_export(p) && p.file_name() == path.file_name())
                .unwrap_or(path)
        }).collect()
    })
}

pub fn needs_export_copy(paths: &[PathBuf]) -> bool {
    paths.iter().any(|p| chat_export(p) || (temporary_export(p) && !p.try_exists().unwrap_or(true)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decodes_drop_urls_and_preserves_regular_paths() {
        let paths = dropped_paths(&["file:///Users/me/a%20b.txt".into(), "/Users/me/a%20b.txt".into()]);
        assert_eq!(paths, [PathBuf::from("/Users/me/a b.txt"), PathBuf::from("/Users/me/a%20b.txt")]);
        assert!(needs_export_copy(&["/Users/me/Library/Containers/com.tencent.xinWeChat/Data/tmp/a.txt".into()]));
        assert!(!needs_export_copy(&["/Users/me/Documents/WeChat.txt".into()]));
    }
}
