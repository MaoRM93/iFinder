//! Persistent user settings (`~/Library/Application Support/Brysk/settings.toml` on macOS,
//! `%APPDATA%\Brysk\settings.toml` on Windows) as a GPUI global.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};

use gpui_kit::*;
use serde::{Deserialize, Serialize};

use crate::i18n::Lang;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
    /// Pure black for OLED screens: black surfaces, white text, no see-through material (issue 45: "A true black background
    /// (#000000). Pure white text (#FFFFFF)").
    Black,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DefaultView {
    Details,
    Grid,
    Columns,
    /// Picks per folder, like Explorer's folder types: mostly pictures/videos → grid, Pictures
    /// and Videos → grid, Downloads → newest first in date groups, otherwise details.
    #[default]
    Adaptive,
}

/// Checking copies after they are written (our engine).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CopyVerify {
    #[default]
    Off,
    /// Size and modification time.
    Quick,
    /// Every byte, read back from the disk.
    Full,
}

impl CopyVerify {
    pub fn engine(self) -> rf_mac::fastcopy::Verify {
        match self {
            CopyVerify::Off => rf_mac::fastcopy::Verify::Off,
            CopyVerify::Quick => rf_mac::fastcopy::Verify::Quick,
            CopyVerify::Full => rf_mac::fastcopy::Verify::Full,
        }
    }
}

/// Where the progress of a running copy, move or delete is shown besides the Status Center
/// (whose button always has a progress ring).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TransferProgress {
    /// A strip in the status bar of every window.
    #[default]
    StatusBar,
    /// A card at the bottom right corner of the window's content.
    #[serde(rename = "card")]
    FloatingCard,
    /// Only in the Status Center (how it was before).
    #[serde(rename = "statuscenter")]
    StatusCenter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SpacePreviewMode {
    /// macOS native Quick Look.
    #[default]
    System,
    /// Built-in DirectLook previewer.
    App,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DatePref {
    /// "5 dakika önce" for recent items.
    Application,
    #[default]
    System,
    Universal,
    Chinese,
    English,
}

/// A window's tabs saved under a name, to open again later in a window of their own (issue 41: "a feature to save or load sessions
/// (similar to the Lister feature in Directory Opus)"). Written as the last session is: `session_tabs`, `session_panes`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NamedSession {
    pub name: String,
    pub tabs: Vec<String>,
    pub panes: Vec<SessionPane>,
    pub active: usize,
}

/// The second pane of a tab in the saved session (issue 20: a window split in two came back with one pane, at the left pane's
/// folder; only the left pane of each tab was written).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionPane {
    /// The tab it belongs to: an index into `session_tabs`.
    pub tab: usize,
    /// Where it was, written the way a tab of `session_tabs` is ("" = Home).
    pub location: String,
    /// It was the pane with the focus (the toolbar, the sidebar and the status bar acted on it).
    pub active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum StartupPref {
    /// Reopen last session's tabs.
    #[default]
    Continue,
    /// One Home tab.
    NewTab,
    /// The folders in `startup_pages`.
    Pages,
}

/// Settings → Appearance → Animations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AnimPref {
    /// Follow the system's animation setting (Windows' "Animation effects"; macOS always reports animations on).
    #[default]
    System,
    On,
    Off,
}

/// Settings -> Dock: how much the dock's icons grow under the pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DockMagnify {
    /// They stay as they are.
    Off,
    /// The icon under the pointer grows to 1.25 times.
    Subtle,
    /// To 1.55 times, like the Mac's dock.
    #[default]
    Full,
}

impl DockMagnify {
    /// What the dock's magnification takes.
    pub fn strength(self) -> rf_mac::dock::magnify::Strength {
        use rf_mac::dock::magnify::Strength;
        match self {
            DockMagnify::Off => Strength::Off,
            DockMagnify::Subtle => Strength::Subtle,
            DockMagnify::Full => Strength::Full,
        }
    }
}

/// Settings -> Dock: the left island's search, as Windows 11's taskbar offers it (issue 41: "Add an option to show/hide search bar
/// on taskbar"). `Icon` is the button a narrow secondary monitor already gets; `Hidden` leaves the Start logo (and, on the primary
/// monitor, the weather).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DockSearch {
    #[default]
    Field,
    Icon,
    Hidden,
}

/// Settings -> Dock: which dock shows which running app when there is a dock on every monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DockAppsWhere {
    /// Every dock shows the pinned apps and every running app.
    #[default]
    All,
    /// The pins are on every dock; a running app that is not pinned is only on the dock of the monitor its window is on, and a pinned
    /// app's running mark only there.
    Window,
}

impl DockAppsWhere {
    /// The rule `rf_mac::dock::monitors` works with.
    pub fn rule(self) -> rf_mac::dock::monitors::AppsWhere {
        match self {
            DockAppsWhere::All => rf_mac::dock::monitors::AppsWhere::Everywhere,
            DockAppsWhere::Window => rf_mac::dock::monitors::AppsWhere::WindowMonitor,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BackdropPref {
    /// Default, like Explorer: a quiet desktop tint.
    #[default]
    Mica,
    /// Files' default: a more colorful variant of Mica.
    MicaAlt,
    Acrylic,
    Solid,
    /// Experimental: the screen behind the window, bent and frosted like glass (rf_mac::glass).
    /// An older version does not know this value and reads the field as the default (Mica);
    /// the other settings are kept (see `parse_lenient`).
    Glass,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GlassWorkspaceAppearance {
    #[default]
    Tonal,
    Soft,
    #[serde(alias = "translucent")]
    Clear,
}

/// Hızlı Bakış penceresinin arka planı.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LookBackdrop {
    #[default]
    Mica,
    Acrylic,
    Tabbed,
    /// Düz renk (tema rengi ya da `look_backdrop_color`).
    None,
}

/// Hızlı Bakış resim görüntüleyicisinin zemini.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LookImageTheme {
    #[default]
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DeletePref {
    Always,
    /// Only for permanent deletes (the Recycle Bin can undo the rest) — Explorer's behaviour.
    #[default]
    PermanentOnly,
    Never,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ClickPref {
    #[default]
    Never,
    Folders,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum IdePref {
    #[default]
    GitRepos,
    Always,
    Never,
}

/// Which of our own entries the context menu shows (Settings → General → Context menu).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MenuPrefs {
    pub open_in_new_tab: bool,
    pub open_in_new_window: bool,
    pub copy_path: bool,
    pub create_shortcut: bool,
    pub pin: bool,
    pub compress: bool,
    pub tags: bool,
    pub shelf: bool,
    pub terminal: bool,
    /// Shell extensions under "Show more options" (off = listed at the bottom of the menu).
    pub shell_submenu: bool,
}

impl Default for MenuPrefs {
    fn default() -> Self {
        Self {
            open_in_new_tab: true,
            open_in_new_window: true,
            copy_path: true,
            create_shortcut: true,
            pin: true,
            compress: true,
            tags: true,
            shelf: true,
            terminal: true,
            shell_submenu: true,
        }
    }
}

/// Details-view columns that can be hidden (name is always shown).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnPrefs {
    pub modified: bool,
    pub created: bool,
    pub kind: bool,
    pub size: bool,
    /// Relative ratios (share of table width) of modified, created, type, size; dragged in the header.
    pub width_ratios: [f64; 4],
    /// Home recent list: relative ratios (share of list width) of name and access. Location fills the rest.
    pub recent_ratios: [f64; 2],
    /// Files' "File tag", "Git status" and "Sync status" columns. Git shows only inside a
    /// repository, sync only in folders with cloud files.
    pub tags: bool,
    pub git: bool,
    pub sync: bool,
    /// Relative ratios of tags, git, sync.
    pub extra_ratios: [f64; 3],
    /// Files' commit columns (inside a repository): last commit message, author, date, hash.
    pub git_message: bool,
    pub git_author: bool,
    pub git_date: bool,
    pub git_hash: bool,
    /// Relative ratios of commit message, author, date, hash.
    pub git_ratios: [f64; 4],
    /// Columns for Windows properties the user added ("Diğer sütunlar…"): `System.Media.Duration:0.14`
    /// (canonical name, relative ratio), in the order they show after the fixed columns. Empty = none, and
    /// then nothing of the property columns runs and the file has no such key.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<String>,
    /// Legacy pixel widths from earlier versions; migrated to relative ratios once on load and never written back.
    #[serde(default, skip_serializing)]
    widths: Option<[u16; 4]>,
    #[serde(default, skip_serializing)]
    recent_widths: Option<[u16; 2]>,
    #[serde(default, skip_serializing)]
    extra_widths: Option<[u16; 3]>,
    #[serde(default, skip_serializing)]
    git_widths: Option<[u16; 4]>,
}

impl Default for ColumnPrefs {
    fn default() -> Self {
        Self {
            modified: true,
            created: false,
            kind: true,
            size: true,
            width_ratios: [0.21, 0.21, 0.13, 0.11],
            recent_ratios: [0.28, 0.20],
            tags: true,
            git: true,
            sync: true,
            extra_ratios: [0.15, 0.14, 0.14],
            git_message: false,
            git_author: false,
            git_date: false,
            git_hash: false,
            git_ratios: [0.26, 0.15, 0.16, 0.10],
            properties: Vec::new(),
            widths: None,
            recent_widths: None,
            extra_widths: None,
            git_widths: None,
        }
    }
}

impl ColumnPrefs {
    fn sanitize_ratio(r: f64, default: f64, min: f64, max: f64) -> f64 {
        if !r.is_finite() || r <= 0.0 {
            return default;
        }
        ((r.clamp(min, max) * 10_000.0).round()) / 10_000.0
    }

    pub(crate) fn migrate_legacy_widths(&mut self) {
        const LEGACY_WIDTHS: [u16; 4] = [150, 150, 150, 100];
        const LEGACY_EXTRA: [u16; 3] = [130, 120, 150];
        const LEGACY_GIT: [u16; 4] = [240, 130, 140, 90];
        const LEGACY_RECENT: [u16; 2] = [260, 180];
        const REF_TABLE_W: f64 = 900.0;
        const REF_RECENT_W: f64 = 950.0;
        let def = Self::default();

        if let Some(old) = self.widths.take() {
            for i in 0..4 {
                if (self.width_ratios[i] - def.width_ratios[i]).abs() < 1e-6 && old[i] != LEGACY_WIDTHS[i] {
                    self.width_ratios[i] = Self::sanitize_ratio(f64::from(old[i]) / REF_TABLE_W, def.width_ratios[i], 0.04, 0.70);
                }
            }
        }
        if let Some(old) = self.extra_widths.take() {
            for i in 0..3 {
                if (self.extra_ratios[i] - def.extra_ratios[i]).abs() < 1e-6 && old[i] != LEGACY_EXTRA[i] {
                    self.extra_ratios[i] = Self::sanitize_ratio(f64::from(old[i]) / REF_TABLE_W, def.extra_ratios[i], 0.04, 0.70);
                }
            }
        }
        if let Some(old) = self.git_widths.take() {
            for i in 0..4 {
                if (self.git_ratios[i] - def.git_ratios[i]).abs() < 1e-6 && old[i] != LEGACY_GIT[i] {
                    self.git_ratios[i] = Self::sanitize_ratio(f64::from(old[i]) / REF_TABLE_W, def.git_ratios[i], 0.04, 0.70);
                }
            }
        }
        if let Some(old) = self.recent_widths.take() {
            for i in 0..2 {
                if (self.recent_ratios[i] - def.recent_ratios[i]).abs() < 1e-6 && old[i] != LEGACY_RECENT[i] {
                    self.recent_ratios[i] = Self::sanitize_ratio(f64::from(old[i]) / REF_RECENT_W, def.recent_ratios[i], 0.08, 0.65);
                }
            }
        }
        for i in 0..4 {
            self.width_ratios[i] = Self::sanitize_ratio(self.width_ratios[i], def.width_ratios[i], 0.04, 0.70);
            self.git_ratios[i] = Self::sanitize_ratio(self.git_ratios[i], def.git_ratios[i], 0.04, 0.70);
        }
        for i in 0..3 {
            self.extra_ratios[i] = Self::sanitize_ratio(self.extra_ratios[i], def.extra_ratios[i], 0.04, 0.70);
        }
        for i in 0..2 {
            self.recent_ratios[i] = Self::sanitize_ratio(self.recent_ratios[i], def.recent_ratios[i], 0.08, 0.65);
        }
        if !self.properties.is_empty() {
            self.properties = rf_core::propcols::ChosenColumns::from_setting(&self.properties).to_setting();
        }
    }
}

/// Where the quick search's "search the web" row sends the query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WebSearch {
    #[default]
    Google,
    Bing,
    DuckDuckGo,
    Yandex,
}

/// The renderer mode a process runs in. The dock (a process of its own, three small windows) is kept on the graphics card when the
/// setting is Auto: under Auto a card that another program keeps busy (a video render) makes the renderer build a software device and
/// move the islands to it, which costs seconds of CPU for windows that are a few hundred pixels wide. A user who chose the software
/// renderer on purpose keeps it.
pub(crate) fn renderer_mode(pref: RendererPref, dock: bool) -> crate::gpui_windows::hybrid::RendererMode {
    use crate::gpui_windows::hybrid::RendererMode;
    match pref {
        RendererPref::Auto if dock => RendererMode::Gpu,
        RendererPref::Auto => RendererMode::Auto,
        RendererPref::Gpu => RendererMode::Gpu,
        RendererPref::Cpu => RendererMode::Cpu,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RendererPref {
    #[default]
    Auto,
    Gpu,
    Cpu,
}

fn is_default_preview_height(h: &f32) -> bool {
    *h == rf_core::previewpane::BOTTOM_DEFAULT_H
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: ThemePref,
    /// UI language (`system` follows the system's display language).
    pub language: Lang,
    pub default_view: DefaultView,
    pub show_hidden: bool,
    pub preview_open: bool,
    pub sidebar_open: bool,
    /// The sidebar as a narrow strip of icons (drag it narrow to get there).
    pub sidebar_rail: bool,
    /// Pane widths (drag the pane edge to resize).
    pub sidebar_width: f32,
    /// Sidebar sections the user turned off (including "internal-volumes" and "portable-volumes").
    pub sidebar_hidden: Vec<String>,
    /// Sections of the Home page that are hidden: "quick", "drives", "devices", "tags",
    /// "network", "recent".
    pub home_hidden: Vec<String>,
    /// "Clear" on Home's recent items: only items used after this moment are listed (Windows'
    /// own list of recent items is left alone).
    pub recent_hidden: Vec<PathBuf>,
    pub recent_cleared_ms: i64,
    pub recent_access: Vec<(PathBuf, i64, bool)>,
    /// The last searches run with Enter (newest first, ten at most): offered under the empty
    /// search box.
    pub search_history: Vec<String>,
    /// Buttons of the command bar that are hidden ("new", "cut", "copy", "paste", "rename",
    /// "share", "delete", "props", "filter", "sort", "view", "preview").
    pub toolbar_hidden: Vec<String>,
    /// Buttons of the command bar that are off unless asked for ("newfolder", "terminal",
    /// "hidden", "refresh").
    pub toolbar_extra: Vec<String>,
    pub preview_width: f32,
    /// Where the preview pane sits: at the right of the list (the default) or under it. The key is written only for "bottom".
    #[serde(skip_serializing_if = "rf_core::previewpane::PreviewPos::is_right")]
    pub preview_position: rf_core::previewpane::PreviewPos,
    /// The pane's height at the bottom (drag its top edge). Written only once the user has moved it.
    #[serde(skip_serializing_if = "is_default_preview_height")]
    pub preview_height: f32,
    pub renderer: RendererPref,
    pub restore_session: bool,
    /// Last session's tab locations ("" = Home).
    pub session_tabs: Vec<String>,
    pub session_active: usize,
    /// The tabs of the last session that were split in two: the second pane of each (see [`SessionPane`]). A tab that is not named
    /// here had one pane.
    pub session_panes: Vec<SessionPane>,
    /// Sessions saved by name (the tab strip's menu: "Save session…", "Open session").
    pub saved_sessions: Vec<NamedSession>,
    /// User pins. `None` = the default known folders.
    pub pinned: Option<Vec<PathBuf>>,
    pub quick_access: Option<Vec<PathBuf>>,
    pub quick_access_labels: std::collections::HashMap<PathBuf, String>,
    /// Custom display names for Quick Access / pinned folders.
    #[serde(default)]
    pub pinned_labels: std::collections::HashMap<PathBuf, String>,
    /// The macOS Applications folder was put at the top of the user's own pins once. A later
    /// removal is kept: the migration never puts it back.
    #[serde(default)]
    pub apps_pinned: bool,
    /// The macOS home folder was pinned below Applications once; later changes are kept.
    #[serde(default)]
    pub home_pinned: bool,
    /// Folder aliases: `@name` in the address box (Files' folder aliases).
    pub folder_aliases: std::collections::BTreeMap<String, PathBuf>,
    /// The drives that are not listed (the sidebar, the Home page, the address bar's list of drives), as letters ("V"). A drive
    /// Explorer hides by its own policy is hidden too, without being named here (`rf_mac::drives::visible_drives`). Windows only:
    /// macOS volumes are mount points, and the hidden-drives card is not shown there.
    pub hidden_drives: Vec<String>,
    /// The accent colour of Brysk as "#RRGGBB"; empty: the system's own accent (Windows' Settings > Appearance, macOS' System
    /// Settings > Appearance).
    pub accent_color: String,
    /// Closing the last window keeps Brysk running: the next window opens instantly.
    pub run_in_background: bool,
    /// macOS only: show the menu-bar icon independently of background mode. Opt-in.
    pub show_menu_bar_icon: bool,
    /// macOS only: a separate helper redirects plain Finder Dock clicks, including after Quit. Opt-in.
    pub finder_dock_redirect: bool,
    /// Status bar: listing time and the GPU/CPU renderer badge (developer info).
    pub show_perf_info: bool,
    /// A notification when a long operation finishes while Brysk is not in front (Windows only: `rf-mac`'s notification call is
    /// still a stub).
    pub notify_long_ops: bool,
    /// Updates (GitHub Releases) are looked for and downloaded in the background.
    pub auto_update: bool,
    /// Beta versions (GitHub pre-releases) are taken as updates too. Off by default: a copy never moves to a beta by itself. A copy
    /// that IS a beta takes the next betas whatever this says (`installer::takes_betas`): whoever installed one by hand is in the
    /// beta program until a release arrives, which is newer than its betas.
    pub beta_updates: bool,
    /// The one-time "star it on GitHub" strip: first start (Unix ms), starts so far, and
    /// whether it was answered (starred or dismissed).
    pub first_start_ms: i64,
    pub starts: u32,
    pub star_asked: bool,
    /// The "buy me a coffee" strip, now and then: not before this time (Unix ms; 0 = by the
    /// first-start rule), never again once turned off, and how many times it was answered (its
    /// message changes each time).
    pub donate_next_ms: i64,
    pub donate_never: bool,
    pub donate_seen: u32,
    /// The one-time move from "details" to "adaptive" (0.3.3) has been made.
    pub adaptive_offered: bool,
    pub show_extensions: bool,
    /// Custom shortcuts: keystroke → action, e.g. `"ctrl-k" = "NewFolder"` (names as in the
    /// command palette's actions; `Brysk::` prefix optional). Applied at startup.
    pub keybindings: std::collections::BTreeMap<String, String>,
    /// Last window placement: [x, y, width, height, maximized (0/1)].
    pub window: Option<[f32; 5]>,

    // ---- General
    pub date_format: DatePref,
    pub startup: StartupPref,
    pub startup_pages: Vec<String>,
    /// Switch to tabs opened with Ctrl+click / middle click / "Open in new tab".
    pub focus_new_tab: bool,
    /// New tabs start split in two panes.
    pub dual_pane_new_tabs: bool,
    /// Dual pane side by side (true) or stacked (false).
    pub dual_pane_vertical: bool,
    pub menu: MenuPrefs,
    pub smooth_scroll: bool,

    // ---- Appearance
    /// A scrollbar over the Details and Grid lists.
    pub show_scrollbar: bool,
    pub animations: AnimPref,
    pub backdrop: BackdropPref,
    /// Acrylic blur intensity (0..=100) for sidebar and top bar.
    #[serde(default = "default_blur_strength")]
    pub blur_strength: u8,
    /// Background tint color (0xRRGGBB), `None` = the backdrop as is.
    pub tint: Option<u32>,
    pub background_image: Option<PathBuf>,
    /// 0.05 … 0.6
    pub background_opacity: f32,
    /// HyperGlass look (Settings > Appearance, shown while the backdrop is Glass), each 0..=100; a value outside is cut to that when it is
    /// used. See `rf_mac::glass::LookParams` for what the first four do; the surface value is the app's own two washes over the glass.
    pub hg_frost: u8,
    pub hg_tint: u8,
    pub hg_refraction: u8,
    pub hg_saturation: u8,
    pub hg_surface: u8,
    /// Freeze the glass of this app's windows while they are not in front: the last picture stays and nothing is captured or drawn for
    /// the window until it is in front again or the pointer is over it (`rf_mac::glass::set_freeze_when_behind`). Off by default.
    pub hg_freeze_behind: bool,
    /// UI font family; `None` = Segoe UI Variable / system.
    pub font: Option<String>,
    #[serde(default)]
    pub experimental_liquid_glass: bool,
    #[serde(default)]
    pub glass_workspace_appearance: GlassWorkspaceAppearance,
    pub show_toolbar: bool,
    pub show_statusbar: bool,

    // ---- Layout
    /// One layout/sort for every folder (off = each folder remembers its own).
    pub sync_layout: bool,
    pub default_sort: rf_core::SortKey,
    pub default_sort_desc: bool,
    pub default_group: String,
    pub folders_first: bool,
    /// Files before folders (ignored while `folders_first` is on).
    pub files_first: bool,
    pub columns: ColumnPrefs,

    // ---- Files & folders
    pub show_system_files: bool,
    /// Names starting with "." count as hidden when off.
    pub show_dot_files: bool,
    pub show_thumbnails: bool,
    pub show_checkboxes: bool,
    pub single_click: ClickPref,
    pub open_folders_in_new_tab: bool,
    pub confirm_delete: DeletePref,
    pub warn_extension_change: bool,
    pub select_on_hover: bool,
    pub double_click_up: bool,
    pub select_previous_on_up: bool,
    /// Decimal units (1 KB = 1000 bytes) rather than binary (1024). macOS starts on decimal,
    /// like Finder; Windows keeps binary.
    pub decimal_sizes: bool,
    /// The user picked a size format themselves, so the platform's starting choice is not
    /// applied over it on the next load.
    #[serde(default)]
    pub size_format_chosen: bool,
    pub calculate_folder_sizes: bool,
    /// Folders show their size on disk (files rounded up to whole clusters) instead of the sum
    /// of their file sizes.
    pub folder_size_on_disk: bool,
    /// Our own parallel engine for copies, moves to other drives and permanent deletes
    /// (off: Windows' engine for everything, like Explorer).
    pub fast_file_ops: bool,
    /// Check copies after writing them.
    pub copy_verify: CopyVerify,
    /// Copy speed limit in MB/s (0 = none).
    pub copy_speed_limit: u32,
    /// Where a running operation's progress is shown (see [`TransferProgress`]).
    pub transfer_progress: TransferProgress,
    /// The thumbnail cache's limit in MB (the cache is in memory); `None` = the default, 64 MB, and no key in the file.
    pub thumb_cache_mb: Option<u32>,
    pub show_libraries: bool,
    /// A "Klasörler" section in the sidebar: the folder tree (drives and the profile folder as roots). Off by default.
    pub sidebar_tree: bool,
    /// The tree opens the branch to the open folder, marks it and scrolls it into view after every navigation.
    pub sidebar_tree_follow: bool,
    /// Text typed into the address field that names no place that exists is tried as a program (`cmd`, `wt`, `"C:\Tools\x.exe" /s`) and
    /// started in the open folder, as Explorer does (see `workspace/address_cmd.rs`). On by default, as in Explorer (the issue that asked
    /// for it expects it to work); only a name that IS a program on the search path starts anything, and the switch turns it off.
    pub address_commands: bool,
    /// Double-clicking a ZIP/7z/tar opens it like a folder (read-only).
    pub browse_archives: bool,
    /// After extracting an archive into a new folder, that folder opens in a tab.
    pub open_after_extract: bool,
    pub archive_windows_names: bool,
    pub archive_skip_macos_metadata: bool,
    /// Search through the Windows Search index (contents, AQS) where the folder is indexed. Windows only; false on macOS.
    pub search_index: bool,
    // ---- Developer tools
    pub ide_button: IdePref,
    /// Editor to open folders with ("code" when empty and VS Code is installed).
    pub ide_path: String,

    // ---- Advanced
    pub show_flatten: bool,

    // ---- DirectLook (Hızlı Bakış, ayrı program): ayarları kendi dosyasında (`look::config`)
    /// DirectLook kullanılsın mı (kapalıyken Brysk onu başlatmaz, Boşluk bir şey yapmaz).
    pub directlook_enabled: bool,

    // ---- Quick search (quick_search.rs)
    /// A global shortcut opens the quick search: apps, files, bookmarks, the web.
    pub quick_search: bool,
    /// Its shortcut, in GPUI's syntax ("alt-space").
    pub quick_search_keys: String,
    pub web_search: WebSearch,
    /// Chrome's and Edge's bookmarks are searched too (read on this PC only).
    pub quick_search_bookmarks: bool,
    /// With nothing typed, HyperSearch lists what was opened lately; off: it shows nothing until something is typed (issue 41:
    /// "Add an option to show/hide recent searches").
    pub quick_search_recent: bool,
    // ---- MacEverything local engine integration
    pub mac_everything_enabled: bool,
    pub mac_everything_port: u16,
    pub mac_everything_trigram: bool,
    pub mac_everything_case_sensitive: bool,
    pub mac_everything_regex: bool,
    pub mac_everything_whole_word: bool,
    pub mac_everything_match_filename: bool,
    pub mac_everything_limit: u32,
    pub mac_everything_excluded: Vec<String>,

    // ---- Dock (dock/: `Brysk --dock`, a separate process; experimental)
    /// The dock runs: started with Brysk and when this is switched on, stopped when it is switched off.
    pub dock_enabled: bool,
    /// The dock keeps other windows from going under it (it registers as an application desktop toolbar).
    pub dock_reserve: bool,
    /// The city the dock's weather is for. Empty: no weather and no network request.
    pub dock_weather_city: String,
    /// The dock's weather is for the PC's approximate position from Windows' location service (off by default). The order: the position
    /// when this is on and Windows gives it, else the city above, else no weather (see `rf_mac::weather_location`). The position is
    /// never stored here or anywhere else.
    pub dock_weather_location: bool,
    /// The dock's logo opens our own Start panel and its search field our own search (on). Off: the old behaviour, the logo sends the
    /// Windows key and the field opens the quick search window.
    pub dock_own_start: bool,
    /// The dock's network and volume symbols open our own control centre (on). Off: the old behaviour, they send Win+A (Windows' quick
    /// settings).
    pub dock_own_control_centre: bool,
    /// The parts of our control centre the user hid (Settings > Dock): names of `dock::cc_model::PARTS` (a tile, a card, the row of
    /// quick buttons) and of single quick buttons (`Quick::key`). Empty: everything the machine has is shown.
    pub dock_cc_hidden: Vec<String>,
    /// The dock's clock opens our own calendar panel (on). Off: the old behaviour, it sends Win+N (Windows' notification centre and calendar).
    pub dock_own_calendar: bool,
    /// The dock's bell opens our own notification panel and wears a dot while there are notifications (on). Off: the old behaviour,
    /// it sends Win+N.
    pub dock_own_notifications: bool,
    /// The order of the right island's own buttons, as keys ("eject", "security", "network", "volume"); empty: the usual order. A list
    /// that names only some, or names a key this version does not know, is completed (`rf_mac::dock::status_order`).
    pub dock_status_order: Vec<String>,
    /// Which of those buttons the user hid (the same keys); empty: all are shown.
    pub dock_status_hidden: Vec<String>,
    /// The left and the right island are as tall as the middle one (off: they are lower, as they always were). While the dock is thin
    /// under a maximised window all three are the thin height either way.
    pub dock_side_tall: bool,
    /// The left island's search: a field, its button only, or none (`DockSearch`).
    pub dock_search: DockSearch,
    /// The tray icons of the right island stand closer together (18 px a cell instead of 24; off). Issue 34.
    pub dock_tray_compact: bool,
    /// Turning the mouse wheel over a running app's icon in the dock turns that app's own sound level up or down (on; issue 21).
    pub dock_scroll_volume: bool,
    /// How much the dock's icons grow under the pointer (off / subtle / full).
    pub dock_magnify: DockMagnify,
    /// The growth snaps to the icon under the pointer and slides from icon to icon (`magnify::Glide`); off: it follows the pointer
    /// smoothly, as the Mac's does. On by default.
    pub dock_magnify_snap: bool,
    /// Resting the pointer on a running app's icon in the dock shows a preview of its windows (on; the dock itself is opt-in). Off: nothing.
    pub dock_hover_previews: bool,
    /// A right click on an app's icon in the dock opens the dock's own app menu (on). Off: it does nothing, as before.
    pub dock_app_menu: bool,
    /// While a window is maximised on the dock's monitor the middle island drops to the side islands' height, the band it reserves
    /// shrinks with it, and it grows back when the pointer comes near (on; the dock itself is opt-in). Off: the dock of before.
    pub dock_thin_when_maximized: bool,
    /// The Start panel shows "Önerilenler" (the documents opened most recently) under the pinned apps (on). Off: the section is not
    /// drawn and the pinned grid takes its room.
    pub dock_start_recommended: bool,
    /// The Start panel grows out of the left island: the island's glass widens upwards into the panel and shrinks back into the island
    /// when it closes (`dock/grow_host.rs`). On by default; off: the panel opens above the island as a window of its own, as it always did.
    pub dock_start_grow: bool,
    /// A dock on every monitor, not only the primary one (on by default: the user asked for it; the dock itself is opt-in). The other
    /// monitors' docks hold the Start logo and search, the apps, and the clock and bell. Off, or with one monitor: the single dock of before.
    pub dock_all_monitors: bool,
    /// With a dock on every monitor: whether every dock shows every running app, or an app only where its window is.
    pub dock_apps_where: DockAppsWhere,

    // ---- The dock's parts (shell/: `Brysk --shell`, the dock's process). ONE switch starts them all: `dock_enabled` (Settings ->
    // Dock). These five are the parts' own values, kept in the file under their old names as TROUBLESHOOTING OVERRIDES that the page
    // shows no switch for: a part runs when `dock_enabled` is on AND its own value is not false (`dock/parts.rs` is the rule). Their
    // default is true. Files written before the one switch hold `false` here (the old default was written into every saved file):
    // a false is read as "held off", the Dock page says so in one line and "Hepsini aç" clears it.
    /// Our desktop (the wallpaper, the icons) is drawn over Explorer's, one window per monitor, while the shell host runs. Explorer's
    /// desktop stays underneath and is visible again when the host stops.
    pub shell_desktop_cover: bool,
    /// A tap of the Windows key alone opens Brysk' Start panel instead of Windows' (the shell host listens to the keyboard with a
    /// system-wide hook while this or `shell_own_switcher` runs; see `shell/keylayer.rs`).
    pub shell_win_key: bool,
    /// Alt+Tab opens Brysk' window switcher instead of Windows' (same hook).
    pub shell_own_switcher: bool,
    /// The shell host owns a window of class `Shell_TrayWnd` in front of Explorer's, takes the icons programs send to the notification
    /// area, and passes every message on to Explorer's own window unchanged (see `shell/trayhost.rs`, `docs/design/tray-host.md`).
    pub shell_tray_host: bool,
    /// Explorer's taskbar windows (and with them its notification icons) are hidden while the dock runs and shown again when it stops;
    /// only with rustyfiles-shellguard.exe running as the safety net (see `shell/taskbar_hide.rs`).
    pub shell_hide_taskbar: bool,
    /// Every screen snip is also saved to Pictures\Screenshots without asking (off: it is only copied to the clipboard, and the
    /// notice's Kaydet button saves it by hand). See `snip/`.
    pub snip_autosave: bool,
    /// Set once a build with the one switch has read the file (`dock/parts.rs`, FILES FROM BEFORE). While the file does not have it and
    /// has the dock on, the parts it does not name are held off (see [`Settings::migrate`]); the first save writes it, together with the
    /// held values, so that the hold survives the marker.
    pub dock_one_switch: bool,
    /// Not in the file. The parts' own values the file did not name, when it came from before the one switch with the dock on: what
    /// [`Settings::migrate`] turns into held-off values. Empty for every other file.
    #[serde(skip)]
    pub parts_unnamed_in_old_file: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemePref::System,
            language: Lang::System,
            default_view: DefaultView::Adaptive,
            show_hidden: false,
            preview_open: true,
            sidebar_open: true,
            sidebar_rail: false,
            sidebar_width: 232.,
            sidebar_hidden: Vec::new(),
            home_hidden: vec!["drives".to_string()],
            recent_hidden: Vec::new(),
            recent_cleared_ms: 0,
            recent_access: Vec::new(),
            search_history: Vec::new(),
            toolbar_hidden: Vec::new(),
            toolbar_extra: Vec::new(),
            preview_width: 300.,
            preview_position: rf_core::previewpane::PreviewPos::Right,
            preview_height: rf_core::previewpane::BOTTOM_DEFAULT_H,
            renderer: RendererPref::Auto,
            restore_session: true,
            session_tabs: Vec::new(),
            session_panes: Vec::new(),
            session_active: 0,
            saved_sessions: Vec::new(),
            pinned: None,
            quick_access: None,
            quick_access_labels: std::collections::HashMap::new(),
            pinned_labels: std::collections::HashMap::new(),
            apps_pinned: false,
            home_pinned: false,
            folder_aliases: Default::default(),
            hidden_drives: Vec::new(),
            accent_color: String::new(),
            run_in_background: false,
            show_menu_bar_icon: false,
            finder_dock_redirect: false,
            show_perf_info: false,
            notify_long_ops: false,
            auto_update: true,
            beta_updates: false,
            first_start_ms: 0,
            starts: 0,
            star_asked: false,
            donate_next_ms: 0,
            donate_never: false,
            donate_seen: 0,
            adaptive_offered: false,
            show_extensions: true,
            keybindings: Default::default(),
            window: None,
            date_format: DatePref::System,
            startup: StartupPref::Continue,
            startup_pages: Vec::new(),
            focus_new_tab: false,
            dual_pane_new_tabs: false,
            dual_pane_vertical: true,
            menu: MenuPrefs::default(),
            smooth_scroll: true,
            show_scrollbar: true,
            animations: AnimPref::System,
            backdrop: BackdropPref::Acrylic,
            blur_strength: 50,
            tint: None,
            background_image: None,
            background_opacity: 0.2,
            hg_frost: HG_DEFAULT[0],
            hg_tint: HG_DEFAULT[1],
            hg_refraction: HG_DEFAULT[2],
            hg_saturation: HG_DEFAULT[3],
            hg_surface: HG_DEFAULT[4],
            hg_freeze_behind: false,
            font: None,
            experimental_liquid_glass: false,
            glass_workspace_appearance: GlassWorkspaceAppearance::default(),
            show_toolbar: true,
            show_statusbar: true,
            sync_layout: false,
            default_sort: rf_core::SortKey::Name,
            default_sort_desc: false,
            default_group: "none".into(),
            folders_first: true,
            files_first: false,
            columns: ColumnPrefs::default(),
            show_system_files: false,
            show_dot_files: true,
            show_thumbnails: true,
            show_checkboxes: false,
            single_click: ClickPref::Never,
            open_folders_in_new_tab: false,
            confirm_delete: DeletePref::PermanentOnly,
            warn_extension_change: true,
            select_on_hover: false,
            double_click_up: true,
            select_previous_on_up: true,
            decimal_sizes: true,
            size_format_chosen: false,
            calculate_folder_sizes: true,
            folder_size_on_disk: false,
            fast_file_ops: true,
            copy_verify: CopyVerify::Off,
            copy_speed_limit: 0,
            transfer_progress: TransferProgress::StatusBar,
            thumb_cache_mb: None,
            show_libraries: false,
            sidebar_tree: false,
            sidebar_tree_follow: true,
            address_commands: true,
            browse_archives: true,
            open_after_extract: false,
            archive_windows_names: true,
            archive_skip_macos_metadata: true,
            search_index: false,
            ide_button: IdePref::GitRepos,
            ide_path: String::new(),
            show_flatten: false,
            directlook_enabled: false,
            quick_search: true,
            quick_search_keys: "alt-space".into(),
            web_search: WebSearch::Google,
            quick_search_bookmarks: true,
            quick_search_recent: true,
            mac_everything_enabled: true,
            mac_everything_port: crate::maceverything::DEFAULT_PORT,
            mac_everything_trigram: false,
            mac_everything_case_sensitive: false,
            mac_everything_regex: false,
            mac_everything_whole_word: false,
            mac_everything_match_filename: false,
            mac_everything_limit: 60,
            mac_everything_excluded: crate::maceverything::DEFAULT_EXCLUDED_PATHS.iter().map(|s| (*s).to_string()).collect(),
            dock_enabled: false,
            dock_reserve: true,
            dock_weather_city: String::new(),
            dock_weather_location: false,
            dock_own_start: true,
            dock_own_control_centre: true,
            dock_cc_hidden: Vec::new(),
            dock_own_calendar: true,
            dock_own_notifications: true,
            dock_status_order: Vec::new(),
            dock_status_hidden: Vec::new(),
            dock_side_tall: false,
            dock_search: DockSearch::Field,
            dock_tray_compact: false,
            dock_scroll_volume: true,
            dock_magnify: DockMagnify::Full,
            dock_magnify_snap: true,
            dock_hover_previews: true,
            dock_app_menu: true,
            dock_thin_when_maximized: true,
            dock_start_recommended: true,
            // on: the user asked for the Start panel to grow out of the island; the switch on the Dock page turns it off
            dock_start_grow: true,
            dock_all_monitors: true,
            dock_apps_where: DockAppsWhere::All,
            // (the parts' own values: true, so the one switch `dock_enabled` brings them all; see `dock/parts.rs`)
            shell_desktop_cover: true,
            shell_win_key: true,
            shell_own_switcher: true,
            shell_tray_host: true,
            shell_hide_taskbar: true,
            snip_autosave: false,
            dock_one_switch: false,
            parts_unnamed_in_old_file: Vec::new(),
        }
    }
}

impl Global for Settings {}

/// The HyperGlass defaults in the order frost, tint, refraction, saturation, surface. The first four are the engine's own defaults
/// (`LookParams::DEFAULT`, a test keeps them equal); the surface default is the wash the app shipped with over glass.
pub const HG_DEFAULT: [u8; 5] = [52, 50, 67, 62, 50];

static THEME: AtomicU8 = AtomicU8::new(0);
/// The surface value (0..=100) the palette reads on every call, cheaper than the settings struct.
static HG_SURFACE: AtomicU8 = AtomicU8::new(HG_DEFAULT[4]);
static SOLID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static ANIM: AtomicU8 = AtomicU8::new(0);

/// Whether UI animations play (Settings → Appearance → Animations; "System" follows the system's Animation effects setting,
/// read each time: it's one cheap call and may change while we run). On macOS the platform query is always "on".
pub fn animations() -> bool {
    match ANIM.load(Ordering::Relaxed) {
        x if x == AnimPref::On as u8 => true,
        x if x == AnimPref::Off as u8 => false,
        _ => rf_mac::sysparams::client_area_animation(),
    }
}

/// "Solid" background material: the palette paints an opaque window background. Also on a Windows without materials, whatever the
/// setting says and in every process (a side process that never loads these settings asks too).
pub fn solid_backdrop() -> bool {
    SOLID.load(Ordering::Relaxed) || !materials_available()
}

/// Whether Windows gives windows a material (Mica, Mica Alt, Acrylic): from Windows 11 22H2 on (`rf_mac::osver`, issue 24). Where it
/// does not, every window is the "Solid" look and every popup paints itself: see `theme::window_material` and `theme::popup_fill`.
/// `RUSTYFILES_NO_BACKDROP=1` answers "no" on any Windows, to look at that state on a developer's PC. Read once.
pub fn materials_available() -> bool {
    static V: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *V.get_or_init(|| std::env::var_os("RUSTYFILES_NO_BACKDROP").is_none() && rf_mac::osver::system_backdrops())
}

fn default_blur_strength() -> u8 {
    50
}

static BLUR_STRENGTH: AtomicU8 = AtomicU8::new(50);

/// Acrylic blur strength (0..=100) read by `Palette::for_window`.
pub fn blur_strength() -> u8 {
    BLUR_STRENGTH.load(Ordering::Relaxed)
}

/// How strongly the app's own washes lie over the glass, 0..=100 (Settings > HyperGlass > Surface wash).
pub fn hg_surface() -> u8 {
    HG_SURFACE.load(Ordering::Relaxed)
}

/// Read by `Palette::for_window` without needing an `App`.
pub fn theme_override() -> ThemePref {
    match THEME.load(Ordering::Relaxed) {
        1 => ThemePref::Light,
        2 => ThemePref::Dark,
        3 => ThemePref::Black,
        _ => ThemePref::System,
    }
}

pub fn path() -> Option<PathBuf> {
    app_dir().map(|d| d.join("settings.toml"))
}

/// What reading the settings file gave.
enum FileRead {
    /// There is no file (or no folder to keep one in): the defaults apply.
    Missing,
    /// The file could not be read or understood.
    Bad,
    Read(Box<Settings>),
}

impl Settings {
    /// Reads the file. With `set_aside_bad` an unreadable or broken file is moved aside (so the next save does not overwrite what
    /// the user may want to repair); a reader that is not the owner of the file leaves it where it is.
    fn read_file(set_aside_bad: bool) -> FileRead {
        let Some(p) = path() else { return FileRead::Missing };
        let text = match rf_core::read_config(&p) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return FileRead::Missing,
            Err(e) => {
                // unreadable (not UTF-8, locked): keep it aside rather than overwrite it
                log::warn!("settings: {e}");
                if set_aside_bad {
                    rf_core::backup_corrupt(&p);
                }
                return FileRead::Bad;
            }
        };
        match Self::parse_lenient(text.trim_start_matches('\u{feff}')) {
            Ok(s) => FileRead::Read(Box::new(s)),
            Err(e) => {
                // a typo while hand-editing must not cost the user every setting:
                // keep the file aside, start with defaults
                log::warn!("settings: {e}");
                if set_aside_bad {
                    rf_core::backup_corrupt(&p);
                }
                FileRead::Bad
            }
        }
    }

    pub fn load() -> Self {
        let s = Self::read_startup();
        s.apply_side_effects();
        s
    }

    pub(crate) fn read_startup() -> Self {
        let mut s = match Self::read_file(true) {
            FileRead::Read(s) => *s,
            FileRead::Missing | FileRead::Bad => Settings::default(),
        };
        // what the file held, as a save would write it: the base of every later save's "what did THIS process change" (settings_merge.rs).
        // Taken before the migration, so a migrated value counts as this process's change and is written.
        *BASELINE.lock() = toml::Table::try_from(&s).ok();
        s.migrate();
        s
    }

    /// For a process that only follows the file (the dock): the settings as the file has them now, brought up to date but with no
    /// side effects yet (call [`Settings::apply_side_effects`] on the thread that wants them) and without touching the file. `None`
    /// when the file is there but cannot be read or understood right now (locked, mid-edit): the caller keeps what it has.
    /// Blocks briefly (the read retries a locked file): not for the UI thread.
    pub fn load_readonly() -> Option<Self> {
        Self::load_followed().map(|(s, _)| s)
    }

    /// [`Settings::load_readonly`] and the file as it was read (in the table form a save produces, before the migration): for a process
    /// that REPLACES its settings with the reload and so also has to move its baseline to this table ([`Settings::follow_file`]).
    pub fn load_followed() -> Option<(Self, toml::Table)> {
        let mut s = match Self::read_file(false) {
            FileRead::Read(s) => *s,
            FileRead::Missing => Settings::default(),
            FileRead::Bad => return None,
        };
        let file = toml::Table::try_from(&s).unwrap_or_default();
        s.migrate();
        Some((s, file))
    }

    /// The process has replaced its settings with a [`Settings::load_followed`]: what the file held then is what it now knows. Without
    /// this its next save would take every value the file got from another writer since start-up for its own change and write it back
    /// over whatever the file has become meanwhile (see `settings_merge::follow`).
    pub fn follow_file(file: toml::Table) {
        crate::settings_merge::follow(&BASELINE, file);
    }

    /// The material the windows really have: the chosen one, or "Solid" on a Windows without materials. The setting itself is left
    /// as it is (the same file may be read on a Windows 11 later).
    pub fn backdrop_in_use(&self) -> BackdropPref {
        if materials_available() { self.backdrop } else { BackdropPref::Solid }
    }

    /// Brings settings written by older versions up to date.
    fn migrate(&mut self) {
        self.quick_search = true;
        if self.sidebar_hidden.iter().any(|section| section == "drives") {
            self.sidebar_hidden.retain(|section| section != "drives");
            for section in ["internal-volumes", "portable-volumes"] {
                if !self.sidebar_hidden.iter().any(|hidden| hidden == section) {
                    self.sidebar_hidden.push(section.into());
                }
            }
        }
        // older files: "restore_session = false" means "start with a new tab"
        if !self.restore_session && self.startup == StartupPref::Continue {
            self.startup = StartupPref::NewTab;
            self.restore_session = true;
        }
        // macOS sizes are decimal like Finder's. A file from before the choice marker did
        // not record one, so it moves once; a later explicit choice is kept.
        if !self.size_format_chosen {
            self.decimal_sizes = true;
        }
        // Finder keeps Applications at hand above Desktop. Files from before this marker get
        // it at the top of their own pins; after that, removing it is the user's choice.
        if !self.apps_pinned {
            let apps = PathBuf::from("/Applications");
            if let Some(list) = &mut self.pinned
                && !list.contains(&apps)
            {
                list.insert(0, apps);
            }
            self.apps_pinned = true;
        }
        if !self.home_pinned {
            if let Some(home) = dirs::home_dir() {
                if let Some(list) = &mut self.pinned {
                    list.retain(|path| *path != home);
                    let after_apps = list.iter().position(|path| path == std::path::Path::new("/Applications")).map_or(0, |i| i + 1);
                    list.insert(after_apps, home);
                }
                self.home_pinned = true;
            }
        }
        // "details" was the default before 0.3.3, so it says nothing about a choice: move it
        // once to "adaptive" (plain folders still open as details). Grid and columns stay.
        if !self.adaptive_offered {
            if self.default_view == DefaultView::Details {
                self.default_view = DefaultView::Adaptive;
            }
            self.adaptive_offered = true;
        }
        // The one dock switch (`dock/parts.rs`): a file with the dock on that came from before it and does not name a part cannot be
        // told from "the user chose this" (a save writes only what changed, so the old `false` defaults were often never written), and
        // nobody is given a keyboard hook or a hidden taskbar by an update: the parts it does not name are held off, the Dock page
        // says so, and "Hepsini aç" clears it. The marker makes this happen once; the first save writes it and the held values.
        if !self.dock_one_switch {
            self.dock_one_switch = true;
        }
        if self.quick_access.is_none() {
            self.quick_access = Some(self.pinned.clone().unwrap_or_else(|| rf_mac::known_folders().into_iter().map(|(_, p)| p).collect()));
            self.quick_access_labels = self.pinned_labels.clone();
        }
        // Liquid Glass requires macOS 27.2+; enforce Tonal theme on earlier versions.
        if !crate::native_glass::available() && self.experimental_liquid_glass {
            self.experimental_liquid_glass = false;
            self.backdrop = BackdropPref::Acrylic;
            self.blur_strength = 10;
        }
        self.columns.migrate_legacy_widths();
        self.parts_unnamed_in_old_file.clear();
    }

    /// Field by field: a value this version doesn't understand (a newer build's theme, a
    /// mistyped enum) falls back to its default instead of resetting every setting. Only a
    /// TOML syntax error fails.
    fn parse_lenient(text: &str) -> Result<Settings, toml::de::Error> {
        let table: toml::Table = toml::from_str(text)?;
        let unnamed: Vec<String> = Vec::new();
        let mut base = toml::Table::try_from(Settings::default()).unwrap_or_default();
        for (k, v) in table {
            let mut trial = base.clone();
            trial.insert(k.clone(), v);
            if Settings::deserialize(toml::Value::Table(trial.clone())).is_ok() {
                base = trial;
            } else {
                log::warn!("settings: ignoring invalid value for '{k}'");
            }
        }
        let mut s = Settings::deserialize(toml::Value::Table(base)).unwrap_or_default();
        s.parts_unnamed_in_old_file = unnamed;
        Ok(s)
    }

    /// What `load` makes of a file's text (parsed, then brought up to date): for the tests of what an old file becomes.
    #[cfg(test)]
    pub(crate) fn parse_migrated(text: &str) -> Result<Settings, toml::de::Error> {
        let mut s = Self::parse_lenient(text)?;
        s.migrate();
        Ok(s)
    }

    /// The four values the engine takes, cut to 0..=100.
    pub fn hyperglass_look(&self) -> rf_mac::glass::LookParams {
        rf_mac::glass::LookParams {
            frost: f32::from(self.hg_frost.min(100)),
            tint: f32::from(self.hg_tint.min(100)),
            refraction: f32::from(self.hg_refraction.min(100)),
            saturation: f32::from(self.hg_saturation.min(100)),
        }
    }

    /// Back to the shipped look (the "Reset to defaults" button).
    pub fn reset_hyperglass(&mut self) {
        [self.hg_frost, self.hg_tint, self.hg_refraction, self.hg_saturation, self.hg_surface] = HG_DEFAULT;
    }

    /// For "Import settings".
    pub fn parse_lenient_pub(text: &str) -> Result<Settings, toml::de::Error> {
        Self::parse_lenient(text)
    }

    pub(crate) fn apply_side_effects(&self) {
        crate::i18n::set(self.language);
        rf_mac::drives::set_hidden(rf_mac::drives::mask_of_letters(&self.hidden_drives));
        // (a text that is no colour is no colour: Windows' accent)
        rf_mac::accent::set_override(rf_mac::accent::parse_hex(&self.accent_color));
        crate::background::sync_tray(self.show_menu_bar_icon);
        if !crate::background::side_process() {
            rf_mac::finder_replace::set_enabled(self.finder_dock_redirect);
        }
        crate::maceverything::sync_config(self);
        // (the system's own short date and time for the "System" style and older dates, issue 59; set once)
        rf_core::format::set_system_format(rf_mac::datefmt::short_date_time);
        let chinese = match self.date_format {
            DatePref::Chinese => true,
            DatePref::English => false,
            _ => crate::i18n::active().code().starts_with("zh"),
        };
        rf_mac::datefmt::set_chinese(chinese);
        rf_core::format::set_date_style(rf_core::format::DateStyle::Local);
        rf_core::format::set_decimal_sizes(self.decimal_sizes);
        SOLID.store(self.backdrop == BackdropPref::Solid, Ordering::Relaxed);
        BLUR_STRENGTH.store(self.blur_strength.min(100), Ordering::Relaxed);
        ANIM.store(self.animations as u8, Ordering::Relaxed);
        // HyperGlass: the engine redraws every glass window once when the look changes, and does nothing for the same look again
        HG_SURFACE.store(self.hg_surface.min(100), Ordering::Relaxed);
        rf_mac::glass::set_look(self.hyperglass_look());
        rf_mac::glass::set_freeze_when_behind(self.hg_freeze_behind);
        crate::gpui_windows::SMOOTH_SCROLL.store(self.smooth_scroll, Ordering::Relaxed);
        THEME.store(
            match self.theme {
                ThemePref::System => 0,
                ThemePref::Light => 1,
                ThemePref::Dark => 2,
                ThemePref::Black => 3,
            },
            Ordering::Relaxed,
        );
        // An explicit RUSTYFILES_RENDERER env var wins (debugging).
        if std::env::var_os("RUSTYFILES_RENDERER").is_none() {
            crate::gpui_windows::hybrid::set_mode(renderer_mode(self.renderer, crate::background::DOCK_PROCESS.load(Ordering::Relaxed)));
        }
    }

    /// Writes the settings file: only what THIS process changed since it read the file, on top of what the file holds now (a change
    /// another writer made meanwhile survives, a key this build does not know survives, a process that changed nothing writes nothing).
    /// The rule and its tests are in `settings_merge.rs`.
    pub fn save(&self) {
        // One writer at a time inside this process (saves come from several threads); other processes are kept apart by the file lock.
        static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
        let _one = LOCK.lock();
        let Some(p) = path() else { return };
        let mine = match toml::Table::try_from(self) {
            Ok(t) => t,
            Err(e) => {
                log::warn!("settings save: {e}");
                return;
            }
        };
        // (the baseline moves to what we hold once the save went through or needed no write; a save that did not happen keeps it, so the
        // next one carries the same changes again)
        crate::settings_merge::save_tracked(&BASELINE, &p, mine, || toml::Table::try_from(Settings::default()).unwrap_or_default());
    }
}

/// What this process last knew the settings file to hold (see [`Settings::save`]); `None` before the first `load`.
static BASELINE: crate::settings_merge::BaselineCell = parking_lot::Mutex::new(None);

/// Keeps gpui-component widgets (inputs, menus) in the same light/dark mode as our palette.
pub fn apply_component_theme(cx: &mut App) {
    use gpui_kit::component::theme::{Theme, ThemeMode};
    match cx.global::<Settings>().theme {
        ThemePref::Light => Theme::change(ThemeMode::Light, None, cx),
        ThemePref::Dark | ThemePref::Black => Theme::change(ThemeMode::Dark, None, cx),
        ThemePref::System => Theme::sync_system_appearance(None, cx),
    }
    // The component root paints the theme background under every window; keep it clear so
    // the Mica backdrop shows through (our own surfaces bring their own fills).
    Theme::update(cx, |t| t.background = gpui_kit::transparent_black());
    // the chosen font, else Windows 11's own typeface (optical sizes) when present
    if let Some(f) = cx.global::<Settings>().font.clone() {
        Theme::update(cx, |t| t.font_family = f.into());
    } else if std::path::Path::new(r"C:\Windows\Fonts\SegUIVar.ttf").exists() {
        Theme::update(cx, |t| t.font_family = "Segoe UI Variable Text".into());
    }
}

/// Mutates the global settings, applies side effects, saves in the background and refreshes windows.
pub fn update(cx: &mut App, f: impl FnOnce(&mut Settings)) {
    cx.update_global::<Settings, _>(|s, _| f(s));
    let s = cx.global::<Settings>().clone();
    s.apply_side_effects();
    apply_component_theme(cx);
    std::thread::spawn(move || {
        s.save();
    });
    cx.refresh_windows();
}

pub fn set_finder_dock_redirect(enabled: bool, cx: &mut App) {
    update(cx, |s| s.finder_dock_redirect = enabled);
    if enabled { rf_mac::finder_replace::request_permission(); }
}

/// Like [`update`] for a control that changes on every step of a drag (a slider): the change is applied and drawn at once, the file is
/// written once the changes have settled (the pane resize does the same), so a drag is not hundreds of writes.
pub fn update_live(cx: &mut App, f: impl FnOnce(&mut Settings)) {
    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    cx.update_global::<Settings, _>(|s, _| f(s));
    cx.global::<Settings>().apply_side_effects();
    cx.refresh_windows();
    let mine = SERIAL.fetch_add(1, Ordering::Relaxed) + 1;
    cx.spawn(async move |cx| {
        cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
        // a later step has its own timer: only the last one writes
        if SERIAL.load(Ordering::Relaxed) == mine {
            cx.update(|cx| {
                let snapshot = cx.global::<Settings>().clone();
                std::thread::spawn(move || {
                    snapshot.save();
                });
            });
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    #[cfg(debug_assertions)]
    #[test]
    fn legacy_hidden_volumes_migrate_once_and_can_be_shown_independently() {
        let mut settings = Settings {
            sidebar_hidden: vec!["drives".into(), "cloud".into()],
            ..Settings::default()
        };
        settings.migrate();
        assert_eq!(settings.sidebar_hidden, ["cloud", "internal-volumes", "portable-volumes"]);
        settings.sidebar_hidden.retain(|section| section != "internal-volumes");
        settings.migrate();
        assert_eq!(settings.sidebar_hidden, ["cloud", "portable-volumes"]);
    }

    #[test]
    fn debug_settings_do_not_migrate_release_preferences() {
        let base = std::env::temp_dir().join(format!("rf-debug-settings-{}", std::process::id()));
        std::fs::create_dir_all(base.join("rustyfiles")).unwrap();
        std::fs::write(base.join("rustyfiles/settings.toml"), "legacy").unwrap();
        assert_eq!(super::product_dir(base.clone(), "Brysk"), base.join("Brysk Debug"));
        assert_eq!(std::fs::read_to_string(base.join("rustyfiles/settings.toml")).unwrap(), "legacy");
        std::fs::create_dir_all(base.join("Brysk")).unwrap();
        std::fs::write(base.join("Brysk/settings.toml"), "release").unwrap();
        assert_eq!(super::product_dir(base.clone(), "Brysk"), base.join("Brysk Debug"));
        assert_eq!(std::fs::read_to_string(base.join("Brysk/settings.toml")).unwrap(), "release");
        assert_eq!(std::fs::read_to_string(base.join("rustyfiles/settings.toml")).unwrap(), "legacy");
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn home_is_pinned_below_applications_once() {
        use std::path::PathBuf;
        let home = dirs::home_dir().unwrap();
        let apps = PathBuf::from("/Applications");
        let downloads = home.join("Downloads");
        for pins in [vec![downloads.clone()], vec![home.clone(), apps.clone(), downloads.clone(), home.clone()]] {
            let mut settings = super::Settings { pinned: Some(pins), ..Default::default() };
            settings.migrate();
            assert_eq!(settings.pinned, Some(vec![apps.clone(), home.clone(), downloads.clone()]));
            assert!(settings.home_pinned);

            // Removing it later survives saving and loading the settings again.
            settings.pinned.as_mut().unwrap().retain(|path| *path != home);
            let mut restored = super::Settings::parse_lenient(&toml::to_string(&settings).unwrap()).unwrap();
            restored.migrate();
            assert_eq!(restored.pinned, Some(vec![apps.clone(), downloads.clone()]));
        }
    }

    #[test]
    fn home_pin_keeps_default_pins_and_an_earlier_applications_removal() {
        let mut defaults = super::Settings::default();
        defaults.migrate();
        assert!(defaults.pinned.is_none());
        assert!(defaults.home_pinned);

        let home = dirs::home_dir().unwrap();
        let downloads = home.join("Downloads");
        let mut settings = super::Settings { pinned: Some(vec![downloads.clone()]), apps_pinned: true, ..Default::default() };
        settings.migrate();
        assert_eq!(settings.pinned, Some(vec![home.clone(), downloads.clone()]));
        settings.pinned = Some(vec![downloads.clone(), home.clone()]);
        settings.migrate();
        assert_eq!(settings.pinned, Some(vec![downloads, home]));
    }

    #[test]
    fn menu_bar_icon_is_opt_in_and_persists_independently_of_background_mode() {
        use super::Settings;
        assert!(!Settings::default().show_menu_bar_icon);
        let old = Settings::parse_lenient("run_in_background = true\n").unwrap();
        assert!(old.run_in_background && !old.show_menu_bar_icon);
        for background in [false, true] {
            for icon in [false, true] {
                let settings = Settings { run_in_background: background, show_menu_bar_icon: icon, ..Default::default() };
                let restored = Settings::parse_lenient(&toml::to_string_pretty(&settings).unwrap()).unwrap();
                assert_eq!(restored.run_in_background, background);
                assert_eq!(restored.show_menu_bar_icon, icon);
            }
        }
    }

    #[test]
    fn the_dock_stays_on_the_graphics_card_unless_the_user_chose_the_software_renderer() {
        use super::{RendererPref as P, renderer_mode};
        use crate::gpui_windows::hybrid::RendererMode as M;
        assert_eq!(renderer_mode(P::Auto, false), M::Auto, "the file manager keeps the automatic switch");
        assert_eq!(renderer_mode(P::Auto, true), M::Gpu, "the dock never builds a software device on its own");
        assert_eq!(renderer_mode(P::Cpu, true), M::Cpu, "a choice made on purpose is kept");
        assert_eq!(renderer_mode(P::Gpu, true), M::Gpu);
        assert_eq!(renderer_mode(P::Gpu, false), M::Gpu);
        assert_eq!(renderer_mode(P::Cpu, false), M::Cpu);
    }

    #[test]
    fn details_moves_to_adaptive_once() {
        // a file from before the move: details becomes adaptive
        let mut s = super::Settings::parse_lenient("default_view = \"details\"\n").unwrap();
        s.migrate();
        assert_eq!(s.default_view, super::DefaultView::Adaptive);
        assert!(s.adaptive_offered);
        // chosen afterwards: stays
        let mut s = super::Settings::parse_lenient("default_view = \"details\"\nadaptive_offered = true\n").unwrap();
        s.migrate();
        assert_eq!(s.default_view, super::DefaultView::Details);
        // grid was a real choice
        let mut s = super::Settings::parse_lenient("default_view = \"grid\"\n").unwrap();
        s.migrate();
        assert_eq!(s.default_view, super::DefaultView::Grid);
    }

    use super::{Settings, ThemePref};

    #[test]
    fn roundtrip_and_defaults() {
        let s = Settings { show_hidden: true, session_tabs: vec!["C:\\".into()], ..Default::default() };
        let t = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&t).unwrap();
        assert!(back.show_hidden);
        assert_eq!(back.session_tabs, vec!["C:\\".to_string()]);
        // unknown/missing keys fall back to defaults
        let partial: Settings = toml::from_str("theme = \"dark\"").unwrap();
        assert_eq!(partial.theme, ThemePref::Dark);
        assert!(partial.restore_session);
    }

    /// The second panes of the session survive the settings file, and a file from before them has none.
    #[test]
    fn the_sessions_second_panes_survive_the_file() {
        use super::SessionPane;
        let panes = vec![SessionPane { tab: 0, location: "D:\\Yedek".into(), active: true }, SessionPane { tab: 2, location: String::new(), active: false }];
        let s = Settings { session_tabs: vec!["C:\\".into(), "E:\\".into(), "F:\\".into()], session_panes: panes.clone(), ..Default::default() };
        let back: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(back.session_panes, panes);
        assert_eq!(back.session_tabs.len(), 3);
        let old: Settings = toml::from_str("session_tabs = [\"C:\\\\\"]").unwrap();
        assert!(old.session_panes.is_empty());
        // an entry that names only its tab reads with the rest at their defaults
        let part: Settings = toml::from_str("[[session_panes]]\ntab = 1").unwrap();
        assert_eq!(part.session_panes, [SessionPane { tab: 1, location: String::new(), active: false }]);
    }

    #[test]
    fn the_preview_position_leaves_no_key_until_it_is_asked_for() {
        use rf_core::previewpane::{BOTTOM_DEFAULT_H, PreviewPos};
        let d = Settings::default();
        assert_eq!((d.preview_position, d.preview_height), (PreviewPos::Right, BOTTOM_DEFAULT_H));
        let text = toml::to_string_pretty(&d).unwrap();
        assert!(!text.contains("preview_position") && !text.contains("preview_height"), "default settings must not gain keys");
        let bottom = Settings { preview_position: PreviewPos::Bottom, preview_height: 260., ..Default::default() };
        let text = toml::to_string_pretty(&bottom).unwrap();
        assert!(text.contains("preview_position = \"bottom\"") && text.contains("preview_height = 260.0"), "{text}");
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!((back.preview_position, back.preview_height), (PreviewPos::Bottom, 260.));
        // an unknown word does not break the file
        let odd: Settings = toml::from_str("preview_position = \"left\"
show_hidden = true").unwrap();
        assert_eq!(odd.preview_position, PreviewPos::Right);
        assert!(odd.show_hidden);
    }
}

/// Where data that can be rebuilt lives (remembered folder sizes): `~/Library/Application Support/Brysk` on macOS,
/// `%LOCALAPPDATA%\Brysk` on Windows, or `RUSTYFILES_CONFIG_DIR` when set, so test copies keep their data apart.
pub fn local_data_dir() -> Option<std::path::PathBuf> {
    if let Some(d) = std::env::var_os("RUSTYFILES_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(std::path::PathBuf::from(d));
    }
    dirs::data_local_dir().map(|d| product_dir(d, "iFinder"))
}

/// `base/iFinder`, moving a `base/rustyfiles` from before the rename out of the way once.
fn product_dir(base: std::path::PathBuf, name: &str) -> std::path::PathBuf {
    if cfg!(debug_assertions) {
        return base.join(format!("{name} Debug"));
    }

    let dir = base.join(name);
    {
        let old = base.join("rustyfiles");
        if !dir.exists() && old.exists() {
            let _ = std::fs::rename(&old, &dir);
        }
    }
    let _ = &base;
    dir
}

/// `~/Library/Application Support/iFinder` on macOS, or `RUSTYFILES_CONFIG_DIR` when set.
pub fn app_dir() -> Option<std::path::PathBuf> {
    if let Some(d) = std::env::var_os("RUSTYFILES_CONFIG_DIR").filter(|d| !d.is_empty()) {
        return Some(std::path::PathBuf::from(d));
    }
    dirs::config_dir().map(|d| product_dir(d, "iFinder"))
}

#[cfg(test)]
mod lenient_tests {
    use super::Settings;

    #[test]
    fn unknown_values_fall_back_per_field() {
        let s = Settings::parse_lenient("theme = \"mor\"
show_hidden = true
sidebar_width = \"geniş\"
yeni_alan = 3").unwrap();
        assert!(s.show_hidden, "valid fields survive");
        assert_eq!(s.sidebar_width, Settings::default().sidebar_width);
        assert!(Settings::parse_lenient("[[[bozuk").is_err(), "syntax errors still fail");
    }

    #[test]
    fn glass_backdrop_round_trips() {
        use super::BackdropPref;
        let s = Settings { backdrop: BackdropPref::Glass, ..Default::default() };
        let text = toml::to_string_pretty(&s).unwrap();
        assert!(text.contains("backdrop = \"glass\""), "serialized as \"glass\": {text}");
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.backdrop, BackdropPref::Glass);
        // through the loader the app uses
        assert_eq!(Settings::parse_lenient(&text).unwrap().backdrop, BackdropPref::Glass);
        // the macOS default stays Acrylic
        assert_eq!(Settings::default().backdrop, BackdropPref::Acrylic);
    }

    #[test]
    fn hyperglass_defaults_match_the_engine_and_the_shipped_look() {
        let d = Settings::default();
        let engine = rf_mac::glass::LookParams::DEFAULT;
        assert_eq!(d.hyperglass_look(), engine, "the settings default is the engine's default");
        assert_eq!(super::HG_DEFAULT.map(f32::from)[..4], [engine.frost, engine.tint, engine.refraction, engine.saturation]);
        assert_eq!(d.hg_surface, 50);
        assert_eq!(super::hg_surface(), 50, "the palette's atomic starts at the default as well");
    }

    #[test]
    fn hyperglass_values_round_trip() {
        let s = Settings { hg_frost: 0, hg_tint: 100, hg_refraction: 13, hg_saturation: 77, hg_surface: 5, ..Default::default() };
        let text = toml::to_string_pretty(&s).unwrap();
        let back = Settings::parse_lenient(&text).unwrap();
        assert_eq!((back.hg_frost, back.hg_tint, back.hg_refraction, back.hg_saturation, back.hg_surface), (0, 100, 13, 77, 5));
        // an old file has none of them: every one is the default
        let old = Settings::parse_lenient("theme = \"dark\"
").unwrap();
        assert_eq!(super::HG_DEFAULT, [old.hg_frost, old.hg_tint, old.hg_refraction, old.hg_saturation, old.hg_surface]);
    }

    #[test]
    fn a_bad_hyperglass_value_costs_only_that_field() {
        // a negative number, a word, a float and a number too big for the field: each falls back alone, the neighbours and the other
        // settings survive
        let s = Settings::parse_lenient(
            "hg_frost = -3
hg_tint = \"cok\"
hg_refraction = 12.5
hg_saturation = 9999
hg_surface = 80
show_hidden = true
",
        )
        .unwrap();
        assert_eq!(s.hg_frost, super::HG_DEFAULT[0]);
        assert_eq!(s.hg_tint, super::HG_DEFAULT[1]);
        assert_eq!(s.hg_refraction, super::HG_DEFAULT[2]);
        assert_eq!(s.hg_saturation, super::HG_DEFAULT[3]);
        assert_eq!(s.hg_surface, 80, "the good value next to the bad ones is kept");
        assert!(s.show_hidden);
    }

    #[test]
    fn a_hyperglass_value_above_100_is_cut_when_used() {
        let s = Settings::parse_lenient("hg_frost = 200
hg_tint = 101
").unwrap();
        assert_eq!((s.hg_frost, s.hg_tint), (200, 101), "the file's number is kept as it is");
        let look = s.hyperglass_look();
        assert_eq!((look.frost, look.tint), (100.0, 100.0));
    }

    #[test]
    fn resetting_hyperglass_leaves_the_rest_alone() {
        let mut s = Settings { hg_frost: 1, hg_tint: 2, hg_refraction: 3, hg_saturation: 4, hg_surface: 5, show_hidden: true, ..Default::default() };
        s.reset_hyperglass();
        assert_eq!(super::HG_DEFAULT, [s.hg_frost, s.hg_tint, s.hg_refraction, s.hg_saturation, s.hg_surface]);
        assert!(s.show_hidden);
    }

    #[test]
    fn unknown_backdrop_value_costs_only_that_field() {
        // what a version without Glass meets after the user picked it and went back: the value
        // is dropped (Acrylic), every other setting of the file survives
        use super::BackdropPref;
        let s = Settings::parse_lenient("backdrop = \"cam\"
show_hidden = true
theme = \"dark\"
").unwrap();
        assert_eq!(s.backdrop, BackdropPref::Acrylic);
        assert!(s.show_hidden);
        assert_eq!(s.theme, super::ThemePref::Dark);
    }
}

/// Starts or stops the name index when the setting changes. The first start waits a few seconds
/// so it never competes with opening the window.
#[cfg(test)]
mod dock_tests {
    use super::Settings;

    #[test]
    fn the_dock_is_off_keeps_windows_out_from_under_it_and_has_no_city() {
        let s = Settings::default();
        assert!(!s.dock_enabled, "experimental: off until asked for");
        assert!(s.dock_reserve);
        assert!(s.dock_weather_city.is_empty(), "no city, so no weather request");
        // a settings file from before the dock has none of the keys: the same defaults
        let old = Settings::parse_lenient("theme = \"dark\"\n").unwrap();
        assert!(!old.dock_enabled && old.dock_reserve && old.dock_weather_city.is_empty());
    }

    #[test]
    fn the_dock_opens_our_own_control_centre_unless_told_not_to() {
        assert!(Settings::default().dock_own_control_centre);
        assert!(Settings::parse_lenient("theme = \"dark\"
").unwrap().dock_own_control_centre, "a file from before it: on");
        let off = Settings { dock_own_control_centre: false, ..Default::default() };
        let back = Settings::parse_lenient(&toml::to_string_pretty(&off).unwrap()).unwrap();
        assert!(!back.dock_own_control_centre);
        assert!(Settings::parse_lenient("dock_own_control_centre = 3
").unwrap().dock_own_control_centre, "a wrong value falls back to the default");
    }

    #[test]
    fn the_dock_opens_our_own_calendar_and_notification_panels_unless_told_not_to() {
        let d = Settings::default();
        assert!(d.dock_own_calendar && d.dock_own_notifications);
        // a settings file from before them has neither key: both on
        let old = Settings::parse_lenient("theme = \"dark\"
").unwrap();
        assert!(old.dock_own_calendar && old.dock_own_notifications, "a file from before them: on");
        let off = Settings { dock_own_calendar: false, dock_own_notifications: false, ..Default::default() };
        let back = Settings::parse_lenient(&toml::to_string_pretty(&off).unwrap()).unwrap();
        assert!(!back.dock_own_calendar && !back.dock_own_notifications, "off survives a save and a load");
        let wrong = Settings::parse_lenient("dock_own_calendar = \"nein\"
dock_own_notifications = 3
").unwrap();
        assert!(wrong.dock_own_calendar && wrong.dock_own_notifications, "wrong values fall back to the default");
    }

    /// The weather from the PC's position is a mode nobody gets without asking: off by default, off for a file from before it, and a
    /// wrong value costs nothing.
    #[test]
    fn the_weather_from_the_position_is_off_unless_asked_for() {
        assert!(!Settings::default().dock_weather_location);
        assert!(!Settings::parse_lenient("theme = \"dark\"\n").unwrap().dock_weather_location, "a file from before it: off");
        let on = Settings { dock_weather_location: true, ..Default::default() };
        let text = toml::to_string_pretty(&on).unwrap();
        assert!(Settings::parse_lenient(&text).unwrap().dock_weather_location);
        assert!(!Settings::parse_lenient("dock_weather_location = \"yes\"\n").unwrap().dock_weather_location, "a wrong value falls back to off");
        // and no coordinates are ever part of the settings file
        assert!(!text.to_lowercase().contains("latitude") && !text.to_lowercase().contains("longitude"));
    }

    #[test]
    fn the_dock_opens_our_own_start_unless_told_not_to() {
        assert!(Settings::default().dock_own_start);
        assert!(Settings::parse_lenient("theme = \"dark\"\n").unwrap().dock_own_start, "a file from before it: on");
        let off = Settings { dock_own_start: false, ..Default::default() };
        let back = Settings::parse_lenient(&toml::to_string_pretty(&off).unwrap()).unwrap();
        assert!(!back.dock_own_start);
        assert!(Settings::parse_lenient("dock_own_start = \"nein\"\n").unwrap().dock_own_start, "a wrong value falls back to the default");
    }

    #[test]
    fn the_dock_settings_round_trip() {
        let s = Settings { dock_enabled: true, dock_reserve: false, dock_weather_city: "Erzincan".into(), ..Default::default() };
        let text = toml::to_string_pretty(&s).unwrap();
        let back = Settings::parse_lenient(&text).unwrap();
        assert!(back.dock_enabled);
        assert!(!back.dock_reserve);
        assert_eq!(back.dock_weather_city, "Erzincan");
    }

    #[test]
    fn ignores_removed_file_type_rules() {
        let old = "accent_color = '#F7630C'\n[[open_rules]]\nexts = ['pdf']\nprograms = ['/Applications/Reader.app']";
        let settings = Settings::parse_lenient(old).unwrap();
        assert_eq!(settings.accent_color, "#F7630C");
        assert!(!toml::to_string_pretty(&settings).unwrap().contains("open_rules"));
    }

    #[test]
    fn the_magnification_is_full_by_default_and_round_trips() {
        use super::DockMagnify;
        use rf_mac::dock::magnify::Strength;
        assert_eq!(Settings::default().dock_magnify, DockMagnify::Full);
        // the accent: Windows' own until the user writes a colour, and a text that is no colour is none
        assert!(Settings::default().accent_color.is_empty());
        assert_eq!(Settings::parse_lenient("accent_color = '#F7630C'\n").unwrap().accent_color, "#F7630C");
        assert_eq!(rf_mac::accent::parse_hex(&Settings::parse_lenient("accent_color = 'turuncu'\n").unwrap().accent_color), None);
        // the wheel over an icon: on, also for a file from before, and it can be switched off
        assert!(Settings::default().dock_scroll_volume);
        assert!(Settings::parse_lenient("theme = \"dark\"\n").unwrap().dock_scroll_volume);
        assert!(!Settings::parse_lenient("dock_scroll_volume = false\n").unwrap().dock_scroll_volume);
        assert_eq!(Settings::parse_lenient("theme = \"dark\"\n").unwrap().dock_magnify, DockMagnify::Full, "a file from before has none: the default");
        for (m, s, name) in [(DockMagnify::Off, Strength::Off, "off"), (DockMagnify::Subtle, Strength::Subtle, "subtle"), (DockMagnify::Full, Strength::Full, "full")] {
            assert_eq!(m.strength(), s);
            let text = toml::to_string_pretty(&Settings { dock_magnify: m, ..Default::default() }).unwrap();
            assert!(text.contains(&format!("dock_magnify = \"{name}\"")), "{text}");
            assert_eq!(Settings::parse_lenient(&text).unwrap().dock_magnify, m);
        }
        // a value this version does not know falls back to the default, the rest of the file is kept
        let s = Settings::parse_lenient("dock_magnify = \"huge\"\nshow_hidden = true\n").unwrap();
        assert_eq!(s.dock_magnify, DockMagnify::Full);
        assert!(s.show_hidden);
    }

    #[test]
    fn a_wrong_dock_value_falls_back_without_costing_the_other_settings() {
        let s = Settings::parse_lenient("dock_enabled = \"evet\"\ndock_reserve = false\nshow_hidden = true\n").unwrap();
        assert!(!s.dock_enabled);
        assert!(!s.dock_reserve);
        assert!(s.show_hidden);
    }
}

#[cfg(test)]
mod independent_access_tests {
    #[test]
    fn migration_copies_once_and_lists_remain_independent() {
        let path = std::path::PathBuf::from("/example");
        let mut s = super::Settings::default();
        s.pinned = Some(vec![path.clone()]);
        s.apps_pinned = true;
        s.home_pinned = true;
        s.pinned_labels.insert(path.clone(), "Example".into());
        s.migrate();
        assert_eq!(s.quick_access, Some(vec![path.clone()]));
        assert_eq!(s.quick_access_labels.get(&path).map(String::as_str), Some("Example"));
        s.quick_access.as_mut().unwrap().clear();
        s.quick_access_labels.clear();
        s.migrate();
        assert!(s.quick_access.as_ref().unwrap().is_empty());
        assert_eq!(s.pinned, Some(vec![path.clone()]));
        assert!(s.pinned_labels.contains_key(&path));
    }

    #[test]
    fn legacy_column_pixel_widths_migrate_to_ratios_and_do_not_re_serialize_pixels() {
        let old = "[columns]\nwidths = [270, 150, 150, 100]\nrecent_widths = [380, 180]\nproperties = [\"System.Media.Duration:180\"]\n";
        let s = super::Settings::parse_migrated(old).unwrap();
        let def = super::ColumnPrefs::default();
        assert_eq!(s.columns.width_ratios[0], 0.3, "dragged modified width 270px migrates to 0.30 ratio");
        assert_eq!(s.columns.width_ratios[1], def.width_ratios[1], "untouched stock pixel keeps default ratio");
        assert_eq!(s.columns.width_ratios[2], def.width_ratios[2]);
        assert_eq!(s.columns.width_ratios[3], def.width_ratios[3]);
        assert_eq!(s.columns.recent_ratios[0], 0.4, "dragged recent name width 380px migrates to 0.40 ratio");
        assert_eq!(s.columns.recent_ratios[1], def.recent_ratios[1]);
        assert_eq!(s.columns.properties, vec!["System.Media.Duration:0.2"]);
        let serialized = toml::to_string_pretty(&s).unwrap();
        assert!(serialized.contains("width_ratios"), "writes relative ratios");
        assert!(!serialized.contains("\nwidths ="), "does not write legacy pixel widths");
        assert!(!serialized.contains("recent_widths"), "does not write legacy recent pixel widths");
    }
}
