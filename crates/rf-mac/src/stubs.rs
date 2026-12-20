//! Platform services and pending macOS integrations.
// ------------------------------------------------------------------ Run-box command lookup

pub mod runcmd {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use rf_core::addrcmd::CommandLine;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Found {
        pub exe: PathBuf,
        pub args: String,
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Started {
        Yes,
        Declined,
        Pending,
        Failed(String),
    }

    pub type ExecError = (u32, String);

    /// A program is a file, or an application bundle: a `.app` is a directory but `open` starts
    /// it, and the address field treats it as the app it is.
    pub fn is_program_file(p: &Path) -> bool {
        // `metadata`, not `symlink_metadata`: Homebrew and app installers put symlinks in the
        // PATH (`code` -> the app's CLI), and those are programs too.
        match std::fs::metadata(p) {
            Ok(m) => m.is_file() || (m.is_dir() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app"))),
            Err(_) => false,
        }
    }

    pub fn search_dirs() -> Vec<PathBuf> {
        let mut out = vec![
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
            PathBuf::from("/Applications"),
            PathBuf::from("/System/Applications"),
            PathBuf::from("/System/Applications/Utilities"),
        ];
        if let Some(home) = dirs::home_dir() {
            out.push(home.join("Applications"));
        }
        if let Some(path) = std::env::var_os("PATH") {
            out.extend(std::env::split_paths(&path));
        }
        out
    }

    /// Finds the program the way the shell does: in the folder part when one is given, then in
    /// the usual program folders and `PATH`.
    pub fn find(readings: &[CommandLine], work_dir: &Path) -> Option<Found> {
        for r in readings {
            let prog = Path::new(&r.program);
            let candidates: Vec<PathBuf> = if prog.components().count() > 1 {
                if prog.is_absolute() {
                    vec![prog.to_path_buf()]
                } else {
                    vec![work_dir.join(prog)]
                }
            } else {
                search_dirs().into_iter().map(|d| d.join(prog)).collect()
            };
            for c in candidates {
                for ext in ["", ".app"] {
                    let mut p = c.clone();
                    if !ext.is_empty() {
                        p.set_extension(ext.trim_start_matches('.'));
                    }
                    if is_program_file(&p) {
                        return Some(Found { exe: p, args: r.args.clone() });
                    }
                }
            }
        }
        None
    }

    /// Starts the program with the open folder as its working directory. A `.app` bundle is
    /// started through LaunchServices (`open -a`), which activates it; command-line programs
    /// run with the folder as their working directory.
    pub fn start(found: &Found, work_dir: &Path) -> Started {
        let is_app = found.exe.extension().is_some_and(|e| e.eq_ignore_ascii_case("app"));
        let mut cmd = if is_app {
            let mut c = std::process::Command::new("/usr/bin/open");
            c.arg("-a").arg(&found.exe);
            if !found.args.is_empty() {
                c.arg("--args");
                c.args(found.args.split_whitespace());
            }
            c
        } else {
            let mut c = std::process::Command::new(&found.exe);
            if !found.args.is_empty() {
                c.args(found.args.split_whitespace());
            }
            c
        };
        cmd.current_dir(work_dir);
        match cmd.spawn() {
            Ok(_) => Started::Yes,
            Err(e) => Started::Failed(e.to_string()),
        }
    }

    pub fn wait_for_start(rx: &std::sync::mpsc::Receiver<Result<(), ExecError>>, limit: Duration) -> Started {
        match rx.recv_timeout(limit) {
            Ok(Ok(())) => Started::Yes,
            Ok(Err((_, message))) => Started::Failed(message),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Started::Pending,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Started::Failed("the thread that starts programs ended without an answer".into()),
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn an_app_bundle_is_a_program_but_a_plain_folder_is_not() {
            let d = std::env::temp_dir().join(format!("rf-runcmd-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(d.join("Foo.app")).unwrap();
            std::fs::create_dir_all(d.join("Plain")).unwrap();
            std::fs::write(d.join("tool"), b"#!/bin/sh\n").unwrap();
            std::os::unix::fs::symlink(d.join("tool"), d.join("tool-link")).unwrap();
            assert!(is_program_file(&d.join("Foo.app")));
            assert!(is_program_file(&d.join("tool")));
            assert!(is_program_file(&d.join("tool-link")), "a symlink to a program is a program");
            assert!(!is_program_file(&d.join("Plain")));
            let found = find(&[CommandLine { program: d.join("Foo.app").display().to_string(), args: String::new() }], &d);
            assert_eq!(found.map(|f| f.exe), Some(d.join("Foo.app")));
            let _ = std::fs::remove_dir_all(&d);
        }
    }
}

// ------------------------------------------------------------------ shell namespace
// ------------------------------------------------------------------ document viewers

pub mod docs {
    use std::path::Path;

    use anyhow::Result;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum Doc {
        Markdown(String),
        Html(String),
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        Docx,
        Xlsx,
        Pptx,
        Odf,
        Rtf,
        Html,
        Sqlite,
        Minidump,
        Prefetch,
    }

    /// Office/RTF/HTML previews are Windows' own readers; macOS uses Quick Look, later.
    pub fn kind_of(_ext: &str, _head: &[u8]) -> Option<Kind> {
        None
    }

    pub type Tr<'a> = &'a dyn Fn(&'static str) -> String;

    pub fn read(_path: &Path, _kind: Kind, _tr: Tr) -> Result<Doc> {
        anyhow::bail!("document previews come with the Quick Look milestone")
    }
}

// ------------------------------------------------------------------ benchmark app kinds

pub mod bench {
    /// The programs the speed test compares (only the ones macOS can start are used).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum AppKind {
        Rustyfiles,
        Explorer,
        Files,
        FilePilot,
    }

    impl AppKind {
        pub fn name(self) -> &'static str {
            match self {
                AppKind::Rustyfiles => "iFinder",
                AppKind::Explorer => "Finder",
                AppKind::Files => "Files",
                AppKind::FilePilot => "FilePilot",
            }
        }
    }
}

// ------------------------------------------------------------------ the dock's pure geometry

pub mod dock {
    use std::path::Path;

    pub use self::layout::Rect;

    pub mod spring {
        /// A spring curve with `bounce` 0..1, `x` in 0..1.
        pub fn curve_with(x: f32, bounce: f32) -> f32 {
            let b = if bounce.is_finite() { bounce.clamp(0.0, 0.6) } else { 0.0 };
            if !x.is_finite() || x <= 0.0 {
                return 0.0;
            }
            if x >= 1.0 {
                return 1.0;
            }
            let zeta = 1.0 - b;
            let omega = std::f32::consts::TAU;
            let t = x;
            if zeta >= 1.0 {
                return 1.0 - (-omega * t).exp() * (1.0 + omega * t);
            }
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            1.0 - (-zeta * omega * t).exp() * ((wd * t).cos() + (zeta * omega / wd) * (wd * t).sin())
        }

        pub fn curve(x: f32) -> f32 {
            curve_with(x, 0.0)
        }

        pub struct Spring {
            omega: f32,
            zeta: f32,
        }

        impl Spring {
            pub fn new(duration_ms: f32, bounce: f32) -> Spring {
                let d = if duration_ms.is_finite() { duration_ms.max(1.0) } else { 1.0 };
                let b = if bounce.is_finite() { bounce.clamp(0.0, 0.6) } else { 0.0 };
                Spring { omega: std::f32::consts::TAU / d, zeta: 1.0 - b }
            }
        }
    }

    pub mod magnify {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub enum Strength {
            Off,
            Subtle,
            #[default]
            Full,
        }

        impl Strength {
            pub const fn peak(self) -> f32 {
                match self {
                    Strength::Off => 1.0,
                    Strength::Subtle => 1.25,
                    Strength::Full => 1.55,
                }
            }
        }

        pub fn ease_in_out(t: f32) -> f32 {
            let t = t.clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        }
    }

    pub mod monitors {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub enum AppsWhere {
            #[default]
            Everywhere,
            WindowMonitor,
        }
    }

    pub mod layout {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct Rect {
            pub left: i32,
            pub top: i32,
            pub right: i32,
            pub bottom: i32,
        }

        impl Rect {
            pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
                Rect { left, top, right, bottom }
            }
            pub const fn from_xywh(x: i32, y: i32, w: i32, h: i32) -> Rect {
                Rect { left: x, top: y, right: x + w, bottom: y + h }
            }
            pub fn width(&self) -> i32 {
                self.right - self.left
            }
            pub fn height(&self) -> i32 {
                self.bottom - self.top
            }
            pub fn contains(&self, x: i32, y: i32) -> bool {
                x >= self.left && x < self.right && y >= self.top && y < self.bottom
            }
        }

        pub const DOCK_PADDING: i32 = 8;
        pub const HEADROOM: i32 = 24;
        pub const MIDDLE_HEIGHT: i32 = 52;
        pub const RADIUS: i32 = 14;
        pub const SEPARATOR_WIDTH: i32 = 1;

        pub fn px(v: f32) -> i32 {
            v.round() as i32
        }
        pub fn middle_width(_icons: usize) -> i32 {
            0
        }
        pub fn reserved_thickness(_scale: f32) -> i32 {
            0
        }
        pub fn shadow_on(_: bool) -> bool {
            false
        }
    }

    pub mod panel {
        use std::path::Path;

        /// No panels (dock) on macOS: menus are GPUI windows.
        pub const GAP: i32 = 6;

        pub fn any_button_down() -> bool {
            crate::input::ctrl_down() || crate::input::shift_down()
        }

        pub fn cursor() -> Option<(i32, i32)> {
            Some(crate::input::cursor_pos())
        }

        pub fn menu_orphaned(_outside: bool, _front_is_ours: bool, _open_ms: u64) -> bool {
            false
        }

        pub fn place(_: &Path, _: crate::dock::layout::Rect) -> crate::dock::layout::Rect {
            crate::dock::layout::Rect::default()
        }
    }
}
// ------------------------------------------------------------------ AppKit-free helpers


// TODO(macOS): implement FTP directory access.
pub mod ftp {
    use std::path::Path;

    use rf_core::Entry;

    pub fn is_ftp(p: &Path) -> bool {
        p.to_string_lossy().to_ascii_lowercase().starts_with("ftp://")
    }

    /// FTP browsing is a Windows/Internet Explorer feature here; macOS uses the mounted share
    /// or a dedicated client. The functions keep the signature and say so.
    pub fn list(_url: &str) -> std::io::Result<Vec<Entry>> {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FTP sites are not browsed yet on macOS"))
    }

    pub fn download(_url: &str, _dest: &Path) -> std::io::Result<()> {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FTP downloads are not supported yet on macOS"))
    }

    pub fn upload(_local: &Path, _dir_url: &str) -> std::io::Result<()> {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "FTP uploads are not supported yet on macOS"))
    }
}

// TODO(macOS): implement image rotation with ImageIO.
pub mod rotate {
    use std::path::Path;

    /// Formats this app rotates losslessly (the same set the Windows version edits).
    pub fn can_rotate(p: &Path) -> bool {
        matches!(p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("jpg" | "jpeg" | "tif" | "tiff" | "png"))
    }

    /// The EXIF orientation after a quarter turn (1..8), the same transition table as Windows.
    pub fn next_orientation(cur: u16, clockwise: bool) -> u16 {
        match (cur, clockwise) {
            (1, true) | (8, false) => 6,
            (8, true) | (3, false) => 1,
            (3, true) | (6, false) => 8,
            (6, true) | (1, false) => 3,
            (2, true) | (4, false) => 7,
            (4, true) | (5, false) => 2,
            (5, true) | (7, false) => 4,
            (7, true) | (2, false) => 5,
            _ => cur,
        }
    }

    /// Rewrites the picture with the new orientation. Lossless EXIF rotation comes with the
    /// image-editing milestone; until then the EXIF tag is what a rotation would change and the
    /// pixels are left alone (a no-op that reports success would lie, so this fails).
    pub fn rotate(_path: &Path, _clockwise: bool) -> anyhow::Result<()> {
        anyhow::bail!("image rotation is not written yet on macOS")
    }
}

// TODO(macOS): implement file actions via Finder services.
pub mod fileactions {
    use std::path::{Path, PathBuf};

    pub fn is_image(p: &Path) -> bool {
        matches!(
            p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
            Some("png" | "jpg" | "jpeg" | "gif" | "bmp" | "tif" | "tiff" | "webp" | "heic" | "heif" | "avif" | "ico")
        )
    }

    pub fn is_font(p: &Path) -> bool {
        matches!(p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("ttf" | "otf" | "ttc"))
    }

    pub fn is_runnable(p: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        p.extension().is_some_and(|e| e == "app")
            || std::fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }

    /// Sets the desktop picture, as Finder's "Set Desktop Picture" does.
    pub fn set_wallpaper(path: &Path) -> anyhow::Result<()> {
        let script = format!(
            "tell application \"System Events\" to tell every desktop to set picture to POSIX file \"{}\"",
            path.display().to_string().replace('"', "\\\"")
        );
        let ok = std::process::Command::new("/usr/bin/osascript").args(["-e", &script]).status()?;
        anyhow::ensure!(ok.success(), "duvar kağıdı ayarlanamadı");
        Ok(())
    }

    /// Installs a font for the current user (`~/Library/Fonts`).
    pub fn install_font_for_user(path: &Path) -> anyhow::Result<PathBuf> {
        let dir = dirs::home_dir().ok_or_else(|| anyhow::anyhow!("ev klasörü yok"))?.join("Library/Fonts");
        std::fs::create_dir_all(&dir)?;
        let name = path.file_name().ok_or_else(|| anyhow::anyhow!("ad yok"))?;
        let dest = crate::fileops::unique_name(&dir, &name.to_string_lossy(), "");
        std::fs::copy(path, &dest)?;
        Ok(dest)
    }
}

pub mod complete {
    use std::path::{Path, PathBuf};

    /// Path completions for the address bar: the folders of `input`'s folder that start with its
    /// last part, plus the literal folder names.
    pub fn complete_dirs(input: &str, limit: usize, include_hidden: bool) -> Vec<PathBuf> {
        let input = input.trim().trim_matches('"');
        let p = Path::new(input);
        let (dir, prefix) = if input.ends_with('/') {
            (p.to_path_buf(), String::new())
        } else {
            (p.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(".")), p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
        };
        let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
        let prefix = prefix.to_lowercase();
        let mut out: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter(|e| include_hidden || !e.file_name().to_string_lossy().starts_with('.'))
            .filter(|e| {
                prefix.is_empty() || {
                    let n = e.file_name().to_string_lossy().to_lowercase();
                    n.starts_with(&prefix)
                }
            })
            .map(|e| e.path())
            .collect();
        out.truncate(limit);
        out
    }

    pub fn completable(p: &str) -> bool {
        let p = p.trim();
        Path::new(p).is_absolute() || p == "~" || p.starts_with("~/")
    }
}

pub mod apps {
    use std::path::Path;

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct App {
        pub name: String,
        pub id: String,
    }

    impl App {
        pub fn parsing(&self) -> String {
            self.id.clone()
        }
    }

    /// The applications in the usual places (`/Applications`, `/System/Applications`, `~/Applications`).
    pub fn list() -> anyhow::Result<Vec<App>> {
        let mut out = Vec::new();
        for dir in ["/Applications", "/System/Applications", "/Applications/Utilities", "/System/Applications/Utilities"] {
            if let Ok(rd) = std::fs::read_dir(dir) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension().is_some_and(|x| x == "app") {
                        out.push(App { name: p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), id: p.display().to_string() });
                    }
                }
            }
        }
        if let Some(home) = dirs::home_dir() {
            if let Ok(rd) = std::fs::read_dir(home.join("Applications")) {
                for e in rd.flatten() {
                    let p = e.path();
                    if p.extension().is_some_and(|x| x == "app") {
                        out.push(App { name: p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), id: p.display().to_string() });
                    }
                }
            }
        }
        out.sort_by_cached_key(|app| app.name.to_lowercase());
        Ok(out)
    }

    pub fn launch(app: &App) -> anyhow::Result<()> {
        let p = Path::new(&app.id);
        if p.exists() {
            crate::shell::open(p)
        } else {
            anyhow::bail!("uygulama bulunamadı")
        }
    }

    pub fn launch_directly_for_probe(app: &App) -> anyhow::Result<()> {
        launch(app)
    }
}

pub mod apppkg {
    use std::path::Path;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Kind {
        Msix,
        MsixBundle,
        Apk,
        Ipa,
        Nuget,
    }

    #[derive(Debug, Clone, Default)]
    pub struct AppInfo {
        pub name: Option<String>,
        pub id: Option<String>,
        pub version: Option<String>,
        pub publisher: Option<String>,
        pub arch: Vec<String>,
        pub min_os: Option<String>,
        pub permissions: u32,
        pub description: Option<String>,
        pub icon_png: Option<Vec<u8>>,
    }

    /// Package formats: Windows has MSIX; Android/iOS packages open like archives.
    pub fn kind_of(_path: &Path) -> Option<Kind> {
        None
    }

    pub fn info(_path: &Path) -> Option<(Kind, AppInfo)> {
        None
    }

    pub fn icon(_bytes: &[u8], _max: u32) -> Option<crate::thumbs::Bgra> {
        None
    }
}

pub mod editors {
    //! The code editors installed on this Mac, for Settings → Developer tools and the status
    //! bar's "Open in editor". An editor is an application bundle; the usual places are checked.

    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Editor {
        pub name: &'static str,
        pub exe: PathBuf,
    }

    struct Known {
        name: &'static str,
        app: &'static str,
    }

    /// In the order "automatic" takes them when several are installed.
    const KNOWN: &[Known] = &[
        Known { name: "VS Code", app: "Visual Studio Code.app" },
        Known { name: "VS Code Insiders", app: "Visual Studio Code - Insiders.app" },
        Known { name: "Cursor", app: "Cursor.app" },
        Known { name: "Windsurf", app: "Windsurf.app" },
        Known { name: "Antigravity", app: "Antigravity.app" },
        Known { name: "Kiro", app: "Kiro.app" },
        Known { name: "VSCodium", app: "VSCodium.app" },
        Known { name: "Trae", app: "Trae.app" },
        Known { name: "Zed", app: "Zed.app" },
        Known { name: "Sublime Text", app: "Sublime Text.app" },
        Known { name: "Nova", app: "Nova.app" },
        Known { name: "BBEdit", app: "BBEdit.app" },
    ];

    const FRESH: Duration = Duration::from_secs(15);

    struct State {
        list: Vec<Editor>,
        at: Option<Instant>,
    }

    static STATE: Mutex<State> = Mutex::new(State { list: Vec::new(), at: None });

    fn state() -> std::sync::MutexGuard<'static, State> {
        STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn detect() -> Vec<Editor> {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join("Applications"));
        }
        KNOWN
            .iter()
            .filter_map(|k| roots.iter().map(|r| r.join(k.app)).find(|p| p.is_dir()).map(|exe| Editor { name: k.name, exe }))
            .collect()
    }

    /// The list as it was last found, and whether that was a moment ago. Never blocks.
    pub fn peek() -> (Vec<Editor>, bool) {
        let s = state();
        (s.list.clone(), s.at.is_some_and(|t| t.elapsed() < FRESH))
    }

    /// Looks for the editors and keeps the list; says whether it is another list than before. Blocking.
    pub fn refresh() -> bool {
        let list = detect();
        let mut s = state();
        let changed = s.list != list;
        *s = State { list, at: Some(Instant::now()) };
        changed
    }

    /// The installed editors, looked for now unless that was done a moment ago. Blocking.
    pub fn installed() -> Vec<Editor> {
        let (list, fresh) = peek();
        if fresh {
            return list;
        }
        refresh();
        peek().0
    }

    pub fn name_of<'a>(editors: &'a [Editor], exe: &Path) -> Option<&'a str> {
        editors.iter().find(|e| e.exe == exe).map(|e| e.name)
    }
}

pub mod shortcut {
    use std::path::{Path, PathBuf};

    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct ShortcutInfo {
        pub target: PathBuf,
        pub args: String,
        pub working_dir: PathBuf,
        pub icon: String,
        pub icon_index: i32,
    }

    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Details {
        pub target: String,
        pub args: String,
        pub working_dir: String,
        pub comment: String,
        pub show: i32,
        pub hotkey: String,
    }

    /// Resolves a macOS Finder alias file (bookmark) or Unix symlink to its target.
    pub fn resolve(path: &Path) -> anyhow::Result<ShortcutInfo> {
        if let Some(target) = crate::shell::resolve_alias(path) {
            return Ok(ShortcutInfo { target, ..ShortcutInfo::default() });
        }
        let target = std::fs::read_link(path)?;
        Ok(ShortcutInfo { target, ..ShortcutInfo::default() })
    }

    pub fn create(link_path: &Path, target: &Path) -> anyhow::Result<()> {
        crate::shell::create_alias(link_path, target)
    }

    pub fn details(path: &Path) -> anyhow::Result<Details> {
        let info = resolve(path)?;
        Ok(Details { target: info.target.display().to_string(), ..Details::default() })
    }

    pub fn save(path: &Path, d: Details) -> anyhow::Result<()> {
        let target = PathBuf::from(d.target);
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        create(path, &target)
    }
}

pub mod volume {
    use std::path::{Path, PathBuf};

    #[derive(Debug, Clone, Default)]
    pub struct VolumeInfo {
        pub root: PathBuf,
        pub label: String,
        pub filesystem: String,
        pub serial: u32,
        pub total: u64,
        pub free: u64,
        pub drive_type: String,
    }

    impl VolumeInfo {
        pub fn serial_string(&self) -> String {
            format!("{:04X}-{:04X}", self.serial >> 16, self.serial & 0xFFFF)
        }
    }

    pub fn volume_info(root: &Path) -> std::io::Result<VolumeInfo> {
        let d = crate::drives::mount_of(root).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "birim bulunamadı"))?;
        Ok(VolumeInfo {
            root: d.root,
            label: d.label,
            filesystem: d.fs,
            serial: 0,
            total: d.total,
            free: d.free,
            drive_type: match d.kind {
                crate::drives::DriveKind::Network => "Ağ birimi",
                crate::drives::DriveKind::Removable => "Çıkarılabilir",
                _ => "Yerel birim",
            }
            .to_string(),
        })
    }

    /// Renaming a volume needs `diskutil` and the user's permission; the properties page offers
    /// it only where the system allows.
    pub fn set_label(_path: &Path, _label: &str) -> std::io::Result<()> {
        Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "birim adı burada değiştirilemez"))
    }
}

pub mod props {
    use std::path::Path;

    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    pub struct Editable {
        pub title: String,
        pub subject: String,
        pub tags: String,
        pub comment: String,
        pub authors: String,
    }

    /// Media facts for the preview/search (`mdls` in a later milestone; the decoders the app
    /// already has give the important ones).
    pub fn media_props(_path: &Path) -> Vec<(&'static str, String)> {
        Vec::new()
    }

    pub fn editable(_path: &Path) -> Option<Editable> {
        None
    }

    pub fn set_editable(_path: &Path, _old: &Editable, _new: &Editable) -> anyhow::Result<()> {
        anyhow::bail!("file properties are not written yet on macOS")
    }
}

pub mod share {
    use std::path::PathBuf;

    use objc2::AnyThread;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSApplication, NSSharingServicePicker};
    use objc2::runtime::AnyObject;
    use objc2_foundation::{MainThreadMarker, NSArray, NSRect, NSRectEdge, NSSize, NSPoint, NSString, NSURL};

    /// The items a share sheet would offer.
    pub struct Prepared {
        pub paths: Vec<PathBuf>,
    }

    pub fn prepare(paths: &[PathBuf]) -> anyhow::Result<Prepared> {
        Ok(Prepared { paths: paths.to_vec() })
    }

    pub fn show(hwnd: isize, items: Prepared, title: &str) -> anyhow::Result<()> {
        show_at(hwnd, items, title, None)
    }

    fn anchor_rect(bounds: NSRect, flipped: bool, anchor: Option<[f32; 4]>) -> NSRect {
        let [x, y, w, h] = anchor.unwrap_or([bounds.size.width as f32 / 2., bounds.size.height as f32 / 2., 1., 1.]);
        let y = if flipped { y as f64 } else { bounds.size.height - y as f64 - h as f64 };
        NSRect::new(NSPoint::new(bounds.origin.x + x as f64, bounds.origin.y + y), NSSize::new(w as f64, h as f64))
    }

    /// Anchors the native picker to a control in the owning GPUI content view.
    pub fn show_at(hwnd: isize, items: Prepared, _title: &str, anchor: Option<[f32; 4]>) -> anyhow::Result<()> {
        if items.paths.is_empty() {
            return Ok(());
        }
        let paths = items.paths;
        dispatch2::DispatchQueue::main().exec_async(move || {
            let Some(mtm) = MainThreadMarker::new() else { return };
            let urls: Vec<Retained<NSURL>> = paths.iter().map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy()))).collect();
            let urls = NSArray::from_retained_slice(&urls);
            let array: &NSArray<AnyObject> = unsafe { &*(&*urls as *const NSArray<NSURL> as *const NSArray<AnyObject>) };
            let picker = unsafe { NSSharingServicePicker::initWithItems(NSSharingServicePicker::alloc(), array) };
            let app = NSApplication::sharedApplication(mtm);
            // Resolve the handle among live windows: its owner may have closed while preparing.
            let Some(view) = app.windows().iter().filter_map(|w| w.contentView()).find(|v| Retained::as_ptr(v) as isize == hwnd) else { return };
            let rect = anchor_rect(view.bounds(), view.isFlipped(), anchor);
            let edge = if view.isFlipped() { NSRectEdge::MaxY } else { NSRectEdge::MinY };
            picker.showRelativeToRect_ofView_preferredEdge(rect, &view, edge);
            // The picker owns itself while its menu is up; leaking one small object per share
            // keeps it alive for the whole interaction.
            std::mem::forget(picker);
        });
        Ok(())
    }

    /// Directly opens macOS AirDrop for `paths` via `NSSharingService`.
    pub fn send_airdrop(paths: &[PathBuf]) -> anyhow::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let paths = paths.to_vec();
        dispatch2::DispatchQueue::main().exec_async(move || {
            use objc2_app_kit::{NSSharingService, NSSharingServiceNameSendViaAirDrop};
            let Some(_mtm) = MainThreadMarker::new() else { return };
            let urls: Vec<Retained<NSURL>> = paths
                .iter()
                .map(|p| NSURL::fileURLWithPath(&NSString::from_str(&p.to_string_lossy())))
                .collect();
            let urls = NSArray::from_retained_slice(&urls);
            let array: &NSArray<AnyObject> = unsafe { &*(&*urls as *const NSArray<NSURL> as *const NSArray<AnyObject>) };
            if let Some(service) = unsafe { NSSharingService::sharingServiceNamed(NSSharingServiceNameSendViaAirDrop) } {
                unsafe {
                    service.performWithItems(array);
                }
            }
        });
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn toolbar_anchor_converts_from_top_left_in_both_view_orientations() {
            let bounds = NSRect::new(NSPoint::new(5., 7.), NSSize::new(800., 600.));
            let button = Some([650., 8., 28., 28.]);
            assert_eq!(anchor_rect(bounds, true, button), NSRect::new(NSPoint::new(655., 15.), NSSize::new(28., 28.)));
            assert_eq!(anchor_rect(bounds, false, button), NSRect::new(NSPoint::new(655., 571.), NSSize::new(28., 28.)));
        }

        #[test]
        fn callers_without_a_control_anchor_use_the_window_center() {
            let bounds = NSRect::new(NSPoint::new(0., 0.), NSSize::new(800., 600.));
            let rect = anchor_rect(bounds, true, None);
            assert_eq!(rect.origin, NSPoint::new(400., 300.));
        }
    }
}

pub mod runfind {
    pub use crate::stubs::runcmd::{Found, find, is_program_file, search_dirs};
}
