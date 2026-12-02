//! Global-hotkey floating quick-search window powered by the embedded MacEverything engine.
//!
//! Brings MacEverything's signature shortcut-triggered spotlight-style search bar directly into
//! iFinder. Pressing the configured global shortcut (default `Option+Space`) toggles the floating
//! search bar from anywhere; selecting a result opens/reveals it in iFinder.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use gpui_kit::assets::IconName as L;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::*;

use crate::maceverything::{self, SearchHit};
use crate::settings::Settings;
use crate::theme::Palette;

static OPEN_WINDOW: Mutex<Option<AnyWindowHandle>> = Mutex::new(None);
static SEARCH_GEN: AtomicU64 = AtomicU64::new(0);
static LAST_HOTKEY: Mutex<Option<(bool, String)>> = Mutex::new(None);

pub fn init(cx: &mut App) {
    if crate::background::side_process() {
        return;
    }
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
    rf_mac::hotkey::set_handler(move || {
        let _ = tx.unbounded_send(());
    });
    cx.spawn(async move |cx| {
        use futures::StreamExt;
        while rx.next().await.is_some() {
            cx.update(toggle);
        }
    })
    .detach();

    sync_from_settings(cx.global::<Settings>());
    cx.observe_global::<Settings>(|cx| {
        let s = cx.global::<Settings>().clone();
        sync_from_settings(&s);
    })
    .detach();
}

pub fn sync_from_settings(s: &Settings) {
    if crate::background::side_process() {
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
    if let Err(e) = rf_mac::hotkey::set(arg) {
        log::warn!("quick_search global hotkey ({:?}) failed: {:?}", arg, e);
    }
}

pub fn toggle(cx: &mut App) {
    let existing = OPEN_WINDOW.lock().unwrap().take();
    if let Some(handle) = existing {
        let closed = handle
            .update(cx, |_, window, _| {
                window.remove_window();
            })
            .is_ok();
        if closed {
            return;
        }
    }
    open(cx);
}

pub fn open(cx: &mut App) {
    if let Some(handle) = *OPEN_WINDOW.lock().unwrap() {
        let ok = handle
            .update(cx, |_, window, cx| {
                cx.activate(true);
                window.activate_window();
            })
            .is_ok();
        if ok {
            return;
        }
    }

    let bounds = Bounds::centered(None, size(px(680.0), px(460.0)), cx);
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Blurred,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: false,
        ..Default::default()
    };

    cx.activate(true);
    if let Ok(handle) = cx.open_window(opts, |window, cx| {
        cx.new(|cx| QuickSearchView::new(window, cx))
    }) {
        *OPEN_WINDOW.lock().unwrap() = Some(handle.into());
    }
}

struct QuickSearchView {
    input: Entity<InputState>,
    hits: Vec<SearchHit>,
    selected: usize,
    query: String,
    searching: bool,
    status_line: String,
    _sub: Subscription,
}

impl QuickSearchView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("MacEverything 快速搜索（支持 regex: / content: / ext: / size:）")
        });
        let input_focus = input.read(cx).focus_handle(cx);
        window.focus(&input_focus, cx);

        let sub = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let q = this.input.read(cx).value().to_string();
                this.on_query_changed(q, cx);
            }
        });

        let mut view = Self {
            input,
            hits: Vec::new(),
            selected: 0,
            query: String::new(),
            searching: false,
            status_line: String::new(),
            _sub: sub,
        };
        view.run_search(String::new(), cx);
        view
    }

    fn on_query_changed(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query.clone();
        self.selected = 0;
        let seq = SEARCH_GEN.fetch_add(1, Ordering::Relaxed) + 1;
        self.searching = true;
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(35)).await;
            if SEARCH_GEN.load(Ordering::Relaxed) != seq {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.run_search(query, cx);
            });
        })
        .detach();
    }

    fn run_search(&mut self, query: String, cx: &mut Context<Self>) {
        let seq = SEARCH_GEN.load(Ordering::Relaxed);
        let show_recent = cx.global::<Settings>().quick_search_recent;
        let q = query.trim().to_string();
        self.searching = true;

        cx.spawn(async move |this, cx| {
            let (hits, status_line) = cx
                .background_executor()
                .spawn(async move {
                    if q.is_empty() {
                        if show_recent {
                            let recent = maceverything::recent(30).unwrap_or_default();
                            let msg = if recent.is_empty() {
                                "输入关键词开始检索".to_string()
                            } else {
                                format!("最近文件 · {} 项", recent.len())
                            };
                            (recent, msg)
                        } else {
                            (Vec::new(), "输入关键词开始检索".to_string())
                        }
                    } else if let Some(content_q) = q.strip_prefix("content:") {
                        let res = maceverything::search_content_in_root(
                            content_q.trim(),
                            std::path::Path::new("/"),
                            true,
                            80,
                            &|| SEARCH_GEN.load(Ordering::Relaxed) != seq,
                        )
                        .unwrap_or_default();
                        let msg = format!("内容匹配 · {} 项", res.len());
                        (res, msg)
                    } else {
                        let res = maceverything::search_with_cancel(&q, &|| {
                            SEARCH_GEN.load(Ordering::Relaxed) != seq
                        })
                        .unwrap_or_default();
                        let msg = format!("{} 项结果", res.len());
                        (res, msg)
                    }
                })
                .await;

            if SEARCH_GEN.load(Ordering::Relaxed) != seq {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                this.hits = hits;
                this.selected = 0;
                this.searching = false;
                this.status_line = status_line;
                cx.notify();
            });
        })
        .detach();
    }

    fn open_hit(&self, idx: usize, launch_external: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = self.hits.get(idx).cloned() else { return };
        close_window(window);
        if launch_external {
            let _ = std::process::Command::new("open").arg(&hit.path).spawn();
            return;
        }
        reveal_in_ifinder(hit.path, hit.is_dir, cx);
    }
}

fn close_window(window: &mut Window) {
    *OPEN_WINDOW.lock().unwrap() = None;
    window.remove_window();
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

impl Render for QuickSearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let hits = self.hits.clone();
        let selected = self.selected;

        v_flex()
            .id("quick-search-root")
            .size_full()
            .bg(p.window_bg)
            .border_1()
            .border_color(p.border)
            .rounded(px(12.0))
            .overflow_hidden()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "escape" => close_window(window),
                    "up" => {
                        if this.selected > 0 {
                            this.selected -= 1;
                            cx.notify();
                        }
                    }
                    "down" => {
                        if this.selected + 1 < this.hits.len() {
                            this.selected += 1;
                            cx.notify();
                        }
                    }
                    "enter" => {
                        let cmd = ev.keystroke.modifiers.platform;
                        this.open_hit(this.selected, cmd, window, cx);
                    }
                    _ => {}
                }
            }))
            .child(
                h_flex()
                    .px(px(14.0))
                    .py(px(10.0))
                    .gap(px(10.0))
                    .border_b_1()
                    .border_color(p.border)
                    .child(Icon::new(L::Search).size(px(18.0)).text_color(p.accent))
                    .child(div().flex_1().child(Input::new(&self.input).cleanable(true)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(if self.searching { "检索中…".to_string() } else { self.status_line.clone() }),
                    ),
            )
            .child(
                v_flex()
                    .id("quick-search-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .p(px(6.0))
                    .gap(px(2.0))
                    .children(hits.into_iter().take(60).enumerate().map(|(i, hit)| {
                        let active = i == selected;
                        let path_text = hit.path.to_string_lossy().into_owned();
                        let sub_text = hit.snippet.clone().unwrap_or(path_text);
                        h_flex()
                            .id(("qs-hit", i))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(7.0))
                            .gap(px(10.0))
                            .cursor_pointer()
                            .bg(if active { p.selection } else { gpui_kit::transparent_black() })
                            .hover(|s| s.bg(p.hover))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_hit(i, false, window, cx);
                            }))
                            .child(
                                Icon::new(if hit.is_dir { L::Folder } else { L::FileText })
                                    .size(px(16.0))
                                    .text_color(if hit.is_dir { p.accent } else { p.text_secondary }),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.text)
                                            .truncate()
                                            .child(hit.name),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(p.text_secondary)
                                            .truncate()
                                            .child(sub_text),
                                    ),
                            )
                    })),
            )
            .child(
                h_flex()
                    .px(px(14.0))
                    .py(px(7.0))
                    .border_t_1()
                    .border_color(p.border)
                    .justify_between()
                    .text_xs()
                    .text_color(p.text_secondary)
                    .child("Enter 在 iFinder 中定位 · Cmd+Enter 直接打开 · Esc 关闭")
                    .child("MacEverything 内置引擎"),
            )
    }
}
