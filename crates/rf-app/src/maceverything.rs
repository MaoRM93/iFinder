//! Embedded MacEverything search & indexing engine integration for iFinder.
//!
//! Runs directly inside iFinder via `rf_everything` with an isolated cache and log
//! directory, so it works out-of-the-box whether or not standalone MacEverything.app
//! is installed, and never conflicts with its port or index lock.

use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use crate::settings::Settings;

pub const DEFAULT_PORT: u16 = 19860;

pub const DEFAULT_EXCLUDED_PATHS: [&str; 15] = [
    "/System",
    "/usr",
    "/bin",
    "/sbin",
    "/private/etc",
    "/private/var",
    "/private/tmp",
    "/cores",
    "/dev",
    "/Volumes",
    "/Library/Caches",
    "/Library/Logs",
    "/Library/Updates",
    "/Library/Developer",
    "/opt/homebrew/Cellar",
];

const HOME_NOISE_EXCLUDES: [&str; 22] = [
    "Library/Caches",
    "Library/Logs",
    "Library/Saved Application State",
    "Library/WebKit",
    "Library/HTTPStorages",
    "Library/Cookies",
    "Library/Metadata",
    "Library/Suggestions",
    "Library/Biome",
    "Library/Trial",
    "Library/Assistant",
    "Library/Developer",
    "Library/Application Support/iFinder/search-index",
    "Library/Application Support/com.maceverything.app",
    "Library/Application Support/CrashReporter",
    ".rustup",
    ".cargo",
    ".gradle",
    ".pub-cache",
    ".cache",
    ".npm",
    ".pnpm-store",
];

const WECHAT_CONTAINER_IDS: [&str; 2] = [
    "com.tencent.xinWeChat",
    "com.tencent.WeChat",
];

/// High-churn WeChat container directories (relative to `Data/`) that trigger
/// frequent FSEvents replays without holding user-facing documents.
const WECHAT_CONTAINER_NOISE_EXCLUDES: [&str; 11] = [
    "Library/Caches",
    "Library/Logs",
    "Library/WebKit",
    "Library/HTTPStorages",
    "Library/Saved Application State",
    "tmp",
    "Documents/app_data/radium",
    "Documents/app_data/log",
    "Documents/app_data/crashinfo",
    "Documents/app_data/net",
    "Documents/app_data/ilink",
];

/// High-churn per-account subdirectories under `xwechat_files/<account>/`.
/// `msg/` (including `msg/file`, `msg/attach`, `msg/video`) is intentionally
/// NOT excluded so received WeChat files remain searchable.
const WECHAT_ACCOUNT_NOISE_EXCLUDES: [&str; 7] = [
    "cache",
    "db_storage",
    "temp",
    "apm_record",
    "business/emoticon",
    "business/xweb",
    "business/InputTemp",
];

fn push_unique_path(out: &mut Vec<String>, path: PathBuf) {
    let s = path.to_string_lossy().into_owned();
    if !out.iter().any(|e| e == &s) {
        out.push(s);
    }
}

/// Appends targeted WeChat cache/database/log exclusions for all detected accounts
/// while preserving `msg/` so received files, attachments, and videos stay indexed.
fn append_wechat_noise_excludes(home: &Path, out: &mut Vec<String>) {
    let containers_dir = home.join("Library/Containers");
    for bundle_id in WECHAT_CONTAINER_IDS {
        let data_dir = containers_dir.join(bundle_id).join("Data");
        if !data_dir.is_dir() {
            continue;
        }
        for rel in WECHAT_CONTAINER_NOISE_EXCLUDES {
            push_unique_path(out, data_dir.join(rel));
        }
        let xwechat_files = data_dir.join("Documents/xwechat_files");
        if let Ok(entries) = std::fs::read_dir(&xwechat_files) {
            for entry in entries.flatten() {
                let account_dir = entry.path();
                if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    continue;
                }
                for rel in WECHAT_ACCOUNT_NOISE_EXCLUDES {
                    push_unique_path(out, account_dir.join(rel));
                }
            }
        }
    }
}

/// Builds the full exclusion list passed to the embedded engine: user exclusions plus
/// system/cache/toolchain directories that would otherwise inflate index RAM by 5-10x.
fn effective_excluded_paths(user_excluded: &[String]) -> Vec<String> {
    let mut out: Vec<String> = user_excluded.to_vec();
    for p in DEFAULT_EXCLUDED_PATHS {
        if !out.iter().any(|e| e == p) {
            out.push(p.to_string());
        }
    }
    if let Some(home) = dirs::home_dir() {
        for rel in HOME_NOISE_EXCLUDES {
            push_unique_path(&mut out, home.join(rel));
        }
        // Startup, settings changes and consecutive content queries share discovery.
        // Never cache the user's own exclusions or permanently cache a denied read.
        static WECHAT: std::sync::Mutex<Option<(std::time::Instant, Vec<String>)>> =
            std::sync::Mutex::new(None);
        let mut cache = WECHAT.lock().unwrap_or_else(|e| e.into_inner());
        let (updated, paths) = cache.get_or_insert_with(|| {
            let mut paths = Vec::new();
            append_wechat_noise_excludes(&home, &mut paths);
            (std::time::Instant::now(), paths)
        });
        if updated.elapsed() >= std::time::Duration::from_secs(30) {
            paths.clear();
            append_wechat_noise_excludes(&home, paths);
            *updated = std::time::Instant::now();
        }
        for path in paths {
            if !out.contains(path) {
                out.push(path.clone());
            }
        }
    }
    let index_dir = rf_everything::cache_dir().to_string_lossy().into_owned();
    if !out.contains(&index_dir) {
        out.push(index_dir);
    }
    out
}

#[derive(Clone, Debug)]
pub struct Config {
    pub enabled: bool,
    pub port: u16,
    pub trigram: bool,
    pub case_sensitive: bool,
    pub regex: bool,
    pub whole_word: bool,
    pub match_filename: bool,
    pub limit: u32,
    pub excluded_paths: Vec<String>,
    pub mcp_enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            port: DEFAULT_PORT,
            trigram: false,
            case_sensitive: false,
            regex: false,
            whole_word: false,
            match_filename: false,
            limit: 60,
            excluded_paths: DEFAULT_EXCLUDED_PATHS.iter().map(|s| (*s).to_string()).collect(),
            mcp_enabled: false,
        }
    }
}

static CONFIG: OnceLock<RwLock<Config>> = OnceLock::new();

fn config_lock() -> &'static RwLock<Config> {
    CONFIG.get_or_init(|| RwLock::new(Config::default()))
}

pub fn sync_config(s: &Settings) {
    let excluded = s.mac_everything_excluded.clone();
    let enabled = s.mac_everything_enabled;
    let mcp_enabled = s.mac_everything_mcp_enabled;
    let port = if s.mac_everything_port == 0 { DEFAULT_PORT } else { s.mac_everything_port };
    let mut should_unload = false;
    let mut excl_changed = false;
    if let Ok(mut g) = config_lock().write() {
        should_unload = !enabled && rf_everything::is_running();
        excl_changed = g.excluded_paths != excluded;
        g.enabled = enabled;
        g.mcp_enabled = mcp_enabled;
        g.port = port;
        g.trigram = s.mac_everything_trigram;
        g.case_sensitive = s.mac_everything_case_sensitive;
        g.regex = s.mac_everything_regex;
        g.whole_word = s.mac_everything_whole_word;
        g.match_filename = s.mac_everything_match_filename;
        g.limit = s.mac_everything_limit.clamp(10, 500);
        g.excluded_paths = excluded.clone();
    }
    if crate::background::side_process() {
        return;
    }
    // Always keep the stored exclusion list up to date (cheap, never cold-starts the engine).
    if excl_changed || !rf_everything::is_running() {
        let effective = effective_excluded_paths(&excluded);
        rf_everything::set_excluded_paths(&effective);
    }
    let target_http_port = if enabled && mcp_enabled { port } else { 0 };
    if rf_everything::http_port() != target_http_port {
        rf_everything::set_http_port(target_http_port);
    }
    // Toggling search off immediately unloads the engine and returns its RAM to macOS.
    if should_unload {
        std::thread::Builder::new()
            .name("rf-me-unload".into())
            .spawn(rf_everything::unload)
            .ok();
    }
}

pub fn start_background() {
    // Lazy startup: only register effective exclusions without booting the C++ index engine.
    // The engine loads on-demand upon the first search and auto-unloads after idle inactivity.
    if !crate::background::side_process() {
        let cfg = current_config();
        let effective = effective_excluded_paths(&cfg.excluded_paths);
        rf_everything::set_excluded_paths(&effective);
        if cfg.enabled && cfg.mcp_enabled {
            rf_everything::set_http_port(cfg.port);
        }
    }
}

pub fn mcp_port() -> u16 {
    let port = current_config().port;
    if port == 0 { DEFAULT_PORT } else { port }
}

pub fn mcp_binary_path() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("MacEverythingMCP");
            if sibling.exists() {
                return sibling;
            }
        }
    }
    PathBuf::from("/Applications/iFinder.app/Contents/MacOS/MacEverythingMCP")
}

pub fn mcp_config_json() -> String {
    let bin = mcp_binary_path().to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
    let port = mcp_port();
    format!(
        "{{\n  \"mcpServers\": {{\n    \"maceverything\": {{\n      \"command\": \"{bin}\",\n      \"env\": {{\n        \"MACEVERYTHING_PORT\": \"{port}\"\n      }}\n    }}\n  }}\n}}"
    )
}

pub fn shutdown() {
    rf_everything::shutdown();
}

pub fn current_config() -> Config {
    config_lock().read().map(|g| g.clone()).unwrap_or_default()
}

pub fn is_enabled() -> bool {
    config_lock().read().map(|g| g.enabled).unwrap_or(true)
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
pub struct StatusInfo {
    pub total_records: u64,
    pub live_records: u64,
    pub content_indexed: u64,
    pub indexing: bool,
    pub monitoring: bool,
}

impl From<rf_everything::SearchHit> for SearchHit {
    fn from(h: rf_everything::SearchHit) -> Self {
        Self {
            name: h.name,
            path: h.path,
            is_dir: h.is_dir,
            size: h.size,
            modified_ms: h.modified_ms,
            snippet: h.snippet,
        }
    }
}

/// Builds the query string with MacEverything option prefixes (`regex:`, `case:`, `ww:`, `wfn:`)
/// when enabled in settings and not already specified by the user.
pub fn build_query(raw: &str, cfg: &Config) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut prefix = String::new();
    if cfg.regex && !trimmed.contains("regex:") {
        prefix.push_str("regex:");
    }
    if cfg.case_sensitive && !trimmed.contains("case:") {
        prefix.push_str("case:");
    }
    if cfg.whole_word && !cfg.regex && !trimmed.contains("ww:") {
        prefix.push_str("ww:");
    }
    if cfg.match_filename && !cfg.regex && !cfg.whole_word && !trimmed.contains("wfn:") {
        prefix.push_str("wfn:");
    }
    if prefix.is_empty() {
        trimmed.to_string()
    } else {
        format!("{prefix}{trimmed}")
    }
}

fn is_hidden_path(path: &Path, root: Option<&Path>) -> bool {
    let rel = root.and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path);
    rel.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.starts_with('.') && s != "." && s != "..")
    })
}

fn matches_root(path: &Path, root: &Path) -> bool {
    if root == Path::new("/") {
        return true;
    }
    path == root || path.starts_with(root)
}

// A parent directory match alone is not a filename match.
fn name_filter(raw: &str) -> impl Fn(&str) -> bool {
    let literal = plain_text(raw) && !raw.contains(['\"', '!']);
    let words: Vec<_> = raw.split_whitespace().map(str::to_lowercase).collect();
    move |name| {
        if !literal { return true; }
        let folded = name.to_lowercase();
        words.iter().all(|word| folded.contains(word))
    }
}

#[test]
fn search_rejects_parent_only_matches() {
    let accepts = name_filter("马克思");
    assert!(!accepts("图片"));
    assert!(accepts("回忆马克思恩格斯.pdf"));
}

#[test]
fn wechat_exclusions_preserve_msg_files_and_exclude_noise() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let mock_home = std::env::temp_dir().join(format!("ifinder_wechat_excl_{nanos}"));
    let data_dir = mock_home.join("Library/Containers/com.tencent.xinWeChat/Data");
    let account_dir = data_dir.join("Documents/xwechat_files/wxid_test_account");
    let msg_file_dir = account_dir.join("msg/file");
    std::fs::create_dir_all(&msg_file_dir).unwrap();

    let second = data_dir.join("Documents/xwechat_files/second");
    std::fs::create_dir_all(second.join("msg/video")).unwrap();
    let mut out = Vec::new();
    append_wechat_noise_excludes(&mock_home, &mut out);

    assert!(out.contains(&second.join("cache").to_string_lossy().into_owned()));
    for dir in [&second, &account_dir] {
        for rel in ["msg/file", "msg/attach", "msg/video"] {
            assert!(!out.iter().any(|p| dir.join(rel).starts_with(p)));
        }
    }

    // Container-level noise should be excluded.
    assert!(out.contains(&data_dir.join("Library/Caches").to_string_lossy().into_owned()));
    assert!(out.contains(&data_dir.join("Documents/app_data/radium").to_string_lossy().into_owned()));
    assert!(out.contains(&data_dir.join("tmp").to_string_lossy().into_owned()));

    // Per-account noise should be excluded.
    assert!(out.contains(&account_dir.join("cache").to_string_lossy().into_owned()));
    assert!(out.contains(&account_dir.join("db_storage").to_string_lossy().into_owned()));
    assert!(out.contains(&account_dir.join("business/emoticon").to_string_lossy().into_owned()));

    // Received WeChat files under msg/ must NOT be excluded by any prefix.
    let msg_file_str = msg_file_dir.to_string_lossy().into_owned();
    assert!(!out.iter().any(|excl| msg_file_str.starts_with(excl)));

    // Calling again should not produce duplicates.
    let len_before = out.len();
    append_wechat_noise_excludes(&mock_home, &mut out);
    assert_eq!(out.len(), len_before);

    let _ = std::fs::remove_dir_all(&mock_home);
}

/// Queries the embedded MacEverything engine.
/// Returns `None` when disabled or cancelled.
pub fn search_with_cancel(raw_query: &str, is_cancelled: &(dyn Fn() -> bool + Sync)) -> Option<Vec<SearchHit>> {
    if is_cancelled() {
        return None;
    }
    let cfg = current_config();
    if !cfg.enabled {
        return None;
    }
    let query = build_query(raw_query, &cfg);
    if query.is_empty() {
        return Some(Vec::new());
    }
    let accepts = name_filter(raw_query);
    let hits = rf_everything::search_filtered(&query, cfg.limit, cfg.trigram, is_cancelled, &|name, _| accepts(name))?;
    if is_cancelled() { return None; }
    Some(hits.into_iter().map(SearchHit::from).collect())
}

/// Queries the embedded MacEverything engine scoped to `root` for FolderView search.
pub fn search_in_root(
    raw_query: &str,
    root: &Path,
    include_hidden: bool,
    max_results: u32,
    is_cancelled: &(dyn Fn() -> bool + Sync),
) -> Option<Vec<SearchHit>> {
    if is_cancelled() {
        return None;
    }
    let cfg = current_config();
    if !cfg.enabled {
        return None;
    }
    let query = build_query(raw_query, &cfg);
    if query.is_empty() {
        return Some(Vec::new());
    }
    let accepts = name_filter(raw_query);
    let hits = rf_everything::search_filtered(&query, max_results, cfg.trigram, is_cancelled, &|name, path| {
        matches_root(path, root) && (include_hidden || !is_hidden_path(path, Some(root))) && accepts(name)
    })?;
    if is_cancelled() { return None; }
    Some(hits.into_iter().take(max_results as usize).map(SearchHit::from).collect())
}

/// Keep filename operators out of literal full-text searches.
pub fn plain_text(query: &str) -> bool {
    !query.trim().is_empty() && !query.contains(['*', '?', ':', '|', '/']) && !current_config().regex
}

/// Supplement the optional embedded text index with macOS Spotlight.
pub fn search_content_in_root(
    query: &str, root: &Path, include_hidden: bool, limit: usize,
    seen: &mut std::collections::HashSet<PathBuf>, cancelled: &dyn Fn() -> bool,
) -> Option<Vec<SearchHit>> {
    let text = query.trim();
    if text.is_empty() || limit == 0 || cancelled() || !root.is_dir() { return Some(Vec::new()); }
    let cfg = current_config();
    let excluded = effective_excluded_paths(&cfg.excluded_paths);
    let mut keep = |path: &Path| matches_root(path, root) && path != root
        && (include_hidden || !is_hidden_path(path, Some(root)))
        && !excluded.iter().any(|p| !p.is_empty() && path.starts_with(p))
        && seen.insert(path.to_owned());
    let embedded = cfg.enabled.then(|| rf_everything::search_content(
        text, limit.min(5000) as u32, cancelled, &mut keep)).flatten();
    let available = embedded.is_some();
    let mut out: Vec<SearchHit> = embedded.into_iter().flatten().map(Into::into).collect();
    if cancelled() { return None; }
    if out.len() >= limit { return Some(out); }
    let mut accept = |hit: SearchHit| {
        if out.len() < limit && !hit.is_dir && keep(&hit.path) { out.push(hit); }
    };
    let literal = text.replace('\\', "\\\\").replace('"', "\\\"").replace('*', "\\*");
    let raw = format!(r#"kMDItemTextContent == "*{literal}*"cd"#);
    let result = rf_mac::search::spotlight_search(&[root.to_owned()], &raw, limit.saturating_mul(4).min(50_000), cancelled, &mut |batch| {
        for h in batch {
            accept(SearchHit { name: h.entry.name.to_string(), path: h.path, is_dir: h.entry.is_dir(),
                size: h.entry.size, modified_ms: h.entry.modified_ms, snippet: None });
        }
    });
    (!cancelled() && (available || result.is_ok())).then_some(out)
}

/// Queries MacEverything's status ONLY if already running (never cold-starts the engine).
pub fn status() -> Option<StatusInfo> {
    if !is_enabled() {
        return None;
    }
    let st = rf_everything::status_if_running()?;
    Some(StatusInfo {
        total_records: st.total_records,
        live_records: st.live_records,
        content_indexed: st.content_indexed,
        indexing: st.is_scanning || st.is_syncing,
        monitoring: st.is_monitoring,
    })
}

pub fn is_engine_loaded() -> bool {
    rf_everything::is_loaded()
}

/// Triggers full index rebuild on the embedded MacEverything engine.
pub fn rebuild_index() -> bool {
    rf_everything::rebuild_index()
}

/// Triggers content index rebuild on the embedded MacEverything engine.
pub fn rebuild_content_index() -> bool {
    rf_everything::rebuild_content_index()
}
