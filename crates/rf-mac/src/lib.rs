//! Native macOS services for iFinder.
//! Every function in this crate may block (disk, network, AppKit); never call them on the UI
//! thread unless the module says otherwise.

pub type WindowHandle = isize;

pub fn process_age_ms() -> u64 {
    use std::sync::OnceLock;
    static SINCE: OnceLock<std::time::Instant> = OnceLock::new();
    SINCE.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

// ---- modules with a macOS implementation ----
pub mod accent;
pub mod clipboard;
pub mod cloud;
pub mod ctxmenu;
pub mod datefmt;
pub mod dialogs;
pub mod diskusage;
pub mod dnd;
pub mod drives;
pub mod encoding;
pub mod fastcopy;
pub mod fastdelete;
pub mod file_icons;
pub mod fileinfo;
pub mod fileops;
pub mod finder_replace;
mod finder_hook;
pub mod foldersize;
pub mod glass;
pub mod handover;
pub mod hotkey;
pub mod input;
pub mod known;
pub mod listing;
pub mod search;
pub mod localized;
pub mod look;
pub mod osver;
pub mod quick_actions;
pub mod recycle;
pub mod shell;
pub mod single_instance;
pub mod platform;
pub mod thumbs;
pub mod tags;
pub mod tray;
pub mod updater;
pub mod window;

pub mod watch;
pub mod tree_watch;
pub mod hash;
pub mod git;
pub mod design;
pub mod elf;

pub use drives::{Drive, DriveKind, list_drives};
pub use known::{KnownFolder, known_folders};
pub use listing::{ListError, list_dir, stat_entry};
pub use osver::{has_full_disk_access, open_full_disk_access_settings};

mod stubs;
pub use stubs::*;

/// Screen rectangle in physical pixels for platform calls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}
