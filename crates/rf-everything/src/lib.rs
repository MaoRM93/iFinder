//! Embedded MacEverything C++ search & indexing engine for iFinder.
//!
//! Runs inside iFinder with an isolated cache directory (`~/Library/Application Support/iFinder/search-index`),
//! isolated log directory (`~/Library/Logs/iFinder/search`), and `httpPort = 0`, so it never conflicts with
//! any standalone installation of MacEverything.app.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_void};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct RfMeStatus {
    total_records: u64,
    live_records: u64,
    content_indexed: u64,
    is_scanning: bool,
    is_monitoring: bool,
    is_syncing: bool,
}

enum RfEverythingEngine {}

type HitCb = unsafe extern "C" fn(
    ctx: *mut c_void,
    name: *const c_char,
    full_path: *const c_char,
    kind: u8,
    size: u64,
    mod_time_sec: i64,
    snippet: *const c_char,
);

unsafe extern "C" {
    fn rf_me_create(
        scan_root: *const c_char,
        cache_dir: *const c_char,
        log_dir: *const c_char,
    ) -> *mut RfEverythingEngine;
    fn rf_me_destroy(handle: *mut RfEverythingEngine);
    fn rf_me_set_excluded_paths(
        handle: *mut RfEverythingEngine,
        paths: *const *const c_char,
        count: usize,
    );
    fn rf_me_rescan(handle: *mut RfEverythingEngine, dir: *const c_char);
    fn rf_me_rebuild_content(handle: *mut RfEverythingEngine);
    fn rf_me_compact(handle: *mut RfEverythingEngine);
    fn rf_me_status(handle: *mut RfEverythingEngine, out: *mut RfMeStatus);
    fn rf_me_search(
        handle: *mut RfEverythingEngine,
        query: *const c_char,
        limit: u32,
        use_trigram: bool,
        cb: HitCb,
        ctx: *mut c_void,
    ) -> i32;
    fn rf_me_search_content(
        handle: *mut RfEverythingEngine,
        query: *const c_char,
        limit: u32,
        cb: HitCb,
        ctx: *mut c_void,
    ) -> i32;
    fn rf_me_recent(
        handle: *mut RfEverythingEngine,
        limit: u32,
        cb: HitCb,
        ctx: *mut c_void,
    ) -> i32;
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified_ms: i64,
    pub snippet: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct EngineStatus {
    pub total_records: u64,
    pub live_records: u64,
    pub content_indexed: u64,
    pub is_scanning: bool,
    pub is_monitoring: bool,
    pub is_syncing: bool,
}

struct EngineBox(*mut RfEverythingEngine);

// ServiceEngine in MacEverything/Core uses internal shared_mutex / dispatch queues for thread safety.
unsafe impl Send for EngineBox {}
unsafe impl Sync for EngineBox {}

impl Drop for EngineBox {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { rf_me_destroy(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

static ENGINE: OnceLock<Mutex<Option<Arc<EngineBox>>>> = OnceLock::new();

fn engine_slot() -> &'static Mutex<Option<Arc<EngineBox>>> {
    ENGINE.get_or_init(|| Mutex::new(None))
}

fn default_cache_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("iFinder")
        .join("search-index")
}

fn default_log_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library")
        .join("Logs")
        .join("iFinder")
        .join("search")
}

/// Starts the embedded MacEverything engine if not already running.
static STOPPING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static ACTIVE: std::sync::RwLock<()> = std::sync::RwLock::new(());

struct EngineUse {
    engine: Arc<EngineBox>,
    _active: std::sync::RwLockReadGuard<'static, ()>,
}

impl std::ops::Deref for EngineUse {
    type Target = EngineBox;
    fn deref(&self) -> &EngineBox { &self.engine }
}

fn ensure_started() -> Option<EngineUse> {
    use std::sync::atomic::Ordering;
    if STOPPING.load(Ordering::Acquire) { return None; }
    let active = ACTIVE.read().unwrap();
    if STOPPING.load(Ordering::Acquire) { return None; }
    let mut guard = engine_slot().lock().unwrap();
    if let Some(eng) = guard.as_ref() {
        return Some(EngineUse { engine: Arc::clone(eng), _active: active });
    }
    let root = CString::new("/").unwrap();
    let cache = CString::new(default_cache_dir().to_string_lossy().as_bytes())
        .unwrap_or_else(|_| CString::new("/tmp/ifinder-search-index").unwrap());
    let logs = CString::new(default_log_dir().to_string_lossy().as_bytes())
        .unwrap_or_else(|_| CString::new("/tmp/ifinder-search-logs").unwrap());
    let ptr = unsafe { rf_me_create(root.as_ptr(), cache.as_ptr(), logs.as_ptr()) };
    if !ptr.is_null() {
        let arc = Arc::new(EngineBox(ptr));
        *guard = Some(Arc::clone(&arc));
        Some(EngineUse { engine: arc, _active: active })
    } else {
        None
    }
}

/// Gracefully shuts down the embedded engine and persists the index to disk.
pub fn shutdown() {
    STOPPING.store(true, std::sync::atomic::Ordering::Release);
    let _idle = ACTIVE.write().unwrap();
    let engine = engine_slot().lock().unwrap().take();
    drop(engine);
}

pub fn set_excluded_paths(paths: &[String]) {
    let Some(eng) = ensure_started() else { return };
    let cstrings: Vec<CString> = paths
        .iter()
        .filter_map(|p| CString::new(p.as_str()).ok())
        .collect();
    let ptrs: Vec<*const c_char> = cstrings.iter().map(|s| s.as_ptr()).collect();
    unsafe { rf_me_set_excluded_paths(eng.0, ptrs.as_ptr(), ptrs.len()) };
}

pub fn rebuild_index() -> bool {
    let Some(eng) = ensure_started() else { return false };
    let root = CString::new("/").unwrap();
    unsafe { rf_me_rescan(eng.0, root.as_ptr()) };
    true
}

pub fn rebuild_content_index() -> bool {
    let Some(eng) = ensure_started() else { return false };
    unsafe { rf_me_rebuild_content(eng.0) };
    true
}

pub fn compact_index() {
    if let Some(slot) = ENGINE.get() {
        if let Some(eng) = slot.lock().ok().and_then(|g| g.as_ref().map(Arc::clone)) {
            unsafe { rf_me_compact(eng.0) };
        }
    }
}

pub fn status() -> EngineStatus {
    let mut raw = RfMeStatus::default();
    if let Some(eng) = ensure_started() {
        unsafe { rf_me_status(eng.0, &mut raw) };
    }
    EngineStatus {
        total_records: raw.total_records,
        live_records: raw.live_records,
        content_indexed: raw.content_indexed,
        is_scanning: raw.is_scanning,
        is_monitoring: raw.is_monitoring,
        is_syncing: raw.is_syncing,
    }
}

unsafe extern "C" fn collect_hit(
    ctx: *mut c_void,
    name: *const c_char,
    full_path: *const c_char,
    kind: u8,
    size: u64,
    mod_time_sec: i64,
    snippet: *const c_char,
) {
    if ctx.is_null() || name.is_null() || full_path.is_null() {
        return;
    }
    let out = unsafe { &mut *(ctx as *mut Vec<SearchHit>) };
    let name_str = unsafe { CStr::from_ptr(name) }.to_string_lossy().into_owned();
    let path_str = unsafe { CStr::from_ptr(full_path) }.to_string_lossy().into_owned();
    let snippet_str = if snippet.is_null() {
        None
    } else {
        let s = unsafe { CStr::from_ptr(snippet) }.to_string_lossy().into_owned();
        if s.is_empty() { None } else { Some(s) }
    };
    out.push(SearchHit {
        name: name_str,
        path: PathBuf::from(path_str),
        is_dir: kind == 1,
        size,
        modified_ms: mod_time_sec.saturating_mul(1000),
        snippet: snippet_str,
    });
}

pub fn search(query: &str, limit: u32, use_trigram: bool) -> Option<Vec<SearchHit>> {
    let eng = ensure_started()?;
    let c_query = CString::new(query).ok()?;
    let mut hits = Vec::with_capacity(limit.min(512) as usize);
    let rc = unsafe {
        rf_me_search(
            eng.0,
            c_query.as_ptr(),
            limit,
            use_trigram,
            collect_hit,
            (&mut hits as *mut Vec<SearchHit>) as *mut c_void,
        )
    };
    if rc < 0 { None } else { Some(hits) }
}

pub fn search_content(query: &str, limit: u32) -> Option<Vec<SearchHit>> {
    let eng = ensure_started()?;
    let c_query = CString::new(query).ok()?;
    let mut hits = Vec::with_capacity(limit.min(256) as usize);
    let rc = unsafe {
        rf_me_search_content(
            eng.0,
            c_query.as_ptr(),
            limit,
            collect_hit,
            (&mut hits as *mut Vec<SearchHit>) as *mut c_void,
        )
    };
    if rc < 0 { None } else { Some(hits) }
}

pub fn recent(limit: u32) -> Option<Vec<SearchHit>> {
    let eng = ensure_started()?;
    let mut hits = Vec::with_capacity(limit.min(256) as usize);
    let rc = unsafe {
        rf_me_recent(
            eng.0,
            limit,
            collect_hit,
            (&mut hits as *mut Vec<SearchHit>) as *mut c_void,
        )
    };
    if rc < 0 { None } else { Some(hits) }
}
