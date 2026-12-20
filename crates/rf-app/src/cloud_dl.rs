//! Cloud file download coordinator and pie-chart ("披萨饼") progress indicator.
//!
//! When the user opens a cloud-only (dataless) file, we download it first via `rf_mac::cloud`
//! before launching the third-party app so the app never blocks/beachballs on kernel materialisation.
//! While downloading, the file's cloud badge turns into a circular pie-chart progress icon.

use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui_kit::*;

/// Paths currently downloading from iCloud / File Provider: `path -> progress (0.0..=1.0, or None while starting)`.
static ACTIVE: LazyLock<Mutex<HashMap<PathBuf, Option<f32>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Paths that just finished downloading (kept briefly so the cloud badge hides before the watcher refreshes `Entry.attrs`).
static RECENTLY_DONE: LazyLock<Mutex<HashMap<PathBuf, Instant>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

const DONE_GRACE: Duration = Duration::from_secs(5);
const PIE_PX: usize = 32;
const PIE_STEPS: usize = 36;
const PIE_CACHE_MAX: usize = 144;

static PIE_PICTURES: LazyLock<Mutex<HashMap<(u32, u8), Arc<RenderImage>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Returns `Some(frac)` if `path` is currently downloading from the cloud (`None` inside `Some` means indeterminate/starting).
pub fn progress(path: &Path) -> Option<Option<f32>> {
    ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).get(path).copied()
}

/// Returns `true` if `path` finished downloading within the last few seconds.
pub fn recently_downloaded(path: &Path) -> bool {
    let mut map = RECENTLY_DONE.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    map.retain(|_, at| now.duration_since(*at) < DONE_GRACE);
    map.contains_key(path)
}

fn refresh_all_windows(cx: &mut App) {
    for handle in cx.windows() {
        let _ = handle.update(cx, |_, window, _| window.refresh());
    }
}

/// Downloads `path` if it is a cloud dataless placeholder, then runs `action(path)` on a background thread.
///
/// If `path` is already local, `action(path)` runs immediately on a background thread with zero overhead.
/// If `path` is already being downloaded, this call is a no-op to prevent duplicate downloads/launches.
pub fn download_then(path: PathBuf, cx: &mut App, action: impl FnOnce(PathBuf) + Send + 'static) {
    if !rf_mac::cloud::is_dataless(&path) {
        std::thread::spawn(move || action(path));
        return;
    }

    {
        let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
        if active.contains_key(&path) {
            return;
        }
        active.insert(path.clone(), None);
    }
    refresh_all_windows(cx);

    let (tx, mut rx) = futures::channel::mpsc::unbounded::<Option<f32>>();
    let (done_tx, done_rx) = futures::channel::oneshot::channel::<anyhow::Result<()>>();
    let dl_path = path.clone();

    std::thread::Builder::new()
        .name("rf-cloud-dl".into())
        .spawn(move || {
            let res = rf_mac::cloud::ensure_downloaded(&dl_path, move |frac| {
                let _ = tx.unbounded_send(frac);
            });
            let _ = done_tx.send(res);
        })
        .ok();

    cx.spawn(async move |cx| {
        let mut last_refresh = Instant::now();
        while let Some(frac) = rx.next().await {
            if let Ok(mut active) = ACTIVE.lock() {
                if let Some(slot) = active.get_mut(&path) {
                    *slot = frac;
                }
            }
            if last_refresh.elapsed() >= Duration::from_millis(80) {
                last_refresh = Instant::now();
                let _ = cx.update(refresh_all_windows);
            }
        }

        let res = done_rx.await.unwrap_or_else(|_| Err(anyhow::anyhow!("cloud download worker exited")));
        ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).remove(&path);
        match res {
            Ok(()) => {
                RECENTLY_DONE.lock().unwrap_or_else(|e| e.into_inner()).insert(path.clone(), Instant::now());
                let _ = cx.update(refresh_all_windows);
                std::thread::spawn(move || action(path));
            }
            Err(e) => {
                log::warn!("cloud download failed for {path:?}: {e}");
                let _ = cx.update(refresh_all_windows);
            }
        }
    })
    .detach();
}

/// Starts downloading a cloud placeholder without launching an app afterward (e.g. clicking the cloud icon).
pub fn download_only(path: PathBuf, cx: &mut App) {
    download_then(path, cx, |_| {});
}

/// Renders a circular pie-chart ("披萨饼") download progress icon at `size`.
pub fn pie_icon(frac: Option<f32>, color: Hsla, size: Pixels) -> Img {
    // Indeterminate / starting state shows a small starter wedge (~8%) so the user sees activity immediately.
    let f = frac.unwrap_or(0.08).clamp(0.05, 1.0);
    let step = ((f * PIE_STEPS as f32).round() as usize).clamp(1, PIE_STEPS) as u8;
    let c: Rgba = color.into();
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let (r, g, b) = (ch(c.r), ch(c.g), ch(c.b));
    let rgb_key = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);

    let image = {
        let mut cache = PIE_PICTURES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = cache.get(&(rgb_key, step)) {
            existing.clone()
        } else {
            if cache.len() >= PIE_CACHE_MAX {
                cache.clear();
            }
            let coverage = pie_coverage(PIE_PX, step as f32 / PIE_STEPS as f32);
            // GPUI expects straight-alpha BGRA.
            let mut px_buf = Vec::with_capacity(PIE_PX * PIE_PX * 4);
            for a in coverage {
                px_buf.extend_from_slice(&[b, g, r, a]);
            }
            let buf = image::RgbaImage::from_raw(PIE_PX as u32, PIE_PX as u32, px_buf).expect("size matches");
            let img_arc = Arc::new(RenderImage::new(vec![image::Frame::new(buf)]));
            cache.insert((rgb_key, step), img_arc.clone());
            img_arc
        }
    };

    img(image).size(size).flex_shrink_0()
}

/// Computes anti-aliased alpha coverage (`0..=255`) for a circular pie-chart progress icon:
/// - Outer thin ring around the circle
/// - Inner filled pie wedge ("披萨饼") sweeping clockwise from 12 o'clock by `frac * 2π`
fn pie_coverage(px_size: usize, frac: f32) -> Vec<u8> {
    let frac = frac.clamp(0.0, 1.0);
    let n = px_size as f32;
    let center = n * 0.5;
    let r_out = n * 0.44;     // outer ring outer radius (~14.1px at 32px)
    let r_in = n * 0.355;     // outer ring inner radius (~11.4px at 32px)
    let r_pie = n * 0.295;    // inner pie radius (~9.4px at 32px, leaving clean Finder-like gap)
    let sweep = frac * TAU;

    let mut out = vec![0u8; px_size * px_size];
    for y in 0..px_size {
        for x in 0..px_size {
            let dx = (x as f32 + 0.5) - center;
            let dy = (y as f32 + 0.5) - center;
            let dist = (dx * dx + dy * dy).sqrt();

            // Outer ring anti-aliased coverage
            let ring_outer = (r_out + 0.5 - dist).clamp(0.0, 1.0);
            let ring_inner = (dist - (r_in - 0.5)).clamp(0.0, 1.0);
            let ring_alpha = ring_outer * ring_inner;

            // Inner pie wedge coverage (clockwise from 12 o'clock: atan2(dx, -dy) in [0, TAU))
            let pie_disc = (r_pie + 0.5 - dist).clamp(0.0, 1.0);
            let pie_alpha = if pie_disc <= 0.0 || sweep <= 0.0 {
                0.0
            } else if frac >= 0.999 {
                pie_disc
            } else {
                let mut ang = dx.atan2(-dy);
                if ang < 0.0 {
                    ang += TAU;
                }
                // Angular AA width based on radius so radial edges are smooth (~1px wide).
                let aa = (1.0 / dist.max(1.0)).min(FRAC_PI_2 * 0.25);
                let start_edge = (ang / aa).clamp(0.0, 1.0);
                let end_edge = ((sweep - ang) / aa).clamp(0.0, 1.0);
                // Avoid dark notch right at the origin when dist < 1.0.
                let wedge = if dist < 1.0 { 1.0 } else { start_edge.min(end_edge) };
                pie_disc * wedge
            };

            let alpha = ring_alpha.max(pie_alpha).clamp(0.0, 1.0);
            out[y * px_size + x] = (alpha * 255.0).round() as u8;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{PIE_PX, pie_coverage};

    #[test]
    fn pie_coverage_fills_clockwise_from_top() {
        let half = pie_coverage(PIE_PX, 0.5);
        // Right side (3 o'clock, inside pie radius) should be filled at 50%.
        let right = half[(PIE_PX / 2) * PIE_PX + (PIE_PX / 2 + 5)];
        // Left side (9 o'clock, inside pie radius) should be empty at 50%.
        let left = half[(PIE_PX / 2) * PIE_PX + (PIE_PX / 2 - 5)];
        assert!(right > 200, "right quadrant should be filled at 50%, got {right}");
        assert!(left < 20, "left quadrant should be empty at 50%, got {left}");

        let full = pie_coverage(PIE_PX, 1.0);
        let full_left = full[(PIE_PX / 2) * PIE_PX + (PIE_PX / 2 - 5)];
        assert!(full_left > 200, "left quadrant should be filled at 100%, got {full_left}");
    }
}
