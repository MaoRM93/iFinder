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

fn cache() -> &'static Mutex<HashMap<(&'static str, u32), Option<Arc<RenderImage>>>> {
    static CACHE: OnceLock<Mutex<HashMap<(&'static str, u32), Option<Arc<RenderImage>>>>> = OnceLock::new();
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
    let (key, hex, alpha) = rgba_key(color);
    if let Ok(guard) = cache().lock() {
        if let Some(hit) = guard.get(&(name, key)) {
            return hit.clone();
        }
    }
    let tinted = raw_svg.replacen(
        "<svg ",
        &format!("<svg fill=\"{hex}\" fill-opacity=\"{alpha:.3}\" "),
        1,
    );
    let rendered = rf_mac::thumbs::render_svg_to_bgra(&tinted, 48)
        .and_then(|bgra| crate::image_cache::to_render_image(&bgra));
    if let Ok(mut guard) = cache().lock() {
        guard.insert((name, key), rendered.clone());
    }
    rendered
}

pub fn render(icon: L, size: Pixels, color: Hsla) -> AnyElement {
    match image_for(icon, color) {
        Some(im) => img(im).size(size).flex_shrink_0().into_any_element(),
        None => Icon::new(icon).size(size).text_color(color).into_any_element(),
    }
}
