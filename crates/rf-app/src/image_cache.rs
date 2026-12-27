//! Shared cache of shell icons and thumbnails. Misses are queued to the low-priority
//! worker pool; rows render a symbol fallback until the real image arrives.
//!
//! The decoded pictures are also uploaded to each window's GPUI sprite atlas, which would
//! otherwise hold a second full copy of the cache; tiles of pictures that have left the screen
//! are let go every few seconds and uploaded again if they come back (see `release_stale_atlas`).

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc;
use gpui_kit::*;
use rf_core::Entry;
use rf_mac::thumbs::{Bgra, Kind, Request, Response, ThumbPool, folder_has_own_icon, has_unique_icon};

enum Slot {
    /// Asked for; the number is the pool generation the request was made in. An answer from an
    /// older generation (the user navigated away) must not take this slot away from a newer ask.
    Pending(u64),
    Ready(Arc<RenderImage>),
    Failed,
}

pub struct ImageCache {
    pool: ThumbPool,
    map: HashMap<u64, Slot>,
    /// Thumbnails (and per-file icons): key → (last use, pixel bytes). Evicted least recently
    /// used first once over `THUMB_BUDGET`; generic icons are few and stay.
    thumb_use: HashMap<u64, (u64, usize)>,
    /// Running sum of `cost()` over `thumb_use`.
    thumb_cost: usize,
    /// How many of the `thumb_use` pictures are made (`Slot::Ready`): pending and failed slots are
    /// tracked and charged, but they are not pictures. What the settings page counts.
    thumb_ready: usize,
    tick: u64,
    /// Evicted images whose GPU atlas tiles must be released (see `release_evicted`).
    evicted: Vec<Arc<RenderImage>>,
    /// Pictures whose atlas tile has been let go but whose pixels are still cached: GPUI uploads
    /// them again when they are drawn (see `release_stale_atlas`).
    atlas_released: HashSet<u64>,
    /// The `tick` the last atlas sweep started at: a picture not looked up since then was not on
    /// screen during the sweep and its atlas tile can go.
    atlas_sweep_tick: u64,
    /// Pixel budget for thumbnails: Settings → Advanced → thumbnail cache (64 MB unless the user
    /// chose another). By bytes, not count: a 4K screen of small tiles shows hundreds at once (a
    /// count cap would evict on-screen images every frame), large tiles cost ~300 KB each.
    budget: usize,
    /// What the settings page shows about this cache (see `thumb_cache`).
    stats: Arc<crate::thumb_cache::CacheStats>,
    /// When a picture was made outside the key's cache entry, i.e. when an asynchronous answer
    /// first made its slot `Ready` (not when it was asked for, not when it was looked up). Keys are
    /// dropped once the stamp is older than `FRESH_KEEP`; only answers within `FRESH_WINDOW`
    /// are reported to the caller, so a picture that was already cached never fades again.
    fresh: HashMap<u64, Arrival>,
    /// Counts arrivals so every one has its own serial (motion ids, R3).
    fresh_serial: u64,
    _task: Task<()>,
    _atlas_task: Task<()>,
    _settings_sub: Subscription,
}

/// How long after a picture's arrival from the pool the list still fades it in (motion T4).
/// Only a first arrival is stamped: a picture already in the cache is drawn as it is.
const FRESH_WINDOW: Duration = Duration::from_millis(250);

/// A picture that the pool has just made: when its slot became `Ready` from a worker's answer
/// (never when it was asked for, never a cache hit) and a serial that is new for every arrival.
#[derive(Clone, Copy, Debug)]
pub struct Arrival {
    at: Instant,
    /// Use in animation ids: one event, one id, so it plays once.
    pub serial: u64,
}

impl Arrival {
    pub fn age(&self) -> Duration {
        self.at.elapsed()
    }

    /// R4: true only while the arrival is recent enough to be worth fading in.
    pub fn fresh(&self) -> bool {
        crate::motion::fresh(self.age(), FRESH_WINDOW)
    }
}
/// How long arrival stamps are kept (they only answer queries made within `FRESH_WINDOW`).
const FRESH_KEEP: Duration = Duration::from_millis(1000);

fn cost(bytes: usize) -> usize {
    rf_core::thumbcache::charge(bytes)
}

/// Which tracked pictures were not looked up since `cutoff` and have an atlas tile still:
/// their GPU copy can go while the pixels stay cached. Pure; [`ImageCache::release_stale_atlas`]
/// uses it.
fn atlas_stale(thumb_use: &HashMap<u64, (u64, usize)>, released: &HashSet<u64>, cutoff: u64) -> Vec<u64> {
    let mut v: Vec<u64> = thumb_use
        .iter()
        .filter(|(k, (used, _))| *used <= cutoff && !released.contains(k))
        .map(|(k, _)| *k)
        .collect();
    v.sort_unstable();
    v
}
pub const ICON_PX: u32 = 64;

/// The inputs to a shared picture must match the inputs to its cache key.
fn entry_request(key: u64, dir: &Path, entry: &Entry, size: u32, per_file: bool, kind: Kind) -> Request {
    if per_file {
        Request::new(key, dir.join(&*entry.name), size, kind)
    } else if entry.is_dir() {
        Request::new(key, Default::default(), size, Kind::FolderIcon)
    } else {
        Request::new(key, entry.ext.as_ref().into(), size, Kind::ExtensionIcon)
    }
}

/// How often atlas tiles of pictures that left the screen are let go. Long enough that a scroll
/// back and forth reuses them; short enough that a folder of previews does not keep a second,
/// GPU-side copy of the whole cache.
const ATLAS_SWEEP: std::time::Duration = std::time::Duration::from_secs(8);

struct SharedImageCache(Entity<ImageCache>);
impl Global for SharedImageCache {}

/// Takes back what `lookup` charged for a picture that was asked for and then dropped before it was made.
fn forget_pending(thumb_use: &mut HashMap<u64, (u64, usize)>, thumb_cost: &mut usize, key: u64) {
    if let Some((_, bytes)) = thumb_use.remove(&key) {
        *thumb_cost = thumb_cost.saturating_sub(cost(bytes));
    }
}

/// Queues a picture and returns the stamp its answer will carry. macOS stampes every request
/// with the pool's generation; the Windows pool keeps no generations (0 is its only stamp).
fn request_picture(pool: &ThumbPool, make: impl FnOnce() -> Request) -> u64 {
    pool.request(make())
}

/// Tells the pool a queued picture is no longer wanted (its slot was evicted).
fn cancel_picture(pool: &ThumbPool, key: u64, stamp: u64) {
    pool.cancel(key, stamp);
}

/// The stamp an answer carries, when the platform has generations (see [`request_picture`]).
fn answer_stamp(r: &Response) -> Option<u64> {
    Some(r.token)
}

/// The key of a file's picture. The preview pane's picture (made by the pool's urgent lane) has a key space of its own:
/// were it the list's key, a tile the list had already queued at the same size would answer the pane's request
/// "pending" and the pane would wait behind the list again (no size is shared today; this keeps it so).
fn file_picture_key(pane: bool, dir: &Path, name: &str, modified_ms: &impl Hash, size: u32) -> u64 {
    key_of(&[&(if pane { "pane" } else { "thumb" }), &dir, &name, modified_ms, &size])
}

/// Changes when the icons of customised folders are to be asked for again (`refresh_folder_icons`).
static FOLDER_ICON_GEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// The icons of customised folders are asked for again: a folder's icon was changed in our Properties, or the user refreshed (F5).
///
/// WHY (issue 65: "anything changed does not get reflected in the treeview or fileview"): such an icon is kept under the folder's
/// time and attributes, and changing the icon of a folder that already has one changes neither (the folder is read-only already,
/// and rewriting its desktop.ini does not touch the folder's time), so the old picture stayed.
pub fn refresh_folder_icons() {
    FOLDER_ICON_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn key_of(parts: &[&dyn HashPart]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for p in parts {
        p.hash_part(&mut h);
    }
    h.finish()
}

trait HashPart {
    fn hash_part(&self, h: &mut std::collections::hash_map::DefaultHasher);
}
impl<T: Hash> HashPart for T {
    fn hash_part(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        self.hash(h)
    }
}

pub(crate) fn to_render_image(b: &Bgra) -> Option<Arc<RenderImage>> {
    let buf = image::RgbaImage::from_raw(b.width, b.height, b.data.clone())?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
}

/// [`to_render_image`] without a second copy of the pixels when this response is the only owner
/// (the usual case): a 272 px tile is 300 KB, and the clone was held while the atlas upload ran.
fn into_render_image(b: Arc<Bgra>) -> Option<Arc<RenderImage>> {
    match Arc::try_unwrap(b) {
        Ok(Bgra { width, height, data }) => {
            let buf = image::RgbaImage::from_raw(width, height, data)?;
            Some(Arc::new(RenderImage::new(vec![image::Frame::new(buf)])))
        }
        Err(b) => to_render_image(&b),
    }
}

impl ImageCache {
    /// Returns one process-wide `ImageCache` shared across main windows so opening multiple
    /// windows does not duplicate worker threads or multiply the thumbnail memory budget.
    pub fn shared(cx: &mut App) -> Entity<Self> {
        if let Some(g) = cx.try_global::<SharedImageCache>() {
            return g.0.clone();
        }
        let cache = cx.new(Self::new);
        cx.set_global(SharedImageCache(cache.clone()));
        cache
    }

    pub fn new(cx: &mut Context<Self>) -> Self {
        let (tx, mut rx) = mpsc::unbounded::<Response>();
        // Keep the pool compact so it does not spin up excess OS threads or peak concurrent decodes.
        let workers = std::thread::available_parallelism().map(|n| (n.get() / 2).clamp(2, 4)).unwrap_or(2);
        // Completion can run on the UI thread during cancellation. Never
        // block the sender. Keep the response token even when shedding pixels.
        use std::sync::atomic::{AtomicUsize, Ordering};
        let queued = Arc::new(AtomicUsize::new(0));
        let bytes = queued.clone();
        let pool = ThumbPool::new(workers, move |mut r| {
            let n = r.image.as_ref().map_or(0, |b| b.data.len());
            let cap = if r.urgent { 64 << 20 } else { 32 << 20 };
            if n > 0 && bytes.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old|
                (old == 0 || old + n <= cap).then_some(old + n)).is_err() {
                r.image = None;
                r.dropped = true;
            }
            let _ = tx.unbounded_send(r);
        });
        let task = cx.spawn(async move |this, cx| {
            let mut batch = std::collections::VecDeque::new();
            loop {
                if batch.is_empty() {
                    let Some(first) = rx.next().await else { break };
                    batch.push_back(first);
                }
                while batch.len() < 96 {
                    let Ok(r) = rx.try_recv() else { break };
                    batch.push_back(r);
                }
                batch.make_contiguous().sort_by_key(|r| !r.urgent);
                let ok = this
                    .update(cx, |c, cx| {
                        let start = Instant::now();
                        let mut changed = false;
                        for count in 0..32 {
                            if count > 0 && start.elapsed() >= Duration::from_micros(1500) { break; }
                            let Some(mut r) = batch.pop_front() else { break };
                            if let Some(b) = &r.image { queued.fetch_sub(b.data.len(), Ordering::Relaxed); }
                            crate::preview_trace::pool_answer(r.urgent, r.dropped, r.image.is_some(), r.waited, r.took);
                            let waiting = match answer_stamp(&r) {
                                Some(stamp) => matches!(c.map.get(&r.key), Some(Slot::Pending(t)) if *t == stamp),
                                // (no generations on this platform: the slot is the one for this key)
                                None => matches!(c.map.get(&r.key), Some(Slot::Pending(_))),
                            };
                            changed |= waiting;
                            if r.dropped {
                                // (only what is still waiting for THIS ask: a newer ask for the
                                // same key must keep its slot and its pending charge)
                                if waiting {
                                    c.map.remove(&r.key);
                                    // (and what was charged for it: a dropped pane picture is not asked for again once the
                                    // user has moved on, so nothing else would ever take its entry away)
                                    forget_pending(&mut c.thumb_use, &mut c.thumb_cost, r.key);
                                }
                                continue;
                            }
                            // evicted while it was being made, or replaced by a newer ask: nobody wants it any more
                            if !waiting {
                                continue;
                            }
                            let bytes = r.image.as_ref().map_or(0, |b| b.data.len());
                            let slot = match r.image.take().and_then(into_render_image) {
                                Some(img) => {
                                    c.atlas_released.remove(&r.key);
                                    if let Some(u) = c.thumb_use.get_mut(&r.key) {
                                        c.thumb_cost = c.thumb_cost.saturating_sub(cost(u.1)) + cost(bytes);
                                        u.1 = bytes;
                                        c.thumb_ready += 1;
                                    }
                                    let now = Instant::now();
                                    c.fresh_serial = c.fresh_serial.wrapping_add(1);
                                    let serial = c.fresh_serial;
                                    c.fresh.insert(r.key, Arrival { at: now, serial });

                                    Slot::Ready(img)
                                }
                                None => Slot::Failed,
                            };
                            c.map.insert(r.key, slot);
                        }
                        if !changed { return; }
                        let now = Instant::now();
                        c.fresh.retain(|_, a| now.saturating_duration_since(a.at) < FRESH_KEEP);
                        c.evict_over_budget();
                        c.release_evicted(cx);
                        cx.notify();
                    })
                    .is_ok();
                if !ok { break; }
                if !batch.is_empty() {
                    cx.background_executor().timer(Duration::from_millis(8)).await;
                }
            }
        });
        let atlas_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(ATLAS_SWEEP).await;
                if this.update(cx, |c, cx| c.release_stale_atlas(cx)).is_err() {
                    break;
                }
            }
        });
        let stats = Arc::new(crate::thumb_cache::CacheStats::default());
        let weak = cx.weak_entity();
        crate::thumb_cache::register(weak, stats.clone(), cx);
        // a changed limit applies at once (a lower one frees pictures now, not at the next miss)
        let sub = cx.observe_global::<crate::settings::Settings>(|this, cx| {
            let budget = crate::thumb_cache::budget(cx);
            if budget != this.budget {
                this.budget = budget;
                this.evict_over_budget();
                this.release_evicted(cx);
                cx.notify();
            }
        });
        Self {
            pool,
            map: HashMap::new(),
            thumb_use: HashMap::new(),
            thumb_cost: 0,
            thumb_ready: 0,
            tick: 0,
            evicted: Vec::new(),
            atlas_released: HashSet::new(),
            atlas_sweep_tick: 0,
            budget: crate::thumb_cache::budget(cx),
            stats,
            fresh: HashMap::new(),
            fresh_serial: 0,
            _task: task,
            _atlas_task: atlas_task,
            _settings_sub: sub,
        }
    }

    /// Tells the settings page how much this cache holds (two relaxed stores).
    fn publish(&self) {
        self.stats.set(self.thumb_cost, self.thumb_ready);
    }

    /// "Önbelleği temizle": drops every picture held (thumbnails, per-file and generic icons), so the
    /// next draw asks for them again. Pictures still being made stay pending. Returns (pictures
    /// dropped, pixel bytes of the tracked ones). Memory only: no file is touched, and Windows' own
    /// thumbnail cache is not asked about.
    pub fn clear_all(&mut self, cx: &mut Context<Self>) -> (usize, usize) {
        let mut images = 0usize;
        let mut dropped_keys = Vec::new();
        let evicted = &mut self.evicted;
        self.map.retain(|k, slot| match slot {
            Slot::Pending(_) => true,
            Slot::Ready(img) => {
                images += 1;
                evicted.push(img.clone());
                dropped_keys.push(*k);
                false
            }
            Slot::Failed => {
                dropped_keys.push(*k);
                false
            }
        });
        let mut bytes = 0usize;
        for k in dropped_keys {
            if let Some((_, b)) = self.thumb_use.remove(&k) {
                bytes += b;
                self.thumb_cost = self.thumb_cost.saturating_sub(cost(b));
            }
        }
        // (every made picture is gone; what is still tracked is pending)
        self.thumb_ready = 0;
        self.atlas_released.clear();
        self.fresh.clear();
        self.publish();
        self.release_evicted(cx);
        cx.notify();
        (images, bytes)
    }

    /// Returns the picture (if made) and, for a picture that has just arrived from the pool, the
    /// moment it did (only within `FRESH_WINDOW`; a cache hit has none). The cache itself is not
    /// changed by this report.
    fn lookup(&mut self, key: u64, make: impl FnOnce() -> Request, is_thumb: bool) -> (Option<Arc<RenderImage>>, Option<Arrival>) {
        if is_thumb {
            // every use refreshes recency, so on-screen images are the last to go
            self.tick += 1;
            let tick = self.tick;
            match self.thumb_use.get_mut(&key) {
                Some(u) => u.0 = tick,
                None => {
                    self.thumb_use.insert(key, (tick, 0));
                    self.thumb_cost += cost(0);
                }
            }
        }
        match self.map.get(&key) {
            Some(Slot::Ready(img)) => {
                // (it is being drawn again: GPUI uploads it if the sweep let the tile go)
                self.atlas_released.remove(&key);
                let img = img.clone();
                let arrived = self.fresh.get(&key).copied().filter(|a| a.fresh());
                (Some(img), arrived)
            }
            Some(Slot::Pending(_)) | Some(Slot::Failed) => (None, None),
            None => {
                // Bound generic non-LRU extension icons so folders with thousands of exotic
                // extensions cannot grow `self.map` without limit.
                if !is_thumb && self.map.len().saturating_sub(self.thumb_use.len()) > 512 {
                    let tracked = &self.thumb_use;
                    let evicted = &mut self.evicted;
                    self.map.retain(|k, slot| {
                        if tracked.contains_key(k) || matches!(slot, Slot::Pending(_)) {
                            return true;
                        }
                        if let Slot::Ready(img) = slot {
                            evicted.push(img.clone());
                        }
                        false
                    });
                    let map = &self.map;
                    self.fresh.retain(|k, _| map.contains_key(k));
                }
                let token = request_picture(&self.pool, make);
                self.map.insert(key, Slot::Pending(token));
                // (a new pending slot is charged at once; this is the only miss path that can put
                // the cache over its budget, so hits pay nothing here)
                self.evict_over_budget();
                (None, None)
            }
        }
    }

    /// Drops least recently used thumbnails until under budget (cheap check; the sort only
    /// runs when over budget, and then frees a batch down to 90 % to avoid doing it per frame).
    fn evict_over_budget(&mut self) {
        if self.thumb_cost > self.budget {
            // (which ones go is `rf_core::thumbcache::eviction_victims`, tested on its own)
            let items: Vec<(u64, u64, usize)> = self.thumb_use.iter().map(|(k, (t, b))| (*k, *t, *b)).collect();
            for key in rf_core::thumbcache::eviction_victims(&items, self.thumb_cost, self.budget) {
                if let Some((_, bytes)) = self.thumb_use.remove(&key) {
                    self.thumb_cost = self.thumb_cost.saturating_sub(cost(bytes));
                }
                self.atlas_released.remove(&key);
                self.fresh.remove(&key);
                match self.map.remove(&key) {
                    Some(Slot::Ready(img)) => {
                        self.evicted.push(img);
                        self.thumb_ready = self.thumb_ready.saturating_sub(1);
                    }
                    // (still being made: stop it instead of spending a decode on a picture that
                    // is off the screen and over budget)
                    Some(Slot::Pending(stamp)) => cancel_picture(&self.pool, key, stamp),
                    Some(Slot::Failed) | None => {}
                }
            }
        }
        self.publish();
    }

    /// Dropping the `Arc` is not enough: GPUI keeps an uploaded image in each window's sprite
    /// atlas until `drop_image`. Do it after the current window update (a window being updated
    /// is temporarily out of the app's window list, so an immediate call would miss it).
    fn release_evicted(&mut self, cx: &mut Context<Self>) {
        if self.evicted.is_empty() {
            return;
        }
        let imgs = std::mem::take(&mut self.evicted);
        cx.defer(move |cx| {
            for img in imgs {
                cx.drop_image(img, None);
            }
        });
    }

    /// Lets go of the GPU-side copy of pictures that have not been looked up since the last
    /// sweep (they are still cached, and GPUI uploads one again if it is drawn). For a folder of
    /// big previews the sprite atlas otherwise holds a second copy of the whole cache: 64 MB of
    /// pictures was 64 MB more in every window.
    fn release_stale_atlas(&mut self, cx: &mut Context<Self>) {
        // Fast idle bailout: if nothing was looked up since the last sweep and every cached
        // picture's atlas tile was already released, do zero work.
        if self.tick == 0 || (self.tick == self.atlas_sweep_tick && self.atlas_released.len() >= self.thumb_ready) {
            return;
        }
        let cutoff = self.atlas_sweep_tick;
        self.atlas_sweep_tick = self.tick;
        let stale = atlas_stale(&self.thumb_use, &self.atlas_released, cutoff);
        if stale.is_empty() {
            return;
        }
        for key in &stale {
            if let Some(Slot::Ready(img)) = self.map.get(key) {
                self.evicted.push(img.clone());
            }
        }
        self.atlas_released.extend(stale);
        self.release_evicted(cx);
    }

    /// Small shell icon for a row. Generic types are cached per extension, plain folders once; a folder that can have an icon of its
    /// own (`folder_has_own_icon`) is asked for it, like a program or a shortcut.
    pub fn icon(&mut self, dir: &Path, e: &Entry, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        self.icon_arrived(dir, e, cx).0
    }

    /// [`icon`](Self::icon) together with the moment the picture arrived from the pool, when it
    /// did so within the last `FRESH_WINDOW` (the list fades such a picture in once; see motion T4).
    pub fn icon_arrived(&mut self, dir: &Path, e: &Entry, cx: &mut Context<Self>) -> (Option<Arc<RenderImage>>, Option<Arrival>) {
        let unique = own_picture(e);
        let key = if unique && e.is_dir() {
            // (with the folder's time and attributes: an icon chosen later changes one of them, and the old picture is not kept)
            let generation = FOLDER_ICON_GEN.load(std::sync::atomic::Ordering::Relaxed);
            key_of(&[&"dirpath", &dir, &&*e.name, &e.modified_ms, &e.attrs, &ICON_PX, &generation])
        } else if e.is_dir() {
            key_of(&[&"dir", &ICON_PX])
        } else if unique {
            key_of(&[&"path", &dir, &&*e.name, &ICON_PX])
        } else {
            key_of(&[&"ext", &&*e.ext, &ICON_PX])
        };
        // Per-file icons (exe/lnk/…) are unbounded in number: keep them in the LRU too.
        // (the path is built only on a miss: a hit must not allocate one per row per frame)
        let r = self.lookup(key, || entry_request(key, dir, e, ICON_PX, unique, Kind::Icon), unique);
        self.release_evicted(cx);
        r
    }


    pub fn volume_icon(&mut self, path: &Path, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        let key = key_of(&[&"volume", &path, &ICON_PX]);
        let (picture, _) = self.lookup(
            key,
            || Request::new(key, path.to_path_buf(), ICON_PX, Kind::Icon),
            true,
        );
        self.release_evicted(cx);
        picture
    }

    /// Large thumbnail (falls back to the large icon when the file has no thumbnail).
    /// The shell's picture for a parsing name (an app of "All apps": `shell:AppsFolder\<id>`).
    /// Asked as a thumbnail: inside Brysk the icon of a Store app comes back as the shell's
    /// blank app placeholder, its thumbnail is the app's own logo.
    pub fn shell_icon(&mut self, parsing: &str, px: u32, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        let key = key_of(&[&"shell", &parsing, &px]);
        let path = std::path::PathBuf::from(parsing);
        let (r, _) = self.lookup(key, || Request::new(key, path, px, Kind::Thumbnail), true);
        self.release_evicted(cx);
        r
    }

    /// [`shell_icon`](Self::shell_icon) for a place whose picture depends on a state the shell keeps (the Recycle Bin: full or empty).
    /// The state is part of the key, so a picture made for one state is never shown for the other and a change of state asks the
    /// shell again; `shell_icon` itself keeps one picture for ever.
    pub fn shell_icon_state(&mut self, parsing: &str, px: u32, state: u8, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        let key = key_of(&[&"shell-state", &parsing, &px, &state]);
        let path = std::path::PathBuf::from(parsing);
        let (r, _) = self.lookup(key, || Request::new(key, path, px, Kind::Thumbnail), true);
        self.release_evicted(cx);
        r
    }

    pub fn thumbnail(&mut self, dir: &Path, e: &Entry, size: u32, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        self.thumbnail_as(dir, e, size, false, cx).0
    }

    /// [`thumbnail`](Self::thumbnail) together with the moment the picture arrived from the pool,
    /// when it did so within the last `FRESH_WINDOW` (see motion T4).
    pub fn thumbnail_arrived(&mut self, dir: &Path, e: &Entry, size: u32, cx: &mut Context<Self>) -> (Option<Arc<RenderImage>>, Option<Arrival>) {
        self.thumbnail_as(dir, e, size, false, cx)
    }

    /// The picture the user is looking at right now (the preview pane's, Quick Look's): made by the pool's urgent lane,
    /// at normal priority and not behind the list's own tiles. The list's tiles use `thumbnail`.
    pub fn pane_picture(&mut self, dir: &Path, e: &Entry, size: u32, cx: &mut Context<Self>) -> Option<Arc<RenderImage>> {
        self.thumbnail_as(dir, e, size, true, cx).0
    }

    fn thumbnail_as(&mut self, dir: &Path, e: &Entry, size: u32, urgent: bool, cx: &mut Context<Self>) -> (Option<Arc<RenderImage>>, Option<Arrival>) {
        let wants_thumb = crate::icons::has_thumbnail(e);
        let per_file = wants_thumb || own_picture(e);
        let key = if per_file && e.is_dir() && !wants_thumb {
            key_of(&[&"dirpathL", &dir, &&*e.name, &e.modified_ms, &e.attrs, &size])
        } else if per_file {
            file_picture_key(urgent && wants_thumb, dir, &e.name, &e.modified_ms, size)
        } else if e.is_dir() {
            key_of(&[&"dirL", &size])
        } else {
            key_of(&[&"extL", &&*e.ext, &size])
        };
        let kind = if wants_thumb { Kind::Thumbnail } else { Kind::Icon };
        // every per-file picture (an exe's or a shortcut's icon too) is in the LRU, or browsing
        // folders of programs would keep them all until the app closes
        // (the path is built only on a miss: a hit must not allocate one per tile per frame)
        let r = self.lookup(
            key,
            || {
                let mut req = entry_request(key, dir, e, size, per_file, kind);
                req.urgent = urgent && wants_thumb;
                req
            },
            per_file,
        );
        self.release_evicted(cx);
        r
    }

    pub fn cancel_pending(&mut self) {
        // (the pool's generation changes too: a request already on a worker answers with a token
        // nobody is waiting for, and is thrown away instead of landing on a newer request)
        self.pool.clear();
        let map = &mut self.map;
        map.retain(|_, s| !matches!(s, Slot::Pending(_)));
        let mut freed = 0;
        self.thumb_use.retain(|k, (_, b)| {
            let keep = map.contains_key(k);
            if !keep {
                freed += cost(*b);
            }
            keep
        });
        self.thumb_cost = self.thumb_cost.saturating_sub(freed);
        let map = &self.map;
        self.fresh.retain(|k, _| map.contains_key(k));
        self.publish();
    }
}

/// Whether an entry's icon is its own and not its kind's: a program, a shortcut and the like, and a folder that has
/// a custom or special icon (app bundles/packages, symlinks/aliases, customized folders, well-known macOS folders).
/// Plain folders share one generic folder icon instead of decoding and caching thousands of identical bitmaps.
fn own_picture(e: &Entry) -> bool {
    if e.link || e.is_alias() {
        return true;
    }
    if e.is_dir() {
        if e.is_package() || folder_has_own_icon(e.attrs) {
            return true;
        }
        #[cfg(target_os = "macos")]
        {
            return matches!(
                e.name.as_ref(),
                "Applications"
                    | "Desktop"
                    | "Documents"
                    | "Downloads"
                    | "Library"
                    | "Movies"
                    | "Music"
                    | "Pictures"
                    | "Public"
                    | "Developer"
                    | "Sites"
                    | "Users"
                    | "System"
                    | "此电脑"
                    | "iCloud Drive"
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            return e.name.as_ref() == "此电脑";
        }
    } else {
        has_unique_icon(&e.ext)
    }
}

#[cfg(test)]
mod tests {
    // (not `super::*`: the toolkit's glob import brings a `test` attribute of its own that shadows the standard one)
    use super::{atlas_stale, cost, file_picture_key, forget_pending, own_picture};

    #[test]
    fn shared_folder_icon_ignores_volume_and_missing_paths() {
        use rf_core::{Entry, EntryKind};
        use rf_mac::thumbs::{Kind, get_image};

        let volume = Entry::new("External", EntryKind::Dir, 0, 0, 0, 0);
        let folder = Entry::new("Missing", EntryKind::Dir, 0, 0, 0, 0);
        for size in [super::ICON_PX, 128] {
            let volume_request = super::entry_request(0, Path::new("/Volumes"), &volume, size, false, Kind::Icon);
            let folder_request = super::entry_request(0, Path::new("/missing"), &folder, size, false, Kind::Icon);
            assert!(volume_request.path.as_os_str().is_empty());
            assert!(folder_request.path.as_os_str().is_empty());
            let from_volume = get_image(Path::new("/"), size, volume_request.kind).unwrap();
            let from_missing = get_image(Path::new("/missing"), size, folder_request.kind).unwrap();
            assert_eq!((from_volume.width, from_volume.height), (size, size));
            assert_eq!(from_volume.data, from_missing.data);
        }
    }

    #[test]
    fn macos_packages_and_special_folders_have_pictures_of_their_own() {
        use rf_core::{Entry, EntryKind};
        let dir = |name| Entry::new(name, EntryKind::Dir, 0, 0, 0, 0);
        let file = |name| Entry::new(name, EntryKind::File, 1, 0, 0, 0);
        assert!(!own_picture(&dir("ordinary")));
        assert!(own_picture(&dir("Downloads")));
        assert!(own_picture(&dir("Example.app")));
        assert!(own_picture(&file("Example.icns")));
        assert!(!own_picture(&file("example.txt")));
    }
    use std::collections::{HashMap, HashSet};
    use std::path::Path;

    /// A picture asked for and dropped leaves nothing charged behind; one that holds pixels gives back what it cost.
    #[test]
    fn a_dropped_picture_takes_back_its_charge() {
        let mut thumb_use: HashMap<u64, (u64, usize)> = HashMap::new();
        let mut thumb_cost = 0usize;
        // what `lookup` does for a new picture: an entry with no pixels yet, charged the nominal cost
        thumb_use.insert(7, (1, 0));
        thumb_cost += cost(0);
        thumb_use.insert(8, (2, 4096));
        thumb_cost += cost(4096);
        assert!(thumb_cost > 0);
        forget_pending(&mut thumb_use, &mut thumb_cost, 7);
        assert!(!thumb_use.contains_key(&7));
        assert_eq!(thumb_cost, cost(4096), "only the other picture is still charged");
        // a key that is not tracked changes nothing
        forget_pending(&mut thumb_use, &mut thumb_cost, 99);
        assert_eq!(thumb_cost, cost(4096));
        forget_pending(&mut thumb_use, &mut thumb_cost, 8);
        assert_eq!((thumb_use.len(), thumb_cost), (0, 0));
    }

    /// Only pictures not used since the cutoff lose their GPU copy, and only once: one still on
    /// screen (its use is newer) keeps it, and a second sweep does not release it again.
    #[test]
    fn only_pictures_off_the_screen_lose_their_atlas_tile() {
        let mut used = HashMap::new();
        used.insert(1u64, (5u64, 100usize)); // last drawn before the cutoff
        used.insert(2u64, (11u64, 100)); // drawn after it
        used.insert(3u64, (5u64, 100));
        let released = std::collections::HashSet::new();
        assert_eq!(atlas_stale(&used, &released, 10), vec![1, 3]);
        let mut released = std::collections::HashSet::new();
        released.insert(1);
        assert_eq!(atlas_stale(&used, &released, 10), vec![3], "a picture already let go is not pushed again");
        assert!(atlas_stale(&used, &released, 0).is_empty(), "nothing was off-screen before the first sweep");
    }

    /// The pane's picture of a file never has the key of the list's picture of it, whatever the size; the same
    /// question always gets the same key.
    #[test]
    fn the_pane_has_keys_of_its_own() {
        let dir = Path::new(r"C:\pics");
        let list = file_picture_key(false, dir, "a.jpg", &5u64, 384);
        let pane = file_picture_key(true, dir, "a.jpg", &5u64, 384);
        assert_ne!(list, pane);
        assert_eq!(pane, file_picture_key(true, dir, "a.jpg", &5u64, 384));
        assert_ne!(pane, file_picture_key(true, dir, "a.jpg", &6u64, 384), "a changed file is a new picture");
        assert_ne!(pane, file_picture_key(true, dir, "a.jpg", &5u64, 1280), "another size is another picture");
    }
}
