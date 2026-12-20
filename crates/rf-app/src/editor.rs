use crate::{
    prompt::{self, Button, Kind},
    text_document::{Document, format_json},
    theme::Palette,
};
use gpui_kit::{
    component::{
        RopeExt as _,
        h_flex,
        input::{Editor, EditorState, Input, InputEvent, InputState, Position},
        tooltip::Tooltip,
        v_flex,
    },
    prelude::FluentBuilder as _,
    *,
};
use std::path::Path;

// Keep automatic opening independent of preview and conversion capabilities.
pub fn opens_on_double_click(path: &Path) -> bool {
    path.extension().and_then(|s| s.to_str()).is_some_and(|ext| {
        matches!(ext.to_ascii_lowercase().as_str(), "txt" | "json" | "md" | "markdown" | "plist")
    })
}

pub fn supports(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| crate::look::viewers::text::EXTENSIONS.contains(&s.to_ascii_lowercase().as_str()))
}

#[derive(Clone, Copy)]
pub enum Close {
    Tab,
    Window,
    Quit,
    All,
    Others(u64),
    Side(u64, bool),
}
pub enum Event {
    Changed,
    Close(Close),
}
pub struct EditorTab {
    pub doc: Document,
    state: Entity<EditorState>,
    pub dirty: bool,
    pub saving: bool,
    revision: u64,
    draft: crate::text_document::Draft,
    draft_task: Option<Task<()>>,
    wrap: bool,
    numbers: bool,
    preview: Option<SharedString>,
    preview_task: Option<Task<()>>,
    pattern: Entity<InputState>,
    replacement: Entity<InputState>,
    regex: bool,
    error: Option<String>,
}
impl EventEmitter<Event> for EditorTab {}

fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}
fn language(ext: &str) -> &str {
    match ext {
        "md" | "markdown" => "markdown",
        "plist" => "xml",
        "rs" => "rust",
        "js" => "javascript",
        "ts" => "typescript",
        "py" => "python",
        "sh" => "bash",
        "yml" => "yaml",
        "txt" | "log" => "text",
        other => other,
    }
}

impl EditorTab {
    fn schedule_draft(&mut self, cx: &mut Context<Self>) {
        let slot = self.draft.clone();
        let id = slot.next();
        let doc = self.doc.clone();
        let rev = self.revision;
        self.draft_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1200))
                .await;
            let Ok(rope) = this.update(cx, |e, cx| e.state.read(cx).text().clone()) else {
                return;
            };
            let (same, result) = cx
                .background_executor()
                .spawn(async move {
                    let text = rope.to_string();
                    (text == doc.text.as_ref(), slot.write(&doc, id, Some(&text)))
                })
                .await;
            let _ = this.update(cx, |e, cx| {
                if e.revision != rev {
                    return;
                }
                if same && e.dirty {
                    e.dirty = false;
                    cx.emit(Event::Changed);
                }
                if let Err(err) = result {
                    e.error = Some(format!("草稿保存失败  {err}"));
                    cx.notify();
                }
            });
        }));
    }
    pub fn clear_draft(&mut self, cx: &mut Context<Self>) {
        self.draft_task = None;
        let slot = std::mem::take(&mut self.draft);
        let id = slot.next();
        let doc = self.doc.clone();
        cx.background_spawn(async move {
            if let Err(e) = slot.write(&doc, id, None) {
                log::warn!("draft: {e}");
            }
        })
        .detach();
    }
    pub fn recover(&mut self, text: String, w: &mut Window, cx: &mut Context<Self>) {
        self.state.update(cx, |s, cx| s.replace_all(text, w, cx));
    }
    pub fn new(doc: Document, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let ext = extension(&doc.path);
        let lang = if doc.text.len() > 8 << 20 {
            "text"
        } else {
            language(&ext)
        };
        let wrap = matches!(ext.as_str(), "md" | "markdown" | "txt");
        let state = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang.to_owned())
                .line_number(true)
                .folding(true)
                .searchable(true)
                .soft_wrap(wrap)
                .default_value(doc.text.to_string())
        });
        cx.subscribe(&state, |this, _, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Change) {
                return;
            }
            this.revision += 1;
            this.schedule_draft(cx);
            if !this.dirty {
                this.dirty = true;
                cx.emit(Event::Changed);
            }
            this.error = None;
            if this.preview.is_some() {
                this.preview_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(180))
                        .await;
                    let _ = this.update(cx, |t, cx| {
                        if t.preview.is_some() {
                            t.preview = Some(t.state.read(cx).value());
                            cx.notify();
                        }
                    });
                }));
            }
            cx.notify();
        })
        .detach();
        Self {
            doc,
            state,
            wrap,
            draft: Default::default(),
            draft_task: None,
            numbers: true,
            dirty: false,
            saving: false,
            revision: 0,
            preview: None,
            preview_task: None,
            pattern: cx.new(|cx| InputState::new(window, cx).placeholder("正则表达式")),
            replacement: cx.new(|cx| InputState::new(window, cx).placeholder("替换为")),
            regex: false,
            error: None,
        }
    }
    pub fn title(&self) -> String {
        let name = self.doc.path.file_name().unwrap_or_default().to_string_lossy();
        if self.dirty {
            format!("*  {name}")
        } else {
            name.into_owned()
        }
    }
    pub fn focus(&self, w: &mut Window, cx: &mut App) {
        self.state.update(cx, |s, cx| s.focus(w, cx));
    }
    pub fn find(&self, replace: bool, cx: &mut App) {
        self.state.update(cx, |s, cx| s.open_search(replace, cx));
    }
    pub fn save(&mut self, as_new: bool, close: Option<Close>, w: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.error = None;
        let doc = self.doc.clone();
        let rev = self.revision;
        let rope = self.state.read(cx).text().clone();
        let picker = as_new.then(|| {
            cx.prompt_for_new_path(
                doc.path.parent().unwrap_or(Path::new("/")),
                doc.path.file_name().and_then(|s| s.to_str()),
            )
        });
        self.saving = true;
        cx.emit(Event::Changed);
        cx.spawn_in(w, async move |this, cx| {
            let path = match picker {
                Some(rx) => match rx.await {
                    Ok(Ok(Some(p))) => p,
                    other => {
                        let _ = this.update(cx, |e, cx| {
                            e.saving = false;
                            if !matches!(other, Ok(Ok(None))) {
                                e.error = Some("无法选择路径".into());
                            }
                            cx.emit(Event::Changed);
                            cx.notify();
                        });
                        return;
                    }
                },
                None => doc.path.clone(),
            };
            let result = cx
                .background_executor()
                .spawn(async move { doc.save(path, &rope.to_string()) })
                .await;
            let _ = this.update_in(cx, |e, _, cx| {
                e.saving = false;
                match result {
                    Ok(saved) => {
                        if e.doc.path != saved.path {
                            let lang = language(&extension(&saved.path)).to_owned();
                            e.state.update(cx, |s, cx| s.set_highlighter(lang, cx));
                            e.preview = None;
                        }
                        e.clear_draft(cx);
                        e.doc = saved;
                        e.dirty = e.revision != rev;
                        if e.dirty {
                            e.schedule_draft(cx);
                        }
                        e.error = None;
                        if !e.dirty
                            && let Some(intent) = close
                        {
                            cx.emit(Event::Close(intent));
                        }
                    }
                    Err(err) => e.error = Some(format!("{err:#}")),
                }
                cx.emit(Event::Changed);
                cx.notify();
            });
        })
        .detach();
    }
    fn jump(&self, w: &mut Window, cx: &mut App) {
        let state = self.state.clone();
        prompt::show(
            "跳转到行",
            None,
            Some((String::new(), "行号".into())),
            vec![
                Button::new("跳转", Kind::Primary, move |value, w, cx| {
                    let line = value
                        .unwrap_or_default()
                        .trim()
                        .parse::<u32>()
                        .map_err(|_| "无效行号".to_string())?;
                    if line == 0 || line as usize > state.read(cx).text().lines_len() {
                        return Err("无效行号".into());
                    }
                    state.update(cx, |s, cx| s.set_cursor_position(Position::new(line - 1, 0), w, cx));
                    Ok(())
                }),
                Button::cancel(),
            ],
            w,
            cx,
        );
    }
    fn transform(&mut self, op: &'static str, w: &mut Window, cx: &mut Context<Self>) {
        let revision = self.revision;
        let text = self.state.read(cx).value();
        let pattern = self.pattern.read(cx).value();
        let replacement = self.replacement.read(cx).value();
        let task = cx.background_spawn(async move {
            if op == "regex" {
                return regex_replace(&text, &pattern, &replacement);
            }
            format_json(&text, op == "compact").map(|s| (s, 0))
        });
        cx.spawn_in(w, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |e, w, cx| {
                if e.revision != revision {
                    return;
                }
                match result {
                    Ok((s, n)) if op == "regex" && n > 0 => {
                        let me = cx.entity().downgrade();
                        prompt::show(
                            format!("替换 {n} 处？"),
                            None,
                            None,
                            vec![
                                Button::new("全部替换", Kind::Primary, move |_, w, cx| {
                                    me.update(cx, |e, cx| {
                                        if e.revision != revision {
                                            return Err("内容已变化".to_owned());
                                        }
                                        e.state.update(cx, |state, cx| state.replace_all(s.clone(), w, cx));
                                        Ok(())
                                    })
                                    .map_err(|_| "标签已关闭".to_string())?
                                }),
                                Button::cancel(),
                            ],
                            w,
                            cx,
                        );
                    }
                    Ok(_) if op == "regex" => e.error = Some("无匹配".into()),
                    Ok((s, _)) => e.state.update(cx, |state, cx| state.replace_all(s, w, cx)),
                    Err(err) => e.error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn more(&self, w: &mut Window, cx: &mut Context<Self>) {
        use crate::fluent_menu::{self, Item, Menu, MenuIcon};
        let tint = Palette::for_window(w).text_secondary;
        let item = |label: &'static str, op: &'static str| {
            let me = cx.entity().downgrade();
            Item::action(label, crate::material_icons::editor_image(op, tint).map(MenuIcon::Image).unwrap_or(MenuIcon::None), move |w, cx| {
                let _ = me.update(cx, |e, cx| e.run(op, w, cx));
            })
        };
        let items = vec![
            item("正则替换", "pattern"),
            item("行号", "numbers"),
            Item::Separator,
            item("升序排列", "ascending"),
            item("降序排列", "descending"),
            item("删除重复行", "dedup"),
            item("删除行尾空白", "trim"),
            Item::Separator,
            item("转为大写", "upper"),
            item("转为小写", "lower"),
        ];
        fluent_menu::show(Menu { quick: vec![], items }, w.mouse_position(), w, cx);
    }
    fn edit_selection(&mut self, op: &'static str, w: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let range = state.selected_range();
        let rope = state.text().clone();
        let revision = self.revision;
        let task = cx.background_spawn(async move {
            let s = rope.to_string();
            let section = if range.is_empty() { 0..s.len() } else { range };
            let transformed = transform_lines(&s[section.clone()], op);
            (section, transformed)
        });
        cx.spawn_in(w, async move |this, cx| {
            let (range, text) = task.await;
            let _ = this.update_in(cx, |e, w, cx| {
                if e.revision != revision {
                    return;
                }
                e.state.update(cx, |s, cx| {
                    s.set_selected_range(range.clone(), cx);
                    let end = range.start + text.len();
                    s.replace(text, w, cx);
                    s.set_selected_range(range.start..end, cx);
                    s.focus(w, cx);
                });
            });
        })
        .detach();
    }
    pub fn run(&mut self, op: &'static str, w: &mut Window, cx: &mut Context<Self>) {
        match op {
            "more" => self.more(w, cx),
            "numbers" => {
                self.numbers = !self.numbers;
                self.state.update(cx, |s, cx| s.set_line_number(self.numbers, w, cx));
            }
            "ascending" | "descending" | "dedup" | "trim" | "upper" | "lower" => self.edit_selection(op, w, cx),
            "save" | "save-as" => self.save(op == "save-as", None, w, cx),
            "find" | "replace" => self.find(op == "replace", cx),
            "goto" => self.jump(w, cx),
            "wrap" => {
                self.wrap = !self.wrap;
                self.state.update(cx, |s, cx| s.set_soft_wrap(self.wrap, w, cx));
            }
            "preview" => {
                self.preview = if self.preview.is_some() {
                    None
                } else {
                    Some(self.state.read(cx).value())
                };
            }
            "pattern" => {
                self.regex = !self.regex;
                if self.regex {
                    self.pattern.update(cx, |s, cx| s.focus(w, cx));
                } else {
                    self.focus(w, cx);
                }
            }
            _ => self.transform(op, w, cx),
        }
        cx.emit(Event::Changed);
        cx.notify();
    }
    pub fn toolbar(doc: Entity<Self>, native: bool, offset: f32, p: &Palette, cx: &App) -> AnyElement {
        let e = doc.read(cx);
        let ext = extension(&e.doc.path);
        let button = |op: &'static str, tip: &'static str, active: bool| {
            let doc = doc.clone();
            let hover = p.hover;
            div()
                .id(op)
                .h(px(crate::workspace::TOOL_BUTTON_H))
                .px(px(9.))
                .flex_shrink_0()
                .gap(px(6.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .child(crate::material_icons::editor_icon(
                    op,
                    px(18.),
                    p.text,
                ))
                .child(div().text_size(px(12.)).font_weight(FontWeight(350.)).line_height(px(16.)).whitespace_nowrap()
                    .text_color(if active { p.accent } else { p.text_secondary })
                    .child(tip.split_whitespace().next().unwrap_or(tip)))
                .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
                .on_click(move |_, w, cx| doc.update(cx, |e, cx| e.run(op, w, cx)))
        };
        let controls = crate::workspace::toolbar_group(native).gap(px(2.))
            .when(!native, |d| d.bg(p.hover))
            .child(button("save", "保存  ⌘S", e.dirty))
            .child(button("save-as", "另存为  ⇧⌘S", false))
            .child(button("find", "查找  ⌘F", false))
            .child(button("replace", "替换  ⌥⌘F", false))
            .child(button("goto", "跳转到行  ⌘G", false))
            .child(button("wrap", "自动换行", e.wrap))
            .when(ext == "json", |d| {
                d.child(button("format", "格式化", false)).child(button(
                    "compact",
                    "压缩",
                    false,
                ))
            })
            .when(matches!(ext.as_str(), "md" | "markdown"), |d| {
                d.child(button("preview", "预览", e.preview.is_some()))
            })
            .child(button("more", "更多", false));
        crate::workspace::toolbar_row(native, offset)
            .flex_shrink_0()
            .child(h_flex().id("editor-actions").min_w_0().overflow_x_scroll().child(controls))
            .into_any_element()
    }
}
fn transform_lines(text: &str, op: &str) -> String {
    let mut rows: Vec<_> = text.split_terminator('\n').collect();
    match op {
        "ascending" => rows.sort_unstable(),
        "descending" => rows.sort_unstable_by(|a, b| b.cmp(a)),
        "dedup" => {
            let mut seen = std::collections::HashSet::new();
            rows.retain(|line| seen.insert(*line));
        }
        "trim" => rows
            .iter_mut()
            .for_each(|line| *line = line.trim_end_matches([' ', '\t'])),
        "upper" => return text.to_uppercase(),
        "lower" => return text.to_lowercase(),
        _ => return text.to_string(),
    }
    let mut result = rows.join("\n");
    if text.ends_with('\n') {
        result.push('\n');
    }
    result
}
fn regex_replace(text: &str, pattern: &str, replacement: &str) -> anyhow::Result<(String, usize)> {
    anyhow::ensure!(!pattern.is_empty(), "请输入正则表达式");
    let re = regex::RegexBuilder::new(pattern).size_limit(2 << 20).build()?;
    let mut out = String::new();
    let (mut last, mut n) = (0, 0);
    for cap in re.captures_iter(text) {
        let m = cap.get(0).unwrap();
        out.push_str(&text[last..m.start()]);
        cap.expand(replacement, &mut out);
        last = m.end();
        n += 1;
        anyhow::ensure!(n <= 1_000_000 && out.len() <= 64 << 20, "替换结果过大");
    }
    out.push_str(&text[last..]);
    anyhow::ensure!(out.len() <= 64 << 20, "替换结果过大");
    Ok((out, n))
}

impl Render for EditorTab {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(w);
        let want_mode = if p.dark {
            gpui_kit::component::theme::ThemeMode::Dark
        } else {
            gpui_kit::component::theme::ThemeMode::Light
        };
        if gpui_kit::component::theme::Theme::global(cx).mode != want_mode {
            gpui_kit::component::theme::Theme::change(want_mode, Some(w), cx);
        }
        let text = self.state.read(cx).text();
        let counts = (text.len_chars(), text.lines_len());
        v_flex()
            .size_full()
            .min_h_0()
            .when(self.regex, |d| {
                d.child(
                    h_flex()
                        .p_2()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.pattern)))
                        .child(div().flex_1().child(Input::new(&self.replacement)))
                        .child(
                            div()
                                .id("regex-run")
                                .cursor_pointer()
                                .text_sm()
                                .text_color(p.accent)
                                .child("全部替换")
                                .on_click(cx.listener(|e, _, w, cx| e.run("regex", w, cx))),
                        )
                        .child(
                            div()
                                .id("regex-close")
                                .cursor_pointer()
                                .child(crate::material_icons::editor_icon("close", px(14.), p.text_secondary))
                                .on_click(cx.listener(|e, _, w, cx| e.run("pattern", w, cx))),
                        ),
                )
            })
            .when_some(self.error.clone(), |d, msg| {
                d.child(div().px_3().py_1().text_sm().text_color(p.danger).child(msg))
            })
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(Editor::new(&self.state).appearance(false).bordered(false).size_full()),
                    )
                    .when_some(self.preview.clone(), |d, text| {
                        d.child(
                            div()
                                .id("md-preview")
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .border_l_1()
                                .border_color(p.divider)
                                .overflow_y_scroll()
                                .p_4()
                                .child(
                                    gpui_kit::component::text::TextView::markdown(
                                        ("editor-markdown", cx.entity().entity_id()),
                                        text,
                                    )
                                    .image_source(|_| std::path::PathBuf::from("/dev/null").into())
                                    .on_link_click(|url, _, _, cx| {
                                        if url.starts_with("https://") || url.starts_with("http://") {
                                            cx.open_url(url);
                                        }
                                    }),
                                ),
                        )
                    }),
            )
            .child(h_flex().w_full().h(px(32.)).flex_shrink_0().items_center()
                .px_3().gap_3().border_t_1().border_color(p.divider).text_xs().text_color(p.text_secondary)
                .child(format!("{} 个字符", counts.0))
                .child(format!("{} 行", counts.1))
                .child(self.doc.label()))
    }
}

#[cfg(test)]
mod tests {
    use super::{Document, EditorTab, regex_replace};
    #[test]
    fn double_click_only_opens_text_documents() {
        use super::{opens_on_double_click, Path};
        for name in ["a.TXT", "a.Json", "a.md", "a.markdown", "a.plist"] {
            assert!(opens_on_double_click(Path::new(name)));
        }
        for name in ["a.doc", "a.docx", "a.ppt", "a.PPTX", "a.xls", "a.xlsx", "a.md.PDF", "a.csv", "a.html", "a.zip", "a"] {
            assert!(!opens_on_double_click(Path::new(name)));
        }
    }
    

    use gpui::{AppContext, TestAppContext};
    #[test]
    fn capture_replacement_and_errors() {
        let (out, count) = regex_replace("甲12\n乙34", r"(\p{Han})(\d+)", "$2-$1").unwrap();
        assert_eq!(out, "12-甲\n34-乙");
        assert_eq!(count, 2);
        assert!(regex_replace("abc", "[", "").is_err());
        assert!(regex_replace("abc", "", "").is_err());
    }
    #[test]
    fn selected_lines_preserve_final_newline() {
        assert_eq!(super::transform_lines("乙\n甲\n乙\n", "dedup"), "乙\n甲\n");
        assert_eq!(super::transform_lines("b\na", "ascending"), "a\nb");
    }
    #[gpui::test]
    fn large_editor_keeps_last_line(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("large.txt");
        let text = "日志  中文🙂\n".repeat(200_000) + "末行";
        std::fs::write(&p, &text).unwrap();
        let doc = Document::load(p).unwrap();
        let (window, view) = cx.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, move |w, cx| {
                cx.new(|cx| EditorTab::new(doc, w, cx))
            })
            .unwrap()
        });
        cx.update_window(window, |_, w, cx| {
            view.update(cx, |v, cx| {
                v.state.update(cx, |s, cx| {
                    s.set_cursor_position(super::Position::new(200000, 0), w, cx)
                });
                assert_eq!(v.state.read(cx).cursor_position().line, 200000);
                assert_eq!(v.state.read(cx).value().as_ref(), text);
            });
        })
        .unwrap();
    }
    #[gpui::test]
    fn native_editor_input_and_search(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("内容.md");
        std::fs::write(&p, "# 标题\n").unwrap();
        let doc = Document::load(p).unwrap();
        let (window, view) = cx.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(Default::default(), cx, move |w, cx| {
                cx.new(|cx| EditorTab::new(doc, w, cx))
            })
            .unwrap()
        });
        cx.update_window(window, |_, w, cx| {
            view.update(cx, |v, cx| {
                v.focus(w, cx);
                v.state.update(cx, |s, cx| s.replace_all("中文🙂\n正文", w, cx));
            });
        })
        .unwrap();
        cx.update_window(window, |_, w, cx| {
            view.update(cx, |v, cx| {
                assert!(v.dirty);
                assert_eq!(v.state.read(cx).value().as_ref(), "中文🙂\n正文");
                v.find(true, cx);
                assert!(v.state.read(cx).search_session().replace_mode);
                v.run("preview", w, cx);
                assert!(v.preview.is_some());
            });
        })
        .unwrap();
    }
}
