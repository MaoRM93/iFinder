//! macOS iCloud Drive / File Provider cloud placeholder detection, downloading, and progress reporting.
//!
//! Files evicted to the cloud ("Optimize Mac Storage") carry APFS `SF_DATALESS`. Passing such a
//! path directly to a third-party app causes the app to block on synchronous kernel materialisation
//! (often beachballing the app). Instead, we download the file first via `NSFileManager` and track
//! real-time progress via `NSProgress` file-URL subscribers (the same mechanism Finder uses).

use std::os::macos::fs::MetadataExt;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
#[allow(deprecated)]
use objc2_foundation::{
    NSError, NSFileManager, NSNumber, NSProgress, NSProgressUnpublishingHandler, NSString, NSURL,
    NSURLUbiquitousItemDownloadingErrorKey, NSURLUbiquitousItemPercentDownloadedKey,
};

/// APFS `SF_DATALESS` flag (`sys/stat.h`): file data lives in the cloud and is not yet local.
const SF_DATALESS: u32 = 0x4000_0000;

/// Returns `true` if `path` is an iCloud / File Provider dataless placeholder (not yet downloaded).
pub fn is_dataless(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|md| md.st_flags() & SF_DATALESS != 0)
        .unwrap_or(false)
}

struct SubscriberGuard(Retained<AnyObject>);

impl Drop for SubscriberGuard {
    fn drop(&mut self) {
        unsafe {
            NSProgress::removeSubscriber(&self.0);
        }
    }
}

/// Queries `NSURLUbiquitousItemPercentDownloadedKey` (0.0..=1.0) and any downloading error.
fn query_url_state(url: &NSURL) -> (Option<f32>, Option<String>) {
    let mut err_msg = None;
    let mut err_val: Option<Retained<AnyObject>> = None;
    if unsafe { url.getResourceValue_forKey_error(&mut err_val, NSURLUbiquitousItemDownloadingErrorKey) }.is_ok() {
        if let Some(obj) = err_val {
            if let Ok(ns_err) = obj.downcast::<NSError>() {
                err_msg = Some(ns_err.localizedDescription().to_string());
            }
        }
    }

    let mut pct: Option<f32> = None;
    let mut pct_val: Option<Retained<AnyObject>> = None;
    #[allow(deprecated)]
    if unsafe { url.getResourceValue_forKey_error(&mut pct_val, NSURLUbiquitousItemPercentDownloadedKey) }.is_ok() {
        if let Some(obj) = pct_val {
            if let Ok(num) = obj.downcast::<NSNumber>() {
                let v = num.doubleValue();
                if v.is_finite() && v >= 0.0 {
                    pct = Some((v / 100.0).clamp(0.0, 1.0) as f32);
                }
            }
        }
    }

    (pct, err_msg)
}

/// Ensures `path` is downloaded locally before returning.
///
/// Must be called on a background thread (blocks until materialisation completes or fails).
/// `on_progress` receives `Some(0.0..=1.0)` when determinate progress is available, or `None`
/// while waiting for progress to start.
pub fn ensure_downloaded(path: &Path, on_progress: impl Fn(Option<f32>) + Send + Sync + 'static) -> Result<()> {
    if !is_dataless(path) {
        return Ok(());
    }

    let path_str = path.to_str().context("non-UTF-8 path for cloud download")?;
    let ns_path = NSString::from_str(path_str);
    let url = NSURL::fileURLWithPath(&ns_path);

    // Subscribe to NSProgress published by bird / fileproviderd for this file URL.
    let progress_slot: Arc<Mutex<Option<Retained<NSProgress>>>> = Arc::new(Mutex::new(None));
    let slot_for_block = progress_slot.clone();
    let handler = RcBlock::new(move |prog: NonNull<NSProgress>| -> NSProgressUnpublishingHandler {
        let retained = unsafe { Retained::retain(prog.as_ptr()) };
        if let Ok(mut guard) = slot_for_block.lock() {
            *guard = retained;
        }
        std::ptr::null_mut()
    });
    let _subscriber = unsafe {
        let handler_ptr = RcBlock::as_ptr(&handler) as *mut _;
        SubscriberGuard(NSProgress::addSubscriberForFileURL_withPublishingHandler(&url, handler_ptr))
    };

    on_progress(None);

    // Ask NSFileManager to start downloading the ubiquitous / File Provider item.
    let fm = NSFileManager::defaultManager();
    if let Err(err) = fm.startDownloadingUbiquitousItemAtURL_error(&url) {
        log::info!("startDownloadingUbiquitousItemAtURL({path:?}): {err}; falling back to read materialisation");
        // Fallback for non-ubiquitous dataless File Provider items: trigger materialisation on a helper thread.
        let p_fallback = path.to_path_buf();
        std::thread::Builder::new()
            .name("rf-cloud-read".into())
            .spawn(move || {
                use std::io::Read;
                if let Ok(mut f) = std::fs::File::open(&p_fallback) {
                    let mut buf = [0u8; 1];
                    let _ = f.read(&mut buf);
                }
            })
            .ok();
    }

    let started = Instant::now();
    let timeout = Duration::from_secs(30 * 60);
    let mut last_reported: Option<f32> = None;

    loop {
        if !is_dataless(path) {
            if !path.exists() {
                anyhow::bail!("cloud item disappeared during download: {path:?}");
            }
            on_progress(Some(1.0));
            return Ok(());
        }

        if started.elapsed() > timeout {
            anyhow::bail!("cloud download timed out for {path:?}");
        }

        // Prefer NSProgress fractionCompleted (real-time from bird/fileproviderd).
        let mut frac: Option<f32> = progress_slot
            .lock()
            .ok()
            .and_then(|g| g.as_ref().cloned())
            .and_then(|p| {
                if p.isIndeterminate() {
                    None
                } else {
                    let v = p.fractionCompleted();
                    if v.is_finite() { Some(v.clamp(0.0, 1.0) as f32) } else { None }
                }
            });

        // Fallback to NSURL resource values (and check for download errors).
        let fresh_url = NSURL::fileURLWithPath(&ns_path);
        let (url_pct, err_msg) = query_url_state(&fresh_url);
        if let Some(msg) = err_msg {
            anyhow::bail!("cloud download failed for {path:?}: {msg}");
        }
        if frac.is_none() {
            frac = url_pct;
        }

        let changed = match (last_reported, frac) {
            (Some(a), Some(b)) => (a - b).abs() >= 0.01,
            (None, Some(_)) => true,
            _ => false,
        };
        if changed {
            last_reported = frac;
            on_progress(frac);
        }

        std::thread::sleep(Duration::from_millis(100));
    }
}
