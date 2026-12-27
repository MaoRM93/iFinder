//! Global-hotkey floating quick-search window powered by the embedded MacEverything engine.
//!
//! Brings MacEverything's signature shortcut-triggered spotlight-style search bar directly into
//! iFinder. Pressing the configured global shortcut (default `Option+Space`) toggles the floating
//! search bar from anywhere; selecting a result opens/reveals it in iFinder.

use std::ffi::{CStr, CString, c_char};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui_kit::*;
use rf_mac::hotkey::{HotkeyError, MAX_KEYS};

use crate::maceverything::{self, SearchHit};
use crate::settings::Settings;

pub const DEFAULT_HOTKEY: &str = "alt-space";
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(20);
const MODIFIER_KEYS: [&str; 6] = ["control", "shift", "alt", "platform", "function", ""];
const RESULT_LIMIT: usize = 60;
const DIRECT_OPEN: i32 = 1 << 30;

enum PanelEvent {
    Toggle,
    Query(u64, u64, String),
    Select(u64, usize, bool),
    Close,
}

static PANEL_EVENTS: Mutex<Option<futures::channel::mpsc::UnboundedSender<PanelEvent>>> = Mutex::new(None);
static SEARCH_GEN: AtomicU64 = AtomicU64::new(0);
static LAST_HOTKEY: Mutex<Option<(bool, String)>> = Mutex::new(None);
static LAST_ERROR: Mutex<Option<HotkeyError>> = Mutex::new(None);
static RECORDING_PAUSED: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn ifinder_search_toggle(callback: extern "C" fn(i32, u64, *const c_char, i32), animate: u8);
    fn ifinder_search_hide(animate: u8);
    fn ifinder_search_update(revision: u64, data: *const c_char, status: *const c_char);
}

extern "C" fn panel_event(kind: i32, revision: u64, query: *const c_char, selection: i32) {
    let event = match kind {
        0 if !query.is_null() => {
            // Swift supplies a NUL-terminated string valid for this callback only.
            let query = unsafe { CStr::from_ptr(query) }.to_string_lossy().into_owned();
            let generation = SEARCH_GEN.fetch_add(1, Ordering::Relaxed) + 1;
            PanelEvent::Query(revision, generation, query)
        }
        1 if selection >= 0 => PanelEvent::Select(
            revision,
            (selection & !DIRECT_OPEN) as usize,
            selection & DIRECT_OPEN != 0,
        ),
        2 => {
            SEARCH_GEN.fetch_add(1, Ordering::Relaxed);
            PanelEvent::Close
        }
        _ => return,
    };
    if let Ok(sender) = PANEL_EVENTS.lock() {
        if let Some(sender) = sender.as_ref() {
            let _ = sender.unbounded_send(event);
        }
    }
}

#[derive(Default)]
struct PanelResults {
    revision: u64,
    hits: Vec<SearchHit>,
}
impl Global for PanelResults {}

#[derive(Default)]
struct HotkeyCapture {
    started: Option<Instant>,
    focus: Option<FocusHandle>,
    held_modifiers: Modifiers,
    error: Option<String>,
}
impl Global for HotkeyCapture {}

/// Snapshot rendered by the Settings card for the quick-search shortcut recorder.
#[derive(Debug, Clone)]
pub struct CaptureUiState {
    pub capturing: bool,
    pub focus: FocusHandle,
    pub held_modifiers: Modifiers,
    pub held_count: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CaptureOutcome {
    Ignore,
    Cancel,
    NeedModifier,
    TooManyKeys,
    UnsupportedFn,
    UnsupportedKey,
    Captured(String),
}

fn ensure_capture(cx: &mut App) -> &mut HotkeyCapture {
    if !cx.has_global::<HotkeyCapture>() {
        cx.set_global(HotkeyCapture::default());
    }
    cx.global_mut::<HotkeyCapture>()
}

fn unshift_us_key(key: &str) -> Option<&'static str> {
    Some(match key {
        "!" => "1",
        "@" => "2",
        "#" => "3",
        "$" => "4",
        "%" => "5",
        "^" => "6",
        "&" => "7",
        "*" => "8",
        "(" => "9",
        ")" => "0",
        "_" => "-",
        "+" => "=",
        "{" => "[",
        "}" => "]",
        "|" => "\\",
        ":" => ";",
        "\"" => "'",
        "<" => ",",
        ">" => ".",
        "?" => "/",
        "~" => "`",
        _ => return None,
    })
}

pub(crate) fn held_modifier_count(m: &Modifiers) -> usize {
    usize::from(m.control)
        + usize::from(m.alt)
        + usize::from(m.shift)
        + usize::from(m.platform)
        + usize::from(m.function)
}

/// Converts a GPUI keystroke into a validated global shortcut (at most 3 simultaneous keys).
pub(crate) fn capture_keystroke(k: &Keystroke) -> CaptureOutcome {
    if MODIFIER_KEYS.contains(&k.key.as_str()) {
        return CaptureOutcome::Ignore;
    }

    let control = k.modifiers.control;
    let alt = k.modifiers.alt;
    let mut shift = k.modifiers.shift;
    let platform = k.modifiers.platform;
    let function = k.modifiers.function;

    // On macOS, GPUI clears `shift` and reports the shifted symbol for non-letter keys (e.g. Cmd+Shift+1 -> key="!").
    // Restore `shift` and the physical base key so simultaneous key count and Carbon registration stay exact.
    let key = if let Some(base) = unshift_us_key(&k.key) {
        shift = true;
        base.to_string()
    } else {
        k.key.to_ascii_lowercase()
    };

    let mod_count = usize::from(control)
        + usize::from(alt)
        + usize::from(shift)
        + usize::from(platform)
        + usize::from(function);

    if key == "escape" && mod_count == 0 {
        return CaptureOutcome::Cancel;
    }

    // Total simultaneously pressed keys = held modifiers + 1 trigger key.
    if mod_count + 1 > MAX_KEYS {
        return CaptureOutcome::TooManyKeys;
    }
    if function {
        return CaptureOutcome::UnsupportedFn;
    }
    if mod_count == 0 {
        return CaptureOutcome::NeedModifier;
    }
    if !rf_mac::hotkey::is_supported_key(&key) {
        return CaptureOutcome::UnsupportedKey;
    }

    let mut combo = String::new();
    if platform {
        combo.push_str("cmd-");
    }
    if control {
        combo.push_str("ctrl-");
    }
    if alt {
        combo.push_str("alt-");
    }
    if shift {
        combo.push_str("shift-");
    }
    combo.push_str(&key);

    match rf_mac::hotkey::validate(&combo) {
        Ok(()) => CaptureOutcome::Captured(combo),
        Err(HotkeyError::TooManyKeys) => CaptureOutcome::TooManyKeys,
        Err(_) => CaptureOutcome::UnsupportedKey,
    }
}

pub fn format_modifiers(m: &Modifiers) -> String {
    let mut parts = Vec::new();
    if m.platform {
        parts.push("Cmd");
    }
    if m.control {
        parts.push("Control");
    }
    if m.alt {
        parts.push("Option");
    }
    if m.shift {
        parts.push("Shift");
    }
    if m.function {
        parts.push("Fn");
    }
    parts.join(" + ")
}

/// Formats a stored hotkey string (`"alt-space"`, `"cmd-shift-k"`) for display (`"Option + Space"`).
pub fn pretty_shortcut(keys: &str) -> String {
    let trimmed = keys.trim();
    if trimmed.is_empty() {
        return "未设置".to_string();
    }
    let (head, trailing_minus) = if let Some(prefix) = trimmed.strip_suffix("--").or_else(|| trimmed.strip_suffix("+-")) {
        (prefix, true)
    } else {
        (trimmed, false)
    };
    let mut parts: Vec<String> = head
        .split(['-', '+'])
        .filter(|p| !p.is_empty())
        .map(|p| match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => "Control".to_string(),
            "alt" | "option" | "opt" => "Option".to_string(),
            "shift" => "Shift".to_string(),
            "cmd" | "win" | "meta" | "super" => "Cmd".to_string(),
            "space" => "Space".to_string(),
            "enter" | "return" => "Enter".to_string(),
            "tab" => "Tab".to_string(),
            "escape" | "esc" => "Esc".to_string(),
            "backspace" => "Backspace".to_string(),
            "delete" => "Delete".to_string(),
            "pageup" => "Page Up".to_string(),
            "pagedown" => "Page Down".to_string(),
            "home" => "Home".to_string(),
            "end" => "End".to_string(),
            "left" => "←".to_string(),
            "right" => "→".to_string(),
            "up" => "↑".to_string(),
            "down" => "↓".to_string(),
            k if k.chars().count() == 1 => k.to_uppercase(),
            k => {
                let mut c = k.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            }
        })
        .collect();
    if trailing_minus {
        parts.push("-".to_string());
    }
    parts.join(" + ")
}

fn error_message(err: HotkeyError) -> String {
    match err {
        HotkeyError::TooManyKeys => "最多支持 3 个按键组合（不得多于 3 个同时按下）".to_string(),
        HotkeyError::Taken => "该快捷键已被系统或其他应用占用，请更换组合".to_string(),
        HotkeyError::Invalid => "无效的快捷键组合，请至少包含 1 个修饰键和 1 个常规按键".to_string(),
    }
}

fn ensure_focus(cx: &mut App) -> FocusHandle {
    if let Some(focus) = cx.try_global::<HotkeyCapture>().and_then(|s| s.focus.clone()) {
        return focus;
    }
    let focus = cx.focus_handle();
    ensure_capture(cx).focus = Some(focus.clone());
    focus
}

pub fn capture_ui_state(cx: &mut App) -> CaptureUiState {
    let focus = ensure_focus(cx);
    let state = ensure_capture(cx);
    let capturing = state.started.is_some_and(|t| t.elapsed() <= CAPTURE_TIMEOUT);
    if !capturing && state.started.is_some() {
        cancel_capture(cx);
    }
    let state = cx.global::<HotkeyCapture>();
    let held_modifiers = state.held_modifiers;
    let error = state.error.clone().or_else(|| {
        if !capturing {
            LAST_ERROR.lock().unwrap().map(error_message)
        } else {
            None
        }
    });
    CaptureUiState {
        capturing,
        focus,
        held_modifiers,
        held_count: held_modifier_count(&held_modifiers),
        error,
    }
}

pub fn start_capture(window: &mut Window, cx: &mut App) {
    // Cancel any in-progress action shortcut capture in Settings -> Actions so they never collide.
    if cx.has_global::<crate::keymap_editor::KeyCapture>() {
        cx.global_mut::<crate::keymap_editor::KeyCapture>().0 = None;
    }
    let focus = ensure_focus(cx);
    {
        let state = ensure_capture(cx);
        state.started = Some(Instant::now());
        state.held_modifiers = Modifiers::default();
        state.error = None;
    }
    // Pause active global hotkey while listening so pressing the current shortcut does not pop up search.
    RECORDING_PAUSED.store(true, Ordering::Relaxed);
    let _ = rf_mac::hotkey::set(None);
    window.focus(&focus, cx);
    window.refresh();
}

pub fn toggle_capture(window: &mut Window, cx: &mut App) {
    let active = cx
        .try_global::<HotkeyCapture>()
        .and_then(|c| c.started)
        .is_some_and(|t| t.elapsed() <= CAPTURE_TIMEOUT);
    if active {
        cancel_capture(cx);
        window.refresh();
    } else {
        start_capture(window, cx);
    }
}

pub fn cancel_capture(cx: &mut App) {
    let was_paused = RECORDING_PAUSED.swap(false, Ordering::Relaxed);
    if cx.has_global::<HotkeyCapture>() {
        let state = cx.global_mut::<HotkeyCapture>();
        state.started = None;
        state.held_modifiers = Modifiers::default();
        state.error = None;
    }
    if was_paused {
        *LAST_HOTKEY.lock().unwrap() = None;
        let s = cx.global::<Settings>().clone();
        sync_from_settings(&s);
    }
}

pub fn apply_preset(keys: &str, cx: &mut App) {
    if cx.has_global::<HotkeyCapture>() {
        let state = cx.global_mut::<HotkeyCapture>();
        state.started = None;
        state.held_modifiers = Modifiers::default();
        state.error = None;
    }
    RECORDING_PAUSED.store(false, Ordering::Relaxed);
    *LAST_HOTKEY.lock().unwrap() = None;
    let target = keys.to_string();
    crate::settings::update(cx, |s| s.quick_search_keys = target);
}

pub fn on_capture_modifiers(ev: &ModifiersChangedEvent, window: &mut Window, cx: &mut App) {
    if !cx.has_global::<HotkeyCapture>() {
        return;
    }
    let state = cx.global_mut::<HotkeyCapture>();
    if state.started.is_none() {
        return;
    }
    state.held_modifiers = ev.modifiers;
    let count = held_modifier_count(&ev.modifiers);
    if count > MAX_KEYS {
        state.error = Some("最多支持 3 个按键组合（不得多于 3 个同时按下）".to_string());
    } else if count == MAX_KEYS {
        state.error = Some("已同时按下 3 个修饰键，组合键上限为 3 个按键，请松开部分修饰键".to_string());
    } else if ev.modifiers.function {
        state.error = Some("暂不支持 Fn 作为全局快捷键修饰键".to_string());
    } else if count > 0 {
        state.error = None;
    }
    window.refresh();
}

pub fn init(cx: &mut App) {
    if crate::background::side_process() {
        return;
    }
    ensure_capture(cx);
    cx.intercept_keystrokes(|ev, window, cx| {
        let Some(started) = cx.try_global::<HotkeyCapture>().and_then(|c| c.started) else {
            return;
        };
        if started.elapsed() > CAPTURE_TIMEOUT {
            cancel_capture(cx);
            window.refresh();
            return;
        }
        cx.stop_propagation();
        match capture_keystroke(&ev.keystroke) {
            CaptureOutcome::Ignore => {}
            CaptureOutcome::Cancel => {
                cancel_capture(cx);
                window.refresh();
            }
            CaptureOutcome::NeedModifier => {
                let state = ensure_capture(cx);
                state.error = Some("请至少配合一个修饰键（Cmd / Option / Control / Shift）".to_string());
                window.refresh();
            }
            CaptureOutcome::TooManyKeys => {
                let state = ensure_capture(cx);
                state.error = Some("最多支持 3 个按键组合（不得多于 3 个同时按下）".to_string());
                window.refresh();
            }
            CaptureOutcome::UnsupportedFn => {
                let state = ensure_capture(cx);
                state.error = Some("暂不支持 Fn 作为全局快捷键修饰键".to_string());
                window.refresh();
            }
            CaptureOutcome::UnsupportedKey => {
                let state = ensure_capture(cx);
                state.error = Some("暂不支持该按键，请改用字母、数字、空格、方向键、标点或 F1–F20".to_string());
                window.refresh();
            }
            CaptureOutcome::Captured(combo) => {
                match rf_mac::hotkey::set(Some(&combo)) {
                    Ok(()) => {
                        RECORDING_PAUSED.store(false, Ordering::Relaxed);
                        *LAST_ERROR.lock().unwrap() = None;
                        let enabled = {
                            let s = cx.global::<Settings>();
                            s.quick_search && s.mac_everything_enabled
                        };
                        if !enabled {
                            let _ = rf_mac::hotkey::set(None);
                        }
                        *LAST_HOTKEY.lock().unwrap() = Some((enabled, combo.clone()));
                        let state = ensure_capture(cx);
                        state.started = None;
                        state.held_modifiers = Modifiers::default();
                        state.error = None;
                        crate::settings::update(cx, |s| s.quick_search_keys = combo.clone());
                        window.refresh();
                    }
                    Err(HotkeyError::Taken) => {
                        let state = ensure_capture(cx);
                        state.error = Some(format!("{} 已被系统或其他应用占用，请更换组合", pretty_shortcut(&combo)));
                        window.refresh();
                    }
                    Err(err) => {
                        let state = ensure_capture(cx);
                        state.error = Some(error_message(err));
                        window.refresh();
                    }
                }
            }
        }
    })
    .detach();

    cx.set_global(PanelResults::default());
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<PanelEvent>();
    *PANEL_EVENTS.lock().unwrap() = Some(tx.clone());
    rf_mac::hotkey::set_handler(move || {
        let _ = tx.unbounded_send(PanelEvent::Toggle);
    });
    cx.spawn(async move |cx| {
        use futures::StreamExt;
        while let Some(event) = rx.next().await {
            cx.update(|cx| match event {
                PanelEvent::Toggle => toggle(cx),
                PanelEvent::Query(revision, generation, query) => {
                    *cx.global_mut::<PanelResults>() = PanelResults::default();
                    if !query.trim().is_empty() {
                        run_search(revision, generation, query, cx);
                    }
                }
                PanelEvent::Select(revision, index, direct) => {
                    let results = cx.global::<PanelResults>();
                    if results.revision == revision {
                        if let Some(hit) = results.hits.get(index).cloned() {
                            if direct {
                                let _ = std::process::Command::new("open").arg(&hit.path).spawn();
                            } else {
                                reveal_in_ifinder(hit.path, hit.is_dir, cx);
                            }
                        }
                    }
                }
                PanelEvent::Close => {
                    *cx.global_mut::<PanelResults>() = PanelResults::default();
                }
            });
        }
    })
    .detach();

    sync_from_settings(cx.global::<Settings>());
    cx.observe_global::<Settings>(|cx| {
        let settings = cx.global::<Settings>();
        sync_from_settings(settings);
        if !settings.quick_search || !settings.mac_everything_enabled {
            hide();
        }
    })
    .detach();
}

pub(crate) fn toggle(cx: &mut App) {
    let settings = cx.global::<Settings>();
    if settings.quick_search && settings.mac_everything_enabled && cx.has_global::<PanelResults>() {
        unsafe { ifinder_search_toggle(panel_event, u8::from(crate::motion::on())) };
    }
}

pub(crate) fn hide() {
    unsafe { ifinder_search_hide(u8::from(crate::motion::on())) };
}

pub fn sync_from_settings(s: &Settings) {
    if crate::background::side_process() || RECORDING_PAUSED.load(Ordering::Relaxed) {
        return;
    }
    let key = (s.quick_search && s.mac_everything_enabled, s.quick_search_keys.clone());
    let mut last = LAST_HOTKEY.lock().unwrap();
    if last.as_ref() == Some(&key) {
        return;
    }
    *last = Some(key.clone());
    drop(last);

    let arg = if key.0 && !key.1.trim().is_empty() {
        Some(key.1.trim())
    } else {
        None
    };
    match rf_mac::hotkey::set(arg) {
        Ok(()) => {
            *LAST_ERROR.lock().unwrap() = None;
        }
        Err(e) => {
            *LAST_ERROR.lock().unwrap() = Some(e);
            log::warn!("quick_search global hotkey ({:?}) failed: {:?}", arg, e);
        }
    }
}

fn result_counts(names: usize, content: usize) -> String {
    format!("文件名 {names} 项\t文件内容 {content} 项")
}

fn publish_results(revision: u64, hits: Vec<SearchHit>, names: usize, status: String, cx: &mut App) {
    let mut icons = std::collections::HashMap::new();
    let rows: Vec<_> = hits.iter().enumerate().map(|(id, hit)| {
        let icon_key = (!hit.is_dir).then(|| {
            let ext = hit.path.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
            icons.entry(ext.clone()).or_insert_with(||
                rf_mac::file_icons::icon_for_extension(&ext, 64).map(|icon| icon.data));
            ext
        });
        serde_json::json!({
            "id": id,
            "name": hit.name,
            "source": if id < names { "文件名" } else { "文件内容" },
            "detail": hit.snippet.as_deref().unwrap_or(&hit.path.to_string_lossy()),
            "directory": hit.is_dir,
            "iconKey": icon_key,
        })
    }).collect();
    icons.retain(|_, data| data.is_some());
    let data = CString::new(serde_json::to_vec(&(rows, icons)).expect("serialize search results"))
        .expect("JSON escapes embedded NULs");
    let status = CString::new(status).expect("search status contains no NUL");
    *cx.global_mut::<PanelResults>() = PanelResults { revision, hits };
    unsafe { ifinder_search_update(revision, data.as_ptr(), status.as_ptr()) };
}

fn run_search(revision: u64, generation: u64, query: String, cx: &mut App) {
    cx.spawn(async move |cx| {
        let cancelled = move || SEARCH_GEN.load(Ordering::Relaxed) != generation;
        let executor = cx.background_executor().clone();
        executor.timer(Duration::from_millis(70)).await;
        let query_text = query.trim().to_owned();
        // The engine loads its snapshot asynchronously. Refresh an empty result
        // while that snapshot (or the first scan) is still being built.
        let mut attempt = 0u32;
        loop {
            if cancelled() {
                return;
            }
            let query = query_text.clone();
            let (hits, status, retry, names) = executor.spawn(async move {
                if cancelled() {
                    return (Vec::new(), String::new(), false, 0);
                }
                let content_query = query.strip_prefix("content:");
                if content_query.is_some_and(|text| text.trim().is_empty()) {
                    return (Vec::new(), "请输入要搜索的文件内容".to_owned(), false, 0);
                }
                let mut seen = std::collections::HashSet::new();
                let mut result = if let Some(text) = content_query {
                    maceverything::is_enabled().then(|| maceverything::search_content_in_root(
                        text, Path::new("/"), true, RESULT_LIMIT, &mut seen, &cancelled,
                    )).flatten()
                } else {
                    maceverything::search_with_cancel(&query, &cancelled)
                };
                let mut names = 0;
                if content_query.is_none() && let Some(hits) = &mut result {
                    hits.retain(|h| seen.insert(h.path.clone()));
                    names = hits.len().min(RESULT_LIMIT);
                }
                let index = maceverything::status();
                let indexing = index.as_ref().is_some_and(|status| status.indexing);
                let retry = result.as_ref().is_none_or(Vec::is_empty)
                    && (indexing || (result.is_none() && index.is_some() && attempt < 3));
                let (mut hits, status) = match result {
                    Some(hits) if !hits.is_empty() => {
                        let count = hits.len();
                        let display = count.min(RESULT_LIMIT);
                        let label = if content_query.is_some() { "内容匹配 " } else { "" };
                        let count_text = if count > display { format!("显示前 {display} 项") } else { format!("{count} 项结果") };
                        (hits, format!("{label}{count_text}"))
                    }
                    _ if retry && indexing => (Vec::new(), "正在更新搜索索引…".into()),
                    _ if retry => (Vec::new(), "正在加载搜索…".into()),

                    Some(_) if index.as_ref().is_some_and(|status| status.live_records == 0 && !status.monitoring) =>
                        (Vec::new(), "搜索索引暂不可用".into()),
                    Some(_) => (Vec::new(), "未找到相关项".into()),
                    None if !maceverything::is_enabled() => (Vec::new(), "搜索已在设置中关闭".into()),
                    None if content_query.is_some() => (Vec::new(), "内容索引暂不可用".into()),
                    None => (Vec::new(), "搜索索引暂不可用".into()),
                };
                hits.truncate(RESULT_LIMIT);
                (hits, status, retry, names)
            }).await;
            if cancelled() {
                return;
            }
            let mut hits = hits;
            let mut status = status;
            if !query_text.starts_with("content:") && maceverything::is_enabled() && maceverything::plain_text(&query_text) {
                if !hits.is_empty() {
                    cx.update(|cx| publish_results(revision, hits.clone(), names, "正在搜索文件内容…".into(), cx));
                }
                let mut seen = hits.iter().map(|h| h.path.clone()).collect();
                let text = query_text.clone();
                let content = executor.spawn(async move {
                    maceverything::search_content_in_root(&text, Path::new("/"), true, RESULT_LIMIT, &mut seen, &cancelled)
                }).await;
                if cancelled() { return; }
                if let Some(content) = content {
                    if !content.is_empty() {
                        status = result_counts(names, content.len());
                        hits.extend(content);
                    }
                }
            }
            cx.update(|cx| publish_results(revision, hits, names, status, cx));
            if !retry {
                return;
            }
            attempt = attempt.saturating_add(1);
            executor.timer(Duration::from_secs(1)).await;
        }
    }).detach();
}

fn reveal_in_ifinder(path: PathBuf, is_dir: bool, cx: &mut App) {
    cx.activate(true);
    let (loc, select) = if is_dir {
        (rf_core::Location::Path(path), None)
    } else {
        let parent = path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("/"));
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        (rf_core::Location::Path(parent), name)
    };
    if let Some(w) = crate::workspace::main_windows(cx).into_iter().find_map(|h| h.downcast::<crate::workspace::Workspace>()) {
        let _ = w.update(cx, |ws, window, cx| {
            ws.open_tab_selecting(loc, select, window, cx);
            window.activate_window();
        });
    } else {
        if let Some(name) = select {
            *crate::workspace::START_SELECT.lock().unwrap() = Some(name);
        }
        crate::open_main_window(Some(loc), None, None, cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Keystroke, Modifiers};

    use super::{CaptureOutcome, capture_keystroke, pretty_shortcut};

    #[test]
    fn result_counts_keep_independent_fields() {
        assert_eq!(super::result_counts(0, 60).split('\t').collect::<Vec<_>>(), ["文件名 0 项", "文件内容 60 项"]);
    }

    fn ks(key: &str, control: bool, alt: bool, shift: bool, platform: bool, function: bool) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                control,
                alt,
                shift,
                platform,
                function,
            },
            key: key.to_string(),
            key_char: None,
        }
    }

    #[test]
    fn captures_two_and_three_key_combinations() {
        assert_eq!(
            capture_keystroke(&ks("space", false, true, false, false, false)),
            CaptureOutcome::Captured("alt-space".into())
        );
        assert_eq!(
            capture_keystroke(&ks("space", false, false, true, true, false)),
            CaptureOutcome::Captured("cmd-shift-space".into())
        );
        assert_eq!(
            capture_keystroke(&ks("k", true, false, true, false, false)),
            CaptureOutcome::Captured("ctrl-shift-k".into())
        );
        assert_eq!(
            capture_keystroke(&ks("-", false, true, false, false, false)),
            CaptureOutcome::Captured("alt--".into())
        );
        // GPUI macOS reports Cmd+Shift+1 as platform=true, shift=false, key="!"
        assert_eq!(
            capture_keystroke(&ks("!", false, false, false, true, false)),
            CaptureOutcome::Captured("cmd-shift-1".into())
        );
    }

    #[test]
    fn rejects_more_than_three_simultaneous_keys() {
        // 3 modifiers + 1 key = 4 simultaneous keys
        assert_eq!(
            capture_keystroke(&ks("space", true, true, true, false, false)),
            CaptureOutcome::TooManyKeys
        );
        assert_eq!(
            capture_keystroke(&ks("k", false, true, true, true, false)),
            CaptureOutcome::TooManyKeys
        );
        // 4 modifiers + 1 key = 5 simultaneous keys
        assert_eq!(
            capture_keystroke(&ks("k", true, true, true, true, false)),
            CaptureOutcome::TooManyKeys
        );
        // macOS shifted symbol with 2 other modifiers is actually 3 modifiers + 1 key = 4 keys
        assert_eq!(
            capture_keystroke(&ks("!", false, true, false, true, false)),
            CaptureOutcome::TooManyKeys
        );
    }

    #[test]
    fn handles_cancel_modifiers_and_invalid_keys() {
        assert_eq!(
            capture_keystroke(&ks("escape", false, false, false, false, false)),
            CaptureOutcome::Cancel
        );
        assert_eq!(
            capture_keystroke(&ks("shift", false, false, true, false, false)),
            CaptureOutcome::Ignore
        );
        assert_eq!(
            capture_keystroke(&ks("space", false, false, false, false, false)),
            CaptureOutcome::NeedModifier
        );
        assert_eq!(
            capture_keystroke(&ks("k", false, false, false, false, true)),
            CaptureOutcome::UnsupportedFn
        );
        assert_eq!(
            capture_keystroke(&ks("§", false, true, false, false, false)),
            CaptureOutcome::UnsupportedKey
        );
    }

    #[test]
    fn pretty_formats_shortcuts() {
        assert_eq!(pretty_shortcut("alt-space"), "Option + Space");
        assert_eq!(pretty_shortcut("ctrl-space"), "Control + Space");
        assert_eq!(pretty_shortcut("cmd-shift-space"), "Cmd + Shift + Space");
        assert_eq!(pretty_shortcut("cmd-shift-1"), "Cmd + Shift + 1");
        assert_eq!(pretty_shortcut("alt--"), "Option + -");
        assert_eq!(pretty_shortcut("cmd-pageup"), "Cmd + Page Up");
        assert_eq!(pretty_shortcut("alt-left"), "Option + ←");
    }
}
