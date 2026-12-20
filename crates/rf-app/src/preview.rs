//! Preview / details pane: large thumbnail, text/code preview and file properties for the
//! focused item. Content is read on background threads; nothing here blocks the UI.

use crate::t;
use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName as L;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::*;
use gpui_kit::prelude::FluentBuilder as _;
use rf_core::{Entry, format};

use crate::icons::{self, Category};
use crate::image_cache::ImageCache;
use crate::theme::{self, Palette};

// the same pane laid out for a wide and low box (setting preview_position = bottom)
#[path = "preview_wide.rs"]
mod wide;

const TEXT_LIMIT: usize = 48 * 1024;
const PREVIEW_PX: u32 = 384;

/// Shared folder-size cache (Size column, preview pane, Properties window).
pub fn size_cache() -> &'static rf_mac::foldersize::FolderSizeCache {
    rf_mac::foldersize::shared_cache()
}

pub struct Preview {
    target: Option<(PathBuf, Entry)>,
    text: Option<(PathBuf, SharedString)>,
    folder_size: Option<(PathBuf, Option<rf_mac::foldersize::FolderSize>)>,
    hash: Option<Entity<crate::hash_panel::HashPanel>>,
    /// Media/document properties (duration, resolution, …) for the current target.
    media: Option<(PathBuf, Vec<(&'static str, String)>)>,
    _media_task: Option<Task<()>>,
    size_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    images: Entity<ImageCache>,
    _task: Option<Task<()>>,
    /// Extension → a Windows preview handler exists (looked up off the UI thread).
    handlers: std::collections::HashMap<String, bool>,
    /// What the hosted preview handler currently shows: (file, screen rect).
    host: Option<(PathBuf, [i32; 4])>,
    /// Pane hidden or covered by a dialog/flyout: the host window must not show.
    occluded: bool,
    /// Quick Look (Space): one big visual and a one-line summary instead of the pane layout.
    large: bool,
    /// Quick Look: size of the visual box (measured while painting).
    ql_box: std::cell::Cell<(f32, f32)>,
    /// Archive top level / shortcut target for the current target.
    extra: Option<(PathBuf, Extra)>,
    _extra_task: Option<Task<()>>,
    /// Our own audio / video player for the current target (Media Foundation, in the host
    /// window): created on the first Play, never by just selecting a file.
    player: Option<PlayerUi>,
    /// The last thumbnail shown, and when the target last changed: while the next file's
    /// thumbnail loads, the previous one stays up briefly instead of flashing the type icon.
    last_thumb: Option<std::sync::Arc<RenderImage>>,
    /// An item inside an archive and its extracted copy (thumbnails come from the copy).
    archive_copy: Option<(PathBuf, PathBuf)>,
    _archive_task: Option<Task<()>>,
    changed_at: std::time::Instant,
    _hold_task: Option<Task<()>>,
    /// Motion (T11): bumped whenever the focused item actually changes. The reveal fade is keyed
    /// on it, so it plays once for new content and not on ordinary redraws.
    target_gen: u64,
    /// Motion (T11): the target generation whose readiness was already judged, the generation
    /// whose reveal fade is running (if any), and when a fade last started. A new fade only starts
    /// once the previous one had time to finish: stepping quickly (or holding an arrow key) lets
    /// the content swap at full strength instead of staying half transparent.
    reveal_decided: u64,
    reveal_run: Option<u64>,
    reveal_at: Option<std::time::Instant>,
    /// Scratch for one render pass: whether the target's own content is in hand (cleared by
    /// `thumb_or_hold` while the previous picture stands in or nothing is ready yet).
    content_ready: bool,
    /// The target whose text is still being read on a background thread (motion, T11: its content
    /// is not ready until the read settles, whether it brought text or not).
    text_pending: Option<PathBuf>,
    /// The pane sits at the bottom of the window: the size of its box (width, height), set by the window every frame.
    /// None = at the right (the tall and narrow layout, which is all that was there before).
    wide: Option<(f32, f32)>,
    /// Time marks (a test copy with RUSTYFILES_PREVIEW_TRACE only).
    trace: crate::preview_trace::PaneTrace,
}

/// How long the previous thumbnail may stand in for one that is still loading.
const HOLD: std::time::Duration = std::time::Duration::from_millis(300);

/// Motion (T11): minimum time between two reveal fades (however short the fade itself is chosen,
/// at rest this is the full short token). A new target arriving sooner is shown at once.
const REVEAL_GAP: std::time::Duration = crate::motion::SHORT;

struct PlayerUi {
    path: PathBuf,
    /// Play was pressed at least once: a video now shows in the host window.
    started: bool,
    /// The video's screen rect last sent to the host.
    rect: Option<[i32; 4]>,
    /// The seek bar's bounds (window coordinates), for click-to-seek.
    bar: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    _poll: Option<Task<()>>,
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.size_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

enum Extra {
    /// (name, is folder, size) of the top-level entries, and how many there are in total.
    Archive(Vec<(String, bool, u64)>, usize),
    Shortcut { target: String, args: String, dir: String },
}

fn is_markdown(e: &Entry) -> bool {
    matches!(&*e.ext, "md" | "markdown" | "mdx")
}

fn is_text_like(e: &Entry) -> bool {
    matches!(icons::category(e), Category::Code | Category::Text)
        || matches!(&*e.ext, "csv" | "gitignore" | "env" | "editorconfig" | "gitattributes" | "srt")
}

impl Preview {
    pub fn new(images: Entity<ImageCache>, cx: &mut Context<Self>) -> Self {
        cx.observe(&images, |this, _, cx| {
            if this.target.is_some() {
                cx.notify();
            }
        })
        .detach();
        Self {
            target: None,
            text: None,
            folder_size: None,
            hash: None,
            media: None,
            _media_task: None,
            size_cancel: Default::default(),
            images,
            _task: None,
            handlers: Default::default(),
            host: None,
            occluded: false,
            large: false,
            ql_box: Default::default(),
            extra: None,
            _extra_task: None,
            player: None,
            last_thumb: None,
            archive_copy: None,
            _archive_task: None,
            changed_at: std::time::Instant::now(),
            _hold_task: None,
            target_gen: 0,
            reveal_decided: 0,
            reveal_run: None,
            reveal_at: None,
            content_ready: true,
            text_pending: None,
            wide: None,
            trace: Default::default(),
        }
    }

    /// Motion (T11): the reveal run for the current target, decided once per target generation when
    /// its own content is in hand. A fade is only started if the previous one had at least
    /// `REVEAL_GAP` to finish (or none ran): arrow-keying through files swaps them at full
    /// strength instead of leaving the pane half transparent the whole way.
    fn reveal_now(&mut self, path: &Path) -> Option<u64> {
        if !crate::motion::on() {
            return None;
        }
        // text that is still being read is part of the target's content: wait for it
        let ready = self.content_ready && self.text_pending.as_deref() != Some(path);
        if !ready {
            return None;
        }
        let target = self.target_gen;
        if self.reveal_decided != target {
            self.reveal_decided = target;
            self.reveal_run = None;
            let rested = self.reveal_at.is_none_or(|at| at.elapsed() >= REVEAL_GAP);
            if rested {
                self.reveal_run = Some(target);
                self.reveal_at = Some(std::time::Instant::now());
            }
        }
        self.reveal_run
    }

    /// Motion (T11): the pane's content area, drawn at once, or — the first time a target's own
    /// content is complete — gently brought up from 60% to full opacity (no movement).
    fn revealed(&mut self, path: &Path, el: AnyElement) -> AnyElement {
        match self.reveal_now(path) {
            Some(target) => div()
                .size_full()
                .child(el)
                .with_animation(("pv-in", target), crate::motion::enter(crate::motion::SHORT), |el, t| el.opacity(0.6 + 0.4 * t))
                .into_any_element(),
            None => el,
        }
    }

    /// The thumbnail to draw for `e`: its own once loaded; meanwhile, for a short while, the
    /// previous one (arrow-keying through photos shouldn't flash an icon between them).
    fn thumb_or_hold(&mut self, dir: &Path, e: &Entry, size: u32, cx: &mut Context<Self>) -> Option<std::sync::Arc<RenderImage>> {
        // an item inside an archive: its extracted copy, once there
        let copy_dir = self
            .archive_copy
            .as_ref()
            .filter(|(p, _)| p.parent() == Some(dir) && p.file_name().is_some_and(|n| n.to_string_lossy() == *e.name))
            .and_then(|(_, real)| real.parent().map(Path::to_path_buf));
        let dir = copy_dir.as_deref().unwrap_or(dir);
        let wants = icons::has_thumbnail(e);
        if wants {
            self.trace.asked(size, true, self.last_thumb.is_some());
        }
        // The pane's picture is what the user waits for: it is not made behind the list's own
        // tiles. Entries without a thumbnail get the Finder's own icon at a size that is sharp
        // at the pane's largest view but not a 1280 px bitmap just to draw a small folder.
        let icon_size = size.min(256);
        let thumb = self.images.update(cx, |c, cx| c.pane_picture(dir, e, if wants { size } else { icon_size }, cx));
        match thumb {
            Some(im) => {
                self.trace.shown();
                self.last_thumb = Some(im.clone());
                Some(im)
            }
            None if wants && self.changed_at.elapsed() < HOLD => {
                // the previous file's picture stands in for this one: the target's own content is
                // not in hand yet, so its reveal fade has to wait (motion, T11)
                self.content_ready = false;
                self.last_thumb.clone()
            }
            None => {
                // still being made (or the type icon is): nothing of this target's own to show yet
                self.content_ready = false;
                None
            }
        }
    }

    fn render_large(&mut self, path: PathBuf, e: Entry, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // Motion (T11): this pass draws the target's own content unless a branch below says otherwise
        self.content_ready = true;
        let p = Palette::for_window(window);
        let cat = icons::category(&e);
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let handler = !self.occluded && self.wants_handler(&path, &e, cx);
        let text = self.text.as_ref().filter(|(tp, _)| *tp == path).map(|(_, t)| t.clone());
        // audio / video: our player, as in the pane
        let playable = !handler && self.playable(&path, &e);
        let video = matches!(cat, Category::Video);
        let video_on = playable && video && !self.occluded && self.player.as_ref().is_some_and(|pl| pl.path == path && pl.started);
        let visual: AnyElement = if video_on {
            // the video is painted by its own player window, not by this element tree (no fade)
            self.content_ready = false;
            let me = cx.entity().downgrade();
            let hp = path.clone();
            div()
                .size_full()
                .bg(gpui_kit::black())
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            let _ = me.update(cx, |pv, _| pv.place_video(hp.clone(), bounds, window));
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                )
                .into_any_element()
        } else if handler {
            // a hosted (out-of-tree) preview window draws the picture: no fade
            self.content_ready = false;
            let me = cx.entity().downgrade();
            let hp = path.clone();
            div()
                .size_full()
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            let _ = me.update(cx, |pv, _| pv.place_host(hp.clone(), bounds, window));
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                )
                .into_any_element()
        } else if let Some(text) = text {
            self.hide_host();
            div()
                .id("ql-text")
                .size_full()
                .overflow_y_scroll()
                .p_4()
                .rounded(theme::RADIUS_SM)
                .bg(p.content_bg)
                .text_sm()
                .when(!is_markdown(&e), |d| d.font_family("Cascadia Mono").child(text.clone()))
                .when(is_markdown(&e), |d| d.child(gpui_kit::component::text::TextView::markdown("ql-md", text.clone())))
                .into_any_element()
        } else {
            self.hide_host();
            let thumb = self.thumb_or_hold(&dir, &e, 1280, cx);
            match thumb {
                Some(im) => {
                    // fit by hand: GPUI sizes images by their aspect ratio from the width, which
                    // overflows a wide box with a tall image
                    let s = im.size(0);
                    let (iw, ih) = ((s.width.0 as f32).max(1.), (s.height.0 as f32).max(1.));
                    let (bw, bh) = self.ql_box.get();
                    let k = (bw / iw).min(bh / ih);
                    let me = cx.entity().downgrade();
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            canvas(
                                move |bounds, _, cx| {
                                    let b = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                                    let _ = me.update(cx, |pv, cx| {
                                        if pv.ql_box.get() != b {
                                            pv.ql_box.set(b);
                                            cx.notify();
                                        }
                                    });
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .size_full(),
                        )
                        .children((bw > 0.).then(|| img(im).w(px(iw * k)).h(px(ih * k))))
                        .into_any_element()
                }
                None => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Icon::new(icons::icon_for(cat)).size(px(160.)).text_color(theme::kind_color(cat, p.dark)))
                    .into_any_element(),
            }
        };
        // one line: type · size · the first media facts (resolution, duration…)
        let mut facts = vec![icons::type_label(&e).to_string()];
        if !e.is_dir() {
            facts.push(format::size(e.size));
        }
        if let Some((mp, list)) = &self.media {
            if *mp == path {
                facts.extend(list.iter().take(2).map(|(_, v)| v.clone()));
            }
        }
        facts.push(crate::i18n::modified_time(e.modified_ms));
        let large: AnyElement = v_flex()
            .size_full()
            .gap_3()
            // absolute child = a definite box, so `contain` fits instead of overflowing
            .child(div().flex_1().min_h_0().w_full().relative().overflow_hidden().child(div().absolute().inset_0().child(visual)))
            .when(playable, |c| c.child(self.render_player_bar(&p, video, cx)))
            .child(
                h_flex()
                    .w_full()
                    .gap_3()
                    .items_baseline()
                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(crate::rtl::display_text(&e.name)))
                    .child(div().text_sm().text_color(p.text_secondary).child(facts.join("  "))),
            )
            .into_any_element();
        self.revealed(&path, large)
    }

    /// The workspace reports each frame whether the pane is shown and uncovered.
    pub fn set_occluded(&mut self, occluded: bool) {
        if occluded && !self.occluded {
            self.hide_host();
            // a video window would float over the menu / dialog: stop (audio may keep playing)
            if self.player.as_ref().is_some_and(|pl| pl.rect.is_some()) {
                self.stop_player();
            }
        }
        self.occluded = occluded;
    }

    /// Whether a separate OS-hosted preview window is currently active.
    pub fn has_host(&self) -> bool {
        self.host.is_some()
    }

    /// The window moved: re-send the host position on the next frame.
    pub fn invalidate_host(&mut self) {
        if let Some((_, r)) = &mut self.host {
            *r = [i32::MIN; 4];
        }
    }

    /// The drive is about to be ejected: drop a target on it (a hosted preview handler keeps
    /// the file open, which would block the removal).
    pub fn release_drive(&mut self, letter: char, cx: &mut Context<Self>) {
        if self.target.as_ref().is_some_and(|(p, _)| crate::workspace::on_drive(p, letter)) {
            self.hide_host();
            self.set_target(None, cx);
            cx.notify();
        }
    }

    fn hide_host(&mut self) {
        let _ = self.host.take();
    }

    /// Stops our player (and hides its video).
    fn stop_player(&mut self) {
        let _ = self.player.take();
    }

    /// Audio / video preview host is Windows-only; on macOS DirectLook handles media playback.
    fn playable(&self, _path: &Path, _e: &Entry) -> bool {
        false
    }

    /// Play / pause pressed.
    fn player_toggle(&mut self, _video: bool, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Keeps the video window over `bounds`; the first call starts playback.
    fn place_video(&mut self, _path: PathBuf, _bounds: Bounds<Pixels>, _window: &Window) {}

    /// Play / pause, a seek bar and the time, under the visual.
    fn render_player_bar(&self, p: &Palette, video: bool, cx: &mut Context<Self>) -> AnyElement {
        let playing = false;
        let (pos, dur) = (0.0f64, 0.0f64);
        let frac = 0.0f32;
        let clock = |t: f64| {
            let t = t.max(0.0) as u64;
            if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
        };
        // before the first Play: the length from the file's properties ("Süre", 00:01:23)
        let known_len = self
            .media
            .as_ref()
            .filter(|(mp, _)| self.target.as_ref().is_some_and(|(t, _)| t == mp))
            .and_then(|(_, list)| list.iter().find(|(k, _)| *k == "Süre"))
            .and_then(|(_, v)| v.split(':').try_fold(0u64, |acc, part| part.trim().parse::<u64>().ok().map(|n| acc * 60 + n)))
            .map(|secs| secs as f64);
        let bar_cell = self.player.as_ref().map(|pl| pl.bar.clone()).unwrap_or_default();
        let bar_for_click = bar_cell.clone();
        h_flex()
            .w_full()
            .h(px(36.))
            .gap_2()
            .items_center()
            .child(
                div()
                    .id("pl-toggle")
                    .size(px(32.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(p.accent)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .child(Icon::new(if playing { L::Pause } else { L::Play }).size(px(16.)).text_color(gpui_kit::white()))
                    .on_click(cx.listener(move |this, _, window, cx| this.player_toggle(video, window, cx))),
            )
            .child(
                div()
                    .id("pl-seek")
                    .flex_1()
                    .h(px(16.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(
                        div()
                            .w_full()
                            .h(px(4.))
                            .rounded_full()
                            .bg(p.pressed)
                            .child(div().h_full().rounded_full().bg(p.accent).w(relative(frac))),
                    )
                    .child(
                        canvas(
                            move |bounds, _, _| bar_cell.set(Some(bounds)),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_this, _e: &MouseDownEvent, _, _cx| {
                            let _ = &bar_for_click;
                        }),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(p.text_secondary)
                    .child(format!("{} / {}", clock(pos), if dur > 0.0 { clock(dur) } else { known_len.map_or_else(|| "–".to_string(), clock) })),
            )
            .into_any_element()
    }

    /// Windows preview handlers are not used on macOS.
    fn wants_handler(&mut self, _path: &Path, _e: &Entry, _cx: &mut Context<Self>) -> bool {
        false
    }

    /// Shows / moves the hosted preview over `bounds` (window coordinates).
    fn place_host(&mut self, _path: PathBuf, _bounds: Bounds<Pixels>, _window: &Window) {}

    /// The lines of the property block, in order (label, value): the same for the pane at the right and at the bottom.
    fn property_rows(&self, path: &Path, e: &Entry, cx: &App) -> Vec<(&'static str, String)> {
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut rows: Vec<(&'static str, String)> = vec![(t!("Tür"), icons::type_label(e).to_string())];
        if e.is_dir() && !e.is_package() && !crate::archive_view::is_browsable_path(path) {
            let on_disk = cx.global::<crate::settings::Settings>().folder_size_on_disk;
            let txt = match &self.folder_size {
                Some((fp, Some(fs))) if fp == path => {
                    let shown = if on_disk { fs.allocated.unwrap_or(fs.bytes) } else { fs.bytes };
                    format!("{}  {} {}, {} {}", format::size(shown), group(fs.files), crate::i18n::tx("个文件", "files"), group(fs.dirs), t!("klasör"))
                }
                _ => t!("Hesaplanıyor…").to_string(),
            };
            rows.push((t!("Boyut"), txt));
        }
        if !e.is_dir() {
            rows.push((t!("Boyut"), format!("{} ({} {})", format::size(e.size), group(e.size), t!("bayt"))));
        }
        if let Some((mp, list)) = &self.media
            && mp == path
        {
            for (label, value) in list {
                rows.push((crate::i18n::t(label), value.clone()));
            }
        }
        rows.push((t!("Değiştirilme"), crate::i18n::modified_time(e.modified_ms)));
        rows.push((t!("Oluşturulma"), format::datetime(e.created_ms)));
        // zero-width space after each separator: long paths wrap at folder boundaries
        rows.push((t!("Konum"), dir.to_string_lossy().replace('\\', "\\\u{200B}")));
        let mut flags = Vec::new();
        if e.is_hidden() {
            flags.push(t!("Gizli"));
        }
        if e.is_system() {
            flags.push(t!("Sistem"));
        }
        if e.attrs & rf_core::attrs::READONLY != 0 {
            flags.push(t!("Salt okunur"));
        }
        if e.is_cloud_placeholder() {
            flags.push(t!("Yalnızca çevrimiçi"));
        }
        if e.is_symlink() {
            flags.push(t!("Bağlantı"));
        }
        if !flags.is_empty() {
            rows.push((t!("Öznitelikler"), flags.join(", ")));
        }
        rows
    }

    /// The workspace tells the pane every frame where it sits: Some((w, h)) = at the bottom with that box, None = at the right.
    pub fn set_wide(&mut self, wide: Option<(f32, f32)>, cx: &mut Context<Self>) {
        if self.wide != wide {
            self.wide = wide;
            cx.notify();
        }
    }

    /// Called by the workspace whenever the focused item may have changed.
    pub fn set_target(&mut self, target: Option<(PathBuf, Entry)>, cx: &mut Context<Self>) {
        let same = match (&self.target, &target) {
            (Some((a, ea)), Some((b, eb))) => a == b && ea.modified_ms == eb.modified_ms && ea.size == eb.size,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.target = target;
        self.changed_at = std::time::Instant::now();
        // Motion (T11): a different item is a new target generation; its reveal fade is decided
        // once its own content is in hand (see `reveal_now`).
        self.target_gen = self.target_gen.wrapping_add(1);
        if let Some((_, e)) = &self.target {
            self.trace.selected(&e.ext, e.size);
        }
        // redraw once the hold is over: the icon then shows if the thumbnail still isn't there.
        // (and let go of the stand-in: it was only kept for that short hold, and a 1280 px
        // Quick Look picture is several MB held by the pane for no one)
        self._hold_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOLD).await;
            let _ = this.update(cx, |pv, cx| {
                pv.last_thumb = None;
                cx.notify();
            });
        }));
        self.stop_player();
        self._task = None;
        self.media = None;
        self._media_task = None;
        self.extra = None;
        self._extra_task = None;
        // (the old file's text is not drawn once the target changes — it is filtered by path —
        // so let the buffer go now rather than keeping up to TEXT_LIMIT of it resident)
        self.text = None;
        self.text_pending = None;
        if let Some((path, e)) = &self.target {
            let p = path.clone();
            let work: Option<Task<Option<Extra>>> = if e.is_dir() || e.is_cloud_placeholder() {
                None
            } else if crate::archive_view::is_browsable(path) {
                Some(cx.background_spawn(async move {
                    let all = crate::archive_view::list_inside(&p, Path::new("")).ok()?;
                    let total = all.len();
                    let mut v: Vec<(String, bool, u64)> = all.into_iter().map(|e| (e.name.to_string(), e.is_dir(), e.size)).collect();
                    v.sort_by_cached_key(|(name, is_dir, _)| (!*is_dir, name.to_lowercase()));
                    v.truncate(200);
                    Some(Extra::Archive(v, total))
                }))
            } else if &*e.ext == "lnk" {
                Some(cx.background_spawn(async move {
                    let s = rf_mac::shortcut::resolve(&p).ok()?;
                    Some(Extra::Shortcut {
                        target: s.target.to_string_lossy().into_owned(),
                        args: s.args,
                        dir: s.working_dir.to_string_lossy().into_owned(),
                    })
                }))
            } else {
                None
            };
            if let Some(work) = work {
                let p = path.clone();
                self._extra_task = Some(cx.spawn(async move |this, cx| {
                    let r = work.await;
                    let _ = this.update(cx, |v, cx| {
                        // (the user may have moved on: that block is not this file's)
                        if let Some(x) = r.filter(|_| v.target.as_ref().is_some_and(|(tp, _)| *tp == p)) {
                            v.extra = Some((p, x));
                            cx.notify();
                        }
                    });
                }));
            }
        }
        if let Some((path, e)) = &self.target {
            let rich = matches!(
                icons::category(e),
                Category::Image | Category::Video | Category::Audio | Category::Pdf | Category::Document | Category::Spreadsheet
            );
            if rich && !e.is_dir() && !e.is_cloud_placeholder() {
                let p = path.clone();
                let p2 = path.clone();
                let work = cx.background_spawn(async move { rf_mac::props::media_props(&p2) });
                self._media_task = Some(cx.spawn(async move |this, cx| {
                    let props = work.await;
                    let _ = this.update(cx, |v, cx| {
                        if v.target.as_ref().is_some_and(|(tp, _)| *tp == p) {
                            v.media = Some((p, props));
                            cx.notify();
                        }
                    });
                }));
            }
        }
        // Hash panel follows the selection while open (only for files).
        match (&self.target, self.hash.clone()) {
            (Some((p, e)), Some(h)) if !e.is_dir() => h.update(cx, |hp, cx| hp.set_path(p.clone(), cx)),
            (_, Some(_)) => self.hash = None,
            _ => {}
        }
        self.size_cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        self.folder_size = None;
        if let Some((path, e)) = &self.target {
            // a folder inside an archive has no size on disk to walk (nor does an app bundle:
            // its icon is the whole preview, selecting it must not start a folder walk)
            if e.is_dir() && !e.is_package() && !crate::archive_view::is_browsable_path(path) {
                let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                self.size_cancel = cancel.clone();
                let p = path.clone();
                self.folder_size = Some((p.clone(), None));
                let work = cx.background_spawn(async move {
                    let cache = size_cache();
                    cache.get_or_compute(&p, &|| cancel.load(std::sync::atomic::Ordering::Relaxed), &mut |_| {}).ok()
                });
                let p2 = path.clone();
                cx.spawn(async move |this, cx| {
                    let r = work.await;
                    let _ = this.update(cx, |v, cx| {
                        if let (Some((cur, slot)), Some(r)) = (v.folder_size.as_mut(), r) {
                            if *cur == p2 {
                                *slot = Some(r);
                                cx.notify();
                            }
                        }
                    });
                })
                .detach();
            }
        }
        if let Some((path, e)) = &self.target {
            // by the path alone (no disk access on the UI thread): a parent named like an archive
            let in_archive = path.ancestors().skip(1).any(|a| a.as_os_str().len() > 3 && crate::archive_view::is_browsable(a));
            if in_archive && e.size <= crate::archive_view::PREVIEW_EXTRACT_MAX && !e.is_dir() && icons::has_thumbnail(e) {
                // images (and other thumbnailed files) inside an archive: extract, then the
                // thumbnail is made from the copy
                let p2 = path.clone();
                let work = cx.background_spawn(async move { crate::archive_view::real_copy(&p2) });
                let path2 = path.clone();
                self._archive_task = Some(cx.spawn(async move |this, cx| {
                    if let Some(real) = work.await {
                        let _ = this.update(cx, |v, cx| {
                            if v.target.as_ref().is_some_and(|(tp, _)| *tp == path2) {
                                v.archive_copy = Some((path2, real));
                                cx.notify();
                            }
                        });
                    }
                }));
            }
            if !e.is_dir() && is_text_like(e) && e.size > 0 && !e.is_cloud_placeholder() && (!in_archive || e.size <= crate::archive_view::PREVIEW_EXTRACT_MAX) {
                let path = path.clone();
                let p2 = path.clone();
                let read = cx.background_spawn(async move {
                    // inside an archive: the extracted copy (small members only)
                    let real = if p2.exists() { Some(p2) } else { crate::archive_view::real_copy(&p2) };
                    real.and_then(|r| read_text_head(&r))
                });
                // Motion (T11): the target's text is being read — its content is not settled
                // until the read returns (with text or without), so the reveal fade waits for it.
                self.text_pending = Some(path.clone());
                self._task = Some(cx.spawn(async move |this, cx| {
                    let text = read.await;
                    let _ = this.update(cx, |v, cx| {
                        // (a read that finished after the user moved on must not put the old
                        // file's buffer back: the pane shows only the current target's text)
                        if v.target.as_ref().is_some_and(|(tp, _)| *tp == path) {
                            v.text = text.map(|t| (path, t.into()));
                            v.text_pending = None;
                            cx.notify();
                        }
                    });
                }));
            }
        }
        cx.notify();
    }
}

fn read_text_head(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; TEXT_LIMIT];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    if buf.iter().take(4096).filter(|&&b| b == 0).count() > 2 {
        return None; // binary
    }
    // UTF-16 LE BOM
    if buf.starts_with(&[0xFF, 0xFE]) {
        let u: Vec<u16> = buf[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        return Some(String::from_utf16_lossy(&u));
    }
    // UTF-8 (with or without BOM), else the locale's legacy ANSI page (Turkish: Windows-1254)
    let s = rf_mac::encoding::decode_text(buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf));
    // keep it light: at most 400 lines
    Some(s.lines().take(400).collect::<Vec<_>>().join("\n"))
}

/// Archive contents / shortcut target block of the pane.
fn render_extra(p: &Palette, x: &Extra) -> AnyElement {
    render_extra_sized(p, x, false)
}

/// `tall`: the block fills the height of its box (the pane at the bottom) instead of stopping at 300 px.
fn render_extra_sized(p: &Palette, x: &Extra, tall: bool) -> AnyElement {
    match x {
        Extra::Archive(list, total) => {
            let rows = list.iter().map(|(name, dir, size)| {
                h_flex()
                    .gap_2()
                    .items_center()
                    .text_xs()
                    .child(Icon::new(if *dir { L::Folder } else { L::File }).size(px(12.)).text_color(p.text_secondary))
                    .child(div().flex_1().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis().child(crate::rtl::display_text(&name)))
                    .children((!*dir).then(|| div().text_color(p.text_tertiary).child(format::size(*size))))
            });
            v_flex()
                .id("pv-archive")
                .w_full()
                .when(!tall, |d| d.max_h(px(300.)))
                .when(tall, |d| d.h_full())
                .overflow_y_scroll()
                .p_2()
                .gap_1()
                .rounded(theme::RADIUS_SM)
                .bg(p.tile_bg)
                .border_1()
                .border_color(p.border)
                .child(div().text_xs().text_color(p.text_secondary).child(format!("{} — {}", t!("Arşiv içeriği"), crate::i18n::items(*total))))
                .children(rows)
                .into_any_element()
        }
        Extra::Shortcut { target, args, dir } => v_flex()
            .w_full()
            .gap_1p5()
            .child(prop_row(p, t!("Hedef"), target.replace('\\', "\\\u{200B}")))
            .when(!args.is_empty(), |d| d.child(prop_row(p, t!("Bağımsız değişkenler"), args.clone())))
            .when(!dir.is_empty(), |d| d.child(prop_row(p, t!("Başlangıç yeri"), dir.replace('\\', "\\\u{200B}"))))
            .into_any_element(),
    }
}

fn prop_row(p: &Palette, k: &'static str, v: String) -> impl IntoElement {
    h_flex()
        .w_full()
        .gap_2()
        .items_start()
        .text_xs()
        .child(div().w(px(92.)).flex_shrink_0().text_color(p.text_secondary).child(k))
        .child(div().flex_1().min_w_0().overflow_hidden().child(v))
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let mut col = v_flex().id("preview").size_full().p_3().gap_3().overflow_y_scroll();
        let Some((path, e)) = self.target.clone() else {
            self.hide_host();
            return col
                .items_center()
                .justify_center()
                .child(Icon::new(if self.wide.is_some() { L::PanelBottom } else { L::PanelRight }).size(px(32.)).text_color(p.text_tertiary))
                .child(div().text_sm().text_color(p.text_secondary).child(t!("Önizleme için bir öğe seçin")))
                .into_any_element();
        };
        // Motion (T11): this pass draws the target's own content unless a branch below says otherwise
        self.content_ready = true;
        if self.large {
            return self.render_large(path, e, window, cx);
        }
        if let Some(size) = self.wide {
            return self.render_wide(path, e, size, window, cx);
        }
        let cat = icons::category(&e);
        let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let handler = !self.occluded && self.wants_handler(&path, &e, cx);
        let playable = !handler && self.playable(&path, &e);
        let video = matches!(cat, Category::Video);
        let video_on = playable && video && !self.occluded && self.player.as_ref().is_some_and(|pl| pl.path == path && pl.started);
        let visual_box: AnyElement = if video_on {
            // our player draws the video here (its own window, kept over this box): no fade
            self.content_ready = false;
            let me = cx.entity().downgrade();
            let hp = path.clone();
            div()
                .w_full()
                .h(px(232.))
                .flex_shrink_0()
                .rounded(theme::RADIUS)
                .bg(gpui_kit::black())
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            let _ = me.update(cx, |pv, _| pv.place_video(hp.clone(), bounds, window));
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                )
                .into_any_element()
        } else if handler {
            // a Windows preview handler draws here (in its own window, kept over this box): no fade
            self.content_ready = false;
            let me = cx.entity().downgrade();
            let hp = path.clone();
            div()
                .w_full()
                .h(px(420.))
                .rounded(theme::RADIUS)
                .bg(p.hover)
                .child(
                    canvas(
                        move |bounds, window, cx| {
                            let _ = me.update(cx, |pv, _| pv.place_host(hp.clone(), bounds, window));
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                )
                .into_any_element()
        } else {
            self.hide_host();
            let thumb = self.thumb_or_hold(&dir, &e, PREVIEW_PX, cx);
            let visual: AnyElement = match thumb {
                Some(im) => img(im).w_full().h(px(220.)).object_fit(ObjectFit::Contain).into_any_element(),
                None => Icon::new(icons::icon_for(cat))
                    .size(px(96.))
                    .text_color(theme::kind_color(cat, p.dark))
                    .into_any_element(),
            };
            div()
                .w_full()
                .h(px(232.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::RADIUS)
                .bg(p.hover)
                .child(visual)
                .into_any_element()
        };
        col = col
            .child(visual_box)
            .when(playable, |c| c.child(self.render_player_bar(&p, video, cx)))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::rtl::display_text(&e.name)),
            );

        if let Some((tp, text)) = &self.text {
            if *tp == path {
                let md = is_markdown(&e);
                col = col.child(
                    div()
                        .id("preview-text")
                        .w_full()
                        .max_h(px(360.))
                        .overflow_y_scroll()
                        .p_2()
                        .rounded(theme::RADIUS_SM)
                        .bg(p.tile_bg)
                        .border_1()
                        .border_color(p.border)
                        .text_xs()
                        .when(!md, |d| d.font_family("Cascadia Mono").text_color(p.text_secondary).child(text.clone()))
                        .when(md, |d| d.child(gpui_kit::component::text::TextView::markdown("pv-md", text.clone()))),
                );
            }
        }
        if let Some((xp, x)) = &self.extra {
            if *xp == path {
                col = col.child(render_extra(&p, x));
            }
        }

        let mut props = v_flex().w_full().gap_1p5();
        for (k, v) in self.property_rows(&path, &e, cx) {
            props = props.child(prop_row(&p, k, v));
        }
        let hash_section: Option<AnyElement> = if e.is_dir() {
            None
        } else if let Some(h) = self.hash.clone() {
            Some(div().w_full().child(h).into_any_element())
        } else {
            let path2 = path.clone();
            Some(
                div()
                    .id("hash-btn")
                    .px_3()
                    .py_1p5()
                    .rounded(theme::RADIUS_SM)
                    .bg(p.hover)
                    .hover(|s| s.bg(p.pressed))
                    .cursor_pointer()
                    .text_sm()
                    .child(t!("Hash hesapla (MD5, SHA…)"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let pth = path2.clone();
                        this.hash = Some(cx.new(|cx| crate::hash_panel::HashPanel::new(pth, cx)));
                        cx.notify();
                    }))
                    .into_any_element(),
            )
        };
        let pane: AnyElement = col.child(div().w_full().h(px(1.)).bg(p.divider)).child(props).children(hash_section).into_any_element();
        self.revealed(&path, pane)
    }
}

/// 1234567 → "1,234,567"
fn group(n: u64) -> String {
    let sep = ',';
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(sep);
        }
        out.push(c);
    }
    out
}
