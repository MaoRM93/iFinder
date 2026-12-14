//! Settings page (Location::Settings), laid out like Files: a navigation column on the left,
//! one page of cards on the right. Every card is one setting: icon, title, optional
//! description, and its control (a switch, a drop-down that opens our Acrylic menu, buttons) —
//! or an expander with child settings.

use std::collections::HashSet;

use gpui_kit::assets::IconName as L;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::fluent_menu::{self, Item, Menu, MenuIcon};
use crate::select_box::{Choice, settings_select_box as select_box, settings_select_box_fill as select_box_fill};
use crate::i18n::Lang;
use crate::settings::{
    self, BackdropPref, ClickPref, DatePref, DefaultView, DeletePref, IdePref, Settings, StartupPref, ThemePref,
};
use crate::t;
use crate::look::config::LookSettings;
use crate::theme::{self, Palette};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Appearance,
    MacEverything,
    Layout,
    Files,
    Actions,
    Tags,
    Look,
    Dev,
    Advanced,
    About,
}

const PAGES: [(Page, L, &str); 10] = [
    (Page::General, L::Settings, "Genel"),
    (Page::Appearance, L::Palette, "Görünüm"),
    (Page::MacEverything, L::Search, "MacEverything 集成"),
    (Page::Layout, L::LayoutGrid, "Sayfa düzeni"),
    (Page::Files, L::Folder, "Dosyalar ve klasörler"),
    (Page::Actions, L::Keyboard, "Eylemler"),
    (Page::Tags, L::Tag, "Etiketler"),
    (Page::Dev, L::SquareTerminal, "Geliştirici araçları"),
    (Page::Advanced, L::Wrench, "Gelişmiş"),
    (Page::About, L::Info, "Hakkında"),
];

fn experimental(_page: Page) -> bool {
    false
}

/// The heading of a page: its name, and "(deneysel)" after it for an experimental page.
fn page_title(page: Page, name: &str) -> String {
    if experimental(page) { format!("{name} ({})", t!("deneysel")) } else { name.to_string() }
}

fn page_available(_page: Page) -> bool {
    true
}

/// The quiet pill next to an experimental page's name in the page list (the same for every such page).
fn experimental_pill(p: &Palette) -> Div {
    div().px(px(6.)).py(px(1.)).rounded_full().bg(p.hover).text_size(px(10.)).text_color(p.text_secondary).child(t!("Deneysel"))
}

/// Which page is shown and which expanders are open (kept while the app runs).
struct Ui {
    page: Page,
    open: HashSet<&'static str>,
    /// The search box above the pages (made at the first draw: it needs a window).
    search: Option<Entity<gpui_kit::component::input::InputState>>,
    /// One focus handle per HyperGlass slider (made at the first draw, kept so the arrow keys have something to be focused on).
    hg_focus: Vec<FocusHandle>,
    /// How wide the Settings pane was at its last paint, logical px (0: not painted yet). The list of pages is drawn as a strip of
    /// icons when the pane is narrow ([`nav_is_strip`]).
    pane_w: f32,
    /// Bumped when another page is opened: the page's scroll container gets a new id, so the
    /// new page starts at the top instead of inheriting the old page's offset.
    scroll_gen: u64,
    scroll: ScrollHandle,
    reveal: Option<SettingReveal>,
    reveal_gen: u64,
    reveal_pending: bool,
    exp_anim: std::collections::HashMap<&'static str, u64>,
    exp_gen: u64,
}
impl Global for Ui {}

/// The pane's width under which the list of pages is a strip of icons, and the widths of the list in its two forms.
const NAV_STRIP_BELOW: f32 = 640.0;
const NAV_W: f32 = 232.0;
const NAV_STRIP_W: f32 = 60.0;

/// Whether the list of pages is drawn as a strip of icons: the pane is narrow, and the full list (232 px) would leave the settings
/// themselves a column too thin to read (the user's pictures: the app's sidebar and this list took 464 px of a 736 px window, and the
/// settings had 200). A pane that has not been measured yet gets the full list.
pub(crate) fn nav_is_strip(pane_w: f32) -> bool {
    pane_w > 0.0 && pane_w < NAV_STRIP_BELOW
}

fn ui(cx: &mut App) -> &mut Ui {
    if !cx.has_global::<Ui>() {
        cx.set_global(Ui {
            page: Page::General,
            open: HashSet::new(),
            search: None,
            hg_focus: Vec::new(),
            pane_w: 0.,
            scroll_gen: 0,
            scroll: ScrollHandle::new(),
            reveal: None,
            reveal_gen: 0,
            reveal_pending: false,
            exp_anim: Default::default(),
            exp_gen: 0,
        });
    }
    cx.global_mut::<Ui>()
}

/// A setting found while every page is built for the search: its texts and where it is.
#[derive(Debug, Clone, PartialEq)]
struct Found {
    title: String,
    desc: Option<String>,
    page: Page,
    /// The expander it is inside (opened when the result is picked).
    expander: Option<&'static str>,
}

#[derive(Clone)]
struct SettingReveal {
    title: String,
    anchor: ScrollAnchor,
    generation: u64,
}

thread_local! {
    /// Some while the pages are being built to list their settings (see [`collect`]).
    static COLLECT: std::cell::RefCell<Option<Vec<Found>>> = const { std::cell::RefCell::new(None) };
    static COLLECT_AT: std::cell::Cell<(Page, Option<&'static str>)> = const { std::cell::Cell::new((Page::General, None)) };
    static DRAW_REVEAL: std::cell::RefCell<Option<SettingReveal>> = const { std::cell::RefCell::new(None) };
}

fn reveal_setting(row: Div, title: &str, p: &Palette) -> Div {
    let reveal = DRAW_REVEAL.with(|r| r.borrow().as_ref().filter(|r| r.title == title).cloned());
    let Some(reveal) = reveal else { return row };
    let accent = p.accent;
    row.relative().child(
        div().id(("settings-reveal", reveal.generation as usize)).absolute().inset_0()
            .anchor_scroll(Some(reveal.anchor)).rounded(theme::RADIUS_SM)
            .bg(accent).border_1().border_color(accent)
            .with_animation("fade", Animation::new(std::time::Duration::from_millis(1800)), |d, t| {
                d.opacity(reveal_opacity(t))
            }),
    )
}

fn reveal_opacity(progress: f32) -> f32 {
    0.18 * (1. - ((progress - 0.25) / 0.75).clamp(0., 1.))
}

fn collecting() -> bool {
    COLLECT.with(|c| c.borrow().is_some())
}

/// Notes a setting's texts (the card and row builders call it; a no-op outside a search).
fn note_setting(title: &str, desc: Option<&str>) {
    COLLECT.with(|c| {
        if let Some(list) = c.borrow_mut().as_mut() {
            let (page, expander) = COLLECT_AT.with(|a| a.get());
            list.push(Found { title: title.to_string(), desc: desc.map(str::to_string), page, expander });
        }
    });
}

/// The settings whose title or description has every word of `query` (case-insensitive).
fn matching(all: Vec<Found>, query: &str) -> Vec<Found> {
    let words: Vec<String> = query.split_whitespace().map(rf_core::entry::fold_case).collect();
    let mut seen = HashSet::new();
    all.into_iter()
        .filter(|f| {
            let text = rf_core::entry::fold_case(&format!("{} {}", f.title, f.desc.as_deref().unwrap_or("")));
            !words.is_empty() && words.iter().all(|w| text.contains(w.as_str()))
        })
        // (a setting drawn twice on a page is one result)
        .filter(|f| seen.insert((f.title.clone(), f.page as u8)))
        .collect()
}

/// Every setting of every page: the pages are built once with the builders noting their texts.
fn collect(p: &Palette, s: &Settings, cx: &mut App) -> Vec<Found> {
    COLLECT.with(|c| *c.borrow_mut() = Some(Vec::new()));
    for (page, _, _) in PAGES {
        if !page_available(page) {
            continue;
        }
        COLLECT_AT.with(|a| a.set((page, None)));
        let _ = build_page(page, p, s, cx);
    }
    COLLECT.with(|c| c.borrow_mut().take()).unwrap_or_default()
}

/// A page that only the Windows build has (the dock, the desktop it draws, the speed test and the folder organizer): said in one
/// line rather than showing switches that do nothing. The page list leaves these pages out on other platforms; this is what a
/// direct link (for example a launch argument) shows.
fn not_on_mac(p: &Palette) -> Vec<AnyElement> {
    vec![
        v_flex()
            .p_6()
            .child(div().text_sm().text_color(p.text_secondary).child(t!("Bu sayfa Windows'a özgüdür; macOS sürümünde yok.")))
            .into_any_element(),
    ]
}

fn build_page(page: Page, p: &Palette, s: &Settings, cx: &mut App) -> Vec<AnyElement> {
    match page {
        Page::General => general(p, s, cx),
        Page::Appearance => appearance(p, s, cx),
        Page::MacEverything => maceverything_cards(p, s, cx),
        Page::Layout => layout(p, s, cx),
        Page::Files => files(p, s, cx),
        Page::Actions => actions(p, cx),
        Page::Tags => tags(p, cx),
        Page::Look => look(p, s, cx),
        Page::Dev => dev(p, s, cx),
        Page::Advanced => advanced(p, s, cx),
        Page::About => about(p, cx),
    }
}

pub fn open_page(page: Page, cx: &mut App) {
    if page != Page::MacEverything {
        crate::quick_search::cancel_capture(cx);
    }
    let u = ui(cx);
    u.reveal = None;
    u.reveal_pending = false;
    if u.page != page {
        u.page = page;
        u.scroll_gen = u.scroll_gen.wrapping_add(1);
        u.scroll = ScrollHandle::new();
    }
}

// ---------------------------------------------------------------- controls

/// A Windows 11 switch with its state word ("Açık"/"Kapalı") on the left. Over glass the track and the thumb are the liquid ones
/// (`liquid::switch_track`); the word and the click are the same.
pub(crate) fn switch(id: impl Into<ElementId>, p: &Palette, on: bool, toggle: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    let id: ElementId = id.into();
    let track: AnyElement = if p.liquid {
        crate::liquid::switch_track(id, p, on, false, toggle)
    } else {
        let knob = if on { p.accent_text } else { p.text_secondary };
        let (progress, sliding) = crate::liquid::switch_position(&id, on);
        h_flex()
            .id(id.clone())
            .relative()
            .w(px(40.))
            .h(px(20.))
            .px(px(3.))
            .items_center()
            .rounded_full()
            .border_1()
            // Tab reaches the switch, Enter / Space flips it
            .tab_index(0)
            .when(on, |d| d.bg(p.accent).border_color(p.accent))
            .when(!on, |d| d.border_color(p.text_secondary).hover(|s| s.bg(p.hover)))
            .child(div().ml(px(20.0 * progress)).size(px(12.)).rounded_full().bg(knob))
            .when(sliding, |d| {
                d.child(canvas(
                    |_, window, _| window.request_animation_frame(),
                    |_, _, _, _| {},
                ).absolute().top_0().left_0().size_full())
            })
            .on_click(move |_, window, cx| {
                crate::liquid::keep_switch_position(&id, on);
                toggle(window, cx);
            })
            .into_any_element()
    };
    h_flex()
        .gap_3()
        .items_center()
        .child(div().text_sm().text_color(p.text_secondary).child(if on { t!("Açık") } else { t!("Kapalı") }))
        .child(track)
        .into_any_element()
}

/// Switch bound to a boolean setting.
pub(crate) fn sw(id: &'static str, p: &Palette, on: bool, set: fn(&mut Settings, bool)) -> AnyElement {
    switch(id, p, on, move |_, cx| settings::update(cx, |s| set(s, !on)))
}

/// A button showing the current value; clicking opens the choices in our menu.
pub(crate) fn dropdown<T: Copy + PartialEq + 'static>(id: &'static str, p: &Palette, current: T, options: Vec<(T, String)>, set: fn(&mut Settings, T)) -> AnyElement {
    let label = options.iter().find(|(v, _)| *v == current).map(|(_, l)| l.clone()).unwrap_or_default();
    select_box(id, p, label, move |_| {
        options.iter().map(|(v, l)| {
            let v = *v;
            Choice::new(l.clone(), v == current, move |_, cx| settings::update(cx, |s| set(s, v)))
        }).collect()
    })
}

pub(crate) fn button(id: impl Into<ElementId>, p: &Palette, label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    div()
        .id(id)
        .h(px(32.))
        .px_4()
        .flex()
        .items_center()
        .rounded(theme::RADIUS_SM)
        .bg(p.hover)
        .text_sm()
        .cursor_pointer()
        // Tab reaches the button, Enter / Space presses it
        .tab_index(0)
        .hover(|s| s.bg(p.pressed))
        .active(|s| s.opacity(0.8))
        .child(label.into())
        .on_click(move |_, window, cx| run(window, cx))
        .into_any_element()
}

// ---------------------------------------------------------------- layout pieces

/// The shortcut hints a few rows show. On macOS the native Command/Control conventions are the ones the app binds; the
/// Explorer-style Ctrl keys still work, but a Windows hint would be the wrong thing to teach there.

/// The narrowest a setting's words (its title and the line under it) are drawn, logical px.
///
/// WHY (the user, with two pictures of the General page in a narrow window: "uygulamada çok yerde responsive problemi var", "şuraya
/// bak. böyle olur mu hiç?"). A setting's row was: picture, words, control, side by side, and the words were what gave way: the
/// control kept its width (a list is never narrower than 180 px), so in a narrow window the words were pressed into a column one
/// letter wide and a title stood letter under letter. Now the words never go under this width. When the row has no room for the words
/// and the control side by side, the CONTROL goes to a line of its own under them ([`beside`]), as a form does on a narrow page.
pub(crate) const WORDS_MIN: f32 = 120.0;

/// A setting's control, placed after its words: it keeps its own width, stays at the right end, and wraps to a line of its own when
/// the row is too narrow for both (the row is a wrapping one). It is never wider than the row.
pub(crate) fn beside(control: AnyElement) -> Div {
    h_flex().flex_shrink_0().max_w_full().ml_auto().child(control)
}

pub(crate) fn card_body(p: &Palette, icon: L, title: SharedString, desc: Option<SharedString>, control: Option<AnyElement>) -> Div {
    card_body_with_icon(p, crate::material_icons::render(icon, px(18.), p.text), title, desc, control)
}

fn card_body_with_icon(p: &Palette, icon: AnyElement, title: SharedString, desc: Option<SharedString>, control: Option<AnyElement>) -> Div {
    note_setting(&title, desc.as_deref());
    let target_title = title.clone();
    h_flex()
        .min_h(px(64.))
        .px_4()
        .py_3()
        .gap_x_4()
        .gap_y_2()
        .items_center()
        .flex_wrap()
        .child(
            // (the picture and the words stay together: it is the control that wraps)
            h_flex()
                .flex_1()
                .min_w(px(WORDS_MIN + 34.))
                .gap_4()
                .items_center()
                .child(icon)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_sm().child(title))
                        .children(desc.map(|d| div().text_xs().text_color(p.text_secondary).child(d))),
                ),
        )
        .children(control.map(beside))
        .map(|row| reveal_setting(row, &target_title, p))
}

pub(crate) fn shell(p: &Palette) -> Div {
    v_flex().w_full().rounded(theme::RADIUS).bg(p.hover)
}

/// One setting row.
pub(crate) fn card(p: &Palette, icon: L, title: &str, desc: Option<&str>, control: AnyElement) -> AnyElement {
    shell(p)
        .child(card_body(p, icon, title.to_string().into(), desc.map(|d| d.to_string().into()), Some(control)))
        .into_any_element()
}

/// A card that opens to show `children` (state kept per `key`).
fn expander(key: &'static str, p: &Palette, icon: L, title: &str, desc: Option<&str>, control: Option<AnyElement>, children: impl FnOnce() -> Vec<AnyElement>, cx: &mut App) -> AnyElement {
    let open = ui(cx).open.contains(key);
    let chevron = div()
        .id(SharedString::from(format!("exp-chev-{key}")))
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(theme::RADIUS_SM)
        .hover(|s| s.bg(p.pressed))
        .child(crate::material_icons::render(if open { L::ChevronUp } else { L::ChevronDown }, px(16.), p.text_secondary))
        .on_click(move |_, window, cx| {
            let u = ui(cx);
            if u.open.remove(key) {
                u.exp_anim.remove(key);
            } else {
                u.open.insert(key);
                u.exp_gen = u.exp_gen.wrapping_add(1);
                let g = u.exp_gen;
                u.exp_anim.insert(key, g);
            }
            window.refresh();
        });
    let header_control = h_flex().gap_2().items_center().children(control).child(chevron).into_any_element();
    let body = card_body(p, icon, title.to_string().into(), desc.map(|d| d.to_string().into()), Some(header_control));
    // (a search looks inside closed expanders too)
    let kids = if open || collecting() {
        let at = COLLECT_AT.with(|a| a.get());
        COLLECT_AT.with(|a| a.set((at.0, Some(key))));
        let kids = children();
        COLLECT_AT.with(|a| a.set(at));
        Some(kids)
    } else {
        None
    };
    let anim_gen = if open && crate::settings::animations() {
        ui(cx).exp_anim.get(key).copied()
    } else {
        None
    };
    shell(p)
        .child(body)
        .when_some(kids.filter(|_| open), |d, kids| {
            let content = v_flex().py_1().children(kids);
            match anim_gen {
                Some(g) => d.child(
                    content.with_animation(
                        ("exp-open", g as usize),
                        Animation::new(std::time::Duration::from_millis(160)).with_easing(ease_out_quint()),
                        |el, t| el.opacity(t).mt(px(-6. * (1. - t))),
                    ),
                ),
                None => d.child(content),
            }
        })
        .into_any_element()
}

/// A child row inside an expander (no icon, indented like Files).
fn sub(p: &Palette, title: &str, desc: Option<&str>, control: AnyElement) -> AnyElement {
    note_setting(title, desc);
    h_flex()
        .min_h(px(48.))
        .pl(px(56.))
        .pr_4()
        .py_2()
        .gap_x_4()
        .gap_y_2()
        .items_center()
        .flex_wrap()
        .child(
            v_flex()
                .flex_1()
                .min_w(px(WORDS_MIN))
                .child(div().text_sm().child(title.to_string()))
                .children(desc.map(|d| div().text_xs().text_color(p.text_secondary).child(d.to_string()))),
        )
        .child(beside(control))
        .map(|row| reveal_setting(row, title, p))
        .into_any_element()
}

pub(crate) fn section(p: &Palette, title: &str) -> AnyElement {
    div().pt_5().pb_1().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title.to_string()).into_any_element()
}

fn link_row(p: &Palette, id: &'static str, icon: L, title: &str, desc: Option<&str>, run: impl Fn(&mut Window, &mut App) + 'static) -> AnyElement {
    shell(p)
        .id(id)
        .hover(|s| s.bg(p.pressed))
        .on_click(move |_, window, cx| run(window, cx))
        .child(card_body(
            p,
            icon,
            title.to_string().into(),
            desc.map(|d| d.to_string().into()),
            Some(crate::material_icons::render(L::SquareArrowOutUpRight, px(15.), p.text_secondary)),
        ))
        .into_any_element()
}

fn credit_row(p: &Palette, id: &'static str, title: &str, url: &'static str, image: Option<std::sync::Arc<RenderImage>>) -> AnyElement {
    let icon = div().size(px(18.)).flex_shrink_0().child(match image {
        Some(image) => gpui_kit::img(image).size(px(18.)).object_fit(ObjectFit::Contain).into_any_element(),
        None => crate::material_icons::render(L::Globe, px(18.), p.text),
    }).into_any_element();
    shell(p)
        .id(id)
        .hover(|s| s.bg(p.pressed))
        .on_click(move |_, _, _| open_url(url))
        .child(card_body_with_icon(p, icon, title.to_owned().into(), None,
            Some(crate::material_icons::render(L::SquareArrowOutUpRight, px(15.), p.text_secondary))))
        .into_any_element()
}

fn credit_png(data: &[u8]) -> Option<std::sync::Arc<RenderImage>> {
    let image = image::load_from_memory_with_format(data, image::ImageFormat::Png).ok()?;
    let mut pixels = image.thumbnail(72, 72).into_rgba8();
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(std::sync::Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
}

// ---------------------------------------------------------------- page

/// `lens_owner`: this page owns the window's settings lens (see `FolderView::lens_owner`); only then is the selected entry glass.
pub fn render(p: &Palette, window: &mut Window, cx: &mut App, lens_owner: bool) -> AnyElement {
    // Settings controls keep focus/selection accents without neutral outline boxes.
    let mut settings_palette = p.clone();
    settings_palette.border = transparent_black();
    let p = &settings_palette;
    use gpui_kit::component::input::{Input, InputState};
    let page = ui(cx).page;
    let s = cx.global::<Settings>().clone();
    let search = match ui(cx).search.clone() {
        Some(e) => e,
        None => {
            let e = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Ayarlarda ara")));
            // typing redraws the page (the box is not part of a view of its own)
            cx.observe(&e, |_, cx| cx.refresh_windows()).detach();
            ui(cx).search = Some(e.clone());
            e
        }
    };
    let query = search.read(cx).value().trim().to_string();
    // In a narrow pane the list of pages is a strip of icons (each with its name as a tip), so that the settings keep a readable
    // width; the title and the search box are the full list's.
    let strip = nav_is_strip(ui(cx).pane_w);
    // (scrolls: the pages need more than the 420 px the window may be as low as)
    let mut nav = v_flex().id("settings-nav").w(px(if strip { NAV_STRIP_W } else { NAV_W })).flex_shrink_0().h_full().overflow_y_scroll().px_3().pt_5().gap_0p5();
    if !strip {
        nav = nav.child(div().px_2().pb_3().text_xl().font_weight(FontWeight::SEMIBOLD).child(t!("Ayarlar"))).child(
            h_flex()
                .h(px(32.))
                .mb_2()
                .px_2()
                .gap_1()
                .items_center()
                .rounded(theme::RADIUS_SM)
                .bg(p.hover)
                .child(crate::material_icons::render(L::Search, px(15.), p.text_secondary))
                .child(Input::new(&search).appearance(false).cleanable(true)),
        );
    }
    // Over glass the selected entry is a lens the engine draws behind the scene (slot 1): no fill and no accent bar, a probe that
    // reports the row's place on every paint instead. The page is only built for the active tab; the workspace names the one pane that
    // owns the lens and takes the lens out when no pane does.
    let lens = lens_owner && crate::glass::shown(crate::look::window::hwnd_of(window));
    thread_local! {
        static NAV_PILL: std::cell::Cell<(Option<usize>, f32, u64)> = const { std::cell::Cell::new((None, 0.0, 0)) };
    }
    let active_ix = PAGES.iter().copied().filter(|(pg, _, _)| page_available(*pg)).position(|(pg, _, _)| pg == page);
    let (pill_delta, pill_serial) = NAV_PILL.with(|cell| {
        let (last, mut delta, mut serial) = cell.get();
        if last != active_ix {
            delta = match (last, active_ix) {
                (Some(old), Some(new)) if (old as isize - new as isize).abs() <= 20 => (old as f32 - new as f32) * 38.0,
                _ => 0.0,
            };
            serial = serial.wrapping_add(1);
            cell.set((active_ix, delta, serial));
        }
        (delta, serial)
    });
    let anim_on = crate::settings::animations();
    for (i, (pg, icon, label)) in PAGES.iter().copied().filter(|(pg, _, _)| page_available(*pg)).enumerate() {
        let on = pg == page;
        nav = nav.child(
            h_flex()
                .id(("set-nav", i))
                .h(px(36.))
                .when(!strip, |d| d.px_3())
                .when(strip, |d| {
                    let tip: SharedString = crate::i18n::t(label).into();
                    d.justify_center().tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                })
                .gap_3()
                .items_center()
                .relative()
                .rounded(theme::RADIUS_SM)
                .text_sm()
                .when(on && !lens, |d| {
                    let pill = if anim_on {
                        theme::selection_pill_fluent(p, ("set-pill", pill_serial), pill_delta)
                    } else {
                        theme::selection_pill(p).into_any_element()
                    };
                    d.bg(p.selection).child(pill)
                })
                .when(on && lens && crate::glass::lens_phase(crate::look::window::hwnd_of(window), crate::glass::SLOT_SETTINGS) != crate::glass::LensPhase::Rest, |d| {
                    d.child(crate::glass::lens_stand_in(p.dark, 36.))
                })
                .when(on && lens, |d| d.child(crate::glass::lens_probe(crate::glass::SLOT_SETTINGS, crate::glass::key_of(&i))))
                .when(!on, |d| d.hover(|s| s.bg(p.hover)))
                .child(crate::material_icons::render(icon, px(17.), if on { p.accent } else { p.text_secondary }))
                .when(!strip, |d| d.child(h_flex().gap_2().items_center().child(crate::i18n::t(label)).when(experimental(pg), |d| d.child(experimental_pill(p)))))
                .on_click({
                    let search = search.clone();
                    move |_, window, cx| {
                        open_page(pg, cx);
                        // (a page picked by hand ends the search)
                        search.update(cx, |s, cx| s.set_value("", window, cx));
                        window.refresh();
                    }
                }),
        );
    }
    let (title, body): (String, Vec<AnyElement>) = if query.is_empty() {
        DRAW_REVEAL.with(|r| *r.borrow_mut() = ui(cx).reveal.clone());
        let body = build_page(page, p, &s, cx);
        DRAW_REVEAL.with(|r| *r.borrow_mut() = None);
        let u = ui(cx);
        if std::mem::take(&mut u.reveal_pending) && let Some(reveal) = u.reveal.clone() {
            reveal.anchor.scroll_to(window, cx);
        }
        (PAGES.iter().find(|x| x.0 == page).map(|x| page_title(x.0, crate::i18n::t(x.2))).unwrap_or_default(), body)
    } else {
        let found = matching(collect(p, &s, cx), &query);
        let mut rows: Vec<AnyElement> = Vec::new();
        if found.is_empty() {
            rows.push(div().py_4().text_sm().text_color(p.text_secondary).child(t!("Eşleşen ayar yok")).into_any_element());
        }
        for (i, f) in found.into_iter().enumerate() {
            let (pg, key) = (f.page, f.expander);
            let page_label = PAGES.iter().find(|x| x.0 == pg).map(|x| crate::i18n::t(x.2)).unwrap_or_default();
            let search = search.clone();
            let target_title = f.title.clone();
            rows.push(
                shell(p)
                    .id(("set-found", i))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.pressed))
                    .on_click(move |_, window, cx| {
                        open_page(pg, cx);
                        if let Some(k) = key {
                            ui(cx).open.insert(k);
                        }
                        let u = ui(cx);
                        u.reveal_gen = u.reveal_gen.wrapping_add(1);
                        u.reveal = Some(SettingReveal { title: target_title.clone(), anchor: ScrollAnchor::for_handle(u.scroll.clone()), generation: u.reveal_gen });
                        u.reveal_pending = true;
                        search.update(cx, |s, cx| s.set_value("", window, cx));
                        window.refresh();
                    })
                    .child(
                        h_flex()
                            .min_h(px(52.))
                            .px_4()
                            .py_2()
                            .gap_4()
                            .items_center()
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_0p5()
                                    .child(div().text_sm().child(f.title))
                                    .children(f.desc.map(|d| div().text_xs().text_color(p.text_secondary).child(d))),
                            )
                            .child(div().flex_shrink_0().text_xs().text_color(p.text_secondary).child(page_label))
                            .child(crate::material_icons::render(L::ChevronRight, px(15.), p.text_secondary)),
                    )
                    .into_any_element(),
            );
        }
        (t!("Arama sonuçları").to_string(), rows)
    };
    h_flex()
        .size_full()
        .relative()
        // (the pane's own width, measured at paint: when it crosses the limit the pane is drawn again with the other form of the list)
        .child(
            canvas(
                move |bounds, _, cx| {
                    let w = f32::from(bounds.size.width);
                    let u = ui(cx);
                    if (u.pane_w - w).abs() > 0.5 {
                        let was = nav_is_strip(u.pane_w);
                        u.pane_w = w;
                        if nav_is_strip(w) != was {
                            // (after this paint: a window that is being drawn does not take a request to be drawn again)
                            cx.defer(|cx| cx.refresh_windows());
                        }
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .child(nav)
        .child(
            // A new page (and returning to an earlier one) starts at the top: the scroll
            // container's id carries the page generation, so it cannot inherit the offset.
            div().id(("settings-page", ui(cx).scroll_gen as usize)).flex_1().min_w_0().h_full().overflow_y_scroll().track_scroll(&ui(cx).scroll).child(
                v_flex()
                    .w_full()
                    .max_w(px(980.))
                    .px_6()
                    .pt_5()
                    .pb_8()
                    .gap_2()
                    .child(div().pb_2().text_xl().font_weight(FontWeight::SEMIBOLD).child(title))
                    .children(body),
            ),
        )
        .into_any_element()
}

/// MacEverything search integration settings.
fn maceverything_cards(p: &Palette, s: &Settings, cx: &mut App) -> Vec<AnyElement> {
    vec![
        card(
            p,
            L::Search,
            "启用此功能",
            None,
            sw("me-enabled", p, s.mac_everything_enabled, |s, v| s.mac_everything_enabled = v),
        ),
        {
            const PRESETS: [(&str, &str); 4] = [
                ("alt-space", "Option + Space"),
                ("ctrl-space", "Control + Space"),
                ("cmd-shift-space", "Cmd + Shift + Space"),
                ("alt-shift-space", "Option + Shift + Space"),
            ];
            let cap = crate::quick_search::capture_ui_state(cx);
            let cur_keys = s.quick_search_keys.clone();
            let over_limit = cap.capturing && cap.held_count >= rf_mac::hotkey::MAX_KEYS;
            let recorder_label: String = if cap.capturing {
                if cap.held_count > 0 {
                    let mods = crate::quick_search::format_modifiers(&cap.held_modifiers);
                    if over_limit {
                        format!("{mods}（超出上限）")
                    } else {
                        format!("{mods} + …")
                    }
                } else {
                    "请按下快捷键…".to_string()
                }
            } else {
                crate::quick_search::pretty_shortcut(&cur_keys)
            };
            let is_default = cur_keys.eq_ignore_ascii_case(crate::quick_search::DEFAULT_HOTKEY);
            let (rec_bg, rec_border, rec_text) = if cap.capturing && (over_limit || cap.error.is_some()) {
                (p.danger.opacity(0.12), p.danger, p.danger)
            } else if cap.capturing {
                (p.selection, p.accent, p.accent)
            } else if cap.error.is_some() {
                (p.content_bg, p.danger, p.text)
            } else {
                (p.content_bg, p.text_tertiary.opacity(0.35), p.text)
            };
            let preset_cur = cur_keys.clone();
            let presets_box = div().w(px(96.)).child(select_box_fill(
                "me-hotkey",
                p,
                "预设",
                32.,
                move |_| {
                    let mut choices: Vec<Choice> = PRESETS
                        .iter()
                        .map(|(keys, label)| {
                            let keys_str = *keys;
                            Choice::new(*label, preset_cur.eq_ignore_ascii_case(keys_str), move |_, cx| {
                                crate::quick_search::apply_preset(keys_str, cx);
                            })
                        })
                        .collect();
                    choices.push(Choice::new("自定义快捷键…", false, |window, cx| {
                        crate::quick_search::start_capture(window, cx);
                    }));
                    choices
                },
            ));
            let control = h_flex()
                .gap_2()
                .items_center()
                .flex_wrap()
                .child(
                    h_flex()
                        .id("me-hotkey-recorder")
                        .track_focus(&cap.focus)
                        .h(px(32.))
                        .min_w(px(164.))
                        .px_3()
                        .gap_1p5()
                        .items_center()
                        .justify_center()
                        .rounded(theme::RADIUS_SM)
                        .bg(rec_bg)
                        .border_1()
                        .border_color(rec_border)
                        .text_sm()
                        .text_color(rec_text)
                        .cursor_pointer()
                        .when(!cap.capturing, |d| d.hover(|s| s.bg(p.pressed)))
                        .on_modifiers_changed(|ev, window, cx| {
                            crate::quick_search::on_capture_modifiers(ev, window, cx);
                        })
                        .on_click(|_, window, cx| {
                            crate::quick_search::toggle_capture(window, cx);
                        })
                        .child(recorder_label),
                )
                .child(presets_box)
                .when(!is_default && !cap.capturing, |row| {
                    row.child(
                        div()
                            .id("me-hotkey-reset")
                            .h(px(32.))
                            .px_2()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme::RADIUS_SM)
                            .bg(p.hover)
                            .text_color(p.text_secondary)
                            .cursor_pointer()
                            .hover(|s| s.bg(p.pressed).text_color(p.text))
                            .tooltip(|w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new("恢复默认 (Option + Space)").build(w, cx)
                            })
                            .on_click(|_, _, cx| {
                                crate::quick_search::apply_preset(crate::quick_search::DEFAULT_HOTKEY, cx);
                            })
                            .child(crate::material_icons::render(L::RotateCcw, px(15.), p.text_secondary)),
                    )
                })
                .into_any_element();
            shell(p)
                .child(card_body(
                    p,
                    L::Keyboard,
                    "搜索框唤醒".into(),
                    None,
                    Some(control),
                ))
                .when_some(cap.error, |card, msg| {
                    card.child(
                        h_flex()
                            .pl(px(50.))
                            .pr_4()
                            .pb_3()
                            .gap_1p5()
                            .items_center()
                            .text_xs()
                            .text_color(p.danger)
                            .child(crate::material_icons::render(L::CircleAlert, px(14.), p.danger))
                            .child(msg),
                    )
                })
                .into_any_element()
        },
        card(
            p,
            L::Zap,
            "Trigram 三元组索引加速",
            None,
            sw("me-trigram", p, s.mac_everything_trigram, |s, v| s.mac_everything_trigram = v),
        ),
        card(
            p,
            L::ListFilter,
            "最大返回结果数",
            None,
            dropdown(
                "me-limit",
                p,
                s.mac_everything_limit,
                vec![(30, "30".into()), (60, "60".into()), (100, "100".into()), (200, "200".into())],
                |s, v| s.mac_everything_limit = v,
            ),
        ),
        {
            let pp = *p;
            let (case_s, regex_s, ww_s, wfn_s) = (
                s.mac_everything_case_sensitive,
                s.mac_everything_regex,
                s.mac_everything_whole_word,
                s.mac_everything_match_filename,
            );
            expander(
                "me-options",
                p,
                L::SlidersHorizontal,
                "默认搜索匹配选项",
                None,
                None,
                move || {
                    vec![
                        sub(&pp, "区分大小写 (case:)", None, switch("me-case", &pp, case_s, move |_, cx| {
                            settings::update(cx, |s| s.mac_everything_case_sensitive = !case_s)
                        })),
                        sub(&pp, "正则表达式 (regex:)", None, switch("me-regex", &pp, regex_s, move |_, cx| {
                            settings::update(cx, |s| {
                                s.mac_everything_regex = !regex_s;
                                if s.mac_everything_regex {
                                    s.mac_everything_whole_word = false;
                                    s.mac_everything_match_filename = false;
                                }
                            })
                        })),
                        sub(&pp, "全词匹配 (ww:)", None, switch("me-ww", &pp, ww_s, move |_, cx| {
                            settings::update(cx, |s| {
                                s.mac_everything_whole_word = !ww_s;
                                if s.mac_everything_whole_word {
                                    s.mac_everything_regex = false;
                                    s.mac_everything_match_filename = false;
                                }
                            })
                        })),
                        sub(&pp, "全字匹配文件名 (wfn:)", None, switch("me-wfn", &pp, wfn_s, move |_, cx| {
                            settings::update(cx, |s| {
                                s.mac_everything_match_filename = !wfn_s;
                                if s.mac_everything_match_filename {
                                    s.mac_everything_regex = false;
                                    s.mac_everything_whole_word = false;
                                }
                            })
                        })),
                    ]
                },
                cx,
            )
        },
        {
            let pp = *p;
            let excluded = s.mac_everything_excluded.clone();
            const PRESETS: [(&str, &str); 10] = [
                ("/System", "系统核心"),
                ("/Library", "系统资源库"),
                ("/usr", "Unix 工具"),
                ("/bin", "系统命令"),
                ("/sbin", "系统管理命令"),
                ("/private/etc", "系统配置"),
                ("/private/var", "系统运行数据"),
                ("/private/tmp", "临时文件"),
                ("/opt", "可选软件包"),
                ("/cores", "核心转储"),
            ];
            expander(
                "me-scope",
                p,
                L::FolderMinus,
                "不检索的目录",
                None,
                None,
                move || {
                    PRESETS
                        .iter()
                        .enumerate()
                        .map(|(i, (dir, title))| {
                            let on = excluded.iter().any(|x| x == dir);
                            let d = (*dir).to_string();
                            sub(
                                &pp,
                                &format!("{title} ({dir})"),
                                None,
                                switch(("me-excl", i), &pp, on, move |_, cx| {
                                    let d = d.clone();
                                    settings::update(cx, move |s| {
                                        if on {
                                            s.mac_everything_excluded.retain(|x| x != &d);
                                        } else if !s.mac_everything_excluded.contains(&d) {
                                            s.mac_everything_excluded.push(d);
                                        }
                                    });
                                }),
                            )
                        })
                        .collect()
                },
                cx,
            )
        },
        card(
            p,
            L::RefreshCw,
            "重建 MacEverything 全盘索引",
            None,
            button("me-rebuild", p, "重建索引", |_, cx| {
                cx.background_spawn(async {
                    let _ = crate::maceverything::rebuild_index();
                })
                .detach();
            }),
        ),
        card(
            p,
            L::FileText,
            "重建全文内容索引",
            None,
            button("me-rebuild-content", p, "重建内容索引", |_, cx| {
                cx.background_spawn(async {
                    let _ = crate::maceverything::rebuild_content_index();
                })
                .detach();
            }),
        ),
        {
            static MCP_COPIED_AT: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
            let pp = *p;
            let mcp_on = s.mac_everything_mcp_enabled;
            let me_on = s.mac_everything_enabled;
            let port = if s.mac_everything_port == 0 {
                crate::maceverything::DEFAULT_PORT
            } else {
                s.mac_everything_port
            };
            let status_sub: String = if !me_on || !mcp_on {
                "未启用".into()
            } else if rf_everything::is_loaded() {
                format!("端口：127.0.0.1:{port}")
            } else {
                "正在启动".into()
            };
            let copied = MCP_COPIED_AT
                .lock()
                .ok()
                .and_then(|g| *g)
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(2));
            let copy_label = if copied { "已复制" } else { "复制 JSON" };
            expander(
                "me-mcp",
                p,
                L::Plug,
                "MCP 连接器",
                Some("向 Claude、Cursor、Codex、AGY、DSH 等工具暴露本地文件搜索"),
                Some(switch("me-mcp-toggle", p, mcp_on, move |_, cx| {
                    settings::update(cx, |s| s.mac_everything_mcp_enabled = !mcp_on);
                })),
                move || {
                    vec![
                        sub(&pp, "本地服务状态", Some(status_sub.as_str()), div().into_any_element()),
                        sub(
                            &pp,
                            "客户端接入配置",
                            None,
                            button("me-mcp-copy", &pp, copy_label, |_, cx| {
                                let json = crate::maceverything::mcp_config_json();
                                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(json));
                                if let Ok(mut g) = MCP_COPIED_AT.lock() {
                                    *g = Some(std::time::Instant::now());
                                }
                                cx.refresh_windows();
                                cx.spawn(async |cx| {
                                    cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
                                    let _ = cx.update(|cx| cx.refresh_windows());
                                })
                                .detach();
                            }),
                        ),
                    ]
                },
                cx,
            )
        },
    ]
}

fn general(p: &Palette, s: &Settings, cx: &mut App) -> Vec<AnyElement> {
    let mut v = vec![
        card(
            p,
            L::Languages,
            t!("Dil"),
            None,
            dropdown(
                "lang",
                p,
                s.language,
                std::iter::once((Lang::System, t!("Sistem ayarını kullan").to_string()))
                    .chain(Lang::all().into_iter().map(|l| (l, l.native_name().to_string())))
                    .collect(),
                |s, v| s.language = v,
            ),
        ),
        card(
            p,
            L::CalendarClock,
            t!("Tarih biçimi"),
            None,
            dropdown(
                "datefmt",
                p,
                if s.date_format == DatePref::English { DatePref::English } else { DatePref::System },
                vec![
                    (DatePref::System, "yyyy/mm/dd hh:mm".into()),
                    (DatePref::English, "dd/mm, yyyy hh:mm".into()),
                ],
                |s, v| s.date_format = v,
            ),
        ),
    ];
    let startup_dd = dropdown(
        "startup",
        p,
        s.startup,
        vec![
            (StartupPref::Continue, t!("Kaldığınız yerden devam edin").into()),
            (StartupPref::NewTab, t!("Yeni sekme aç").into()),
            (StartupPref::Pages, t!("Belirli sayfaları aç").into()),
        ],
        |s, v| s.startup = v,
    );
    let pages = s.startup_pages.clone();
    let pp = *p;
    v.push(expander(
        "startup",
        p,
        L::Power,
        t!("Başlangıç ayarları"),
        None,
        Some(startup_dd),
        move || {
            let mut rows: Vec<AnyElement> = pages
                .iter()
                .enumerate()
                .map(|(i, page)| {
                    let shown = if page.is_empty() { t!("Gösterge paneli").to_string() } else { page.clone() };
                    sub(
                        &pp,
                        &shown,
                        None,
                        button(("sp-del", i), &pp, t!("Kaldır"), move |_, cx| settings::update(cx, |s| {
                            if i < s.startup_pages.len() {
                                s.startup_pages.remove(i);
                            }
                        })),
                    )
                })
                .collect();
            rows.push(sub(
                &pp,
                t!("Belirli sayfalar"),
                Some(t!("\"Belirli sayfaları aç\" seçiliyken açılır.")),
                button("sp-use", &pp, t!("Şu an açık sekmeleri kullan"), |_, cx| {
                    settings::update(cx, |s| {
                        s.startup_pages = s.session_tabs.clone();
                        s.startup = StartupPref::Pages;
                    })
                }),
            ));
            rows
        },
        cx,
    ));
    v.push(card(p, L::SquarePlus, t!("Her zaman yeni açılan sekmeye geç"), None, sw("focus-tab", p, s.focus_new_tab, |s, v| s.focus_new_tab = v)));

    v.push(section(p, t!("Çift bölme")));
    v.push(card(p, L::Columns2, t!("Yeni sekmeleri çift bölmeyle aç"), None, sw("dual-new", p, s.dual_pane_new_tabs, |s, v| s.dual_pane_new_tabs = v)));
    v.push(card(
        p,
        L::SquareSplitHorizontal,
        t!("Çift bölme yönü"),
        None,
        dropdown(
            "dual-dir",
            p,
            s.dual_pane_vertical,
            vec![(true, t!("Yan yana").into()), (false, t!("Alt alta").into())],
            |s, v| s.dual_pane_vertical = v,
        ),
    ));

    v.push(section(p, t!("Sağ tık menüsü")));
    let m = s.menu.clone();
    let pp = *p;
    v.push(expander(
        "ctx",
        p,
        L::SquareMenu,
        t!("Bağlam menüsü seçenekleri"),
        None,
        None,
        move || {
            type Set = fn(&mut Settings, bool);
            let rows: [(&str, bool, Set); 9] = [
                (t!("Yeni sekmede aç"), m.open_in_new_tab, |s, v| s.menu.open_in_new_tab = v),
                (t!("Yeni pencerede aç"), m.open_in_new_window, |s, v| s.menu.open_in_new_window = v),
                (t!("Öğe yolunu kopyala"), m.copy_path, |s, v| s.menu.copy_path = v),
                (t!("Kısayol oluştur"), m.create_shortcut, |s, v| s.menu.create_shortcut = v),
                (t!("Kenar çubuğuna sabitle"), m.pin, |s, v| s.menu.pin = v),
                (t!("Sıkıştır / Çıkar"), m.compress, |s, v| s.menu.compress = v),
                (t!("Etiketler"), m.tags, |s, v| s.menu.tags = v),
                (t!("Rafa ekle"), m.shelf, |s, v| s.menu.shelf = v),
                (t!("Terminalde aç"), m.terminal, |s, v| s.menu.terminal = v),
            ];
            rows.into_iter()
                .enumerate()
                .map(|(i, (label, on, set))| sub(&pp, label, None, switch(("ctx-sw", i), &pp, on, move |_, cx| settings::update(cx, |s| set(s, !on)))))
                .collect()
        },
        cx,
    ));
    v.extend(macos_cards(p, s, cx));
    v
}

fn macos_cards(p: &Palette, s: &Settings, cx: &mut App) -> Vec<AnyElement> {
    use crate::i18n::tx;
    use rf_mac::finder_replace::{self, Status};
    let enabled = s.finder_dock_redirect;
    let access = crate::background::full_disk_access(cx);
    let fda_granted = access == Some(true);
    let fda_desc = if access.is_none() {
        "…"
    } else if fda_granted {
        tx("已授予", "Granted")
    } else {
        tx("未授予", "Not granted")
    };
    let mut cards = vec![
        section(p, "macOS"),
        card(
            p,
            L::ShieldCheck,
            tx("Tam Disk Erişimi", "Full Disk Access"),
            Some(fda_desc),
            button(
                "full-disk-access",
                p,
                if fda_granted {
                    tx("Tam Disk Erişimi ayarları", "Full Disk Access settings")
                } else {
                    tx("Tam Disk Erişimi ver", "Grant Full Disk Access")
                },
                |_, _| rf_mac::open_full_disk_access_settings(),
            ),
        ),
        if cfg!(debug_assertions) {
            card(p, L::FolderOpen, tx("Finder Dock tümleştirmesi", "Finder Dock integration"),
                Some(tx("Finder Dock tümleştirmesi, kararlı Brysk uygulaması tarafından yönetilir.", "Finder Dock integration is handled by the release app.")),
                div().into_any_element())
        } else {
            card(p, L::FolderOpen, tx("Finder Dock simgesinden Brysk'ı aç", "Open Brysk from the Finder Dock icon"),
            Some(tx("Küçük bir arka plan yardımcısı, Brysk kapalıyken de Finder tıklamalarını yönlendirir. Erişilebilirlik izni gerekir. Sağ tık ve değiştirici tuşlarla tıklamalar Finder'da kalır.", "A small background helper opens Brysk from Finder clicks, even after Quit. Requires Accessibility access. Right-clicks and modified clicks keep their Finder behavior.")),
            switch("finder-dock-redirect", p, enabled, move |_, cx| settings::set_finder_dock_redirect(!enabled, cx)))
        },
    ];
    if enabled && !cfg!(debug_assertions) {
        let status = match finder_replace::status() {
            Status::Active => tx("Etkin. Finder'a tıklamak, Brysk'tan çıktıktan sonra da Brysk'ı açar.", "Active. Finder clicks open Brysk, including after Quit."),
            Status::NeedsAccessibility => tx("Sistem Ayarları → Gizlilik ve Güvenlik → Erişilebilirlik'te Brysk'a izin verin, ardından Brysk'a dönün.", "Allow Brysk in System Settings → Privacy & Security → Accessibility, then return to Brysk."),
            Status::TapUnavailable => tx("Finder tıklama erişimi başlatılamadı. Erişilebilirlik iznini ve gerekirse Giriş İzleme'yi denetleyip Brysk'a dönün. Finder tıklamaları değiştirilmez.", "Finder click access could not start. Check Accessibility and, if needed, Input Monitoring, then return to Brysk. Finder clicks pass through."),
            Status::AppUnavailable => tx("Brysk kullanılamıyor veya konumu değişti. Finder tıklamaları normale döndü. Brysk'ı kurulu konumundan yeniden açın.", "Brysk is unavailable or its location changed. Finder clicks have been restored. Reopen Brysk from its installed location."),
            Status::NeedsBackgroundApproval => tx("Sistem Ayarları'nda Brysk'ın arka plan etkinliğine izin verin.", "Allow Brysk’s background activity in System Settings."),
            Status::Off | Status::Starting => tx("Başlatılıyor…", "Starting…"),
        };
        cards.push(card(p, L::ShieldCheck, tx("Finder tıklama erişimi", "Finder click access"), Some(status),
            button("finder-accessibility", p, if finder_replace::status() == Status::NeedsBackgroundApproval { tx("Arka plan etkinliği", "Background Activity") } else { tx("Erişilebilirlik ayarları", "Accessibility settings") }, |_, _| {
                if finder_replace::status() == Status::NeedsBackgroundApproval { finder_replace::open_background_settings(); }
                else {
                    finder_replace::request_permission();
                    open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
                }
            })));
    }
    cards.push(card(p, L::PanelTop, tx("Menü çubuğu simgesini göster", "Show menu-bar icon"),
        None,
        sw("menu-bar-icon", p, s.show_menu_bar_icon, |s, v| s.show_menu_bar_icon = v)));
    cards
}

/// Background tint presets (Files' "Background color").
/// The background material card. While Glass is in use (chosen, or forced for this run) a note under it says what the material
/// costs; if the engine gave up on a window, another note says why that window is on Mica.
/// The letter of a drive's root ("V:" or "V:\"), in capitals; `None` for any other path.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn drive_letter(path: &std::path::Path) -> Option<char> {
    let s = path.to_string_lossy();
    let rest = s.strip_suffix(['\\', '/']).unwrap_or(&s);
    let mut c = rest.chars();
    match (c.next(), c.next(), c.next()) {
        (Some(l), Some(':'), None) if l.is_ascii_alphabetic() => Some(l.to_ascii_uppercase()),
        _ => None,
    }
}

/// Hides a drive from the lists of places, or shows it again: the setting's letters, each once, in order.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn set_drive_hidden(s: &mut Settings, letter: char, hide: bool) {
    let mut mask = rf_mac::drives::mask_of_letters(&s.hidden_drives);
    if let Some(bit) = rf_mac::drives::letter_bit(letter) {
        if hide { mask |= bit } else { mask &= !bit }
    }
    s.hidden_drives = rf_mac::drives::letters_of_mask(mask).into_iter().map(String::from).collect();
}

/// The colours offered for the accent (Fluent's own set): blue, purple, magenta, red, orange, yellow, green, teal, grey.
pub(crate) const ACCENT_CHOICES: [u32; 9] = [0x0078D4, 0x8764B8, 0xE3008C, 0xE81123, 0xF7630C, 0xFFB900, 0x107C10, 0x00B7C3, 0x69797E];

/// What the accent setting holds after the user wrote a colour of their own: the colour as it is kept, or what to tell them.
pub(crate) fn accent_answer(text: &str) -> Result<String, String> {
    rf_mac::accent::parse_hex(text).map(rf_mac::accent::to_hex).ok_or_else(|| t!("Rengi #RRGGBB biçiminde yazın, örneğin #F7630C.").to_string())
}

/// The accent colour: Windows' own, one of a few, or any colour written as #RRGGBB.
fn accent_card(p: &Palette, s: &Settings) -> AnyElement {
    let current = rf_mac::accent::parse_hex(&s.accent_color);
    let chip = |id: &'static str, label: &'static str, on: bool, p: &Palette| {
        div()
            .id(id)
            .h(px(28.))
            .px_3()
            .flex()
            .items_center()
            .rounded(theme::RADIUS_SM)
            .border_1()
            .border_color(if on { p.accent } else { p.border })
            .bg(p.hover)
            .text_sm()
            .cursor_pointer()
            .hover(|d| d.bg(p.pressed))
            .child(label)
    };
    let system = t!("Sistem rengi");
    let mut row = h_flex().flex_wrap().gap_2().items_center().justify_end().child(chip("accent-windows", system, current.is_none(), p).on_click(|_, _, cx| settings::update(cx, |s| s.accent_color.clear())));
    for (i, c) in ACCENT_CHOICES.into_iter().enumerate() {
        let on = current == Some(c);
        row = row.child(
            div()
                .id(("accent-choice", i))
                .size(px(24.))
                .rounded_full()
                .bg(gpui_kit::rgb(c))
                .border_2()
                .border_color(if on { p.text } else { gpui_kit::transparent_black() })
                .cursor_pointer()
                .on_click(move |_, _, cx| settings::update(cx, move |s| s.accent_color = rf_mac::accent::to_hex(c))),
        );
    }
    let custom = current.is_some_and(|c| !ACCENT_CHOICES.contains(&c));
    let shown = s.accent_color.clone();
    row = row.child(chip("accent-own", t!("Kendi rengim…"), custom, p).on_click(move |_, window, cx| {
        crate::prompt::show(
            t!("Vurgu rengi"),
            Some(t!("Rengi #RRGGBB biçiminde yazın, örneğin #F7630C.").to_string()),
            Some((shown.clone(), "#F7630C".to_string())),
            vec![
                crate::prompt::Button::new(t!("Kaydet"), crate::prompt::Kind::Primary, |text, _, cx| {
                    let color = accent_answer(&text.unwrap_or_default())?;
                    settings::update(cx, move |s| s.accent_color = color);
                    Ok(())
                }),
                crate::prompt::Button::cancel(),
            ],
            window,
            cx,
        );
    }));
    card(
        p,
        L::Palette,
        t!("Vurgu rengi"),
        None,
        row.into_any_element(),
    )
}

fn backdrop_card(p: &Palette, s: &Settings) -> AnyElement {
    let choices = if crate::settings::materials_available() {
        vec![
            (BackdropPref::Acrylic, t!("Akrilik").into()),
            (BackdropPref::Solid, t!("Düz").into()),
        ]
    } else {
        vec![(BackdropPref::Solid, t!("Düz").into())]
    };
    let current = match s.backdrop_in_use() {
        BackdropPref::Solid => BackdropPref::Solid,
        _ => BackdropPref::Acrylic,
    };
    let control = dropdown("backdrop", p, current, choices, |s, v| s.backdrop = v);
    card(p, L::Layers, t!("Arka plan malzemesi"), None, control)
}

fn blur_strength_card(p: &Palette, s: &Settings) -> AnyElement {
    let strength = s.blur_strength.min(100);
    let ctrl = h_flex()
        .gap_2()
        .items_center()
        .child(button("blur-dec", p, "−", move |_, cx| {
            settings::update(cx, |s| s.blur_strength = s.blur_strength.saturating_sub(10));
        }))
        .child(div().w(px(44.)).text_center().text_sm().child(format!("{strength}%")))
        .child(button("blur-inc", p, "+", move |_, cx| {
            settings::update(cx, |s| s.blur_strength = (s.blur_strength.saturating_add(10)).min(100));
        }));
    card(p, L::SlidersHorizontal, crate::i18n::tx("Bulanıklık yoğunluğu", "Blur strength"), None, ctrl.into_any_element())
}

// ---------------------------------------------------------------- HyperGlass settings

/// The five HyperGlass values, in the order of the card. The number is also the slider's id.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hg {
    Frost,
    Tint,
    Refraction,
    Saturation,
    Surface,
}

impl Hg {
    const ALL: [Hg; 5] = [Hg::Frost, Hg::Tint, Hg::Refraction, Hg::Saturation, Hg::Surface];

    fn get(self, s: &Settings) -> u8 {
        match self {
            Hg::Frost => s.hg_frost,
            Hg::Tint => s.hg_tint,
            Hg::Refraction => s.hg_refraction,
            Hg::Saturation => s.hg_saturation,
            Hg::Surface => s.hg_surface,
        }
        .min(100)
    }

    fn set(self, s: &mut Settings, v: u8) {
        let v = v.min(100);
        match self {
            Hg::Frost => s.hg_frost = v,
            Hg::Tint => s.hg_tint = v,
            Hg::Refraction => s.hg_refraction = v,
            Hg::Saturation => s.hg_saturation = v,
            Hg::Surface => s.hg_surface = v,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Hg::Frost => t!("Bulanıklık"),
            Hg::Tint => t!("Ton"),
            Hg::Refraction => t!("Kenar kırılması"),
            Hg::Saturation => t!("Renk doygunluğu"),
            Hg::Surface => t!("Yüzey örtüsü"),
        }
    }

    fn desc(self) -> &'static str {
        match self {
            Hg::Frost => t!("Camın arkasındaki görüntünün ne kadar bulanık olacağı. En solda cam berraktır."),
            Hg::Tint => t!("Temanın tonunun görüntünün üstündeki payı. Koyu temada görüntüyü biraz da karartır."),
            Hg::Refraction => t!("Camın kenarlarının arkasındaki görüntüyü ne kadar büktüğü."),
            Hg::Saturation => t!("Camdan görünen renklerin canlılığı."),
            Hg::Surface => t!("Uygulamanın kendi yüzeylerinin camın üstündeki örtüsü. En solda örtü yoktur; yazılar zor okunabilir."),
        }
    }
}

/// Width of a slider's track and the thumb's size, in logical px.
const SLIDER_W: f32 = 220.;
const THUMB: f32 = 18.;

/// The value (0..=100) under the pointer: `left` and `width` are the slider's box, the thumb's centre travels from half a thumb
/// inside the left edge to half a thumb inside the right one. `thumb` is the thumb's width AT REST (the classic round one, or the
/// liquid capsule): a thumb that grows while it is held keeps its centre, so the mapping does not change under the pointer.
#[cfg(test)]
fn slider_value_at(x: f32, left: f32, width: f32, thumb: f32) -> u8 {
    slider_position_at(x, left, width, thumb, 100)
}

/// [`slider_value_at`] for a slider over the positions 0..=`max`.
fn slider_position_at(x: f32, left: f32, width: f32, thumb: f32, max: u8) -> u8 {
    let run = (width - thumb).max(1.0);
    (((x - left - thumb / 2.0) / run).clamp(0.0, 1.0) * f32::from(max)).round() as u8
}

/// The slider being dragged right now (its id), `usize::MAX` for none. Together with `cx.has_active_drag()` it says whether to draw
/// the thumb as the held glass lens: the press state of the element is cleared by GPUI when a drag starts.
static HG_DRAG: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(usize::MAX);

/// The slider the pointer went down on and has not been let go from (its id), `usize::MAX` for none. A mouse-up anywhere else on the page
/// reaches every slider as a mouse-up-out; only the one that was pressed has a gesture to end.
static SLIDER_HELD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(usize::MAX);

/// What a key does to a slider that has the focus: the new value, or `None` for a key the slider does not take. Arrows move by 1,
/// Shift or Page Up / Down by 10, Home and End jump to the ends.
#[cfg(test)]
fn slider_key(value: u8, key: &str, shift: bool) -> Option<u8> {
    slider_key_in(value, key, shift, 100, 10)
}

/// [`slider_key`] for a slider over the positions 0..=`max` whose big step (Shift, Page Up / Down) is `big`.
fn slider_key_in(value: u8, key: &str, shift: bool, max: u8, big: u8) -> Option<u8> {
    let step = if shift { big } else { 1 };
    let v = value.min(max);
    Some(match key {
        "left" | "down" => v.saturating_sub(step),
        "right" | "up" => v.saturating_add(step).min(max),
        "pagedown" => v.saturating_sub(big),
        "pageup" => v.saturating_add(big).min(max),
        "home" => 0,
        "end" => max,
        _ => return None,
    })
}

/// What a slider drags: which of the five.
#[derive(Clone)]
struct SliderDrag(usize);

struct SliderGhost;
impl Render for SliderGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// A slider for one HyperGlass value: a thin track filled up to a round thumb. A click puts the thumb there, a drag moves it, the arrow
/// keys move it while it has the focus. Every step is applied and drawn at once and written to the file once the steps settle.
fn slider(which: Hg, p: &Palette, value: u8, focus: FocusHandle, dragging: bool) -> AnyElement {
    let spec = SliderSpec {
        id: which as usize,
        max: 100,
        big: 10,
        get: std::rc::Rc::new(move |cx| which.get(cx.global::<Settings>())),
        apply: std::rc::Rc::new(move |v, cx| {
            if which.get(cx.global::<Settings>()) != v {
                settings::update_live(cx, |s| which.set(s, v));
            }
        }),
        release: None,
    };
    slider_for(spec, p, value, focus, dragging)
}

/// What a slider is bound to: the positions 0..=`max` it offers, how to read the current one and what to do for each step. The
/// HyperGlass sliders are positions 0..=100; the Dock page's size slider (`dock::size_slider`) is positions 0..=15.
#[derive(Clone)]
pub(crate) struct SliderSpec {
    /// Tells the sliders apart (focus, drag, the lens): the HyperGlass ones are 0..=4.
    pub id: usize,
    pub max: u8,
    /// The step of Shift and of Page Up / Down.
    pub big: u8,
    /// The position the setting has now (read at a key press).
    pub get: std::rc::Rc<dyn Fn(&App) -> u8>,
    /// A step of a click, a drag or a key: the new position.
    pub apply: SliderStep,
    /// The pointer was let go: nothing more is coming for now. (Not called for keys: see the key handler.)
    pub release: Option<SliderEnd>,
}

/// What a slider does for a step (the new position) and at the end of a gesture.
pub(crate) type SliderStep = std::rc::Rc<dyn Fn(u8, &mut App)>;
pub(crate) type SliderEnd = std::rc::Rc<dyn Fn(&mut App)>;

/// The slider of a [`SliderSpec`], with its box and thumb as the HyperGlass sliders have them.
pub(crate) fn slider_for(spec: SliderSpec, p: &Palette, value: u8, focus: FocusHandle, dragging: bool) -> AnyElement {
    let id = spec.id;
    let max = spec.max.max(1);
    let value = value.min(max);
    let frac = f32::from(value) / f32::from(max);
    let liquid = p.liquid;
    // the width the pointer mapping leaves the thumb at rest (a thumb that grows while held keeps its centre)
    let thumb_w = if liquid { crate::liquid::SL_REST_W } else { THUMB };
    // (only the liquid thumb needs to know that the pointer is down on the slider; the classic slider stays as it was)
    let group: Option<SharedString> = liquid.then(|| format!("hg-slider-{id}").into());
    let bounds = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
    let (apply_down, apply_drag, apply_key) = (spec.apply.clone(), spec.apply.clone(), spec.apply.clone());
    let (b_down, f_down) = (bounds.clone(), focus.clone());
    let (b_drag, b_probe) = (bounds.clone(), bounds.clone());
    let root = div()
        .id(("hg-slider", id))
        .when_some(group.clone(), |d, g| d.group(g))
        .relative()
        .w(px(SLIDER_W))
        .h(px(24.))
        .flex_shrink_0()
        .cursor_pointer()
        .rounded(px(12.))
        .border_1()
        .border_color(transparent_black())
        .track_focus(&focus)
        .focus(|s| s.border_color(p.accent))
        // (the probe records where the slider is; the mouse events do not carry the element's box)
        .child(canvas(move |b, _, _| b_probe.set(b), |_, _, _, _| {}).absolute().top_0().left_0().size_full());
    let root = if let Some(group) = group {
        // a 4 px track and a capsule thumb that turns into a glass lens while it is held (no clip anywhere: it overhangs the box)
        let (track, lane) = crate::liquid::slider_parts(id, group, p, SLIDER_W - 2.0 * crate::liquid::SL_BORDER, frac, dragging);
        root.child(track).child(lane)
    } else {
        root.child(
            // the track, filled up to the thumb
            div()
                .absolute()
                .left(px(THUMB / 2.0))
                .right(px(THUMB / 2.0))
                .top(px(10.))
                .h(px(4.))
                .rounded_full()
                .bg(p.pressed)
                .child(div().h_full().rounded_full().bg(p.accent).w(relative(frac))),
        )
        .child(
            // The thumb's lane is the slider's inner width less one thumb, and the thumb sits at a share of it. Measured from the
            // box the children are placed in (not from SLIDER_W), so it agrees with the track and with the pointer mapping whatever
            // the border takes: the root's 1 px focus border made a thumb placed by SLIDER_W stick out by 2 px at the far right.
            div().absolute().top(px(3.)).left_0().right(px(THUMB)).h(px(THUMB)).child(
                div()
                    .absolute()
                    .top_0()
                    .left(relative(frac))
                    .size(px(THUMB))
                    .rounded_full()
                    .bg(p.card_bg)
                    .child(div().m(px(4.)).size(px(8.)).rounded_full().bg(p.accent)),
            ),
        )
    };
    let root = root
        .on_mouse_down(MouseButton::Left, move |e, window, cx| {
            window.focus(&f_down, cx);
            SLIDER_HELD.store(id, std::sync::atomic::Ordering::Relaxed);
            let b = b_down.get();
            apply_down(slider_position_at(f32::from(e.position.x), f32::from(b.left()), f32::from(b.size.width), thumb_w, max), cx);
            cx.stop_propagation();
        })
        .on_drag(SliderDrag(id), |_, _, _, cx| cx.new(|_| SliderGhost))
        .on_drag_move(move |e: &DragMoveEvent<SliderDrag>, window, cx| {
            if e.drag(cx).0 == id {
                if liquid && HG_DRAG.swap(id, std::sync::atomic::Ordering::Relaxed) != id {
                    // the thumb turns into the held lens at the first step of the drag, even when the value did not change
                    window.refresh();
                }
                // the same box as a click uses (the probe's), so a click and a drag agree on the value under the pointer
                let b = b_drag.get();
                apply_drag(slider_position_at(f32::from(e.event.position.x), f32::from(b.left()), f32::from(b.size.width), thumb_w, max), cx);
            }
        })
        // (captured, so the arrows reach the slider before the file list's own shortcuts do)
        .capture_key_down({
            let get = spec.get.clone();
            let big = spec.big;
            move |ev: &KeyDownEvent, _, cx| {
                let now = get(cx);
                if let Some(v) = slider_key_in(now, ev.keystroke.key.as_str(), ev.keystroke.modifiers.shift, max, big) {
                    apply_key(v, cx);
                    // (no release here: a held key is a run of key presses, and a slider whose end does costly work (the dock's band
                    // and icons) would do it for each one. Whoever listens settles by itself once the steps stop.)
                    cx.stop_propagation();
                }
            }
        });
    let release = spec.release.clone();
    if !liquid && release.is_none() {
        return root.into_any_element();
    }
    // the thumb goes back to rest when the pointer is let go, on the slider or off it; a slider with something to do at the end of a drag
    // does it then
    let (release_in, release_out) = (release.clone(), release);
    root.on_mouse_up(MouseButton::Left, move |_, window, cx| {
        HG_DRAG.store(usize::MAX, std::sync::atomic::Ordering::Relaxed);
        window.refresh();
        if let Some(r) = &release_in
            && SLIDER_HELD.swap(usize::MAX, std::sync::atomic::Ordering::Relaxed) == id
        {
            r(cx);
        }
    })
    .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
        HG_DRAG.store(usize::MAX, std::sync::atomic::Ordering::Relaxed);
        window.refresh();
        if let Some(r) = &release_out
            && SLIDER_HELD.swap(usize::MAX, std::sync::atomic::Ordering::Relaxed) == id
        {
            r(cx);
        }
    })
    .into_any_element()
}

/// Whether the slider `id` is the one being dragged right now (for the lens thumb). A flag left by a drag that ended without its mouse-up
/// is cleared here.
pub(crate) fn slider_dragged(cx: &App, id: usize) -> bool {
    if !cx.has_active_drag() {
        HG_DRAG.store(usize::MAX, std::sync::atomic::Ordering::Relaxed);
        return false;
    }
    HG_DRAG.load(std::sync::atomic::Ordering::Relaxed) == id
}

/// The focus handle of slider `i`, made at the first call.
pub(crate) fn hg_focus(cx: &mut App, i: usize) -> FocusHandle {
    while ui(cx).hg_focus.len() <= i {
        let h = cx.focus_handle();
        ui(cx).hg_focus.push(h);
    }
    ui(cx).hg_focus[i].clone()
}

/// The HyperGlass card: five sliders for the look of the glass, each with its value, and a button back to the shipped look. Shown
/// under the backdrop card while the backdrop is Glass.
fn hyperglass_card(p: &Palette, s: &Settings, cx: &mut App) -> AnyElement {
    let reset = button("hg-reset", p, t!("Varsayılana dön"), |_, cx| settings::update(cx, |s| s.reset_hyperglass()));
    let mut rows: Vec<AnyElement> = Vec::new();
    if !cx.has_active_drag() {
        // No drag is on: whatever slider the flag still names lost its mouse-up (the page went away with the button down), and must not
        // show as held when some other drag starts.
        HG_DRAG.store(usize::MAX, std::sync::atomic::Ordering::Relaxed);
    }
    for which in Hg::ALL {
        let value = which.get(s);
        // dragged right now: the drag is on and it is this slider's (a flag left over from a drag that ended does not count)
        let dragging = cx.has_active_drag() && HG_DRAG.load(std::sync::atomic::Ordering::Relaxed) == which as usize;
        let control = h_flex()
            .gap_3()
            .items_center()
            .child(slider(which, p, value, hg_focus(cx, which as usize), dragging))
            .child(div().w(px(32.)).flex_shrink_0().text_right().text_sm().text_color(p.text_secondary).child(value.to_string()))
            .into_any_element();
        rows.push(sub(p, which.title(), Some(which.desc()), control));
    }
    // not a look but a cost: the glass of a window that is not in front stops following the screen (off by default)
    rows.push(sub(
        p,
        t!("Odakta değilken camı dondur"),
        Some(t!("Öndeki pencere değilse ve imleç üstünde durmuyorsa camın son görüntüsü kalır; arkada ne değişirse değişsin hiçbir şey yakalanmaz ya da çizilmez. Pencere öne gelince cam yeniden akar.")),
        sw("hg-freeze", p, s.hg_freeze_behind, |s, v| s.hg_freeze_behind = v),
    ));
    shell(p)
        .child(card_body(p, L::Sparkles, t!("HyperGlass ayarları").into(), Some(t!("Cam görünümünü ayarlayın. Değişiklikler açık tüm pencerelerde hemen görünür.").into()), Some(reset)))
        .child(v_flex().py_1().children(rows))
        .into_any_element()
}

fn appearance(p: &Palette, s: &Settings, cx: &mut App) -> Vec<AnyElement> {
    use crate::settings::GlassWorkspaceAppearance;
    let glass_supported = crate::native_glass::available();
    let theme_choices = if glass_supported {
        vec![
            (false, crate::i18n::tx("色调", "Tonal").into()),
            (true, "Liquid Glass".into()),
        ]
    } else {
        vec![(false, crate::i18n::tx("色调", "Tonal").into())]
    };
    let theme_desc = (!glass_supported).then(|| {
        crate::i18n::tx(
            "Liquid Glass 需要 macOS 27.2 或更高版本，当前系统将强制使用色调主题。",
            "Liquid Glass requires macOS 27.2 or later; Tonal theme is enforced on this system.",
        )
    });
    let mut v = vec![
        card(
            p, L::Layers, t!("Tema"), theme_desc,
            dropdown(
                "appearance-theme", p, s.experimental_liquid_glass && glass_supported,
                theme_choices,
                |s, glass| {
                    let glass = glass && crate::native_glass::available();
                    s.experimental_liquid_glass = glass;
                    if glass {
                        s.glass_workspace_appearance = GlassWorkspaceAppearance::Clear;
                    } else {
                        s.backdrop = BackdropPref::Acrylic;
                        s.blur_strength = 10;
                    }
                },
            ),
        ),
        card(
            p, L::SunMoon, crate::i18n::tx("深色模式", "Dark mode"), None,
            dropdown(
                "dark-mode", p, if s.theme == ThemePref::Black { ThemePref::Dark } else { s.theme },
                vec![
                    (ThemePref::System, crate::i18n::tx("跟随系统", "Follow system").into()),
                    (ThemePref::Light, crate::i18n::tx("浅色", "Light").into()),
                    (ThemePref::Dark, crate::i18n::tx("深色", "Dark").into()),
                ],
                |s, v| s.theme = v,
            ),
        ),
        accent_card(p, s),
        card(
            p,
            L::PanelRight,
            t!("Kaydırma çubuğunu göster"),
            None,
            sw("scrollbar", p, s.show_scrollbar, |s, v| s.show_scrollbar = v),
        ),
    ];
    v.push(card(p, L::PanelBottom, t!("Durum çubuğunu göster"), None, sw("statusbar", p, s.show_statusbar, |s, v| s.show_statusbar = v)));
    v.push(card(p, L::PanelRight, t!("Önizleme paneli"), None, sw("preview", p, s.preview_open, |s, v| s.preview_open = v)));
    v.push(card(
        p,
        L::PanelBottom,
        t!("Önizleme paneli yeri"),
        None,
        dropdown(
            "preview-position",
            p,
            s.preview_position,
            vec![(rf_core::previewpane::PreviewPos::Right, t!("Sağda").into()), (rf_core::previewpane::PreviewPos::Bottom, t!("Altta").into())],
            |s, v| s.preview_position = v,
        ),
    ));
    let hidden = s.sidebar_hidden.clone();
    let (tree_on, tree_follow) = (s.sidebar_tree, s.sidebar_tree_follow);
    let pp = *p;
    v.push(expander(
        "sidebar",
        p,
        L::PanelLeft,
        t!("Kenar çubuğunu düzenle"),
        None,
        None,
        move || {
            let shown = |k: &str| !hidden.iter().any(|h| h == k);
            vec![
                sub(&pp, t!("Sabitlenenler"), None, switch("sb-pinned", &pp, shown("pinned"), {
                    let on = shown("pinned");
                    move |_, cx| settings::update(cx, |s| show_section(s, "pinned", !on))
                })),
                sub(&pp, t!("Dahili birimler"), None, switch("sb-internal-volumes", &pp, shown("internal-volumes"), {
                    let on = shown("internal-volumes");
                    move |_, cx| settings::update(cx, |s| show_section(s, "internal-volumes", !on))
                })),
                sub(&pp, t!("Taşınabilir birimler"), None, switch("sb-portable-volumes", &pp, shown("portable-volumes"), {
                    let on = shown("portable-volumes");
                    move |_, cx| settings::update(cx, |s| show_section(s, "portable-volumes", !on))
                })),
                sub(&pp, t!("Bulut"), None, switch("sb-cloud", &pp, shown("cloud"), {
                    let on = shown("cloud");
                    move |_, cx| settings::update(cx, |s| show_section(s, "cloud", !on))
                })),
                sub(&pp, t!("Etiketler"), None, switch("sb-tags", &pp, shown("tags"), {
                    let on = shown("tags");
                    move |_, cx| settings::update(cx, |s| show_section(s, "tags", !on))
                })),
                // the folder tree (crate::sidebar_tree)
                sub(&pp, t!("Klasör ağacı"), Some(t!("Kenar çubuğunun altına, birimleri ve kullanıcı klasörünü açılıp kapanan bir ağaç olarak gösteren Klasörler bölümü ekler")), switch("sb-tree", &pp, tree_on, move |_, cx| {
                    settings::update(cx, |s| s.sidebar_tree = !tree_on)
                })),
                sub(&pp, t!("Açık klasörü izle"), Some(t!("Gezindikçe ağaç, açık klasöre giden dalı açar, klasörü seçili gösterir ve görünür yere kaydırır")), switch("sb-tree-follow", &pp, tree_follow, move |_, cx| {
                    settings::update(cx, |s| s.sidebar_tree_follow = !tree_follow)
                })),
            ]
        },
        cx,
    ));
    let (bar_hidden, bar_extra) = (s.toolbar_hidden.clone(), s.toolbar_extra.clone());
    v.push(expander(
        "toolbar-buttons",
        p,
        L::PanelTop,
        t!("Araç çubuğu düğmeleri"),
        None,
        None,
        move || {
            // (key, id, label, off unless asked for)
            const BUTTONS: [(&str, &str, &str, bool); 16] = [
                ("new", "tb-new", "Yeni", false),
                ("newfolder", "tb-newfolder", "Yeni klasör", true),
                ("cut", "tb-cut", "Kes", false),
                ("copy", "tb-copy", "Kopyala", false),
                ("paste", "tb-paste", "Yapıştır", false),
                ("rename", "tb-rename", "Yeniden adlandır", false),
                ("share", "tb-share", "Paylaş", false),
                ("delete", "tb-delete", "Sil", false),
                ("props", "tb-props", "Özellikler", false),
                ("terminal", "tb-terminal", "Terminalde aç", true),
                ("hidden", "tb-hidden", "Gizli öğeleri göster/gizle", true),
                ("refresh", "tb-refresh", "Yenile", true),
                ("filter", "tb-filter", "Filtrele", false),
                ("sort", "tb-sort", "Sırala ve gruplandır", false),
                ("view", "tb-view", "Görünüm", false),
                ("preview", "tb-preview", "Önizleme paneli", false),
            ];
            BUTTONS
                .iter()
                .map(|&(key, id, label, optional)| {
                    let shown = if optional { bar_extra.iter().any(|k| k == key) } else { !bar_hidden.iter().any(|k| k == key) };
                    sub(
                        &pp,
                        crate::i18n::t(label),
                        None,
                        switch(id, &pp, shown, move |_, cx| {
                            settings::update(cx, |s| {
                                let list = if optional { &mut s.toolbar_extra } else { &mut s.toolbar_hidden };
                                list.retain(|k| k != key);
                                // (the optional ones are listed when on, the others when off)
                                if shown != optional {
                                    list.push(key.to_string());
                                }
                            })
                        }),
                    )
                })
                .collect()
        },
        cx,
    ));
    let home_hidden = s.home_hidden.clone();
    v.push(expander(
        "home-sections",
        p,
        L::House,
        t!("Gösterge paneli bölümleri"),
        None,
        None,
        move || {
            // the same sections the Home page draws: devices and network locations come from the Windows shell, and macOS has
            // neither, so those switches are left out there
            let sections: &[(&str, &str, &str)] = &[
                ("quick", "hm-quick", "Hızlı Erişim"),
                ("drives", "hm-drives", "Birimler"),
                ("recent", "hm-recent", "Son kullanılanlar"),
            ];
            sections
                .iter()
                .map(|&(key, id, label)| {
                    let on = !home_hidden.iter().any(|h| h == key);
                    sub(&pp, crate::i18n::t(label), None, switch(id, &pp, on, move |_, cx| settings::update(cx, |s| show_home_section(s, key, !on))))
                })
                .collect()
        },
        cx,
    ));
    v
}

fn hsla_alpha(c: u32, a: f32) -> Hsla {
    let mut h: Hsla = rgb(c).into();
    h.a = a;
    h
}

/// Installed UI-friendly fonts (curated, only those present). The Windows list is the Fluent set; the macOS one is the system
/// faces and the same widespread app fonts, so the menu is not a row of Windows-only names that are never installed.
fn font_choices(cx: &App) -> Vec<String> {
    static FONTS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    FONTS
        .get_or_init(|| {
            let all: HashSet<String> = cx.text_system().all_font_names().into_iter().collect();
            const CURATED: [&str; 14] = [
                "Helvetica Neue",
                "Helvetica",
                "SF Pro Text",
                "SF Pro Display",
                "Inter",
                "Aptos",
                "Arial",
                "Roboto",
                "Open Sans",
                "Noto Sans",
                "Source Sans 3",
                "SF Mono",
                "Menlo",
                "Monaco",
            ];
            CURATED.iter().filter(|f| all.contains(**f)).map(|f| f.to_string()).collect()
        })
        .clone()
}

fn layout(p: &Palette, s: &Settings, cx: &mut App) -> Vec<AnyElement> {
    use rf_core::SortKey;
    let mut v = vec![
        card(
            p,
            L::FolderSync,
            t!("Düzen ve sıralamayı tüm klasörlerde eşitle"),
            Some(t!("Kapalıyken her klasör kendi görünümünü ve sıralamasını hatırlar.")),
            sw("sync-layout", p, s.sync_layout, |s, v| s.sync_layout = v),
        ),
        card(
            p,
            L::LayoutGrid,
            t!("Varsayılan düzen"),
            None,
            dropdown(
                "view",
                p,
                s.default_view,
                vec![
                    (DefaultView::Details, t!("Ayrıntılar").into()),
                    (DefaultView::Grid, t!("Izgara").into()),
                    (DefaultView::Columns, t!("Sütunlar").into()),
                    (DefaultView::Adaptive, t!("Uyarlanabilir").into()),
                ],
                |s, v| s.default_view = v,
            ),
        ),
        section(p, t!("Sıralama ve gruplama")),
        card(
            p,
            L::ArrowUpDown,
            t!("Sırala"),
            None,
            dropdown(
                "sort",
                p,
                s.default_sort,
                vec![
                    (SortKey::Name, t!("Ad").into()),
                    (SortKey::Modified, t!("Değiştirme tarihi").into()),
                    (SortKey::Created, t!("Oluşturma tarihi").into()),
                    (SortKey::Type, t!("Tür").into()),
                    (SortKey::Size, t!("Boyut").into()),
                ],
                |s, v| s.default_sort = v,
            ),
        ),
        card(p, L::ArrowDownWideNarrow, t!("Azalan sırada"), None, sw("sort-desc", p, s.default_sort_desc, |s, v| s.default_sort_desc = v)),
        card(p, L::FolderUp, t!("Önce klasörler"), None, sw("dirs-first", p, s.folders_first, |s, v| s.folders_first = v)),
        card(
            p,
            L::ListTree,
            t!("Gruplandır"),
            None,
            dropdown(
                "group",
                p,
                group_ix(&s.default_group),
                vec![
                    (0, t!("Yok").into()),
                    (1, t!("Ad").into()),
                    (2, t!("Tür").into()),
                    (3, t!("Değiştirme tarihi").into()),
                    (4, t!("Boyut").into()),
                    (5, t!("Oluşturma tarihi").into()),
                    (6, t!("Yıl").into()),
                    (7, t!("Ay").into()),
                    (8, t!("Gün").into()),
                    (9, t!("Etiket").into()),
                ],
                |s, v| s.default_group = crate::folder_view::GroupBy::ALL[v.min(9)].1.into(),
            ),
        ),
        section(p, t!("Ayrıntılar görünümü")),
    ];
    let c = s.columns.clone();
    let pp = *p;
    v.push(expander(
        "columns",
        p,
        L::Columns3,
        t!("Sütunlar"),
        None,
        None,
        move || {
            type Set = fn(&mut Settings, bool);
            let rows: [(&str, bool, Set); 11] = [
                (t!("Değiştirme tarihi"), c.modified, |s, v| s.columns.modified = v),
                (t!("Oluşturma tarihi"), c.created, |s, v| s.columns.created = v),
                (t!("Tür"), c.kind, |s, v| s.columns.kind = v),
                (t!("Boyut"), c.size, |s, v| s.columns.size = v),
                (t!("Dosya etiketi"), c.tags, |s, v| s.columns.tags = v),
                (t!("Git durumu"), c.git, |s, v| s.columns.git = v),
                (t!("Eşitleme durumu"), c.sync, |s, v| s.columns.sync = v),
                (t!("Son commit mesajı"), c.git_message, |s, v| s.columns.git_message = v),
                (t!("Commit yazarı"), c.git_author, |s, v| s.columns.git_author = v),
                (t!("Commit tarihi"), c.git_date, |s, v| s.columns.git_date = v),
                (t!("Commit hash"), c.git_hash, |s, v| s.columns.git_hash = v),
            ];
            rows.into_iter()
                .enumerate()
                .map(|(i, (label, on, set))| sub(&pp, label, None, switch(("col-sw", i), &pp, on, move |_, cx| settings::update(cx, |s| set(s, !on)))))
                .collect()
        },
        cx,
    ));
    v
}

pub fn group_ix(g: &str) -> usize {
    crate::folder_view::GroupBy::ALL.iter().position(|(_, name)| *name == g).unwrap_or(0)
}

fn files(p: &Palette, s: &Settings, cx: &mut App) -> Vec<AnyElement> {
    let mut v = vec![section(p, t!("Görünüm"))];
    let (h, dot) = (s.show_hidden, s.show_dot_files);
    let pp = *p;
    v.push(expander(
        "hidden",
        p,
        L::EyeOff,
        t!("Gizli öğeler"),
        None,
        None,
        move || {
            vec![
                sub(&pp, t!("Gizli öğeleri göster"), None, switch("h1", &pp, h, move |_, cx| settings::update(cx, |s| s.show_hidden = !h))),
                sub(
                    &pp,
                    t!("Nokta ile başlayan dosyaları göster"),
                    None,
                    switch("h3", &pp, dot, move |_, cx| settings::update(cx, |s| s.show_dot_files = !dot)),
                ),
            ]
        },
        cx,
    ));
    v.push(card(p, L::FileType, t!("Dosya uzantılarını göster"), None, sw("ext", p, s.show_extensions, |s, v| s.show_extensions = v)));
    v.push(card(p, L::Image, t!("Küçük resimleri göster"), None, sw("thumbs", p, s.show_thumbnails, |s, v| s.show_thumbnails = v)));
    v.push(card(p, L::SquareCheck, t!("Seçerken onay kutularını göster"), None, sw("checkboxes", p, s.show_checkboxes, |s, v| s.show_checkboxes = v)));

    v.push(section(p, t!("Davranışlar")));
    v.push(card(
        p,
        L::MousePointerClick,
        t!("Öğeleri tek tıklamayla aç"),
        None,
        dropdown(
            "single-click",
            p,
            s.single_click,
            vec![(ClickPref::Never, t!("Asla").into()), (ClickPref::Folders, t!("Yalnızca klasörler").into()), (ClickPref::Always, t!("Her zaman").into())],
            |s, v| s.single_click = v,
        ),
    ));
    v.push(card(p, L::SquarePlus, t!("Klasörleri yeni sekmede aç"), None, sw("dir-newtab", p, s.open_folders_in_new_tab, |s, v| s.open_folders_in_new_tab = v)));
    v.push(card(
        p,
        L::Trash,
        t!("Silmeden önce onay iste"),
        None,
        dropdown(
            "confirm-del",
            p,
            s.confirm_delete,
            vec![
                (DeletePref::Always, t!("Her zaman").into()),
                (DeletePref::PermanentOnly, t!("Yalnızca kalıcı silmede").into()),
                (DeletePref::Never, t!("Asla").into()),
            ],
            |s, v| s.confirm_delete = v,
        ),
    ));
    v.push(card(p, L::TriangleAlert, t!("Uzantı değişince uyar"), None, sw("ext-warn", p, s.warn_extension_change, |s, v| s.warn_extension_change = v)));
    v.push(card(p, L::MousePointer, t!("Üzerine gelince seç"), None, sw("hover-sel", p, s.select_on_hover, |s, v| s.select_on_hover = v)));
    v.push(card(p, L::ArrowUp, t!("Boş alana çift tıklayınca üst klasöre çık"), None, sw("dbl-up", p, s.double_click_up, |s, v| s.double_click_up = v)));
    v.push(card(p, L::FolderUp, t!("Yukarı çıkınca önceki klasörü seç"), None, sw("prev-sel", p, s.select_previous_on_up, |s, v| s.select_previous_on_up = v)));
    v.push(card(
        p,
        L::SquareTerminal,
        t!("Adres çubuğundan komut çalıştır"),
        None,
        sw("addr-cmd", p, s.address_commands, |s, v| s.address_commands = v),
    ));
    v.push(card(
        p,
        L::FileArchive,
        crate::i18n::tx("", "Check archive file names for Windows compatibility"),
        None,
        sw("archive-windows-names", p, s.archive_windows_names, |s, v| s.archive_windows_names = v),
    ));
    v.push(card(
        p,
        L::FileArchive,
        crate::i18n::tx("", "Exclude macOS metadata files when compressing"),
        None,
        sw("archive-macos-metadata", p, s.archive_skip_macos_metadata, |s, v| s.archive_skip_macos_metadata = v),
    ));
    v.push(card(
        p,
        L::FolderOutput,
        t!("Çıkardıktan sonra klasörü aç"),
        None,
        sw("open-extracted", p, s.open_after_extract, |s, v| s.open_after_extract = v),
    ));
    v.push(card(
        p,
        L::HardDrive,
        t!("Boyut biçimi"),
        None,
        dropdown(
            "size-fmt",
            p,
            s.decimal_sizes,
            vec![(false, t!("İkili (1 KB = 1024 bayt)").into()), (true, t!("Ondalık (1 KB = 1000 bayt)").into())],
            |s, v| {
                s.decimal_sizes = v;
                s.size_format_chosen = true;
            },
        ),
    ));
    v.push(card(
        p,
        L::FolderSearch,
        t!("Klasör boyutlarını hesapla"),
        None,
        sw("calc-sizes", p, s.calculate_folder_sizes, |s, v| s.calculate_folder_sizes = v),
    ));

    v.push(card(
        p,
        L::HardDrive,
        t!("Klasörlerde disk üzerindeki boyutu göster"),
        None,
        sw("folder-on-disk", p, s.folder_size_on_disk, |s, v| s.folder_size_on_disk = v),
    ));
    v
}

/// Whether this build runs the command: mapping and disconnecting network drives is the Windows shell, and the folder organizer is
/// part of the Windows build (`organizer_mac` only keeps the names). Listing them under keyboard shortcuts on macOS would offer
/// commands that do nothing.
fn action_available(action: &str) -> bool {
    !matches!(action, "MapNetworkDrive" | "DisconnectNetworkDrive" | "OrganizeFolder")
}

/// The command's name on this platform (macOS calls its bin the Trash, not the Recycle Bin).
fn action_label(label: &'static str) -> SharedString {
    match label {
        "Geri dönüşüm kutusu" => t!("Çöp Sepeti").into(),
        "Geri dönüşüm kutusuna taşı" => t!("Çöp Sepetine taşı").into(),
        _ => crate::i18n::t(label).into(),
    }
}

/// The keys a command shows. The app binds the Finder-style Command keys on macOS alongside the Explorer ones, so the built-in
/// "Ctrl+…" list would teach shortcuts that are not the native ones there. A command with no macOS binding keeps what it has.
fn action_keys(action: &str, keys: &'static str) -> String {
    let mac = match action {
            "NewTab" => "Cmd+T",
            "NewWindow" => "Cmd+N",
            "CloseTab" => "Cmd+W",
            "DuplicateTab" => "Cmd+Shift+K",
            "ReopenClosedTab" => "Cmd+Shift+T",
            "NewFolder" => "Cmd+Shift+N",
            "Refresh" => "Cmd+R",
            "RestartApp" => "Cmd+Option+Shift+R",
            "GoBack" => "Cmd+[",
            "GoForward" => "Cmd+]",
            "GoUp" => "Cmd+↑",
            "GoHome" => "Cmd+Shift+H",
            "GoSettings" => "Cmd+,",
            "FocusAddress" => "Cmd+L",
            "GoToFolder" => "Cmd+Shift+G",
            "OpenSelected" => "Cmd+↓",
            "RenameItem" => "Return",
            "MoveHere" => "Cmd+Option+V",
            "DuplicateItems" => "Cmd+D",
            "FocusSearch" => "Cmd+F",
            "ToggleHidden" => "Cmd+Shift+.",
            "ViewDetails" => "Cmd+2",
            "ViewGrid" => "Cmd+1",
            "ViewColumns" => "Cmd+3",
            "ViewCards" => "Cmd+4",
            "ViewList" => "Cmd+5",
            "ZoomIn" => "Cmd+=",
            "ZoomOut" => "Cmd+-",
            "AddToShelf" => "Cmd+Shift+S",
            "ToggleDualPane" => "Cmd+Option+D",
            "CloseActivePane" => "Cmd+Shift+W",
            "TogglePreview" => "Cmd+Option+P",
            "ToggleSidebar" => "Cmd+Option+B",
            "OpenTerminal" => "Cmd+Shift+`",
            "ToggleTheme" => "Cmd+Option+T",
            "OpenInNewWindow" => "Cmd+Enter",
            "SelectAll" => "Cmd+A",
            "ToggleSelection" => "Ctrl+Space",
            "CopyItems" => "Cmd+C",
            "CutItems" => "Cmd+X",
            "PasteItems" => "Cmd+V",
            "PasteIntoSelected" => "Cmd+Shift+V",
            "DeleteItems" => "Cmd+⌫",
            "CopyPath" => "Cmd+Option+C",
            "CopyPathQuoted" => "Cmd+Shift+C",
            "Properties" => "Cmd+I",
        _ => keys,
    };
    mac.to_string()
}

fn actions(p: &Palette, cx: &mut App) -> Vec<AnyElement> {
    let mut grid = div().px_4().py_3().flex().flex_wrap().gap_x_6().gap_y_0p5();
    let capturing = crate::keymap_editor::capturing(cx);
    // (commands this build does not run are left out of the list and of the clash check)
    let entries: Vec<_> = crate::command_palette::shortcut_entries().into_iter().filter(|(_, _, a)| action_available(a)).collect();
    let conflicts = crate::keymap_editor::conflicts(&entries, &|a| crate::keymap_editor::custom_keys(a, cx));
    for (i, (label, keys, action)) in entries.into_iter().enumerate() {
        let custom = crate::keymap_editor::custom_keys(&action, cx);
        // another command has the same keys: both are marked, hovering says which
        let clash = conflicts.get(&action).map(|other| format!("{} {}", t!("Aynı kısayol:"), action_label(other)));
        let waiting = capturing.as_deref() == Some(action.as_str());
        let shown: SharedString = if waiting {
            t!("Tuşlara basın…").into()
        } else if let Some(k) = &custom {
            crate::keymap_editor::pretty(k).into()
        } else if keys.is_empty() {
            "—".into()
        } else {
            action_keys(&action, keys).into()
        };
        let act = action.clone();
        let reset_act = action.clone();
        grid = grid.child(
            h_flex()
                .id(("kb", i))
                .w_full()
                .h(px(32.))
                .px_2()
                .rounded(theme::RADIUS_SM)
                .justify_between()
                .items_center()
                .text_sm()
                .cursor_pointer()
                .hover(|s| s.bg(p.pressed))
                .when(waiting, |d| d.bg(p.selection))
                .on_click(move |_, window, cx| {
                    crate::keymap_editor::start(act.clone(), cx);
                    window.refresh();
                })
                .child(action_label(label))
                .child(
                    h_flex()
                        .id(("kb-keys", i))
                        .gap_1()
                        .items_center()
                        .child(
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded(px(4.))
                                .bg(p.hover)
                                .text_xs()
                                .text_color(if clash.is_some() && !waiting {
                                    p.danger
                                } else if waiting || custom.is_some() {
                                    p.accent
                                } else {
                                    p.text_secondary
                                })
                                .when(clash.is_some() && !waiting, |d| d.border_color(p.danger))
                                .child(shown),
                        )
                        .when_some(clash.filter(|_| !waiting), |d, tip| {
                            d.tooltip(move |w, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(w, cx))
                        })
                        .when(custom.is_some() && !waiting, |d| {
                            d.child(
                                div()
                                    .id(("kb-reset", i))
                                    .px_1()
                                    .rounded(theme::RADIUS_SM)
                                    .text_xs()
                                    .text_color(p.text_secondary)
                                    .hover(|s| s.bg(p.pressed))
                                    .child("↺")
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        crate::keymap_editor::reset(&reset_act, cx);
                                        window.refresh();
                                    }),
                            )
                        }),
                ),
        );
    }
    vec![
        shell(p)
            .child(card_body(
                p,
                L::Keyboard,
                t!("Klavye kısayolları").into(),
                Some(t!("Değiştirmek için bir komuta tıklayıp yeni tuşlara basın (Esc: vazgeç). ↺ varsayılana döndürür.").into()),
                None,
            ))
            .child(grid)
            .into_any_element(),
    ]
}

fn tags(p: &Palette, cx: &mut App) -> Vec<AnyElement> {
    let defs = cx.global::<crate::tags::Tags>().0.defs.clone();
    let mut list = v_flex().py_1();
    for d in defs {
        let (id, name, color) = (d.id, d.name.clone(), d.color);
        let rename_name = name.clone();
        list = list.child(
            h_flex()
                .min_h(px(48.))
                .pl(px(56.))
                .pr_4()
                .gap_3()
                .items_center()
                .child(
                    div()
                        .id(("tag-color", id as usize))
                        .size(px(18.))
                        .rounded_full()
                        .bg(rgb(color))
                        .cursor_pointer()
                        .on_click(move |ev: &ClickEvent, window, cx| {
                            let items = TAG_COLORS
                                .iter()
                                .map(|(n, c)| {
                                    let c = *c;
                                    Item::action(crate::i18n::t(n), MenuIcon::Dot(rgb(c).into()), move |_, cx| crate::tags::update(cx, |t| t.recolor(id, c)))
                                        .checked(c == color)
                                })
                                .collect();
                            fluent_menu::show(Menu { quick: Vec::new(), items }, ev.position(), window, cx);
                        }),
                )
                .child(div().flex_1().text_sm().child(crate::i18n::td(&name)))
                .child(button(("tag-edit", id as usize), p, t!("Yeniden adlandır"), move |window, cx| {
                    tag_name_dialog(Some((id, rename_name.clone())), window, cx)
                }))
                .child(button(("tag-del", id as usize), p, t!("Sil"), move |window, cx| {
                    crate::prompt::show(
                        t!("Etiket silinsin mi?"),
                        Some(t!("Etiket tüm öğelerden kaldırılır. Dosyalar silinmez.").to_string()),
                        None,
                        vec![
                            crate::prompt::Button::new(t!("Sil"), crate::prompt::Kind::Danger, move |_, _, cx| {
                                crate::tags::update(cx, |t| t.remove(id));
                                Ok(())
                            }),
                            crate::prompt::Button::cancel(),
                        ],
                        window,
                        cx,
                    )
                })),
        );
    }
    vec![
        shell(p)
            .child(card_body(
                p,
                L::Tag,
                t!("Etiketler").into(),
                Some(t!("Renkli etiketlerle dosyaları klasörlerden bağımsız gruplayın. Renge tıklayarak değiştirin.").into()),
                Some(button("tag-new", p, t!("Yeni etiket"), |window, cx| tag_name_dialog(None, window, cx))),
            ))
            .child(list)
            .into_any_element(),
    ]
}

const TAG_COLORS: [(&str, u32); 8] = [
    ("Kırmızı", 0xFF453A),
    ("Turuncu", 0xFF9F0A),
    ("Sarı", 0xFFD60A),
    ("Yeşil", 0x30D158),
    ("Turkuaz", 0x40C8E0),
    ("Mavi", 0x0A84FF),
    ("Mor", 0xBF5AF2),
    ("Gri", 0x8E8E93),
];

fn tag_name_dialog(existing: Option<(u32, String)>, window: &mut Window, cx: &mut App) {
    let title = if existing.is_some() { t!("Etiketi yeniden adlandır") } else { t!("Yeni etiket") };
    let initial = existing.as_ref().map(|e| e.1.clone()).unwrap_or_default();
    crate::prompt::show(
        title,
        None,
        Some((initial, t!("Etiket adı").to_string())),
        vec![
            crate::prompt::Button::new(t!("Kaydet"), crate::prompt::Kind::Primary, move |value, _, cx| {
                let name = value.unwrap_or_default().trim().to_string();
                if name.is_empty() {
                    return Err(t!("Bir ad yazın").to_string());
                }
                match existing {
                    Some((id, _)) => crate::tags::update(cx, |t| t.rename(id, &name)),
                    None => crate::tags::update(cx, |t| {
                        t.add(&name, TAG_COLORS[t.defs.len() % TAG_COLORS.len()].1);
                    }),
                }
                Ok(())
            }),
            crate::prompt::Button::cancel(),
        ],
        window,
        cx,
    );
}

fn dev(p: &Palette, s: &Settings, cx: &mut App) -> Vec<AnyElement> {
    // The editors that are installed (`rf_mac::editors`): each is a button that chooses it, and "automatic" is the first of them.
    // Looking for them asks the disk (the registry on Windows, /Applications here), so it runs on another thread and the page is
    // drawn again when the list is another one; while the page is open it is repeated now and then (an editor installed meanwhile
    // shows up). "Automatic" uses the first one, or `code` on the PATH when none is installed.
    static LOOKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let (editors, fresh) = rf_mac::editors::peek();
    if !fresh && !LOOKING.swap(true, std::sync::atomic::Ordering::Relaxed) {
        cx.spawn(async move |cx| {
            let changed = cx.background_executor().spawn(async { rf_mac::editors::refresh() }).await;
            LOOKING.store(false, std::sync::atomic::Ordering::Relaxed);
            if changed {
                let _ = cx.update(|cx| cx.refresh_windows());
            }
        })
        .detach();
    }
    let ide_label = if s.ide_path.is_empty() {
        match editors.first() {
            Some(editor) => format!("{}: {}", t!("Otomatik"), editor.name),
            None => t!("Otomatik (code komutu)").to_string(),
        }
    } else {
        match rf_mac::editors::name_of(&editors, std::path::Path::new(&s.ide_path)) {
            // (one of the installed editors: its name says it; its path beside it broke over three lines)
            Some(name) => name.to_string(),
            None => s.ide_path.clone(),
        }
    };
    let choices = editors.iter().enumerate().map(|(i, editor)| {
        let exe = editor.exe.display().to_string();
        button(("ide-editor", i), p, editor.name, move |_, cx| {
            let exe = exe.clone();
            settings::update(cx, move |s| s.ide_path = exe)
        })
    });
    vec![
        card(
            p,
            L::Code,
            t!("Durum çubuğunda \"Düzenleyicide aç\" düğmesi"),
            None,
            dropdown(
                "ide-btn",
                p,
                s.ide_button,
                vec![
                    (IdePref::GitRepos, t!("Git depolarında göster").into()),
                    (IdePref::Always, t!("Her zaman göster").into()),
                    (IdePref::Never, t!("Gösterme").into()),
                ],
                |s, v| s.ide_button = v,
            ),
        ),
        card(
            p,
            L::SquareTerminal,
            t!("Düzenleyici"),
            Some(&ide_label),
            h_flex()
                .gap_2()
                .flex_wrap()
                .justify_end()
                .children(choices)
                .child(button("ide-browse", p, t!("Gözat"), |window, cx| pick_into(window, cx, t!("Düzenleyici seç"), PickTarget::Ide)))
                .child(button("ide-reset", p, t!("Otomatik"), |_, cx| settings::update(cx, |s| s.ide_path.clear())))
                .into_any_element(),
        ),
    ]
}

/// DirectLook ayarı anahtarı (ayrı dosya `directlook.toml`; değişince DirectLook'a haber verilir).
fn lsw(id: &'static str, p: &Palette, on: bool, set: fn(&mut LookSettings, bool)) -> AnyElement {
    switch(id, p, on, move |_, cx| look_update(cx, |s| set(s, !on)))
}

fn look_update(cx: &mut App, f: impl FnOnce(&mut LookSettings)) {
    crate::look::config::update(cx, f);
    crate::look::ipc::send(crate::look::ipc::Msg::Reload, false);
}

fn ldropdown<T: Copy + PartialEq + 'static>(id: &'static str, p: &Palette, current: T, options: Vec<(T, String)>, set: fn(&mut LookSettings, T)) -> AnyElement {
    let label = options.iter().find(|(v, _)| *v == current).map(|(_, l)| l.clone()).unwrap_or_default();
    select_box(id, p, label, move |_| {
        options.iter().map(|(v, l)| {
            let v = *v;
            Choice::new(l.clone(), v == current, move |_, cx| look_update(cx, |s| set(s, v)))
        }).collect()
    })
}

/// DirectLook (Hızlı Bakış, ayrı program) ayarları.
fn look(p: &Palette, s: &Settings, cx: &mut App) -> Vec<AnyElement> {
    use crate::settings::LookImageTheme;
    // DirectLook da yazabilir: sayfa her açılışta dosyadan okunur
    let l = LookSettings::load();
    let enabled = s.directlook_enabled;
    let mut v = vec![card(
        p,
        L::Eye,
        t!("DirectLook'u kullan"),
        Some(t!("Boşluk ile önizleme. Ayrı bir program olarak çalışır: Brysk'ı yavaşlatmaz, biri kapanınca öteki etkilenmez.")),
        switch("dl-enabled", p, enabled, move |_, cx| {
            settings::update(cx, |s| s.directlook_enabled = !enabled);
            if enabled {
                crate::look::ipc::send(crate::look::ipc::Msg::Quit, false);
            } else {
                crate::look::ipc::send(crate::look::ipc::Msg::Wake, true);
            }
        }),
    )];
    if !enabled {
        return v;
    }
    let _ = cx;
    v.extend([
        section(p, t!("Pencere")),
        card(p, L::PictureInPicture, t!("Her zaman üstte"), None, lsw("look-top", p, l.look_topmost, |s, v| s.look_topmost = v)),
        card(
            p,
            L::MousePointerClick,
            t!("Açılınca pencereyi odakla"),
            Some(t!("Kapalıyken klavye Finder'da kalır: oklarla dosyalar arasında gezinilir")),
            lsw("look-focus", p, l.look_focus_on_open, |s, v| s.look_focus_on_open = v),
        ),
        card(p, L::CircleX, t!("Başka pencereye geçince kapat"), Some(t!("Sabitlenmiş pencereler açık kalır")), lsw("look-lostfocus", p, l.look_close_on_lost_focus, |s, v| s.look_close_on_lost_focus = v)),
        card(p, L::Zap, t!("Geçiş animasyonu"), None, lsw("look-transition", p, l.look_transition, |s, v| s.look_transition = v)),
        card(p, L::RefreshCw, t!("Yeniden yükle düğmesi"), None, lsw("look-reload", p, l.look_show_reload, |s, v| s.look_show_reload = v)),
        card(p, L::FolderSync, t!("Dosya değişince yeniden yükle"), None, lsw("look-autoreload", p, l.look_auto_reload, |s, v| s.look_auto_reload = v)),
        section(p, t!("İçerik")),
        card(
            p,
            L::Image,
            t!("Resim zemini"),
            None,
            ldropdown(
                "look-imgtheme",
                p,
                l.look_image_theme,
                vec![(LookImageTheme::Dark, t!("Koyu").into()), (LookImageTheme::Light, t!("Açık").into())],
                |s, v| s.look_image_theme = v,
            ),
        ),
        card(p, L::RotateCw, t!("Videoları döngüde oynat"), None, lsw("look-loop", p, l.look_loop, |s, v| s.look_loop = v)),
        card(p, L::List, t!("Metinde satır numaraları"), Some(t!("Önizlemede Option+L")), lsw("look-lines", p, l.look_text_line_numbers, |s, v| s.look_text_line_numbers = v)),
        card(p, L::TextAlignJustify, t!("Metinde sözcük kaydırma"), Some(t!("Önizlemede Option+Z")), lsw("look-wrap", p, l.look_text_wrap, |s, v| s.look_text_wrap = v)),
    ]);
    // text font and size
    let font_label = if l.look_text_font.is_empty() { t!("Varsayılan").to_string() } else { l.look_text_font.clone() };
    let cur_font = l.look_text_font.clone();
    let fonts = font_choices(cx);
    v.push(card(
        p,
        L::Type,
        t!("Metin yazı tipi"),
        None,
        select_box("look-font", p, font_label, move |_| {
            std::iter::once(String::new())
                .chain(fonts.iter().cloned())
                .map(|f| {
                    let label = if f.is_empty() { t!("Varsayılan").to_string() } else { f.clone() };
                    let sel = f == cur_font;
                    Choice::new(label, sel, move |_, cx| {
                        let f = f.clone();
                        look_update(cx, |s| s.look_text_font = f)
                    })
                })
                .collect()
        }),
    ));
    let cur_size = l.look_text_font_size.round() as u32;
    v.push(card(
        p,
        L::ALargeSmall,
        t!("Metin boyutu"),
        None,
        select_box("look-font-size", p, format!("{cur_size} px"), move |_| {
            [11u32, 12, 13, 14, 15, 16, 18, 20, 24]
                .into_iter()
                .map(|n| Choice::new(format!("{n} px"), n == cur_size, move |_, cx| look_update(cx, |s| s.look_text_font_size = n as f32)))
                .collect()
        }),
    ));
    // which file types DirectLook previews
    v.push(card(
        p,
        L::ListFilter,
        t!("Önizlenecek dosyalar"),
        None,
        ldropdown(
            "look-ext-mode",
            p,
            l.look_ext_allow_mode,
            vec![(false, t!("Hepsi, listedekiler hariç").to_string()), (true, t!("Yalnızca listedekiler").to_string())],
            |s, v| s.look_ext_allow_mode = v,
        ),
    ));
    let allow = l.look_ext_allow_mode;
    let list = if allow { l.look_ext_allowlist.clone() } else { l.look_ext_blocklist.clone() };
    let shown = if list.trim().is_empty() { "—".to_string() } else { list.clone() };
    v.push(card(
        p,
        L::CircleSlash,
        if allow { t!("Önizlenecek uzantılar") } else { t!("Önizlenmeyecek uzantılar") },
        Some(&shown),
        button("look-ext-edit", p, t!("Düzenle…"), move |window, cx| {
            let ok = crate::prompt::Button::new(t!("Kaydet"), crate::prompt::Kind::Primary, move |text, _, cx| {
                let text = normalize_exts(&text.unwrap_or_default());
                look_update(cx, |s| if allow { s.look_ext_allowlist = text } else { s.look_ext_blocklist = text });
                Ok(())
            });
            crate::prompt::show(
                if allow { t!("Önizlenecek uzantılar") } else { t!("Önizlenmeyecek uzantılar") },
                Some(t!("Noktalı virgülle ayırın, örneğin: .iso; .insv; .psd").to_string()),
                Some((list.clone(), ".iso; .insv".to_string())),
                vec![ok, crate::prompt::Button::cancel()],
                window,
                cx,
            );
        }),
    ));
    v
}

/// "iso, .PSD ;; insv" → ".iso;.psd;.insv": dots added, lowercase, no duplicates.
fn normalize_exts(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for part in text.split([';', ',', ' ']) {
        let p = part.trim().trim_start_matches('*').to_lowercase();
        if p.is_empty() || p == "." {
            continue;
        }
        let e = if p.starts_with('.') { p } else { format!(".{p}") };
        if !out.contains(&e) {
            out.push(e);
        }
    }
    out.join(";")
}

#[cfg(test)]
mod ext_tests {
    #[test]
    fn extension_lists_are_normalized() {
        assert_eq!(super::normalize_exts("iso, .PSD ;; insv *.Mkv .iso"), ".iso;.psd;.insv;.mkv");
        assert_eq!(super::normalize_exts("  "), "");
    }
}

fn advanced(p: &Palette, s: &Settings, cx: &App) -> Vec<AnyElement> {
    #[cfg(windows)]
    let start_on = rf_mac::dialogs::starts_with_windows();
    // (the hybrid renderer and its counters are the Windows fork of GPUI; macOS always draws on Metal)
    #[cfg(windows)]
    let live = {
        let load = hybrid::load_snapshot();
        let pct = |v: Option<f32>| v.map(crate::i18n::pct).unwrap_or_else(|| "—".into());
        format!(
            "{} {}  {} {}  {} {}  {} {:.1} ms  {} {}",
            t!("Şu an:"),
            hybrid::current_backend_label(),
            t!("GPU yükü"),
            pct(load.gpu_percent),
            t!("CPU yükü"),
            pct(load.cpu_percent),
            t!("son kare"),
            load.last_frame_ms,
            hybrid::switch_count(),
            t!("geçiş")
        )
    };
    #[cfg(windows)]
    let dfm_on = crate::DEFAULT_FM.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(windows)]
    let dialogs_on = crate::FILE_DIALOGS.load(std::sync::atomic::Ordering::Relaxed);
    // (only looks: the copy is made when the switch is turned on)
    #[cfg(windows)]
    let has_dll = std::env::current_exe().is_ok_and(|e| e.with_file_name(rf_mac::dialog_reg::DLL_NAME).exists());
    // while Brysk is the default file manager: archives can be given to it too (only the
    // user can pick the default app, in Windows' own page)
    #[cfg(windows)]
    let archives = dfm_on.then(|| {
        card(
            p,
            L::FileArchive,
            t!("Arşivleri Brysk ile aç"),
            Some(t!("Zip, 7z, rar, tar için varsayılan uygulama Windows'ta seçilir. Açılan sayfada Brysk'ı varsayılan yapın.")),
            button("dfm-arch", p, t!("Varsayılan uygulamalar"), |_, _| {
                let page = format!("ms-settings:defaultapps?registeredAppUser={}", rf_mac::default_fm::APP_NAME);
                if let Err(e) = rf_mac::shell::open(std::path::Path::new(&page)) {
                    log::warn!("default apps page: {e:#}");
                }
            }),
        )
    });
    let mut out = vec![
        link_row(p, "export", L::Upload, t!("Ayarları dışa aktar"), None, |window, cx| pick_into(window, cx, t!("Ayarları dışa aktar"), PickTarget::Export)),
        link_row(p, "import", L::Download, t!("Ayarları içe aktar"), None, |window, cx| pick_into(window, cx, t!("Ayarları içe aktar"), PickTarget::Import)),
        link_row(p, "edit-file", L::FilePen, t!("Ayar dosyasını düzenle"), None, |_, _| {
            if let Some(path) = settings::path() {
                std::thread::spawn(move || {
                    // TextEdit (or the default app) on macOS; Notepad on Windows, as it always was
                    #[cfg(windows)]
                    let _ = std::process::Command::new("notepad.exe").arg(&path).spawn();
                    #[cfg(not(windows))]
                    if let Err(e) = rf_mac::shell::open(&path) {
                        log::warn!("open settings.toml: {e:#}");
                    }
                });
            }
        }),
        #[cfg(windows)]
        card(
            p,
            L::Power,
            t!("Windows başladığında Brysk'ı aç"),
            None,
            switch("start-win", p, start_on, move |window, _| {
                if let Ok(exe) = std::env::current_exe() {
                    if let Err(e) = rf_mac::dialogs::set_start_with_windows(&exe, !start_on) {
                        log::warn!("start with Windows: {e}");
                    }
                }
                window.refresh();
            }),
        ),
        card(
            p,
            L::PanelBottom,
            t!("Pencere kapatılınca arka planda çalışmaya devam et"),
            Some(if cfg!(target_os = "macos") {
                crate::i18n::tx("Tüm pencereler kapanınca Brysk'ı ve HyperSearch'ü çalışır tut. Çık (⌘Q), Brysk'ı kapatır.", "Keep Brysk and HyperSearch running when all windows close. Quit (⌘Q) exits Brysk.")
            } else {
                t!("Bildirim alanında bir simge kalır; yeni pencere anında açılır")
            }),
            sw("background", p, s.run_in_background, |s, v| s.run_in_background = v),
        ),
        // (notification delivery is `rf_mac::tray::notify`: a no-op on macOS until UNUserNotificationCenter is wired, so the switch would
        // promise a notification that never comes)
        #[cfg(windows)]
        card(
            p,
            L::Bell,
            t!("Uzun işlemler bitince bildirim göster"),
            Some(t!("Kopyalama, taşıma, sıkıştırma 10 saniyeden uzun sürdüyse ve Brysk önde değilse")),
            sw("notify-ops", p, s.notify_long_ops, |s, v| s.notify_long_ops = v),
        ),
        card(
            p,
            L::ListChecks,
            t!("Aktarım ilerlemesi"),
            None,
            dropdown(
                "transfer-progress",
                p,
                s.transfer_progress,
                vec![
                    (crate::settings::TransferProgress::StatusBar, t!("Durum çubuğu").into()),
                    (crate::settings::TransferProgress::FloatingCard, t!("Yüzen kart").into()),
                    (crate::settings::TransferProgress::StatusCenter, t!("Yalnız Durum Merkezi").into()),
                ],
                |s, v| s.transfer_progress = v,
            ),
        ),
        section(p, t!("Performans")),
        #[cfg(windows)]
        card(
            p,
            L::Zap,
            t!("Hızlı dosya işlemleri"),
            Some(t!("Kopyalama, başka sürücüye taşıma ve kalıcı silme kendi paralel motorumuzla. Kapalıyken her şey Windows'un motoruyla yapılır.")),
            sw("fast-ops", p, s.fast_file_ops, |s, v| s.fast_file_ops = v),
        ),
        card(
            p,
            L::ShieldCheck,
            t!("Kopyaları doğrula"),
            None,
            dropdown(
                "copy-verify",
                p,
                s.copy_verify,
                vec![
                    (crate::settings::CopyVerify::Off, t!("Kapalı").into()),
                    (crate::settings::CopyVerify::Quick, t!("Hızlı: boyut ve tarih").into()),
                    (crate::settings::CopyVerify::Full, t!("Tam: içerik").into()),
                ],
                |s, v| s.copy_verify = v,
            ),
        ),
        card(
            p,
            L::Gauge,
            t!("Kopyalama hız sınırı"),
            None,
            dropdown(
                "copy-limit",
                p,
                s.copy_speed_limit,
                std::iter::once((0, t!("Sınırsız").to_string())).chain([5u32, 10, 25, 50, 100, 250].into_iter().map(|m| (m, format!("{m} MB/s")))).collect(),
                |s, v| s.copy_speed_limit = v,
            ),
        ),
        // (the status bar's performance row includes the GPU/CPU badge, whose click cycles the Windows hybrid renderer; on macOS the
        // badge would be a dead control, so the setting is left out until the badge is platform-aware)
        #[cfg(windows)]
        card(
            p,
            L::Activity,
            t!("Durum çubuğunda performans bilgisi"),
            Some(t!("Klasörün listelenme süresi ve çizim yöntemi (GPU / CPU)")),
            sw("perf-info", p, s.show_perf_info, |s, v| s.show_perf_info = v),
        ),
        // (the hybrid GPU/CPU renderer is the Windows fork of GPUI; macOS always draws on Metal, so a renderer choice would do nothing)
        #[cfg(windows)]
        shell(p)
            .child(card_body(
                p,
                L::Activity,
                t!("Çizim yöntemi").into(),
                Some(t!("Otomatik: açılışta ekran kartı denetlenir, sorun yoksa arayüz GPU ile çizilir. GPU doluyken (oyun, render) CPU'ya geçer, boşalınca geri döner. Geçiş fark edilmez.").into()),
                Some(dropdown(
                    "renderer",
                    p,
                    s.renderer,
                    vec![(RendererPref::Auto, t!("Otomatik").into()), (RendererPref::Gpu, "GPU".into()), (RendererPref::Cpu, "CPU".into())],
                    |s, v| s.renderer = v,
                )),
            ))
            .child(div().pl(px(56.)).pr_4().pb_3().text_xs().text_color(p.text_tertiary).child(live))
            .into_any_element(),
        #[cfg(windows)]
        section(p, t!("Deneysel")),
        #[cfg(windows)]
        card(
            p,
            L::AppWindow,
            t!("Varsayılan dosya yöneticisi olarak ayarla"),
            Some(t!("Klasörler ve Win+E Brysk ile açılır. Yalnızca bu kullanıcı için; istediğiniz an geri alınır.")),
            switch("dfm", p, dfm_on, move |window, _| {
                let exe = std::env::current_exe().map(|e| e.display().to_string()).unwrap_or_default();
                std::thread::spawn(move || {
                    let classes = rf_mac::default_fm::CLASSES;
                    let r = if dfm_on { rf_mac::default_fm::disable(classes) } else { rf_mac::default_fm::enable(&exe, classes) };
                    if let Err(e) = r {
                        log::warn!("default file manager: {e:#}");
                    }
                    crate::DEFAULT_FM.store(rf_mac::default_fm::is_enabled(classes), std::sync::atomic::Ordering::Relaxed);
                });
                window.refresh();
            }),
        ),
    ];
    #[cfg(windows)]
    out.extend(archives);
    // other apps' Open / Save / folder dialogs show Brysk (needs rustyfiles_dialog.dll)
    #[cfg(windows)]
    out.push(card(
        p,
        L::FolderOpen,
        t!("Aç / Kaydet pencerelerinde Brysk"),
        Some(if has_dll {
            t!("Uygulamaların dosya açma, kaydetme ve klasör seçme pencereleri Brysk ile açılır. Pencereye kendi seçeneklerini ekleyen uygulamalarda Windows'un penceresi açılır. Açık uygulamalarda, yeniden başlatınca geçerli olur.")
        } else {
            t!("rustyfiles_dialog.dll bulunamadı: Brysk'ı kurulum betiğiyle kurun.")
        }),
        switch("dlg", p, dialogs_on, move |window, _| {
            if !has_dll && !dialogs_on {
                return;
            }
            std::thread::spawn(move || {
                let classes = rf_mac::dialog_reg::CLASSES;
                let r = match (dialogs_on, crate::dialog_dll()) {
                    (true, _) => rf_mac::dialog_reg::disable(classes),
                    (false, Some(dll)) => rf_mac::dialog_reg::enable(&dll, classes),
                    (false, None) => Ok(()),
                };
                if let Err(e) = r {
                    log::warn!("file dialogs: {e:#}");
                }
                crate::FILE_DIALOGS.store(rf_mac::dialog_reg::is_enabled(classes), std::sync::atomic::Ordering::Relaxed);
            });
            window.refresh();
        }),
    ));
    out.extend([
        card(
            p,
            L::FolderTree,
            t!("Düzleştirme seçeneğini göster"),
            None,
            sw("flatten", p, s.show_flatten, |s, v| s.show_flatten = v),
        ),
        card(
            p,
            L::ScrollText,
            t!("Günlük dosyası"),
            None,
            button("log-open", p, t!("Klasörde göster"), |_, cx| {
                if let Some(path) = crate::logfile::path() {
                    crate::workspace::route_ipc(format!("{}{}", crate::workspace::SELECT_PREFIX, path.display()), cx);
                }
            }),
        ),
    ]);
    // the thumbnail cache's limit and a clear button (thumb_cache.rs)
    out.push(section(p, t!("Önbellek")));
    out.extend(crate::thumb_cache::cards(p, s, cx));
    out
}

fn open_url(url: &'static str) {
    std::thread::spawn(move || {
        match std::process::Command::new("/usr/bin/open").arg(url).status() {
            Ok(status) if status.success() => {},
            result => log::warn!("open browser for {url}: {result:?}"),
        }
    });
}

/// The upstream project and licence, always shown in About → Open source.
const UPSTREAM_URL: &str = "https://github.com/gelenmedya/rustyfiles";
const BRYSK_URL: &str = "https://github.com/rexmont/brysk";
const NOTICE_URL: &str = "https://github.com/MaoRM93/iFinder/blob/main/NOTICE";

/// The attribution notices travel beside LICENSE in every packaged build.
fn bundled_notice_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    #[cfg(target_os = "macos")]
    {
        Some(exe.parent()?.parent()?.join("Resources").join("NOTICE"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some(exe.with_file_name("NOTICE"))
    }
}

fn open_bundled_notices() {
    std::thread::spawn(|| {
        let target = bundled_notice_path()
            .filter(|p| p.is_file())
            .unwrap_or_else(|| std::path::PathBuf::from(NOTICE_URL));
        if let Err(e) = rf_mac::shell::open(&target) {
            log::warn!("open licence: {e:#}");
        }
    });
}

/// Sparkle supplies the native release notes, download and installation windows.
#[cfg(target_os = "macos")]
fn update_card(p: &Palette, _s: &Settings) -> AnyElement {
    use crate::installer::State;
    let state = crate::installer::state();
    let text = match &state {
        State::NotInstalled => Some(crate::i18n::tx("Bu geliştirme kopyası uygulama paketi olmadan güncellenemez.", "This development copy needs its app bundle to update.").to_string()),
        State::Checking => Some(t!("Denetleniyor…").to_string()),
        State::UpToDate => Some(crate::i18n::tx("Uyumlu yeni bir güncelleme yok.", "No compatible updates are available.").to_string()),
        State::Available(version) => Some(format!("iFinder {version} — {}", crate::i18n::tx("güncelleme var", "update available"))),
        State::Installing => Some(crate::i18n::tx("Güncellemeden önce etkin dosya işlemlerinin bitmesi bekleniyor.", "Waiting for active file operations before updating.").to_string()),
        State::Failed(error) => Some(format!("{} {error}", t!("Denetlenemedi:"))),
        _ => None,
    };
    let available = matches!(state, State::Available(_));
    let control = if matches!(state, State::NotInstalled | State::Installing) {
        div().into_any_element()
    } else {
        button("upd-check", p, if available { crate::i18n::tx("Güncellemeyi göster…", "View Update…") } else { crate::i18n::tx("Güncellemeleri Denetle…", "Check for Updates…") }, |window, cx| {
            crate::installer::show_update(window, cx, true);
            window.refresh();
            cx.refresh_windows();
        })
    };
    shell(p)
        .child(card_body(
            p,
            L::RefreshCw,
            t!("Güncellemeler").into(),
            text.map(Into::into),
            Some(control),
        ))
        .into_any_element()
}

/// Update status and the button that fits it (Settings → About).
#[cfg(not(target_os = "macos"))]
fn update_card(p: &Palette, s: &Settings) -> AnyElement {
    use crate::installer::State;
    let state = crate::installer::state();
    let text = match &state {
        State::NotInstalled => t!("Bu kopya kurulum programıyla kurulmadı: güncellemeleri GitHub'dan indirin.").to_string(),
        State::Idle => t!("Güncellemeler GitHub'dan gelir.").to_string(),
        State::Checking => t!("Denetleniyor…").to_string(),
        State::UpToDate => t!("Brysk güncel.").to_string(),
        State::Downloading(v, pct) => format!("{} {v}  %{pct}", t!("İndiriliyor:")),
        State::Ready(v) => format!("{} {v}. {}", t!("İndirildi:"), t!("Yeniden başlatınca uygulanır.")),
        State::Failed(e) => format!("{} {e}", t!("Denetlenemedi:")),
    };
    let control = match state {
        State::NotInstalled => button("upd-web", p, t!("Sürümler sayfası"), |_, _| open_url(RELEASES_URL)),
        State::Ready(_) => button("upd-restart", p, t!("Yeniden başlat ve güncelle"), |_, _| {
            std::thread::spawn(crate::installer::restart_to_update);
        }),
        State::Checking | State::Downloading(..) => div().into_any_element(),
        _ => button("upd-check", p, t!("Güncellemeleri denetle"), |window, cx| {
            check_updates_now(cx);
            window.refresh();
        }),
    };
    let _ = s;
    let icon = match state {
        State::Downloading(..) => L::Download,
        State::Ready(_) => L::CircleCheck,
        _ => L::RefreshCw,
    };
    // behind the row: a light sweeping while checking, a bar filling while downloading, full when done
    let tint = p.accent;
    let layer = match state {
        State::Checking => Some(
            glow(tint, 0.22)
                .w(relative(0.3))
                .with_animation(
                    "upd-sweep",
                    Animation::new(std::time::Duration::from_millis(1200)).repeat().with_easing(ease_in_out),
                    |el, t| el.left(relative(-0.3 + 1.3 * t)),
                )
                .into_any_element(),
        ),
        State::Downloading(_, pct) => Some(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(relative(pct as f32 / 100.0))
                .overflow_hidden()
                .bg(tint.opacity(0.18))
                .child(
                    // a soft highlight running along the filled part
                    glow(tint, 0.2)
                        .w(px(120.))
                        .with_animation(
                            "upd-run",
                            Animation::new(std::time::Duration::from_millis(1000)).repeat(),
                            |el, t| el.left(relative(-0.2 + 1.2 * t)),
                        ),
                )
                .into_any_element(),
        ),
        State::Ready(_) => Some(div().absolute().inset_0().bg(tint.opacity(0.14)).into_any_element()),
        _ => None,
    };
    shell(p)
        .relative()
        .overflow_hidden()
        .when(matches!(state, State::Ready(_)), |d| d.border_color(tint.opacity(0.6)))
        .children(layer)
        .child(card_body(p, icon, t!("Güncellemeler").into(), Some(text.into()), Some(control)))
        .into_any_element()
}

/// A soft band of light: transparent at both edges, `alpha` in the middle.
#[cfg(not(target_os = "macos"))]
fn glow(c: Hsla, alpha: f32) -> Div {
    let half = |from: f32, to: f32| {
        div().flex_1().h_full().bg(linear_gradient(90., linear_color_stop(c.opacity(from), 0.), linear_color_stop(c.opacity(to), 1.)))
    };
    div().absolute().top_0().bottom_0().flex().child(half(0., alpha)).child(half(alpha, 0.))
}

/// "Check for updates": runs off the UI thread and redraws while it checks and downloads.
#[cfg(not(target_os = "macos"))]
pub(crate) fn check_updates_now(cx: &mut App) {
    // (the beta switch as it is now: the check itself runs off this thread)
    crate::installer::set_beta_updates(cx.global::<Settings>().beta_updates);
    cx.spawn(async move |cx| {
        let run = cx.background_executor().spawn(async { crate::installer::check() });
        crate::installer::redraw_while_busy(cx).await;
        run.await;
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

const REPO_URL: &str = "https://github.com/MaoRM93/iFinder";
const SITE_URL: &str = "https://github.com/MaoRM93/iFinder";
const ISSUES_URL: &str = "https://github.com/MaoRM93/iFinder/issues/new";
const RELEASES_URL: &str = "https://github.com/MaoRM93/iFinder/releases";

static RUSTYFILES_ICON: std::sync::LazyLock<Option<std::sync::Arc<RenderImage>>> =
    std::sync::LazyLock::new(|| credit_png(include_bytes!("../assets/rustyfiles.png")));
static BRYSK_ICON: std::sync::LazyLock<Option<std::sync::Arc<RenderImage>>> =
    std::sync::LazyLock::new(|| credit_png(include_bytes!("../assets/brysk.png")));
static MACEVERYTHING_ICON: std::sync::LazyLock<Option<std::sync::Arc<RenderImage>>> =
    std::sync::LazyLock::new(|| credit_png(include_bytes!("../assets/maceverything.png")));
pub(crate) static FINDER_REPLACE_ICON: std::sync::LazyLock<Option<std::sync::Arc<RenderImage>>> =
    std::sync::LazyLock::new(|| rf_mac::thumbs::render_svg_rect_to_bgra(include_str!("../assets/finder-replace.svg"), 282, 101)
        .and_then(|image| crate::image_cache::to_render_image(&image)));

pub(crate) fn finder_next_wordmark(dark: bool) -> Option<std::sync::Arc<RenderImage>> {
        static BRAND_LIGHT: std::sync::OnceLock<Option<std::sync::Arc<RenderImage>>> = std::sync::OnceLock::new();
        static BRAND_DARK: std::sync::OnceLock<Option<std::sync::Arc<RenderImage>>> = std::sync::OnceLock::new();
        let cell = if dark { &BRAND_DARK } else { &BRAND_LIGHT };
        cell.get_or_init(|| {
            rf_mac::thumbs::brand_wordmark(dark).and_then(|b| crate::image_cache::to_render_image(&b))
        })
        .clone()
}

fn about(p: &Palette, cx: &mut App) -> Vec<AnyElement> {
    let ver = crate::installer::version_full();
    let pp = *p;
    let s = cx.global::<Settings>().clone();
    let brand_img = finder_next_wordmark(p.dark);
    let header = v_flex()
        .pt_1()
        .pb_3()
        .gap_2()
        .child(
            h_flex()
                .w_full()
                .justify_between()
                .items_end()
                .gap_3()
                .child(match brand_img {
                    Some(im) => img(im).w(px(185.)).h(px(40.)).object_fit(ObjectFit::Contain).into_any_element(),
                    None => div().text_2xl().font_weight(FontWeight::BOLD).text_color(p.text).child("iFinder").into_any_element(),
                })
                .child(div().flex_shrink_0().text_right().text_sm().text_color(p.text_secondary).child(ver)),
        )
        .child(
            div()
                .text_sm()
                .text_color(p.text_secondary)
                .child("为您的 Mac 文件资源管理器提质增效"),
        )
        .into_any_element();
    vec![
        header,
        update_card(p, &s),
        #[cfg(target_os = "macos")]
        card(
            p,
            L::RefreshCw,
            crate::i18n::tx("Güncellemeleri kendiliğinden denetle", "Check for updates automatically"),
            None,
            sw("auto-check-upd", p, crate::installer::automatic_checks(), |_, on| crate::installer::set_automatic_checks(on)),
        ),
        section(p, "GitHub"),
        link_row(p, "site", L::Globe, crate::i18n::tx("Proje sayfası", "Project page"), None, |_, _| open_url(SITE_URL)),
        link_row(p, "gh-issue", L::MessageSquare, t!("Hata bildir ya da öneride bulun"), None, |_, _| open_url(ISSUES_URL)),
        link_row(p, "gh-notes", L::ScrollText, t!("Sürüm notları"), None, |_, _| open_url(RELEASES_URL)),
        section(p, t!("Yardım ve destek")),
        link_row(p, "open-log", L::FolderOpen, t!("Kayıt ve ayar klasörünü aç"), None, |_, _| {
            if let Some(d) = settings::app_dir() {
                std::thread::spawn(move || {
                    if let Err(e) = rf_mac::shell::open(&d) {
                        log::warn!("open settings folder: {e:#}");
                    }
                });
            }
        }),
        section(p, "致谢"),
        credit_row(p, "upstream", "rustyfiles", UPSTREAM_URL, RUSTYFILES_ICON.clone()),
        credit_row(p, "brysk-source", "Brysk", BRYSK_URL, BRYSK_ICON.clone()),
        credit_row(
            p,
            "maceverything-source",
            "MacEverything",
            "https://github.com/MaoRM93/EverythinginMac",
            MACEVERYTHING_ICON.clone(),
        ),
        credit_row(
            p,
            "finder-replace-source",
            "finder-replace",
            "https://github.com/mishamyrt/finder-replace",
            FINDER_REPLACE_ICON.clone(),
        ),
        link_row(
            p,
            "license",
            L::ScrollText,
            crate::i18n::tx("Lisans ve bildirimler", "Licence and notices"),
            None,
            |_, _| open_bundled_notices(),
        ),
        expander(
            "libs",
            p,
            L::Library,
            t!("Üçüncü taraf kütüphaneler"),
            None,
            None,
            move || {
                let libs: &[&str] = &[
                    "Sparkle",
                    "GPUI, gpui-kit",
                    "objc2, block2, dispatch2",
                    "core-foundation",
                    "finder-replace (Rust port)",
                    "RE2, Abseil",
                    "FilmCraft",
                    "Lucide icons",
                    "7-Zip (7zz)",
                    "libarchive (macOS)",
                    "zip, flate2, zstd, rarchive, hadris",
                    "resvg, tiny-skia",
                    "syntect, image, rayon",
                    "notify",
                    "chrono, serde, toml",
                ];
                libs.iter()
                    .map(|n| sub(&pp, n, None, div().into_any_element()))
                    .collect()
            },
            cx,
        ),
    ]
}

/// Shows or hides a section of the Home page (`Settings::home_hidden`).
fn show_home_section(s: &mut Settings, key: &str, show: bool) {
    s.home_hidden.retain(|h| h != key);
    if !show {
        s.home_hidden.push(key.to_string());
    }
}

/// Shows or hides a sidebar section (`Settings::sidebar_hidden`).
fn show_section(s: &mut Settings, key: &str, show: bool) {
    s.sidebar_hidden.retain(|h| h != key);
    if !show {
        s.sidebar_hidden.push(key.to_string());
    }
}

enum PickTarget {
    BackgroundImage,
    Ide,
    Export,
    Import,
}

/// Runs the platform's file dialog on the shell thread (the AppKit panel is dispatched to the main thread there) and applies the
/// result.
fn pick_into(_window: &mut Window, cx: &mut App, title: &str, target: PickTarget) {
    let title = title.to_string();
    let (tx, rx) = futures::channel::oneshot::channel::<Option<std::path::PathBuf>>();
    let images = [(t!("Resimler"), "*.png;*.jpg;*.jpeg;*.webp;*.bmp;*.gif")];
    let exe = [(t!("Programlar"), "*.exe;*.cmd;*.bat")];
    let toml = [(t!("Ayar dosyası"), "*.toml")];
    let (images, exe, toml) = (
        images.map(|(a, b)| (a.to_string(), b.to_string())),
        exe.map(|(a, b)| (a.to_string(), b.to_string())),
        toml.map(|(a, b)| (a.to_string(), b.to_string())),
    );
    let kind = match target {
        PickTarget::BackgroundImage => 0,
        PickTarget::Ide => 1,
        PickTarget::Export => 2,
        PickTarget::Import => 3,
    };
    rf_mac::sta::run(move |owner| {
        use rf_mac::dialogs::{Pick, pick};
        fn f(v: &[(String, String)]) -> Vec<(&str, &str)> {
            v.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect()
        }
        let r = match kind {
            0 => pick(owner, &title, Pick::File { filters: &f(&images) }),
            1 => pick(owner, &title, Pick::File { filters: &f(&exe) }),
            2 => pick(owner, &title, Pick::Save { filters: &f(&toml), default_name: "Brysk-ayarlar.toml" }),
            _ => pick(owner, &title, Pick::File { filters: &f(&toml) }),
        };
        let _ = tx.send(r);
    });
    cx.spawn(async move |cx| {
        let Ok(Some(path)) = rx.await else { return };
        let _ = cx.update(|cx| match kind {
            0 => settings::update(cx, |s| s.background_image = Some(path)),
            1 => settings::update(cx, |s| s.ide_path = path.display().to_string()),
            2 => {
                let s = cx.global::<Settings>().clone();
                std::thread::spawn(move || {
                    if let Ok(text) = toml::to_string_pretty(&s) {
                        let _ = std::fs::write(&path, text);
                    }
                });
            }
            _ => {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    if let Ok(new) = Settings::parse_lenient_pub(text.trim_start_matches('\u{feff}')) {
                        // keep this machine's window placement and session
                        settings::update(cx, |s| {
                            let (window, tabs, active) = (s.window, s.session_tabs.clone(), s.session_active);
                            *s = new;
                            s.window = window;
                            s.session_tabs = tabs;
                            s.session_active = active;
                        });
                    }
                }
            }
        });
    })
    .detach();
}

#[cfg(test)]
mod search_tests {
    use super::{COLLECT, COLLECT_AT, Found, PAGES, Page, matching};
    use crate::settings::Settings;
    use crate::theme::Palette;

    #[test]
    fn search_highlight_holds_then_fades_away() {
        assert_eq!(super::reveal_opacity(0.), 0.18);
        assert_eq!(super::reveal_opacity(0.25), 0.18);
        let mut previous = 0.18;
        for step in 26..=100 {
            let opacity = super::reveal_opacity(step as f32 / 100.);
            assert!((0. ..=previous).contains(&opacity));
            previous = opacity;
        }
        assert_eq!(super::reveal_opacity(1.), 0.);
    }

    #[test]
    fn settings_are_found_by_every_word_of_the_query() {
        let f = |title: &str, desc: Option<&str>, page: Page| Found { title: title.into(), desc: desc.map(str::to_string), page, expander: None };
        let all = vec![
            f("Arşivleri klasör gibi aç", Some("ZIP, 7z ve tar dosyaları"), Page::Files),
            f("Önizleme paneli", None, Page::Layout),
            f("Önizleme paneli", None, Page::Layout),
            f("İlerleme çubuğu", None, Page::Appearance),
        ];
        let titles = |q: &str| matching(all.clone(), q).into_iter().map(|f| f.title).collect::<Vec<_>>();
        assert_eq!(titles("arşiv"), vec!["Arşivleri klasör gibi aç"]);
        // a word of the description; every word must be there
        assert_eq!(titles("zip klasör"), vec!["Arşivleri klasör gibi aç"]);
        assert!(titles("zip panel").is_empty());
        // the same setting drawn twice is one result; the Turkish İ folds
        assert_eq!(titles("ÖNİZLEME"), vec!["Önizleme paneli"]);
        assert_eq!(titles("ilerleme"), vec!["İlerleme çubuğu"]);
        assert!(titles("   ").is_empty());
    }

    /// Builds the Dock page the way the search does (the builders note their texts) and returns what was noted.
    #[cfg(windows)]
    fn noted_on_the_dock_page(s: &Settings, p: &Palette) -> Vec<Found> {
        COLLECT.with(|c| *c.borrow_mut() = Some(Vec::new()));
        COLLECT_AT.with(|a| a.set((Page::Dock, None)));
        let _ = crate::dock_page::page(p, s, None);
        COLLECT.with(|c| c.borrow_mut().take()).unwrap_or_default()
    }

    #[test]
    #[cfg(windows)]
    fn the_weather_from_position_card_stands_directly_after_the_weather_city_row() {
        crate::dock_page::while_turkish(|| {
            let p = Palette::light();
            let s = Settings { dock_enabled: true, ..Default::default() };
            let titles: Vec<String> = noted_on_the_dock_page(&s, &p).into_iter().map(|f| f.title).collect();
            let city = titles.iter().position(|t| t == "Hava durumu şehri").expect("the city row");
            assert_eq!(titles.get(city + 1).map(String::as_str), Some("Konumumu kullan"), "{titles:?}");
            // and it is in the left island's section, not after the last one: the next row after it is the middle island's first
            assert!(city + 2 < titles.len(), "the page goes on after the card: {titles:?}");
            assert_eq!(titles.iter().filter(|t| *t == "Konumumu kullan").count(), 1);
        });
    }

    #[test]
    #[cfg(windows)]
    fn the_dock_page_follows_the_look_page_and_the_search_finds_every_dock_setting_on_it() {
        crate::dock_page::while_turkish(|| {
            let at = |pg: Page| PAGES.iter().position(|x| x.0 == pg).unwrap();
            assert_eq!(at(Page::Dock), at(Page::Appearance) + 1, "the Dock page comes right after Görünüm");
            for p in [Palette::light(), Palette::dark()] {
                // dock off (the dimmed rows) and on (the live ones): the same texts are noted either way
                for dock_enabled in [false, true] {
                    let s = Settings { dock_enabled, ..Default::default() };
                    let noted = noted_on_the_dock_page(&s, &p);
                    let entries = crate::dock_page::entries();
                    // (the weather-from-position card stands right after the weather city's row, inside the page, and notes its texts too)
                    // (and the card of the right island's own buttons, at the end of the right island's section: one more)
                    // (and the card of what our control centre shows, right under that switch: one more)
                    let extra = crate::dock::weather_card::cards(&p, &s).len() + 2;
                    assert_eq!(noted.len(), entries.len() + extra, "one card per entry, none dropped and none twice");
                    assert_eq!(noted.last().map(|f| f.title.as_str()), Some("Durum simgeleri"), "the buttons' card closes the page");
                    for e in &entries {
                        // searched by its own title, and by a word of its description, it is found and opens the Dock page
                        let hits = matching(noted.clone(), e.title);
                        assert!(hits.iter().any(|f| f.title == e.title && f.page == Page::Dock), "{} is not found by its title", e.field);
                        if let Some(d) = e.desc {
                            let word = d.split_whitespace().find(|w| w.chars().count() > 6).unwrap_or(d);
                            assert!(matching(noted.clone(), word).iter().any(|f| f.title == e.title), "{} is not found by `{word}`", e.field);
                        }
                    }
                    assert!(noted.iter().all(|f| f.page == Page::Dock));
                }
            }
        });
    }
}

#[cfg(all(test, windows))]
mod desktop_page_tests {
    use super::{COLLECT, COLLECT_AT, Found, PAGES, Page, experimental, matching, page_title};
    use crate::settings::Settings;
    use crate::theme::Palette;

    fn noted_on_the_desktop_page(s: &Settings, p: &Palette) -> Vec<Found> {
        COLLECT.with(|c| *c.borrow_mut() = Some(Vec::new()));
        COLLECT_AT.with(|a| a.set((Page::Desktop, None)));
        let _ = crate::desktop_page::page(p, s);
        COLLECT.with(|c| c.borrow_mut().take()).unwrap_or_default()
    }

    #[test]
    fn the_desktop_page_follows_the_dock_page_and_the_search_finds_every_desktop_setting_on_it() {
        crate::dock_page::while_turkish(|| {
            let at = |pg: Page| PAGES.iter().position(|x| x.0 == pg).unwrap();
            assert_eq!(at(Page::Desktop), at(Page::Dock) + 1, "the Masaüstü page comes right after Dock");
            for p in [Palette::light(), Palette::dark()] {
                for dock_enabled in [false, true] {
                    let s = Settings { dock_enabled, ..Default::default() };
                    let noted = noted_on_the_desktop_page(&s, &p);
                    let entries = crate::desktop_page::entries();
                    assert_eq!(noted.len(), entries.len(), "one card per entry, none dropped and none twice");
                    for e in &entries {
                        let hits = matching(noted.clone(), e.title);
                        assert!(hits.iter().any(|f| f.title == e.title && f.page == Page::Desktop), "{} is not found by its title", e.field);
                    }
                }
            }
        });
    }

    #[test]
    fn both_experimental_pages_are_marked_and_the_mark_is_not_part_of_their_names() {
        crate::dock_page::while_turkish(|| {
            let exp: Vec<Page> = PAGES.iter().map(|x| x.0).filter(|p| experimental(*p)).collect();
            assert_eq!(exp, [Page::Dock, Page::Desktop], "exactly these two");
            for (page, _, name) in PAGES {
                let title = page_title(page, name);
                if experimental(page) {
                    assert!(title.starts_with(name) && title.ends_with("(deneysel)"), "{title}");
                    assert!(!name.contains("eney"), "the name in the list stays plain so the search and the translation find it: {name}");
                } else {
                    assert_eq!(title, name, "a page that is not experimental is not marked");
                }
            }
            // the mark and the title word have their English pair
            let en: std::collections::HashSet<&str> = crate::i18n_en::EN.iter().map(|(k, _)| *k).collect();
            assert!(en.contains("Deneysel") && en.contains("deneysel"));
            assert!(en.contains("Masaüstü"));
        });
    }

    /// The text of the function that starts with `signature`, from its opening brace to the matching closing one (string literals are
    /// skipped, so a brace inside a text does not count). The page's own braces end it, not a marker comment that may be moved.
    fn fn_body<'a>(src: &'a str, signature: &str) -> &'a str {
        let start = src.find(signature).unwrap_or_else(|| panic!("{signature} is not in the file any more"));
        let open = start + src[start..].find('{').expect("a body");
        let (mut depth, mut in_str, mut esc) = (0usize, false, false);
        for (i, c) in src[open..].char_indices() {
            if in_str {
                match (esc, c) {
                    (true, _) => esc = false,
                    (false, '\\') => esc = true,
                    (false, '"') => in_str = false,
                    _ => {}
                }
                continue;
            }
            match c {
                '"' => in_str = true,
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return &src[open..open + i + 1];
                    }
                }
                _ => {}
            }
        }
        panic!("{signature} has no closing brace");
    }

    #[test]
    fn the_body_finder_stops_at_the_functions_own_closing_brace() {
        let src = "fn a() { let s = \"}{\"; if x { y } }
fn b() { z }";
        assert_eq!(fn_body(src, "fn a("), "{ let s = \"}{\"; if x { y } }");
        assert_eq!(fn_body(src, "fn b("), "{ z }");
    }

    #[test]
    fn nothing_of_the_dock_or_the_desktop_is_on_the_developer_or_advanced_page() {
        // the pages' builders live in this file: their source must not read or write a dock_*, shell_* (but shell_submenu) or desktop_* field
        let src = include_str!("settings_view.rs");
        let dev = fn_body(src, "fn dev(p: &Palette");
        let adv = fn_body(src, "fn advanced(p: &Palette");
        // (a finder that found the wrong text would let anything through: both pages are long and are made of rows)
        assert!(dev.len() > 300 && adv.len() > 300, "{} {}", dev.len(), adv.len());
        for (name, body) in [("dev", dev), ("advanced", adv)] {
            for needle in [".dock_", ".shell_desktop", ".shell_win", ".shell_own", ".shell_tray", ".shell_hide", ".desktop_"] {
                assert!(!body.contains(needle), "{name} page still touches {needle}");
            }
        }
    }
}

#[cfg(test)]
mod hyperglass_tests {
    use super::{Hg, SLIDER_W, THUMB, slider_key, slider_value_at};
    use crate::settings::Settings;

    /// The list of pages gives way before the settings do: in a narrow pane it is a strip of icons, and the settings' column is
    /// then wide enough for a setting's words and its widest control side by side or one under the other.
    #[test]
    fn only_a_drives_root_has_a_drive_letter() {
        use std::path::Path;
        assert_eq!(super::drive_letter(Path::new(r"V:\")), Some('V'));
        assert_eq!(super::drive_letter(Path::new("c:")), Some('C'));
        assert_eq!(super::drive_letter(Path::new("D:/")), Some('D'));
        for other in [r"C:\Users", r"\\server\share", "", "C", r"1:\", r"C:\\"] {
            assert_eq!(super::drive_letter(Path::new(other)), None, "{other:?}");
        }
    }

    #[test]
    fn hiding_and_showing_a_drive_keeps_the_letters_once_and_in_order() {
        let mut s = crate::settings::Settings::default();
        super::set_drive_hidden(&mut s, 'v', true);
        super::set_drive_hidden(&mut s, 'D', true);
        super::set_drive_hidden(&mut s, 'V', true);
        assert_eq!(s.hidden_drives, ["D", "V"]);
        super::set_drive_hidden(&mut s, 'd', false);
        assert_eq!(s.hidden_drives, ["V"]);
        super::set_drive_hidden(&mut s, 'Z', false);
        super::set_drive_hidden(&mut s, '1', true);
        assert_eq!(s.hidden_drives, ["V"], "a drive that was not hidden, and what is no drive, change nothing");
        // a list written by hand is cleaned the first time it is changed
        s.hidden_drives = vec!["v:".into(), "x".into(), "V".into(), "?".into()];
        super::set_drive_hidden(&mut s, 'A', true);
        assert_eq!(s.hidden_drives, ["A", "V", "X"]);
    }

    #[test]
    fn a_colour_of_the_users_own_is_kept_as_rrggbb_or_refused_with_words() {
        assert_eq!(super::accent_answer("f7630c"), Ok("#F7630C".to_string()));
        assert_eq!(super::accent_answer(" #abc "), Ok("#AABBCC".to_string()));
        assert!(super::accent_answer("turuncu").is_err());
        assert!(super::accent_answer("").is_err());
        // every colour that is offered is a colour, and none is offered twice
        let unique: std::collections::HashSet<u32> = super::ACCENT_CHOICES.into_iter().collect();
        assert_eq!(unique.len(), super::ACCENT_CHOICES.len());
        assert!(super::ACCENT_CHOICES.iter().all(|c| *c <= 0xFF_FFFF));
    }

    #[test]
    fn a_narrow_pane_gets_the_strip_of_icons_and_a_readable_column() {
        assert!(!super::nav_is_strip(0.0), "a pane that was not measured yet gets the full list");
        assert!(super::nav_is_strip(480.0), "the narrowest window with the app's sidebar open");
        assert!(super::nav_is_strip(super::NAV_STRIP_BELOW - 1.0));
        assert!(!super::nav_is_strip(super::NAV_STRIP_BELOW));
        assert!(!super::nav_is_strip(1200.0));
        // the settings' column with the strip, in the narrowest pane the app's window allows (480): room for a list of the widest
        // kind (320) on a line of its own inside a card's padding, and for the words at their narrowest
        let column = 480.0 - super::NAV_STRIP_W - 48.0;
        assert!(column - 32.0 >= 320.0, "{column}");
        assert!(column - 32.0 >= super::WORDS_MIN + 34.0);
        // and with the full list just above the limit the column is no narrower than that
        assert!(super::NAV_STRIP_BELOW - super::NAV_W - 48.0 >= column - 16.0);
    }

    #[test]
    fn the_thumbs_travel_maps_to_0_through_100() {
        // a slider at x = 100: the thumb's centre runs from 100 + 9 to 100 + 220 - 9 (the classic round thumb), or from + 11 (the liquid one)
        for thumb in [THUMB, crate::liquid::SL_REST_W] {
            let at = |x: f32| slider_value_at(x, 100.0, SLIDER_W, thumb);
            assert_eq!(at(100.0), 0, "left of the track");
            assert_eq!(at(100.0 + thumb / 2.0), 0);
            assert_eq!(at(100.0 + SLIDER_W - thumb / 2.0), 100);
            assert_eq!(at(100.0 + SLIDER_W + 500.0), 100, "far right of the track, as a drag goes on past the end");
            assert_eq!(at(-300.0), 0);
            let mid = at(100.0 + SLIDER_W / 2.0);
            assert_eq!(mid, 50, "the middle of the track is the middle of the range");
            // the thumb drawn for a value is under the pointer that gave it
            for v in [0u8, 1, 37, 52, 99, 100] {
                let centre = 100.0 + f32::from(v) / 100.0 * (SLIDER_W - thumb) + thumb / 2.0;
                assert_eq!(at(centre), v);
            }
        }
        // the liquid thumb's drawn centre (liquid::slider_centre) is the pointer position that gives the value; it grows about its
        // centre while it is held, so the mapping always uses the resting width
        for v in 0..=100u8 {
            let centre = 100.0 + crate::liquid::slider_centre(SLIDER_W, f32::from(v) / 100.0);
            assert_eq!(slider_value_at(centre, 100.0, SLIDER_W, crate::liquid::SL_REST_W), v);
        }
        // a box too small to hold the thumb does not divide by zero
        assert_eq!(slider_value_at(5.0, 0.0, 0.0, THUMB), 0);
    }

    #[test]
    fn keys_move_a_slider_by_one_ten_or_to_an_end() {
        assert_eq!(slider_key(50, "right", false), Some(51));
        assert_eq!(slider_key(50, "up", false), Some(51));
        assert_eq!(slider_key(50, "left", false), Some(49));
        assert_eq!(slider_key(50, "down", false), Some(49));
        assert_eq!(slider_key(50, "right", true), Some(60));
        assert_eq!(slider_key(50, "left", true), Some(40));
        assert_eq!(slider_key(50, "pageup", false), Some(60));
        assert_eq!(slider_key(50, "pagedown", false), Some(40));
        assert_eq!(slider_key(50, "home", false), Some(0));
        assert_eq!(slider_key(50, "end", false), Some(100));
        // at the ends they stay (and are still taken, so the file list does not move)
        assert_eq!(slider_key(0, "left", false), Some(0));
        assert_eq!(slider_key(3, "left", true), Some(0));
        assert_eq!(slider_key(100, "right", false), Some(100));
        assert_eq!(slider_key(95, "pageup", false), Some(100));
        // a value the file had out of range counts as 100
        assert_eq!(slider_key(200, "left", false), Some(99));
        // other keys are not the slider's
        assert_eq!(slider_key(50, "a", false), None);
        assert_eq!(slider_key(50, "enter", false), None);
        assert_eq!(slider_key(50, "tab", false), None);
    }

    #[test]
    fn each_slider_reads_and_writes_its_own_setting() {
        let mut s = Settings::default();
        for (i, which) in Hg::ALL.into_iter().enumerate() {
            which.set(&mut s, 10 + i as u8);
        }
        assert_eq!([s.hg_frost, s.hg_tint, s.hg_refraction, s.hg_saturation, s.hg_surface], [10, 11, 12, 13, 14]);
        for (i, which) in Hg::ALL.into_iter().enumerate() {
            assert_eq!(which.get(&s), 10 + i as u8);
            assert_eq!(which as usize, i, "the slider id is the position on the card");
        }
        // a number out of range is cut on both sides
        Hg::Frost.set(&mut s, 250);
        assert_eq!(s.hg_frost, 100);
        s.hg_tint = 180;
        assert_eq!(Hg::Tint.get(&s), 100);
    }

    #[test]
    fn every_label_and_description_is_there() {
        for which in Hg::ALL {
            assert!(!which.title().is_empty() && !which.desc().is_empty());
        }
    }
}
