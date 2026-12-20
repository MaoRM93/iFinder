//! Official Google Material Symbols Rounded SVG icons embedded from
//! `assets/material-icons/` and tinted at runtime to match the active theme.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use gpui_kit::{
    AnyElement, Hsla, IntoElement, Pixels, RenderImage, Rgba, Styled, img,
    assets::IconName as L,
    component::Icon,
};

fn svg_for(icon: L) -> Option<(&'static str, &'static str)> {
    Some(match icon {
        L::ArrowDown => ("arrow_downward", include_str!("../assets/material-icons/arrow_downward.svg")),
        L::Save => ("save", include_str!("../assets/material-icons/editor/save.svg")),
        L::Ellipsis => ("more_horiz", include_str!("../assets/material-icons/more_horiz.svg")),
        L::ALargeSmall => ("format_size", include_str!("../assets/material-icons/format_size.svg")),
        L::Activity => ("monitoring", include_str!("../assets/material-icons/monitoring.svg")),
        L::AppWindow => ("web_asset", include_str!("../assets/material-icons/web_asset.svg")),
        L::ArrowDownWideNarrow => ("sort", include_str!("../assets/material-icons/sort.svg")),
        L::ArrowLeft => ("arrow_back", include_str!("../assets/material-icons/arrow_back.svg")),
        L::ArrowRight => ("arrow_forward", include_str!("../assets/material-icons/arrow_forward.svg")),
        L::ArrowUp => ("arrow_upward", include_str!("../assets/material-icons/arrow_upward.svg")),
        L::ArrowUpDown => ("swap_vert", include_str!("../assets/material-icons/swap_vert.svg")),
        L::Bell => ("notifications", include_str!("../assets/material-icons/notifications.svg")),
        L::CalendarClock => ("schedule", include_str!("../assets/material-icons/schedule.svg")),
        L::ChevronDown => ("expand_more", include_str!("../assets/material-icons/expand_more.svg")),
        L::ChevronRight => ("chevron_right", include_str!("../assets/material-icons/chevron_right.svg")),
        L::ChevronUp => ("expand_less", include_str!("../assets/material-icons/expand_less.svg")),
        L::CircleAlert => ("error", include_str!("../assets/material-icons/error.svg")),
        L::CircleCheck => ("check_circle", include_str!("../assets/material-icons/check_circle.svg")),
        L::CircleSlash => ("block", include_str!("../assets/material-icons/block.svg")),
        L::CircleX => ("cancel", include_str!("../assets/material-icons/cancel.svg")),
        L::Code => ("code", include_str!("../assets/material-icons/code.svg")),
        L::Columns2 => ("view_column_2", include_str!("../assets/material-icons/view_column_2.svg")),
        L::Columns3 => ("view_column", include_str!("../assets/material-icons/view_column.svg")),
        L::Download => ("download", include_str!("../assets/material-icons/download.svg")),
        L::Eye => ("visibility", include_str!("../assets/material-icons/visibility.svg")),
        L::EyeOff => ("visibility_off", include_str!("../assets/material-icons/visibility_off.svg")),
        L::FileArchive => ("folder_zip", include_str!("../assets/material-icons/folder_zip.svg")),
        L::FilePen => ("edit_document", include_str!("../assets/material-icons/edit_document.svg")),
        L::FileText => ("description", include_str!("../assets/material-icons/description.svg")),
        L::FileType => ("draft", include_str!("../assets/material-icons/draft.svg")),
        L::Folder => ("folder", include_str!("../assets/material-icons/folder.svg")),
        L::FolderMinus => ("folder_off", include_str!("../assets/material-icons/folder_off.svg")),
        L::FolderOpen => ("folder_open", include_str!("../assets/material-icons/folder_open.svg")),
        L::FolderOutput => ("drive_file_move", include_str!("../assets/material-icons/drive_file_move.svg")),
        L::FolderSearch => ("manage_search", include_str!("../assets/material-icons/manage_search.svg")),
        L::FolderSync => ("sync", include_str!("../assets/material-icons/sync.svg")),
        L::FolderTree => ("account_tree", include_str!("../assets/material-icons/account_tree.svg")),
        L::FolderUp => ("drive_folder_upload", include_str!("../assets/material-icons/drive_folder_upload.svg")),
        L::Gauge => ("speed", include_str!("../assets/material-icons/speed.svg")),
        L::Globe => ("language", include_str!("../assets/material-icons/language.svg")),
        L::HardDrive => ("hard_drive", include_str!("../assets/material-icons/hard_drive.svg")),
        L::House => ("home", include_str!("../assets/material-icons/home.svg")),
        L::Image => ("image", include_str!("../assets/material-icons/image.svg")),
        L::Info => ("info", include_str!("../assets/material-icons/info.svg")),
        L::Keyboard => ("keyboard", include_str!("../assets/material-icons/keyboard.svg")),
        L::Languages => ("translate", include_str!("../assets/material-icons/translate.svg")),
        L::Layers => ("layers", include_str!("../assets/material-icons/layers.svg")),
        L::LayoutGrid => ("grid_view", include_str!("../assets/material-icons/grid_view.svg")),
        L::Library => ("local_library", include_str!("../assets/material-icons/local_library.svg")),
        L::List => ("format_list_bulleted", include_str!("../assets/material-icons/format_list_bulleted.svg")),
        L::ListChecks => ("checklist", include_str!("../assets/material-icons/checklist.svg")),
        L::ListFilter => ("filter_list", include_str!("../assets/material-icons/filter_list.svg")),
        L::ListTree => ("account_tree", include_str!("../assets/material-icons/account_tree.svg")),
        L::MessageSquare => ("chat", include_str!("../assets/material-icons/chat.svg")),
        L::MousePointer => ("near_me", include_str!("../assets/material-icons/near_me.svg")),
        L::MousePointerClick => ("touch_app", include_str!("../assets/material-icons/touch_app.svg")),
        L::Palette => ("palette", include_str!("../assets/material-icons/palette.svg")),
        L::PanelBottom => ("dock_to_bottom", include_str!("../assets/material-icons/dock_to_bottom.svg")),
        L::PanelLeft => ("dock_to_right", include_str!("../assets/material-icons/dock_to_right.svg")),
        L::PanelRight => ("dock_to_left", include_str!("../assets/material-icons/dock_to_left.svg")),
        L::PanelTop => ("web", include_str!("../assets/material-icons/web.svg")),
        L::PictureInPicture | L::PictureInPicture2 => ("picture_in_picture_alt", include_str!("../assets/material-icons/picture_in_picture_alt.svg")),
        L::Plug => ("power", include_str!("../assets/material-icons/power.svg")),
        L::Plus => ("add", include_str!("../assets/material-icons/add.svg")),
        L::Power => ("power_settings_new", include_str!("../assets/material-icons/power_settings_new.svg")),
        L::RefreshCw | L::RotateCw => ("refresh", include_str!("../assets/material-icons/refresh.svg")),
        L::RotateCcw => ("undo", include_str!("../assets/material-icons/undo.svg")),
        L::ScrollText => ("article", include_str!("../assets/material-icons/article.svg")),
        L::Search => ("search", include_str!("../assets/material-icons/search.svg")),
        L::Settings => ("settings", include_str!("../assets/material-icons/settings.svg")),
        L::ShieldCheck => ("verified_user", include_str!("../assets/material-icons/verified_user.svg")),
        L::SlidersHorizontal => ("tune", include_str!("../assets/material-icons/tune.svg")),
        L::Sparkles => ("auto_awesome", include_str!("../assets/material-icons/auto_awesome.svg")),
        L::SquareArrowOutUpRight => ("open_in_new", include_str!("../assets/material-icons/open_in_new.svg")),
        L::SquareCheck => ("check_box", include_str!("../assets/material-icons/check_box.svg")),
        L::SquareMenu => ("menu", include_str!("../assets/material-icons/menu.svg")),
        L::SquarePlus => ("add_box", include_str!("../assets/material-icons/add_box.svg")),
        L::SquareSplitHorizontal => ("splitscreen_left", include_str!("../assets/material-icons/splitscreen_left.svg")),
        L::SquareTerminal => ("terminal", include_str!("../assets/material-icons/terminal.svg")),
        L::SunMoon => ("contrast", include_str!("../assets/material-icons/contrast.svg")),
        L::Tag => ("sell", include_str!("../assets/material-icons/sell.svg")),
        L::TextAlignJustify => ("format_align_justify", include_str!("../assets/material-icons/format_align_justify.svg")),
        L::Trash => ("delete", include_str!("../assets/material-icons/delete.svg")),
        L::TriangleAlert => ("warning", include_str!("../assets/material-icons/warning.svg")),
        L::Type => ("title", include_str!("../assets/material-icons/title.svg")),
        L::Upload => ("upload", include_str!("../assets/material-icons/upload.svg")),
        L::Wrench => ("build", include_str!("../assets/material-icons/build.svg")),
        L::X => ("close", include_str!("../assets/material-icons/close.svg")),
        L::Zap => ("bolt", include_str!("../assets/material-icons/bolt.svg")),
        _ => return None,
    })
}

/// Same-ink outline added to the navigation glyphs, in the icon's own 960-unit grid. A filled
/// Material Symbol has ~1 px stems at the toolbar's 17 px; a 12-unit outline adds about 0.2 pt
/// (~13%) to each stem, so the group reads a touch heavier without changing its silhouette or
/// closing the arrowheads. 16+ already clogs the joins of the refresh glyph.
const NAV_OUTLINE: f32 = 12.0;

type CacheKey = (&'static str, u32, u32);

fn cache() -> &'static Mutex<HashMap<CacheKey, Option<Arc<RenderImage>>>> {
    static CACHE: OnceLock<Mutex<HashMap<CacheKey, Option<Arc<RenderImage>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn rgba_key(c: Hsla) -> (u32, String, f32) {
    let rgba: Rgba = c.into();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    let a = (rgba.a.clamp(0.0, 1.0) * 255.0).round() as u8;
    let key = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32);
    let hex = format!("#{r:02x}{g:02x}{b:02x}");
    (key, hex, rgba.a.clamp(0.0, 1.0))
}

pub fn image_for(icon: L, color: Hsla) -> Option<Arc<RenderImage>> {
    let (name, raw_svg) = svg_for(icon)?;
    svg_image(name, raw_svg, color, 0.0)
}

/// The navigation glyphs (back / forward / up / refresh) drawn with `NAV_OUTLINE` so the whole
/// group sits a little heavier than the plain filled icons.
pub fn render_nav(icon: L, size: Pixels, color: Hsla) -> AnyElement {
    let rendered = svg_for(icon).and_then(|(name, raw_svg)| svg_image(name, raw_svg, color, NAV_OUTLINE));
    match rendered {
        Some(im) => img(im).size(size).flex_shrink_0().into_any_element(),
        None => Icon::new(icon).size(size).text_color(color).into_any_element(),
    }
}

fn svg_image(name: &'static str, raw_svg: &str, color: Hsla, outline: f32) -> Option<Arc<RenderImage>> {
    let (key, hex, alpha) = rgba_key(color);
    let outline_key = (outline.max(0.0) * 10.0).round() as u32;
    let cache_key = (name, key, outline_key);
    if let Ok(guard) = cache().lock() {
        if let Some(hit) = guard.get(&cache_key) {
            return hit.clone();
        }
    }
    // Reuse the Material outlines. Clip only the distinguishing detail to the accent.
    if let Some(symbol) = name.strip_prefix("editor-") {
        let dark = color.l > 0.5;
        let (ink, blue) = if dark { ("#F3F3F3", "#60CDFF") } else { ("#1F1F1F", "#0078D4") };
        let detail = match symbol {
            "save" => "M220-750H620V-530H220Z M350-490H610V-230H350Z",
            "save_as" => "M490-500H960V0H490Z",
            "search" => "M520-365L625-470L930-165L825-60Z",
            "visibility" => "M300-480a180 180 0 1 0 360 0a180 180 0 1 0-360 0",
            "format_list_numbered" => "M0-960H310V0H0Z",
            "more_horiz" => "M365-960H595V0H365Z",
            "wrap_text" => "M0-390H960V0H0Z M530-540H960V-390H530Z",
            "account_tree" => "M0-960H360V-510H0Z",
            "code" => "M480-960H960V0H480Z",
            "compress" => "M0-960H960V-590H0Z M0-370H960V0H0Z",
            "filter_list" | "arrow_downward" => "M0-430H960V0H0Z",
            "format_align_justify" => "M0-550H960V-410H0Z",
            _ => "M0-960H960V-510H0Z",
        };
        let Some((head, body)) = raw_svg.split_once('>') else { return None };
        let body = body.split("</svg>").next()?;
        // Trim the outline equally on inner and outer edges without scaling the symbol.
        let trim = if symbol == "more_horiz" { 0 } else { 16 };
        let svg = format!(r##"{head}><defs>
          <mask id="thin" maskUnits="userSpaceOnUse" x="0" y="-960" width="960" height="960">
            <g fill="white" stroke="black" stroke-width="{trim}" stroke-linejoin="round">{body}</g>
          </mask>
          <clipPath id="detail"><path d="{detail}"/></clipPath></defs>
          <g mask="url(#thin)"><rect y="-960" width="960" height="960" fill="{ink}"/>
          <rect y="-960" width="960" height="960" clip-path="url(#detail)" fill="{blue}"/></g></svg>"##);
        let rendered = rf_mac::thumbs::render_svg_to_bgra(&svg, 48)
            .and_then(|bgra| crate::image_cache::to_render_image(&bgra));
        if let Ok(mut guard) = cache().lock() { guard.insert(cache_key, rendered.clone()); }
        return rendered;
    }
    let attrs = if outline > 0.0 {
        format!(
            "<svg fill=\"{hex}\" fill-opacity=\"{alpha:.3}\" stroke=\"{hex}\" stroke-opacity=\"{alpha:.3}\" stroke-width=\"{outline:.1}\" stroke-linejoin=\"round\" stroke-linecap=\"round\" "
        )
    } else {
        format!("<svg fill=\"{hex}\" fill-opacity=\"{alpha:.3}\" ")
    };
    let tinted = raw_svg.replacen(
        "<svg ",
        &attrs,
        1,
    );
    let rendered = rf_mac::thumbs::render_svg_to_bgra(&tinted, 48)
        .and_then(|bgra| crate::image_cache::to_render_image(&bgra));
    if let Ok(mut guard) = cache().lock() {
        guard.insert(cache_key, rendered.clone());
    }
    rendered
}

pub fn render(icon: L, size: Pixels, color: Hsla) -> AnyElement {
    match image_for(icon, color) {
        Some(im) => img(im).size(size).flex_shrink_0().into_any_element(),
        None => Icon::new(icon).size(size).text_color(color).into_any_element(),
    }
}

// Google Material Symbols Rounded, default/24px.svg from fonts.gstatic.com.
pub fn editor_image(op: &str, color: Hsla) -> Option<Arc<RenderImage>> {
    let (name, svg) = match op {
        "format" => ("editor-account_tree", include_str!("../assets/material-icons/editor/account_tree.svg")),
        "descending" | "lower" => ("editor-arrow_downward", include_str!("../assets/material-icons/arrow_downward.svg")),
        "ascending" | "upper" => ("editor-arrow_upward", include_str!("../assets/material-icons/editor/arrow_upward.svg")),
        "close" => ("editor-close", include_str!("../assets/material-icons/editor/close.svg")),
        "pattern" => ("editor-code", include_str!("../assets/material-icons/editor/code.svg")),
        "compact" => ("editor-compress", include_str!("../assets/material-icons/editor/compress.svg")),
        "dedup" => ("editor-filter_list", include_str!("../assets/material-icons/editor/filter_list.svg")),
        "replace" => ("editor-find_replace", include_str!("../assets/material-icons/find_replace.svg")),
        "trim" => ("editor-format_align_justify", include_str!("../assets/material-icons/editor/format_align_justify.svg")),
        "goto" | "numbers" => ("editor-format_list_numbered", include_str!("../assets/material-icons/editor/format_list_numbered.svg")),
        "more" => ("editor-more_horiz", include_str!("../assets/material-icons/more_horiz.svg")),
        "save" => ("editor-save", include_str!("../assets/material-icons/editor/save.svg")),
        "save-as" => ("editor-save_as", include_str!("../assets/material-icons/save_as.svg")),
        "find" => ("editor-search", include_str!("../assets/material-icons/editor/search.svg")),
        "preview" => ("editor-visibility", include_str!("../assets/material-icons/editor/visibility.svg")),
        "wrap" => ("editor-wrap_text", include_str!("../assets/material-icons/wrap_text.svg")),
        _ => return None,
    };
    svg_image(name, svg, color, 0.0)
}

pub fn editor_icon(op: &str, size: Pixels, color: Hsla) -> AnyElement {
    div_for_image(editor_image(op, color), size)
}

fn div_for_image(image: Option<Arc<RenderImage>>, size: Pixels) -> AnyElement {
    match image {
        Some(im) => img(im).size(size).flex_shrink_0().into_any_element(),
        None => gpui_kit::div().size(size).into_any_element(),
    }
}
