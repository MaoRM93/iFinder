//! Windows 11 Fluent toolbar & context-menu icons.
//!
//! Native Windows context-menu SVGs (`crates/rf-app/assets/command-icons/menu-*.svg`) are used
//! first via [`crate::command_icon_assets::source`]. Icons that do not have a dedicated bundled
//! file fall back to matching 16×16 Fluent Regular (`stroke-width="1"`) SVGs using the exact same
//! color palette and stroke weight as the native Windows menu icons.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use gpui_kit::assets::IconName as L;
use gpui_kit::component::Icon;
use gpui_kit::{AnyElement, Hsla, IntoElement as _, ParentElement as _, Pixels, RenderImage, Styled as _, div, img};

/// Returns a Windows 11 Fluent 16×16 SVG matching the native `menu-*.svg` visual spec
/// (`viewBox="0 0 16 16"`, `stroke-width="1"`).
fn fluent_16_svg(icon: L, primary: &str, accent: &str) -> Option<String> {
    let body = match icon {
        L::ArrowLeftRight => format!(
            r#"<path d="M2.5 5.5h11M11 3l2.5 2.5L11 8" stroke="{primary}"/><path d="M13.5 10.5h-11M5 8l-2.5 2.5L5 13" stroke="{accent}"/>"#
        ),
        L::AtSign => format!(
            r#"<circle cx="8" cy="8" r="2.5" stroke="{accent}"/><path d="M10.5 6.5v2.5a1.75 1.75 0 0 0 3.5 0V8a6 6 0 1 0-2.5 4.9" stroke="{primary}"/>"#
        ),
        L::ChartPie => format!(
            r#"<path d="M8.5 2.02a6 6 0 0 1 5.48 5.48H8.5V2.02Z" stroke="{accent}"/><path d="M13.8 9.5A6 6 0 1 1 6.5 2.2v6.3h7.3Z" stroke="{primary}"/>"#
        ),
        L::Check => format!(
            r#"<path d="M2.5 8.5 6 12l7.5-7.5" stroke="{primary}"/>"#
        ),
        L::CirclePlus => format!(
            r#"<circle cx="8" cy="8" r="6" stroke="{primary}"/><path d="M8 5v6M5 8h6" stroke="{accent}"/>"#
        ),
        L::Columns2 => format!(
            r#"<rect x="2" y="2.5" width="12" height="11" rx="1.5" stroke="{primary}"/><path d="M8 2.5v11" stroke="{accent}"/>"#
        ),
        L::CopyPlus => format!(
            r#"<path d="M4.5 13.5H3A1.5 1.5 0 0 1 1.5 12V5A1.5 1.5 0 0 1 3 3.5h1.5" stroke="{primary}"/><rect x="5" y="1.5" width="9" height="10" rx="1.5" stroke="{primary}"/><path d="M9.5 4.5v4M7.5 6.5h4" stroke="{accent}"/>"#
        ),
        L::Ellipsis => {
            return Some(format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><circle cx="3.5" cy="8" r="1" fill="{primary}"/><circle cx="8" cy="8" r="1" fill="{accent}"/><circle cx="12.5" cy="8" r="1" fill="{primary}"/></svg>"##
            ));
        }
        L::EyeOff => format!(
            r#"<path d="M2 8s2.4-4 6-4 6 4 6 4-2.4 4-6 4-6-4-6-4Z" stroke="{primary}"/><circle cx="8" cy="8" r="1.75" stroke="{primary}"/><path d="M2.5 2.5l11 11" stroke="{accent}"/>"#
        ),
        L::FilePen => format!(
            r#"<path d="M7.5 14H4a1.5 1.5 0 0 1-1.5-1.5v-9A1.5 1.5 0 0 1 4 2h5l3 3v2" stroke="{primary}"/><path d="M9 2v3h3" stroke="{primary}"/><path d="m10 13.5 4-4a1 1 0 0 0-1.4-1.4l-4 4-.6 2 2-.6Z" stroke="{accent}"/>"#
        ),
        L::FolderOutput => format!(
            r#"<path d="M1.5 5.5V4A1.5 1.5 0 0 1 3 2.5h2.4l1.4 1.5H13A1.5 1.5 0 0 1 14.5 5.5v7A1.5 1.5 0 0 1 13 14H3a1.5 1.5 0 0 1-1.5-1.5v-1" stroke="{primary}"/><path d="M1.5 8.5h7M4 6.2 1.7 8.5 4 10.8" stroke="{accent}"/>"#
        ),
        L::FolderSearch => format!(
            r#"<path d="M7 13.5H3A1.5 1.5 0 0 1 1.5 12V4A1.5 1.5 0 0 1 3 2.5h2.4l1.4 1.5H13A1.5 1.5 0 0 1 14.5 5.5V7" stroke="{primary}"/><circle cx="11" cy="10.5" r="2.2" stroke="{accent}"/><path d="m12.7 12.2 1.8 1.8" stroke="{accent}"/>"#
        ),
        L::FolderTree => format!(
            r#"<path d="M2.5 2v9.5M2.5 5h3M2.5 11.5h3" stroke="{accent}"/><rect x="6" y="3" width="7.5" height="4" rx="1" stroke="{primary}"/><rect x="6" y="9.5" width="7.5" height="4" rx="1" stroke="{primary}"/>"#
        ),
        L::GitBranch => format!(
            r#"<circle cx="4.5" cy="3.5" r="1.5" stroke="{primary}"/><circle cx="4.5" cy="12.5" r="1.5" stroke="{primary}"/><circle cx="11.5" cy="5.5" r="1.5" stroke="{accent}"/><path d="M4.5 5v6M4.5 10.5c0-2.5 7-1 7-3.5" stroke="{primary}"/>"#
        ),
        L::GitBranchPlus => format!(
            r#"<circle cx="4.5" cy="3.5" r="1.5" stroke="{primary}"/><circle cx="4.5" cy="12.5" r="1.5" stroke="{primary}"/><circle cx="11.5" cy="5" r="1.5" stroke="{primary}"/><path d="M4.5 5v6M4.5 10c0-2.2 7-1 7-3.5" stroke="{primary}"/><path d="M11.5 10v4M9.5 12h4" stroke="{accent}"/>"#
        ),
        L::GitFork => format!(
            r#"<circle cx="4" cy="3.5" r="1.5" stroke="{primary}"/><circle cx="12" cy="3.5" r="1.5" stroke="{primary}"/><circle cx="8" cy="12.5" r="1.5" stroke="{accent}"/><path d="M4 5v1.5A1.5 1.5 0 0 0 5.5 8h5A1.5 1.5 0 0 0 12 6.5V5M8 8v3" stroke="{primary}"/>"#
        ),
        L::HardDrive => format!(
            r#"<rect x="2" y="4" width="12" height="8" rx="1.5" stroke="{primary}"/><path d="M2 9.5h12" stroke="{primary}"/><circle cx="11" cy="10.75" r="0.5" fill="{accent}"/>"#
        ),
        L::Inbox => format!(
            r#"<path d="M3.5 3h9l2 5.5v3a1.5 1.5 0 0 1-1.5 1.5H3a1.5 1.5 0 0 1-1.5-1.5v-3L3.5 3Z" stroke="{primary}"/><path d="M1.5 8.5H5l1 2h4l1-2h3.5" stroke="{accent}"/>"#
        ),
        L::LayoutPanelLeft => format!(
            r#"<rect x="2" y="2.5" width="12" height="11" rx="1.5" stroke="{primary}"/><path d="M6 2.5v11" stroke="{accent}"/>"#
        ),
        L::ListTree => format!(
            r#"<path d="M3 3h10M6.5 7.5H13M6.5 12H13" stroke="{primary}"/><path d="M3 3.5V12M3 7.5h2M3 12h2" stroke="{accent}"/>"#
        ),
        L::Maximize2 => format!(
            r#"<path d="M9.5 2.5h4v4M13.5 2.5l-4 4" stroke="{accent}"/><path d="M6.5 13.5h-4v-4M2.5 13.5l4-4" stroke="{primary}"/>"#
        ),
        L::MoveRight => format!(
            r#"<path d="M2.5 8h11" stroke="{primary}"/><path d="M9.5 4.5 13.5 8l-4 3.5" stroke="{accent}"/>"#
        ),
        L::Pencil | L::PencilLine => format!(
            r#"<path d="M8.5 13.5h5" stroke="{accent}"/><path d="m10.8 2.7 2.5 2.5-7.6 7.6-3.2.7.7-3.2 7.6-7.6Z" stroke="{primary}"/>"#
        ),
        L::PictureInPicture2 => format!(
            r#"<rect x="2" y="3" width="12" height="10" rx="1.5" stroke="{primary}"/><rect x="7.5" y="7.5" width="5" height="4" rx="0.8" stroke="{accent}"/>"#
        ),
        L::PinOff => format!(
            r#"<path d="M8 10.5v3.5M5.5 7h5l-.6-3.5H6.1L5.5 7Z" stroke="{primary}"/><path d="M2.5 2.5l11 11" stroke="{accent}"/>"#
        ),
        L::Plus => format!(
            r#"<path d="M8 2.5v11M2.5 8h11" stroke="{primary}"/>"#
        ),
        L::Radio => format!(
            r#"<path d="M4.2 12.2a5.5 5.5 0 1 1 7.6 0" stroke="{primary}"/><path d="M6 10.5a3 3 0 1 1 4 0" stroke="{primary}"/><circle cx="8" cy="8.5" r="1" fill="{accent}"/>"#
        ),
        L::Rows2 => format!(
            r#"<rect x="2" y="2.5" width="12" height="11" rx="1.5" stroke="{primary}"/><path d="M2 8h12" stroke="{accent}"/>"#
        ),
        L::Save => format!(
            r#"<path d="M3 2.5h8l2.5 2.5v8.5H3a.5.5 0 0 1-.5-.5V3a.5.5 0 0 1 .5-.5Z" stroke="{primary}"/><path d="M5.5 2.5v3h5v-3" stroke="{primary}"/><rect x="5" y="8.5" width="6" height="5" stroke="{accent}"/>"#
        ),
        L::SearchSlash => format!(
            r#"<circle cx="7" cy="7" r="4.5" stroke="{primary}"/><path d="m10.5 10.5 3 3" stroke="{primary}"/><path d="m8.8 5.2-3.6 3.6" stroke="{accent}"/>"#
        ),
        L::Settings => format!(
            r#"<circle cx="8" cy="8" r="2.2" stroke="{accent}"/><path d="M8 1.8v1.4M8 12.8v1.4M1.8 8h1.4M12.8 8h1.4M3.6 3.6l1 1M11.4 11.4l1 1M12.4 3.6l-1 1M4.6 11.4l-1 1" stroke="{primary}"/><circle cx="8" cy="8" r="4.6" stroke="{primary}"/>"#
        ),
        L::Sparkles => format!(
            r#"<path d="M8 2.2 9.4 6l3.8 1.4-3.8 1.4L8 12.6 6.6 8.8 2.8 7.4 6.6 6 8 2.2Z" stroke="{primary}"/><path d="M12.5 1.8v2.4M11.3 3h2.4M3 11.2v2.2M1.9 12.3h2.2" stroke="{accent}"/>"#
        ),
        L::Square => format!(
            r#"<rect x="2.5" y="2.5" width="11" height="11" rx="1.5" stroke="{primary}"/>"#
        ),
        L::Info => format!(
            r#"<circle cx="8" cy="8" r="5.75" stroke="{primary}"/><path d="M8 7.5v3.5" stroke="{primary}"/><circle cx="8" cy="5.15" r="0.8" fill="{accent}"/>"#
        ),
        L::SquareArrowOutUpRight => format!(
            r#"<path d="M12.5 8.5v4a1.5 1.5 0 0 1-1.5 1.5H3.5A1.5 1.5 0 0 1 2 12.5V5a1.5 1.5 0 0 1 1.5-1.5h4" stroke="{primary}"/><path d="M9.5 2H14v4.5M14 2 7 9" stroke="{accent}"/>"#
        ),
        L::SquareTerminal => format!(
            r#"<rect x="2" y="2.5" width="12" height="11" rx="1.5" stroke="{primary}"/><path d="m4.8 6 2 2-2 2M8 10h3.2" stroke="{accent}"/>"#
        ),
        L::Tag => format!(
            r#"<path d="M8.5 2H3a1 1 0 0 0-1 1v5.5L8.2 14a1 1 0 0 0 1.4 0l4.4-4.4a1 1 0 0 0 0-1.4L8.5 2Z" stroke="{primary}"/><circle cx="5.2" cy="5.2" r="0.8" fill="{accent}"/>"#
        ),
        L::Type => format!(
            r#"<path d="M3 4.5V3h10v1.5M8 3v10.5M6 13.5h4" stroke="{primary}"/>"#
        ),
        _ => return None,
    };
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke-width="1" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"##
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

fn cached_image(icon: L, theme: usize) -> Option<Arc<RenderImage>> {
    static CACHE: OnceLock<Mutex<HashMap<(u32, usize), Option<Arc<RenderImage>>>>> = OnceLock::new();
    let key = (icon as u32, theme);
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = map.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }
    // Exact color palette of native Windows 11 `menu-*.svg` assets.
    let (primary, accent) = match theme {
        1 => ("#E0DFDF", "#4CC2FF"),
        2 => ("#000000", "#000000"),
        3 => ("#FFFFFF", "#FFFFFF"),
        _ => ("#555555", "#0078D4"),
    };
    let rendered = fluent_16_svg(icon, primary, accent)
        .and_then(|svg| rf_mac::thumbs::render_svg_to_bgra(&svg, 48))
        .and_then(|bgra| crate::image_cache::to_render_image(&bgra));
    if let Ok(mut guard) = map.lock() {
        guard.insert(key, rendered.clone());
    }
    rendered
}

/// Renders a bundled-palette 16×16 `stroke-width="1"` Fluent glyph directly, bypassing
/// `command_icon_assets` when a button needs a distinct icon from the same `IconName`.
pub fn render_glyph(icon: L, size: Pixels, enabled: bool, dark: bool) -> AnyElement {
    let theme = asset_theme(dark);
    if let Some(im) = cached_image(icon, theme) {
        return div().size(size).flex_shrink_0().opacity(if enabled { 1. } else { 0.45 })
            .child(img(im).size(size)).into_any_element();
    }
    Icon::new(icon).size(size).into_any_element()
}

/// Renders a Windows 11 Fluent toolbar/menu icon when available, falling back to Lucide `Icon`.
pub fn render(icon: L, size: Pixels, enabled: bool, dark: bool, fallback_color: Option<Hsla>) -> AnyElement {
    render_menu(icon, size, enabled, dark, fallback_color)
}

/// Renders a context-menu icon using bundled native Windows 11 SVGs first, then matching 16×16
/// `stroke-width="1"` Fluent icons with the exact same palette and weight.
pub fn render_menu(icon: L, size: Pixels, enabled: bool, dark: bool, fallback_color: Option<Hsla>) -> AnyElement {
    let theme = asset_theme(dark);
    if let Some(image) = crate::command_icon_assets::source(icon, true, theme, 0).and_then(supplied_image) {
        return div().size(size).flex_shrink_0().opacity(if enabled { 1. } else { 0.45 })
            .child(img(image).size(size)).into_any_element();
    }
    if let Some(im) = cached_image(icon, theme) {
        return div().size(size).flex_shrink_0().opacity(if enabled { 1. } else { 0.45 })
            .child(img(im).size(size)).into_any_element();
    }
    let mut el = Icon::new(icon).size(size);
    if let Some(c) = fallback_color {
        el = el.text_color(c);
    }
    el.into_any_element()
}

fn format_svg_entry(ext: &str) -> (&'static str, &'static str) {
    let lower = ext.trim_start_matches('.').to_ascii_lowercase();
    match lower.as_str() {
        "pdf" => ("pdf", include_str!("../assets/format-icons/pdf.svg")),
        "md" | "markdown" | "markdn" | "mdown" | "mkdn" => {
            ("md", include_str!("../assets/format-icons/md.svg"))
        }
        "html" | "htm" | "mht" | "mhtml" => {
            ("html", include_str!("../assets/format-icons/html.svg"))
        }
        "txt" | "text" => ("txt", include_str!("../assets/format-icons/txt.svg")),
        "doc" | "docx" | "odt" | "rtf" => {
            ("docx", include_str!("../assets/format-icons/docx.svg"))
        }
        "ppt" | "pptx" | "odp" => ("pptx", include_str!("../assets/format-icons/pptx.svg")),
        "xls" | "xlsx" | "ods" => ("xlsx", include_str!("../assets/format-icons/xlsx.svg")),
        "csv" | "tsv" => ("csv", include_str!("../assets/format-icons/csv.svg")),
        "json" | "xml" | "yaml" | "yml" => {
            ("json", include_str!("../assets/format-icons/json.svg"))
        }
        "png" => ("png", include_str!("../assets/format-icons/png.svg")),
        "tif" | "tiff" => ("tiff", include_str!("../assets/format-icons/tiff.svg")),
        "gif" => ("gif", include_str!("../assets/format-icons/gif.svg")),
        "jpg" | "jpeg" | "webp" | "avif" | "bmp" | "heic" | "heif" | "ico" | "svg" | "jxl" => {
            ("image", include_str!("../assets/format-icons/image.svg"))
        }
        "mp4" | "mov" | "webm" | "mkv" | "avi" | "m4v" | "flv" | "wmv" | "ts" => {
            ("video", include_str!("../assets/format-icons/video.svg"))
        }
        "mp3" | "aac" | "flac" | "wav" | "m4a" | "ogg" | "opus" | "wma" | "aiff" | "aif" => {
            ("audio", include_str!("../assets/format-icons/audio.svg"))
        }
        "epub" | "azw3" | "azw" | "mobi" | "fb2" | "cbz" => {
            ("ebook", include_str!("../assets/format-icons/ebook.svg"))
        }
        _ => ("file", include_str!("../assets/format-icons/file.svg")),
    }
}

fn themed_format_svg(raw: &'static str, theme: usize) -> Cow<'static, str> {
    let (paper, primary, accent) = match theme {
        1 => ("#2D2F34", "#E0DFDF", "#4CC2FF"),
        2 => ("#FFFFFF", "#000000", "#000000"),
        3 => ("#000000", "#FFFFFF", "#FFFFFF"),
        _ => return Cow::Borrowed(raw),
    };
    Cow::Owned(
        raw.replace("#FAFAFA", paper)
            .replace("#555555", primary)
            .replace("#0078D4", accent),
    )
}

fn cached_format_image(ext: &str, theme: usize) -> Option<Arc<RenderImage>> {
    static CACHE: OnceLock<Mutex<HashMap<(&'static str, usize), Option<Arc<RenderImage>>>>> =
        OnceLock::new();
    let (kind, raw) = format_svg_entry(ext);
    let key = (kind, theme);
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = map.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }
    let svg = themed_format_svg(raw, theme);
    let rendered = rf_mac::thumbs::render_svg_to_bgra(&svg, 48)
        .and_then(|bgra| crate::image_cache::to_render_image(&bgra));
    if let Ok(mut guard) = map.lock() {
        guard.insert(key, rendered.clone());
    }
    rendered
}

/// Renders a 16×16 dual-tone file-format SVG icon for the "Convert Format" context-menu items,
/// matching the `1px` stroke weight and color palette of the other context-menu icons.
pub fn render_format(ext: &str, size: Pixels, enabled: bool, dark: bool) -> AnyElement {
    let theme = asset_theme(dark);
    if let Some(im) = cached_format_image(ext, theme) {
        return div()
            .size(size)
            .flex_shrink_0()
            .opacity(if enabled { 1. } else { 0.45 })
            .child(img(im).size(size))
            .into_any_element();
    }
    Icon::new(L::File).size(size).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_converter_format_svgs_across_themes() {
        let exts = [
            "pdf", "md", "html", "txt", "docx", "pptx", "xlsx", "csv", "json", "jpg", "png",
            "webp", "avif", "tiff", "gif", "mp4", "mov", "webm", "mp3", "aac", "flac", "wav",
            "m4a", "epub", "azw3", "unknown",
        ];
        for ext in exts {
            let (_, raw) = format_svg_entry(ext);
            for theme in 0..=3 {
                let svg = themed_format_svg(raw, theme);
                let bgra = rf_mac::thumbs::render_svg_to_bgra(&svg, 48)
                    .unwrap_or_else(|| panic!("failed to rasterize format SVG for {ext} theme {theme}"));
                assert_eq!((bgra.width, bgra.height), (48, 48));
                assert!(bgra.data.chunks_exact(4).any(|px| px[3] > 0));
            }
        }
    }
}
