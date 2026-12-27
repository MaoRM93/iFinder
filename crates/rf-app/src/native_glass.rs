use gpui_kit::{IntoElement, Styled, canvas, px};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::c_void;

pub const PANEL_RADIUS_FALLBACK: f64 = 8.;

pub fn delay_ordering(window: &gpui_kit::Window) {
    if let Some(v) = view(window) { unsafe { ifinder_delay_ordering(v) } }
}

pub fn file_mouse_down(window: &gpui_kit::Window, is_selected: bool, is_multi_selected: bool) {
    if let Some(v) = view(window) {
        unsafe { ifinder_file_mouse_down(v, is_selected.into(), is_multi_selected.into()) }
    }
}

pub fn begin_background_drag(window: &gpui_kit::Window, paths: &[std::path::PathBuf], directories: &[u8]) -> bool {
    let Some(v) = view(window) else { return false };
    if paths.len() != directories.len() || paths.is_empty() || window.is_window_active() { return false; }
    let Ok(names) = paths.iter().map(|p| std::ffi::CString::new(p.as_os_str().as_encoded_bytes()))
        .collect::<Result<Vec<_>, _>>() else { return false };
    let pointers: Vec<_> = names.iter().map(|p| p.as_ptr()).collect();
    unsafe { ifinder_background_drag(v, pointers.as_ptr(), directories.as_ptr(), pointers.len()) != 0 }
}

unsafe extern "C" {
    fn ifinder_background_drag(view: *mut c_void, paths: *const *const std::ffi::c_char, directories: *const u8, count: usize) -> u8;
    fn ifinder_delay_ordering(view: *mut c_void);
    fn ifinder_file_mouse_down(view: *mut c_void, is_selected: u8, is_multi_selected: u8);
    fn ifinder_glass_menu_open(view: *mut c_void, open: u8);
    fn ifinder_glass_active_appearance(view: *mut c_void) -> u8;
    fn ifinder_menu_blur(view: *mut c_void, radius: f64, dark: u8);
    fn ifinder_glass_available() -> u8;
    fn ifinder_glass_accessibility() -> u8;
    fn ifinder_glass_attached(view: *mut c_void) -> u8;
    fn ifinder_glass_window_corner(view: *mut c_void, fallback: f64) -> f64;
    fn ifinder_glass_begin(view: *mut c_void, enabled: u8, dark: u8);
    fn ifinder_glass_surface(
        view: *mut c_void,
        id: u32,
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radius: f64,
        treatment: u8,
        corner_mode: u8,
    );
}

pub fn available() -> bool {
    unsafe { ifinder_glass_available() != 0 }
}

pub fn accessibility() -> (bool, bool) {
    let flags = unsafe { ifinder_glass_accessibility() };
    (flags & 1 != 0, flags & 2 != 0)
}

pub fn attached(window: &gpui_kit::Window) -> bool {
    view(window).is_some_and(|view| unsafe { ifinder_glass_attached(view) != 0 })
}

pub fn adjust_workspace_palette(palette: &mut crate::theme::Palette, increase_contrast: bool) {
    palette.divider = palette.text.opacity(if increase_contrast { 0.32 } else { 0.065 });
    if increase_contrast {
        palette.text_secondary = palette.text;
    }
}

fn view(window: &gpui_kit::Window) -> Option<*mut c_void> {
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::AppKit(handle) => Some(handle.ns_view.as_ptr()),
        _ => None,
    }
}

pub fn window_corner(window: &gpui_kit::Window) -> gpui_kit::Pixels {
    let radius = view(window).map_or(PANEL_RADIUS_FALLBACK, |view| unsafe {
        ifinder_glass_window_corner(view, PANEL_RADIUS_FALLBACK)
    });
    px(radius as f32)
}

pub fn begin(window: &gpui_kit::Window, enabled: bool, dark: bool) {
    if let Some(view) = view(window) {
        unsafe { ifinder_glass_begin(view, enabled.into(), dark.into()) };
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Treatment {
    Standard = 0,
    Inset = 1,
    ContentTonal = 2,
    ContentSoft = 3,
    ContentClear = 4,
}

pub fn content_treatment(appearance: crate::settings::GlassWorkspaceAppearance) -> Treatment {
    match appearance {
        crate::settings::GlassWorkspaceAppearance::Tonal => Treatment::ContentTonal,
        crate::settings::GlassWorkspaceAppearance::Soft => Treatment::ContentSoft,
        crate::settings::GlassWorkspaceAppearance::Clear => Treatment::ContentClear,
    }
}

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum CornerMode {
    Fixed = 0,
    Concentric = 1,
    Capsule = 2,
}

pub fn surface(id: u32, radius: f64) -> impl IntoElement {
    styled_surface(id, radius, Treatment::Standard, CornerMode::Fixed)
}

pub fn concentric_surface(id: u32) -> impl IntoElement {
    styled_surface(id, PANEL_RADIUS_FALLBACK, Treatment::Standard, CornerMode::Concentric)
}

pub fn concentric_treated_surface(id: u32, treatment: Treatment) -> impl IntoElement {
    styled_surface(id, PANEL_RADIUS_FALLBACK, treatment, CornerMode::Concentric)
}

pub fn capsule_surface(id: u32) -> impl IntoElement {
    styled_surface(id, 0., Treatment::Standard, CornerMode::Capsule)
}

pub fn capsule_treated_surface(id: u32, treatment: Treatment) -> impl IntoElement {
    styled_surface(id, 0., treatment, CornerMode::Capsule)
}

fn styled_surface(id: u32, radius: f64, treatment: Treatment, corner_mode: CornerMode) -> impl IntoElement {
    canvas(
        move |bounds, window, _| {
            let bounds = bounds.intersect(&window.content_mask().bounds);
            if bounds.size.width > px(1.) && bounds.size.height > px(1.) {
                if let Some(view) = view(window) {
                    unsafe {
                        ifinder_glass_surface(
                            view,
                            id,
                            f32::from(bounds.origin.x).into(),
                            f32::from(bounds.origin.y).into(),
                            f32::from(bounds.size.width).into(),
                            f32::from(bounds.size.height).into(),
                            radius,
                            treatment as u8,
                            corner_mode as u8,
                        );
                    }
                }
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0()
    .size_full()
}


/// The neutral wash shared by the workspace and its in-window menus.
pub fn workspace_fill(
    palette: &crate::theme::Palette,
    appearance: crate::settings::GlassWorkspaceAppearance,
    active: bool,
    black: bool,
) -> gpui_kit::Hsla {
    use crate::settings::GlassWorkspaceAppearance::{Clear, Soft, Tonal};
    let color = if appearance == Tonal {
        palette.content_bg
    } else {
        gpui_kit::rgb(if black { 0x000000 } else if palette.dark { 0x1c1c1e } else { 0xf6f6f8 }).into()
    };
    let a = if active {
        match appearance {
            Tonal => 0.97,
            Soft => (0.95 + 0.76) / 2.,
            Clear => 0.38,
        }
    } else {
        1.
    };
    gpui_kit::Hsla { a, ..color }
}


pub fn menu_blur(window: &gpui_kit::Window, radius: gpui_kit::Pixels, dark: bool) {
    if let Some(view) = view(window) {
        unsafe { ifinder_menu_blur(view, f32::from(radius).into(), dark.into()) };
    }
}


pub fn set_menu_open(window: &gpui_kit::Window, open: bool) {
    if let Some(view) = view(window) {
        unsafe { ifinder_glass_menu_open(view, open.into()) };
    }
}

pub fn active_appearance(window: &gpui_kit::Window) -> bool {
    window.is_window_active() || view(window).is_some_and(|view| unsafe {
        ifinder_glass_active_appearance(view) != 0
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::GlassWorkspaceAppearance;

    fn relative_luminance(c: gpui_kit::Hsla) -> f64 {
        let rgba: gpui_kit::Rgba = c.into();
        let lin = |v: f32| -> f64 {
            let v = v.clamp(0.0, 1.0) as f64;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(rgba.r) + 0.7152 * lin(rgba.g) + 0.0722 * lin(rgba.b)
    }

    fn contrast_ratio(a: gpui_kit::Hsla, b: gpui_kit::Hsla) -> f64 {
        let la = relative_luminance(a);
        let lb = relative_luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn content_treatment_maps_all_appearances() {
        assert_eq!(content_treatment(GlassWorkspaceAppearance::Tonal), Treatment::ContentTonal);
        assert_eq!(content_treatment(GlassWorkspaceAppearance::Soft), Treatment::ContentSoft);
        assert_eq!(content_treatment(GlassWorkspaceAppearance::Clear), Treatment::ContentClear);
        assert_eq!(Treatment::Standard as u8, 0);
        assert_eq!(Treatment::Inset as u8, 1);
        assert_eq!(Treatment::ContentTonal as u8, 2);
        assert_eq!(Treatment::ContentSoft as u8, 3);
        assert_eq!(Treatment::ContentClear as u8, 4);
    }

    #[test]
    fn workspace_fill_orders_alpha_and_falls_back_opaque() {
        let palette = crate::theme::Palette::light();
        let tonal = workspace_fill(&palette, GlassWorkspaceAppearance::Tonal, true, false);
        let soft = workspace_fill(&palette, GlassWorkspaceAppearance::Soft, true, false);
        let clear = workspace_fill(&palette, GlassWorkspaceAppearance::Clear, true, false);
        assert!(tonal.a > soft.a && soft.a > clear.a);
        assert_eq!(workspace_fill(&palette, GlassWorkspaceAppearance::Tonal, false, false).a, 1.0);
        assert_eq!(workspace_fill(&palette, GlassWorkspaceAppearance::Soft, false, false).a, 1.0);
        assert_eq!(workspace_fill(&palette, GlassWorkspaceAppearance::Clear, false, false).a, 1.0);
    }

    #[test]
    fn adjust_workspace_palette_boosts_contrast_when_requested() {
        let mut normal = crate::theme::Palette::light();
        adjust_workspace_palette(&mut normal, false);
        let mut hc = crate::theme::Palette::light();
        adjust_workspace_palette(&mut hc, true);
        assert_eq!(hc.text_secondary, hc.text);
        assert!(hc.divider.a > normal.divider.a);
    }

    #[test]
    fn translucent_alias_deserializes_to_clear_and_default_is_tonal() {
        assert_eq!(GlassWorkspaceAppearance::default(), GlassWorkspaceAppearance::Tonal);
        let parsed: GlassWorkspaceAppearance = serde_json::from_str("\"translucent\"").unwrap();
        assert_eq!(parsed, GlassWorkspaceAppearance::Clear);
    }

    #[test]
    fn opaque_fallback_meets_text_contrast() {
        for palette in [crate::theme::Palette::light(), crate::theme::Palette::dark()] {
            let fill = workspace_fill(&palette, GlassWorkspaceAppearance::Tonal, false, false);
            assert!(
                contrast_ratio(palette.text, fill) >= 7.0,
                "primary text contrast below 7:1 on opaque fallback (dark={})",
                palette.dark
            );
            assert!(
                contrast_ratio(palette.text_secondary, fill) >= 4.5,
                "secondary text contrast below 4.5:1 on opaque fallback (dark={})",
                palette.dark
            );
        }
    }
}
