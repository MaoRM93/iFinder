//! Shared GPUI preferences for scrolling and transient panels.

use std::sync::atomic::{AtomicBool, Ordering};

/// Windows keeps the app's windows "active" while a flyout is open; macOS menus and panels
/// handle this themselves.
pub static KEEP_ACTIVE_LOOK: AtomicBool = AtomicBool::new(false);

/// Windows' smooth mouse-wheel scrolling preference, read by the list.
pub static SMOOTH_SCROLL: AtomicBool = AtomicBool::new(true);

pub mod dnd_hint {
    /// No drop effect.
    pub const NONE: u32 = 0;
    /// Copy drop effect.
    pub const COPY: u32 = 1;
    /// Move drop effect.
    pub const MOVE: u32 = 2;

    /// Sets the cursor's drop effect for the next drag-over (Windows only; no-op here).
    pub fn set(_effect: u32) {}
}
