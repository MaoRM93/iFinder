//! Client bridge to the local MacEverything HTTP engine (`127.0.0.1:<port>`).
//!
//! Replaces HyperSearch's built-in file index search when MacEverything is enabled
//! and running, falling back seamlessly to `rf_mac::indexer` otherwise.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use serde::Deserialize;

use crate::settings::Settings;

pub const DEFAULT_PORT: u16 = 19860;

pub const DEFAULT_EXCLUDED_PATHS: [&str; 8] = [
    "/System",
    "/usr",
    "/bin",
    "/sbin",
    "/private/etc",
    "/private/var",
    "/private/tmp",
    "/cores",
];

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
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            port: DEFAULT_PORT,
            trigram: true,
            case_sensitive: false,
            regex: false,
            whole_word: false,
            match_filename: false,
            limit: 60,
            excluded_paths: DEFAULT_EXCLUDED_PATHS.iter().map(|s| (*s).to_string()).collect(),
        }
    }
}

static CONFIG: OnceLock<RwLock<Config>> = OnceLock::new();

fn config_lock() -> &'static RwLock<Config> {
    CONFIG.get_or_init(|| RwLock::new(Config::default()))
}

pub fn sync_config(s: &Settings) {
    if let Ok(mut g) = config_lock().write() {
        g.enabled = s.mac_everything_enabled;
        g.port = if s.mac_everything_port == 0 { DEFAULT_PORT } else { s.mac_everything_port };
        g.trigram = s.mac_everything_trigram;
        g.case_sensitive = s.mac_everything_case_sensitive;
        g.regex = s.mac_everything_regex;
        g.whole_word = s.mac_everything_whole_word;
        g.match_filename = s.mac_everything_match_filename;
        g.limit = s.mac_everything_limit.clamp(10, 500);
        g.excluded_paths = s.mac_everything_excluded.clone();
    }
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
}

#[derive(Debug, Clone)]
pub struct StatusInfo {
    pub total_records: u64,
    pub indexing: bool,
}

#[derive(Deserialize)]
struct ApiSearchResponse {
    #[serde(default)]
    results: Vec<ApiSearchResult>,
}

#[derive(Deserialize)]
struct ApiSearchResult {
    name: String,
    path: String,
    #[serde(rename = "type", default)]
    kind: u8,
}

#[derive(Deserialize)]
struct ApiStatusResponse {
    #[serde(alias = "totalRecords", alias = "recordCount", default)]
    total_records: u64,
    #[serde(alias = "isIndexing", alias = "indexing", default)]
    indexing: bool,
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

fn url_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 16);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push_str("%20"),
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0F) as usize] as char);
            }
        }
    }
    out
}

const MAX_HTTP_BYTES: usize = 4 << 20;

fn parse_content_length(header: &str) -> Option<usize> {
    header.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim().eq_ignore_ascii_case("content-length") {
            v.trim().parse::<usize>().ok()
        } else {
            None
        }
    })
}

fn http_request(
    port: u16,
    method: &str,
    path_and_query: &str,
    read_timeout_ms: u64,
    is_cancelled: &dyn Fn() -> bool,
) -> Option<(Vec<u8>, usize)> {
    if is_cancelled() {
        return None;
    }
    let deadline = std::time::Instant::now() + Duration::from_millis(read_timeout_ms);
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(80)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(40)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(80)));
    let req = format!(
        "{method} {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).ok()?;

    let mut raw = Vec::with_capacity(8192);
    let mut buf = [0u8; 8192];
    let mut body_start: Option<usize> = None;
    let mut content_len: Option<usize> = None;

    loop {
        if is_cancelled() || std::time::Instant::now() >= deadline {
            return None;
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len().saturating_add(n) > MAX_HTTP_BYTES {
                    return None;
                }
                raw.extend_from_slice(&buf[..n]);
                if body_start.is_none() {
                    if let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let header = std::str::from_utf8(&raw[..split]).ok()?;
                        let status_ok = header.lines().next().is_some_and(|l| l.contains(" 200 "));
                        if !status_ok {
                            return None;
                        }
                        content_len = parse_content_length(header);
                        body_start = Some(split + 4);
                    }
                }
                if let (Some(start), Some(len)) = (body_start, content_len) {
                    if raw.len() >= start.saturating_add(len) {
                        raw.truncate(start + len);
                        break;
                    }
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted) => {
                continue;
            }
            Err(_) => return None,
        }
    }

    let start = body_start?;
    Some((raw, start))
}

pub(crate) fn is_excluded(path: &str, excluded: &[String]) -> bool {
    excluded.iter().any(|prefix| {
        let p = prefix.trim_end_matches('/');
        !p.is_empty() && (path == p || (path.starts_with(p) && path.as_bytes().get(p.len()) == Some(&b'/')))
    })
}

/// Queries MacEverything's local HTTP server (`/api/search`).
/// Returns `None` when disabled, cancelled, or when the MacEverything service is unavailable.
pub fn search_with_cancel(raw_query: &str, is_cancelled: &dyn Fn() -> bool) -> Option<Vec<SearchHit>> {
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
    let trigram = if cfg.trigram { 1 } else { 0 };
    let path_q = format!("/api/search?q={}&limit={}&trigram={trigram}", url_encode_query(&query), cfg.limit);
    let (raw, body_start) = http_request(cfg.port, "GET", &path_q, 250, is_cancelled)?;
    if is_cancelled() {
        return None;
    }
    let parsed: ApiSearchResponse = serde_json::from_slice(&raw[body_start..]).ok()?;
    let hits = parsed
        .results
        .into_iter()
        .filter(|r| !is_excluded(&r.path, &cfg.excluded_paths))
        .map(|r| SearchHit {
            name: r.name,
            path: PathBuf::from(r.path),
            // FileRecord::Type::Directory = 1 in MacEverything's C++ engine
            is_dir: r.kind == 1,
        })
        .collect();
    Some(hits)
}

/// Queries MacEverything's local HTTP server (`/api/search`).
pub fn search(raw_query: &str) -> Option<Vec<SearchHit>> {
    search_with_cancel(raw_query, &|| false)
}

/// Queries MacEverything's `/api/status` endpoint.
pub fn status() -> Option<StatusInfo> {
    let cfg = current_config();
    let (raw, body_start) = http_request(cfg.port, "GET", "/api/status", 120, &|| false)?;
    let parsed: ApiStatusResponse = serde_json::from_slice(&raw[body_start..]).ok()?;
    Some(StatusInfo { total_records: parsed.total_records, indexing: parsed.indexing })
}

/// Triggers `/api/index/rebuild` on MacEverything.
pub fn rebuild_index() -> bool {
    let cfg = current_config();
    http_request(cfg.port, "POST", "/api/index/rebuild", 500, &|| false).is_some()
}
