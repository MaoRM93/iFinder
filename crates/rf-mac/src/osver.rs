//! Window materials and Full Disk Access on macOS.
/// macOS supports real-time vibrancy/acrylic blur via `NSVisualEffectView`.
pub fn system_backdrops() -> bool {
    true
}


/// Probes whether the process has been granted macOS Full Disk Access.
///
/// macOS provides no public TCC query API for `kTCCServiceSystemPolicyAllFiles`;
/// opening `/Library/Application Support/com.apple.TCC/TCC.db` (or `~/Library/Safari/Bookmarks.plist`)
/// succeeds only when Full Disk Access is granted.
pub fn has_full_disk_access() -> bool {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    static CACHE: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    if let Ok(g) = CACHE.lock()
        && let Some((at, val)) = *g
        && at.elapsed() < Duration::from_secs(2)
    {
        return val;
    }
    let granted = probe_full_disk_access();
    if let Ok(mut g) = CACHE.lock() {
        *g = Some((Instant::now(), granted));
    }
    granted
}

fn probe_full_disk_access() -> bool {
    if std::fs::File::open("/Library/Application Support/com.apple.TCC/TCC.db").is_ok() {
        return true;
    }
    if let Some(home) = dirs::home_dir() {
        for rel in ["Library/Safari/Bookmarks.plist", "Library/Mail", "Library/Messages"] {
            let p = home.join(rel);
            if p.exists() {
                return std::fs::File::open(&p).is_ok() || std::fs::read_dir(&p).is_ok();
            }
        }
    }
    false
}

/// Whether macOS is set to reduce motion (System Settings → Accessibility → Display → Reduce motion).
/// This is an AppKit call and must be made on the main thread.
pub fn reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// Opens System Settings → Privacy & Security → Full Disk Access.
pub fn open_full_disk_access_settings() {
    let _ = std::process::Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
        .spawn();
}
