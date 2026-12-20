use gpui_kit::{IntoElement, Styled, canvas, px};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::c_void;

pub const PANEL_RADIUS_FALLBACK: f64 = 8.;

pub fn delay_ordering(window: &gpui_kit::Window) {
    if let Some(v) = view(window) { unsafe { ifinder_delay_ordering(v) } }
}

pub fn file_mouse_down(window: &gpui_kit::Window) {
    if let Some(v) = view(window) { unsafe { ifinder_file_mouse_down(v) } }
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
    fn ifinder_file_mouse_down(view: *mut c_void);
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

#[derive(Clone, Copy)]
#[repr(u8)]
pub enum Treatment {
    Standard = 0,
    Inset = 1,
    ContentTonal = 2,
    ContentSoft = 3,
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
