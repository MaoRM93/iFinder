//! Shared sidebar/home data: drives and pinned folders, loaded off the UI thread.

use std::path::PathBuf;

use gpui_kit::assets::IconName as L;
use gpui_kit::*;
use rf_mac::{Drive, DriveKind, KnownFolder};

/// Drive display name with the generic fallback labels translated ("Yerel Disk (C:)").
pub fn drive_name(d: &Drive) -> String {
    // macOS volumes have names of their own; the mount path and a fake letter are Explorer's.
    #[cfg(target_os = "macos")]
    {
        if !d.label.is_empty() {
            return d.label.clone();
        }
        return match d.kind {
            DriveKind::Removable => crate::t!("USB Sürücü"),
            DriveKind::Network => crate::t!("Ağ Sürücüsü"),
            DriveKind::Optical => crate::t!("DVD Sürücü"),
            _ => crate::t!("Yerel Disk"),
        }
        .to_string();
    }
    #[cfg(not(target_os = "macos"))]
    {
        if d.label.is_empty() {
            let kind = match d.kind {
                DriveKind::Removable => crate::t!("USB Sürücü"),
                DriveKind::Network => crate::t!("Ağ Sürücüsü"),
                DriveKind::Optical => crate::t!("DVD Sürücü"),
                _ => crate::t!("Yerel Disk"),
            };
            format!("{kind} ({}:)", d.letter)
        } else {
            d.display_name()
        }
    }
}

#[derive(Clone)]
pub struct Pinned {
    /// The name in the UI language (a known folder's title is translated when the list is built).
    pub title: String,
    pub path: PathBuf,
    pub icon: L,
}

/// A known folder's name in the UI language. The platform layer returns the Turkish source key
/// of the string table (`KnownFolder::title`), because it cannot see the language setting, so
/// every label made from it goes through the translator here.
pub(crate) fn known_title(k: KnownFolder, _path: &std::path::Path) -> String {
    #[cfg(target_os = "macos")]
    if k == KnownFolder::Profile {
        return rf_core::history::display_name(_path);
    }
    crate::i18n::t(k.title()).to_string()
}

#[derive(Clone)]
pub struct Recent {
    pub name: String,
    pub target: PathBuf,
    pub used_ms: i64,
    pub is_dir: bool,
}

/// macOS Finder's "Recents": queries Spotlight via `mdfind` for recently used non-folder
/// items in the user's home directory, sorted newest first.
fn load_recent(limit: usize) -> Vec<Recent> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let Ok(output) = std::process::Command::new("/usr/bin/mdfind")
        .arg("-onlyin")
        .arg(&home)
        .arg(r#"(kMDItemLastUsedDate >= $time.today(-30)) && (kMDItemContentTypeTree != "public.folder")"#)
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let library = home.join("Library");
    let trash = home.join(".Trash");
    let mut items: Vec<(std::time::SystemTime, PathBuf, bool)> = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let p = PathBuf::from(line.trim());
        if p.as_os_str().is_empty() || p.starts_with(&library) || p.starts_with(&trash) {
            continue;
        }
        if p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&p) else { continue };
        let is_dir = meta.is_dir();
        let is_pkg = p.file_name().is_some_and(|n| rf_core::is_package_name(&n.to_string_lossy()));
        if is_dir && !is_pkg {
            continue;
        }
        let used = match (meta.accessed(), meta.modified()) {
            (Ok(a), Ok(m)) => a.max(m),
            (Ok(a), Err(_)) => a,
            (Err(_), Ok(m)) => m,
            _ => continue,
        };
        items.push((used, p, is_dir));
    }
    items.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = Vec::with_capacity(limit);
    for (t, target, is_dir) in items {
        if out.iter().any(|r: &Recent| r.target == target) {
            continue;
        }
        let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        out.push(Recent {
            name,
            target,
            used_ms: t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0),
            is_dir,
        });
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// Cloud folders (OneDrive, Dropbox, iCloud, Google Drive) and WSL distributions.
fn load_cloud_and_wsl() -> Vec<Pinned> {
    let mut out = Vec::new();
    let mut add = |title: String, path: PathBuf, icon: L| {
        if path.is_dir() && !out.iter().any(|p: &Pinned| p.path == path) {
            out.push(Pinned { title, path, icon });
        }
    };
    for (var, title) in [("OneDriveConsumer", "OneDrive"), ("OneDriveCommercial", "OneDrive (İş)"), ("OneDrive", "OneDrive")] {
        if let Some(v) = std::env::var_os(var) {
            add(title.into(), PathBuf::from(v), L::Cloud);
        }
    }
    if let Some(home) = dirs::home_dir() {
        let icloud = if cfg!(target_os = "macos") { home.join("Library/Mobile Documents/com~apple~CloudDocs") } else { home.join("iCloudDrive") };
        add("iCloud Drive".into(), icloud, L::Cloud);
        add("Dropbox".into(), home.join("Dropbox"), L::Cloud);
    }
    if let Some(local) = dirs::data_local_dir() {
        // Dropbox records its real location in info.json
        if let Ok(t) = std::fs::read_to_string(local.join("Dropbox").join("info.json")) {
            if let Some(i) = t.find("\"path\": \"") {
                let rest = &t[i + 9..];
                if let Some(j) = rest.find('"') {
                    add("Dropbox".into(), PathBuf::from(rest[..j].replace("\\\\", "\\")), L::Cloud);
                }
            }
        }
    }
    for letter in ['G', 'H'] {
        add("Google Drive".into(), PathBuf::from(format!("{letter}:\\My Drive")), L::Cloud);
    }
    // WSL distributions registered for this user
    #[cfg(windows)]
    if let Ok(lxss) = windows_registry::CURRENT_USER.open(r"Software\Microsoft\Windows\CurrentVersion\Lxss") {
        if let Ok(keys) = lxss.keys() {
            for k in keys {
                if let Ok(d) = lxss.open(&k) {
                    if let Ok(name) = d.get_string("DistributionName") {
                        let path = PathBuf::from(format!(r"\\wsl.localhost\{name}"));
                        out.push(Pinned { title: format!("WSL: {name}"), path, icon: L::SquareTerminal });
                    }
                }
            }
        }
    }
    out
}

pub struct Places {
    pub drives: Vec<Drive>,
    pub cloud: Vec<Pinned>,
    pub pinned: Vec<Pinned>,
    pub recent: Vec<Recent>,
    pub libraries: Vec<rf_mac::libraries::Library>,
    /// Network locations ("Add a network location" shortcuts): (name, target).
    pub network: Vec<(String, std::path::PathBuf)>,
    /// Devices under This PC that are not drives (MTP phones, cameras): browsed as shell
    /// folders.
    pub devices: Vec<rf_mac::shellfolder::ShellChild>,
    pub loaded: bool,
    /// The recent items and the cloud / WSL entries are in too (they come a little after `loaded`: see `refresh`).
    pub extras_loaded: bool,
    _task: Option<Task<()>>,
}

impl Places {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let mut this =
            Self { drives: Vec::new(), cloud: Vec::new(), pinned: Vec::new(), recent: Vec::new(), libraries: Vec::new(), network: Vec::new(), devices: Vec::new(), loaded: false, extras_loaded: false, _task: None };
        this.refresh(cx);
        // the drives the user hides (Settings > Files and folders, a drive's own menu) leave and come back at once
        let mut hidden = rf_mac::drives::hidden();
        // and the pins, when they change anywhere (a pinned folder deleted or renamed: `pins_follow`)
        let mut pins = cx.global::<crate::settings::Settings>().pinned.clone();
        let mut pin_labels = cx.global::<crate::settings::Settings>().pinned_labels.clone();
        // the known folders' titles are translated when this list is built, so a language change
        // builds it again (the alternative is a sidebar in the old language until a restart)
        let mut language = cx.global::<crate::settings::Settings>().language;
        cx.observe_global::<crate::settings::Settings>(move |p, cx| {
            let (now, now_pins, now_labels, now_language) = {
                let s = cx.global::<crate::settings::Settings>();
                (rf_mac::drives::hidden(), s.pinned.clone(), s.pinned_labels.clone(), s.language)
            };
            if now != hidden || now_pins != pins || now_labels != pin_labels || now_language != language {
                hidden = now;
                pins = now_pins;
                pin_labels = now_labels;
                language = now_language;
                p.refresh(cx);
            }
        })
        .detach();
        // Notice drives appearing/disappearing (USB, network mappings) without any shell hooks.
        cx.spawn(async move |this, cx| {
            let mut mask = cx.background_spawn(async { rf_mac::drives::drive_mask() }).await;
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(3)).await;
                let now = cx.background_spawn(async { rf_mac::drives::drive_mask() }).await;
                if now != mask {
                    mask = now;
                    if this.update(cx, |p, cx| p.refresh(cx)).is_err() {
                        break;
                    }
                }
            }
        })
        .detach();
        // Phones come and go without a drive letter: ask the shell now and then. Off the UI
        // thread, and the list is only replaced when it changed. Not while no window is in front
        // of the user (minimised, or another app active): enumerating This PC loads shell
        // extensions and can touch the drives; the look happens again when one comes back.
        #[cfg(windows)]
        cx.spawn(async move |this, cx| loop {
            if !rf_mac::window::app_in_front() {
                cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
                if this.upgrade().is_none() {
                    break;
                }
                continue;
            }
            let found = cx.background_spawn(async move { rf_mac::shellfolder::devices() }).await;
            let alive = this
                .update(cx, |p, cx| {
                    if p.devices != found {
                        p.devices = found;
                        cx.notify();
                    }
                })
                .is_ok();
            if !alive {
                break;
            }
            cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
        })
        .detach();
        this
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let (user_pins, pin_labels) = cx
            .try_global::<crate::settings::Settings>()
            .map(|s| (s.pinned.clone(), s.pinned_labels.clone()))
            .unwrap_or_default();
        // Two pieces of work, so that the sidebar does not wait for the slow one. The recent items ask the disk about the place each
        // one names (a stat each), and so do the cloud entries (OneDrive, Dropbox, Google Drive...); a place that has to wake up first
        // (an offline share, a sleeping disk, a WSL folder opened lately) answers after seconds. The WSL distributions are read from
        // the registry and cost nothing. The pinned folders and the drives need none of that.
        // The lists are not complete until the second piece is in, so the jump list waits for it again after a refresh.
        self.extras_loaded = false;
        let work = cx.background_spawn(async move {
            let known = rf_mac::known_folders();
            let pinned = match user_pins {
                None => known
                    .into_iter()
                    .map(|(k, path)| {
                        let title = pin_labels.get(&path).cloned().unwrap_or_else(|| known_title(k, &path));
                        Pinned { title, path, icon: known_icon(k) }
                    })
                    .collect::<Vec<_>>(),
                Some(paths) => paths
                    .into_iter()
                    .map(|path| match known.iter().find(|(_, p)| *p == path) {
                        Some((k, _)) => {
                            let title = pin_labels.get(&path).cloned().unwrap_or_else(|| known_title(*k, &path));
                            Pinned { title, path, icon: known_icon(*k) }
                        }
                        None => {
                            let title = pin_labels.get(&path).cloned().unwrap_or_else(|| rf_core::history::display_name(&path));
                            Pinned { title, path, icon: L::Folder }
                        }
                    })
                    .collect(),
            };
            // (less the drives the user hides and the ones Explorer hides)
            let drives = rf_mac::drives::visible_drives();
            let libraries = rf_mac::libraries::list();
            let network = rf_mac::network::network_shortcuts();
            (pinned, drives, libraries, network)
        });
        let extras = cx.background_spawn(async move {
            let recent = load_recent(14);
            // the localized names the jump list and the Home view show for these folders are read here, on this thread: the
            // drawing only looks in the cache (see rf_mac::localized::label_if_known)
            rf_mac::localized::warm(recent.iter().filter(|r| r.is_dir).flat_map(|r| crate::nav_touch::label_paths(&r.target)));
            (recent, load_cloud_and_wsl())
        });
        self._task = Some(cx.spawn(async move |this, cx| {
            let (pinned, drives, libraries, network) = work.await;
            // the names of the pinned folders and of the folders above them (the breadcrumb of a click on a pin), read off the UI
            // thread and not in the piece the sidebar waits for
            let pin_paths: Vec<PathBuf> = pinned.iter().flat_map(|p| crate::nav_touch::label_paths(&p.path)).collect();
            let pin_names = cx.background_spawn(async move { rf_mac::localized::warm(pin_paths) });
            let _ = this.update(cx, |p, cx| {
                p.pinned = pinned;
                p.drives = drives;
                p.libraries = libraries;
                p.network = network;
                p.loaded = true;
                cx.notify();
            });
            let (recent, cloud) = extras.await;
            let _ = this.update(cx, |p, cx| {
                p.recent = recent;
                p.cloud = cloud;
                p.extras_loaded = true;
                cx.notify();
            });
            if pin_names.await > 0 {
                // a pinned folder has a localized name: the views that show it are drawn again
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        }));
    }
}

pub fn known_icon(k: KnownFolder) -> L {
    match k {
        #[cfg(target_os = "macos")]
        KnownFolder::Applications => L::AppWindow,
        KnownFolder::Desktop => L::Monitor,
        KnownFolder::Downloads => L::Download,
        KnownFolder::Documents => L::FileText,
        KnownFolder::Pictures => L::Image,
        KnownFolder::Music => L::Music,
        KnownFolder::Videos => L::Video,
        KnownFolder::Profile => L::House,
    }
}

pub fn drive_icon(d: &Drive) -> L {
    match d.kind {
        DriveKind::Removable => L::Usb,
        DriveKind::Network => L::Network,
        DriveKind::Optical => L::Disc3,
        _ => L::HardDrive,
    }
}

/// The user's pins after `from` was deleted (`to` None) or moved or renamed to `to`: a pin on `from` or inside it goes, or follows it.
/// `None` when no pin is touched.
///
/// Pins are stored separately from filesystem entries, so folder operations must update them explicitly.
pub fn pins_after(pins: &[std::path::PathBuf], from: &std::path::Path, to: Option<&std::path::Path>) -> Option<Vec<std::path::PathBuf>> {
    let touched = |p: &std::path::PathBuf| p.starts_with(from);
    if !pins.iter().any(touched) {
        return None;
    }
    Some(
        pins.iter()
            .filter_map(|p| match (p.strip_prefix(from), to) {
                (Ok(_), None) => None,
                (Ok(rest), Some(to)) => Some(if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) }),
                (Err(_), _) => Some(p.clone()),
            })
            .collect(),
    )
}

/// Applies [`pins_after`] to the user's own pin list (the default pins, when the user never changed them, are the known folders and
/// stay as they are).
pub fn pins_follow(cx: &mut App, from: &std::path::Path, to: Option<&std::path::Path>) {
    let Some(list) = cx.global::<crate::settings::Settings>().pinned.clone() else { return };
    if let Some(next) = pins_after(&list, from, to) {
        crate::settings::update(cx, move |s| s.pinned = Some(next));
    }
}

#[cfg(test)]
mod pins_follow_tests {
    use super::pins_after;
    use std::path::{Path, PathBuf};

    #[cfg(target_os = "macos")]
    #[test]
    fn home_pin_shows_the_username_and_a_house() {
        crate::i18n::set(crate::i18n::Lang::En);
        for username in ["alex", "Müzik", "Özer"] {
            let path = PathBuf::from("/Users").join(username);
            assert_eq!(super::known_title(rf_mac::KnownFolder::Profile, &path), username);
        }
        assert_eq!(super::known_icon(rf_mac::KnownFolder::Profile), gpui_kit::assets::IconName::House);
    }

    #[test]
    fn a_pin_goes_with_its_folder_or_follows_it() {
        let pins = vec![PathBuf::from(r"C:\a\Work"), PathBuf::from(r"C:\a\Work\inner"), PathBuf::from(r"D:\Photos")];
        assert_eq!(pins_after(&pins, Path::new(r"C:\a\Work"), None), Some(vec![PathBuf::from(r"D:\Photos")]), "deleted: it and what was inside go");
        assert_eq!(
            pins_after(&pins, Path::new(r"C:\a\Work"), Some(Path::new(r"C:\a\Job"))),
            Some(vec![PathBuf::from(r"C:\a\Job"), PathBuf::from(r"C:\a\Job\inner"), PathBuf::from(r"D:\Photos")])
        );
        assert_eq!(pins_after(&pins, Path::new(r"C:\a\Wor"), None), None, "a name that only starts the same is another folder");
        assert_eq!(pins_after(&pins, Path::new(r"E:\x"), None), None);
    }
}

/// Record explicit file-open actions without stat calls or Spotlight rescans; folders are ignored.
pub fn record_access(path: &std::path::Path, is_dir: bool, cx: &mut App) {
    if is_dir || !path.is_absolute() { return; }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64).unwrap_or(0);
    record_access_at(path, now, cx);
}

/// Delay recording an explicit file-open action so a double-click on a recent row does not reorder
/// the list underneath the pointer.
pub fn record_access_delayed(path: PathBuf, delay: std::time::Duration, cx: &mut App) {
    if !path.is_absolute() { return; }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64).unwrap_or(0);
    cx.spawn(async move |cx| {
        cx.background_executor().timer(delay).await;
        let _ = cx.update(|cx| record_access_at(&path, now, cx));
    })
    .detach();
}

fn record_access_at(path: &std::path::Path, used_ms: i64, cx: &mut App) {
    crate::settings::update(cx, |s| {
        s.recent_access.retain(|(p, _, dir)| !*dir && p != path);
        s.recent_access.insert(0, (path.to_path_buf(), used_ms, false));
        s.recent_access.truncate(100);
    });
}

pub fn merged_recent(system: &[Recent], settings: &crate::settings::Settings) -> Vec<Recent> {
    let mut recent = system.to_vec();
    for (path, used_ms, is_dir) in &settings.recent_access {
        if *is_dir {
            continue;
        }
        recent.retain(|r| &r.target != path);
        recent.push(Recent {
            name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            target: path.clone(), used_ms: *used_ms, is_dir: false,
        });
    }
    recent.retain(|r| (!r.is_dir || rf_core::is_package_name(&r.name)) && r.used_ms > settings.recent_cleared_ms);
    recent.sort_by_key(|r| std::cmp::Reverse(r.used_ms));
    recent.truncate(14);
    recent
}

#[cfg(test)]
mod recent_tests {
    use super::{Recent, merged_recent};
    use std::path::PathBuf;

    #[test]
    fn merged_recent_keeps_files_and_drops_folders() {
        let system = vec![
            Recent { name: "folder".into(), target: PathBuf::from("/tmp/folder"), used_ms: 500, is_dir: true },
            Recent { name: "note.pages".into(), target: PathBuf::from("/tmp/note.pages"), used_ms: 300, is_dir: true },
            Recent { name: "sys.txt".into(), target: PathBuf::from("/tmp/sys.txt"), used_ms: 200, is_dir: false },
        ];
        let mut settings = crate::settings::Settings::default();
        settings.recent_access = vec![
            (PathBuf::from("/tmp/Documents"), 900, true),
            (PathBuf::from("/tmp/report.pdf"), 400, false),
        ];
        let got = merged_recent(&system, &settings);
        let paths: Vec<PathBuf> = got.into_iter().map(|r| r.target).collect();
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/tmp/report.pdf"),
                PathBuf::from("/tmp/note.pages"),
                PathBuf::from("/tmp/sys.txt"),
            ]
        );
    }
}
