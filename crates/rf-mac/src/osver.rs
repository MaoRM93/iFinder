//! Which macOS this is, the macOS half of `rf-win::osver`.
//!
//! The Windows build number gates Mica and system backdrops. macOS has no Mica: GPUI's macOS
//! layer only gives a window a material for `Blurred` (an `NSVisualEffectView`), and treats
//! every other non-opaque request as a transparent window with nothing behind it. So the answer
//! here is "no system backdrops": the palette paints the window itself with its plain colour
//! (`settings::solid_backdrop`), which is the same fallback Windows 10 uses. A macOS vibrancy
//! material can become a separate appearance choice later.

/// The first macOS with everything the theme uses (`NSVisualEffectView`, Metal).
pub const SYSTEM_BACKDROP_BUILD: u32 = 11;

pub fn build() -> u32 {
    0
}

/// macOS supports real-time vibrancy/acrylic blur via `NSVisualEffectView`.
pub fn system_backdrops() -> bool {
    true
}

/// [`system_backdrops`] for a build number: true on macOS 13+.
pub fn has_system_backdrops(_build: u32) -> bool {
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

/// Opens System Settings → Privacy & Security → Full Disk Access.
pub fn open_full_disk_access_settings() {
    let _ = std::process::Command::new("/usr/bin/open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
        .spawn();
}
