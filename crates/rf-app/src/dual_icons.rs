//! Dual-tone (black/primary + Windows 11 blue accent) toolbar & context-menu icons.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use gpui_kit::assets::IconName as L;
use gpui_kit::component::Icon;
use gpui_kit::{AnyElement, Hsla, ParentElement as _, div, IntoElement as _, Pixels, RenderImage, Styled as _, img};

fn svg_source(icon: L, primary: &str, accent: &str, stroke_width: &str) -> Option<String> {
    let body = match icon {
        L::CirclePlus => format!(
            r#"<circle cx="12" cy="12" r="9.5" stroke="{primary}"/><path d="M12 8v8M8 12h8" stroke="{accent}"/>"#
        ),
        L::FolderPlus => format!(
            r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z" stroke="{primary}"/><path d="M12 10v6M9 13h6" stroke="{accent}"/>"#
        ),
        L::Scissors => format!(
            r#"<path d="M20 4 8.12 15.88M14.47 14.48 20 20M8.12 8.12 12 12" stroke="{primary}"/><circle cx="6" cy="6" r="3" stroke="{accent}"/><circle cx="6" cy="18" r="3" stroke="{accent}"/>"#
        ),
        L::Copy => format!(
            r#"<path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" stroke="{accent}"/><rect width="14" height="14" x="8" y="8" rx="2" ry="2" stroke="{primary}"/>"#
        ),
        L::ClipboardPaste => format!(
            r#"<path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2" stroke="{primary}"/><rect x="8" y="2" width="8" height="4" rx="1" ry="1" stroke="{primary}"/><path d="M10 14h8M15 11l3 3-3 3" stroke="{accent}"/>"#
        ),
        L::TextCursorInput => format!(
            r#"<path d="M12 8h7a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2h-7M6 16H5a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2h1" stroke="{primary}"/><path d="M6 4a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2M10 4a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2" stroke="{accent}"/>"#
        ),
        L::Share2 => format!(
            r#"<path d="M20 13v5a3 3 0 0 1-3 3H6a3 3 0 0 1-3-3V7a3 3 0 0 1 3-3h5" stroke="{primary}"/><path d="M15 3h6v6" stroke="{accent}"/><path d="M10 14 21 3" stroke="{accent}"/>"#
        ),
        L::Radio => format!(
            r#"<path d="M5.99 19.21A8.5 8.5 0 1 1 18.01 19.21" stroke="{primary}"/><path d="M8.46 16.74A5 5 0 1 1 15.54 16.74" stroke="{primary}"/><circle cx="12" cy="13.2" r="1.5" fill="{primary}" stroke="{primary}"/>"#
        ),
        L::Trash => format!(
            r#"<path d="M3 6h18M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2" stroke="{primary}"/><line x1="10" y1="11" x2="10" y2="17" stroke="{accent}"/><line x1="14" y1="11" x2="14" y2="17" stroke="{accent}"/>"#
        ),
        L::Info => format!(
            r#"<circle cx="12" cy="12" r="9.5" stroke="{primary}"/><path d="M12 16v-4M12 8h.01" stroke="{accent}"/>"#
        ),
        L::Ellipsis => {
            return Some(format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none"><circle cx="6" cy="12" r="1.6" fill="{primary}"/><circle cx="12" cy="12" r="1.6" fill="{accent}"/><circle cx="18" cy="12" r="1.6" fill="{primary}"/></svg>"##
            ));
        }
        L::SquareArrowOutUpRight => format!(
            r#"<path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" stroke="{primary}"/><path d="M21 3h-6M21 3v6M21 3 10 14" stroke="{accent}"/>"#
        ),
        L::Eye => format!(
            r#"<path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0" stroke="{primary}"/><circle cx="12" cy="12" r="3" stroke="{accent}"/>"#
        ),
        L::LayoutGrid => format!(
            r#"<rect width="7" height="7" x="3" y="3" rx="1" stroke="{primary}"/><rect width="7" height="7" x="14" y="14" rx="1" stroke="{primary}"/><rect width="7" height="7" x="3" y="14" rx="1" stroke="{primary}"/><rect width="7" height="7" x="14" y="3" rx="1" stroke="{accent}"/>"#
        ),
        L::FolderSearch => format!(
            r#"<path d="M10.7 20H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v4.1" stroke="{primary}"/><circle cx="17" cy="17" r="3" stroke="{accent}"/><path d="m21 21-1.9-1.9" stroke="{accent}"/>"#
        ),
        L::Sparkles => format!(
            r#"<path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z" stroke="{primary}"/><path d="M20 3v4M22 5h-4M4 17v2M5 18H3" stroke="{accent}"/>"#
        ),
        L::ClipboardCopy => format!(
            r#"<rect width="8" height="4" x="8" y="2" rx="1" ry="1" stroke="{primary}"/><path d="M8 4H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-2M16 4h2a2 2 0 0 1 2 2v4" stroke="{primary}"/><path d="M21 14H11M15 10l-4 4 4 4" stroke="{accent}"/>"#
        ),
        L::Link => format!(
            r#"<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71" stroke="{primary}"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71" stroke="{accent}"/>"#
        ),
        L::FolderInput => format!(
            r#"<path d="M2 9V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-1" stroke="{primary}"/><path d="M2 13h10M9 10l3 3-3 3" stroke="{accent}"/>"#
        ),
        L::Archive | L::FileArchive => format!(
            r#"<rect width="20" height="5" x="2" y="3" rx="1" stroke="{primary}"/><path d="M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8" stroke="{primary}"/><path d="M10 12h4" stroke="{accent}"/>"#
        ),
        L::Tag => format!(
            r#"<path d="M12.586 2.586A2 2 0 0 0 11.172 2H4a2 2 0 0 0-2 2v7.172a2 2 0 0 0 .586 1.414l8.704 8.704a2.426 2.426 0 0 0 3.42 0l6.58-6.58a2.426 2.426 0 0 0 0-3.42z" stroke="{primary}"/><circle cx="7.5" cy="7.5" r=".75" fill="{accent}" stroke="{accent}"/>"#
        ),
        L::Inbox => format!(
            r#"<path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z" stroke="{primary}"/><polyline points="22 12 16 12 14 15 10 15 8 12 2 12" stroke="{accent}"/>"#
        ),
        L::FolderOpen => format!(
            r#"<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2" stroke="{primary}"/><path d="M9 14h6" stroke="{accent}"/>"#
        ),
        L::SquarePlus => format!(
            r#"<rect width="18" height="18" x="3" y="3" rx="2" stroke="{primary}"/><path d="M8 12h8M12 8v8" stroke="{accent}"/>"#
        ),
        L::AppWindow => format!(
            r#"<rect x="2" y="4" width="20" height="16" rx="2" stroke="{primary}"/><path d="M10 4v4M2 8h20M6 4v4" stroke="{accent}"/>"#
        ),
        L::Columns2 => format!(
            r#"<rect width="18" height="18" x="3" y="3" rx="2" stroke="{primary}"/><path d="M12 3v18" stroke="{accent}"/>"#
        ),
        L::Pin => format!(
            r#"<path d="M12 17v5" stroke="{accent}"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z" stroke="{primary}"/>"#
        ),
        L::SquareTerminal => format!(
            r#"<rect width="18" height="18" x="3" y="3" rx="2" stroke="{primary}"/><path d="m7 11 2-2-2-2M11 13h4" stroke="{accent}"/>"#
        ),
        L::RotateCw => format!(
            r#"<path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8" stroke="{primary}"/><path d="M21 3v5h-5" stroke="{accent}"/>"#
        ),
        L::RotateCcw => format!(
            r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" stroke="{primary}"/><path d="M3 3v5h5" stroke="{accent}"/>"#
        ),
        L::PencilLine => format!(
            r#"<path d="M12 20h9" stroke="{accent}"/><path d="M16.376 3.622a1 1 0 0 1 3.002 3.002L7.368 18.635a2 2 0 0 1-.855.506l-2.872.838a.5.5 0 0 1-.62-.62l.838-2.872a2 2 0 0 1 .506-.854z" stroke="{primary}"/>"#
        ),
        L::CopyPlus => format!(
            r#"<path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" stroke="{primary}"/><rect width="14" height="14" x="8" y="8" rx="2" ry="2" stroke="{primary}"/><path d="M15 12v6M12 15h6" stroke="{accent}"/>"#
        ),
        L::MoveRight => format!(
            r#"<path d="M2 12H22" stroke="{primary}"/><path d="M18 8L22 12L18 16" stroke="{accent}"/>"#
        ),
        L::ListFilter => format!(
            r#"<path d="M3 6h18M10 18h4" stroke="{primary}"/><path d="M7 12h10" stroke="{accent}"/>"#
        ),
        L::ChartPie => format!(
            r#"<path d="M21 12c.552 0 1.005-.449.95-.998a10 10 0 0 0-8.953-8.951c-.55-.055-.998.398-.998.95v8a1 1 0 0 0 1 1z" stroke="{accent}"/><path d="M21.21 15.89A10 10 0 1 1 8 2.83" stroke="{primary}"/>"#
        ),
        L::AtSign => format!(
            r#"<circle cx="12" cy="12" r="4" stroke="{accent}"/><path d="M16 8v5a3 3 0 0 0 6 0v-1a10 10 0 1 0-4 8" stroke="{primary}"/>"#
        ),
        L::SearchSlash => format!(
            r#"<circle cx="11" cy="11" r="8" stroke="{primary}"/><path d="m21 21-4.3-4.3" stroke="{primary}"/><path d="m13.5 8.5-5 5" stroke="{accent}"/>"#
        ),
        L::FolderTree => format!(
            r#"<path d="M20 10a1 1 0 0 0 1-1V6a1 1 0 0 0-1-1h-2.5a1 1 0 0 1-.8-.4l-.9-1.2A1 1 0 0 0 15 3h-2a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z" stroke="{primary}"/><path d="M20 21a1 1 0 0 0 1-1v-3a1 1 0 0 0-1-1h-2.9a1 1 0 0 1-.88-.55l-.42-.85a1 1 0 0 0-.92-.6H13a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z" stroke="{primary}"/><path d="M3 5a2 2 0 0 0 2 2h3M3 3v13a2 2 0 0 0 2 2h3" stroke="{accent}"/>"#
        ),
        L::Monitor => format!(
            r#"<rect width="20" height="14" x="2" y="3" rx="2" stroke="{primary}"/><line x1="8" x2="16" y1="21" y2="21" stroke="{accent}"/><line x1="12" x2="12" y1="17" y2="21" stroke="{accent}"/>"#
        ),
        L::ShieldCheck => format!(
            r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" stroke="{primary}"/><path d="m9 12 2 2 4-4" stroke="{accent}"/>"#
        ),
        L::Type => format!(
            r#"<polyline points="4 7 4 4 20 4 20 7" stroke="{primary}"/><line x1="9" x2="15" y1="20" y2="20" stroke="{accent}"/><line x1="12" x2="12" y1="4" y2="20" stroke="{accent}"/>"#
        ),
        L::FolderOutput => format!(
            r#"<path d="M2 7.5V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H20a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-1.5" stroke="{primary}"/><path d="M2 13h10M5 10l-3 3 3 3" stroke="{accent}"/>"#
        ),
        _ => return None,
    };
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke-width="{stroke_width}" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"##
    ))
}

fn supplied_image(svg: &'static str) -> Option<Arc<RenderImage>> {
    static CACHE: OnceLock<Mutex<HashMap<&'static str, Option<Arc<RenderImage>>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(|| Mutex::new(HashMap::new())).lock().ok()?;
    cache.entry(svg).or_insert_with(|| {
        rf_mac::thumbs::render_svg_to_bgra(svg, 48)
            .and_then(|bgra| crate::image_cache::to_render_image(&bgra))
    }).clone()
}

fn asset_theme(dark: bool) -> usize {
    let (_, high_contrast) = crate::native_glass::accessibility();
    usize::from(dark) + if high_contrast { 2 } else { 0 }
}

pub fn toolbar(icon: L, size: Pixels, enabled: bool, dark: bool, selected: bool) -> AnyElement {
    let source = |state| crate::command_icon_assets::source(icon, false, asset_theme(dark), state);
    let state = if !enabled { 1 } else if selected { 2 } else { 0 };
    let Some(image) = source(state).and_then(supplied_image) else {
        return render(icon, size, enabled, dark, None);
    };
    // The button paints hover and press feedback. Keep the glyph mounted
    // throughout the press so hit-testing changes cannot hide it.
    img(image).size(size).flex_shrink_0().into_any_element()
}

fn cached_image(icon: L, dark: bool, enabled: bool, thin: bool) -> Option<Arc<RenderImage>> {
    static CACHE: OnceLock<Mutex<HashMap<(u32, bool, bool, bool), Option<Arc<RenderImage>>>>> = OnceLock::new();
    let key = (icon as u32, dark, enabled, thin);
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = map.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }
    let (primary, accent) = match (dark, enabled) {
        (false, true) => ("#1F1F1F", "#0078D4"),
        (false, false) => ("#9E9E9E", "#7FBCEB"),
        (true, true) => ("#F3F3F3", "#60CDFF"),
        (true, false) => ("#737373", "#3A6E8C"),
    };
    let stroke_width = if thin { "1.4" } else { "1.65" };
    let rendered = svg_source(icon, primary, accent, stroke_width)
        .and_then(|svg| rf_mac::thumbs::render_svg_to_bgra(&svg, 48))
        .and_then(|bgra| crate::image_cache::to_render_image(&bgra));
    if let Ok(mut guard) = map.lock() {
        guard.insert(key, rendered.clone());
    }
    rendered
}

/// Renders a dual-tone toolbar/menu icon when available, falling back to Lucide `Icon`.
pub fn render(icon: L, size: Pixels, enabled: bool, dark: bool, fallback_color: Option<Hsla>) -> AnyElement {
    render_with_weight(icon, size, false, enabled, dark, fallback_color)
}

/// Renders a thinner dual-tone icon for context menus so rows look lighter and less crowded.
pub fn render_menu(icon: L, size: Pixels, enabled: bool, dark: bool, fallback_color: Option<Hsla>) -> AnyElement {
    render_with_weight(icon, size, true, enabled, dark, fallback_color)
}

fn render_with_weight(icon: L, size: Pixels, thin: bool, enabled: bool, dark: bool, fallback_color: Option<Hsla>) -> AnyElement {
    if let Some(image) = crate::command_icon_assets::source(icon, true, asset_theme(dark), 0).and_then(supplied_image) {
        return div().size(size).flex_shrink_0().opacity(if enabled { 1. } else { 0.45 })
            .child(img(image).size(size)).into_any_element();
    }
    if let Some(im) = cached_image(icon, dark, enabled, thin) {
        return img(im).size(size).flex_shrink_0().into_any_element();
    }
    let mut el = Icon::new(icon).size(size);
    if let Some(c) = fallback_color {
        el = el.text_color(c);
    }
    el.into_any_element()
}
