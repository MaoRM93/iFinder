//! Embedded MacEverything C++ search & indexing engine for iFinder.
//!
//! Runs inside iFinder with an isolated cache directory (`~/Library/Application Support/iFinder/search-index`),
//! isolated log directory (`~/Library/Logs/iFinder/search`), `httpPort = 0`, and `lowMemoryMode = true`.
//!
//! Memory discipline:
//! - Started **lazily** on first search/rebuild (0 MB RAM & 0% CPU during normal browsing).
//! - Exclusions are passed directly into `rf_me_create` before scanning begins.
//! - Automatically persists and unloads after [`IDLE_UNLOAD_SECS`] of search inactivity,
//!   releasing freed pages back to macOS via `malloc_zone_pressure_relief`.

use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_void};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const IDLE_UNLOAD_SECS: u64 = 180;
const IDLE_CHECK_SECS: u64 = 30;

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
        excluded_paths: *const *const c_char,
        excluded_count: usize,
        http_port: u16,
    ) -> *mut RfEverythingEngine;
    fn rf_me_serve(handle: *mut RfEverythingEngine, fd: i32);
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
        cancelled: extern "C" fn(*const c_void) -> bool,
        accept: extern "C" fn(*const c_void, *const c_char, *const c_char) -> bool,
        filter_ctx: *const c_void,
        cb: HitCb,
        ctx: *mut c_void,
    ) -> i32;
    fn rf_me_search_content(
        handle: *mut RfEverythingEngine,
        query: *const c_char,
        limit: u32,
        cancelled: extern "C" fn(*const c_void) -> bool,
        accept: extern "C" fn(*mut c_void, *const c_char) -> bool,
        filter_ctx: *mut c_void,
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
static EXCLUDED: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
static LOADED: AtomicBool = AtomicBool::new(false);
static STOPPING: AtomicBool = AtomicBool::new(false);
static ACTIVE: RwLock<()> = RwLock::new(());
static LAST_USED_SEC: AtomicU64 = AtomicU64::new(0);
static REAPER_RUNNING: AtomicBool = AtomicBool::new(false);
static HTTP_PORT: AtomicU16 = AtomicU16::new(0);

fn engine_slot() -> &'static Mutex<Option<Arc<EngineBox>>> {
    ENGINE.get_or_init(|| Mutex::new(None))
}

fn excluded_slot() -> &'static Mutex<Vec<String>> {
    EXCLUDED.get_or_init(|| Mutex::new(Vec::new()))
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn touch_activity() {
    LAST_USED_SEC.store(now_secs(), Ordering::Relaxed);
}

fn product_dir() -> &'static str {
    if cfg!(debug_assertions) { "iFinder Debug" } else { "iFinder" }
}

/// Directory used for the current process’s persisted search index.
pub fn cache_dir() -> PathBuf {
    if cfg!(test) { return std::env::temp_dir().join(format!("ifinder-index-{}", std::process::id())); }
    if let Some(dir) = std::env::var_os("RUSTYFILES_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir).join("search-index");
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(product_dir())
        .join("search-index")
}

fn default_log_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("RUSTYFILES_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir).join("search-logs");
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("Library")
        .join("Logs")
        .join(product_dir())
        .join("search")
}

struct EngineUse {
    engine: Arc<EngineBox>,
    _active: std::sync::RwLockReadGuard<'static, ()>,
}

impl std::ops::Deref for EngineUse {
    type Target = EngineBox;
    fn deref(&self) -> &EngineBox {
        &self.engine
    }
}

fn ensure_reaper() {
    if REAPER_RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    let worker = std::thread::Builder::new()
        .name("rf-me-idle".into())
        .spawn(|| {
            while !STOPPING.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_secs(IDLE_CHECK_SECS));
                if STOPPING.load(Ordering::Acquire) {
                    break;
                }
                if now_secs().saturating_sub(LAST_USED_SEC.load(Ordering::Relaxed))
                    < IDLE_UNLOAD_SECS
                {
                    continue;
                }
                let Ok(_idle) = ACTIVE.try_write() else { continue };
                if now_secs().saturating_sub(LAST_USED_SEC.load(Ordering::Relaxed))
                    < IDLE_UNLOAD_SECS
                {
                    continue;
                }
                let Ok(mut slot) = engine_slot().lock() else { break };
                let Some(engine) = slot.as_ref() else { continue };
                let mut status = RfMeStatus::default();
                unsafe { rf_me_status(engine.0, &mut status) };
                if status.is_scanning || status.is_syncing {
                    continue;
                }
                let engine = slot.take();
                LOADED.store(false, Ordering::Release);
                drop(slot);
                drop(engine);
            }
            REAPER_RUNNING.store(false, Ordering::Release);
        });
    if worker.is_err() {
        REAPER_RUNNING.store(false, Ordering::Release);
    }
}

fn get_if_started() -> Option<EngineUse> {
    if STOPPING.load(Ordering::Acquire) {
        return None;
    }
    let active = ACTIVE.read().ok()?;
    if STOPPING.load(Ordering::Acquire) {
        return None;
    }
    let guard = engine_slot().lock().ok()?;
    let eng = guard.as_ref()?;
    Some(EngineUse {
        engine: Arc::clone(eng),
        _active: active,
    })
}

fn ensure_started() -> Option<EngineUse> {
    if STOPPING.load(Ordering::Acquire) {
        return None;
    }
    let active = ACTIVE.read().ok()?;
    if STOPPING.load(Ordering::Acquire) {
        return None;
    }
    touch_activity();
    let mut guard = engine_slot().lock().ok()?;
    if let Some(eng) = guard.as_ref() {
        return Some(EngineUse {
            engine: Arc::clone(eng),
            _active: active,
        });
    }
    #[cfg(not(test))]
    let root = CString::new("/").unwrap();
    #[cfg(test)]
    let root = CString::new(std::env::temp_dir().join(format!("ifinder-test-{}", std::process::id())).as_os_str().as_encoded_bytes()).unwrap();
    let cache = CString::new(cache_dir().as_os_str().as_encoded_bytes())
        .unwrap_or_else(|_| CString::new("/tmp/ifinder-search-index").unwrap());
    let logs = CString::new(default_log_dir().to_string_lossy().as_bytes())
        .unwrap_or_else(|_| CString::new("/tmp/ifinder-search-logs").unwrap());
    let excl_owned: Vec<String> = excluded_slot()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let c_excl: Vec<CString> = excl_owned
        .iter()
        .filter_map(|p| CString::new(p.as_str()).ok())
        .collect();
    let ptrs: Vec<*const c_char> = c_excl.iter().map(|s| s.as_ptr()).collect();
    let http_port = 0; // The lightweight listener owns the port across idle unloads.
    let ptr = unsafe {
        rf_me_create(
            root.as_ptr(),
            cache.as_ptr(),
            logs.as_ptr(),
            ptrs.as_ptr(),
            ptrs.len(),
            http_port,
        )
    };
    if !ptr.is_null() {
        let arc = Arc::new(EngineBox(ptr));
        *guard = Some(Arc::clone(&arc));
        LOADED.store(true, Ordering::Release);
        drop(guard);
        touch_activity();
        ensure_reaper();
        Some(EngineUse {
            engine: arc,
            _active: active,
        })
    } else {
        None
    }
}

/// Unloads the embedded engine to reclaim RAM while allowing future searches to restart it lazily.
pub fn unload() {
    let Ok(_idle) = ACTIVE.write() else { return };
    let engine = engine_slot().lock().ok().and_then(|mut g| g.take());
    LOADED.store(false, Ordering::Release);
    drop(engine);
}

/// Gracefully shuts down the embedded engine on process exit and persists the index to disk.
pub fn shutdown() {
    STOPPING.store(true, Ordering::Release);
    unload();
}

/// Returns whether the embedded engine is currently loaded in memory.
pub fn is_running() -> bool {
    ENGINE
        .get()
        .and_then(|slot| slot.lock().ok())
        .is_some_and(|g| g.is_some())
}

/// Nonblocking snapshot for UI rendering. Initialization may still be in progress.
pub fn is_loaded() -> bool {
    LOADED.load(Ordering::Acquire)
}

/// Returns the configured local HTTP port (0 when disabled).
pub fn http_port() -> u16 {
    HTTP_PORT.load(Ordering::Acquire)
}

/// Keep only the loopback listener alive between requests.
pub fn set_http_port(port: u16) {
    use std::net::{Ipv4Addr, TcpListener, TcpStream};
    use std::os::fd::IntoRawFd;
    static CONFIG: Mutex<()> = Mutex::new(());
    let Ok(_lock) = CONFIG.lock() else { return };
    let old = http_port();
    if old == port { return; }
    let local = Ipv4Addr::LOCALHOST;
    let listener = if port == 0 { None } else {
        let Ok(socket) = TcpListener::bind((local, port)) else { return };
        Some(socket)
    };
    HTTP_PORT.store(port, Ordering::Release);
    if old != 0 {
        // Wake a blocking accept without polling while idle.
        let _ = TcpStream::connect_timeout(&(local, old).into(), Duration::from_millis(50));
    }
    let Some(listener) = listener else { return };
    let result = std::thread::Builder::new().name("rf-me-mcp".into()).spawn(move || {
        while http_port() == port && !STOPPING.load(Ordering::Acquire) {
            let (stream, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(_) => { std::thread::sleep(Duration::from_millis(250)); continue; }
            };
            if http_port() != port { break; }
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
            if !matches!(stream.peek(&mut [0; 1]), Ok(1)) { continue; }
            let Some(eng) = ensure_started() else { continue };
            // Incremental loading is asynchronous. Hold the read lease until the reply is sent.
            for _ in 0..200 {
                if http_port() != port || STOPPING.load(Ordering::Acquire) { return; }
                let mut status = RfMeStatus::default();
                unsafe { rf_me_status(eng.0, &mut status) };
                if !status.is_scanning || status.live_records > 0 { break; }
                std::thread::sleep(Duration::from_millis(50));
            }
            unsafe { rf_me_serve(eng.0, stream.into_raw_fd()) };
            touch_activity();
        }
    });
    if result.is_err() { HTTP_PORT.store(0, Ordering::Release); }
}

/// Stores excluded paths and forwards them to the engine ONLY if it is already running.
/// Does NOT cold-start the engine.
pub fn set_excluded_paths(paths: &[String]) {
    if let Ok(mut g) = excluded_slot().lock() {
        *g = paths.to_vec();
    }
    let Some(eng) = get_if_started() else { return };
    let cstrings: Vec<CString> = paths
        .iter()
        .filter_map(|p| CString::new(p.as_str()).ok())
        .collect();
    let ptrs: Vec<*const c_char> = cstrings.iter().map(|s| s.as_ptr()).collect();
    unsafe { rf_me_set_excluded_paths(eng.0, ptrs.as_ptr(), ptrs.len()) };
}

pub fn rebuild_index() -> bool {
    let Some(eng) = ensure_started() else { return false };
    touch_activity();
    let root = CString::new("/").unwrap();
    unsafe { rf_me_rescan(eng.0, root.as_ptr()) };
    true
}

pub fn rebuild_content_index() -> bool {
    let Some(eng) = ensure_started() else { return false };
    touch_activity();
    unsafe { rf_me_rebuild_content(eng.0) };
    true
}

pub fn compact_index() {
    if let Some(eng) = get_if_started() {
        unsafe { rf_me_compact(eng.0) };
    }
}

/// Returns engine status ONLY if already running (never cold-starts the engine).
pub fn status_if_running() -> Option<EngineStatus> {
    let eng = get_if_started()?;
    let mut raw = RfMeStatus::default();
    unsafe { rf_me_status(eng.0, &mut raw) };
    Some(EngineStatus {
        total_records: raw.total_records,
        live_records: raw.live_records,
        content_indexed: raw.content_indexed,
        is_scanning: raw.is_scanning,
        is_monitoring: raw.is_monitoring,
        is_syncing: raw.is_syncing,
    })
}

pub fn status() -> EngineStatus {
    status_if_running().unwrap_or_default()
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
        is_dir: kind == 2, // MacEverything FileRecord: 1 = file, 2 = directory.
        size,
        modified_ms: mod_time_sec.saturating_mul(1000),
        snippet: snippet_str,
    });
}

pub fn search(query: &str, limit: u32, use_trigram: bool) -> Option<Vec<SearchHit>> {
    search_filtered(query, limit, use_trigram, &|| false, &|_, _| true)
}

// C++ completes all parallel scan work before returning. No callback escapes this call.
pub fn search_filtered(query: &str, limit: u32, use_trigram: bool,
    cancelled: &(dyn Fn() -> bool + Sync), accept: &(dyn Fn(&str, &std::path::Path) -> bool + Sync)) -> Option<Vec<SearchHit>> {
    struct Filter<'a> {
        cancel: &'a (dyn Fn() -> bool + Sync),
        accept: &'a (dyn Fn(&str, &std::path::Path) -> bool + Sync),
    }
    extern "C" fn stop(ctx: *const c_void) -> bool {
        let f = unsafe { &*ctx.cast::<Filter>() };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(f.cancel)).unwrap_or(true)
    }
    extern "C" fn keep(ctx: *const c_void, name: *const c_char, path: *const c_char) -> bool {
        let f = unsafe { &*ctx.cast::<Filter>() };
        let name = unsafe { CStr::from_ptr(name) }.to_string_lossy();
        let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (f.accept)(&name, std::path::Path::new(path.as_ref())))).unwrap_or(false)
    }
    let filter = Filter { cancel: cancelled, accept };
    if cancelled() { return None; }
    let eng = ensure_started()?;
    touch_activity();
    let c_query = CString::new(query).ok()?;
    let mut hits = Vec::with_capacity(limit.min(512) as usize);
    let rc = unsafe {
        rf_me_search(
            eng.0,
            c_query.as_ptr(),
            limit,
            use_trigram,
            stop, keep, (&filter as *const Filter).cast(),
            collect_hit,
            (&mut hits as *mut Vec<SearchHit>) as *mut c_void,
        )
    };
    if rc < 0 { None } else { Some(hits) }
}

pub fn search_content(query: &str, limit: u32, cancelled: &dyn Fn() -> bool,
    accept: &mut dyn FnMut(&std::path::Path) -> bool) -> Option<Vec<SearchHit>> {
    // The C++ visitor is synchronous, serial and never retains the context.
    struct Filter<'a> {
        cancelled: &'a dyn Fn() -> bool,
        accept: &'a mut dyn FnMut(&std::path::Path) -> bool,
    }
    extern "C" fn stop(ctx: *const c_void) -> bool {
        let f = unsafe { &*ctx.cast::<Filter>() };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(f.cancelled)).unwrap_or(true)
    }
    extern "C" fn keep(ctx: *mut c_void, path: *const c_char) -> bool {
        let f = unsafe { &mut *ctx.cast::<Filter>() };
        let path = unsafe { CStr::from_ptr(path) }.to_string_lossy();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(||
            (f.accept)(std::path::Path::new(path.as_ref())))).unwrap_or(false)
    }
    if cancelled() || limit == 0 { return None; }
    let mut filter = Filter { cancelled, accept };
    let eng = ensure_started()?;
    touch_activity();
    let c_query = CString::new(query).ok()?;
    let mut hits = Vec::with_capacity(limit.min(256) as usize);
    let rc = unsafe {
        rf_me_search_content(
            eng.0,
            c_query.as_ptr(),
            limit,
            stop, keep, (&mut filter as *mut Filter).cast(),
            collect_hit,
            (&mut hits as *mut Vec<SearchHit>) as *mut c_void,
        )
    };
    if rc < 0 { None } else { Some(hits) }
}

pub fn recent(limit: u32) -> Option<Vec<SearchHit>> {
    let eng = ensure_started()?;
    touch_activity();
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


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_listener_survives_unload() {
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        let root = std::env::temp_dir().join(format!("ifinder-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("ifinderprobe.txt"), b"test").unwrap();
        let port = TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
        set_http_port(port);
        assert!(!is_loaded());
        for _ in 0..2 {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(15))).unwrap();
            s.write_all(b"GET /api/search?q=ifinderprobe HTTP/1.0\r\n\r\n").unwrap();
            let mut reply = String::new();
            s.read_to_string(&mut reply).unwrap();
            assert!(reply.contains("ifinderprobe.txt"), "{reply}");
            unload();
            assert!(!is_loaded());
        }
        set_http_port(0);
        std::fs::remove_file(root.join("ifinderprobe.txt")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn file_and_directory_hits_keep_their_engine_type() {
        let mut hits = Vec::<SearchHit>::new();
        let ctx = (&mut hits as *mut Vec<SearchHit>).cast();
        unsafe {
            collect_hit(ctx, c"report.txt".as_ptr(), c"/docs/report.txt".as_ptr(), 1, 4, 0, std::ptr::null());
            collect_hit(ctx, c"docs".as_ptr(), c"/docs".as_ptr(), 2, 0, 0, std::ptr::null());
        }
        assert_eq!(hits.len(), 2);
        assert!(!hits[0].is_dir);
        assert!(hits[1].is_dir);
    }
}
