//! A small Fluent dialog (title, message, optional text box, buttons) drawn by the app, so
//! questions look like the rest of Brysk instead of a Win32 message box. One at a time;
//! the workspace of its window paints it on top.

use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::theme::{self, Palette};

/// Button handler: gets the text box value (if any). `Err(message)` keeps the dialog open and
/// shows the message under the text box (invalid input).
pub type OnButton = Rc<dyn Fn(Option<String>, &mut Window, &mut App) -> Result<(), String>>;

pub struct Button {
    pub label: SharedString,
    pub kind: Kind,
    pub run: OnButton,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Primary,
    Normal,
    Danger,
}

impl Button {
    pub fn new(label: impl Into<SharedString>, kind: Kind, run: impl Fn(Option<String>, &mut Window, &mut App) -> Result<(), String> + 'static) -> Self {
        Self { label: label.into(), kind, run: Rc::new(run) }
    }
    /// A button that just closes.
    pub fn cancel() -> Self {
        Self::new(crate::t!("İptal"), Kind::Normal, |_, _, _| Ok(()))
    }
}

/// A labelled row of mutually exclusive options (segmented control). The caller keeps the
/// `selected` cell and reads it in its button handler.
pub struct Choice {
    pub label: SharedString,
    pub options: Vec<SharedString>,
    pub selected: Rc<std::cell::Cell<usize>>,
}

pub struct Check {
    pub label: SharedString,
    pub checked: Rc<std::cell::Cell<bool>>,
}

type ProgressBody = Rc<dyn Fn(&App, &Palette) -> Option<AnyElement>>;

pub struct DialogView {
    update_notes: Option<SharedString>,
    #[cfg(target_os = "macos")]
    update_start: Option<Rc<dyn Fn() -> std::sync::Arc<crate::installer::Download>>>,
    #[cfg(target_os = "macos")]
    download: Option<std::sync::Arc<crate::installer::Download>>,
    title: SharedString,
    message: Option<SharedString>,
    error: Option<SharedString>,
    input: Option<Entity<InputState>>,
    choices: Vec<Choice>,
    archive_fields: Option<(SharedString, usize)>,
    advanced: bool,
    destination: Option<Rc<std::cell::RefCell<std::path::PathBuf>>>,
    choice_available: Option<Rc<dyn Fn(usize) -> bool>>,
    direct_destination: Option<(std::path::PathBuf, String)>,
    progress: Option<ProgressBody>,
    pub(crate) progress_job: Option<u64>,
    checks: Vec<Check>,
    buttons: Vec<Button>,
    focus: FocusHandle,
    /// Keyboard control: a button index, or `buttons.len()` for the optional checkbox.
    /// Starts on the main button; a text-input dialog starts in its input instead.
    keyed: Option<usize>,
    show_key_focus: bool,
    _sub: Option<Subscription>,
}

struct Host(Option<(AnyWindowHandle, Entity<DialogView>, Option<FocusHandle>)>);
impl Global for Host {}

struct LeavingHost(Option<(AnyWindowHandle, Entity<DialogView>, u64)>);
impl Global for LeavingHost {}

static EXIT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Shows a dialog. `input = Some(initial)` adds a text box (Enter = first Primary button).
pub fn show(
    title: impl Into<SharedString>,
    message: Option<String>,
    input: Option<(String, String)>,
    buttons: Vec<Button>,
    window: &mut Window,
    cx: &mut App,
) {
    show_with(title, message, input, Vec::new(), buttons, window, cx)
}

#[cfg(target_os = "macos")]
pub(crate) fn show_update(title: &str, message: String, notes: &str, buttons: Vec<Button>, start: Option<Rc<dyn Fn() -> std::sync::Arc<crate::installer::Download>>>, window: &mut Window, cx: &mut App) {
    show(title, Some(message), None, buttons, window, cx);
    if let Some(view) = current(window, cx) {
        view.update(cx, |dialog, cx| {
            dialog.update_notes = Some(notes.to_owned().into());
            dialog.update_start = start;
            cx.notify();
        });
    }
}

/// `show` plus option rows under the text box.
pub fn show_with(
    title: impl Into<SharedString>,
    message: Option<String>,
    input: Option<(String, String)>,
    choices: Vec<Choice>,
    buttons: Vec<Button>,
    window: &mut Window,
    cx: &mut App,
) {
    show_inner(title, message, input, false, choices, Vec::new(), buttons, window, cx)
}

#[allow(clippy::too_many_arguments)]
pub fn show_checks(
    title: impl Into<SharedString>, input: (String, String), checks: Vec<Check>,
    buttons: Vec<Button>, window: &mut Window, cx: &mut App,
) {
    show_inner(title, None, Some(input), false, Vec::new(), checks, buttons, window, cx);
}

/// A notice with one optional, large checkbox.
pub fn show_check(title: impl Into<SharedString>, message: Option<String>, check: Check, buttons: Vec<Button>, window: &mut Window, cx: &mut App) {
    show_inner(title, message, None, false, Vec::new(), vec![check], buttons, window, cx)
}

/// A plain notice with one button.
pub fn notice(title: impl Into<SharedString>, message: String, window: &mut Window, cx: &mut App) {
    show(title, Some(message), None, vec![Button::new(crate::t!("Tamam"), Kind::Primary, |_, _, _| Ok(()))], window, cx)
}

/// A yes/no question. The receiver gets `true` for "Evet" and `false` for "Hayır"; Escape, or a dialog put away some other way,
/// drops the sender with the dialog, which a waiting side reads as "no" too (`rx.await.unwrap_or(false)`).
///
/// For questions that were Windows message boxes shown from the shell thread: those belonged to that thread's hidden window, so
/// Windows opened them BEHIND the program's own window and without the focus (issue 30: the question about a changed file
/// extension had to be found with Alt+Tab), and they looked like nothing else in the program.
pub fn ask(title: impl Into<SharedString>, message: String, window: &mut Window, cx: &mut App) -> futures::channel::oneshot::Receiver<bool> {
    let (tx, rx) = futures::channel::oneshot::channel::<bool>();
    let tx = Rc::new(std::cell::Cell::new(Some(tx)));
    let answer = |yes: bool| {
        let tx = tx.clone();
        move |_: Option<String>, _: &mut Window, _: &mut App| {
            if let Some(tx) = tx.take() {
                let _ = tx.send(yes);
            }
            Ok(())
        }
    };
    let buttons = vec![Button::new(crate::t!("Evet"), Kind::Primary, answer(true)), Button::new(crate::t!("Hayır"), Kind::Normal, answer(false))];
    show(title, Some(message), None, buttons, window, cx);
    rx
}

/// A dialog whose text box hides what is typed (passwords).
pub fn show_secret(title: impl Into<SharedString>, message: Option<String>, placeholder: String, buttons: Vec<Button>, window: &mut Window, cx: &mut App) {
    show_inner(title, message, Some((String::new(), placeholder)), true, Vec::new(), Vec::new(), buttons, window, cx)
}

#[allow(clippy::too_many_arguments)]
fn show_inner(
    title: impl Into<SharedString>,
    message: Option<String>,
    input: Option<(String, String)>,
    masked: bool,
    choices: Vec<Choice>,
    checks: Vec<Check>,
    buttons: Vec<Button>,
    window: &mut Window,
    cx: &mut App,
) {
    let restore = window.focused(cx);
    let view = cx.new(|cx| {
        let input = input.map(|(initial, placeholder)| {
            cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(placeholder).masked(masked);
                s.set_value(initial, window, cx);
                s
            })
        });
        let sub = input.as_ref().map(|i| {
            cx.subscribe_in(i, window, |this: &mut DialogView, _, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    this.press_primary(window, cx);
                } else if let InputEvent::Change = ev {
                    if this.error.take().is_some() {
                        cx.notify();
                    }
                }
            })
        });
        let keyed = if input.is_some() { None } else { main_button(&buttons.iter().map(|b| b.kind).collect::<Vec<_>>()).or(Some(0)) };
        DialogView {
            update_notes: None,
            #[cfg(target_os = "macos")]
            update_start: None,
            #[cfg(target_os = "macos")]
            download: None,
            title: title.into(),
            message: message.map(Into::into),
            error: None,
            input,
            choices,
            archive_fields: None,
            advanced: false,
            destination: None,
            choice_available: None,
            direct_destination: None,
            progress: None,
            progress_job: None,
            checks,
            buttons,
            focus: cx.focus_handle(),
            keyed,
            show_key_focus: false,
            _sub: sub,
        }
    });
    match view.read(cx).input.clone() {
        Some(i) => i.update(cx, |s, cx| s.focus(window, cx)),
        None => window.focus(&view.read(cx).focus.clone(), cx),
    }
    cx.set_global(LeavingHost(None));
    cx.set_global(Host(Some((window.window_handle(), view, restore))));
    window.refresh();
}

/// A dialog that shows the progress of a running operation: `render` draws its body, and the
/// dialog closes itself as soon as `render` returns `None` (the operation ended).
pub fn show_progress(
    title: &'static str, ops: &Entity<crate::status_center::Ops>, progress_job: Option<u64>,
    render: impl Fn(&crate::status_center::Ops, &Palette) -> Option<AnyElement> + 'static,
    window: &mut Window, cx: &mut App,
) {
    if render(ops.read(cx), &Palette::for_window(window)).is_none() { return; }
    show(title, None, None, Vec::new(), window, cx);
    if let Some(entity) = current(window, cx) {
        let handle = window.window_handle();
        let ops_entity = ops.clone();
        entity.update(cx, |this, cx| {
            this.progress_job = progress_job;
            this.progress = Some(Rc::new(move |cx, palette| render(ops_entity.read(cx), palette)));
            this._sub = Some(cx.observe(ops, move |this, _, cx| {
                let view = cx.entity();
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        if current(window, cx).as_ref() != Some(&view) { return; }
                        let running = view.read(cx).progress.as_ref().is_some_and(|render| {
                            render(cx, &Palette::for_window(window)).is_some()
                        });
                        if !running { close(window, cx); }
                    });
                });
                if this.progress.is_some() { cx.notify(); }
            }));
            cx.notify();
        });
    }
}

pub fn archive_fields(label: impl Into<SharedString>, advanced_start: usize, window: &mut Window, cx: &mut App) {
    if let Some(view) = current(window, cx) {
        view.update(cx, |view, cx| {
            view.archive_fields = Some((label.into(), advanced_start));
            if let Some(input) = &view.input {
                input.update(cx, |input, cx| input.select_all(window, cx));
            }
            cx.notify();
        });
    }
}

pub fn archive_destination(
    path: Rc<std::cell::RefCell<std::path::PathBuf>>, window: &mut Window, cx: &mut App,
) {
    if let Some(view) = current(window, cx) {
        view.update(cx, |view, cx| {
            view.destination = Some(path);
            cx.notify();
        });
    }
}

pub fn archive_choice_availability(available: impl Fn(usize) -> bool + 'static, window: &mut Window, cx: &mut App) {
    if let Some(view) = current(window, cx) {
        view.update(cx, |view, cx| {
            view.choice_available = Some(Rc::new(available));
            cx.notify();
        });
    }
}

/// Marks the dialog as an extraction dialog whose folder field has a browse button; ticking
/// the second check ("Extract directly to the current folder") fills the field with `path` and
/// disables it, unticking restores what was typed before.
pub fn direct_destination(path: std::path::PathBuf, window: &mut Window, cx: &mut App) {
    if let Some(view) = current(window, cx) {
        view.update(cx, |view, cx| {
            view.direct_destination = Some((path, String::new()));
            cx.notify();
        });
    }
}

pub fn current(window: &Window, cx: &App) -> Option<Entity<DialogView>> {
    let (handle, view, _) = cx.try_global::<Host>()?.0.as_ref()?;
    (*handle == window.window_handle()).then(|| view.clone())
}

pub fn leaving(window: &Window, cx: &App) -> Option<Entity<DialogView>> {
    let (handle, view, _) = cx.try_global::<LeavingHost>()?.0.as_ref()?;
    (*handle == window.window_handle()).then(|| view.clone())
}

pub fn close(window: &mut Window, cx: &mut App) {
    let Some(Some((handle, view, restore))) = cx.try_global::<Host>().map(|h| h.0.clone()) else { return };
    cx.set_global(Host(None));
    if let Some(f) = restore {
        window.focus(&f, cx);
    }
    if crate::motion::on() {
        let serial = EXIT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        cx.set_global(LeavingHost(Some((handle, view, serial))));
        cx.spawn(async move |cx| {
            cx.background_executor().timer(crate::motion::EXIT_MEDIUM).await;
            let _ = cx.update(|cx| {
                let clear = cx
                    .try_global::<LeavingHost>()
                    .and_then(|h| h.0.as_ref())
                    .is_some_and(|(_, _, s)| *s == serial);
                if clear {
                    cx.set_global(LeavingHost(None));
                    let _ = handle.update(cx, |_, w, _| w.refresh());
                }
            });
        })
        .detach();
    } else {
        cx.set_global(LeavingHost(None));
    }
    window.refresh();
}

impl DialogView {
    fn value(&self, cx: &App) -> Option<String> {
        self.input.as_ref().map(|i| i.read(cx).value().to_string())
    }

    fn press(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(check) = ix.checked_sub(self.buttons.len()).and_then(|i| self.checks.get(i)) {
            let checked = !check.checked.get();
            check.checked.set(checked);
            if ix == self.buttons.len() + 1
                && let (Some((parent, previous)), Some(input)) = (&mut self.direct_destination, &self.input)
            {
                let value = if checked {
                    *previous = input.read(cx).value().to_string();
                    parent.to_string_lossy().into_owned()
                } else {
                    std::mem::take(previous)
                };
                input.update(cx, |input, cx| {
                    input.set_value(value, window, cx);
                    input.set_disabled(checked, cx);
                });
            }
            cx.notify();
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(start) = &self.update_start {
            if self.download.is_some() { return; }
            if self.buttons.get(ix).is_some_and(|b| b.kind == Kind::Primary) {
                let job = start();
                self.error = None;
                self.download = Some(job.clone());
                cx.spawn(async move |view, cx| {
                    loop {
                        cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
                        let result = job.result.lock().unwrap().take();
                        let finished = result.is_some();
                        if view.update(cx, |dialog, cx| {
                            if let Some(result) = result {
                                dialog.download = None;
                                if !job.cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                                    match result {
                                        Ok(()) => cx.quit(),
                                        Err(error) => dialog.error = Some(error.into()),
                                    }
                                }
                            }
                            cx.notify();
                        }).is_err() {
                            job.cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
                            break;
                        }
                        if finished { break; }
                    }
                }).detach();
                cx.notify();
                return;
            }
        }
        let Some(b) = self.buttons.get(ix) else { return };
        let (run, value) = (b.run.clone(), self.value(cx));
        match run(value, window, cx) {
            Ok(()) => close(window, cx),
            Err(e) => {
                self.error = Some(e.into());
                cx.notify();
            }
        }
    }

    /// Moves the keyboard to the next (`step` 1) or the previous (-1) button, round. From the text box it goes to the first or the
    /// last button, and the box gives up the keyboard.
    fn step(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.buttons.len() + self.checks.len();
        if n == 0 {
            return;
        }
        self.keyed = Some(next_button(self.keyed, step, n));
        self.show_key_focus = true;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Enter: the dialog's main button, which is the `Primary` one or, in a question whose answer destroys something, the `Danger`
    /// one. WHY (issue 42: "When using Shift + Delete ... pressing Enter does not confirm the action"): Enter looked for `Primary`
    /// only, and the permanent delete's "Delete" is `Danger`, so Enter did nothing there. Explorer's own question takes Enter too.
    fn press_primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = main_button(&self.buttons.iter().map(|b| b.kind).collect::<Vec<_>>()) {
            self.press(ix, window, cx);
        }
    }
}

impl Render for DialogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::for_window(window);
        let mut buttons = h_flex().w_full().gap_2().when(self.buttons.len() == 1 || self.update_notes.is_none(), |row| row.justify_end());
        for (ix, b) in self.buttons.iter().enumerate() {
            let archive_liquid = p.liquid && self.archive_fields.is_some();
            let (bg, fg) = match b.kind {
                Kind::Primary => (p.accent, p.accent_text),
                Kind::Danger => (p.danger, p.accent_text),
                Kind::Normal => (p.hover, p.text),
            };
            let keyed = self.show_key_focus && self.keyed == Some(ix);
            buttons = buttons.child(
                div()
                    .id(("dlg-btn", ix))
                    .when(keyed, |d| d.border_2().border_color(if b.kind == Kind::Normal { p.accent } else { p.accent_text }))
                    .min_w(px(96.))
                    .h(px(32.))
                    .px_4()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(if archive_liquid { px(18.) } else { theme::RADIUS_SM })
                    .text_sm()
                    .bg(bg)
                    .text_color(fg)
                    .when(b.kind == Kind::Normal && !keyed, |d| d.border_1().border_color(p.border))
                    .hover(|s| s.opacity(0.9))
                    .active(|s| s.opacity(0.8))
                    .child(b.label.clone())
                    .on_click(cx.listener(move |this, _, window, cx| this.press(ix, window, cx))),
            );
        }
        #[cfg(target_os = "macos")]
        if let Some(job) = &self.download {
            use std::sync::atomic::Ordering::Relaxed;
            let fraction = (job.bytes.load(Relaxed) as f32 / job.total.max(1) as f32).clamp(0., 1.);
            let paused = job.paused.load(Relaxed);
            let pause = job.clone();
            let cancel = job.clone();
            buttons = h_flex().gap_2().items_center()
                .child(div().flex_1().h(px(6.)).rounded_full().bg(p.border).overflow_hidden()
                    .child(div().h_full().w(relative(fraction)).bg(p.accent)))
                .child(div().id("update-pause").px_3().py_1().cursor_pointer().rounded(theme::RADIUS_SM).bg(p.card_bg)
                    .child(if paused { "继续" } else { "暂停" })
                    .on_click(cx.listener(move |_, _, _, cx| { pause.paused.fetch_xor(true, Relaxed); cx.notify(); })))
                .child(div().id("update-cancel").px_3().py_1().cursor_pointer().rounded(theme::RADIUS_SM).bg(p.card_bg)
                    .child("取消").on_click(move |_, window, cx| { cancel.cancelled.store(true, Relaxed); close(window, cx); }));
        }
        let mut choice_rows = Vec::new();
        for (ci, c) in self.choices.iter().enumerate() {
            if let Some((_, advanced_start)) = &self.archive_fields {
                if ci == *advanced_start {
                    if let Some(destination) = &self.destination {
                        let directory = destination.clone();
                        let view = cx.entity().downgrade();
                        let path = destination.borrow().to_string_lossy().into_owned();
                        choice_rows.push(v_flex().gap_1()
                            .child(div().text_xs().text_color(p.text_secondary).child(crate::i18n::tx("", "Save")))
                            .child(h_flex().id("choose-archive-destination").items_center().gap_2().px_3().h(px(32.))
                                .rounded(if p.liquid { px(16.) } else { theme::RADIUS_SM })
                                .bg(p.hover).hover(|style| style.bg(p.pressed)).cursor_pointer()
                                .child(div().flex_1().min_w_0().truncate().child(path))
                                .child(crate::material_icons::render(gpui_kit::assets::IconName::FolderOpen, px(16.), p.text_secondary))
                                .on_click(move |_, _, cx| {
                                    let (tx, rx) = futures::channel::oneshot::channel();
                                    let title = crate::i18n::tx("", "Choose save location");
                                    rf_mac::platform::spawn_blocking(move || {
                                        let _ = tx.send(rf_mac::dialogs::pick(title, rf_mac::dialogs::Pick::Folder));
                                    });
                                    let (directory, view) = (directory.clone(), view.clone());
                                    cx.spawn(async move |cx| {
                                        if let Ok(Some(path)) = rx.await {
                                            let _ = view.update(cx, |_, cx| {
                                                *directory.borrow_mut() = path;
                                                cx.notify();
                                            });
                                        }
                                    }).detach();
                                })));
                    }
                    choice_rows.push(v_flex().child(h_flex().id("archive-advanced").items_center().gap_1().cursor_pointer()
                        .child(crate::material_icons::render(
                            if self.advanced { gpui_kit::assets::IconName::ChevronDown } else { gpui_kit::assets::IconName::ChevronRight },
                            px(15.),
                            p.text_secondary,
                        ))
                        .child(crate::i18n::tx("", "Advanced settings"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.advanced = !this.advanced;
                            cx.notify();
                        }))));
                }
                if ci >= *advanced_start && !self.advanced {
                    continue;
                }
                if self.choice_available.as_ref().is_some_and(|available| !available(ci)) {
                    choice_rows.push(v_flex().gap_1()
                        .child(div().text_xs().text_color(p.text_secondary).child(c.label.clone()))
                        .child(div().h(px(32.)).px_3().flex().items_center().rounded(theme::RADIUS_SM)
                            .bg(p.hover).text_color(p.text_tertiary).child("—")));
                    continue;
                }
                let selected = c.selected.clone();
                let options = c.options.clone();
                let view = cx.entity().downgrade();
                let label = options.get(selected.get()).cloned().unwrap_or_default();
                let field = crate::select_box::dialog_select_box(
                    format!("archive-choice-{ci}"), &p, label, move |_| {
                        options.iter().enumerate().map(|(index, label)| {
                            let state = selected.clone();
                            let view = view.clone();
                            crate::select_box::Choice::new(label.clone(), selected.get() == index, move |_, cx| {
                                state.set(index);
                                let _ = view.update(cx, |_, cx| cx.notify());
                            })
                        }).collect()
                    });
                choice_rows.push(v_flex().gap_1()
                    .child(div().text_xs().text_color(p.text_secondary).child(c.label.clone())).child(field));
                continue;
            }
            let mut seg = h_flex().p(px(2.)).gap(px(2.)).rounded(theme::RADIUS_SM).bg(p.content_bg).border_1().border_color(p.border);
            let cur = c.selected.get();
            for (oi, o) in c.options.iter().enumerate() {
                let on = oi == cur;
                let cell = c.selected.clone();
                seg = seg.child(
                    div()
                        .id(SharedString::from(format!("dlg-ch-{ci}-{oi}")))
                        .flex_1()
                        .h(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(crate::theme::RADIUS_THUMB)
                        .text_sm()
                        .when(on, |d| d.bg(p.card_bg).shadow_sm().font_weight(FontWeight::MEDIUM))
                        .when(!on, |d| d.text_color(p.text_secondary).hover(|s| s.bg(p.hover)))
                        .child(o.clone())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cell.set(oi);
                            cx.notify();
                        })),
                );
            }
            choice_rows.push(
                v_flex()
                    .gap_1()
                    .child(div().text_xs().text_color(p.text_secondary).child(c.label.clone()))
                    .child(seg),
            );
        }
        let checks = self.checks.iter().enumerate().map(|(i, check)| {
            let on = check.checked.get();
            let keyed = self.keyed == Some(self.buttons.len() + i);
            let me = cx.entity().downgrade();
            h_flex().id(("dlg-check", i)).h(px(30.)).gap_2().items_center().cursor_pointer()
                .role(Role::CheckBox).aria_label(check.label.clone()).aria_toggled(if on { Toggled::True } else { Toggled::False })
                .when(keyed, |d| d.aria_active_descendant())
                .child(div().size(px(16.)).flex_shrink_0().rounded(crate::theme::RADIUS_THUMB).border_1()
                    .border_color(if keyed { p.text } else if on { p.accent } else { p.text_secondary })
                    .bg(if on { p.accent } else { p.content_bg }).flex().items_center().justify_center()
                    .when(on, |d| d.child(gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Check).size(px(12.)).text_color(p.accent_text))))
                .child(div().text_sm().whitespace_nowrap().child(check.label.clone()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let ix = this.buttons.len() + i;
                    this.keyed = Some(ix);
                    window.focus(&this.focus, cx);
                    this.press(ix, window, cx);
                }))
                .on_a11y_action(AccessibleAction::Click, move |_, window, cx| {
                    let _ = me.update(cx, |this, cx| this.press(this.buttons.len() + i, window, cx));
                })
        });
        let me = cx.entity();
        let leaving = cx
            .try_global::<LeavingHost>()
            .and_then(|h| h.0.as_ref())
            .filter(|(_, v, _)| v == &me)
            .map(|(_, _, serial)| *serial);
        let backdrop = if leaving.is_some() {
            div()
                .id("dialog-layer-leaving")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.35))
        } else {
            div()
                .id("dialog-layer")
                .occlude()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(0., 0., 0., 0.35))
                .track_focus(&self.focus)
                .key_context(crate::actions::DIALOG_CTX)
                .on_action(cx.listener(|this, _: &crate::actions::DialogNext, window, cx| this.step(1, window, cx)))
                .on_action(cx.listener(|this, _: &crate::actions::DialogPrev, window, cx| this.step(-1, window, cx)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    // (the text box keeps its own keys while it has the keyboard)
                    let in_box = this.input.as_ref().is_some_and(|i| i.read(cx).focus_handle(cx).is_focused(window));
                    match ev.keystroke.key.as_str() {
                        "escape" => {
                            #[cfg(target_os = "macos")]
                            if let Some(job) = &this.download { job.cancelled.store(true, std::sync::atomic::Ordering::Relaxed); }
                            if let Some(id) = this.progress_job {
                                crate::status_center::minimize_archive_progress(id, cx);
                            }
                            close(window, cx);
                            cx.stop_propagation();
                        }
                        "left" | "up" if !in_box => {
                            this.step(-1, window, cx);
                            cx.stop_propagation();
                        }
                        "right" | "down" if !in_box => {
                            this.step(1, window, cx);
                            cx.stop_propagation();
                        }
                        // (not a HELD Enter: the press that asked the question, still down, must not answer it)
                        "enter" | "space" if !in_box && !ev.is_held => {
                            match this.keyed {
                                Some(ix) => this.press(ix, window, cx),
                                None if ev.keystroke.key == "enter" => this.press_primary(window, cx),
                                None => {}
                            }
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }))
        };
        backdrop
            .child(
                v_flex()
                    .w(if self.progress_job.is_some() { px(400.) } else if self.archive_fields.is_some() || self.progress.is_some() { px(520.) } else { px(440.) })
                    .max_w(relative(0.96))
                    .rounded(theme::RADIUS)
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(p.border)
                    .shadow_lg()
                    .overflow_hidden()
                    .text_color(p.text)
                    .child(
                        v_flex()
                            .p_6()
                            .gap_3()
                            .children(self.update_notes.as_ref().and_then(|_| crate::settings_view::finder_next_wordmark(p.dark)).map(|icon| img(icon).w(px(185.)).h(px(40.)).object_fit(ObjectFit::Contain)))
                            .child(h_flex().items_center().justify_between()
                                .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(self.title.clone()))
                                .when_some(self.progress_job, |row, id| row.child(
                                    div().id("minimize-archive-progress").size(px(28.))
                                        .flex().items_center().justify_center().rounded(theme::RADIUS_SM)
                                        .role(Role::Button).aria_label(crate::t!("Simge durumuna küçült"))
                                        .hover(|s| s.bg(p.hover)).cursor_pointer()
                                        .child(gpui_kit::component::Icon::new(gpui_kit::assets::IconName::Minus).size(px(15.)))
                                        .on_click(move |_, window, cx| {
                                            crate::status_center::minimize_archive_progress(id, cx);
                                            close(window, cx);
                                        })
                                )))
                            .children(self.progress.as_ref().and_then(|render| render(cx, &p)))
                            .children(self.message.clone().map(|m| div().max_h(px(300.)).id("dialog-message").overflow_y_scroll().text_sm().text_color(p.text_secondary).child(m)))
                            .children(self.update_notes.clone().filter(|notes| !notes.is_empty()).map(|notes| div().id("update-notes").max_h(px(220.)).overflow_y_scroll().text_sm().child(gpui_kit::component::text::TextView::markdown("update-notes-text", notes))))
                            .children(self.archive_fields.as_ref().map(|(label, _)| {
                                div().text_xs().text_color(p.text_secondary).child(label.clone())
                            }))
                            .children(self.input.as_ref().map(|i| {
                                let direct = self.direct_destination.is_some()
                                    && self.checks.get(1).is_some_and(|check| check.checked.get());
                                h_flex()
                                    .h(px(34.))
                                    .px_2()
                                    .flex()
                                    .items_center()
                                    .rounded(theme::RADIUS_SM)
                                    .bg(p.content_bg)
                                    .border_1()
                                    .border_color(if self.error.is_some() { p.danger } else { p.accent })
                                    .child(div().flex_1().min_w_0().child(Input::new(i).appearance(false)))
                                    .when(self.direct_destination.is_some(), |row| row.child(
                                        div().id("browse-extraction-folder").size(px(26.)).flex_shrink_0()
                                            .flex().items_center().justify_center().rounded(theme::RADIUS_SM)
                                            .role(Role::Button)
                                            .aria_label(crate::i18n::tx("", "Choose save location"))
                                            .child(crate::material_icons::render(gpui_kit::assets::IconName::FolderOpen, px(16.), p.text_secondary))
                                            .when(direct, |button| button.opacity(0.45))
                                            .when(!direct, |button| button.cursor_pointer().hover(|style| style.bg(p.hover))
                                                .on_click(cx.listener(|_, _, window, cx| {
                                                    let handle = window.window_handle();
                                                    let view = cx.entity().downgrade();
                                                    let (tx, rx) = futures::channel::oneshot::channel();
                                                    let title = crate::i18n::tx("", "Choose save location");
                                                    rf_mac::platform::spawn_blocking(move || {
                                                        let _ = tx.send(rf_mac::dialogs::pick(title, rf_mac::dialogs::Pick::Folder));
                                                    });
                                                    cx.spawn(async move |_, cx| {
                                                        let Ok(Some(path)) = rx.await else { return };
                                                        let _ = handle.update(cx, |_, window, cx| {
                                                            let Some(dialog) = current(window, cx) else { return };
                                                            if view.upgrade().as_ref() != Some(&dialog) { return; }
                                                            dialog.update(cx, |this, cx| {
                                                                if this.checks.get(1).is_some_and(|check| check.checked.get()) { return; }
                                                                if let Some(input) = &this.input {
                                                                    input.update(cx, |input, cx| input.set_value(path.to_string_lossy().into_owned(), window, cx));
                                                                    this.error = None;
                                                                    cx.notify();
                                                                }
                                                            });
                                                        });
                                                    }).detach();
                                                })))
                                    ))
                            }))
                            .children(self.error.clone().map(|e| div().text_xs().text_color(p.danger).child(e)))
                            .children(choice_rows)
                            .children(checks),
                    )
                    .when(self.progress.is_none(), |d| d.child(div().px_6().py_4().bg(p.hover).border_t_1().border_color(p.divider).child(buttons)))
                    .map(|card| {
                        if leaving.is_some() || !crate::motion::on() {
                            card.into_any_element()
                        } else {
                            card.with_animation("dialog-in", crate::motion::enter(crate::motion::MEDIUM), |el, t| {
                                el.opacity(t).mt(px(10. * (1. - t)))
                            })
                            .into_any_element()
                        }
                    }),
            )
            .map(|layer| {
                if let Some(serial) = leaving {
                    layer
                        .with_animation(("dialog-out", serial as usize), crate::motion::exit(crate::motion::EXIT_MEDIUM), |el, t| {
                            el.opacity(1. - t).mt(px(4. * t))
                        })
                        .into_any_element()
                } else {
                    layer.into_any_element()
                }
            })
    }
}

/// The button after `from` going `step` (round); from none: the first going forward, the last going back.
fn next_button(from: Option<usize>, step: isize, n: usize) -> usize {
    match from {
        None if step >= 0 => 0,
        None => n - 1,
        Some(i) => (i as isize + step).rem_euclid(n as isize) as usize,
    }
}

/// Which button Enter presses: the first `Primary`, else the first `Danger`, else none.
fn main_button(kinds: &[Kind]) -> Option<usize> {
    kinds.iter().position(|k| *k == Kind::Primary).or_else(|| kinds.iter().position(|k| *k == Kind::Danger))
}

#[cfg(test)]
mod main_button_tests {
    use super::{Kind, main_button};

    #[test]
    fn the_keyboard_goes_round_the_buttons() {
        use super::next_button;
        assert_eq!((next_button(Some(0), 1, 2), next_button(Some(1), 1, 2)), (1, 0));
        assert_eq!((next_button(Some(0), -1, 2), next_button(None, 1, 3), next_button(None, -1, 3)), (1, 0, 2));
    }

    #[test]
    fn enter_presses_the_primary_button_else_the_danger_one() {
        assert_eq!(main_button(&[Kind::Normal, Kind::Primary]), Some(1));
        assert_eq!(main_button(&[Kind::Danger, Kind::Normal]), Some(0), "a permanent delete: Enter confirms it (issue 42)");
        assert_eq!(main_button(&[Kind::Danger, Kind::Primary]), Some(1), "a primary button wins over a danger one");
        assert_eq!(main_button(&[Kind::Normal]), None);
    }
}
