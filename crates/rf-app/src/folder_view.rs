//! One tab's content: a location, its listing, selection, and the details view.
//!
//! Listing runs on a dedicated thread and streams batches back; the UI thread only
//! merges batches and paints. Navigating away cancels the in-flight listing.

use crate::t;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use futures::StreamExt;
use futures::channel::mpsc;
use gpui_kit::assets::IconName as L;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_core::entry::Filter;

/// Attribute bits for a directory entry (`MetadataExt` on Windows; the dot rule and the
/// directory bit on macOS).
fn meta_attrs(m: &std::fs::Metadata, name: &str) -> u32 {
    let mut a = 0u32;
    if m.is_dir() {
        a |= rf_core::entry::attrs::DIRECTORY;
    }
    if name.starts_with('.') {
        a |= rf_core::entry::attrs::HIDDEN;
    }
    a
}

fn meta_size(m: &std::fs::Metadata) -> u64 {
    m.len()
}

fn meta_modified_ms(m: &std::fs::Metadata) -> i64 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn meta_created_ms(m: &std::fs::Metadata) -> i64 {
    m.created().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

use rf_core::{Entry, History, Location, SortDir, SortKey, SortSpec, format};

use crate::actions::*;
use crate::icons::{self, Category};
use crate::image_cache::ImageCache;
use crate::places::{self, Places};
use crate::theme::{self, Palette};

/// Details columns that are as wide as what they show.
mod auto_cols;
mod selection;
mod background;
mod sizes;
/// Sorting by tag, by path and by sync state.
pub(crate) mod sort_ext;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Details,
    Grid,
    /// Finder-style Miller columns.
    Columns,
}

/// Look of the grid view (Files: Grid, Cards, List).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GridStyle {
    #[default]
    Tiles,
    /// Wide tiles with type and size next to the picture.
    Cards,
    /// Small icon + name, many per row.
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    None,
    Type,
    Modified,
    Size,
    Name,
    Created,
    /// The modified date by calendar year / month / day (newest first).
    Year,
    Month,
    Day,
    /// The item's first tag (needs the tag store: computed on the UI thread only).
    Tag,
    /// The folder the item is in (search results).
    Folder,
}

impl GroupBy {
    /// Stored in folder layouts and (by name) in the settings.
    pub const ALL: [(GroupBy, &'static str); 11] = [
        (GroupBy::None, "none"),
        (GroupBy::Name, "name"),
        (GroupBy::Type, "type"),
        (GroupBy::Modified, "modified"),
        (GroupBy::Size, "size"),
        (GroupBy::Created, "created"),
        (GroupBy::Year, "year"),
        (GroupBy::Month, "month"),
        (GroupBy::Day, "day"),
        (GroupBy::Tag, "tag"),
        (GroupBy::Folder, "folder"),
    ];

    pub fn index(self) -> u8 {
        Self::ALL.iter().position(|(g, _)| *g == self).unwrap_or(0) as u8
    }

    pub fn from_index(i: u8) -> GroupBy {
        Self::ALL.get(i as usize).map_or(GroupBy::None, |(g, _)| *g)
    }

    /// Keys that need more than the entry itself (see [`view_from_sorted`]'s `extra`).
    fn needs_extra(self) -> bool {
        matches!(self, GroupBy::Tag | GroupBy::Folder)
    }
}

const MONTHS: [&str; 12] = ["Ocak", "Şubat", "Mart", "Nisan", "Mayıs", "Haziran", "Temmuz", "Ağustos", "Eylül", "Ekim", "Kasım", "Aralık"];

/// "Today / yesterday / this week ..." of a time.
fn relative_day(ms: i64, now: chrono::DateTime<chrono::Local>) -> (u32, String) {
    use chrono::{Datelike, TimeZone};
    let Some(t) = chrono::Local.timestamp_millis_opt(ms).single().filter(|_| ms > 0) else {
        return (6, "Bilinmiyor".into());
    };
    let days = (now.date_naive() - t.date_naive()).num_days();
    match days {
        d if d <= 0 => (0, "Bugün".into()),
        1 => (1, "Dün".into()),
        d if d < 7 && t.iso_week() == now.iso_week() => (2, "Bu hafta".into()),
        _ if t.year() == now.year() && t.month() == now.month() => (3, "Bu ay".into()),
        _ if t.year() == now.year() => (4, "Bu yıl".into()),
        _ => (5, "Daha eski".into()),
    }
}

/// The calendar year, month or day of a time; the order puts the newest first.
fn calendar_key(g: GroupBy, ms: i64) -> (u32, String) {
    use chrono::{Datelike, TimeZone};
    let Some(t) = chrono::Local.timestamp_millis_opt(ms).single().filter(|_| ms > 0) else {
        return (u32::MAX, "Bilinmiyor".into());
    };
    let (y, m, d) = (t.year().clamp(0, 9999) as u32, t.month(), t.day());
    match g {
        GroupBy::Year => (10_000 - y, y.to_string()),
        GroupBy::Month => ((10_000 - y) * 12 + (12 - m), format!("{} {y}", crate::i18n::t(MONTHS[(m as usize - 1).min(11)]))),
        _ => ((10_000 - y) * 372 + (12 - m) * 31 + (31 - d), format::datetime_full(ms).split(' ').next().unwrap_or_default().to_string()),
    }
}

/// A line of the details list when grouping is on.
#[derive(Clone)]
enum Row {
    Header(SharedString, usize),
    Item(usize),
}

fn group_key(g: GroupBy, e: &Entry, now: chrono::DateTime<chrono::Local>) -> (u32, String) {
    match g {
        GroupBy::None | GroupBy::Tag | GroupBy::Folder => (0, String::new()),
        GroupBy::Created => relative_day(e.created_ms, now),
        GroupBy::Year | GroupBy::Month | GroupBy::Day => calendar_key(g, e.modified_ms),
        GroupBy::Type => {
            // string-table keys, translated where the header is drawn (`i18n::td`): the list
            // is built off the UI thread, before the language of this frame is known.
            if e.is_app_bundle() {
                (0, "Uygulamalar".into())
            } else if e.is_package() {
                (0, "Paketler".into())
            } else if e.is_dir() {
                (0, "Klasörler".into())
            } else {
                (1, icons::type_label(e))
            }
        }
        GroupBy::Modified => relative_day(e.modified_ms, now),
        GroupBy::Size => {
            if e.is_dir() && !e.is_package() {
                return (0, "Klasörler".into());
            }
            match e.size {
                0 => (1, "Boş".into()),
                s if s < 16 * 1024 => (2, "Çok küçük (< 16 KB)".into()),
                s if s < 1024 * 1024 => (3, "Küçük (< 1 MB)".into()),
                s if s < 128 * 1024 * 1024 => (4, "Orta (< 128 MB)".into()),
                s if s < 1024 * 1024 * 1024 => (5, "Büyük (< 1 GB)".into()),
                _ => (6, "Çok büyük (≥ 1 GB)".into()),
            }
        }
        GroupBy::Name => {
            let c = e.name.chars().next().unwrap_or('#');
            if c.is_alphabetic() {
                let up: String = if c == 'i' { "İ".into() } else { c.to_uppercase().collect() };
                (1, up)
            } else {
                (0, "#".into())
            }
        }
    }
}

struct Marquee {
    start: Point<Pixels>,
    cur: Point<Pixels>,
    base: HashSet<u32>,
}

pub enum FolderEvent {
    EditText(PathBuf),
    OpenInNewTab(Location),
    BulkRename(Vec<PathBuf>),
    AddToShelf(Vec<PathBuf>),
    /// Dual pane: copy/move the items into the other pane's folder.
    ToOtherPane(rf_mac::fileops::Transfer, Vec<PathBuf>),
    /// Dual pane: show a folder in the other pane.
    OpenInOtherPane(Location),
    OpenInNewWindow(Location),
    /// Space / Esc: open or close Quick Look for the focused item.
    QuickLook,
    /// Browsing into a protected archive: (archive, the given password was wrong).
    NeedPassword(PathBuf, bool),
}

/// Details columns shown right now (see `FolderView::visible_cols`).
#[derive(Clone, Copy)]
struct Cols {
    modified: bool,
    created: bool,
    kind: bool,
    size: bool,
    tags: bool,
    git: bool,
    sync: bool,
    /// commit message, author, date, hash
    commit: [bool; 4],
}

/// Drag payload of a details-header column edge.
#[derive(Clone)]
struct ColumnResize;
#[derive(Clone, Copy)]
struct RecentColumnResize(usize, Pixels, f32);
struct ColumnGhost;
impl Render for ColumnGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Quick Look is showing (Esc closes it instead of clearing the selection).
pub static QUICK_LOOK_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Filter + sort + grouping result, computable on any thread.
struct View {
    visible: Vec<u32>,
    /// Every entry in sort order (filter applied after): a filter change reuses it, no sort.
    sorted: Arc<Vec<u32>>,
    rows: Vec<Row>,
    row_of_vi: Vec<usize>,
    /// What it was computed with (discarded if the user changed any of these meanwhile).
    spec: (Filter, SortSpec, GroupBy),
    len: usize,
}

fn compute_view(entries: &[Entry], filter: &Filter, sort: SortSpec, group: GroupBy, extra: Extra) -> View {
    compute_view_ranked(entries, filter, sort, group, extra, None, None)
}

/// [`compute_view`] for the sort keys that sort by a rank made beforehand (tag, path: see
/// `sort_ext`). Without the ranks the view is sorted by name and says so in its `spec` (it is
/// then not taken for the view of the wanted sort).
fn compute_view_ranked(entries: &[Entry], filter: &Filter, sort: SortSpec, group: GroupBy, extra: Extra, ranks: Option<&[u32]>, split: Option<usize>) -> View {
    let mut all: Vec<u32> = (0..entries.len() as u32).collect();
    let sort = if sort.key.needs_ranks() && ranks.is_none() { SortSpec { key: SortKey::Name, ..sort } } else { sort };
    match ranks {
        Some(r) => sort.sort_indices_ranked(entries, r, &mut all),
        None => sort.sort_indices(entries, &mut all),
    }
    view_from_sorted(entries, Arc::new(all), filter, sort, group, extra, split)
}

/// The group of an entry (by its index) for the keys the entry alone can't give: its tag, its
/// folder. Without it such a grouping puts everything in one nameless group.
type Extra<'a> = Option<&'a dyn Fn(u32) -> (u32, String)>;

/// [`compute_view`] from entries already in sort order: filtering only (typing in the filter
/// box of a 100,000-file folder costs a pass over the names, not a sort per keystroke).
fn view_from_sorted(entries: &[Entry], sorted: Arc<Vec<u32>>, filter: &Filter, sort: SortSpec, group: GroupBy, extra: Extra, split: Option<usize>) -> View {
    let mut v: Vec<u32> = sorted.iter().copied().filter(|&i| filter.accepts(&entries[i as usize])).collect();
    let mut rows = Vec::new();
    let mut row_of_vi = Vec::new();
    if let Some(start) = split {
        v.sort_by_key(|&i| i as usize >= start);
        let names = v.partition_point(|&i| (i as usize) < start);
        for (title, range) in [("按文件名匹配", 0..names), ("按文件内容匹配", names..v.len())] {
            if range.is_empty() { continue; }
            rows.push(Row::Header(title.into(), range.len()));
            for vi in range {
                row_of_vi.push(rows.len());
                rows.push(Row::Item(vi));
            }
        }
    } else if group != GroupBy::None {
        let now = chrono::Local::now();
        let keys: std::collections::HashMap<u32, (u32, String)> = v
            .iter()
            .map(|&i| match extra {
                Some(f) if group.needs_extra() => (i, f(i)),
                _ => (i, group_key(group, &entries[i as usize], now)),
            })
            .collect();
        // stable: keeps the sort order inside each group
        v.sort_by(|a, b| keys[a].cmp(&keys[b]));
        let mut current: Option<&(u32, String)> = None;
        let mut header_ix = 0;
        row_of_vi = Vec::with_capacity(v.len());
        for (vi, i) in v.iter().enumerate() {
            let k = &keys[i];
            if current != Some(k) {
                current = Some(k);
                header_ix = rows.len();
                rows.push(Row::Header(k.1.clone().into(), 0));
            }
            if let Row::Header(_, n) = &mut rows[header_ix] {
                *n += 1;
            }
            row_of_vi.push(rows.len());
            rows.push(Row::Item(vi));
        }
    }
    View { visible: v, sorted, rows, row_of_vi, spec: (filter.clone(), sort, group), len: entries.len() }
}

enum Msg {
    SearchSource(bool),
    Redirect(PathBuf),
    Batch(Vec<Entry>),
    /// Final sorted view computed on the listing thread (keeps big sorts off the UI thread).
    View(View),
    Listed(Vec<Entry>, Option<View>, Result<usize, String>),
    /// Search hits: entries plus their parent folders.
    Hits(Vec<Entry>, Vec<Arc<std::path::Path>>),
    Done(Result<usize, String>),
}

/// A folder's size in the Size column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DirSize {
    /// Being measured: bytes counted so far.
    Partial(u64),
    Done(rf_mac::foldersize::FolderSize),
}

impl From<rf_mac::foldersize::SizeState> for DirSize {
    fn from(s: rf_mac::foldersize::SizeState) -> Self {
        match s {
            rf_mac::foldersize::SizeState::Partial(b) => DirSize::Partial(b),
            // a size remembered from the last run stands in until the new measurement ends; the
            // fresh value then replaces it without any marking
            rf_mac::foldersize::SizeState::Provisional(s) | rf_mac::foldersize::SizeState::Done(s) => DirSize::Done(s),
        }
    }
}

impl DirSize {
    /// "…" until something is counted, then the running total with "…", then the size.
    pub(crate) fn text(self, on_disk: bool) -> String {
        match self {
            DirSize::Partial(0) => "…".into(),
            DirSize::Partial(b) => format!("{}…", format::size(b)),
            DirSize::Done(s) => format::size(Self::bytes(s, on_disk)),
        }
    }

    /// The size to show and sort by; without a known cluster size the logical size stands in.
    fn bytes(s: rf_mac::foldersize::FolderSize, on_disk: bool) -> u64 {
        if on_disk { s.allocated.unwrap_or(s.bytes) } else { s.bytes }
    }
}

pub struct FolderView {
    pub history: History,
    /// Set by the workspace while this view is one of two panes.
    pub(crate) dual: bool,
    /// Set by the workspace: this is the pane that owns the settings page's glass lens (the focused pane, when it shows Settings). The
    /// other pane of a split tab that shows Settings too keeps the flat selection fill, so two panes never fight over one lens slot.
    pub(crate) lens_owner: bool,
    places: Entity<Places>,
    pub(crate) images: Entity<ImageCache>,
    pub view_mode: ViewMode,
    grid_cols: usize,
    grid_cell_width: Pixels,
    /// Index into GRID_SIZES.
    grid_size: u8,
    /// Index into ROW_SIZES (Details row height), the "Size" slider in Details.
    row_size: u8,
    /// Column resize in progress: (column, mouse x at start, width at start), live relative ratios.
    col_drag: Option<(usize, f32, f32)>,
    location_ratio: Option<f32>,
    col_live: Option<[f64; 11]>,
    /// The columns dragged since the last save, one bit each: only these get a stored width (the others stay automatic).
    col_dragged: u16,
    col_save_gen: u64,
    /// What the automatic columns measure in this listing, and what that measurement was made for (`auto_cols.rs`).
    auto_cols: auto_cols::AutoCols,
    auto_key: Option<auto_cols::Key>,
    pub(crate) grid_style: GridStyle,
    content_width: Pixels,
    pub(crate) entries: Arc<Vec<Entry>>,
    computing_view: bool,
    view_pending: bool,
    content_start: Option<usize>,
    /// Real parent of each search, tag, or Recent entry.
    parents: Vec<Arc<std::path::Path>>,
    visible: Vec<u32>,
    /// The entries in sort order, for the sort and the entries generation it was made with.
    sorted_cache: Option<(SortSpec, u64, Arc<Vec<u32>>)>,
    /// Changes whenever `entries` do (cache key of `sorted_cache`).
    entries_gen: u64,
    /// Whether any entry is a cloud file, for the entries generation it was worked out for (the
    /// Sync column; asked several times per frame).
    cloud_cache: std::cell::Cell<Option<(u64, bool)>>,
    pub sort: SortSpec,
    pub group: GroupBy,
    /// Labels of the groups folded away (their header stays; a click on it toggles).
    collapsed: HashSet<String>,
    /// Tagged paths → (order, name) of their first tag, as of the last grouping by tag.
    tag_snap: Arc<std::collections::HashMap<PathBuf, (u32, String)>>,
    /// Details rows (headers + items) when grouping; empty = identity with `visible`.
    rows: Vec<Row>,
    /// visible index → row index (grouping only).
    row_of_vi: Vec<usize>,
    pub filter: Filter,
    pub(crate) selected: selection::Selection,
    /// Ranks for a sort by tag or path (see `sort_ext`); empty and idle for every other key.
    sortx: sort_ext::SortxState,
    cursor: Option<usize>,
    anchor: Option<usize>,
    /// The localized name of the current folder, read from the disk by a worker (`warm_labels`).
    /// Painting looks here only: on macOS the lookup itself stats the known folders, which can
    /// wait on a cloud or network home, and it must never run per frame.
    title_cache: Option<(PathBuf, Option<Arc<str>>)>,
    pub loading: bool,
    pub error: Option<String>,
    pub load_ms: Option<u128>,
    cancel: Arc<AtomicBool>,
    generation: u64,
    /// Bumped on every navigation; a late watcher for an old folder is discarded.
    watch_gen: u64,
    load_started: Instant,
    _load_task: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    pub focus: FocusHandle,
    /// Re-select this name after the next load (e.g. after going up a level).
    reselect: Option<String>,
    /// A rename that is under way: the item's name on disk until now, and the name it is getting. Its row shows the NEW name from
    /// the moment the rename box closes, while the asynchronous rename and watcher catch up.
    /// Taken away when the listing no longer holds the old name
    /// (the rename landed) or the rename did not happen.
    renamed: Option<(Arc<str>, Arc<str>)>,
    /// Start inline rename on `reselect` once it appears (new folder flow).
    rename_after_load: bool,
    /// Items that just arrived (a paste): selected as they show up in the list, until all are
    /// there or the deadline passes (the watcher can lag behind the copy).
    reselect_many: Option<(Vec<String>, Instant)>,
    /// Begin inline rename on the next render (needs a Window).
    pending_rename: bool,
    recent_scroll: ScrollHandle,
    reveal_recent: Option<usize>,
    recent_resize: Option<RecentColumnResize>,
    recent_ratios: [Option<f64>; 2],
    recent_save_gen: [u64; 2],
    /// Ctrl and the wheel turned so far toward the next size step (a touchpad turns in small pixel steps).
    zoom_acc: f32,
    /// The mouse went down on an item's name (set by the name label, read by the row).
    name_hit: bool,
    /// Explorer's "click the name of the selected item again": (entry, serial) armed until the
    /// double-click time passes without a second click or a drag.
    slow_click: Option<(u32, u64)>,
    slow_click_serial: u64,
    /// What the first click of a possible double click was made on (`completes_double`).
    first_click: Option<FirstClick>,
    /// Counts the listings shown (every `load`): a click belongs to the listing it was made in.
    load_serial: u64,
    /// Entries of an in-flight background refresh (swapped in atomically when complete).
    soft_pending: Option<Vec<Entry>>,
    /// When Space opened Quick Look (a long press closes it again on release).
    space_hold: Option<Instant>,
    /// When the current soft reload (watcher) started (for the live trace).
    soft_started: Instant,
    _watch: Option<rf_mac::watch::DirWatch>,
    _watch_task: Option<Task<()>>,
    pub renaming: Option<(u32, Entity<gpui_kit::component::input::InputState>)>,
    recycle: Option<Entity<crate::recycle_view::RecycleView>>,
    /// The disk usage page of this tab (kept while the tab stays on that folder).
    disk_usage: Option<Entity<crate::disk_usage::DiskUsageView>>,
    /// Git status of the repository containing this folder (if any).
    pub git: Option<Arc<rf_mac::git::GitStatus>>,
    /// Last commit per child of the current folder (commit columns), keyed by name.
    git_commits: Option<Arc<std::collections::HashMap<String, rf_mac::git::Commit>>>,
    /// Columns view: listings of ancestor / next folders (sorted, filtered).
    column_cache: std::collections::HashMap<PathBuf, Arc<Vec<Entry>>>,
    column_pending: HashSet<PathBuf>,
    /// Folder sizes for the Size column: clicked ("Boyutu hesapla") or all visible ones
    /// (Settings → "Calculate folder sizes").
    folder_sizes: std::collections::HashMap<PathBuf, DirSize>,
    /// Settings → Layout → "Adaptive": decide details/grid once this folder's listing is in.
    adaptive_pending: bool,
    initial_load_pending: bool,
    /// Requested this frame; started together as one batch.
    size_queue: Vec<PathBuf>,
    size_indices: std::collections::HashMap<PathBuf, u32>,
    size_on_disk: Option<bool>,
    size_batches: Vec<(Arc<rf_mac::foldersize::SizeBatch>, Vec<PathBuf>)>,
    size_polling: bool,
    size_prefetch: Option<Task<()>>,
    col_scroll: ScrollHandle,
    col_key: Option<(PathBuf, Option<PathBuf>)>,
    /// Per-ancestor-column scroll handles, and which (dir, highlighted child) we already scrolled to.
    col_scrolls: std::collections::HashMap<PathBuf, UniformListScrollHandle>,
    col_scrolled: HashSet<(PathBuf, String)>,
    _git_task: Option<Task<()>>,
    /// When git status was last asked for, and a later ask waiting (changes coming in fast).
    git_last: Option<Instant>,
    git_soon: Option<Task<()>>,
    /// Re-renders once a load has been running for a while (shows the "loading" placeholder).
    _slow_task: Option<Task<()>>,
    /// Where a left-button press started on a row (for drag-out detection).
    drag_origin: Option<Point<Pixels>>,
    /// Rubber-band selection in list-content coordinates.
    marquee: Option<Marquee>,
    /// Type-to-select buffer and when it was last extended.
    typeahead: (String, Instant),
    /// Motion: changes whenever the content should fade in — a new navigation's first shown entries, or a real
    /// view/grid-style change. Never bumped by file-system patches, soft reloads, search streaming, sorting, filtering or refresh.
    content_epoch: u64,
    /// Motion: the generation whose first shown entries (or empty/error result) still have to bump `content_epoch` — once.
    content_pending: Option<u64>,
    /// Motion: the first listing of a tab is drawn at once (no fade); only what comes after it fades in.
    content_armed: bool,
    /// Motion (T7): the sort arrow that is turning right now — (turn serial, the direction it turns to, when it was asked to).
    /// Only a flip of the same column turns; picking another column just shows the new arrow.
    sort_anim: Option<(u64, SortDir, Instant)>,
    sort_gen: u64,
    /// Motion (T7): the group header whose chevron is turning right now — (group label, turn serial, folded or not, when).
    group_anim: Option<(String, u64, bool, Instant)>,
    group_gen: u64,
    /// Motion (T13): the entry whose checkbox was just ticked by hand, and when — the check mark fades in only for that
    /// entry and only for 300 ms after the tick. Everything else (rows selected by click, keys, select-all, a re-render,
    /// scrolling the row back into view) draws the mark in its final state at once.
    checked_at: Option<(usize, Instant)>,
    check_gen: u64,
    /// Motion (T15): newly pasted or created items that briefly glow with an accent highlight.
    arrived_flash: Option<(HashSet<String>, u64, Instant)>,
    arrived_flash_gen: u64,
    _rename_sub: Option<Subscription>,
}

impl Drop for FolderView {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        for (b, _) in &self.size_batches {
            b.cancel();
        }
    }
}

impl EventEmitter<FolderEvent> for FolderView {}

impl Focusable for FolderView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FolderView {
    pub fn new(location: Location, places: Entity<Places>, images: Entity<ImageCache>, defer_load: bool, cx: &mut Context<Self>) -> Self {
        cx.observe(&places, |_, _, cx| cx.notify()).detach();
        cx.observe(&images, |_, _, cx| cx.notify()).detach();
        // a tag given or taken: the groups by tag follow
        cx.observe_global::<crate::tags::Tags>(|this, cx| {
            // (a sort by tag makes its ranks again; any other key: one comparison)
            this.sortx_tags_changed(cx);
            if this.group == GroupBy::Tag {
                this.refresh_tag_snap(cx);
                this.rebuild_visible();
                cx.notify();
            }
        })
        .detach();
        cx.observe_global::<crate::settings::Settings>(|this, cx| {
            let s = cx.global::<crate::settings::Settings>();
            let (hidden, system, dot) = (s.show_hidden, s.show_system_files, !s.show_dot_files);
            if (this.filter.show_hidden, this.filter.show_system, this.filter.dot_hidden) != (hidden, system, dot) {
                this.filter.show_hidden = hidden;
                this.filter.show_system = system;
                this.filter.dot_hidden = dot;
                // (the side columns were listed with the old rules)
                this.column_cache.clear();
                this.rebuild_visible();
            }
            if !s.calculate_folder_sizes { this.size_prefetch = None; }
            // folders show (and sort by) size on disk or the sum of their files, as set
            if this.size_on_disk != Some(s.folder_size_on_disk) {
                this.resort_for_sizes(cx);
            }
            // turning a commit column on loads the commits
            if this.git.is_some() && this.git_commits.is_none() && Self::commit_cols_on(cx) {
                this.refresh_git(cx);
            }
            cx.notify();
        })
        .detach();
        let prefs = cx.global::<crate::settings::Settings>();
        let mut this = Self {
            history: History::new(location),
            dual: false,
            lens_owner: false,
            places,
            images,
            view_mode: match prefs.default_view {
                // Adaptive starts in details and switches once the listing shows a media folder
                crate::settings::DefaultView::Details | crate::settings::DefaultView::Adaptive => ViewMode::Details,
                crate::settings::DefaultView::Grid => ViewMode::Grid,
                crate::settings::DefaultView::Columns => ViewMode::Columns,
            },
            grid_cols: 1,
            grid_cell_width: px(GRID_SIZES[DEFAULT_GRID_SIZE as usize].0),
            grid_size: DEFAULT_GRID_SIZE,
            row_size: DEFAULT_ROW_SIZE,
            col_drag: None,
            location_ratio: None,
            col_live: None,
            col_dragged: 0,
            col_save_gen: 0,
            auto_cols: Default::default(),
            auto_key: None,
            grid_style: GridStyle::Tiles,
            content_width: px(900.),
            entries: Arc::default(),
            computing_view: false,
            view_pending: false,
            sorted_cache: None,
            entries_gen: 0,
            cloud_cache: Default::default(),
            content_start: None,
            parents: Vec::new(),
            visible: Vec::new(),
            sort: SortSpec {
                key: prefs.default_sort,
                dir: if prefs.default_sort_desc { SortDir::Desc } else { SortDir::Asc },
                dirs_first: prefs.folders_first,
                files_first: !prefs.folders_first && prefs.files_first,
            },
            group: GroupBy::None,
            collapsed: HashSet::new(),
            tag_snap: Default::default(),
            rows: Vec::new(),
            row_of_vi: Vec::new(),
            filter: Filter {
                show_hidden: prefs.show_hidden,
                show_system: prefs.show_system_files,
                dot_hidden: !prefs.show_dot_files,
                ..Filter::default()
            },
            selected: Default::default(),
            sortx: Default::default(),
            cursor: None,
            anchor: None,
            title_cache: None,
            loading: false,
            error: None,
            load_ms: None,
            cancel: Arc::new(AtomicBool::new(false)),
            generation: 0,
            watch_gen: 0,
            load_started: Instant::now(),
            _load_task: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            reselect: None,
            renamed: None,
            rename_after_load: false,
            reselect_many: None,
            pending_rename: false,
            recent_scroll: ScrollHandle::new(),
            reveal_recent: None,
            recent_resize: None,
            recent_ratios: [None; 2],
            recent_save_gen: [0; 2],
            zoom_acc: 0.0,
            name_hit: false,
            slow_click: None,
            slow_click_serial: 0,
            first_click: None,
            load_serial: 0,
            soft_pending: None,
            space_hold: None,
            soft_started: Instant::now(),
            _watch: None,
            _watch_task: None,
            renaming: None,
            _rename_sub: None,
            drag_origin: None,
            marquee: None,
            typeahead: (String::new(), Instant::now()),
            recycle: None,
            disk_usage: None,
            git: None,
            git_commits: None,
            column_cache: Default::default(),
            column_pending: HashSet::new(),
            folder_sizes: Default::default(),
            adaptive_pending: false,
            initial_load_pending: defer_load,
            size_queue: Default::default(),
            size_indices: Default::default(),
            size_on_disk: None,
            size_batches: Default::default(),
            size_polling: false,
            size_prefetch: None,
            col_scroll: ScrollHandle::new(),
            col_key: None,
            col_scrolls: Default::default(),
            col_scrolled: HashSet::new(),
            _git_task: None,
            git_last: None,
            git_soon: None,
            _slow_task: None,
            content_epoch: 0,
            content_pending: None,
            content_armed: false,
            sort_anim: None,
            sort_gen: 0,
            group_anim: None,
            group_gen: 0,
            checked_at: None,
            check_gen: 0,
            arrived_flash: None,
            arrived_flash_gen: 0,
        };
        if !defer_load { this.load(cx); }
        this
    }

    pub fn location(&self) -> &Location {
        self.history.current()
    }

    pub fn title(&self, cx: &App) -> String {
        // macOS calls it the Trash; the shared Location title is the Windows name.
        if matches!(self.location(), Location::RecycleBin) {
            return crate::t!("Çöp Sepeti").to_string();
        }
        if let Location::Tag(id) = self.location() {
            if let Some(d) = cx.global::<crate::tags::Tags>().0.def(*id) {
                return format!("{} {}", crate::t!("Etiket:"), crate::i18n::td(&d.name));
            }
        }
        if let Location::Path(p) = self.location() {
            if crate::places::icloud_drive_root() == Some(p.as_path()) {
                return "iCloud 云盘".into();
            }
            // (the cache only: reading the folder's attributes here would hold the window on a place that has to wake up first;
            // `warm_labels` fills the cache from a worker)
            if let Some((cached, Some(l))) = &self.title_cache
                && cached == p
            {
                return l.to_string();
            }
        }
        if let Location::DiskUsage(p) = self.location() {
            return crate::disk_usage::title(p);
        }
        crate::i18n::td(&self.location().title())
    }

    pub fn tab_icon(&self) -> L {
        match self.location() {
            Location::Home => L::House,
            Location::Settings => L::Settings,
            Location::RecycleBin => L::Trash,
            Location::Search { .. } => L::Search,
            Location::Tag(_) => L::Tag,
            Location::DiskUsage(_) => L::ChartPie,
            Location::Path(p) if rf_mac::KnownFolder::Profile.path_unchecked().as_ref() == Some(p) => L::House,
            // the archive itself or a folder inside it (name check only: no disk access here, not even for a `.001` name)
            Location::Path(p) if crate::archive_view::is_browsable_path_by_name(p) => L::FileArchive,
            Location::Path(p) => {
                if p.parent().is_none() {
                    L::HardDrive
                } else {
                    L::Folder
                }
            }
        }
    }

    // ---------- navigation ----------

    pub fn navigate(&mut self, to: Location, cx: &mut Context<Self>) {
        if to == Location::RecycleBin {
            self.recycle = None; // fresh listing each visit
        }
        self.history.navigate(to);
        self.filter.query.clear();
        self.load(cx);
    }

    pub fn back(&mut self, cx: &mut Context<Self>) {
        let from = self.location().clone();
        if self.history.back().is_some() {
            self.select_where_i_came_from(&from, cx);
            self.load(cx);
        }
    }

    /// After going back: the folder one came out of is selected in the folder it is in and scrolled into view, as it is after
    /// going up, and under the same setting ("Select the previous folder when going up"). Issue 40: without it one's place in a
    /// long folder was lost at every Back.
    fn select_where_i_came_from(&mut self, from: &Location, cx: &mut Context<Self>) {
        if cx.global::<crate::settings::Settings>().select_previous_on_up
            && let Some(name) = rf_core::history::came_from(from, self.location())
        {
            self.reselect = Some(name);
        }
    }

    pub fn forward(&mut self, cx: &mut Context<Self>) {
        if self.history.forward().is_some() {
            self.load(cx);
        }
    }

    /// Jumps `n` steps through history (from the back/forward button menus).
    pub fn jump(&mut self, back: bool, n: usize, cx: &mut Context<Self>) {
        let from = self.location().clone();
        let moved = if back { self.history.back_n(n) } else { self.history.forward_n(n) };
        if moved {
            if back {
                self.select_where_i_came_from(&from, cx);
            }
            self.load(cx);
        }
    }

    pub fn up(&mut self, cx: &mut Context<Self>) {
        let cur = self.location().clone();
        if let Some(parent) = cur.parent() {
            // Settings → "Select the previous folder when going up"
            if cx.global::<crate::settings::Settings>().select_previous_on_up {
                self.reselect = cur.path().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
            }
            self.navigate(parent, cx);
        }
    }

    fn ensure_column(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        if self.column_cache.contains_key(&dir) || !self.column_pending.insert(dir.clone()) {
            return;
        }
        if self.column_cache.len() > 16 {
            self.column_cache.clear();
        }
        // the list's own visibility rules: hidden, system and dot files (issue 51: "Hidden files and dotfiles can't be hidden as
        // they can in other layouts"; the side columns only looked at the hidden attribute)
        let shown = Filter {
            show_hidden: self.filter.show_hidden,
            show_system: self.filter.show_system,
            dot_hidden: self.filter.dot_hidden,
            ..Default::default()
        };
        let d2 = dir.clone();
        let work = cx.background_spawn(async move {
            let mut v = Vec::new();
            let _ = rf_mac::list_dir(&d2, 4096, &|| false, &mut |b| v.extend(b));
            v.retain(|e| shown.accepts(e));
            let spec = SortSpec::default();
            v.sort_by(|a, b| spec.compare(a, b));
            v
        });
        cx.spawn(async move |this, cx| {
            let v = work.await;
            let _ = this.update(cx, |t, cx| {
                t.column_pending.remove(&dir);
                t.column_cache.insert(dir, Arc::new(v));
                cx.notify();
            });
        })
        .detach();
    }

    fn render_col_rows(&mut self, range: std::ops::Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = Palette::for_window(window);
        let checkboxes = cx.global::<crate::settings::Settings>().show_checkboxes;
        let mut out = Vec::with_capacity(range.len());
        for vi in range {
            let Some(&ei) = self.visible.get(vi) else { break };
            let e = &self.entries[ei as usize];
            let selected = self.selected.contains(&ei);
            let cat = icons::category(e);
            let (shell_icon, icon_arrived) = self
                .parent_of(ei)
                .map(|dir| self.images.update(cx, |c, cx| c.icon_arrived(dir, e, cx)))
                .unwrap_or((None, None));
            let is_dir = e.is_dir();
            out.push(
                h_flex()
                    .id(("crow", vi))
                    .group("crowgrp")
                    .w_full()
                    .h(px(28.))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .rounded(theme::RADIUS_SM)
                    .text_sm()
                    .relative()
                    .when(selected, |d| d.bg(p.selection))
                    .when(!selected, |d| d.hover(|s| s.bg(p.hover)))
                    .when_some(self.arrived_flash_serial(&e.name), |d, serial| {
                        d.child(new_item_flash(serial, ei, theme::RADIUS_SM, p.accent))
                    })
                    .when(checkboxes, |d| {
                        d.child(
                            div()
                                .id(("cchk", vi))
                                .size(px(16.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(crate::theme::RADIUS_THUMB)
                                .border_1()
                                .when(selected, |d| match self.check_just_ticked(ei as usize) {
                                    // Motion (T13): only a box the user has just ticked fades its mark in; every other
                                    // selected row (and this one after 300 ms or once scrolled back) is drawn at rest.
                                    Some(tick) => d.border_color(p.accent).overflow_hidden().child(
                                        div()
                                            .size_full()
                                            .rounded(crate::theme::RADIUS_BADGE)
                                            .bg(p.accent)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(Icon::new(L::Check).size(px(11.)).text_color(p.accent_text))
                                            .with_animation(("cchk-in", tick as usize), crate::motion::enter(crate::motion::SHORT), |el, t| el.opacity(t)),
                                    ),
                                    None => d
                                        .border_color(p.accent)
                                        .bg(p.accent)
                                        .child(Icon::new(L::Check).size(px(11.)).text_color(p.accent_text)),
                                })
                                .when(!selected, |d| d.border_color(p.text_tertiary).invisible().group_hover("crowgrp", |s| s.visible()))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        let Some(&ei) = this.visible.get(vi) else { return };
                                        if !this.selected.remove(&ei) {
                                            this.selected.insert(ei);
                                            // (ei is the entry index here; the column list stores it as u32)
                                            this.note_checked(ei as usize);
                                        }
                                        this.cursor = Some(vi);
                                        this.anchor = Some(vi);
                                        cx.notify();
                                    }),
                                ),
                        )
                    })
                    .child(link_marked(
                        match &shell_icon {
                            Some(im) => icon_arrived_faded(im.clone(), icon_arrived, cat, p.dark, px(22.), crate::motion::MICRO),
                            None => Icon::new(icons::icon_for(cat)).size(px(22.)).text_color(theme::kind_color(cat, p.dark)).into_any_element(),
                        },
                        px(20.),
                        e.link,
                    ))
                    .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, _| this.name_hit = true)).child(crate::rtl::display_text(&e.name)))
                    .when(is_dir && !e.is_package(), |d| d.child(Icon::new(L::ChevronRight).size(px(12.)).text_color(p.text_tertiary)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| this.on_row_mouse_down(vi, ev, window, cx)),
                    )
                    .map(|d| self.file_drag_source(d, ei, cx))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| this.on_row_right_down(vi, window, cx)),
                    )
                    .into_any_element(),
            );
        }
        out
    }

    fn render_columns(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(cur) = self.current_dir() else { return div().into_any_element() };
        // Up to two ancestor columns, each highlighting the child on the current path.
        let mut ancestors: Vec<(PathBuf, String)> = Vec::new();
        let mut child = cur.clone();
        for _ in 0..2 {
            let Some(parent) = child.parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.to_path_buf()) else { break };
            ancestors.push((parent.clone(), rf_core::history::display_name(&child)));
            child = parent;
        }
        ancestors.reverse();
        let next_dir = self.cursor_entry().filter(|&ei| self.entries[ei as usize].is_dir() && !self.entries[ei as usize].is_package()).and_then(|ei| self.path_of(ei));
        for (d, _) in &ancestors {
            self.ensure_column(d.clone(), cx);
        }
        if let Some(n) = &next_dir {
            self.ensure_column(n.clone(), cx);
        }
        let key = (cur.clone(), next_dir.clone());
        if self.col_key.as_ref() != Some(&key) {
            self.col_key = Some(key);
            let n_cols = ancestors.len() + 1 + usize::from(next_dir.is_some());
            self.col_scroll.scroll_to_item(n_cols.saturating_sub(1));
        }

        let entity = cx.entity();
        let mut strip = h_flex().id("columns").size_full().overflow_x_scroll().track_scroll(&self.col_scroll);
        for (k, (dir, on_path)) in ancestors.into_iter().enumerate() {
            let list = self.column_cache.get(&dir).cloned();
            let handle = self.col_scrolls.entry(dir.clone()).or_insert_with(UniformListScrollHandle::new).clone();
            // Bring the highlighted child into view once its listing is loaded.
            if let Some(l) = &list {
                if self.col_scrolled.insert((dir.clone(), on_path.clone())) {
                    if let Some(i) = l.iter().position(|e| *e.name == *on_path) {
                        handle.scroll_to_item(i, ScrollStrategy::Center);
                    }
                }
            }
            strip = strip.child(static_column(("col-anc", k).into(), dir, list, Some(on_path), Some(handle), p, entity.clone()));
        }
        let count = self.visible.len();
        strip = strip.child(
            div()
                .w(COL_W)
                .flex_shrink_0()
                .h_full()
                .border_r_1()
                .border_color(p.divider)
                .child(
                    uniform_list("col-cur", count, cx.processor(|this, range, window, cx| this.render_col_rows(range, window, cx)))
                        .track_scroll(&self.scroll)
                        .size_full()
                        .p_1(),
                ),
        );
        if let Some(nd) = next_dir {
            let list = self.column_cache.get(&nd).cloned();
            strip = strip.child(static_column("col-next".into(), nd, list, None, None, p, entity));
        }
        strip.into_any_element()
    }

    /// Delete / Shift+Delete while the Recycle Bin page is shown (the folder list has the keyboard, e.g. after the address bar):
    /// the bin page deletes its own selection for good, after its own confirmation. `false` anywhere else.
    fn bin_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match (self.location(), self.recycle.clone()) {
            (Location::RecycleBin, Some(rv)) => {
                rv.update(cx, |r, cx| r.delete_selected(window, cx));
                true
            }
            _ => false,
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        // (a customised folder's icon may have changed without its time or attributes: ask for those again)
        crate::image_cache::refresh_folder_icons();
        self.column_cache.clear();
        // F5 measures folder sizes afresh (deep changes don't move a folder's own date)
        if let Some(p) = self.location().path() {
            rf_mac::foldersize::shared_cache().invalidate(p);
        }
        if matches!(self.location(), Location::Home) {
            self.places.update(cx, |p, cx| p.refresh(cx));
        }
        if let (Location::RecycleBin, Some(rv)) = (self.location(), self.recycle.clone()) {
            rv.update(cx, |r, cx| r.reload(cx));
        }
        // folders whose size was asked for are measured again, not forgotten
        let measured: Vec<PathBuf> = if cx.global::<crate::settings::Settings>().calculate_folder_sizes {
            Vec::new() // reschedule in viewport order after the listing arrives
        } else {
            self.folder_sizes.keys().cloned().collect()
        };
        self.load(cx);
        // Motion (T5): a refresh re-reads the same folder (F5, the toolbar button, after an operation): items that
        // appear or change do so in place; the list does not fade in again.
        self.content_pending = None;
        for p in measured {
            self.folder_size(p, cx);
        }
    }

    /// Re-reads git status for the current folder in the background (no-op outside a repo).
    /// [`Self::refresh_git`] for changes on the disk: at most every 2 s (each one runs `git
    /// status`, a process; a folder being written to would start one per change), the last
    /// change always followed by one.
    fn refresh_git_soon(&mut self, cx: &mut Context<Self>) {
        const GAP: std::time::Duration = std::time::Duration::from_secs(2);
        if self.git_soon.is_some() {
            return; // one is already waiting
        }
        let wait = self.git_last.map_or(std::time::Duration::ZERO, |t| GAP.saturating_sub(t.elapsed()));
        if wait.is_zero() {
            self.refresh_git(cx);
            return;
        }
        self.git_soon = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |v, cx| {
                v.git_soon = None;
                if v.git.is_some() {
                    v.refresh_git(cx);
                }
            });
        }));
    }

    fn refresh_git(&mut self, cx: &mut Context<Self>) {
        self.git_last = Some(Instant::now());
        let Some(dir) = self.location().path().map(|p| p.to_path_buf()).filter(|_| !self.is_search()) else {
            self.git = None;
            return;
        };
        let commits = Self::commit_cols_on(cx);
        let d = dir.clone();
        let work = cx.background_spawn(async move {
            let root = rf_mac::git::repo_root(&d)?;
            let st = match rf_mac::git::status(&root) {
                Ok(st) => {
                    log::debug!("git: {} ({} changed)", root.display(), st.files.len());
                    Arc::new(st)
                }
                Err(e) => {
                    // (the status bar's "open in editor" button and the git columns need this)
                    log::warn!("git status {}: {e:#}", root.display());
                    return None;
                }
            };
            Some((st, root))
        });
        self._git_task = Some(cx.spawn(async move |this, cx| {
            let got = work.await;
            let Ok(Some(log)) = this.update(cx, |v, cx| {
                let (st, root) = got.map_or((None, None), |(s, r)| (Some(s), Some(r)));
                v.git = st.clone();
                cx.notify();
                // the status shows first; the commit columns follow from a slower `git log`
                let (st, root) = (st?, root?);
                commits.then(|| {
                    cx.background_spawn(async move {
                        // untracked / ignored children have no commit: don't scan history for them
                        let names: Vec<String> = std::fs::read_dir(&dir)
                            .map(|rd| {
                                rd.flatten()
                                    .map(|e| e.file_name().to_string_lossy().into_owned())
                                    .filter(|n| n != ".git")
                                    .filter(|n| {
                                        !matches!(
                                            rf_mac::git::state_for_child(&st, &dir, n),
                                            Some(rf_mac::git::FileState::Untracked | rf_mac::git::FileState::Ignored)
                                        )
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        Arc::new(rf_mac::git::last_commits_of_children(&root, &dir, &names, 5_000))
                    })
                })
            }) else {
                return;
            };
            let log = log.await;
            let _ = this.update(cx, |v, cx| {
                v.git_commits = Some(log);
                cx.notify();
            });
        }));
    }

    fn commit_cols_on(cx: &App) -> bool {
        let c = &cx.global::<crate::settings::Settings>().columns;
        c.git_message || c.git_author || c.git_date || c.git_hash
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.initial_load_pending = false;
        // Release heavy location-specific subviews when navigating away so DiskTree/RecycleView
        // do not stay pinned in RAM for the rest of the tab's lifetime.
        if !matches!(self.location(), Location::DiskUsage(_)) {
            self.disk_usage = None;
        }
        if !matches!(self.location(), Location::RecycleBin) {
            self.recycle = None;
        }
        if self.col_scrolls.len() > 64 {
            self.col_scrolls.clear();
        }
        if self.col_scrolled.len() > 128 {
            self.col_scrolled.clear();
        }
        // (another listing: a click made before it is not the first click of a double click in it)
        self.load_serial += 1;
        self.title_cache = None;
        self.apply_folder_layout(cx);
        self.images.update(cx, |c, _| c.cancel_pending());
        self.git = None;
        self.git_commits = None;
        self.refresh_git(cx);
        self.renaming = None;
        self._rename_sub = None;
        self.renamed = None;
        self.load_inner(false, cx);
        // (from now on every load is a navigation to new content: the first one of a tab never fades)
        self.content_armed = true;
        self.start_watch(cx);
        self.warm_labels(cx);
    }

    /// Motion (T5): the first result of the pending navigation is shown — bump `content_epoch` exactly once, so the
    /// content fades in. Further streamed batches, file-system patches and soft reloads find nothing pending and leave
    /// the list still.
    fn content_shown(&mut self) {
        if let Some(g) = self.content_pending.take() {
            if g == self.generation {
                self.content_epoch = self.content_epoch.wrapping_add(1);
            }
        }
    }

    /// The localized names of the folders in the path (the breadcrumb and the tab title show them) are read from the disk on a
    /// worker, and the view is drawn again when one of them is found. The drawing itself only looks in the cache, so a place that is
    /// slow to answer cannot hold the window: until the answer comes the folders show under their real names.
    ///
    /// The "is it already known?" test itself is a disk read on macOS (the known folders are resolved with a stat each), so it runs
    /// on the worker too. Nothing here touches the file system on the UI thread.
    fn warm_labels(&self, cx: &mut Context<Self>) {
        let (Location::Path(path) | Location::Search { root: path, .. }) = self.location() else { return };
        let paths = crate::nav_touch::label_paths(path);
        let title_path = path.clone();
        let for_worker = title_path.clone();
        cx.spawn(async move |this, cx| {
            let label = cx
                .background_spawn(async move {
                    // (this also fills the Windows label cache the breadcrumb asks about)
                    let _found = rf_mac::localized::warm(paths);
                    rf_mac::localized::label_if_known(&for_worker)
                })
                .await;
            let _ = this.update(cx, move |v, cx| {
                if v.location().path() != Some(title_path.as_path()) {
                    return;
                }
                let changed = !matches!(&v.title_cache, Some((p, l)) if p == &title_path && *l == label);
                v.title_cache = Some((title_path, label));
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Re-lists the current folder in the background and swaps the result in, keeping
    /// selection and scroll position (used by the folder watcher and after file operations).
    pub fn soft_reload(&mut self, cx: &mut Context<Self>) {
        if self.loading || self.location().path().is_none() || self.is_search() {
            return;
        }
        if self.git.is_some() {
            self.refresh_git_soon(cx);
        }
        self.load_inner(true, cx);
    }

    fn start_watch(&mut self, cx: &mut Context<Self>) {
        self._watch = None;
        self._watch_task = None;
        if self.is_search() {
            return;
        }
        let Some(path) = self.location().path().map(|p| p.to_path_buf()) else { return };
        if rf_mac::ftp::is_ftp(&path) {
            return; // no change notifications over FTP; F5 refreshes
        }
        // At most one wakeup is pending. Merge repeated names and fall back to a
        // rescan on overflow instead of retaining arbitrarily many batches.
        let (tx, mut rx) = mpsc::unbounded::<()>();
        let pending = Arc::new(std::sync::Mutex::new(None::<Option<Vec<(String, Option<Entry>)>>>));
        let incoming = pending.clone();
        // a plain folder is patched with what changed; inside an archive it is listed again
        // (read from the names alone: asking the disk here, on the UI thread, held the window for the seconds a WSL distribution
        // needs to start; a folder that is merely named like an archive is just listed again on a change)
        let patchable = !crate::nav_touch::may_hold_archive(&path);
        // Opening the directory handle can block (offline network share): do it off the UI thread.
        let setup = cx.background_spawn(async move {
            let dir = path.clone();
            rf_mac::watch::watch_dir_changes(&path, std::time::Duration::from_millis(150), move |ch| {
                // the changed names read from the disk here, on the watcher's own thread (in
                // order, off the UI thread); None: list the whole folder again
                let patch = (patchable && !ch.rescan && !ch.names.is_empty() && ch.names.len() <= 512)
                    .then(|| ch.names.into_iter().map(|n| rf_mac::stat_entry(&dir, &n).map(|e| (n, e))).collect::<Result<Vec<_>, _>>().ok())
                    .flatten();
                let mut slot = incoming.lock().unwrap_or_else(|e| e.into_inner());
                let wake = slot.is_none();
                *slot = Some(match (slot.take(), patch) {
                    (None, update) => update,
                    (Some(Some(mut previous)), Some(next)) if previous.len() + next.len() <= 512 => {
                        let names: std::collections::HashSet<_> = next.iter().map(|(n, _)| n.as_str()).collect();
                        previous.retain(|(n, _)| !names.contains(n.as_str()));
                        previous.extend(next);
                        Some(previous)
                    }
                    _ => None,
                });
                if wake { let _ = tx.unbounded_send(()); }
            })
            .map_err(|e| watch_failed(&path, &e))
            .ok()
        });
        self.watch_gen += 1;
        let generation = self.watch_gen;
        self._watch_task = Some(cx.spawn(async move |this, cx| {
            let Some(w) = setup.await else { return };
            let keep = this
                .update(cx, |v, _| {
                    if v.watch_gen == generation {
                        v._watch = Some(w);
                        true
                    } else {
                        false
                    }
                })
                .unwrap_or(false);
            if !keep {
                return;
            }
            while let Some(()) = rx.next().await {
                let patch = pending.lock().unwrap_or_else(|e| e.into_inner()).take().flatten();
                let r = this.update(cx, |v, cx| match patch {
                    Some(p) if !v.loading && v.soft_pending.is_none() && !v.is_search() => v.apply_patch(p, cx),
                    _ => v.soft_reload(cx),
                });
                if r.is_err() {
                    break;
                }
            }
        }));
    }

    pub(crate) fn selected_is_single_dir(&self) -> bool {
        self.selected.len() == 1 && self.selected.iter().all(|&i| self.entries[i as usize].is_dir())
    }

    /// One selected package (.app and friends): a folder the Finder treats as a single item.
    pub(crate) fn selected_is_single_package(&self) -> bool {
        self.selected.len() == 1 && self.selected.iter().all(|&i| self.entries[i as usize].is_package())
    }

    /// Every selected item is a package: the folder verbs (pin, shelf, terminal…) do not apply.
    pub(crate) fn selected_all_packages(&self) -> bool {
        !self.selected.is_empty() && self.selected.iter().all(|&i| self.entries[i as usize].is_package())
    }

    fn load_inner(&mut self, soft: bool, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.size_prefetch = None;
        self.generation += 1;
        self._load_task = None;
        // a soft reload (watcher) keeps sizes and running walks; a real load starts over
        if !soft {
            // Motion (T5): a real load is a navigation to new content; its first shown result fades in once.
            self.content_pending = if self.content_armed { Some(self.generation) } else { None };
            self.sortx_reset();
            self.folder_sizes.clear();
            self.size_queue.clear();
            self.size_indices.clear();
            for (b, _) in self.size_batches.drain(..) {
                b.cancel();
            }
        }
        if soft {
            self.soft_pending = Some(Vec::new());
            self.soft_started = Instant::now();
        } else {
            self.soft_pending = None;
            self.entries = Arc::default();
            self.entries_gen += 1;
            self.parents.clear();
        self.content_start = matches!(self.location(), Location::Search { .. }).then_some(usize::MAX);
            self.visible.clear();
            self.selected.clear();
            self.cursor = None;
            self.anchor = None;
            self.error = None;
            self.load_ms = None;
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            // slow sources (offline share, FTP, big network folder): show a placeholder after a
            // moment instead of a blank pane; fast folders never see it
            self._slow_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SLOW_LOAD).await;
                let _ = this.update(cx, |v, cx| {
                    if v.loading {
                        cx.notify();
                    }
                });
            }));
        }

        if let Location::Tag(id) = self.location().clone() {
            let paths = cx.global::<crate::tags::Tags>().0.paths_with(id);
            self.loading = true;
            self.load_started = Instant::now();
            let generation = self.generation;
            let (tx, mut rx) = mpsc::unbounded::<Msg>();
            let cancel = self.cancel.clone();
            std::thread::spawn(move || {
                let mut es = Vec::new();
                let mut ps: Vec<Arc<std::path::Path>> = Vec::new();
                for p in paths {
                    if cancel.load(Ordering::Relaxed) || tx.is_closed() { return; }
                    let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let kind = if m.is_dir() { rf_core::EntryKind::Dir } else { rf_core::EntryKind::File };
                    es.push(Entry::new(
                        &name,
                        kind,
                        meta_size(&m),
                        meta_modified_ms(&m),
                        meta_created_ms(&m),
                        meta_attrs(&m, &name),
                    ));
                    ps.push(p.parent().unwrap_or(&p).into());
                }
                let n = es.len();
                let _ = tx.unbounded_send(Msg::Hits(es, ps));
                let _ = tx.unbounded_send(Msg::Done(Ok(n)));
            });
            self._load_task = Some(cx.spawn(async move |this, cx| {
                let mut msgs = Vec::new();
                while let Some(m) = rx.next().await {
                    msgs.push(m);
                }
                let _ = this.update(cx, |v, cx| v.apply(generation, msgs, cx));
            }));
            cx.notify();
            return;
        }
        let Some(path) = self.location().path().map(|p| p.to_path_buf()) else {
            self.loading = false;
            // (Home, the recycle bin, the disk-usage page: nothing is listed, the page itself is the new content)
            self.content_shown();
            cx.notify();
            return;
        };
        if !soft {
            self.loading = true;
            self.load_started = Instant::now();
        }
        let generation = self.generation;
        let cancel = self.cancel.clone();
        // Producers run on dedicated threads. Dropping the receiver releases blocked sends.
        let (sender, mut rx) = mpsc::channel::<Msg>(8);
        let tx = move |msg| {
            use futures::SinkExt;
            futures::executor::block_on(sender.clone().send(msg))
        };
        let launch = if rf_mac::ftp::is_ftp(&path) {
            let url = path.to_string_lossy().into_owned();
            std::thread::Builder::new()
                .name("rf-ftp".into())
                .spawn(move || {
                    let r = rf_mac::ftp::list(&url).map(|es| {
                        let n = es.len();
                        let _ = tx(Msg::Batch(es));
                        n
                    });
                    if let Err(e) = &r {
                    log::warn!("list {}: {e}", path.display());
                }
                let _ = tx(Msg::Done(r.map_err(|e| e.to_string())));
                })
        } else if let Location::Search { root, query } = self.location().clone() {
            let include_hidden = self.filter.show_hidden;
            // "tag:Kırmızı" / "etiket:kırmızı": tagged items under this folder (Files' tag: query)
            let tag_paths: Option<Vec<PathBuf>> = {
                let lower = rf_core::entry::fold_case(&query);
                lower.strip_prefix("tag:").or_else(|| lower.strip_prefix("etiket:")).map(|expr| {
                    // "tag:kırmızı AND iş", "tag:kırmızı OR mavi NOT bitti" (left to right)
                    let store = &cx.global::<crate::tags::Tags>().0;
                    let with = |name: &str| -> Vec<PathBuf> {
                        store
                            .defs
                            .iter()
                            .filter(|d| rf_core::entry::fold_case(&d.name) == name || rf_core::entry::fold_case(&crate::i18n::td(&d.name)) == name)
                            .flat_map(|d| store.paths_with(d.id))
                            .filter(|p| p.starts_with(&root))
                            .collect()
                    };
                    let all = || -> Vec<PathBuf> { store.defs.iter().flat_map(|d| store.paths_with(d.id)).filter(|p| p.starts_with(&root)).collect() };
                    crate::tags::eval_query(&crate::tags::parse_query(expr), &with, &all)
                })
            };
            std::thread::Builder::new()
                .name("rf-search".into())
                .spawn(move || {
                    if let Some(paths) = tag_paths {
                        let mut es = Vec::new();
                        let mut ps: Vec<Arc<std::path::Path>> = Vec::new();
                        for p in paths {
                            let Ok(m) = std::fs::metadata(&p) else { continue };
                            let ms = |t: std::io::Result<std::time::SystemTime>| {
                                t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64)
                            };
                            let kind = if m.is_dir() { rf_core::EntryKind::Dir } else { rf_core::EntryKind::File };
                            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            es.push(Entry::new(&name, kind, if m.is_dir() { 0 } else { meta_size(&m) }, ms(m.modified()), ms(m.created()), meta_attrs(&m, &name)));
                            ps.push(p.parent().unwrap_or(&p).into());
                        }
                        let n = es.len();
                        let _ = tx(Msg::Hits(es, ps));
                        let _ = tx(Msg::Done(Ok(n)));
                        return;
                    }
                    let cancelled = || cancel.load(Ordering::Relaxed);
                    let mut seen = HashSet::new();
                    let saved = root.extension().is_some_and(|e| e.eq_ignore_ascii_case("savedsearch"));
                    let content = query.strip_prefix("content:");
                    if !saved { let _ = tx(Msg::SearchSource(false)); }
                    let mut on_hits = |hits: Vec<rf_mac::search::SearchHit>| {
                        let mut es = Vec::new();
                        let mut ps = Vec::new();
                        for h in hits {
                            if !seen.insert(h.path.clone()) { continue; }
                            ps.push(h.path.parent().unwrap_or(&h.path).into());
                            es.push(h.entry);
                        }
                        let _ = tx(Msg::Hits(es, ps));
                    };
                    if saved {
                        let r = rf_mac::search::run_saved_search(&root, 50_000, &cancelled, &mut on_hits);
                        let _ = tx(Msg::Done(r.map(|s| s.hits).map_err(|e| e.to_string())));
                        return;
                    }
                    if content.is_none() {
                        let indexed = crate::maceverything::search_in_root(&query, &root, include_hidden, 50_000, &cancelled)
                            .filter(|hits| !hits.is_empty() || !root.starts_with("/Volumes"));
                        if let Some(mut hits) = indexed {
                            hits.retain(|h| seen.insert(h.path.clone()));
                            let (es, ps) = maceverything_hits_to_entries(hits);
                            let _ = tx(Msg::Hits(es, ps));
                        } else {
                            let q = rf_mac::search::SearchQuery { root: root.clone(), pattern: query.clone(), include_hidden, max_results: 50_000 };
                            if let Err(e) = rf_mac::search::search(&q, &cancelled, &mut on_hits) {
                                let _ = tx(Msg::Done(Err(e.to_string())));
                                return;
                            }
                        }
                    }
                    if content.is_some() || crate::maceverything::plain_text(&query) {
                        let remaining = 50_000usize.saturating_sub(seen.len());
                        if let Some(hits) = crate::maceverything::search_content_in_root(
                            content.unwrap_or(&query), &root, include_hidden, remaining, &mut seen, &cancelled,
                        ) {
                            let _ = tx(Msg::SearchSource(true));
                            let (es, ps) = maceverything_hits_to_entries(hits);
                            let _ = tx(Msg::Hits(es, ps));
                        }
                    }
                    let _ = tx(Msg::Done(Ok(seen.len())));
                })
        } else {
        let spec = (self.filter.clone(), self.sort, self.group);
        std::thread::Builder::new()
            .name("rf-list".into())
            .spawn(move || {
                if let Some(target) = rf_mac::listing::directory_redirect(&path) {
                    let _ = tx(Msg::Redirect(target));
                    return;
                }
                let mut streamed = 0;
                let mut all: Vec<Entry> = Vec::new();
                let r = match crate::archive_view::split(&path) {
                    // inside an archive: list its entries like a folder
                    // a protected archive asks for its password first (zip lists without one,
                    // but every open/copy would fail later)
                    Some((archive, inner)) => match crate::archive_view::password_gate(&archive) {
                        Some(wrong) => Err(format!("{}{}{}", crate::archive_view::PASSWORD_MARK, wrong as u8, archive.display())),
                        None => crate::archive_view::list_inside(&archive, &inner)
                            .map(|es| {
                                let n = es.len();
                                all = es;
                                n
                            })
                            .map_err(|e| match crate::archive_view::password_problem(&e) {
                                Some(wrong) => format!("{}{}{}", crate::archive_view::PASSWORD_MARK, wrong as u8, archive.display()),
                                None => format!("{e:#}"),
                            }),
                    },
                    None => rf_mac::list_dir(&path, 512, &|| cancel.load(Ordering::Relaxed), &mut |b| {
                        if all.is_empty() {
                            streamed = b.len();
                            let _ = tx(Msg::Batch(b.clone()));
                        }
                        all.extend(b);
                    })
                    .map_err(|e| e.to_string()),
                };
                // (a sort by tag or path is made from ranks the view makes after the listing: a by-name view
                // made here would be thrown away)
                if cancel.load(Ordering::Relaxed) { return; }
                let view = (r.is_ok() && !spec.1.key.needs_ranks())
                    .then(|| compute_view(&all, &spec.0, spec.1, spec.2, None));
                all.drain(..streamed);
                if cancel.load(Ordering::Relaxed) { return; }
                if let Err(e) = &r {
                    log::warn!("list {}: {e}", path.display());
                }
                let _ = tx(Msg::Listed(all, view, r.map_err(|e| e.to_string())));
            })
        };
        if let Err(e) = launch {
            self.apply(generation, vec![Msg::Done(Err(e.to_string()))], cx);
            return;
        }

        self._load_task = Some(cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                let mut msgs = vec![first];
                while msgs.len() < 4 {
                    let Ok(m) = rx.try_recv() else { break };
                    msgs.push(m);
                }
                let yield_ui = msgs.len() == 4;
                if matches!(msgs.last(), Some(Msg::Listed(..))) {
                    if let Some(Msg::Listed(entries, view, result)) = msgs.pop() {
                        msgs.push(Msg::Batch(entries));
                        if let Some(v) = view { msgs.push(Msg::View(v)); }
                        msgs.push(Msg::Done(result));
                    }
                }
                let alive = this.update(cx, |v, cx| v.apply(generation, msgs, cx)).is_ok();
                if yield_ui { cx.background_executor().timer(std::time::Duration::from_millis(2)).await; }
                if !alive {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn apply(&mut self, generation: u64, msgs: Vec<Msg>, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        if let Some(target) = msgs.iter().find_map(|m| match m { Msg::Redirect(p) => Some(p.clone()), _ => None }) {
            self.history.replace_current(Location::Path(target));
            self.load(cx);
            return;
        }
        if self.soft_pending.is_some() {
            self.apply_soft(msgs, cx);
            return;
        }
        let mut done = false;
        let mut view = None;
        for m in msgs {
            match m {
                Msg::Redirect(_) => {},
                Msg::View(v) => view = Some(v),
                Msg::Listed(..) => unreachable!("expanded before dispatch"),
                Msg::Batch(b) => {
                    if self.entries.is_empty() { self.entries = Arc::new(b); } else { Arc::make_mut(&mut self.entries).extend(b); }
                    self.entries_gen += 1;
                }
                Msg::SearchSource(content) => self.content_start = Some(if content { self.entries.len() } else { usize::MAX }),
                Msg::Hits(es, ps) => {
                    Arc::make_mut(&mut self.entries).extend(es);
                    self.entries_gen += 1;
                    self.parents.extend(ps);
                }
                Msg::Done(r) => {
                    done = true;
                    self.loading = false;
                    self.apply_adaptive();
                    self.load_ms = Some(self.load_started.elapsed().as_millis());
                    if trace_live() {
                        log::info!("live: listed {} entries in {} ms", self.entries.len(), self.load_started.elapsed().as_millis());
                    }
                    if let Err(e) = r {
                        if let Some(rest) = e.strip_prefix(crate::archive_view::PASSWORD_MARK) {
                            // "<0|1><archive path>": ask the workspace to prompt for it
                            let wrong = rest.starts_with('1');
                            let archive = PathBuf::from(&rest[1..]);
                            self.error = Some(t!("Bu arşiv parola ile korunuyor").to_string());
                            cx.emit(FolderEvent::NeedPassword(archive, wrong));
                        } else if e != "İptal edildi" {
                            self.error = Some(e);
                        }
                    }
                }
            }
        }
        // Small folders: keep fully sorted while streaming. Huge folders: append now, sort once at the end.
        if done && self.try_install_view(view) {
            // sorted on the listing thread
        } else if done || self.entries.len() <= 20_000 || self.group != GroupBy::None {
            self.rebuild_visible();
        } else {
            let start = self.visible.len() as u32;
            self.visible.extend(start..self.entries.len() as u32);
        }
        if done {
            self.resort_for_sizes(cx);
            self.apply_reselect(cx);
            // a sort by tag or path makes its ranks now that the listing is complete
            self.sortx_ensure(cx);
        }
        // Motion (T5): the first batch shown (or the settled empty/error result) of this navigation fades in once.
        if done || !self.visible.is_empty() {
            self.content_shown();
        }
        cx.notify();
    }

    fn apply_reselect(&mut self, cx: &mut Context<Self>) {
        if let Some((names, until)) = self.reselect_many.take() {
            let want: HashSet<&str> = names.iter().map(String::as_str).collect();
            let found: Vec<usize> = self.visible.iter().enumerate().filter(|&(_, &i)| want.contains(&*self.entries[i as usize].name)).map(|(vi, _)| vi).collect();
            if !found.is_empty() {
                self.selected.clear();
                for &vi in &found {
                    self.selected.insert(self.visible[vi]);
                }
                self.cursor = found.first().copied();
                self.anchor = found.first().copied();
                let row = self.scroll_row(found[0]);
                let strategy = if self.row_is_visible(row) { ScrollStrategy::Nearest } else { ScrollStrategy::Center };
                self.scroll.scroll_to_item(row, strategy);
                let flashed: Vec<String> = found.iter().map(|&vi| self.entries[self.visible[vi] as usize].name.to_string()).collect();
                self.note_arrived_flash(flashed);
                cx.notify();
            }
            // keep waiting for the rest while the watcher catches up, unless all wanted names
            // are already present in `self.entries` (e.g. filtered out of `self.visible`).
            let all_listed = want.iter().all(|w| self.entries.iter().any(|e| &*e.name == *w));
            if !all_listed && found.len() < want.len() && Instant::now() < until {
                self.reselect_many = Some((names, until));
            }
        }
        // (the listing no longer holds the old name of a rename that was under way: it landed, and the rows show their own names)
        if let Some((old, _)) = &self.renamed
            && !self.entries.iter().any(|e| *e.name == **old)
        {
            self.renamed = None;
        }
        if let Some(name) = self.reselect.take() {
            if let Some(vi) = self.visible.iter().position(|&i| &*self.entries[i as usize].name == name) {
                self.select_only(vi);
                let row = self.scroll_row(vi);
                let strategy = if self.row_is_visible(row) { ScrollStrategy::Nearest } else { ScrollStrategy::Center };
                self.scroll.scroll_to_item(row, strategy);
                self.note_arrived_flash(std::iter::once(name.clone()));
                if std::mem::take(&mut self.rename_after_load) {
                    self.pending_rename = true;
                }
            } else if self.rename_after_load {
                // not there yet (watcher lag) — keep waiting for the next refresh
                self.reselect = Some(name);
            }
        }
        // in the columns layout a folder is entered on its first item, as in yazi (issue 51: "When entering a folder, you first have
        // to press down on the arrow keys to focus on the top entry"): Right goes on into it at once
        if self.view_mode == ViewMode::Columns && self.cursor.is_none() && self.reselect.is_none() && !self.loading && !self.visible.is_empty() {
            self.select_only(0);
        }
        let _ = cx;
    }

    fn apply_soft(&mut self, msgs: Vec<Msg>, cx: &mut Context<Self>) {
        let mut done = false;
        let mut view = None;
        for m in msgs {
            match m {
                Msg::View(v) => view = Some(v),
                Msg::Listed(..) => unreachable!("expanded before dispatch"),
                Msg::Batch(b) => {
                    if let Some(p) = self.soft_pending.as_mut() {
                        p.extend(b)
                    }
                }
                Msg::SearchSource(_) | Msg::Hits(..) | Msg::Redirect(_) => {}
                Msg::Done(Err(e)) if e.contains("bulunamadı") => {
                    // The folder we are showing was deleted/renamed away: step up.
                    self.soft_pending = None;
                    if let Some(parent) = self.location().parent() {
                        self.navigate(parent, cx);
                    }
                    return;
                }
                Msg::Done(_) => done = true,
            }
        }
        if !done {
            return;
        }
        let Some(new_entries) = self.soft_pending.take() else { return };
        self.swap_in(new_entries, view, None, cx);
    }

    /// Changed entries read from the disk (the folder watcher): `found` is each changed name
    /// with what is there now (None: gone). The rest of the listing is kept; the sort order is
    /// patched too (no relisting, no sort: a file added to a 100,000-file folder costs a pass).
    fn apply_patch(&mut self, found: Vec<(String, Option<Entry>)>, cx: &mut Context<Self>) {
        fn fold(s: &str) -> std::borrow::Cow<'_, str> {
            if s.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) { s.into() } else { s.to_lowercase().into() }
        }
        if self.git.is_some() {
            self.refresh_git_soon(cx);
        }
        // (Windows names ignore case: a rename that only changes case reports the old spelling)
        let mut gone: HashSet<String> = found.iter().map(|(n, _)| fold(n).into_owned()).collect();
        gone.extend(found.iter().filter_map(|(_, e)| e.as_ref()).map(|e| fold(&e.name).into_owned()));
        // (a sort by tag keeps the ranks of the changed files, so that a modified tagged file stays where it was)
        let old_ranks = self.sortx_fresh_ranks();
        let mut gone_ranks: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
        let old_n = self.entries.len();
        let mut remap = vec![u32::MAX; old_n];
        let mut fresh = Vec::with_capacity(old_n + found.len());
        for (i, e) in self.entries.iter().enumerate() {
            if gone.contains(fold(&e.name).as_ref()) {
                if let Some(r) = &old_ranks {
                    gone_ranks.insert(fold(&e.name).into_owned(), r[i]);
                }
                continue;
            }
            remap[i] = fresh.len() as u32;
            fresh.push(e.clone());
        }
        let kept = fresh.len();
        let mut added = HashSet::new();
        for e in found.into_iter().filter_map(|(_, e)| e) {
            if added.insert(e.name.clone()) {
                fresh.push(e);
            }
        }
        let sorted = match &self.sorted_cache {
            // (a sort by tag or path has its ranks by entry index: the order is made again, not patched)
            Some((sort, generation, s)) if *sort == self.sort && *generation == self.entries_gen && s.len() == old_n && !sort.key.needs_ranks() => {
                let mut v: Vec<u32> = s.iter().filter_map(|&i| Some(remap[i as usize]).filter(|&j| j != u32::MAX)).collect();
                for j in kept..fresh.len() {
                    let pos = v.partition_point(|&x| self.sort.compare(&fresh[x as usize], &fresh[j]) == std::cmp::Ordering::Less);
                    v.insert(pos, j as u32);
                }
                Some(v)
            }
            // a sort by tag or path: the order is patched from the ranks of the old entries (the new ones
            // come in by their rank) instead of sorted again on this thread; new ranks are made right after
            Some((sort, generation, s)) if *sort == self.sort && *generation == self.entries_gen && s.len() == old_n && sort.key.needs_ranks() => {
                old_ranks.as_ref().map(|r| {
                    rf_core::sortkeys::patch_ranked(&self.sort, &fresh, kept, s, &remap, r, |e| {
                        gone_ranks.get(fold(&e.name).as_ref()).copied().unwrap_or(rf_core::sortkeys::NO_RANK)
                    })
                })
            }
            _ => None,
        };
        self.soft_started = Instant::now();
        self.swap_in(fresh, None, sorted, cx);
    }

    /// Puts a new listing of the same folder in place, keeping the selection, the cursor and a
    /// rename by name. `sorted`: the new entries' sort order when already known.
    fn swap_in(&mut self, new_entries: Vec<Entry>, view: Option<View>, sorted: Option<Vec<u32>>, cx: &mut Context<Self>) {
        let (was_selected, applying) = (self.selected.len(), Instant::now());
        let selected_names: HashSet<Arc<str>> =
            self.selected.iter().map(|&i| self.entries[i as usize].name.clone()).collect();
        let cursor_name = self.cursor.and_then(|c| self.visible.get(c)).map(|&i| self.entries[i as usize].name.clone());
        let renaming_name = self.renaming.as_ref().map(|(i, _)| self.entries[*i as usize].name.clone());
        // (a grouping by a property keeps each file's group by name until the groups are made again)
        // (a patched order needs no carried ranks: it is installed as it is)
        if sorted.is_none() {
            self.sortx_before_swap();
        }
        self.size_prefetch = None;
        self.entries = Arc::new(new_entries);
        self.entries_gen += 1;
        if let Some(s) = sorted {
            self.sorted_cache = Some((self.sort, self.entries_gen, Arc::new(s)));
        }
        if !self.try_install_view(view) {
            self.rebuild_visible();
        }
        // measured folder sizes go back into the fresh entries (before the cursor is placed)
        self.resort_for_sizes(cx);
        self.selected = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| selected_names.contains(&e.name))
            .map(|(i, _)| i as u32)
            .collect();
        if trace_live() {
            log::info!(
                "live: update of {} entries, relisted in {} ms, applied in {} ms; selected {} of {}, cursor {:?}",
                self.entries.len(),
                self.soft_started.elapsed().as_millis(),
                applying.elapsed().as_millis(),
                self.selected.len(),
                was_selected,
                self.cursor
            );
        }
        // the cursor's file renamed or deleted in the background: keep the place, not lose it
        let old_cursor = self.cursor;
        self.cursor = cursor_name
            .and_then(|n| self.visible.iter().position(|&i| self.entries[i as usize].name == n))
            .or_else(|| old_cursor.filter(|_| !self.visible.is_empty()).map(|c| c.min(self.visible.len() - 1)));
        if let Some(n) = renaming_name {
            match self.entries.iter().position(|e| e.name == n) {
                Some(i) => {
                    if let Some(r) = self.renaming.as_mut() {
                        r.0 = i as u32
                    }
                }
                None => {
                    self.renaming = None;
                    self._rename_sub = None;
                }
            }
        }
        self.apply_reselect(cx);
        // a sort or grouping by a property column is made again for the new entries
        self.sortx_ensure(cx);
        cx.notify();
    }

    fn rebuild_visible(&mut self) {
        let view = {
            let tags = self.tag_snap.clone();
            let group = self.group;
            let key = |i: u32| -> (u32, String) {
                match group {
                    GroupBy::Tag => self.path_of(i).and_then(|p| tags.get(&p).cloned()).unwrap_or((u32::MAX, "Etiketsiz".into())),
                    _ => (0, self.parent_of(i).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()),
                }
            };
            let extra: Extra = if group.needs_extra() { Some(&key) } else { None };
            match &self.sorted_cache {
                // the same entries in the same order: only the filter or grouping changed
                Some((sort, generation, sorted)) if *sort == self.sort && *generation == self.entries_gen && sorted.len() == self.entries.len() => {
                    view_from_sorted(&self.entries, sorted.clone(), &self.filter, self.sort, self.group, extra, self.content_start)
                }
                _ => {
                    // (ranks for a sort by tag or path; None for every other key)
                    let ranks = self.sortx_ranks();
                    compute_view_ranked(&self.entries, &self.filter, self.sort, self.group, extra, ranks.as_deref().map(|r| r.as_slice()), self.content_start)
                }
            }
        };
        self.install_view(view);
    }

    /// Path → (order, name) of the first tag of every tagged item (for grouping by tag).
    fn refresh_tag_snap(&mut self, cx: &App) {
        let store = &cx.global::<crate::tags::Tags>().0;
        let mut map = std::collections::HashMap::new();
        for (order, d) in store.defs.iter().enumerate() {
            for p in store.paths_with(d.id) {
                map.entry(p).or_insert((order as u32, d.name.clone()));
            }
        }
        self.tag_snap = Arc::new(map);
    }

    /// A click on a group's header: the group folds away, or comes back.
    fn toggle_group(&mut self, label: &str, cx: &mut Context<Self>) {
        let was_folded = self.collapsed.contains(label);
        if !self.collapsed.remove(label) {
            self.collapsed.insert(label.to_string());
        }
        // Motion (T7): the group's own chevron turns a quarter turn as it folds or unfolds.
        let folded = self.collapsed.contains(label);
        if folded != was_folded && crate::motion::on() {
            self.group_gen = self.group_gen.wrapping_add(1);
            self.group_anim = Some((label.to_string(), self.group_gen, folded, Instant::now()));
        }
        self.rebuild_visible();
        cx.notify();
    }

    /// Uses a view computed elsewhere if it still matches the current entries and settings.
    fn try_install_view(&mut self, view: Option<View>) -> bool {
        match view {
            // (a grouping that needs the tag store or the parents was not computed off this thread)
            Some(v) if v.len == self.entries.len() && v.spec == (self.filter.clone(), self.sort, self.group) && !self.group.needs_extra() => {
                self.install_view(v);
                true
            }
            _ => false,
        }
    }

    fn install_view(&mut self, view: View) {
        // (installed only when it matches the current entries: see try_install_view)
        self.sorted_cache = Some((view.spec.1, self.entries_gen, view.sorted));
        self.rows = view.rows;
        self.row_of_vi = view.row_of_vi;
        self.visible = view.visible;
        // folded groups: their header stays, their items are not in the list
        if !self.collapsed.is_empty() && !self.rows.is_empty() && self.view_mode == ViewMode::Details {
            let (mut rows, mut row_of_vi, mut visible) = (Vec::with_capacity(self.rows.len()), Vec::new(), Vec::new());
            let mut hide = false;
            for r in std::mem::take(&mut self.rows) {
                match r {
                    Row::Header(label, n) => {
                        hide = self.collapsed.contains(label.as_ref());
                        rows.push(Row::Header(label, n));
                    }
                    Row::Item(vi) if !hide => {
                        row_of_vi.push(rows.len());
                        rows.push(Row::Item(visible.len()));
                        visible.push(self.visible[vi]);
                    }
                    Row::Item(_) => {}
                }
            }
            (self.rows, self.row_of_vi, self.visible) = (rows, row_of_vi, visible);
        }
        // Never act on items the user can't see (filtered out / hidden).
        if !self.selected.is_empty() {
            let vis: HashSet<u32> = self.visible.iter().copied().collect();
            self.selected.retain(|e| vis.contains(e));
        }
        if let Some(c) = self.cursor {
            if c >= self.visible.len() {
                self.cursor = None;
            }
        }
    }

    pub fn set_group(&mut self, g: GroupBy, cx: &mut Context<Self>) {
        if matches!(self.location(), Location::Search { .. }) { return; }
        self.group = g;
        self.collapsed.clear();
        if g == GroupBy::Tag {
            self.refresh_tag_snap(cx);
        }
        self.rebuild_visible();
        self.remember_layout(cx);
        cx.notify();
    }

    fn layout_now(&self) -> crate::layouts::FolderLayout {
        crate::layouts::FolderLayout {
            view: match self.view_mode {
                ViewMode::Details => 0,
                ViewMode::Grid => match self.grid_style {
                    GridStyle::Tiles => 1,
                    GridStyle::Cards => 3,
                    GridStyle::List => 4,
                },
                ViewMode::Columns => 2,
            },
            sort: self.sort.key,
            desc: self.sort.dir == SortDir::Desc,
            dirs_first: self.sort.dirs_first,
            files_first: self.sort.files_first,
            row_size: self.row_size,
            grid_size: self.grid_size,
            group: self.group.index(),
        }
    }

    /// "Make this the default for all folders": the folder's view, sort and grouping become the
    /// Settings defaults (folders with their own remembered layout keep it).
    pub fn make_layout_default(&mut self, cx: &mut Context<Self>) {
        use crate::settings::DefaultView;
        let l = self.layout_now();
        let group = GroupBy::ALL[GroupBy::from_index(l.group).index() as usize].1.to_string();
        crate::settings::update(cx, move |s| {
            s.default_view = match l.view {
                1 | 3 | 4 => DefaultView::Grid,
                2 => DefaultView::Columns,
                _ => DefaultView::Details,
            };
            // (the keys added later - tag, path, sync - belong to one folder's layout; the settings file
            // keeps only the keys every build reads, so the default stays as it was)
            if !l.sort.is_extra() {
                s.default_sort = l.sort;
                s.default_sort_desc = l.desc;
            }
            s.folders_first = l.dirs_first;
            s.files_first = l.files_first;
            s.default_group = group;
        });
    }

    /// Per-folder memory: the user changed the view, sort or grouping of this folder.
    fn remember_layout(&mut self, cx: &mut Context<Self>) {
        self.adaptive_pending = false;
        if cx.global::<crate::settings::Settings>().sync_layout {
            return;
        }
        if let Location::Path(p) = self.location().clone() {
            let l = self.layout_now();
            crate::layouts::set(&p, l, cx);
        }
    }

    /// On entering a folder: its remembered layout, else the defaults from Settings (and the
    /// adaptive choice once the listing is in). With "sync layout" on the tab keeps its own.
    fn apply_folder_layout(&mut self, cx: &mut Context<Self>) {
        let was_columns = self.view_mode == ViewMode::Columns;
        self.apply_folder_layout_inner(cx);
        // Columns is a way of walking the tree, not a look of one folder: it stays on from folder to folder (issue 51: going up to
        // a shallow folder switched back to the details layout, the folder's own remembered one, and the arrow keys stopped walking).
        // Another layout chosen from the menu leaves it, and the remembered layouts are used again from there.
        if matches!(self.location(), Location::Search { .. }) {
            self.view_mode = ViewMode::Details;
            self.group = GroupBy::None;
            self.adaptive_pending = false;
        } else if was_columns {
            self.view_mode = ViewMode::Columns;
        }
    }

    fn apply_folder_layout_inner(&mut self, cx: &mut Context<Self>) {
        if cx.global::<crate::settings::Settings>().sync_layout {
            return;
        }
        let Location::Path(p) = self.location() else { return };
        let saved = crate::layouts::get(p, cx);
        let s = cx.global::<crate::settings::Settings>();
        let (l, adaptive) = match saved {
            Some(l) => (l, false),
            // Adaptive, like Explorer's folder types: Pictures and Videos as a grid, Downloads
            // newest first in date groups (the rest is decided once the folder is listed)
            None if s.default_view == crate::settings::DefaultView::Adaptive && let Some(kind) = known_kind(p) => {
                let grid = kind != KnownKind::Downloads;
                (
                    crate::layouts::FolderLayout {
                        view: if grid { 1 } else { 0 },
                        sort: if grid { s.default_sort } else { rf_core::SortKey::Modified },
                        desc: if grid { s.default_sort_desc } else { true },
                        dirs_first: s.folders_first,
                        files_first: !s.folders_first && s.files_first,
                        row_size: DEFAULT_ROW_SIZE,
                        grid_size: DEFAULT_GRID_SIZE,
                        group: if grid { crate::settings_view::group_ix(&s.default_group) as u8 } else { 3 },
                    },
                    false,
                )
            }
            None => (
                crate::layouts::FolderLayout {
                    view: match s.default_view {
                        crate::settings::DefaultView::Grid => 1,
                        crate::settings::DefaultView::Columns => 2,
                        _ => 0,
                    },
                    sort: s.default_sort,
                    desc: s.default_sort_desc,
                    dirs_first: s.folders_first,
                    files_first: !s.folders_first && s.files_first,
                    row_size: DEFAULT_ROW_SIZE,
                    grid_size: DEFAULT_GRID_SIZE,
                    group: crate::settings_view::group_ix(&s.default_group) as u8,
                },
                s.default_view == crate::settings::DefaultView::Adaptive,
            ),
        };
        self.view_mode = match l.view {
            1 | 3 | 4 => ViewMode::Grid,
            2 => ViewMode::Columns,
            _ => ViewMode::Details,
        };
        self.grid_style = match l.view {
            3 => GridStyle::Cards,
            4 => GridStyle::List,
            _ => GridStyle::Tiles,
        };
        self.sort = SortSpec { key: l.sort, dir: if l.desc { SortDir::Desc } else { SortDir::Asc }, dirs_first: l.dirs_first, files_first: l.files_first };
        self.row_size = l.row_size.min(ROW_SIZES.len() as u8 - 1);
        self.grid_size = l.grid_size.min(GRID_SIZES.len() as u8 - 1);
        self.group = GroupBy::from_index(l.group);
        self.collapsed.clear();
        if self.group == GroupBy::Tag {
            self.refresh_tag_snap(cx);
        }
        self.adaptive_pending = adaptive;
    }

}

struct FileDragItem {
    image: Option<Arc<RenderImage>>,
    category: Category,
    label: String,
    link: bool,
}

impl FileDragItem {
    fn visual(&self, size: Pixels, p: &Palette) -> AnyElement {
        let icon = match &self.image {
            Some(image) => img(image.clone()).size(size).object_fit(ObjectFit::Contain).into_any_element(),
            None => Icon::new(icons::icon_for(self.category)).size(size).text_color(theme::kind_color(self.category, p.dark)).into_any_element(),
        };
        link_marked(icon, size, self.link)
    }
}

struct FileDragGhost {
    items: Vec<FileDragItem>,
    count: usize,
    tiles: bool,
    width: Pixels,
    height: Pixels,
    icon_size: Pixels,
}

impl Render for FileDragGhost {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let stacked = self.items.len().saturating_sub(1) as f32 * 5.;
        let visual = div().relative().w(self.icon_size + px(stacked)).h(self.icon_size + px(stacked)).flex_shrink_0()
            .children(self.items.iter().enumerate().rev().map(|(i, item)| {
                div().absolute().left(px(i as f32 * 5.)).top(px(i as f32 * 5.)).opacity(0.85).child(item.visual(self.icon_size, &p))
            }))
            .when(self.count > 1, |d| d.child(div().absolute().right(px(-6.)).top(px(-5.)).min_w(px(20.)).h(px(20.)).px_1().rounded_full().bg(rgb(0xe53e3e)).text_color(white()).text_xs().flex().items_center().justify_center().child(self.count.to_string())));
        let label = div().min_w_0().px_1().rounded(crate::theme::RADIUS_THUMB).bg(p.accent).text_color(p.accent_text)
            .child(self.items.first().map(|i| crate::rtl::display_text(&i.label)).unwrap_or_default());
        if self.tiles {
            v_flex().w(self.width).h(self.height).p_1().gap_1().items_center()
                .child(div().h(self.icon_size + px(4.)).child(visual))
                .child(label.text_xs().text_center().line_clamp(2).text_ellipsis()).into_any_element()
        } else {
            h_flex().w(self.width).h(self.height).px_2().gap_2().items_center()
                .child(visual).child(label.text_sm().whitespace_nowrap().overflow_hidden().text_ellipsis()).into_any_element()
        }
    }
}

/// Known folders with a layout of their own in adaptive mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KnownKind {
    Pictures,
    Downloads,
}

/// Pictures and Videos (and folders inside them), or Downloads itself.
///
/// On macOS the answer comes from the path alone. Asking `KnownFolder::path()` would run a
/// `stat` on every known folder (Desktop, Documents, Pictures, Music, Movies…) on the UI
/// thread, on the click that opens a folder. Those folders can live on a cloud provider or a
/// network home, where a single stat can wait seconds; the folder names under `$HOME` are the
/// same ones `KnownFolder` resolves there.
fn known_kind(p: &std::path::Path) -> Option<KnownKind> {
    known_kind_in(&dirs::home_dir()?, p)
}

/// The macOS rule of [`known_kind`] with no disk access at all: `~/Downloads`, or anything below
/// `~/Pictures` / `~/Movies`. Pure: the home folder is given, not looked up.
fn known_kind_in(home: &std::path::Path, here: &std::path::Path) -> Option<KnownKind> {
    let norm = |q: &std::path::Path| q.to_string_lossy().trim_end_matches(['/', '\\']).to_lowercase();
    let home = norm(home);
    let here = norm(here);
    let at = |name: &str| format!("{home}/{}", name.to_lowercase());
    if here == at("Downloads") {
        return Some(KnownKind::Downloads);
    }
    for name in ["Pictures", "Movies"] {
        let root = at(name);
        if here == root || here.strip_prefix(&root).is_some_and(|rest| rest.starts_with('/')) {
            return Some(KnownKind::Pictures);
        }
    }
    None
}

impl FolderView {
    /// Adaptive layout: a folder of mostly pictures and videos opens as a grid.
    fn apply_adaptive(&mut self) {
        if !self.adaptive_pending {
            return;
        }
        self.adaptive_pending = false;
        let mut files = 0usize;
        let mut media = 0usize;
        for entry in self.entries.iter().filter(|e| !e.is_dir()) {
            files += 1;
            media += usize::from(matches!(icons::category(entry), icons::Category::Image | icons::Category::Video));
        }
        if files >= 4 && media * 2 >= files {
            self.view_mode = ViewMode::Grid;
            self.grid_style = GridStyle::Tiles;
        }
    }


    fn grouped(&self) -> bool {
        self.view_mode == ViewMode::Details && !self.rows.is_empty()
    }

    /// Virtual-list row for a visible item, including grid columns and group headers.
    fn scroll_row(&self, vi: usize) -> usize {
        if self.view_mode == ViewMode::Grid {
            vi / self.grid_cols.max(1)
        } else if self.grouped() {
            self.row_of_vi.get(vi).copied().unwrap_or(vi)
        } else {
            vi
        }
    }

    pub fn set_query(&mut self, q: String, cx: &mut Context<Self>) {
        if self.filter.query != q {
            self.size_prefetch = None;
            self.filter.query = q;
            self.request_view(cx);
            cx.notify();
        }
    }

    pub fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        let v = !self.filter.show_hidden;
        crate::settings::update(cx, |s| s.show_hidden = v);
    }

    pub fn set_sort_spec(&mut self, spec: SortSpec, cx: &mut Context<Self>) {
        self.note_sort_turn(spec);
        self.sort = spec;
        // (a sort by tag or path keeps the list as it is until its ranks are made: sorted by name now
        // and by the ranks a moment later would be two sorts and a flicker)
        self.sortx_ensure(cx);
        if !self.sortx_must_wait() {
            self.request_view(cx);
        }
        self.remember_layout(cx);
        cx.notify();
    }

    pub fn set_sort(&mut self, key: SortKey, cx: &mut Context<Self>) {
        // from a sort by a property column, a fixed column starts as a new sort (not a flip of the one under it)
        let next = self.sort.toggled(key);
        self.note_sort_turn(next);
        self.sort = next;
        self.sortx_ensure(cx);
        if !self.sortx_must_wait() {
            self.request_view(cx);
        }
        self.remember_layout(cx);
        cx.notify();
    }

    /// Motion (T7): remembers that the arrow of one column is about to flip to `next`'s direction. Only a change of direction on
    /// the same column counts: a new column simply carries its arrow, nothing turns.
    fn note_sort_turn(&mut self, next: SortSpec) {
        if next.key == self.sort.key && next.dir != self.sort.dir && crate::motion::on() {
            self.sort_gen = self.sort_gen.wrapping_add(1);
            self.sort_anim = Some((self.sort_gen, next.dir, Instant::now()));
        }
    }

    /// Motion (T7): whether the sort arrow for `key` is turning right now, and where it is turning to (the turn's serial and direction).
    fn sort_turning(&self, key: SortKey) -> Option<(u64, SortDir)> {
        if !crate::motion::on() || self.sort.key != key {
            return None;
        }
        self.sort_anim
            .filter(|(_, _, at)| crate::motion::fresh(at.elapsed(), crate::motion::MICRO + std::time::Duration::from_millis(50)))
            .map(|(serial, dir, _)| (serial, dir))
    }

    /// Motion (T7): the sort arrow of a column. A column whose direction has just flipped shows its new arrow turned half a
    /// turn back the way it came and lets it settle into place; every other arrow is the plain static icon.
    fn sort_arrow(&self, key: SortKey, arrow: L, p: &Palette) -> AnyElement {
        if let Some((serial, dir)) = self.sort_turning(key) {
            let half = std::f32::consts::PI;
            return Icon::new(arrow)
                .size(px(12.))
                .flex_shrink_0()
                .text_color(p.text_secondary)
                .with_animation(("sort-turn", serial), crate::motion::enter(crate::motion::MICRO), move |icon, t| {
                    // (the settled icon is the new direction; start it from where the old arrow pointed)
                    let from = if dir == SortDir::Asc { -half } else { half };
                    icon.rotate(Radians(from * (1. - t)))
                })
                .into_any_element();
        }
        Icon::new(arrow).size(px(12.)).flex_shrink_0().text_color(p.text_secondary).into_any_element()
    }

    /// Motion (T15): records newly pasted/created item names for a brief accent fade-out highlight.
    fn note_arrived_flash(&mut self, names: impl IntoIterator<Item = String>) {
        if !crate::motion::on() {
            return;
        }
        let set: HashSet<String> = names.into_iter().collect();
        if set.is_empty() {
            return;
        }
        self.arrived_flash_gen = self.arrived_flash_gen.wrapping_add(1);
        self.arrived_flash = Some((set, self.arrived_flash_gen, Instant::now()));
    }

    /// Motion (T15): returns the highlight serial if `name` just arrived within 800 ms (R4).
    fn arrived_flash_serial(&self, name: &str) -> Option<u64> {
        if !crate::motion::on() {
            return None;
        }
        self.arrived_flash
            .as_ref()
            .filter(|(set, _, at)| set.contains(name) && crate::motion::fresh(at.elapsed(), std::time::Duration::from_millis(800)))
            .map(|(_, serial, _)| *serial)
    }

    /// Motion (T13): remembers that the checkbox of entry `ei` has just been ticked, so its check mark may fade in once.
    fn note_checked(&mut self, ei: usize) {
        if !crate::motion::on() {
            return;
        }
        self.check_gen = self.check_gen.wrapping_add(1);
        self.checked_at = Some((ei, Instant::now()));
    }

    /// Motion (T13): the turn serial of a checkbox tick that is still fresh enough for its check mark to fade in
    /// (300 ms), or `None` when the mark should simply be drawn as it is.
    fn check_just_ticked(&self, ei: usize) -> Option<u64> {
        if !crate::motion::on() {
            return None;
        }
        self.checked_at
            .filter(|(entry, at)| *entry == ei && crate::motion::fresh(at.elapsed(), std::time::Duration::from_millis(300)))
            .map(|_| self.check_gen)
    }

    // ---------- selection ----------

    fn select_only(&mut self, vi: usize) {
        self.selected.clear();
        if let Some(&ei) = self.visible.get(vi) {
            self.selected.insert(ei);
            self.cursor = Some(vi);
            self.anchor = Some(vi);
        }
    }

    fn select_range(&mut self, from: usize, to: usize) {
        self.selected.clear();
        let (a, b) = if from <= to { (from, to) } else { (to, from) };
        for vi in a..=b.min(self.visible.len().saturating_sub(1)) {
            self.selected.insert(self.visible[vi]);
        }
        self.cursor = Some(to);
    }

    /// The selection moves to the next or the previous item (DirectLook's arrow keys, see `workspace::step_quick_look`).
    pub(crate) fn step_selection(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.move_cursor(if forward { 1 } else { -1 }, false, cx);
    }

    fn move_cursor(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        let last = self.visible.len() as isize - 1;
        let next = match self.cursor {
            None => {
                if delta >= 0 {
                    0
                } else {
                    last
                }
            }
            Some(c) => (c as isize + delta).clamp(0, last),
        } as usize;
        if extend {
            let anchor = self.anchor.unwrap_or(next);
            self.anchor = Some(anchor);
            self.select_range(anchor, next);
        } else {
            self.select_only(next);
        }
        if matches!(self.location(), Location::Home) {
            self.reveal_recent = Some(next);
            cx.notify();
            return;
        }
        let row = self.scroll_row(next);
        // After the user scrolls the selected item out of view, an arrow key must bring the
        // selection back into sight: centre it rather than scrolling by one edge row.
        let old_row = self.cursor.map(|c| self.scroll_row(c)).unwrap_or(row);
        let strategy = if self.row_is_visible(old_row) { ScrollStrategy::Nearest } else { ScrollStrategy::Center };
        self.scroll.scroll_to_item(row, strategy);
        cx.notify();
    }

    /// Whether a list row is inside the visible part of the scrolling list (used to reveal a
    /// selection after the user has scrolled away from it).
    fn row_is_visible(&self, row: usize) -> bool {
        let st = self.scroll.0.borrow();
        let bounds = st.base_handle.bounds();
        if bounds.size.height <= px(0.) {
            return false;
        }
        let off = st.base_handle.offset();
        let row_h = if self.view_mode == ViewMode::Grid { self.grid_row_h() } else { self.row_h() };
        let top = f32::from(-off.y);
        let bottom = top + f32::from(bounds.size.height);
        let y = row as f32 * f32::from(row_h);
        y + f32::from(row_h) > top && y < bottom
    }

    fn grid_tile_w(&self) -> Pixels {
        match self.grid_style {
            GridStyle::Tiles => px(GRID_SIZES[self.grid_size as usize].0),
            GridStyle::Cards => px(300.),
            GridStyle::List => px(240.),
        }
    }
    fn grid_row_h(&self) -> Pixels {
        match self.grid_style {
            GridStyle::Tiles => px(GRID_SIZES[self.grid_size as usize].1),
            GridStyle::Cards => px(84.),
            GridStyle::List => px(32.),
        }
    }
    fn grid_thumb_px(&self) -> u32 {
        match self.grid_style {
            GridStyle::Tiles => GRID_SIZES[self.grid_size as usize].2,
            GridStyle::Cards => 96,
            GridStyle::List => 32,
        }
    }

    /// The details list's empty strip on its right, for this list's width (see [`details_gutter`]).
    pub(crate) fn gutter(&self) -> f32 {
        details_gutter(f32::from(self.content_width))
    }

    pub fn row_h(&self) -> Pixels {
        px(ROW_SIZES[(self.row_size as usize).min(ROW_SIZES.len() - 1)])
    }

    /// The "Size" slider's position for the current layout (`None`: it has no sizes).
    pub fn layout_size(&self) -> Option<u8> {
        match (self.view_mode, self.grid_style) {
            (ViewMode::Details, _) => Some(self.row_size),
            (ViewMode::Grid, GridStyle::Tiles) => Some(self.grid_size),
            _ => None,
        }
    }

    pub fn set_layout_size(&mut self, n: u8, cx: &mut Context<Self>) {
        let before = self.layout_size();
        match (self.view_mode, self.grid_style) {
            (ViewMode::Details, _) => self.row_size = n.min(ROW_SIZES.len() as u8 - 1),
            (ViewMode::Grid, GridStyle::Tiles) => self.grid_size = n.min(GRID_SIZES.len() as u8 - 1),
            _ => return,
        }
        if matches!(self.view_mode, ViewMode::Grid) && self.layout_size() != before {
            // (pictures still being made for the old tile size are not going to be shown)
            self.images.update(cx, |c, _| c.cancel_pending());
        }
        self.remember_layout(cx);
        cx.notify();
    }

    /// One size step bigger (`delta` > 0) or smaller, as Explorer's Ctrl+wheel goes: from the details list up into the grid at its
    /// smallest, through the grid's sizes, and from the smallest grid down into the details list again.
    pub fn zoom(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.view_mode != ViewMode::Grid || self.grid_style != GridStyle::Tiles {
            if delta > 0 {
                self.grid_size = 0;
                self.set_view_mode(ViewMode::Grid, cx);
            }
            return;
        }
        if delta < 0 && self.grid_size == 0 {
            self.set_view_mode(ViewMode::Details, cx);
            return;
        }
        let n = (self.grid_size as i32 + delta).clamp(0, GRID_SIZES.len() as i32 - 1) as u8;
        if n != self.grid_size {
            self.grid_size = n;
            // (the tiles of the size being left are not going to be shown)
            self.images.update(cx, |c, _| c.cancel_pending());
            self.remember_layout(cx);
            cx.notify();
        }
    }

    fn row_step(&self) -> isize {
        if self.view_mode == ViewMode::Grid && !matches!(self.location(), Location::Home) { self.grid_cols.max(1) as isize } else { 1 }
    }

    pub fn set_view_mode(&mut self, m: ViewMode, cx: &mut Context<Self>) {
        self.set_layout(m, GridStyle::Tiles, cx)
    }

    /// View + grid look (Cards and List are grid styles).
    pub fn set_layout(&mut self, m: ViewMode, style: GridStyle, cx: &mut Context<Self>) {
        if matches!(self.location(), Location::Search { .. }) { return; }
        let style = if m == ViewMode::Grid { style } else { self.grid_style };
        if self.view_mode != m || self.grid_style != style {
            self.view_mode = m;
            self.grid_style = style;
            // Motion (T5): the listing comes back in another shape: fade it in softly (the selection, sort and scroll
            // position are not touched by the animation).
            self.content_epoch = self.content_epoch.wrapping_add(1);
            // (folding is the details list's: every item is back in the other views)
            if !self.collapsed.is_empty() {
                self.collapsed.clear();
                self.rebuild_visible();
            }
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            // (a grid's tiles and a details list's icons are not interchangeable: drop what is
            // still being made for the view the user just left)
            self.images.update(cx, |c, _| c.cancel_pending());
            self.remember_layout(cx);
            cx.notify();
        }
    }

    fn render_grid_rows(&mut self, range: std::ops::Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = Palette::for_window(window);
        let cols = self.grid_cols.max(1);
        let (tile_w, row_h, thumb_px) = (self.grid_cell_width, self.grid_row_h(), self.grid_thumb_px());
        let style = self.grid_style;
        let visual_px = match style {
            GridStyle::Tiles => px(thumb_px as f32 * 0.75),
            GridStyle::Cards => px(60.),
            GridStyle::List => px(20.),
        };
        let show_ext = cx.global::<crate::settings::Settings>().show_extensions;
        let renamed = self.renamed.clone();
        let drop_bg = p.selection;
        let drop_border = p.accent;
        let mut out = Vec::with_capacity(range.len());
        for row in range {
            let mut r = h_flex().w_full().h(self.grid_row_h()).gap(GRID_GAP).items_start();
            for c in 0..cols {
                let vi = row * cols + c;
                let Some(&ei) = self.visible.get(vi) else { break };
                let e = &self.entries[ei as usize];
                let selected = self.selected.contains(&ei);
                let cat = icons::category(e);
                let dim = e.is_hidden() || e.is_cloud_placeholder();
                // Settings → "Show thumbnails" off: the file type's icon instead of a preview
                let thumbs_on = cx.global::<crate::settings::Settings>().show_thumbnails;
                let hit = self.parent_of(ei).map(|d| d.to_path_buf()).map(|d| {
                    self.images.update(cx, |c, cx| if thumbs_on { c.thumbnail_arrived(&d, e, thumb_px, cx) } else { c.icon_arrived(&d, e, cx) })
                });
                let (thumb, arrived) = match hit {
                    Some((im, a)) => (im, a),
                    None => (None, None),
                };
                let is_thumb = icons::has_thumbnail(e);
                // T4: a picture the pool has just made is laid over the placeholder it replaces and fades in,
                // the placeholder fading out underneath. Only within the freshness window and only while
                // animations are on; a picture that was already cached renders as it always did.
                let just_arrived = arrived.filter(|a| a.fresh()).filter(|_| crate::motion::on()).map(|a| a.serial as usize);
                let visual: AnyElement = match (thumb, just_arrived) {
                    (Some(im), Some(serial)) => {
                        let fade = crate::motion::SHORT;
                        let under = Icon::new(icons::icon_for(cat))
                            .size(visual_px * 0.6)
                            .text_color(theme::kind_color(cat, p.dark))
                            .with_animation(("thumb-out", serial), crate::motion::enter(fade), |el, t| el.opacity(1. - t));
                        let picture: AnyElement = if e.is_dir() {
                            // Metal atlas tiles are adjacent. Clip the sampling fringe inside
                            // the transparent border of system icons without moving the image.
                            let inset = px(1.);
                            div()
                                .size(visual_px)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .relative()
                                        .size(visual_px - inset * 2.)
                                        .overflow_hidden()
                                        .child(
                                            img(im)
                                                .absolute()
                                                .top(-inset)
                                                .left(-inset)
                                                .size(visual_px)
                                                .object_fit(ObjectFit::Contain),
                                        ),
                                )
                                .into_any_element()
                        } else {
                            img(im)
                                .size(visual_px)
                                .object_fit(ObjectFit::Contain)
                                .when(is_thumb, |i| i.rounded(crate::theme::RADIUS_THUMB))
                                .into_any_element()
                        };
                        div()
                            .relative()
                            .size(visual_px)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(under)
                            .child(
                                div()
                                    .absolute()
                                    .top(px(0.))
                                    .left(px(0.))
                                    .child(picture)
                                    .with_animation(("thumb-in", serial), crate::motion::enter(fade), |el, t| el.opacity(t)),
                            )
                            .into_any_element()
                    }
                    (thumb, _) => match thumb {
                    Some(im) if e.is_dir() => {
                        // Metal atlas tiles are adjacent. Clip the sampling fringe inside
                        // the transparent border of system icons without moving the image.
                        let inset = px(1.);
                        div()
                            .size(visual_px)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .relative()
                                    .size(visual_px - inset * 2.)
                                    .overflow_hidden()
                                    .child(
                                        img(im)
                                            .absolute()
                                            .top(-inset)
                                            .left(-inset)
                                            .size(visual_px)
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            )
                            .into_any_element()
                    }
                    Some(im) => img(im)
                        .size(visual_px)
                        .object_fit(ObjectFit::Contain)
                        .when(is_thumb, |i| i.rounded(crate::theme::RADIUS_THUMB))
                        .into_any_element(),
                    None => Icon::new(icons::icon_for(cat))
                        .size(visual_px * 0.6)
                        .text_color(theme::kind_color(cat, p.dark))
                        .into_any_element(),
                    },
                };
                let visual = link_marked(visual, visual_px, e.link);
                let rename_input = self.renaming.as_ref().filter(|(i, _)| *i == ei).map(|(_, inp)| inp.clone());
                let label: AnyElement = match rename_input {
                    // the text stays where the label was: centered, the label's size
                    Some(inp) => div()
                        .capture_key_down({
                            let input = inp.clone();
                            cx.listener(move |_, ev: &KeyDownEvent, _, cx| crate::rtl::handle_key_down(&input, ev, cx))
                        })
                        .w_full()
                        .h(px(24.))
                        // the label's line is shorter than the box: center the box on it
                        .mt(px(-4.))
                        .rounded(crate::theme::RADIUS_THUMB)
                        .bg(p.card_bg)
                        .border_1()
                        .border_color(p.accent)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(gpui_kit::component::input::Input::new(&inp).appearance(false).small().px_1().text_xs().text_center())
                        .into_any_element(),
                    None => div()
                        .w_full()
                        .text_xs()
                        .text_center()
                        .line_clamp(2)
                        // a name longer than two lines ends in "…": without this the second line holds everything that is left and is
                        // cut at both ends by the tile ("ding Page HTML Tem"), which reads as a broken name (a user's report)
                        .text_ellipsis()
                        .when(dim, |d| d.opacity(0.6))
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, _| this.name_hit = true))
                        .child(crate::rtl::display_text(&row_name(e, show_ext, renamed.as_ref())))
                        .into_any_element(),
                };
                let facts = (style == GridStyle::Cards).then(|| {
                    let mut f = vec![icons::type_label(e).to_string()];
                    if !e.is_dir() {
                        f.push(format::size(e.size));
                    }
                    f.push(crate::i18n::modified_time(e.modified_ms));
                    f
                });
                let name_text = crate::rtl::display_text(&row_name(e, show_ext, renamed.as_ref()));
                let base = match style {
                    GridStyle::Tiles => v_flex().p_1().gap_1().items_center().child(div().size(visual_px + px(4.)).flex().items_center().justify_center().child(visual)).child(label),
                    GridStyle::Cards => h_flex()
                        .px_2()
                        .gap_3()
                        .items_center()
                        .child(div().size(visual_px + px(4.)).flex_shrink_0().flex().items_center().justify_center().child(visual))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(div().text_sm().font_weight(FontWeight::MEDIUM).whitespace_nowrap().overflow_hidden().text_ellipsis().when(dim, |d| d.opacity(0.6)).on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, _| this.name_hit = true)).child(name_text.clone()))
                                .children(facts.unwrap_or_default().into_iter().map(|t| div().text_xs().text_color(p.text_secondary).whitespace_nowrap().overflow_hidden().text_ellipsis().child(t))),
                        ),
                    GridStyle::List => h_flex()
                        .px_2()
                        .gap_2()
                        .items_center()
                        .child(div().size(visual_px).flex_shrink_0().flex().items_center().justify_center().child(visual))
                        .child(div().flex_1().min_w_0().text_sm().whitespace_nowrap().overflow_hidden().text_ellipsis().when(dim, |d| d.opacity(0.6)).on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, _| this.name_hit = true)).child(name_text.clone())),
                };
                let renaming_here = self.renaming.as_ref().is_some_and(|(i, _)| *i == ei);
                let base = if style != GridStyle::Tiles && renaming_here {
                    // the rename box replaces the name line
                    let inp = self.renaming.as_ref().map(|(_, i)| i.clone()).unwrap();
                    h_flex().px_2().gap_2().items_center().child(div().size(visual_px).flex_shrink_0()).child(
                        // the box grows to the left (border + padding) so the text keeps its place
                        div()
                            .flex_1()
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .ml(px(-RENAME_INSET))
                            .px(px(RENAME_INSET - 1.))
                            .rounded(crate::theme::RADIUS_THUMB)
                            .bg(p.card_bg)
                            .border_1()
                            .border_color(p.accent)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(gpui_kit::component::input::Input::new(&inp).appearance(false).small().h_full().px_0().py_0()),
                    )
                } else {
                    base
                };
                let cell = base
                    .id(("cell", vi))
                    .w(tile_w)
                    .flex_shrink_0()
                    .h(row_h - px(4.))
                    .rounded(theme::RADIUS)
                    .relative()
                    .when_some(self.arrived_flash_serial(&e.name), |d, serial| {
                        d.child(new_item_flash(serial, ei, theme::RADIUS, p.accent))
                    })
                    // tiles: quiet fill + a thin accent outline (a pill would read as a crop)
                    .when(selected, |d| d.bg(p.selection).border_1().border_color(p.selection_border))
                    .when(!selected, |d| d.border_1().border_color(transparent_black()))
                    .when(!selected, |d| d.hover(|s| s.bg(p.hover)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, window, cx| this.on_row_mouse_down(vi, ev, window, cx)),
                    )
                    .map(|d| self.file_drag_source(d, ei, cx))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| this.on_row_right_down(vi, window, cx)),
                    )
                    .when((e.is_dir() && !e.is_package()) || e.is_app_bundle(), |d| {
                        d.drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(drop_bg).border_1().border_color(drop_border))
                            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                                if let Some(dest) = this.drop_target_row(ei) {
                                    this.drop_into(dest, paths, cx);
                                }
                            }))
                    });
                r = r.child(cell);
            }
            out.push(r.into_any_element());
        }
        out
    }

    fn on_row_mouse_down(&mut self, vi: usize, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        // before anything changes: was this the only selected item, in a focused, active list?
        let on_name = std::mem::take(&mut self.name_hit);
        let was_renaming = self.renaming.is_some();
        let can_drag = !was_renaming && matches!(self.location(), Location::Path(_) | Location::Home);
        let (was_selected, was_multi) = self.visible.get(vi).map_or((false, false), |ei| {
            let sel = self.selected.contains(ei);
            (sel, sel && self.selected.len() > 1)
        });
        let had_focus = window.is_window_active() && self.focus.is_focused(window);
        let was_only = self.visible.get(vi).is_some_and(|ei| self.selected.len() == 1 && self.selected.contains(ei));
        self.slow_click = None;
        if self.renaming.is_some() {
            self.cancel_rename(window, cx);
        }
        window.focus(&self.focus, cx);
        let Some(&ei) = self.visible.get(vi) else { return };
        // macOS: Control-click is a secondary click; Command toggles the selection
        if ev.modifiers.control {
            self.on_row_right_down(vi, window, cx);
            return;
        }
        let toggle = ev.modifiers.platform;
        let plain = !toggle && !ev.modifiers.shift;
        // Settings → "Open items with a single click"
        let single = match cx.global::<crate::settings::Settings>().single_click {
            crate::settings::ClickPref::Never => false,
            crate::settings::ClickPref::Folders => self.entries[ei as usize].is_dir() && !self.entries[ei as usize].is_package(),
            crate::settings::ClickPref::Always => true,
        };
        // A second click opens only what the first click of the pair was made on (`completes_double`). Otherwise it is a click like
        // any other: it selects.
        let name = if matches!(self.location(), Location::Home) {
            Arc::<str>::from(self.path_of(ei).unwrap().to_string_lossy().as_ref())
        } else { self.entries[ei as usize].name.clone() };
        let double = ev.click_count >= 2 && completes_double(self.first_click.as_ref(), self.load_serial, Some(&name));
        self.first_click = (ev.click_count == 1).then(|| FirstClick { load: self.load_serial, name: Some(name) });
        if ev.click_count >= 2 && !double {
            // (it landed on this row because the listing changed under the pointer: the user did not aim at it, so it does not even
            // select it)
            return;
        }
        if double && ev.modifiers.platform {
            if self.entries[ei as usize].is_dir() && !self.entries[ei as usize].is_package() {
                if let Some(path) = self.path_of(ei) { cx.emit(FolderEvent::OpenInNewTab(Location::Path(path))); }
            } else { self.open_entry(ei, cx); }
            return;
        }
        if plain && (double || (single && ev.click_count == 1)) {
            self.select_only(vi);
            if double {
                let entry = &self.entries[ei as usize];
                if !entry.is_dir() && !entry.is_package()
                    && let Some(path) = self.path_of(ei)
                    && crate::editor::opens_on_double_click(&path)
                    && !rf_mac::ftp::is_ftp(&path)
                    && path.is_file() && !rf_mac::shell::is_alias_file(&path)
                {
                    cx.emit(FolderEvent::EditText(path));
                    return;
                }
            }
            self.open_entry(ei, cx);
            return;
        }
        if can_drag {
            crate::native_glass::file_mouse_down(window, was_selected, was_multi);
        }
        if ev.modifiers.shift {
            let anchor = self.anchor.unwrap_or(vi);
            self.select_range(anchor, vi);
            self.anchor = Some(anchor);
        } else if toggle {
            if !self.selected.remove(&ei) {
                self.selected.insert(ei);
            }
            self.cursor = Some(vi);
            self.anchor = Some(vi);
        } else if !self.selected.contains(&ei) {
            self.select_only(vi);
        } else {
            // Clicking inside an existing multi-selection keeps it (so it can be dragged).
            self.cursor = Some(vi);
        }
        self.drag_origin = Some(ev.position);
        // Explorer: a click on the name of the item that was already the only one selected
        // renames it, once the double-click time passes without a second click or a drag
        if plain && ev.click_count == 1 && on_name && was_only && had_focus && !was_renaming {
            self.arm_slow_click(ei, cx);
        }
        cx.notify();
    }

    fn arm_slow_click(&mut self, ei: u32, cx: &mut Context<Self>) {
        self.slow_click_serial += 1;
        let serial = self.slow_click_serial;
        self.slow_click = Some((ei, serial));
        let wait = std::time::Duration::from_millis(rf_mac::input::double_click_ms());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |v, cx| {
                if v.slow_click != Some((ei, serial)) {
                    return;
                }
                v.slow_click = None;
                // the selection must still be just this item, under the cursor
                let still = v.selected.len() == 1 && v.selected.contains(&ei) && v.cursor_entry() == Some(ei);
                if still && v.renaming.is_none() {
                    v.request_rename();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn selection_checkbox(&self, vi: usize, ei: u32, selected: bool, p: &Palette, cx: &Context<Self>) -> Stateful<Div> {
        div()
                                    .id(("chk", vi))
                                    .size(px(16.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(crate::theme::RADIUS_THUMB)
                                    .border_1()
                                    .when(selected, |d| match self.check_just_ticked(ei as usize) {
                                        // Motion (T13): only the box the user has just ticked fades its mark in; any other selected
                                        // row (and this one after 300 ms or once scrolled back) shows the finished mark.
                                        Some(tick) => d.border_color(p.accent).overflow_hidden().child(
                                            div()
                                                .size_full()
                                                .rounded(crate::theme::RADIUS_BADGE)
                                                .bg(p.accent)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(Icon::new(L::Check).size(px(11.)).text_color(p.accent_text))
                                                .with_animation(("chk-in", tick as usize), crate::motion::enter(crate::motion::SHORT), |el, t| el.opacity(t)),
                                        ),
                                        None => d
                                            .border_color(p.accent)
                                            .bg(p.accent)
                                            .child(Icon::new(L::Check).size(px(11.)).text_color(p.accent_text)),
                                    })
                                    .when(!selected, |d| d.border_color(p.text_tertiary).invisible().group_hover("rowgrp", |s| s.visible()))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            let Some(&ei) = this.visible.get(vi) else { return };
                                            if !this.selected.remove(&ei) {
                                                this.selected.insert(ei);
                                                this.note_checked(ei as usize);
                                            }
                                            this.cursor = Some(vi);
                                            this.anchor = Some(vi);
                                            cx.notify();
                                        }),
                                    )
    }

    fn rename_editor(inp: Entity<gpui_kit::component::input::InputState>, p: &Palette, cx: &Context<Self>) -> AnyElement {
        div()
                    .capture_key_down({
                        let input = inp.clone();
                        cx.listener(move |_, ev: &KeyDownEvent, _, cx| crate::rtl::handle_key_down(&input, ev, cx))
                    })
                    .flex_1()
                    .min_w_0()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .ml(px(-RENAME_INSET))
                    .px(px(RENAME_INSET - 1.))
                    .rounded(crate::theme::RADIUS_THUMB)
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(p.accent)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(gpui_kit::component::input::Input::new(&inp).appearance(false).small().h_full().px_0().py_0())
                    .into_any_element()
    }

    fn interactive_file_row(&self, row: Stateful<Div>, vi: usize, ei: u32, p: &Palette, cx: &Context<Self>) -> Stateful<Div> {
        let e = &self.entries[ei as usize];
        let (drop_bg, drop_border) = (p.selection, p.accent);
        let hover_select = cx.global::<crate::settings::Settings>().select_on_hover;
        row
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| this.on_row_mouse_down(vi, ev, window, cx)),
                )
                    .map(|d| self.file_drag_source(d, ei, cx))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| this.on_row_right_down(vi, window, cx)),
                )
                .when((e.is_dir() && !e.is_package()) || e.is_app_bundle(), |d| {
                    d.drag_over::<ExternalPaths>(move |s, _, _, _| s.bg(drop_bg).border_1().border_color(drop_border))
                        .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                            if let Some(dest) = this.drop_target_row(ei) {
                                this.drop_into(dest, paths, cx);
                            }
                        }))
                })
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        let Some(&ei) = this.visible.get(vi) else { return };
                        let package = this.entries[ei as usize].is_package();
                        if this.entries[ei as usize].is_dir() {
                            if let Some(p) = this.path_of(ei) {
                                if package {
                                    open_in_background(p, cx);
                                } else {
                                    cx.emit(FolderEvent::OpenInNewTab(Location::Path(p)));
                                }
                            }
                        }
                    }),
                )
                // Settings → "Select files and folders on hover"
                .when(hover_select, |row| {
                    row.on_hover(cx.listener(move |this, on: &bool, _, cx| {
                        if *on && this.drag_origin.is_none() && this.marquee.is_none() && this.renaming.is_none() {
                            this.select_only(vi);
                            cx.notify();
                        }
                    }))
                })
    }

    fn file_drag_source(&self, element: Stateful<Div>, ei: u32, cx: &Context<Self>) -> Stateful<Div> {
        {
            if self.renaming.is_some() || !matches!(self.location(), Location::Path(_) | Location::Home) {
                return element;
            }
            let mut indices = vec![ei];
            if self.selected.len() > 1 && self.selected.contains(&ei) {
                indices.extend(self.visible.iter().copied().filter(|&i| i != ei && self.selected.contains(&i)));
            }
            let files = FileDragPaths::new(indices.iter().filter_map(|&i| Some((self.path_of(i)?, self.entries[i as usize].is_dir()))));
            let directories: Vec<u8> = files.entries().iter().map(|(_, dir)| u8::from(*dir)).collect();
            let paths = ExternalPaths(files.entries().iter().map(|(p, _)| p.clone()).collect());
            let me = cx.entity().downgrade();
            element
                .on_drag(paths, move |paths, offset, window, cx| {
                    // An overlapping foreground window can be inside our viewport,
                    // where GPUI would keep drawing the ghost behind it.
                    if crate::native_glass::begin_background_drag(window, &paths.0, &directories) {
                        // GPUI installs the internal drag after this callback returns.
                        window.defer(cx, |window, cx| { cx.stop_active_drag(window); });
                    }
                    let ghost = me.update(cx, |v, cx| {
                        v.drag_origin = None;
                        v.slow_click = None;
                        let settings = cx.global::<crate::settings::Settings>();
                        let (thumbs, show_ext) = (settings.show_thumbnails, settings.show_extensions);
                        let grid = v.view_mode == ViewMode::Grid && !matches!(v.location(), Location::Home);
                        let tiles = grid && v.grid_style == GridStyle::Tiles;
                        let icon_size = if tiles { px(v.grid_thumb_px() as f32 * 0.75) } else if grid && v.grid_style == GridStyle::Cards { px(60.) } else { px(16.) };
                        let items = indices.iter().take(3).filter_map(|&i| {
                            let e = v.entries.get(i as usize)?;
                            let dir = v.parent_of(i)?;
                            let image = v.images.update(cx, |cache, cx| if grid && thumbs { cache.thumbnail(dir, e, v.grid_thumb_px(), cx) } else { cache.icon(dir, e, cx) });
                            Some(FileDragItem { image, category: icons::category(e), label: row_name(e, show_ext, v.renamed.as_ref()), link: e.link })
                        }).collect();
                        FileDragGhost {
                            items, count: indices.len(), tiles, icon_size,
                            width: if grid { v.grid_cell_width } else { px(300.).max(offset.x + px(100.)) },
                            height: if grid { v.grid_row_h() - px(4.) } else if v.view_mode == ViewMode::Columns { px(28.) } else { v.row_h() },
                        }
                    });
                    cx.new(|_| ghost.unwrap_or(FileDragGhost { items: Vec::new(), count: 0, tiles: false, width: px(1.), height: px(1.), icon_size: px(16.) }))
                })
                .external_drag_payload(move |_: &ExternalPaths, _, _| Some(ExternalDragPayload::Files(files.clone())))
        }
    }

    /// Window position → coordinates inside the scrolled list content.
    fn content_point(&self, pos: Point<Pixels>) -> Point<Pixels> {
        let st = self.scroll.0.borrow();
        let b = st.base_handle.bounds();
        let off = st.base_handle.offset();
        point(pos.x - b.origin.x - off.x, pos.y - b.origin.y - off.y)
    }

    fn begin_marquee(&mut self, ev: &MouseDownEvent) {
        let p = self.content_point(ev.position);
        let base = if ev.modifiers.control || ev.modifiers.shift { self.selected.clone() } else { HashSet::new() };
        self.marquee = Some(Marquee { start: p, cur: p, base });
    }

    fn update_marquee(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let cur = self.content_point(pos);
        let Some(m) = self.marquee.as_mut() else { return };
        if (f32::from(cur.x) - f32::from(m.cur.x)).abs() < 0.5 && (f32::from(cur.y) - f32::from(m.cur.y)).abs() < 0.5 {
            return;
        }
        m.cur = cur;
        let (x0, x1) = (f32::from(m.start.x.min(cur.x)), f32::from(m.start.x.max(cur.x)));
        let (y0, y1) = (f32::from(m.start.y.min(cur.y)), f32::from(m.start.y.max(cur.y)));
        let mut sel = m.base.clone();
        let n = self.visible.len();
        if n > 0 && (y1 - y0 > 2.0 || x1 - x0 > 2.0) {
            match self.view_mode {
                ViewMode::Details => {
                    let pad = 4.0;
                    let h = f32::from(self.row_h());
                    if y1 >= pad {
                        let rows = if self.grouped() { self.rows.len() } else { n };
                        let first = ((y0 - pad).max(0.0) / h) as usize;
                        let last = (((y1 - pad) / h) as usize).min(rows - 1);
                        for r in first..=last.max(first).min(rows - 1) {
                            let vi = if self.grouped() {
                                match self.rows[r] {
                                    Row::Item(vi) => vi,
                                    Row::Header(..) => continue,
                                }
                            } else {
                                r
                            };
                            if let Some(&ei) = self.visible.get(vi) {
                                sel.insert(ei);
                            }
                        }
                    }
                }
                ViewMode::Columns => {}
                ViewMode::Grid => {
                    let (pt, pl) = (8.0, 6.0);
                    let cw = f32::from(self.grid_cell_width + GRID_GAP);
                    let rh = f32::from(self.grid_row_h());
                    let cols = self.grid_cols.max(1);
                    if y1 >= pt && x1 >= pl {
                        let r0 = ((y0 - pt).max(0.0) / rh) as usize;
                        let r1 = ((y1 - pt) / rh) as usize;
                        let c0 = ((x0 - pl).max(0.0) / cw) as usize;
                        let c1 = (((x1 - pl) / cw) as usize).min(cols - 1);
                        for r in r0..=r1 {
                            for c in c0..=c1 {
                                let vi = r * cols + c;
                                if vi < n {
                                    sel.insert(self.visible[vi]);
                                }
                            }
                        }
                    }
                }
            }
        }
        self.selected = sel.into();
        cx.notify();
    }

    fn render_marquee(&self, p: &Palette) -> Option<AnyElement> {
        let m = self.marquee.as_ref()?;
        let off = self.scroll.0.borrow().base_handle.offset();
        let x0 = m.start.x.min(m.cur.x) + off.x;
        let y0 = m.start.y.min(m.cur.y) + off.y;
        let w = (m.start.x - m.cur.x).abs();
        let h = (m.start.y - m.cur.y).abs();
        if w < px(3.) && h < px(3.) {
            return None;
        }
        Some(
            div()
                .absolute()
                .left(x0)
                .top(y0)
                .w(w)
                .h(h)
                .bg(p.selection)
                .border_1()
                .border_color(p.selection_border)
                .into_any_element(),
        )
    }

    /// Space held to peek (QuickLook's "hold to preview"): released after a long press, the
    /// preview it opened closes. A short press keeps toggling as before.
    fn on_key_up(&mut self, ev: &KeyUpEvent, cx: &mut Context<Self>) {
        if ev.keystroke.key != "space" {
            return;
        }
        let Some(pressed) = self.space_hold.take() else { return };
        if pressed.elapsed() >= std::time::Duration::from_millis(400)
            && QUICK_LOOK_OPEN.load(Ordering::Relaxed)
            && crate::look::config::LookSettings::load().look_hold_to_close
        {
            cx.emit(FolderEvent::QuickLook);
        }
    }

    /// Explorer-style type-ahead: typing selects the next item whose name starts with the typed text.
    fn on_typeahead(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        // Ctrl+Alt together is AltGr on Windows (Turkish Q: AltGr+ı = i, AltGr+Q = @): that is text
        let altgr = m.control && m.alt;
        if ((m.control || m.alt) && !altgr) || m.platform || self.renaming.is_some() {
            return;
        }
        let now = Instant::now();
        // Space: Quick Look — unless a type-ahead name is being typed ("my file")
        if ev.keystroke.key == "space" && !m.shift {
            let typing = !self.typeahead.0.is_empty() && now.duration_since(self.typeahead.1) <= std::time::Duration::from_millis(900);
            if !typing {
                // holding Space repeats the key: one toggle per press
                if ev.is_held {
                    cx.stop_propagation();
                    return;
                }
                if self.cursor_entry().is_some() || QUICK_LOOK_OPEN.load(Ordering::Relaxed) {
                    self.space_hold = (!QUICK_LOOK_OPEN.load(Ordering::Relaxed)).then_some(now);
                    cx.emit(FolderEvent::QuickLook);
                    cx.stop_propagation();
                }
                return;
            }
        }
        let Some(ch) = ev.keystroke.key_char.as_ref().filter(|c| !c.chars().any(|c| c.is_control())) else { return };
        if ch.is_empty() || self.visible.is_empty() {
            return;
        }
        let fresh = now.duration_since(self.typeahead.1) > std::time::Duration::from_millis(900);
        if fresh {
            self.typeahead.0.clear();
        }
        self.typeahead.0.push_str(&rf_core::entry::fold_case(ch));
        self.typeahead.1 = now;
        let needle = self.typeahead.0.clone();
        // Repeating one letter cycles through matches; otherwise search from the cursor.
        let single_repeat = needle.chars().count() > 1 && needle.chars().all(|c| Some(c) == needle.chars().next());
        let needle = if single_repeat { needle.chars().next().unwrap().to_string() } else { needle };
        let n = self.visible.len();
        let start = match self.cursor {
            Some(c) if fresh || single_repeat => c + 1,
            Some(c) => c,
            None => 0,
        };
        for k in 0..n {
            let vi = (start + k) % n;
            let name = rf_core::entry::fold_case(self.entries[self.visible[vi] as usize].shown());
            if name.starts_with(&needle) {
                self.select_only(vi);
                let row = self.scroll_row(vi);
                self.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
                cx.notify();
                cx.stop_propagation();
                return;
            }
        }
    }

    fn drop_target_row(&self, ei: u32) -> Option<PathBuf> {
        // `ei` was captured at render time; the listing may have changed since.
        let e = self.entries.get(ei as usize)?;
        if e.is_dir() { self.path_of(ei) } else { None }
    }

    pub fn selection_paths(&self) -> Vec<PathBuf> {
        let mut v: Vec<u32> = self.selected.iter().copied().collect();
        v.sort_unstable();
        v.into_iter().filter_map(|i| self.path_of(i)).collect()
    }

    /// The selection, each with whether it is a folder (no disk access). A macOS package is not a
    /// folder here: a dialog picks an .app as a file, as Finder's Open panel does.
    pub fn selection_with_kind(&self) -> Vec<(PathBuf, bool)> {
        let mut v: Vec<u32> = self.selected.iter().copied().collect();
        v.sort_unstable();
        v.into_iter()
            .filter_map(|i| {
                let e = &self.entries[i as usize];
                self.path_of(i).map(|p| (p, e.is_dir() && !e.is_package()))
            })
            .collect()
    }

    pub fn item_count(&self, cx: &App) -> usize {
        if self.location() == &Location::RecycleBin && let Some(view) = &self.recycle {
            return view.read(cx).visible_count();
        }
        self.visible.len()
    }

    pub fn selection_summary(&self) -> (usize, u64, bool) {
        self.selected.summary(&self.entries, self.entries_gen)
    }

    /// Folders whose size was measured carry it in their entry, so sorting by Size puts them
    /// among the files by their real size. Returns whether anything changed.
    fn apply_dir_sizes(&mut self, on_disk: bool) -> bool {
        if self.folder_sizes.is_empty() {
            return false;
        }
        self.size_indices.clear();
        let mut changed = false;
        for i in 0..self.entries.len() {
            if !self.entries[i].is_dir() {
                continue;
            }
            let Some(p) = self.path_of(i as u32) else { continue };
            if self.folder_sizes.contains_key(&p) {
                self.size_indices.insert(p.clone(), i as u32);
            }
            if let Some(DirSize::Done(s)) = self.folder_sizes.get(&p) {
                let b = DirSize::bytes(*s, on_disk);
                if self.entries[i].size != b {
                    Arc::make_mut(&mut self.entries)[i].size = b;
                    self.entries_gen += 1;
                    changed = true;
                }
            }
        }
        changed
    }

    /// Re-sorts when measured folder sizes changed what a Size sort shows.
    fn resort_for_sizes(&mut self, cx: &mut Context<Self>) {
        let on_disk = cx.global::<crate::settings::Settings>().folder_size_on_disk;
        self.size_on_disk = Some(on_disk);
        if self.apply_dir_sizes(on_disk) && (self.sort.key == SortKey::Size || self.group == GroupBy::Size) {
            self.request_view(cx);
        }
    }

    /// Narrow panes (dual pane, small windows) drop columns: Type first, then Date.
    /// Size of folder `p` as far as known; asks for it when it was never requested. Requests of
    /// one frame start together as one batch (all folders walk in parallel, each shows up as soon
    /// as it is done; running totals in between).
    fn folder_size(&mut self, p: PathBuf, cx: &mut Context<Self>) -> DirSize {
        if let Some(v) = self.folder_sizes.get(&p) {
            return *v;
        }
        self.folder_sizes.insert(p.clone(), DirSize::Partial(0));
        if self.size_queue.is_empty() {
            let this = cx.entity().downgrade();
            cx.defer(move |cx| {
                let _ = this.update(cx, |v, cx| v.start_size_batch(cx));
            });
        }
        let seed = rf_mac::foldersize::shared_cache().estimate(&p);
        self.size_queue.push(p);
        seed.map(DirSize::Done).unwrap_or(DirSize::Partial(0))
    }

    fn start_size_batch(&mut self, cx: &mut Context<Self>) {
        let dirs = std::mem::take(&mut self.size_queue);
        if dirs.is_empty() {
            return;
        }
        self.run_size_batch(dirs, false, cx);
    }

    fn run_size_batch(&mut self, dirs: Vec<PathBuf>, prefetch: bool, cx: &mut Context<Self>) {
        use rf_mac::foldersize::SizeBatch;
        let batch = if prefetch { SizeBatch::prefetch(dirs.clone()) } else { SizeBatch::start(dirs.clone()) };
        self.size_batches.push((batch, dirs));
        if self.size_polling {
            return;
        }
        self.size_polling = true;
        cx.spawn(async move |this, cx| {
            // quick first look (small folders and cache hits are done within milliseconds),
            // then running totals ten times a second
            let mut wait = std::time::Duration::from_millis(15);
            loop {
                cx.background_executor().timer(wait).await;
                wait = std::time::Duration::from_millis(100);
                let more = this
                    .update(cx, |v, cx| {
                        let mut changed = false;
                        let mut completed = Vec::new();
                        // Sample completion before reading slots. A worker can finish
                        // between the last slot read and removal from this list.
                        v.size_batches.retain(|(b, dirs)| {
                            let finished = b.finished();
                            for (i, d) in dirs.iter().enumerate() {
                                let now = DirSize::from(b.state(i));
                                if v.folder_sizes.get(d) != Some(&now) {
                                    if let DirSize::Done(size) = now { completed.push((d.clone(), size)); }
                                    v.folder_sizes.insert(d.clone(), now);
                                    changed = true;
                                }
                            }
                            !finished
                        });
                        if changed {
                            let disk = cx.global::<crate::settings::Settings>().folder_size_on_disk;
                            let mut dirty = false;
                            for (path, size) in completed {
                                let Some(&i) = v.size_indices.get(&path) else { continue };
                                if v.path_of(i).as_ref() != Some(&path) { continue; }
                                let bytes = DirSize::bytes(size, disk);
                                if v.entries[i as usize].size != bytes {
                                    Arc::make_mut(&mut v.entries)[i as usize].size = bytes;
                                    dirty = true;
                                }
                            }
                            if dirty {
                                v.selected.invalidate_sizes();
                                // Measurements do not invalidate name/date order or
                                // a running background filter on the same listing.
                                if v.sort.key == SortKey::Size || v.group == GroupBy::Size {
                                    v.entries_gen += 1;
                                    v.request_view(cx);
                                } else if v.sorted_cache.as_ref().is_some_and(|(s, _, _)| s.key == SortKey::Size) {
                                    v.sorted_cache = None;
                                }
                            }
                            cx.notify();
                        }
                        let more = !v.size_batches.is_empty();
                        v.size_polling = more;
                        more
                    })
                    .unwrap_or(false);
                if !more {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn table_width(&self) -> f32 {
        (f32::from(self.content_width) - 20. - self.gutter()).max(320.)
    }

    fn type_col_w(&self, cx: &App) -> Pixels {
        if self.is_search() {
            if let Some(r) = self.location_ratio { return px((r * self.table_width()).round().max(auto_cols::MIN_COL_PX)); }
            // location shares the remaining width proportionally with the name
            let c = &cx.global::<crate::settings::Settings>().columns;
            let w = self.col_widths(cx);
            let taken = (if c.modified { w[0] } else { 0. }) + (if c.size { w[3] } else { 0. });
            let free = (self.table_width() - taken).max(0.);
            px((free * 0.45).round().max(160.))
        } else {
            px(self.col_widths(cx)[2])
        }
    }

    /// Results from many folders (search, tag): entries carry their own parent folder.
    pub fn is_search(&self) -> bool {
        matches!(self.location(), Location::Search { .. } | Location::Tag(_))
    }

    /// Folder containing entry `ei` (differs per entry in search results).
    pub(crate) fn parent_of(&self, ei: u32) -> Option<&std::path::Path> {
        match self.parents.get(ei as usize) {
            Some(p) => Some(p),
            None => self.location().path(),
        }
    }

    pub(crate) fn path_of(&self, ei: u32) -> Option<PathBuf> {
        Some(self.parent_of(ei)?.join(&*self.entries.get(ei as usize)?.name))
    }

    pub(crate) fn places_pinned_paths(&self, cx: &App) -> Vec<PathBuf> {
        self.places.read(cx).pinned.iter().map(|p| p.path.clone()).collect()
    }

    pub(crate) fn refresh_places(&self, cx: &mut Context<Self>) {
        self.places.update(cx, |p, cx| p.refresh(cx));
    }

    /// Item shown in the preview pane.
    pub fn preview_target(&self) -> Option<(PathBuf, Entry)> {
        let ei = self.cursor_entry()?;
        let e = self.entries.get(ei as usize)?;
        Some((self.path_of(ei)?, e.clone()))
    }

    pub(crate) fn entry(&self, ei: u32) -> &Entry {
        &self.entries[ei as usize]
    }

    /// Entry under the keyboard cursor, or the single selected entry.
    pub(crate) fn cursor_entry(&self) -> Option<u32> {
        self.cursor
            .and_then(|c| self.visible.get(c).copied())
            .filter(|ei| self.selected.contains(ei))
            .or_else(|| (self.selected.len() == 1).then(|| *self.selected.iter().next().unwrap()))
    }

    pub(crate) fn set_renaming(
        &mut self,
        r: Option<(u32, Entity<gpui_kit::component::input::InputState>)>,
        sub: Option<Subscription>,
    ) {
        self.renaming = r;
        self._rename_sub = sub;
    }

    /// Select these names (in the current folder) as soon as they're listed: a paste or a copy
    /// into this folder shows what arrived, like Explorer does.
    pub(crate) fn select_when_listed(&mut self, names: Vec<String>, cx: &mut Context<Self>) {
        if names.is_empty() {
            return;
        }
        self.reselect_many = Some((names, Instant::now() + std::time::Duration::from_secs(6)));
        if !self.loading {
            self.apply_reselect(cx);
        }
        if self.reselect_many.is_some() {
            self.soft_reload(cx);
        }
    }

    pub(crate) fn set_reselect(&mut self, name: String) {
        self.reselect = Some(name);
    }

    /// Selects `name` and scrolls to it: now when the folder is listed, or once it is.
    pub(crate) fn select_now(&mut self, name: String, cx: &mut Context<Self>) {
        self.reselect = Some(name);
        if !self.loading {
            self.apply_reselect(cx);
        }
        cx.notify();
    }

    pub(crate) fn clear_reselect(&mut self) {
        self.reselect = None;
        self.reselect_many = None;
        self.rename_after_load = false;
    }

    /// A rename is being carried out: the row of `old` shows `new` until the listing has the new name (see `renamed`).
    pub(crate) fn show_renamed(&mut self, old: &str, new: &str) {
        self.renamed = Some((old.into(), new.into()));
    }

    /// A rename did not happen (the answer was no, the name was taken, the system refused): the row shows its own name again.
    pub(crate) fn rename_failed(&mut self, cx: &mut Context<Self>) {
        self.clear_reselect();
        if self.renamed.take().is_some() {
            cx.notify();
        }
    }


    pub(crate) fn request_rename(&mut self) {
        self.pending_rename = true;
    }

    /// A new item was created; select it and start rename as soon as the watcher lists it.
    pub(crate) fn expect_new_item(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        if let Some(n) = name {
            self.reselect = Some(n);
            self.rename_after_load = true;
            self.soft_reload(cx);
        }
    }

    fn on_row_right_down(&mut self, vi: usize, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        window.focus(&self.focus, cx);
        if let Some(&ei) = self.visible.get(vi) {
            if !self.selected.contains(&ei) {
                self.select_only(vi);
            }
        }
        cx.notify();
        self.show_context_menu(false, window, cx);
    }

    // ---------- opening ----------

    fn open_entry(&mut self, ei: u32, cx: &mut Context<Self>) {
        let Some(path) = self.path_of(ei) else { return };
        let e = &self.entries[ei as usize];
        let is_dmg = path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("dmg"));
        if !e.is_dir() && !is_dmg && rf_archive::is_supported(&path) && path.is_file() {
            cx.defer(move |cx| {
                if let Some(handle) = cx.active_window() {
                    let _ = handle.update(cx, |_, window, cx| crate::status_center::extract_dialog(path, window, cx));
                }
            });
            return;
        }
        // A macOS package is one item: an application is launched (LaunchServices), any other
        // package opens in its application. Its insides are reached with "Show Package Contents".
        let package = e.is_package();
        if package {
            open_in_background(path, cx);
            return;
        }
        if e.link && !e.is_dir() {
            let p = path.clone();
            let directory = cx.background_spawn(async move {
                std::fs::metadata(&p).is_ok_and(|m| m.is_dir())
                    && !p.canonicalize().ok().and_then(|p| p.file_name().map(|n| rf_core::is_package_name(&n.to_string_lossy()))).unwrap_or(false)
            });
            let location = self.location().clone();
            cx.spawn(async move |this, cx| {
                let dir = directory.await;
                let _ = this.update(cx, |v, cx| {
                    if v.location() != &location { return; }
                    if dir { v.navigate(Location::Path(path), cx); } else { open_in_background(path, cx); }
                });
            }).detach();
            return;
        }
        if e.is_dir() {
            if cx.global::<crate::settings::Settings>().open_folders_in_new_tab {
                cx.emit(FolderEvent::OpenInNewTab(Location::Path(path)));
            } else {
                self.navigate(Location::Path(path), cx);
            }
        } else {
            if !e.is_dir() && rf_mac::shell::is_alias_file(&path) {
                let p = path.clone();
                let resolved = cx.background_spawn(async move {
                    rf_mac::shell::resolve_alias(&p).map(|target| {
                        let is_dir = std::fs::metadata(&target).is_ok_and(|m| m.is_dir())
                            && !target.file_name().is_some_and(|n| rf_core::is_package_name(&n.to_string_lossy()));
                        (target, is_dir)
                    })
                });
                let location = self.location().clone();
                cx.spawn(async move |this, cx| {
                    let res = resolved.await;
                    let _ = this.update(cx, |v, cx| {
                        if v.location() != &location {
                            return;
                        }
                        if let Some((target, true)) = res {
                            if cx.global::<crate::settings::Settings>().open_folders_in_new_tab {
                                cx.emit(FolderEvent::OpenInNewTab(Location::Path(target)));
                            } else {
                                v.navigate(Location::Path(target), cx);
                            }
                        } else {
                            open_in_background(path, cx);
                        }
                    });
                })
                .detach();
                return;
            }
            if matches!(self.location(), Location::Home) {
                open_file_in_background(path.clone(), cx);
                crate::places::record_access_delayed(path, std::time::Duration::from_secs(3), cx);
            } else {
                open_in_background(path, cx);
            }
        }
    }

    pub fn open_selected(&mut self, cx: &mut Context<Self>) {
        let sel: Vec<u32> = match self.cursor.and_then(|c| self.visible.get(c)).copied() {
            Some(c) if self.selected.len() <= 1 => vec![c],
            _ => self.selected.iter().copied().collect(),
        };
        if sel.len() == 1 {
            self.open_entry(sel[0], cx);
        } else {
            let mut in_archive = Vec::new();
            for i in sel {
                // packages are single items too: several selected applications all launch
                if !self.entries[i as usize].is_dir() || self.entries[i as usize].is_package() {
                    if let Some(p) = self.path_of(i) {
                        if crate::nav_touch::may_hold_archive(&p) && !p.exists() && crate::archive_view::split(&p).is_some() {
                            // extracted together, one Status Center entry
                            in_archive.push(p);
                        } else {
                            open_in_background(p, cx);
                        }
                    }
                }
            }
            crate::archive_view::open_items(cx, in_archive);
        }
    }

    // ---------- rendering ----------

    /// Relative column ratios (modified, created, type, size, tags, git, sync, commit[0..4]):
    /// the live drag ratios if active, else Settings.
    fn col_ratios(&self, cx: &App) -> [f64; 11] {
        self.col_live.unwrap_or_else(|| {
            let c = &cx.global::<crate::settings::Settings>().columns;
            let (a, b, g) = (c.width_ratios, c.extra_ratios, c.git_ratios);
            [a[0], a[1], a[2], a[3], b[0], b[1], b[2], g[0], g[1], g[2], g[3]]
        })
    }

    /// Column widths in pixels for the current pane width, resolved from relative ratios
    /// (`auto_cols.rs` keeps a minimum readability floor for untouched automatic columns on narrow panes).
    fn col_widths(&self, cx: &App) -> [f32; 11] {
        self.auto_cols.resolve(self.col_ratios(cx), self.table_width())
    }

    /// Which Details columns show: the ones turned on that make sense here (git inside a
    /// repository, sync with cloud files, location in search), then as many as fit the pane
    /// in priority order — the name column keeps at least 180 px.
    fn visible_cols(&self, cx: &App) -> Cols {
        let c = &cx.global::<crate::settings::Settings>().columns;
        const PINNED: u32 = 0x80000;
        let cloud = c.sync && self.location().path().is_some() && {
            match self.cloud_cache.get() {
                Some((g, any)) if g == self.entries_gen => any,
                _ => {
                    let any = self.entries.iter().any(|e| e.is_cloud_placeholder() || e.attrs & PINNED != 0);
                    self.cloud_cache.set(Some((self.entries_gen, any)));
                    any
                }
            }
        };
        let w = self.col_widths(cx);
        // the property columns the user added are placed first: the fixed columns share what is left
        let mut free = f32::from(self.content_width) - 180. - 24. - self.gutter();
        let mut take = |want: bool, width: f32| -> bool {
            if want && width <= free {
                free -= width;
                true
            } else {
                false
            }
        };
        let size = take(c.size, w[3]);
        let modified = take(c.modified, w[0]);
        let kind = take(c.kind, f32::from(self.type_col_w(cx)));
        let git = take(c.git && self.git.is_some(), w[5]);
        // (the tag column only where an item has a tag, as the Git column only inside a repository)
        let tags = take(c.tags && !self.is_search() && self.auto_cols.tags_any, w[4]);
        let sync = take(cloud, w[6]);
        let created = take(c.created && !self.is_search(), w[1]);
        let repo = self.git.is_some() && !self.is_search();
        let message = take(c.git_message && repo, w[7]);
        let date = take(c.git_date && repo, w[9]);
        let author = take(c.git_author && repo, w[8]);
        let hash = take(c.git_hash && repo, w[10]);
        Cols { modified, created, kind, size, tags, git, sync, commit: [message, author, date, hash] }
    }

    /// Width the visible Details columns leave unused (what [`Self::visible_cols`] still had free).
    fn spare_width(&self, cx: &App) -> f32 {
        let vis = self.visible_cols(cx);
        let w = self.col_widths(cx);
        let mut used = 0.;
        for (on, width) in [(vis.modified, w[0]), (vis.created, w[1]), (vis.size, w[3]), (vis.tags, w[4]), (vis.git, w[5]), (vis.sync, w[6])] {
            if on {
                used += width;
            }
        }
        if vis.kind {
            used += f32::from(self.type_col_w(cx));
        }
        for (i, on) in vis.commit.iter().enumerate() {
            if *on {
                used += w[7 + i];
            }
        }
        (f32::from(self.content_width) - 180. - 24. - self.gutter() - used).max(0.)
    }

    // Fixed columns in paint order. None denotes the first property column.
    fn resize_boundary(&mut self, right: Option<usize>, prop_width: f32, wanted: f32, cx: &mut Context<Self>) -> f32 {
        let v = self.visible_cols(cx);
        let order = [(4,v.tags),(5,v.git),(6,v.sync),(7,v.commit[0]),(8,v.commit[1]),
            (9,v.commit[2]),(10,v.commit[3]),(0,v.modified),(1,v.created),(2,v.kind),(3,v.size)];
        let left = order.into_iter().take_while(|(i,_)| Some(*i) != right)
            .filter_map(|(i,on)| on.then_some(i)).last();
        let mut widths = self.col_widths(cx);
        widths[2] = f32::from(self.type_col_w(cx));
        let current = match right {
            Some(i) => widths[i],
            None => prop_width,
        };
        let table = self.table_width();
        let delta = auto_cols::boundary_delta(current, left.map(|i| widths[i]), self.spare_width(cx), wanted, table);
        if delta == 0. { return 0.; }
        let mut ratios = self.col_ratios(cx);
        if self.is_search() && v.kind { self.location_ratio = Some(widths[2] / table); }
        for (i, change) in [(left, -delta), (right, delta)] {
            let Some(i) = i else { continue };
            if i == 2 && self.is_search() {
                self.location_ratio = Some((widths[i] + change) / table);
            } else {
                ratios[i] = auto_cols::kept_ratio(i, widths[i] + change, table);
                self.col_dragged |= 1 << i;
            }
        }
        if self.col_dragged != 0 {
            self.col_live = Some(ratios);
            self.schedule_col_save(cx);
        }
        cx.notify();
        delta
    }

    fn render_header(&self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let w = self.col_widths(cx);
        let search = self.is_search();
        // Each handle transfers width across one visible boundary.
        let handle = |ix: usize, cx: &mut Context<Self>| {
            div()
                .id(("col-resize", ix))
                .absolute()
                .left(px(-4.))
                .top_0()
                .h_full()
                .w(px(8.))
                .cursor_col_resize()
                .child(div().mx_auto().w(px(1.)).h_full().bg(p.divider))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        if ev.click_count >= 2 {
                            // a double click on the edge gives the column its own width back (as Explorer fits a column there)
                            this.reset_col_width(ix, cx);
                            return;
                        }
                        let cur = if ix == 2 { f32::from(this.type_col_w(cx)) } else { this.col_widths(cx)[ix] };
                        this.col_drag = Some((ix, f32::from(ev.position.x), cur));
                    }),
                )
                .on_drag(ColumnResize, |_, _, _, cx| cx.new(|_| ColumnGhost))
        };
        let vis = self.visible_cols(cx);
        let (show_tags, show_git, show_sync) = (vis.tags, vis.git, vis.sync);
        // columns that don't sort: plain label + resize handle
        let plain = |id: &'static str, label: &'static str, width: f32| {
            h_flex()
                .id(id)
                .h_full()
                .px_2()
                .items_center()
                .w(px(width))
                .flex_shrink_0()
                .overflow_hidden()
                .text_color(p.text_secondary)
                .child(div().min_w_0().whitespace_nowrap().overflow_hidden().text_ellipsis().child(label))
                .relative()
        };
        let col = |id: &'static str, label: &'static str, key: SortKey, w: Option<Pixels>, right: bool, cx: &mut Context<Self>| {
            let active = self.sort.key == key;
            let arrow = if self.sort.dir == SortDir::Asc { L::ChevronUp } else { L::ChevronDown };
            let mut d = h_flex()
                .id(id)
                .h_full()
                .px_2()
                .gap_1()
                .items_center()
                .rounded(theme::RADIUS_SM)
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .text_color(if active { p.text } else { p.text_secondary })
                .when(right, |d| d.justify_end())
                .overflow_hidden()
                .child(div().min_w_0().whitespace_nowrap().overflow_hidden().text_ellipsis().child(label))
                .when(active, |d| d.child(self.sort_arrow(key, arrow, p)))
                .on_click(cx.listener(move |this, _, _, cx| this.set_sort(key, cx)));
            d = match w {
                Some(w) => d.w(w).flex_shrink_0(),
                None => d.flex_1().min_w(px(120.)),
            };
            d
        };
        let checkboxes = cx.global::<crate::settings::Settings>().show_checkboxes;
        let all_selected = checkboxes && !self.visible.is_empty() && self.selected.len() == self.visible.len();
        h_flex()
            .h(px(30.))
            .pl(px(10.))
            .pr(px(10. + self.gutter()))
            .overflow_hidden()
            .text_xs()
            .border_b_1()
            .border_color(p.divider)
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<ColumnResize>, _, cx| {
                let Some((ix, sx, sw)) = this.col_drag else { return };
                this.resize_boundary(Some(ix), 0., sw - (f32::from(e.event.position.x) - sx), cx);
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, ev: &MouseDownEvent, window, cx| this.show_header_menu(ev.position, window, cx)))
            .when(checkboxes, |d| {
                d.child(
                    div()
                        .id("h-select-all")
                        .ml(px(1.))
                        .mr(px(8.))
                        .size(px(14.))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(crate::theme::RADIUS_THUMB)
                        .border_1()
                        .cursor_pointer()
                        .when(all_selected, |b| {
                            b.border_color(p.accent).bg(p.accent).child(
                                Icon::new(L::Check).size(px(10.)).text_color(p.accent_text),
                            )
                        })
                        .when(!all_selected, |b| {
                            b.border_color(p.text_tertiary).hover(|s| s.border_color(p.accent))
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.visible.is_empty() && this.selected.len() == this.visible.len() {
                                this.select_no_items(cx);
                            } else {
                                this.select_all_items(cx);
                            }
                        })),
                )
            })
            .child(col("h-name", t!("Ad"), SortKey::Name, None, false, cx).when(checkboxes, |d| d.pl(px(8.))))
            .children(show_tags.then(|| self.sortx_header("h-tags", t!("Dosya etiketi"), w[4], SortKey::Tag, p, cx).child(handle(4, cx))))
            .children(show_git.then(|| plain("h-git", t!("Git durumu"), w[5]).child(handle(5, cx))))
            .children(show_sync.then(|| self.sortx_header("h-sync", t!("Eşitle"), w[6], SortKey::Sync, p, cx).child(handle(6, cx))))
            .children(vis.commit[0].then(|| plain("h-gmsg", t!("Son commit mesajı"), w[7]).child(handle(7, cx))))
            .children(vis.commit[1].then(|| plain("h-gauth", t!("Commit yazarı"), w[8]).child(handle(8, cx))))
            .children(vis.commit[2].then(|| plain("h-gdate", t!("Commit tarihi"), w[9]).child(handle(9, cx))))
            .children(vis.commit[3].then(|| plain("h-ghash", t!("Commit hash"), w[10]).child(handle(10, cx))))
            .children(vis.modified.then(|| {
                col("h-mod", t!("Değiştirme tarihi"), SortKey::Modified, Some(px(w[0])), false, cx).relative().child(handle(0, cx))
            }))
            .children(vis.created.then(|| {
                col("h-created", t!("Oluşturma tarihi"), SortKey::Created, Some(px(w[1])), false, cx).relative().child(handle(1, cx))
            }))
            .children(vis.kind.then(|| {
                // (in results from several folders this column is the folder, and it sorts by it)
                let c = col("h-type", if search { t!("Konum") } else { t!("Tür") }, if search { SortKey::Path } else { SortKey::Type }, Some(self.type_col_w(cx)), false, cx).relative();
                c.child(handle(2, cx))
            }))
            .children(vis.size.then(|| col("h-size", t!("Boyut"), SortKey::Size, Some(px(w[3])), true, cx).relative().child(handle(3, cx))))
    }

    fn store_col_ratio(c: &mut crate::settings::ColumnPrefs, ix: usize, ratio: f64) {
        match ix {
            0..=3 => c.width_ratios[ix] = ratio,
            4..=6 => c.extra_ratios[ix - 4] = ratio,
            _ => c.git_ratios[(ix - 7).min(3)] = ratio,
        }
    }

    /// The column at `ix` gets its default proportional ratio again (`auto_cols.rs`).
    fn reset_col_width(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.col_drag = None;
        if ix == 2 && self.is_search() { self.location_ratio = None; cx.notify(); return; }
        self.col_live = None;
        self.col_dragged = 0;
        self.col_save_gen += 1;
        let d = crate::settings::ColumnPrefs::default();
        let stock = match ix {
            0..=3 => d.width_ratios[ix],
            4..=6 => d.extra_ratios[ix - 4],
            _ => d.git_ratios[(ix - 7).min(3)],
        };
        crate::settings::update(cx, |s| Self::store_col_ratio(&mut s.columns, ix, stock));
        cx.notify();
    }

    /// Writes dragged column ratios to Settings once the drag pauses (a save per move would
    /// rewrite settings.toml dozens of times a second).
    fn schedule_col_save(&mut self, cx: &mut Context<Self>) {
        self.col_save_gen += 1;
        let generation = self.col_save_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
            let _ = this.update(cx, |v, cx| {
                if v.col_save_gen != generation {
                    return;
                }
                if let Some(ratios) = v.col_live.take() {
                    // Keep the pointer anchor across pauses until the next mouse-down.
                    // only the columns that were dragged: the others keep their stock ratios
                    let dragged = std::mem::take(&mut v.col_dragged);
                    crate::settings::update(cx, |s| {
                        for ix in (0..ratios.len()).filter(|ix| dragged & (1 << ix) != 0) {
                            Self::store_col_ratio(&mut s.columns, ix, ratios[ix]);
                        }
                    });
                }
            });
        })
        .detach();
    }

    fn render_rows(&mut self, range: std::ops::Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = Palette::for_window(window);
        let search_mode = self.is_search();
        let prefs = cx.global::<crate::settings::Settings>();
        let show_ext = prefs.show_extensions;
        let renamed = self.renamed.clone();
        let checkboxes = prefs.show_checkboxes;

        // folders inside an archive have no size of their own to measure
        let measurable = !self.location().path().is_some_and(crate::archive_view::is_browsable_path);
        let folder_sizes = prefs.calculate_folder_sizes;
        let on_disk = prefs.folder_size_on_disk;
        let vis = self.visible_cols(cx);
        let show_date = vis.modified;
        let show_created = vis.created;
        let show_type = vis.kind;
        let show_size = vis.size;
        let need_sizes = show_size || self.sort.key == SortKey::Size || self.group == GroupBy::Size;
        let type_w = self.type_col_w(cx);
        let cw = self.col_widths(cx);
        let grouped = self.grouped();
        let row_h = self.row_h();
        let (col_tags, col_git, col_sync) = (vis.tags, vis.git, vis.sync);
        // columns for Windows properties: None (and nothing else below runs) when the user has added none
        let mut out = Vec::with_capacity(range.len());
        for r in range {
            let vi = if grouped {
                match self.rows.get(r).cloned() {
                    Some(Row::Item(vi)) => vi,
                    Some(Row::Header(label, n)) => {
                        let folded = self.collapsed.contains(label.as_ref());
                        let key = label.to_string();
                        out.push(
                            h_flex()
                                .id(("grp", r))
                                .w_full()
                                .h(row_h)
                                .px_2()
                                .pt_2()
                                .gap_2()
                                .items_center()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text_secondary)
                                .cursor_pointer()
                                .hover(|s| s.text_color(p.text))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(&key, cx)))
                                .child({
                                    // Motion (T7): the group's chevron turns a quarter turn as it folds or unfolds; static otherwise.
                                    let turning = self.group_anim.as_ref().filter(|(group, _, _, at)| {
                                        crate::motion::on()
                                            && *group == label.as_ref()
                                            && crate::motion::fresh(at.elapsed(), crate::motion::MICRO + std::time::Duration::from_millis(50))
                                    });
                                    if let Some((_, serial, now_folded, _)) = turning {
                                        let quarter = std::f32::consts::FRAC_PI_2;
                                        let (serial, now_folded) = (*serial, *now_folded);
                                        Icon::new(L::ChevronRight)
                                            .size(px(12.))
                                            .with_animation(("grp-chev", serial), crate::motion::enter(crate::motion::MICRO), move |icon, t| {
                                                let angle = if now_folded { quarter * (1. - t) } else { quarter * t };
                                                icon.rotate(Radians(angle))
                                            })
                                            .into_any_element()
                                    } else {
                                        Icon::new(if folded { L::ChevronRight } else { L::ChevronDown }).size(px(12.)).into_any_element()
                                    }
                                })
                                .child(crate::i18n::td(&label))
                                .child(div().text_color(p.text_tertiary).child(format!("{n}")))
                                .child(div().flex_1().h(px(1.)).bg(p.divider))
                                .into_any_element(),
                        );
                        continue;
                    }
                    None => break,
                }
            } else {
                r
            };
            let Some(&ei) = self.visible.get(vi) else { break };
            // Queue visible paths before offscreen work. Keep the manual opt-out.
            let dir_path = (need_sizes && measurable && self.entries[ei as usize].is_dir()).then(|| self.path_of(ei)).flatten();
            let dir_size: Option<String> = dir_path.clone().and_then(|p| {
                if folder_sizes {
                    if !self.folder_sizes.contains_key(&p) {
                        self.size_indices.insert(p.clone(), ei);
                    }
                    Some(self.folder_size(p, cx).text(on_disk))
                } else {
                    self.folder_sizes.get(&p).map(|s| s.text(on_disk))
                }
            });
            let calc_link = dir_path.filter(|_| dir_size.is_none());
            let e = &self.entries[ei as usize];
            let selected = self.selected.contains(&ei);
            let is_cursor = self.cursor == Some(vi);
            let cat = icons::category(e);
            let dim = e.is_hidden() || e.is_cloud_placeholder();
            let name: SharedString = crate::rtl::display_text(&row_name(e, show_ext, renamed.as_ref())).into();
            // T4: the arrival (when this icon was just made by the pool) rides alongside so the row can fade it in.
            let mut icon_arrived = None;
            let shell_icon = self.parent_of(ei).and_then(|dir| {
                // The macOS Music directory uses the same stable asset as the sidebar.
                if e.is_dir() && !e.link && e.name.as_ref() == "Music"
                    && win11_kind_for_path(&dir.join(e.name.as_ref())) == "music"
                    && let Some(icon) = win11_icon("music")
                {
                    return Some(icon);
                }
                let (im, arrived) = self.images.update(cx, |c, cx| c.icon_arrived(dir, e, cx));
                icon_arrived = arrived;
                im
            });
            let git_state = self.git.as_ref().and_then(|g| rf_mac::git::state_for_child(g, self.parent_of(ei)?, &e.name));
            let git_cell = col_git.then(|| {
                let (label, color) = match git_state {
                    Some(st) => (git_label(st), git_style(st).1),
                    None => ("", p.text_secondary),
                };
                div().w(px(cw[5])).flex_shrink_0().px_2().text_color(color).whitespace_nowrap().overflow_hidden().text_ellipsis().child(label)
            });
            let git_badge = (!col_git).then_some(()).and(self.git.as_ref()).and_then(|g| {
                let dir = self.parent_of(ei)?;
                let st = rf_mac::git::state_for_child(g, dir, &e.name)?;
                let (letter, color) = git_style(st);
                Some(
                    div()
                        .flex_shrink_0()
                        .px_1()
                        .rounded(crate::theme::RADIUS_THUMB)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(letter),
                )
            });
            // commit columns: only for the current folder's own children
            let commit = vis
                .commit
                .iter()
                .any(|&b| b)
                .then_some(self.git_commits.as_ref())
                .flatten()
                .filter(|_| self.parent_of(ei) == self.location().path())
                .and_then(|m| m.get(&*e.name));
            let commit_cells: Vec<AnyElement> = (0..4)
                .filter(|&i| vis.commit[i])
                .map(|i| {
                    let text: String = match (i, commit) {
                        (_, None) => String::new(),
                        (0, Some(c)) => c.message.clone(),
                        (1, Some(c)) => c.author.clone(),
                        (2, Some(c)) => format::datetime(c.time_ms),
                        (_, Some(c)) => c.sha.clone(),
                    };
                    div()
                        .w(px(cw[7 + i]))
                        .flex_shrink_0()
                        .px_2()
                        .text_color(p.text_secondary)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(text)
                        .into_any_element()
                })
                .collect();
            let tag_cell = col_tags.then(|| {
                let store = &cx.global::<crate::tags::Tags>().0;
                let ids: Vec<u32> = self.path_of(ei).map(|path| store.tags_of(&path).to_vec()).unwrap_or_default();
                let mut cell = h_flex().w(px(cw[4])).flex_shrink_0().px_2().gap_1().items_center().overflow_hidden().text_color(p.text_secondary);
                for (i, id) in ids.iter().enumerate() {
                    if let Some(d) = store.def(*id) {
                        cell = cell.child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(crate::tags::color(d.color)));
                        if i == 0 {
                            cell = cell.child(div().whitespace_nowrap().overflow_hidden().text_ellipsis().child(crate::i18n::td(&d.name)));
                        }
                    }
                }
                cell
            });
            let tag_dots = (!col_tags).then_some(()).and(self.path_of(ei)).and_then(|path| {
                let store = &cx.global::<crate::tags::Tags>().0;
                let ids = store.tags_of(&path);
                (!ids.is_empty()).then(|| {
                    let mut row = h_flex().gap_0p5().flex_shrink_0();
                    for id in ids {
                        if let Some(d) = store.def(*id) {
                            row = row.child(div().size(px(8.)).rounded_full().bg(crate::tags::color(d.color)));
                        }
                    }
                    row
                })
            });
            // OneDrive & co. (Files' sync status): online-only = cloud (or pie progress while downloading), always kept here = check
            let item_path = self.path_of(ei);
            let dl_progress = item_path.as_deref().and_then(crate::cloud_dl::progress);
            let just_local = item_path.as_deref().is_some_and(crate::cloud_dl::recently_downloaded);
            let is_cloud = e.is_cloud_placeholder() && !just_local;
            let sync_cell = col_sync.then(|| {
                const PINNED: u32 = 0x80000;
                let tip: SharedString = if let Some(frac) = dl_progress {
                    match frac {
                        Some(f) => format!("{}%", (f * 100.0).round() as u32).into(),
                        None => t!("İndiriliyor…").into(),
                    }
                } else if is_cloud {
                    t!("Yalnızca çevrimiçi").into()
                } else if e.attrs & PINNED != 0 {
                    t!("Her zaman bu cihazda").into()
                } else {
                    t!("Bu cihazda kullanılabilir").into()
                };
                let badge: AnyElement = if let Some(frac) = dl_progress {
                    crate::cloud_dl::pie_icon(frac, p.accent, px(14.)).into_any_element()
                } else if is_cloud {
                    Icon::new(L::Cloud).size(px(14.)).text_color(p.accent).into_any_element()
                } else if e.attrs & PINNED != 0 {
                    Icon::new(L::CircleCheck).size(px(14.)).text_color(gpui_kit::rgb(0x2EA043)).into_any_element()
                } else {
                    Icon::new(L::CircleCheck).size(px(14.)).text_color(p.text_tertiary).into_any_element()
                };
                let dl_click_path = (is_cloud && dl_progress.is_none()).then(|| item_path.clone()).flatten();
                h_flex()
                    .id(("sync", vi))
                    .w(px(cw[6]))
                    .flex_shrink_0()
                    .px_2()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .when_some(dl_click_path, |d, p_dl| {
                        d.cursor_pointer().on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            crate::cloud_dl::download_only(p_dl.clone(), cx);
                        })
                    })
                    .child(badge)
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
            });
            let cloud_badge = if col_sync { None } else {
                const PINNED: u32 = 0x80000;
                if let Some(frac) = dl_progress {
                    let tip: SharedString = match frac {
                        Some(f) => format!("{}%", (f * 100.0).round() as u32).into(),
                        None => t!("İndiriliyor…").into(),
                    };
                    Some(
                        div()
                            .id(("cloud", vi))
                            .flex_shrink_0()
                            .px_1()
                            .child(crate::cloud_dl::pie_icon(frac, p.accent, px(14.)))
                            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx)),
                    )
                } else if is_cloud {
                    let dl_click_path = item_path.clone();
                    let tip = t!("Yalnızca çevrimiçi");
                    Some(
                        div()
                            .id(("cloud", vi))
                            .flex_shrink_0()
                            .px_1()
                            .when_some(dl_click_path, |d, p_dl| {
                                d.cursor_pointer().on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    cx.stop_propagation();
                                    crate::cloud_dl::download_only(p_dl.clone(), cx);
                                })
                            })
                            .child(Icon::new(L::Cloud).size(px(14.)).text_color(p.accent))
                            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx)),
                    )
                } else if e.attrs & PINNED != 0 {
                    let tip = t!("Her zaman bu cihazda");
                    Some(
                        div()
                            .id(("cloud", vi))
                            .flex_shrink_0()
                            .px_1()
                            .child(Icon::new(L::CircleCheck).size(px(14.)).text_color(gpui_kit::rgb(0x2EA043)))
                            .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx)),
                    )
                } else {
                    None
                }
            };
            let rename_input = self.renaming.as_ref().filter(|(i, _)| *i == ei).map(|(_, inp)| inp.clone());
            let is_renaming = rename_input.is_some();
            let name_el: AnyElement = match rename_input {
                Some(inp) => Self::rename_editor(inp, &p, cx),
                None => div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .when(dim, |d| d.opacity(0.6))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, _| this.name_hit = true))
                    .child(name)
                    .into_any_element(),
            };
            let row = h_flex()
                .id(("row", vi))
                .group("rowgrp")
                .h(row_h)
                .w_full()
                .px(px(4.))
                .rounded(theme::RADIUS_SM)
                .items_center()
                .text_sm()
                .relative()
                .when(selected, |d| d.bg(p.selection))
                .when(!selected, |d| d.hover(|s| s.bg(p.hover)))
                .when_some(self.arrived_flash_serial(&e.name), |d, serial| {
                    d.child(new_item_flash(serial, ei, theme::RADIUS_SM, p.accent))
                })
                .border_1()
                .border_color(if is_cursor && selected && self.selected.len() > 1 {
                    p.selection_border
                } else {
                    transparent_black()
                })
                .map(|row| self.interactive_file_row(row, vi, ei, &p, cx))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(120.))
                        .px_2()
                        .gap_2()
                        .items_center()
                        .overflow_hidden()
                        .when(checkboxes, |d| d.child(self.selection_checkbox(vi, ei, selected, &p, cx)))
                        .child(link_marked(
                            match &shell_icon {
                                Some(im) => icon_arrived_faded(im.clone(), icon_arrived, cat, p.dark, px(22.), crate::motion::MICRO),
                                None => Icon::new(icons::icon_for(cat))
                                    .size(px(22.))
                                    .flex_shrink_0()
                                    .text_color(theme::kind_color(cat, p.dark))
                                    .into_any_element(),
                            },
                            px(22.),
                            e.link,
                        ))
                        .child(name_el)
                        .when(!is_renaming, |d| {
                            d
                                // encrypted: an archive member that needs a password, or an EFS file
                                .children((e.attrs & rf_core::attrs::ENCRYPTED != 0).then(|| Icon::new(L::Lock).size(px(12.)).flex_shrink_0().text_color(p.text_secondary)))
                                .children(tag_dots)
                                .children(git_badge)
                                .child(div().flex_1())
                                .children(cloud_badge)
                        }),
                )
                .children(tag_cell)
                .children(git_cell)
                .children(sync_cell)
                .children(commit_cells)
                .children(show_date.then(|| {
                    div()
                        .w(px(cw[0]))
                        .flex_shrink_0()
                        .px_2()
                        .text_color(p.text_secondary)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(crate::i18n::modified_time(e.modified_ms))
                }))
                .children(show_created.then(|| {
                    div()
                        .w(px(cw[1]))
                        .flex_shrink_0()
                        .px_2()
                        .text_color(p.text_secondary)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(format::datetime(e.created_ms))
                }))
                .when(show_type, |row| row.child(
                    div()
                        .w(type_w)
                        .flex_shrink_0()
                        .px_2()
                        .text_color(p.text_secondary)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(if search_mode {
                            self.parent_of(ei).map(|d| d.to_string_lossy().into_owned()).unwrap_or_default()
                        } else {
                            icons::type_label(e)
                        }),
                ))
                .when(show_size, |row| {
                    let cell = div().w(px(cw[3])).flex_shrink_0().px_2().flex().justify_end().whitespace_nowrap().overflow_hidden();
                    let cell = match calc_link {
                        // "Boyutu hesapla": measures just this folder (doesn't select the row)
                        Some(dir) => cell.child(
                            div()
                                .id(("calc-size", vi))
                                .text_xs()
                                .text_color(p.text_tertiary)
                                .cursor_pointer()
                                .hover(|s| s.text_color(p.accent).underline())
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(t!("Boyutu hesapla"))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.size_indices.insert(dir.clone(), ei);
                                        this.folder_size(dir.clone(), cx);
                                        cx.notify();
                                    }),
                                ),
                        ),
                        None => {
                            let text = if !e.is_dir() { format::size(e.size) } else { dir_size.clone().unwrap_or_default() };
                            cell.text_color(p.text_secondary).child(text)
                        }
                    };
                    row.child(cell)
                });
            out.push(row.into_any_element());
        }
        if folder_sizes && measurable && need_sizes {
            self.prefetch_folder_sizes(cx);
        }
        out
    }

    fn render_details(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let count = self.visible.len();
        // Details and Grid get a scrollbar over the list (Columns has one list per column).
        let mut list_body = false;
        let body: AnyElement = if let Some(err) = &self.error {
            rise_in(empty_state(p, L::TriangleAlert, crate::i18n::td(err), t!("Klasör açılamadı")), "empty-in-err", self.generation)
        } else if count == 0 && self.loading && self.load_started.elapsed() >= SLOW_LOAD {
            rise_in(empty_state(p, L::LoaderCircle, t!("Yükleniyor…").to_string(), ""), "empty-in-load", self.generation)
        } else if count == 0 && !self.loading {
            if let Location::Search { root, query } = self.location().clone() {
                let full_disk = root == std::path::Path::new("/");
                rise_in(v_flex()
                    .flex_1().size_full().items_center().justify_center().gap_2()
                    .child(Icon::new(L::Search).size(px(40.)).text_color(p.text_tertiary))
                    .child(div().text_color(p.text_secondary).child(crate::i18n::tx("未找到相关文件", "No matching files found")))
                    .when(!full_disk, |d| d.child(
                        div().id("expand-search-all-disks").mt_2().px_3().py_1()
                            .rounded(theme::RADIUS_SM).text_sm().text_color(p.accent)
                            .cursor_pointer().hover(|s| s.bg(p.hover))
                            .child(crate::i18n::tx("扩展到全盘搜索 ↗", "Search all disks ↗"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.navigate(Location::Search { root: PathBuf::from("/"), query: query.clone() }, cx);
                            }))
                    )), "empty-in-search", self.generation)
            } else if self.filter.query.is_empty() {
                let removable = match self.location() {
                    Location::Path(path)
                        if self.entries.is_empty()
                            && path.parent().is_some()
                            && crate::archive_view::split(path).is_none() => Some(path.clone()),
                    _ => None,
                };
                rise_in(v_flex()
                    .flex_1().size_full().items_center().justify_center().gap_2()
                    .child(empty_folder_cat(p))
                    .child(div().text_color(p.text_secondary).child(t!("Bu klasör boş")))
                    .when_some(removable, |view, path| view.child(
                        div().id("delete-empty-folder")
                            .text_sm().text_color(gpui_kit::rgb(0x0078D4)).underline().cursor_pointer()
                            .child(t!("Bu klasör silinsin mi?"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                if matches!(this.location(), Location::Path(current) if current == &path)
                                    && std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_dir())
                                    && std::fs::read_dir(&path).is_ok_and(|mut entries| entries.next().is_none())
                                {
                                    this.delete_paths(vec![path.clone()], false, window, cx);
                                }
                            }))
                    )), "empty-in-folder", self.generation)
            } else {
                rise_in(empty_state(p, L::FolderOpen, t!("Eşleşen öğe yok").to_string(), ""), "empty-in-filter", self.generation)
            }
        } else if self.view_mode == ViewMode::Columns {
            self.render_columns(p, cx)
        } else if self.view_mode == ViewMode::Grid {
            let (cols, cell_width) = grid_layout(f32::from(self.content_width) - 12., f32::from(self.grid_tile_w()), f32::from(GRID_GAP));
            self.grid_cols = cols;
            self.grid_cell_width = px(cell_width);
            let rows = count.div_ceil(cols);
            list_body = true;
            uniform_list("grid", rows, cx.processor(|this, range, window, cx| this.render_grid_rows(range, window, cx)))
                .track_scroll(&self.scroll)
                .flex_1()
                .py_2()
                .px(px(6.))
                .into_any_element()
        } else {
            let n_rows = if self.grouped() { self.rows.len() } else { count };
            list_body = true;
            uniform_list("rows", n_rows, cx.processor(|this, range, window, cx| this.render_rows(range, window, cx)))
                .track_scroll(&self.scroll)
                .flex_1()
                .py_1()
                .pl(px(6.))
                .pr(px(6. + self.gutter()))
                .into_any_element()
        };
        let this = cx.entity();
        let width_probe = canvas(
            move |bounds, window, cx| {
                let changed = this.update(cx, |v, cx| {
                    let changed = v.content_width != bounds.size.width;
                    if changed {
                        v.content_width = bounds.size.width;
                        cx.notify();
                    }
                    changed
                });
                // Width-dependent layout (columns, grid) was built with the old width: redraw.
                if changed {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let header = (self.view_mode == ViewMode::Details).then(|| self.render_header(p, cx));
        v_flex()
            .size_full()
            .relative()
            .child(width_probe)
            .children(header)
            .child(
                div()
                    .id("rows-bg")
                    .flex_1()
                    .flex()
                    .flex_col()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                            window.focus(&this.focus, cx);
                            // Settings → "Double-click an empty area to go up": when both clicks were made on the empty area of
                            // this listing (a double click that opened this folder does not also leave it)
                            let double = ev.click_count == 2 && completes_double(this.first_click.as_ref(), this.load_serial, None);
                            this.first_click = (ev.click_count == 1).then(|| FirstClick { load: this.load_serial, name: None });
                            if double && cx.global::<crate::settings::Settings>().double_click_up {
                                this.up(cx);
                                return;
                            }
                            if !(ev.modifiers.control || ev.modifiers.shift) && !this.selected.is_empty() {
                                this.selected.clear();
                                cx.notify();
                            }
                            this.begin_marquee(ev);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _: &MouseDownEvent, window, cx| {
                            window.focus(&this.focus, cx);
                            this.selected.clear();
                            cx.notify();
                            this.show_context_menu(true, window, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                        if this.marquee.is_some() {
                            if ev.pressed_button == Some(MouseButton::Left) {
                                this.update_marquee(ev.position, cx);
                            } else {
                                this.marquee = None;
                                cx.notify();
                            }
                            return;
                        }
                        let _ = window;
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseUpEvent, _, cx| {
                            this.drag_origin = None;
                            if this.marquee.take().is_some() {
                                cx.notify();
                            }
                        }),
                    )
                    .relative()
                    .children(self.render_marquee(p))
                    // Ctrl and the wheel change the size of the items, as in Explorer (issue 62: "make sure that the mouse wheel can
                    // adjust the size as it is done in windows explorer"); heard before the list, which would scroll instead
                    .child({
                        let me = cx.entity().downgrade();
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                let me = me.clone();
                                window.on_mouse_event(move |ev: &ScrollWheelEvent, phase, _, cx| {
                                    if phase != DispatchPhase::Capture || !ev.modifiers.control || !bounds.contains(&ev.position) {
                                        return;
                                    }
                                    let dy = match ev.delta {
                                        ScrollDelta::Lines(p) => p.y * ZOOM_STEP,
                                        ScrollDelta::Pixels(p) => f32::from(p.y),
                                    };
                                    let _ = me.update(cx, |v, cx| {
                                        v.zoom_acc += dy;
                                        while v.zoom_acc >= ZOOM_STEP {
                                            v.zoom_acc -= ZOOM_STEP;
                                            v.zoom(1, cx);
                                        }
                                        while v.zoom_acc <= -ZOOM_STEP {
                                            v.zoom_acc += ZOOM_STEP;
                                            v.zoom(-1, cx);
                                        }
                                    });
                                    cx.stop_propagation();
                                });
                            },
                        )
                        .absolute()
                        .size_full()
                    })
                    .on_drag_move::<ExternalPaths>(cx.listener(|this, ev: &DragMoveEvent<ExternalPaths>, _, cx| {
                        // (only while the pointer is over the list: every listener hears every move, and the tree's or a tab's
                        // own effect must not be overwritten by the list's)
                        if ev.bounds.contains(&ev.event.position)
                            && let Some(dir) = this.current_dir()
                        {
                            show_drop_effect(ev.drag(cx).paths(), &dir);
                        }
                    }))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        if let Some(dir) = this.current_dir() {
                            this.drop_into(dir, paths, cx);
                        }
                    }))
                    .child(content_in(div().flex_1().min_h_0().flex().flex_col().child(body), self.content_epoch))
                    // last child: painted over the list, so its clicks and drags come first. Shown
                    // while scrolling and fading out after, like File Explorer's on Windows 11,
                    // so it doesn't sit over the right-aligned Size column
                    .when(list_body && cx.global::<crate::settings::Settings>().show_scrollbar, |d| {
                        d.child(Scrollbar::vertical(&self.scroll).id("list-scrollbar").mode(ScrollbarMode::Scrolling))
                    }),
            )
            .into_any_element()
    }

    // Recent is a virtual directory. Identity is the full path: two rows
    // can have the same basename and the system can reorder them at any time.
    fn sync_recent(&mut self, recent: &[places::Recent], cx: &mut Context<Self>) {
        let same = recent.len() == self.entries.len() && recent.iter().enumerate().all(|(i, r)| {
            self.parent_of(i as u32) == r.target.parent()
                && r.target.file_name().and_then(|n| n.to_str()) == Some(&*self.entries[i].name)
        });
        if same {
            if !self.visible.iter().copied().eq(0..recent.len() as u32) {
                self.visible = (0..recent.len() as u32).collect();
            }
            return;
        }
        let remap = |i: usize| {
            let path = self.path_of(i as u32)?;
            recent.iter().position(|r| r.target == path)
        };
        let selected = self.selected.iter().filter_map(|&i| remap(i as usize).map(|v| v as u32)).collect();
        let cursor = self.cursor.and_then(remap);
        let anchor = self.anchor.and_then(remap);
        let editing = self.renaming.as_ref().and_then(|(i, _)| remap(*i as usize));
        if let (Some((i, _)), Some(next)) = (&mut self.renaming, editing) {
            *i = next as u32;
        } else {
            self.set_renaming(None, None);
        }
        self.slow_click = None;
        self.first_click = None;
        self.selected = selected;
        self.cursor = cursor;
        self.anchor = anchor;
        self.entries = Arc::default();
        self.parents.clear();
        for r in recent {
            let name = r.target.file_name().unwrap().to_str().unwrap();
            let kind = if r.is_dir || rf_core::is_package_name(name) { rf_core::EntryKind::Dir } else { rf_core::EntryKind::File };
            Arc::make_mut(&mut self.entries).push(Entry::new(name, kind, 0, 0, 0, 0));
            self.parents.push(r.target.parent().unwrap().into());
        }
        self.visible = (0..recent.len() as u32).collect();
        self.entries_gen += 1;
        let generation = self.entries_gen;
        let paths: Vec<_> = recent.iter().map(|r| r.target.clone()).collect();
        let stats = cx.background_spawn(async move {
            paths.into_iter().map(|path| {
                rf_mac::listing::stat_entry(path.parent()?, path.file_name()?.to_str()?).ok().flatten()
            }).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let stats = stats.await;
            let _ = this.update(cx, |v, cx| {
                if !matches!(v.location(), Location::Home) || generation != v.entries_gen { return; }
                for (entry, actual) in Arc::make_mut(&mut v.entries).iter_mut().zip(stats) {
                    if let Some(actual) = actual.filter(|e| e.name == entry.name) { *entry = actual; }
                }
                v.entries_gen += 1;
                cx.notify();
            });
        }).detach();
    }

    fn render_home(&mut self, p: &Palette, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let native = crate::native_glass::attached(window);
        let card_radius = if native { theme::card_radius(crate::native_glass::window_corner(window)) } else { theme::RADIUS };
        let (reduce_transparency, increase_contrast) = if native {
            crate::native_glass::accessibility()
        } else {
            (false, false)
        };
        let glass_tiles = native && crate::native_glass::active_appearance(window)
            && !reduce_transparency && !increase_contrast
            && cx.global::<crate::settings::Settings>().glass_workspace_appearance
                == crate::settings::GlassWorkspaceAppearance::Clear;
        let places = self.places.read(cx);
        let prefs = cx.global::<crate::settings::Settings>();
        let known = rf_mac::known_folders();
        let pinned: Vec<places::Pinned> = prefs.quick_access.clone().unwrap_or_default().into_iter().map(|path| {
            let title = prefs.quick_access_labels.get(&path).cloned().unwrap_or_else(|| {
                known.iter().find(|(_, p)| p == &path).map(|(k, _)| places::known_title(*k, &path))
                    .unwrap_or_else(|| rf_core::history::display_name(&path))
            });
            places::Pinned { title, path, icon: L::Folder }
        }).collect();
        let drives = places.drives.clone();
        let (hidden, _cleared) = {
            let s = cx.global::<crate::settings::Settings>();
            (s.home_hidden.clone(), s.recent_cleared_ms)
        };
        let shown = |k: &str| !hidden.iter().any(|h| h == k);
        let mut recent = if shown("recent") { places::merged_recent(&places.recent, prefs) } else { Vec::new() };
        recent.retain(|r| r.target.is_absolute() && r.target.file_name().and_then(|n| n.to_str()).is_some());
        self.sync_recent(&recent, cx);
        let tile = |id: ElementId| {
            v_flex()
                .id(id)
                .p_3()
                .gap_2()
                .min_w_0()
                .rounded(card_radius)
                .bg(p.tile_bg)
                .cursor_pointer()
                .hover(|s| s.bg(p.tile_hover))
        };
        let card = |id: ElementId| tile(id).border_1().border_color(p.border);
        let section = |title: &'static str| div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title);

        // equal-width columns: a card alone on the last row is as wide as the others
        let avail = f32::from(self.content_width) - 48.; // p_6 on both sides
        let mut pinned_grid = div().grid().grid_cols(tile_cols(avail, 140., 220., 12.)).gap_3();
        for (i, f) in pinned.into_iter().enumerate() {
            let path = f.path.clone();
            let path_edit = f.path.clone();
            let path_del = f.path.clone();
            let cur_title = f.title.clone();
            let act_btn = |id: (&'static str, usize), ic: L, tip: &'static str| {
                div()
                    .id(id)
                    .size(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme::RADIUS_SM)
                    .text_color(p.text_secondary)
                    .hover(|s| s.bg(p.pressed).text_color(p.text))
                    .tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip).build(w, cx))
                    .child(Icon::new(ic).size(px(12.)))
            };
            let actions = h_flex()
                .gap_0p5()
                .invisible()
                .group_hover("pin-card", |s| s.visible())
                .child(act_btn(("pin-edit", i), L::Pencil, crate::i18n::tx("Yeniden adlandır", "Rename")).on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    let path_edit = path_edit.clone();
                    let cur_title = cur_title.clone();
                    crate::prompt::show(
                        crate::i18n::tx("Yeniden adlandır", "Rename"),
                        None,
                        Some((cur_title, String::new())),
                        vec![
                            crate::prompt::Button::cancel(),
                            crate::prompt::Button::new(t!("Tamam"), crate::prompt::Kind::Primary, move |text, _, cx| {
                                let name = text.unwrap_or_default().trim().to_string();
                                crate::settings::update(cx, |s| {
                                    if name.is_empty() {
                                        s.quick_access_labels.remove(&path_edit);
                                    } else {
                                        s.quick_access_labels.insert(path_edit.clone(), name);
                                    }
                                });
                                Ok(())
                            }),
                        ],
                        window,
                        cx,
                    );
                }))
                .child(act_btn(("pin-del", i), L::X, t!("Kaldır")).on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let path_del = path_del.clone();
                    crate::settings::update(cx, |s| {
                        let list = s.quick_access.get_or_insert_with(|| rf_mac::known_folders().into_iter().map(|(_, p)| p).collect());
                        list.retain(|p| *p != path_del);
                        s.quick_access_labels.remove(&path_del);
                    });
                }));
            let win11_kind: &'static str = win11_kind_for_path(&f.path);
            let card_icon = match win11_icon(win11_kind) {
                Some(im) => img(im).size(px(30.)).flex_shrink_0().into_any_element(),
                None => Icon::new(f.icon).size(px(28.)).text_color(p.accent).into_any_element(),
            };
            pinned_grid = pinned_grid.child(
                tile(("pin", i).into())
                    .when(native, |d| {
                        d.text_color(p.text)
                    })
                    .when(native && !glass_tiles, |d| {
                        let fill = Hsla { a: 1., ..p.card_bg };
                        d.bg(fill).hover(|s| s.bg(fill))
                    })
                    .when(glass_tiles, |d| {
                        let id = 0x8000_0000 | (crate::glass::key_of(&(cx.entity().entity_id().as_u64(), i)) as u32 & 0x7fff_ffff);
                        d.relative()
                            .bg(gpui_kit::transparent_black())
                            .hover(|s| s.bg(p.hover))
                            .child(crate::native_glass::surface(id, f64::from(f32::from(card_radius))))
                    })
                    .group("pin-card")
                    .child(
                        h_flex()
                            .w_full()
                            .justify_between()
                            .items_start()
                            .child(card_icon)
                            .child(actions),
                    )
                    .child(div().text_sm().overflow_hidden().text_ellipsis().whitespace_nowrap().child(f.title))
                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(Location::Path(path.clone()), cx))),
            );
        }

        let mut drive_grid = div().grid().grid_cols(tile_cols(avail, 240., 340., 12.)).gap_3();
        for (i, d) in drives.into_iter().enumerate() {
            let root = d.root.clone();
            let usage_root = d.root.clone();
            let frac = d.used_fraction();
            let bar_color = if frac > 0.9 { p.danger } else { p.accent };
            drive_grid = drive_grid.child(
                card(("drive", i).into())
                    .child(
                        h_flex()
                            .gap_3()
                            .items_center()
                            .child(Icon::new(places::drive_icon(&d)).size(px(28.)).text_color(p.text_secondary))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .gap_1()
                                    .child(div().text_sm().child(crate::places::drive_name(&d)))
                                    .child(
                                        div()
                                            .h(px(6.))
                                            .w_full()
                                            .rounded_full()
                                            .bg(p.pressed)
                                            .child(div().h_full().rounded_full().bg(bar_color).w(relative(frac))),
                                    )
                                    .child(div().text_xs().text_color(p.text_secondary).child(if d.total > 0 {
                                        format!("{} {} / {}", format::size(d.free), t!("boş"), format::size(d.total))
                                    } else {
                                        String::new()
                                    })),
                            )
                            // where the space goes, as its own tab (the card itself opens the drive)
                            .child(
                                div()
                                    .id(("drive-usage", i))
                                    .size(px(28.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(theme::RADIUS_SM)
                                    .hover(|s| s.bg(p.hover))
                                    .tooltip(|w, cx| gpui_kit::component::tooltip::Tooltip::new(t!("Disk kullanımını göster")).build(w, cx))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.stop_propagation();
                                        cx.emit(FolderEvent::OpenInNewTab(Location::DiskUsage(usage_root.clone())))
                                    }))
                                    .child(Icon::new(L::ChartPie).size(px(16.)).text_color(p.text_secondary)),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(Location::Path(root.clone()), cx))),
            );
        }


        let has_recent = !recent.is_empty() && shown("recent");
        let need_recent_fda = recent.is_empty() && shown("recent") && crate::background::full_disk_access(cx) == Some(false);
        let recent_table_w = (f32::from(self.content_width) - 48.).clamp(360., 1000.);
        let mut ratios = cx.global::<crate::settings::Settings>().columns.recent_ratios;
        for (ratio, live) in ratios.iter_mut().zip(self.recent_ratios) {
            *ratio = live.unwrap_or(*ratio);
        }
        let max_recent_col = (recent_table_w * 0.65).round().max(72.);
        let widths = ratios.map(|r| ((r.clamp(0.08, 0.65) as f32) * recent_table_w).round().clamp(72., max_recent_col));
        let [name_width, access_width] = widths.map(px);
        let handle = |ix: usize, cx: &mut Context<Self>| {
            div()
                .id(("recent-column-resize", ix))
                .absolute()
                .left(px(-10.))
                .top_0()
                .w(px(8.))
                .h_full()
                .cursor_col_resize()
                .child(div().mx_auto().w(px(1.)).h_full().bg(p.divider))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.recent_resize = Some(RecentColumnResize(ix, event.position.x, widths[ix]));
                }))
                .on_drag(RecentColumnResize(ix, px(0.), 0.), |_, _, _, cx| cx.new(|_| ColumnGhost))
        };
        let mut recent_list = v_flex().gap_1().w_full().max_w(px(1000.))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.selected.clear();
                this.cursor = None;
                this.anchor = None;
                cx.notify();
            }));
        if !recent.is_empty() {
            recent_list = recent_list.child(
                h_flex()
                    .h(px(28.))
                    .px_2()
                    .gap_3()
                    .items_center()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(p.text_secondary)
                    .border_b_1()
                    .border_color(p.divider)
                    .on_drag_move(cx.listener(|this, event: &DragMoveEvent<RecentColumnResize>, _, cx| {
                        let Some(RecentColumnResize(ix, start, width)) = this.recent_resize else { return };
                        let table_w = (f32::from(this.content_width) - 48.).clamp(360., 1000.);
                        let max_px = (table_w * 0.65).round().max(72.);
                        let delta = f32::from(event.event.position.x - start);
                        let delta = if ix == 0 { delta } else { -delta };
                        let new_px = (width + delta).round().clamp(72., max_px);
                        let ratio = (((f64::from(new_px) / f64::from(table_w)).clamp(0.08, 0.65) * 10_000.0).round()) / 10_000.0;
                        if this.recent_ratios[ix].is_some_and(|cur| (cur - ratio).abs() < 1e-6) {
                            return;
                        }
                        this.recent_ratios[ix] = Some(ratio);
                        this.recent_save_gen[ix] += 1;
                        let generation = this.recent_save_gen[ix];
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
                            let _ = this.update(cx, |this, cx| {
                                if this.recent_save_gen[ix] == generation {
                                    crate::settings::update(cx, |s| s.columns.recent_ratios[ix] = ratio);
                                    this.recent_ratios[ix] = None;
                                    cx.notify();
                                }
                            });
                        }).detach();
                        cx.notify();
                    }))
                    .child(div().w(px(20.)).flex_shrink_0())
                    .child(div().w(name_width).flex_shrink_0().child(t!("Ad")))
                    .child(div().flex_1().min_w_0().relative().child(div().overflow_hidden().text_ellipsis().whitespace_nowrap().child(t!("Konum"))).child(handle(0, cx)))
                    .child(div().w(access_width).flex_shrink_0().relative().text_right().child(t!("Erişim")).child(handle(1, cx))),
            );
        }
        let reveal = self.reveal_recent.take();
        let checkboxes = cx.global::<crate::settings::Settings>().show_checkboxes;
        for (i, r) in recent.into_iter().enumerate() {
            let ei = i as u32;
            let e = &self.entries[i];
            let selected = self.selected.contains(&ei);
            let editing = self.renaming.as_ref().filter(|(id, _)| *id == ei).map(|(_, input)| input.clone());
            let cat = icons::category(e);
            let shell_icon = r.target.parent().and_then(|dir| {
                let dir = dir.to_path_buf();
                self.images.update(cx, |c, cx| c.icon(&dir, e, cx))
            });
            let parent = r.target.parent().map(|path| {
                if let Some(root) = crate::places::icloud_drive_root() {
                    if let Ok(rest) = path.strip_prefix(root) {
                        return if rest.as_os_str().is_empty() { "iCloud 云盘".into() }
                            else { format!("iCloud 云盘/{}", rest.display()) };
                    }
                }
                path.to_string_lossy().into_owned()
            }).unwrap_or_default();
            let name = if let Some(input) = editing {
                Self::rename_editor(input, p, cx)
            } else {
                div().overflow_hidden().text_ellipsis().whitespace_nowrap()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, _| this.name_hit = true))
                    .child(row_name(e, cx.global::<crate::settings::Settings>().show_extensions, None))
                    .into_any_element()
            };
            recent_list = recent_list.child(
                h_flex()
                    .id(("recent", i))
                    .group("rowgrp")
                    .relative()
                    .when(reveal == Some(i), |row| {
                        let scroll = self.recent_scroll.clone();
                        row.child(canvas(move |bounds, window, _| {
                            let viewport = scroll.bounds();
                            let delta = (viewport.top() - bounds.top()).max(px(0.))
                                + (viewport.bottom() - bounds.bottom()).min(px(0.));
                            if delta != px(0.) {
                                let mut offset = scroll.offset();
                                offset.y += delta;
                                scroll.set_offset(offset);
                                window.request_animation_frame();
                            }
                        }, |_, _, _, _| {}).absolute().size_full())
                    })
                    .h(px(34.))
                    .px_2()
                    .gap_3()
                    .items_center()
                    .when(native, |d| d.rounded_full()).when(!native, |d| d.rounded(theme::RADIUS_SM))
                    .text_sm()
                    .when(selected, |d| d.bg(p.selection))
                    .when(!selected, |d| d.hover(|s| s.bg(p.hover)))
                    .map(|row| self.interactive_file_row(row, i, ei, p, cx))
                    .when(checkboxes, |d| d.child(self.selection_checkbox(i, ei, selected, p, cx)))
                    .child(match shell_icon {
                        Some(im) => img(im).size(px(20.)).flex_shrink_0().into_any_element(),
                        None => Icon::new(icons::icon_for(cat)).size(px(20.)).flex_shrink_0().text_color(theme::kind_color(cat, p.dark)).into_any_element(),
                    })
                    .child(div().w(name_width).flex_shrink_0().flex().items_center().child(name))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(p.text_tertiary)
                            .child(parent),
                    )
                    .child(
                        div()
                            .w(access_width)
                            .flex_shrink_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_right()
                            .text_color(p.text_secondary)
                            .child(format::datetime(r.used_ms)),
                    ),
            );
        }

        // the Home page measures its own width (the list's probe isn't drawn here)
        let this = cx.entity();
        let width_probe = canvas(
            move |bounds, window, cx| {
                let changed = this.update(cx, |v, cx| {
                    let changed = v.content_width != bounds.size.width;
                    if changed {
                        v.content_width = bounds.size.width;
                        cx.notify();
                    }
                    changed
                });
                if changed {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        div()
            .id("home")
            .track_scroll(&self.recent_scroll)
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _: &MouseUpEvent, _, _| this.drag_origin = None))
            .size_full()
            .relative()
            .overflow_y_scroll()
            .child(width_probe)
            .child({
                let body = v_flex()
                    .p_6()
                    .gap_4()
                    .when(shown("quick"), |d| {
                        d.child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(section(t!("Hızlı Erişim")))
                                .child(
                                    h_flex()
                                        .id("pin-add")
                                        .gap_1()
                                        .px_2()
                                        .py_0p5()
                                        .items_center()
                                        .rounded(theme::RADIUS_SM)
                                        .text_xs()
                                        .text_color(p.text_secondary)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(p.hover).text_color(p.text))
                                        .child(Icon::new(L::Plus).size(px(12.)))
                                        .child(crate::i18n::tx("Ekle", "Add"))
                                        .on_click(|_, _, cx| {
                                            let pick = cx.background_spawn(async {
                                                rf_mac::dialogs::pick("Quick Access", rf_mac::dialogs::Pick::Folder)
                                            });
                                            cx.spawn(async move |cx| {
                                                if let Some(folder) = pick.await {
                                                    let _ = cx.update(|cx| {
                                                        crate::settings::update(cx, |s| {
                                                            let list = s.quick_access.get_or_insert_with(|| rf_mac::known_folders().into_iter().map(|(_, p)| p).collect());
                                                            if !list.contains(&folder) {
                                                                list.push(folder);
                                                            }
                                                        });
                                                    });
                                                }
                                            })
                                            .detach();
                                        }),
                                ),
                        )
                        .child(pinned_grid)
                    })
                    .when(shown("drives"), |d| d.child(div().mt_2().child(section(t!("Birimler")))).child(drive_grid))
                    .when(need_recent_fda, |d| {
                        d.child(div().mt_2().child(section(t!("Son kullanılanlar"))))
                            .child(
                                h_flex()
                                    .id("recent-fda")
                                    .px_3()
                                    .py_2()
                                    .gap_2()
                                    .items_center()
                                    .rounded(theme::RADIUS)
                                    .bg(p.tile_bg)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(p.tile_hover))
                                    .child(Icon::new(L::ShieldCheck).size(px(16.)).text_color(p.accent))
                                    .child(div().text_sm().child(crate::i18n::tx("Tam Disk Erişimi ver", "Grant Full Disk Access")))
                                    .on_click(|_, _, _| rf_mac::open_full_disk_access_settings()),
                            )
                    })
                    .when(has_recent, |d| {
                        d.child(
                                h_flex().mt_2().max_w(px(900.)).items_center().child(section(t!("Son kullanılanlar"))),
                            )
                            .child(recent_list)
                    });
                // Motion (T5): the page fades in when it was navigated to. With the window's native glass the pinned
                // tiles host glass surfaces, which GPUI opacity does not fade (only their content would turn
                // translucent): the page is then drawn in its final state at once.
                if native { body.into_any_element() } else { content_in(body, self.content_epoch) }
            })
            .into_any_element()
    }
}

pub(crate) fn win11_kind_for_path(path: &std::path::Path) -> &'static str {
    static KNOWN: std::sync::OnceLock<Vec<(PathBuf, &'static str)>> = std::sync::OnceLock::new();
    let list = KNOWN.get_or_init(|| {
        let mut v = Vec::with_capacity(10);
        v.push((PathBuf::from("/Applications"), "apps"));
        if let Some(h) = dirs::home_dir() {
            v.push((h.join("Library/Mobile Documents/com~apple~CloudDocs"), "icloud"));
            v.push((h.join("Applications"), "apps"));
            v.push((h, "home"));
        }
        v.push((PathBuf::from("/"), "computer"));
        if let Some(d) = dirs::desktop_dir() { v.push((d, "desktop")); }
        if let Some(d) = dirs::download_dir() { v.push((d, "downloads")); }
        if let Some(d) = dirs::document_dir() { v.push((d, "documents")); }
        if let Some(d) = dirs::picture_dir() { v.push((d, "pictures")); }
        if let Some(d) = dirs::audio_dir() { v.push((d, "music")); }
        if let Some(d) = dirs::video_dir() { v.push((d, "videos")); }
        v
    });
    if let Some((_, k)) = list.iter().find(|(p, _)| p == path) {
        return k;
    }
    if path.file_name().and_then(|n| n.to_str()) == Some("此电脑") {
        return "computer";
    }
    "folder"
}

pub(crate) fn win11_icon(kind: &'static str) -> Option<std::sync::Arc<RenderImage>> {
    static WIN11_ICONS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<&'static str, Option<std::sync::Arc<RenderImage>>>>> =
        std::sync::OnceLock::new();
    let map = WIN11_ICONS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(kind)
        .or_insert_with(|| {
            rf_mac::file_icons::win11_quick_icon(kind).and_then(|b| crate::image_cache::to_render_image(&b))
        })
        .clone()
}

pub(crate) fn file_ext_icon(ext: &str) -> Option<std::sync::Arc<RenderImage>> {
    static EXT_ICONS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Option<std::sync::Arc<RenderImage>>>>> =
        std::sync::OnceLock::new();
    let map = EXT_ICONS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    let ext = ext.to_ascii_lowercase();
    if let Some(image) = guard.get(&ext) {
        return image.clone();
    }
    if guard.len() >= 256 {
        guard.clear();
    }
    guard
        .entry(ext.clone())
        .or_insert_with(|| {
            rf_mac::file_icons::icon_for_extension(&ext, 32).and_then(|b| crate::image_cache::to_render_image(&b))
        })
        .clone()
}

/// Columns for a row of equal cards: as many as fit at `min` width, but enough that none is
/// wider than `max` (all columns share the width evenly).
fn tile_cols(avail: f32, min: f32, max: f32, gap: f32) -> u16 {
    let fit = ((avail + gap) / (min + gap)).floor().max(1.);
    let need = ((avail + gap) / (max + gap)).ceil().max(1.);
    need.min(fit) as u16
}

#[cfg(test)]
mod tile_tests {
    use super::tile_cols;

    #[test]
    fn cards_stay_between_min_and_max_and_equal() {
        for avail in [300f32, 600., 893., 1000., 1400., 2000.] {
            for (min, max) in [(140f32, 220f32), (240., 340.)] {
                let n = tile_cols(avail, min, max, 12.) as f32;
                let w = (avail - 12. * (n - 1.)) / n;
                assert!(w <= max + 0.01 || n == 1., "{avail}: {n} cols of {w}");
                assert!(w >= min - 0.01 || n == 1., "{avail}: {n} cols of {w}");
            }
        }
        assert_eq!(tile_cols(100., 140., 220., 12.), 1); // narrow: one column
    }

    /// Grouping by year / month puts the newest first; a key the entry can't give (tag, folder)
    /// comes from the caller, and without it everything is one group.
    #[test]
    fn calendar_and_extra_groups() {
        use super::{GroupBy, Row, compute_view};
        use chrono::TimeZone;
        use rf_core::{Entry, EntryKind, entry::Filter, sort::SortSpec};
        let at = |y: i32, m: u32, d: u32| chrono::Local.with_ymd_and_hms(y, m, d, 12, 0, 0).unwrap().timestamp_millis();
        let entries = vec![
            Entry::new("eski.txt", EntryKind::File, 1, at(2024, 3, 5), 0, 0),
            Entry::new("yeni.txt", EntryKind::File, 1, at(2026, 11, 11), 0, 0),
            Entry::new("ekim.txt", EntryKind::File, 1, at(2026, 10, 2), 0, 0),
        ];
        let headers = |g: GroupBy, extra: super::Extra| -> Vec<(String, usize)> {
            compute_view(&entries, &Filter::default(), SortSpec::default(), g, extra)
                .rows
                .iter()
                .filter_map(|r| match r {
                    Row::Header(l, n) => Some((l.to_string(), *n)),
                    Row::Item(_) => None,
                })
                .collect()
        };
        assert_eq!(headers(GroupBy::Year, None), vec![("2026".to_string(), 2), ("2024".to_string(), 1)]);
        let months = headers(GroupBy::Month, None);
        assert_eq!(months.len(), 3);
        assert!(months[0].0.ends_with("2026") && months[1].0.ends_with("2026") && months[2].0.ends_with("2024"), "{months:?}");
        assert_ne!(months[0].0, months[1].0);
        assert_eq!(headers(GroupBy::Day, None).len(), 3);
        // the first entry has a tag, the others none
        let tag = |i: u32| if i == 0 { (0, "Kırmızı".to_string()) } else { (u32::MAX, "Etiketsiz".to_string()) };
        assert_eq!(headers(GroupBy::Tag, Some(&tag)), vec![("Kırmızı".to_string(), 1), ("Etiketsiz".to_string(), 2)]);
        assert_eq!(headers(GroupBy::Tag, None).len(), 1);
        // every group has an index of its own, kept in folder layouts
        for (i, (g, _)) in GroupBy::ALL.iter().enumerate() {
            assert_eq!((g.index() as usize, GroupBy::from_index(i as u8)), (i, *g));
        }
        assert_eq!(GroupBy::from_index(200), GroupBy::None);
    }

    #[test]
    fn search_names_stay_first_after_sorting() {
        use super::{GroupBy, compute_view_ranked};
        use rf_core::{Entry, EntryKind, entry::Filter, sort::{SortKey, SortSpec}};
        let entries = ["z.txt", "y.txt", "a.txt"].iter().enumerate()
            .map(|(i, name)| Entry::new(name, EntryKind::File, 3 - i as u64, 3 - i as i64, 0, 0))
            .collect::<Vec<_>>();
        for key in [SortKey::Name, SortKey::Size, SortKey::Modified] {
            let sort = SortSpec { key, ..Default::default() };
            let view = compute_view_ranked(&entries, &Filter::default(), sort, GroupBy::None, None, None, Some(2));
            assert_eq!(view.visible.len(), 3);
            assert_eq!(view.visible[2], 2);
            assert_eq!(view.row_of_vi, [1, 2, 4]);
            assert!(matches!(&view.rows[0], super::Row::Header(label, 2) if label.as_ref() == "按文件名匹配"));
            assert!(matches!(&view.rows[3], super::Row::Header(label, 1) if label.as_ref() == "按文件内容匹配"));
        }
    }

    /// Filtering the cached sort order gives exactly what sorting the filtered entries gives.
    #[test]
    fn filtering_the_sorted_order_matches_a_full_sort() {
        use super::{GroupBy, compute_view, view_from_sorted};
        use rf_core::{Entry, EntryKind, entry::Filter, sort::{SortKey, SortSpec}};
        let names = ["Rapor 10.pdf", "rapor 2.pdf", "Çizim.png", "notlar.txt", ".gizli", "Proje", "ışık.svg", "RAPOR eski.docx", "a", "b10", "b9"];
        let entries: Vec<Entry> = names
            .iter()
            .enumerate()
            .map(|(i, n)| Entry::new(n, if *n == "Proje" { EntryKind::Dir } else { EntryKind::File }, (i as u64 * 37) % 11, i as i64, 0, 0))
            .collect();
        for key in [SortKey::Name, SortKey::Size, SortKey::Modified] {
            let sort = SortSpec { key, ..Default::default() };
            let base = compute_view(&entries, &Filter::default(), sort, GroupBy::None, None);
            for q in ["", "rapor", "R", "ı", "zzz"] {
                for dot_hidden in [false, true] {
                    let f = Filter { query: q.into(), dot_hidden, ..Default::default() };
                    let full = compute_view(&entries, &f, sort, GroupBy::None, None);
                    let fast = view_from_sorted(&entries, base.sorted.clone(), &f, sort, GroupBy::None, None, None);
                    assert_eq!(full.visible, fast.visible, "{key:?} {q:?}");
                }
            }
        }
    }
}

/// Files' "Git status" column text.
fn git_label(s: rf_mac::git::FileState) -> &'static str {
    use rf_mac::git::FileState::*;
    match s {
        Modified => t!("Değiştirildi"),
        Added => t!("Eklendi"),
        Deleted => t!("Silindi"),
        Renamed => t!("Yeniden adlandırıldı"),
        Untracked => t!("İzlenmiyor"),
        Ignored => t!("Yok sayıldı"),
        Conflicted => t!("Çakışma"),
    }
}

fn git_style(s: rf_mac::git::FileState) -> (&'static str, Hsla) {
    use rf_mac::git::FileState::*;
    let c = |x: u32| -> Hsla { rgb(x).into() };
    match s {
        Modified => ("M", c(0xFF9F0A)),
        Added => ("A", c(0x30D158)),
        Deleted => ("D", c(0xFF453A)),
        Renamed => ("R", c(0x0A84FF)),
        Untracked => ("U", c(0x8E8E93)),
        Ignored => ("I", c(0x636366)),
        Conflicted => ("!", c(0xFF453A)),
    }
}

/// File name as displayed (extension hidden when the setting says so; an app bundle's
/// extension hides like a file's, the way Finder shows "Safari").
fn shown_name(e: &Entry, show_ext: bool) -> String {
    let hides = !show_ext && (e.is_package() || (!e.is_dir() && !e.ext.is_empty()));
    if !hides {
        e.shown().to_string()
    } else {
        e.name[..e.stem_len()].to_string()
    }
}

/// A folder's watcher could not be started: said in the log, on the thread that tried (never the interface's: this asks the disk).
/// A place that is no folder has nothing to watch and nothing to warn about, it is shown with its error. One way to get there is
/// an argument another program started us with that is no path at all (in a user's log: "Exportación rápida: C:\Users\User\"),
/// which is shown here once Explorer has handed it back (see `run`).
fn watch_failed(path: &std::path::Path, e: &impl std::fmt::Display) {
    if path.is_dir() {
        log::warn!("watch {path:?}: {e}");
    } else {
        log::debug!("watch {path:?}: not a folder ({e})");
    }
}

/// A name as a row shows it, for a name that is not an entry's yet (the new name of a rename under way): the whole name, or
/// without its extension when extensions are hidden and it is a file (or a macOS package) with one.
fn shown_new_name(name: &str, is_dir: bool, package: bool, show_ext: bool) -> String {
    if show_ext || (is_dir && !package) {
        return name.to_string();
    }
    match name.rfind('.') {
        Some(dot) if dot > 0 && dot + 1 < name.len() => name[..dot].to_string(),
        _ => name.to_string(),
    }
}

/// The name a row shows: the entry's own, or the name it is getting while its rename is under way (`FolderView::renamed`).
fn row_name(e: &Entry, show_ext: bool, renamed: Option<&(Arc<str>, Arc<str>)>) -> String {
    match renamed {
        Some((old, new)) if *e.name == **old => shown_new_name(new, e.is_dir(), e.is_package(), show_ext),
        _ => shown_name(e, show_ext),
    }
}

const COL_W: Pixels = px(250.);

/// A read-only column (ancestor or next folder) in the columns view.
fn static_column(
    id: ElementId,
    dir: PathBuf,
    list: Option<Arc<Vec<Entry>>>,
    highlight: Option<String>,
    scroll: Option<UniformListScrollHandle>,
    p: &Palette,
    view: Entity<FolderView>,
) -> impl IntoElement {
    let body: AnyElement = match list {
        None => div().p_3().text_xs().text_color(p.text_tertiary).child(t!("Yükleniyor…")).into_any_element(),
        Some(list) if list.is_empty() => div().p_3().text_xs().text_color(p.text_tertiary).child(t!("Boş")).into_any_element(),
        Some(list) => {
            let n = list.len();
            let pal = *p;
            uniform_list(id.clone(), n, move |range: std::ops::Range<usize>, _, _| {
                range
                    .map(|i| {
                        let e = &list[i];
                        let on = highlight.as_deref() == Some(&*e.name);
                        let cat = icons::category(e);
                        let target = dir.join(&*e.name);
                        let is_dir = e.is_dir();
                        let package = e.is_package();
                        let view = view.clone();
                        h_flex()
                            .id(("scol", i))
                            .w_full()
                            .h(px(28.))
                            .px_2()
                            .gap_2()
                            .items_center()
                            .rounded(theme::RADIUS_SM)
                            .text_sm()
                            .when(on, |d| d.bg(pal.hover).font_weight(FontWeight::MEDIUM))
                            .when(!on, |d| d.hover(|s| s.bg(pal.hover)).text_color(pal.text_secondary))
                            .child(Icon::new(icons::icon_for(cat)).size(px(16.)).text_color(theme::kind_color(cat, pal.dark)))
                            .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(crate::rtl::display_text(&e.name)))
                            .when(is_dir && !package, |d| d.child(Icon::new(L::ChevronRight).size(px(12.)).text_color(pal.text_tertiary)))
                            .on_click(move |_, _, cx| {
                                if is_dir && !package {
                                    view.update(cx, |v, cx| v.navigate(Location::Path(target.clone()), cx));
                                } else {
                                    open_in_background(target.clone(), cx);
                                }
                            })
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            })
            .when_some(scroll, |l, h| l.track_scroll(&h))
            .size_full()
            .p_1()
            .into_any_element()
        }
    };
    div().w(COL_W).flex_shrink_0().h_full().border_r_1().border_color(p.divider).child(body)
}

/// Fill the row with equal column slots; partial rows keep those same column positions.
fn grid_layout(avail: f32, min_width: f32, gap: f32) -> (usize, f32) {
    let avail = avail.max(1.);
    let cols = ((avail + gap) / (min_width + gap)).floor().max(1.) as usize;
    (cols, (avail - gap * (cols - 1) as f32) / cols as f32)
}

#[cfg(test)]
mod grid_layout_tests {
    use super::grid_layout;

    #[test]
    fn columns_fill_the_available_width_at_every_icon_size() {
        for min_width in [76., 92., 124., 172., 236., 240., 300.] {
            for avail in [1., 40., 124., 252., 628., 734., 746., 1000., 1800.] {
                let (cols, width) = grid_layout(avail, min_width, 4.);
                assert!(cols >= 1);
                assert!(width > 0.);
                assert!((cols as f32 * width + (cols - 1) as f32 * 4. - avail).abs() < 0.001);
                assert!(width >= min_width || cols == 1);
                assert!((cols + 1) as f32 * min_width + cols as f32 * 4. > avail);
            }
        }
        assert_eq!(grid_layout(0., 124., 4.), (1, 1.));
    }

    #[test]
    fn exact_fit_does_not_require_a_trailing_gap() {
        assert_eq!(grid_layout(636., 124., 4.), (5, 124.));
        assert_eq!(grid_layout(635., 124., 4.).0, 4);
    }

    #[test]
    fn rightmost_hit_testing_uses_the_expanded_column_slots() {
        let (cols, width) = grid_layout(734., 124., 4.);
        assert_eq!(cols, 5);
        let stride = width + 4.;
        for col in 0..cols {
            let center = col as f32 * stride + width / 2.;
            assert_eq!((center / stride) as usize, col);
        }
        assert_eq!(((734. - 1.) / stride) as usize, cols - 1);
    }
}

const GRID_GAP: Pixels = px(4.);
/// Grid sizes (Ctrl+= / Ctrl+-): tile width, row height, thumbnail pixels.
const GRID_SIZES: [(f32, f32, u32); 5] = [(76., 94., 64), (92., 112., 80), (124., 150., 128), (172., 204., 192), (236., 276., 272)];
const DEFAULT_GRID_SIZE: u8 = 2;
/// Details row heights for the "Size" slider (30 = the classic one).
const ROW_SIZES: [f32; 5] = [26., 30., 36., 44., 52.];
const DEFAULT_ROW_SIZE: u8 = 1;

const SLOW_LOAD: std::time::Duration = std::time::Duration::from_millis(400);

fn empty_folder_cat(p: &Palette) -> AnyElement {
    use std::sync::{Arc, OnceLock};

    static IMAGE: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
    let image = IMAGE.get_or_init(|| {
        rf_mac::thumbs::render_svg_rect_to_bgra(
            include_str!("../assets/empty-box-cat.svg"),
            288,
            276,
        )
        .and_then(|bgra| crate::image_cache::to_render_image(&bgra))
    });
    match image {
        Some(image) => img(image.clone()).w(px(144.)).h(px(138.)).flex_shrink_0().into_any_element(),
        None => Icon::new(L::FolderOpen).size(px(40.)).text_color(p.text_tertiary).into_any_element(),
    }
}

/// Motion (T5): the listing (or page) comes in softly: a short fade from 55 % to full opacity, no movement. The id
/// is the content epoch, so the fade plays once per navigation or view change and never on redraws. With animations
/// off, or for a tab's very first listing (epoch 0), the element is returned unwrapped in its final state.
fn content_in(el: Div, epoch: u64) -> AnyElement {
    if !crate::motion::on() || epoch == 0 {
        return el.into_any_element();
    }
    el.with_animation(("content-in", epoch), crate::motion::enter(crate::motion::SWAP), |el, t| el.opacity(0.55 + 0.45 * t))
        .into_any_element()
}

/// Motion (T6): a placeholder or empty state fades in and settles down from a few pixels below. `tag` keeps the
/// states apart (so one never continues another's run); `id` is the listing generation, so a redraw does not replay it.
/// With animations off (or before anything was ever listed) the element is drawn in its end state, unwrapped.
fn rise_in(el: Div, tag: &'static str, id: u64) -> AnyElement {
    if !crate::motion::on() || id == 0 {
        return el.into_any_element();
    }
    el.with_animation((tag, id), crate::motion::enter(crate::motion::MEDIUM), |el, t| {
        el.opacity(t).mt(px(crate::motion::SHIFT * (1. - t)))
    })
    .into_any_element()
}

fn empty_state(p: &Palette, icon: L, title: String, sub: &'static str) -> Div {
    v_flex()
        .flex_1()
        .size_full()
        .items_center()
        .justify_center()
        .gap_2()
        .child(Icon::new(icon).size(px(40.)).text_color(p.text_tertiary))
        .child(div().text_color(p.text_secondary).child(title))
        .when(!sub.is_empty(), |d| d.child(div().text_xs().text_color(p.text_tertiary).child(sub)))
}

/// Inline rename: how far the edit box reaches left of the name (its border plus padding), so
/// the text inside starts exactly where the name was drawn.
const RENAME_INSET: f32 = 5.;

/// The empty strip between the rows of the details list and the list's right edge (the preview pane, the other pane, the window).
///
/// WHY (issue 25, with a picture of a selection box squeezed into the last pixels of the Size column): a drag that starts on a row
/// moves the row, so a rubber band can start only where there is no row, and the rows reached the edge: 6 px of the list's own
/// padding were all the room there was. Explorer has such a strip by accident (its columns do not fill the width); here the name
/// column takes what is free, so the strip is made on purpose. The rows, their hover and selection fill and the column headings all
/// end before it; the scrollbar, when shown, lies over its outer part.
///
/// The strip is 3% of the list's width, clamped to 24–56 px. A fixed strip is the same few millimetres on every screen, since
/// these are the pixels Windows'
/// display scaling multiplies, but beside a list 1600 px wide it is a sliver, and that is where the name column has width to
/// spare. So a narrow list (a small window, two panes, the preview pane open) keeps the 24 px it can afford and a wide one gets
/// up to 56. Pure.
pub(crate) fn details_gutter(list_width: f32) -> f32 {
    (list_width * 0.03).clamp(24., 56.)
}

#[cfg(test)]
mod gutter_tests {
    use super::details_gutter;

    #[test]
    fn the_strip_grows_with_the_list_between_its_two_ends() {
        assert_eq!(details_gutter(0.), 24.);
        assert_eq!(details_gutter(740.), 24., "a 1300 px window with the sidebar and the preview pane");
        assert_eq!(details_gutter(800.), 24.);
        assert_eq!(details_gutter(1200.), 36.);
        assert_eq!(details_gutter(1600.), 48., "the list of the picture in issue 25 (a 2560 px window)");
        assert_eq!(details_gutter(1900.), 56.);
        assert_eq!(details_gutter(4000.), 56.);
    }

    #[test]
    fn it_never_shrinks_while_the_list_widens() {
        let mut last = 0.;
        for w in (0..4000).step_by(10) {
            let g = details_gutter(w as f32);
            assert!(g >= last, "{w}");
            last = g;
        }
    }
}

pub(crate) fn open_in_background(path: PathBuf, cx: &mut App) {
    crate::places::record_access(&path, false, cx);
    open_file_in_background(path, cx);
}

fn open_file_in_background(path: PathBuf, cx: &mut App) {
    // (the name test first: it costs nothing, and `exists` on a place that has to wake up holds the UI thread)
    if !rf_mac::ftp::is_ftp(&path) && crate::nav_touch::may_hold_archive(&path) && !path.exists() && crate::archive_view::split(&path).is_some() {
        // an item inside an archive: extract just it (Status Center), open the real file
        crate::archive_view::open_items(cx, vec![path]);
        return;
    }
    if rf_mac::ftp::is_ftp(&path) {
        std::thread::spawn(move || {
            // FTP: download to a temp copy, then open that
            let name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
            let dir = std::env::temp_dir().join("Brysk-ftp");
            let _ = std::fs::create_dir_all(&dir);
            let local = dir.join(name);
            if let Err(e) = rf_mac::ftp::download(&path.to_string_lossy(), &local) {
                log::warn!("ftp download {path:?}: {e}");
                return;
            }
            if let Err(e) = rf_mac::shell::open(&local) {
                log::warn!("open {local:?}: {e}");
            }
        });
        return;
    }
    // Cloud placeholder (iCloud / File Provider): download locally first before launching any
    // third-party app so the app never freezes waiting on kernel materialisation.
    crate::cloud_dl::download_then(path, cx, |path| {
        // (with the user's own program for the file's type when there is one: Settings > File types)
        if let Err(e) = rf_mac::shell::open(&path) {
            log::warn!("open {path:?}: {e}");
        }
    });
}

impl Render for FolderView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.initial_load_pending { self.load(cx); }
        if std::mem::take(&mut self.pending_rename) {
            self.begin_rename(window, cx);
        }
        let mut p = Palette::for_window(window);
        if crate::native_glass::attached(window) {
            crate::native_glass::adjust_workspace_palette(&mut p, crate::native_glass::accessibility().1);
        }
        if self.view_mode == ViewMode::Details {
            self.refresh_auto_cols(window, cx);
        }
        let content = match self.location() {
            Location::Home => self.render_home(&p, window, cx),
            Location::Settings => crate::settings_view::render(&p, window, cx, self.lens_owner),
            Location::DiskUsage(root) => {
                let root = root.clone();
                let dv = match &self.disk_usage {
                    Some(dv) if dv.read(cx).root() == root => dv.clone(),
                    _ => {
                        let dv = cx.new(|cx| crate::disk_usage::DiskUsageView::new(root, cx));
                        cx.subscribe(&dv, |this, _, ev: &crate::disk_usage::DiskEvent, cx| match ev {
                            crate::disk_usage::DiskEvent::ShowInFolder(path) => {
                                if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                                    this.set_reselect(name.to_string_lossy().into_owned());
                                    this.navigate(Location::Path(parent.to_path_buf()), cx);
                                }
                            }
                            // (this tab stays on the analysis: the workspace opens the folder in a tab of its own)
                            crate::disk_usage::DiskEvent::OpenInNewTab(path) => cx.emit(FolderEvent::OpenInNewTab(Location::Path(path.clone()))),
                        })
                        .detach();
                        self.disk_usage = Some(dv.clone());
                        dv
                    }
                };
                div().size_full().child(dv).into_any_element()
            }
            Location::RecycleBin => {
                let rv = match &self.recycle {
                    Some(rv) => rv.clone(),
                    None => {
                        let images = self.images.clone();
                        let rv = cx.new(|cx| crate::recycle_view::RecycleView::new(images, cx));
                        cx.observe(&rv, |_, _, cx| cx.notify()).detach();
                        self.recycle = Some(rv.clone());
                        rv
                    }
                };
                div().size_full().child(rv).into_any_element()
            }
            _ => self.render_details(&p, cx),
        };
        div()
            .id("folder-view")
            .key_context(FOLDER_CTX)
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.move_cursor(this.row_step(), false, cx)))
            .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.move_cursor(-this.row_step(), false, cx)))
            .on_action(cx.listener(|this, _: &ExtendNext, _, cx| this.move_cursor(this.row_step(), true, cx)))
            .on_action(cx.listener(|this, _: &ExtendPrev, _, cx| this.move_cursor(-this.row_step(), true, cx)))
            .on_action(cx.listener(|this, _: &SelectLeft, _, cx| match this.view_mode {
                ViewMode::Grid => this.move_cursor(-1, false, cx),
                ViewMode::Columns => this.up(cx),
                ViewMode::Details => {}
            }))
            .on_action(cx.listener(|this, _: &SelectRight, _, cx| match this.view_mode {
                ViewMode::Grid => this.move_cursor(1, false, cx),
                ViewMode::Columns => {
                    if let Some(ei) = this.cursor_entry().filter(|&ei| this.entries[ei as usize].is_dir()) {
                        this.open_entry(ei, cx);
                    }
                }
                ViewMode::Details => {}
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.move_cursor(20, false, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.move_cursor(-20, false, cx)))
            .on_action(cx.listener(|this, _: &SelectFirst, _, cx| this.move_cursor(isize::MIN / 2, false, cx)))
            .on_action(cx.listener(|this, _: &SelectLast, _, cx| this.move_cursor(isize::MAX / 2, false, cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.selected = this.visible.iter().copied().collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &InvertSelection, _, cx| {
                let next: HashSet<u32> = this.visible.iter().copied().filter(|i| !this.selected.contains(i)).collect();
                this.selected = next.into();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleSelection, _, cx| {
                if let Some(ei) = this.cursor.and_then(|c| this.visible.get(c)).copied() {
                    if !this.selected.remove(&ei) {
                        this.selected.insert(ei);
                    }
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &ClearSelection, window, cx| {
                if QUICK_LOOK_OPEN.load(Ordering::Relaxed) {
                    cx.emit(FolderEvent::QuickLook);
                    return;
                }
                if this.renaming.is_some() {
                    this.cancel_rename(window, cx);
                    return;
                }
                this.selected.clear();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &OpenSelected, window, cx| {
                if this.renaming.is_some() {
                    this.commit_rename(window, cx)
                } else {
                    this.open_selected(cx)
                }
            }))
            .on_action(cx.listener(|this, _: &OpenInNewWindow, _, cx| {
                // the selected folders (a handful at most), or this folder with none selected
                let mut chosen: Vec<u32> = this.selected.iter().copied().collect();
                chosen.sort_unstable();
                let dirs: Vec<PathBuf> = chosen
                    .into_iter()
                    .filter(|&i| this.entries[i as usize].is_dir() && !this.entries[i as usize].is_package())
                    .filter_map(|i| this.path_of(i))
                    .take(8)
                    .collect();
                if dirs.is_empty() && this.selected.is_empty() {
                    cx.emit(FolderEvent::OpenInNewWindow(this.location().clone()));
                }
                for d in dirs {
                    cx.emit(FolderEvent::OpenInNewWindow(Location::Path(d)));
                }
            }))
            .on_action(cx.listener(|this, _: &Properties, _, cx| this.properties(cx)))
            .on_action(cx.listener(|this, _: &OpenWith, _, cx| this.open_with(cx)))
            .on_action(cx.listener(|this, _: &CopyItems, window, cx| this.copy_to_clipboard(rf_mac::fileops::Transfer::Copy, window, cx)))
            .on_action(cx.listener(|this, _: &CutItems, window, cx| this.copy_to_clipboard(rf_mac::fileops::Transfer::Move, window, cx)))
            .on_action(cx.listener(|this, _: &PasteItems, window, cx| this.paste(window, cx)))
            .on_action(cx.listener(|this, _: &PasteIntoSelected, window, cx| this.paste_into_selected(window, cx)))
            .on_action(cx.listener(|this, _: &MoveHere, _, cx| this.move_here(cx)))
            .on_action(cx.listener(|this, _: &DuplicateItems, _, cx| this.duplicate_items(cx)))
            .on_action(cx.listener(|this, _: &RevealInFinder, _, _| {
                let paths = this.selection_paths();
                if !paths.is_empty() {
                    std::thread::spawn(move || {
                        for path in paths {
                            let _ = rf_mac::shell::reveal(&path);
                        }
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &PasteShortcut, window, cx| this.paste_shortcuts(window, cx)))
            .on_action(cx.listener(|this, _: &DeleteItems, w, cx| {
                if !this.bin_delete(w, cx) {
                    this.delete_selected(false, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &DeletePermanently, w, cx| {
                if !this.bin_delete(w, cx) {
                    this.delete_selected(true, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RenameItem, window, cx| {
                if this.renaming.is_some() {
                    this.commit_rename(window, cx);
                } else if this.selected.len() > 1 {
                    cx.emit(FolderEvent::BulkRename(this.selection_paths()));
                } else {
                    this.begin_rename(window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &NewFolder, _, cx| this.create_new(true, cx)))
            .on_action(cx.listener(|this, _: &NewTextFile, _, cx| this.create_new(false, cx)))
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| this.copy_path(cx)))
            .on_action(cx.listener(|this, _: &CopyPathQuoted, _, cx| this.copy_path_with(true, cx)))
            .on_action(cx.listener(|this, _: &RotateRight, window, cx| this.rotate_selection(true, window, cx)))
            .on_action(cx.listener(|this, _: &RotateLeft, window, cx| this.rotate_selection(false, window, cx)))
            .on_action(cx.listener(|this, _: &Redo, _, cx| {
                if this.renaming.is_none() {
                    crate::undo::redo(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| this.zoom(1, cx)))
            .on_action(cx.listener(|this, _: &AddToShelf, _, cx| {
                let paths = this.selection_paths();
                if !paths.is_empty() {
                    cx.emit(FolderEvent::AddToShelf(paths));
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| this.zoom(-1, cx)))
            .on_action(cx.listener(|this, _: &Undo, _, cx| {
                if this.renaming.is_none() {
                    crate::undo::undo(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ShowContextMenu, window, cx| {
                let bg = this.selected.is_empty();
                this.show_context_menu(bg, window, cx)
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| this.on_typeahead(ev, cx)))
            .on_key_up(cx.listener(|this, ev: &KeyUpEvent, _, cx| this.on_key_up(ev, cx)))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _: &MouseDownEvent, _, cx| this.back(cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _: &MouseDownEvent, _, cx| this.forward(cx)),
            )
            .child(content)
    }
}

#[allow(dead_code)]
fn _assert_category_used(_: Category) {}

/// `RUSTYFILES_TRACE_LIVE=1`: log listing and live-update timings (benchmarks).
fn trace_live() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("RUSTYFILES_TRACE_LIVE").is_some())
}

/// What the first click of a possible double click was made on: the listing it was made in (`FolderView::load_serial`) and the
/// entry's name, `None` for the empty area.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FirstClick {
    load: u64,
    name: Option<Arc<str>>,
}

/// Whether a click that Windows counts as the second of a double click is one HERE: its first click was made in this same listing
/// and on the same thing (the entry `name`, or the empty area for `None`).
///
/// A drive or folder tile, sidebar item, or address segment navigates on a single click. A user who
/// double-clicks it, as in Explorer, sent a second click, and that click landed on whatever the new listing had under the pointer by
/// then: Windows still called it a double click, so the folder there was opened too (a double click on drive C: ended inside
/// `C:\MSI`), or, on the empty area with "double-click an empty area to go up" on, the drive was left again. Windows counts clicks by
/// time and place alone; what was under them is ours to know.
fn completes_double(first: Option<&FirstClick>, load: u64, name: Option<&str>) -> bool {
    first.is_some_and(|f| f.load == load && f.name.as_deref() == name)
}

#[cfg(test)]
mod double_click_tests {
    use super::{FirstClick, completes_double};

    fn first(load: u64, name: Option<&str>) -> FirstClick {
        FirstClick { load, name: name.map(Into::into) }
    }

    #[test]
    fn a_double_click_is_two_clicks_on_the_same_thing_in_the_same_listing() {
        let on_msi = first(7, Some("MSI"));
        assert!(completes_double(Some(&on_msi), 7, Some("MSI")));
        // the first click was made before this listing was shown (it opened the drive from the Home page)
        assert!(!completes_double(Some(&on_msi), 8, Some("MSI")));
        assert!(!completes_double(None, 8, Some("MSI")), "no first click here at all");
        // the same listing, another entry (the list moved under the pointer between the clicks)
        assert!(!completes_double(Some(&on_msi), 7, Some("Program Files")));
        // the empty area: both clicks on it, in this listing
        let on_empty = first(7, None);
        assert!(completes_double(Some(&on_empty), 7, None));
        assert!(!completes_double(Some(&on_empty), 8, None), "the folder was just opened: it is not left again");
        assert!(!completes_double(Some(&on_msi), 7, None) && !completes_double(Some(&on_empty), 7, Some("MSI")), "a row and the empty area are not the same thing");
    }
}

#[cfg(test)]
mod known_kind_tests {
    use super::{KnownKind, known_kind};
    use rf_mac::known::KnownFolder;

    #[test]
    fn pictures_and_downloads_are_recognised() {
        let (Some(pics), Some(dl)) = (KnownFolder::Pictures.path(), KnownFolder::Downloads.path()) else { return };
        assert_eq!(known_kind(&pics), Some(KnownKind::Pictures));
        assert_eq!(known_kind(&pics.join("Screenshots")), Some(KnownKind::Pictures));
        assert_eq!(known_kind(&dl), Some(KnownKind::Downloads));
        // only Downloads itself gets date groups, not the folders inside it
        assert_eq!(known_kind(&dl.join("project")), None);
        // a sibling whose name starts the same is not inside Pictures
        let sibling = std::path::PathBuf::from(format!("{} old", pics.display()));
        assert_eq!(known_kind(&sibling), None);
    }
}

/// Name-index hits to rows: each path is looked up (size, dates, attributes) on 8 threads, 2 000
/// at a time, and sent in order; paths gone since they were indexed are left out. Returns how
/// many were sent.
fn send_index_hits(paths: &[PathBuf], tx: &mpsc::UnboundedSender<Msg>, cancel: &AtomicBool) -> usize {
    let ms = |t: std::io::Result<std::time::SystemTime>| t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64);
    let row = |p: &PathBuf| -> Option<(Entry, Arc<std::path::Path>)> {
        let m = std::fs::symlink_metadata(p).ok()?;
        let kind = if m.is_dir() { rf_core::EntryKind::Dir } else { rf_core::EntryKind::File };
        let name = p.file_name()?.to_string_lossy().into_owned();
        let parent: Arc<std::path::Path> = p.parent().unwrap_or(p).into();
        Some((Entry::new(&name, kind, if m.is_dir() { 0 } else { meta_size(&m) }, ms(m.modified()), ms(m.created()), meta_attrs(&m, &name)), parent))
    };
    let mut sent = 0usize;
    for batch in paths.chunks(2000) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let per = batch.len().div_ceil(8).max(1);
        let parts: Vec<Vec<(Entry, Arc<std::path::Path>)>> = std::thread::scope(|s| {
            let handles: Vec<_> = batch.chunks(per).map(|c| s.spawn(move || c.iter().filter_map(row).collect::<Vec<_>>())).collect();
            handles.into_iter().map(|h| h.join().unwrap_or_default()).collect()
        });
        let (es, ps): (Vec<Entry>, Vec<Arc<std::path::Path>>) = parts.into_iter().flatten().unzip();
        sent += es.len();
        let _ = tx.unbounded_send(Msg::Hits(es, ps));
    }
    sent
}

#[cfg(test)]
mod rename_name_tests {
    use super::shown_new_name;

    /// The name a row shows while its rename is under way is what an entry of that name would show: whole, or without its
    /// extension when extensions are hidden (a folder and a name that is all extension keep theirs).
    #[test]
    fn the_new_name_of_a_rename_is_shown_as_an_entry_of_that_name_would_be() {
        assert_eq!(shown_new_name("report.pdf", false, false, true), "report.pdf");
        assert_eq!(shown_new_name("report.pdf", false, false, false), "report");
        assert_eq!(shown_new_name("archive.tar.gz", false, false, false), "archive.tar");
        assert_eq!(shown_new_name(".gitignore", false, false, false), ".gitignore");
        assert_eq!(shown_new_name("folder.v2", true, false, false), "folder.v2");
        assert_eq!(shown_new_name("Safari.app", true, true, false), "Safari");
        assert_eq!(shown_new_name("Safari.app", true, true, true), "Safari.app");
        assert_eq!(shown_new_name("noext", false, false, false), "noext");
        assert_eq!(shown_new_name("ends.", false, false, false), "ends.");
    }
}

/// T4: a row icon the cache has just produced is drawn over the category glyph it replaces and fades in while the
/// glyph fades out underneath. Only a fresh arrival while animations are on takes this path; a cached icon, one still
/// being made, and every icon with animations off are the plain picture, exactly as before. `fade` is MICRO for rows.
fn icon_arrived_faded(im: Arc<RenderImage>, arrived: Option<crate::image_cache::Arrival>, cat: Category, dark: bool, size: Pixels, fade: std::time::Duration) -> AnyElement {
    let serial = arrived.filter(|a| a.fresh()).filter(|_| crate::motion::on()).map(|a| a.serial as usize);
    match serial {
        Some(serial) => {
            let under = Icon::new(icons::icon_for(cat))
                .size(size)
                .text_color(theme::kind_color(cat, dark))
                .with_animation(("icon-out", serial), crate::motion::enter(fade), |el, t| el.opacity(1. - t));
            div()
                .relative()
                .size(size)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(under)
                .child(
                    div()
                        .absolute()
                        .top(px(0.))
                        .left(px(0.))
                        .child(img(im).size(size).object_fit(ObjectFit::Contain))
                        .with_animation(("icon-in", serial), crate::motion::enter(fade), |el, t| el.opacity(t)),
                )
                .into_any_element()
        }
        None => img(im).size(size).flex_shrink_0().into_any_element(),
    }
}

/// Motion (T15): brief accent highlight that fades out over 800 ms on newly pasted or created items.
fn new_item_flash(serial: u64, ei: u32, radius: Pixels, accent: Hsla) -> AnyElement {
    let key = (serial as usize).wrapping_mul(31).wrapping_add(ei as usize);
    div()
        .absolute()
        .inset_0()
        .rounded(radius)
        .bg(accent)
        .with_animation(("new-flash", key), Animation::new(std::time::Duration::from_millis(800)).with_easing(ease_out_quint()), |el, t| {
            el.opacity(0.28 * (1. - t))
        })
        .into_any_element()
}

/// An item's icon with Explorer's link arrow at its lower left when the item is a symbolic link or a junction (issue 50): a small
/// light square with a blue arrow, as Explorer draws it, so it reads the same in a light and a dark list. The icon keeps its place
/// and size; a plain item's icon is returned as it is.
fn link_marked(icon: AnyElement, size: Pixels, link: bool) -> AnyElement {
    if !link {
        return icon;
    }
    let s = (size * 0.3).max(px(8.)).min(px(22.));
    div()
        .relative()
        .flex_shrink_0()
        .size(size)
        .flex()
        .items_center()
        .justify_center()
        .child(icon)
        .child(
            div()
                .absolute()
                .left(px(-1.))
                .bottom(px(-1.))
                .size(s)
                .rounded(crate::theme::RADIUS_BADGE)
                .bg(gpui::rgb(0xFFFFFF))
                .border_1()
                .border_color(gpui::rgba(0x0000_0040))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::new(L::ArrowUpRight).size(s * 0.85).text_color(gpui::rgb(0x1A73E8))),
        )
        .into_any_element()
}

impl FolderView {
    /// Every shown item selected (the toolbar's "…" menu; Ctrl+A does the same through its action).
    pub(crate) fn select_all_items(&mut self, cx: &mut Context<Self>) {
        self.selected = self.visible.iter().copied().collect();
        cx.notify();
    }

    /// Nothing selected; the cursor stays where it is.
    pub(crate) fn select_no_items(&mut self, cx: &mut Context<Self>) {
        self.selected.clear();
        cx.notify();
    }

    /// The shown items that were not selected become the selection.
    pub(crate) fn invert_selected_items(&mut self, cx: &mut Context<Self>) {
        let next: HashSet<u32> = self.visible.iter().copied().filter(|i| !self.selected.contains(i)).collect();
        self.selected = next.into();
        cx.notify();
    }
}

/// Tells Windows which effect to show under the pointer ("Move to", "Copy to") for files dragged over a drop target whose folder is
/// `dir`: what the drop will do there (`rf_mac::dnd::default_transfer`: the same drive moves, another drive copies). Every drop target
/// says it for its own folder (issue 54: dragging from W: onto the tree's D: row said "Move" and copied: the tree said nothing, and
/// the list's last word, W: onto W:, stayed).
pub(crate) fn show_drop_effect(paths: &[PathBuf], dir: &std::path::Path) {
    let _ = (paths, dir);
}

/// [`show_drop_effect`] as a drag-move listener of a drop target, for the moves over it.
pub(crate) fn drop_effect_over(dir: PathBuf) -> impl Fn(&DragMoveEvent<ExternalPaths>, &mut Window, &mut App) + 'static {
    move |ev, _, cx| {
        if ev.bounds.contains(&ev.event.position) {
            show_drop_effect(ev.drag(cx).paths(), &dir);
        }
    }
}

fn maceverything_hits_to_entries(
    hits: Vec<crate::maceverything::SearchHit>,
) -> (Vec<Entry>, Vec<Arc<std::path::Path>>) {
    let mut es = Vec::with_capacity(hits.len());
    let mut ps = Vec::with_capacity(hits.len());
    for h in hits {
        let parent: Arc<std::path::Path> = h.path.parent().unwrap_or(&h.path).into();
        let kind = if h.is_dir { rf_core::EntryKind::Dir } else { rf_core::EntryKind::File };
        let mut attrs = if h.is_dir { 0x10 } else { 0 };
        if h.name.starts_with('.') {
            attrs |= 0x2;
        }
        let entry = Entry::new(&h.name, kind, if h.is_dir { 0 } else { h.size }, h.modified_ms, 0, attrs);
        ps.push(parent);
        es.push(entry);
    }
    (es, ps)
}

/// The wheel's travel (in pixels; one notch counts as this much) that makes one size step with Ctrl held.
const ZOOM_STEP: f32 = 40.0;

#[cfg(test)]
mod adaptive_tests {
    use super::{KnownKind, known_kind_in};
    use std::path::Path;

    /// The adaptive layout of Downloads / Pictures / Movies comes from the path alone: no
    /// `is_dir` on the way (see `known_kind`).
    #[test]
    fn the_adaptive_kind_is_read_from_the_path() {
        let home = Path::new("/Users/demo");
        assert_eq!(known_kind_in(home, Path::new("/Users/demo/Downloads")), Some(KnownKind::Downloads));
        assert_eq!(known_kind_in(home, Path::new("/users/DEMO/downloads")), Some(KnownKind::Downloads), "any letter case");
        assert_eq!(known_kind_in(home, Path::new("/Users/demo/Pictures/2026")), Some(KnownKind::Pictures));
        assert_eq!(known_kind_in(home, Path::new("/Users/demo/Movies")), Some(KnownKind::Pictures));
        assert_eq!(known_kind_in(home, Path::new("/Users/demo/Downloads2")), None, "a name that only begins the same");
        assert_eq!(known_kind_in(home, Path::new("/Users/demo/Pictures2")), None);
        assert_eq!(known_kind_in(home, Path::new("/Users/demo")), None);
    }
}

impl FolderView {
    fn show_header_menu(&mut self, pos: gpui_kit::Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        use crate::fluent_menu::{self, Item, Menu, MenuIcon};
        let c = cx.global::<crate::settings::Settings>().columns.clone();
        let fixed = |label: &str, on: bool, set: fn(&mut crate::settings::Settings)| {
            Item::action(label.to_string(), MenuIcon::None, move |_, cx| crate::settings::update(cx, set)).checked(on)
        };
        let items = vec![
            fixed(t!("Değiştirme tarihi"), c.modified, |s| s.columns.modified = !s.columns.modified),
            fixed(t!("Oluşturma tarihi"), c.created, |s| s.columns.created = !s.columns.created),
            fixed(t!("Tür"), c.kind, |s| s.columns.kind = !s.columns.kind),
            fixed(t!("Boyut"), c.size, |s| s.columns.size = !s.columns.size),
            Item::Separator,
            fixed(t!("Eşitle"), c.sync, |s| s.columns.sync = !s.columns.sync),
            fixed(t!("Dosya etiketi"), c.tags, |s| s.columns.tags = !s.columns.tags),
            fixed(t!("Git durumu"), c.git, |s| s.columns.git = !s.columns.git),
        ];
        fluent_menu::show(Menu { quick: Vec::new(), items }, pos, window, cx);
    }
}

#[cfg(test)]
mod recent_tests {
    use super::{FolderView, ImageCache, Location, Places, places};
    use gpui::{AppContext, TestAppContext};

    #[gpui::test]
    fn recent_selection_tracks_full_paths_across_refresh(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let mut rows: Vec<_> = ["first", "second"].into_iter().map(|folder| {
            let parent = dir.path().join(folder);
            std::fs::create_dir(&parent).unwrap();
            let target = parent.join("same.txt");
            std::fs::write(&target, folder).unwrap();
            places::Recent { name: "same.txt".into(), target, used_ms: 1, is_dir: false }
        }).collect();
        cx.update(|cx| {
            cx.set_global(crate::settings::Settings::default());
            let places = cx.new(|_| Places::empty_for_test());
            let images = cx.new(ImageCache::new);
            let view = cx.new(|cx| FolderView::new(Location::Home, places, images, true, cx));
            view.update(cx, |v, cx| {
                v.sync_recent(&rows, cx);
                v.select_only(1);
                let target = rows[1].target.clone();
                assert_eq!(v.operation_dir().as_deref(), target.parent());
                rows.reverse();
                v.sync_recent(&rows, cx);
                assert_eq!(v.cursor_entry(), Some(0));
                assert_eq!(v.selection_paths(), [target.clone()]);
                assert_eq!(v.preview_target().unwrap().0, target);
                v.select_range(0, 1);
                assert_eq!(v.selection_paths(), [rows[0].target.clone(), rows[1].target.clone()]);
                assert_eq!(v.operation_dir(), None);
                v.sync_recent(&[], cx);
                assert!(v.selection_paths().is_empty());
                assert!(v.preview_target().is_none());
            });
        });
    }
}
