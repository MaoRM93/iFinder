//! Brysk ve DirectLook'un ortak kodu; iki program da bu kütüphaneyi kullanır.

mod actions;
mod background;
mod maceverything;
mod fast_start;
mod archive_view;
mod bulk_rename;
mod command_palette;
mod conflict_dialog;
mod ctx_menu;
mod disk_usage;
mod dual_icons;
mod command_icon_assets;
mod material_icons;
mod fluent_menu;
mod flyout;
mod glass;
mod native_glass;
mod glass_watch;
pub(crate) mod gpui_windows;
mod liquid;
mod layout_panel;
mod git_ui;
mod prompt;
#[path = "prop_chooser_mac.rs"]
mod prop_chooser;
mod hash_panel;
mod i18n;
mod i18n_en;
mod folder_view;
mod icons;
mod keymap_editor;
mod last_window;
mod logfile;
mod layouts;
pub mod look;
mod image_cache;
mod menu_mac;
#[path = "installer_mac.rs"]
mod installer;
mod ops;
#[path = "picker_mac.rs"]
mod picker;
mod nav_touch;
mod ui_stall;
mod places;
mod settings;
mod settings_merge;
mod select_box;
mod settings_view;
mod share;
mod shortcuts;
mod shelf_view;
mod status_center;
mod transfer_view;
mod tags;
mod undo;
mod preview;
mod preview_trace;
mod run_names;
mod hotkey_field;
mod quick_search;
mod recycle_text;
mod recycle_view;
mod rtl;
mod theme;
mod thumb_cache;
mod workspace;

use std::path::PathBuf;

use gpui_kit::component::TitleBar;
use gpui_kit::*;
use rf_core::Location;

use crate::workspace::Workspace;

/// The window title bar's options: in a 48 px titlebar the horizontal axis is at y = 24 px;
/// macOS traffic lights are 14 px tall, so y = 17 px puts their centerline at 24 px.
pub(crate) fn traffic_light_position(native_glass: bool) -> gpui_kit::Point<gpui_kit::Pixels> {
    if native_glass { point(px(20.), px(19.)) } else { point(px(16.), px(17.)) }
}

pub(crate) fn titlebar_options() -> TitlebarOptions {
    TitlebarOptions { traffic_light_position: Some(traffic_light_position(false)), ..TitleBar::title_bar_options() }
}

/// Panics are written to the app's crash.log.
pub(crate) fn install_panic_log() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        rf_mac::handover::trace("panic (see crash.log)");
        if let Some(dir) = crate::settings::app_dir() {
            let _ = std::fs::create_dir_all(&dir);
            let bt = std::backtrace::Backtrace::force_capture();
            let line = format!(
                "[{}] {info}\n{bt}\n\n",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
            );
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("crash.log")) {
                let _ = f.write_all(line.as_bytes());
            }
        }
        prev(info);
    }));
}

/// Whether Brysk is registered as the default file manager.
pub static DEFAULT_FM: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Brysk answers other apps' Open/Save dialogs.
pub static FILE_DIALOGS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn dialog_dll() -> Option<String> {
    None
}

/// Opens a Brysk window. `start = None` restores the session (first window) or opens Home.
pub fn open_main_window(
    start: Option<Location>,
    ipc: Option<futures::channel::mpsc::UnboundedReceiver<String>>,
    bounds: Option<WindowBounds>,
    cx: &mut App,
) {
    open_main_window_made(start, ipc, bounds, cx);
}

fn saved_window_bounds(cx: &mut App) -> WindowBounds {
    let saved = cx.try_global::<settings::Settings>().and_then(|s| s.window);
    if let Some([_x, _y, w, h, max]) = saved
        && w.is_finite()
        && h.is_finite()
    {
        let (max_w, max_h) = cx
            .primary_display()
            .or_else(|| cx.displays().into_iter().next())
            .map(|d| {
                let s = d.bounds().size;
                (f32::from(s.width).max(720.), f32::from(s.height).max(420.))
            })
            .unwrap_or((3840., 2160.));
        let w = w.clamp(720., max_w);
        let h = h.clamp(420., max_h);
        let centered = WindowBounds::centered(size(px(w), px(h)), cx);
        if max >= 0.5
            && let WindowBounds::Windowed(b) = centered
        {
            return WindowBounds::Maximized(b);
        }
        return centered;
    }
    WindowBounds::centered(size(px(1280.), px(800.)), cx)
}

/// [`open_main_window`], saying whether the window was made (a second launch waits for that answer: see `rf_mac::handover`).
pub fn open_main_window_made(
    start: Option<Location>,
    ipc: Option<futures::channel::mpsc::UnboundedReceiver<String>>,
    bounds: Option<WindowBounds>,
    cx: &mut App,
) -> bool {
    let options = WindowOptions {
        window_bounds: Some(bounds.unwrap_or_else(|| saved_window_bounds(cx))),
        window_min_size: Some(size(px(720.), px(420.))),
        window_background: crate::theme::window_material(WindowBackgroundAppearance::MicaBackdrop),
        titlebar: Some(titlebar_options()),
        // A window asked for from a menu opens while that menu is closing: make sure it is
        // the one in front afterwards (Cmd+N and the menu item behave the same).
        focus: true,
        ..TitleBar::window_options()
    };
    match gpui_kit::open_window(options, cx, move |window, cx| cx.new(|cx| Workspace::new(start, ipc, window, cx))) {
        Ok((handle, _)) => {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            true
        }
        Err(e) => {
            log::error!("open window: {e:#}");
            rf_mac::handover::trace("open window: failed");
            false
        }
    }
}

/// The first launch on macOS: explains Full Disk Access (recommended so Brysk can browse all
/// folders, Trash, and protected locations without repeated prompts) and optional Finder Dock
/// integration.
fn mac_onboarding(needs_fda: bool, cx: &mut App) {
    use crate::i18n::tx;
    use crate::prompt::{Button, Kind};
    use std::cell::Cell;
    use std::rc::Rc;
    let Some(w) = cx.active_window().or_else(|| cx.windows().first().copied()) else { return };
    let message = if needs_fda {
        tx(
            "Tam Disk Erişimi önerilir",
            "Full Disk Access is recommended so Brysk can browse all folders, Trash, and protected locations without repeated macOS prompts.\n\nThe Finder option uses a small background helper and needs Accessibility access.",
        )
    } else {
        tx(
            "Klasör erişimi izni",
            "Allow folder access when macOS asks.\n\nThe Finder option uses a small background helper and needs Accessibility access.",
        )
    };
    let checked = Rc::new(Cell::new(true));
    let check = crate::prompt::Check {
        label: tx("Finder Dock simgesinden Brysk'ı aç", "Finder Dock icon opens Brysk").into(),
        checked: checked.clone(),
    };
    let mut buttons = Vec::new();
    if needs_fda {
        buttons.push(Button::new(
            tx("Tam Disk Erişimi ver", "Grant Full Disk Access"),
            Kind::Normal,
            |_, _, _| {
                rf_mac::open_full_disk_access_settings();
                Ok(())
            },
        ));
    }
    buttons.push(Button::new(tx("Devam", "Continue"), Kind::Primary, move |_, _, cx| {
        let enabled = checked.get();
        // Close the welcome dialog before macOS presents its own permission prompt.
        cx.defer(move |cx| settings::set_finder_dock_redirect(enabled, cx));
        Ok(())
    }));
    let _ = w.update(cx, |_, window, cx| {
        crate::prompt::show_check(tx("Brysk'a Hoş Geldiniz", "Welcome to Brysk"), Some(message.to_string()), check, buttons, window, cx);
    });
}

/// Quits now, or once running copy/move/delete operations finish (closing the window must not
/// cut a copy in half). A window opened meanwhile (second launch) cancels the quit.
pub(crate) fn quit_when_idle(cx: &mut App) {
    let running = |cx: &App| cx.try_global::<status_center::OpsGlobal>().map_or(0, |g| g.0.read(cx).running());
    if running(cx) == 0 {
        save_and_quit(cx);
        return;
    }
    cx.spawn(async move |cx| loop {
        cx.background_executor().timer(std::time::Duration::from_millis(500)).await;
        let done = cx.update(|cx| {
            if workspace::any_main_window(cx) {
                return Some(false);
            }
            (running(cx) == 0).then_some(true)
        });
        match done {
            Some(true) => {
                cx.update(save_and_quit);
                break;
            }
            Some(false) => break,
            None => {}
        }
    })
    .detach();
}

/// Finish persistence on a worker while the event loop can still service native callbacks.
fn save_and_quit(cx: &mut App) {
    // The quit and a second launch's request meet here (GitHub issue 15): a request that was taken and is not acted on yet stops the
    // quit (it opens a window, and that keeps the process); once the quit goes ahead, requests are refused with `leaving` and the
    // second launch shows its folder itself. Without this a folder opened while the app was quitting was forwarded to a process
    // that closed the window it opened, or that never looked at it.
    if !rf_mac::handover::GATE.try_leave() {
        rf_mac::handover::trace("quit: held back, a request is in flight");
        return;
    }
    rf_mac::handover::trace("quit: leaving, requests are refused from now on");
    static FINALIZING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if FINALIZING.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return;
    }
    let settings = cx.global::<settings::Settings>().clone();
    let finish = cx.background_spawn(async move {
        settings.save();
        maceverything::shutdown();
    });
    cx.spawn(async move |cx| {
        finish.await;
        cx.update(|cx| cx.quit());
    }).detach();
}

/// The variable a restarted Brysk is started with: the process id of the one that is ending (see [`restart`]).
const AFTER_EXIT_ENV: &str = "RUSTYFILES_AFTER_EXIT";

/// Restarts Brysk: DirectLook and the dock are asked to stop, a new Brysk is started that waits for this one to end, and
/// this one quits the usual way (settings and session written). The new one opens its last session and brings the dock and
/// DirectLook back according to saved settings. Background helpers stop before the replacement process opens the session.
/// Available from the command palette and the restart shortcut.
pub(crate) fn restart(cx: &mut App) {
    let Ok(me) = std::env::current_exe() else { return };
    let pid = std::process::id().to_string();
    std::thread::spawn(move || {
        rf_mac::single_instance::send_to(&look::ipc::app_name(), &look::ipc::Msg::Quit.encode());
        // (no folder: the new process opens the last session; its working directory is never the installation folder)
        let dir = std::env::temp_dir();
        if let Err(e) = std::process::Command::new(&me).env(AFTER_EXIT_ENV, &pid).current_dir(dir).spawn() {
            log::warn!("restart: the new Brysk did not start: {e}");
        }
    });
    // (give the stops their moment, then quit; the new process waits for this one to be gone)
    cx.spawn(async move |cx| {
        cx.background_executor().timer(std::time::Duration::from_millis(600)).await;
        cx.update(|cx| {
            rf_mac::handover::GATE.leave_now();
            workspace::save_all_sessions(cx);
            save_and_quit(cx)
        });
    })
    .detach();
}

/// A restarted Brysk: waits (up to ten seconds) for the one that started it to end, so that it does not hand its start to
/// that one as a second launch does.
fn wait_for_the_old_one() {
    let Some(pid) = std::env::var(AFTER_EXIT_ENV).ok().and_then(|p| p.trim().parse::<u32>().ok()) else { return };
    // (not inherited by what this process starts)
    unsafe { std::env::remove_var(AFTER_EXIT_ENV) };
    let _ = pid;
}

/// `Path::is_dir` with a time limit (it can block for the SMB timeout on an offline share).
pub(crate) fn is_dir_bounded(p: PathBuf, limit: std::time::Duration) -> Option<bool> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(p.is_dir());
    });
    rx.recv_timeout(limit).ok()
}

/// A shell namespace argument resolved to a folder we list ourselves that is not on the file
/// system (see `rf_mac::shellfolder::browsable`), within `limit`.
fn shell_place_bounded(arg: &str, limit: std::time::Duration) -> Option<rf_mac::shellfolder::Place> {
    let (tx, rx) = std::sync::mpsc::channel();
    let arg = arg.to_string();
    std::thread::spawn(move || {
        let _ = tx.send(rf_mac::shellfolder::browsable(&arg));
    });
    rx.recv_timeout(limit).ok().flatten().filter(|p| p.fs_path.is_none())
}

/// Brysk'ın girişi.
/// Start-up timing (`RUSTYFILES_TRACE_START=1`, logged at info): milliseconds since the process
/// was created, at the steps before the first window.
pub(crate) fn start_mark(step: &str) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var_os("RUSTYFILES_TRACE_START").is_some()) {
        eprintln!("start: {step} at {} ms", rf_mac::process_age_ms());
    }
}

/// Finder starts an app with a bare `/usr/bin:/bin:/usr/sbin:/sbin`; Homebrew's `git`, `gh`
/// and the tools "Open Terminal" expects live elsewhere. Put the usual macOS locations in
/// front once, so this process and every child it starts can find them.
fn extend_macos_path() {
    let mut dirs: Vec<std::path::PathBuf> = ["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin", "/usr/local/sbin", "/usr/bin", "/bin", "/usr/sbin", "/sbin"]
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect();
    if let Some(home) = std::env::var_os("HOME") {
        let home = std::path::PathBuf::from(home);
        for extra in [home.join(".local/bin"), home.join(".cargo/bin")] {
            if !dirs.contains(&extra) {
                dirs.push(extra);
            }
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&path) {
            if !dirs.contains(&p) {
                dirs.push(p);
            }
        }
    }
    if let Ok(joined) = std::env::join_paths(dirs) {
        // SAFETY: the first thing `main` does, before any thread of ours exists.
        unsafe { std::env::set_var("PATH", joined) };
    }
}

pub fn main() {
    start_mark("main");
    extend_macos_path();
    wait_for_the_old_one();
    // Not in the installation folder: the updater renames it, and Windows refuses while it is a working directory of this process
    // or of anything this process starts (`rf_mac::ownfolder`). Before everything else, so that every child inherits the way out.
    rf_mac::ownfolder::leave();
    // Velopack (installer / updater): first, it may run an install hook and exit
    installer::startup();
    // the id Velopack gives the Start menu / taskbar shortcuts: a pin survives updates
    rf_mac::window::set_app_id(installer::APP_ID);
    install_panic_log();
    if std::env::var_os("RUSTYFILES_WINDOW_DUMP").is_some() {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(4));
            rf_mac::window::dump_windows();
        });
    }
    // developer probe for the thumbnail pipeline (`RUSTYFILES_THUMB_PROBE=<file>`)
    if let Some(probe) = std::env::var_os("RUSTYFILES_THUMB_PROBE") {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(2));
            match rf_mac::thumbs::get_image(std::path::Path::new(&probe), 128, rf_mac::thumbs::Kind::Thumbnail) {
                Ok(b) => log::warn!("thumb probe ok: {}x{}", b.width, b.height),
                Err(e) => log::warn!("thumb probe failed: {e:#}"),
            }
            if std::path::Path::new(&probe).extension().is_some_and(|e| e == "pdf") {
                match rf_mac::look::pdf::Pdf::open(std::path::Path::new(&probe), None).and_then(|p| p.render(0, 256)) {
                    Ok(b) => log::warn!("pdf probe ok: {}x{}", b.width, b.height),
                    Err(e) => log::warn!("pdf probe failed: {e:#}"),
                }
            }
        });
    }
    rf_mac::shell::suppress_critical_error_dialogs();
    // before any shell icon/thumbnail work: see keep_gdiplus_alive (loader-lock deadlock)
    rf_mac::thumbs::keep_gdiplus_alive();
    // Logs go to stderr and to brysk.log in the settings folder; override the level with
    // RUST_LOG. The hybrid renderer (gpui_windows) logs its GPU/CPU switches at info level.
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn,gpui_windows=info"))
        .target(env_logger::Target::Pipe(Box::new(logfile::Tee::new())))
        .format_timestamp_millis()
        .init();
    start_mark("logging");

    // As default file manager we also receive shell namespaces (Control Panel = "::{…}") and
    // non-folders: hand those back to Explorer so nothing becomes unreachable.
    // The folder check is bounded: an offline network path must not keep the window from
    // appearing for the whole SMB timeout. Undecided after 2 s = treat as a (slow) folder.
    // `--settings=directlook`: DirectLook'un simge menüsünden "DirectLook ayarları"
    // `--settings=speed`: straight to Settings → Speed test
    // `--settings=dock`: straight to Settings → Dock
    let settings_arg = std::env::args().nth(1).and_then(|a| a.strip_prefix("--settings=").map(str::to_string));
    let open_look_settings = settings_arg.is_some();
    // `--pick <pipe>`: an app's Open/Save dialog (rustyfiles_dialog.dll) asks for a file
    let pick = (std::env::args().nth(1).as_deref() == Some("--pick")).then(|| std::env::args().nth(2)).flatten();
    let desktop_preview = false;
    let switcher_preview = false;
    let bar_preview = desktop_preview || switcher_preview || std::env::args().nth(1).as_deref() == Some("--bar-preview");
    let dock = false;
    let snip_only = false;
    if dock {
        // before the settings are loaded: the dock owns no tray icon, no name index and no hotkey
        background::DOCK_PROCESS.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    let arg = std::env::args().nth(1).map(|a| a.trim().trim_matches('"').to_string()).filter(|a| !a.is_empty());
    let arg = arg.filter(|_| !open_look_settings && pick.is_none() && !bar_preview && !dock && !snip_only);
    // jump list task "New window"
    let new_window = arg.as_deref() == Some(rf_mac::jumplist::NEW_WINDOW_ARG);
    let arg = arg.filter(|_| !new_window);
    let mut start: Option<Location> = None;
    // Explorer's `/select,<file>`: its folder, with the file selected
    // (callers also write `/select, <file>`: the path then comes as the next argument)
    let all_args = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    let mut select = {
        let lower = all_args.to_ascii_lowercase();
        (lower.starts_with("/select,") || lower.starts_with("-select,"))
            .then(|| all_args[8..].trim().trim_matches('"').to_string())
            // bounded like the folder check below: an offline share must not hold the window
            .filter(|file| {
                PathBuf::from(file)
                    .parent()
                    .is_some_and(|d| is_dir_bounded(d.to_path_buf(), std::time::Duration::from_secs(2)) != Some(false))
            })
    };
    let arg = if select.is_some() { None } else { arg };
    if let Some(file) = &select {
        let p = PathBuf::from(file);
        start = p.parent().map(|d| Location::Path(d.to_path_buf()));
        *workspace::START_SELECT.lock().unwrap() = p.file_name().map(|n| n.to_string_lossy().into_owned());
    }
    // desktop icons (This PC, Recycle Bin) arrive as shell namespaces: those we show ourselves
    if let Some(loc) = arg.as_deref().and_then(Location::from_shell_name) {
        start = Some(loc);
    } else if let Some(arg) = arg {
        let shell_namespace = arg.starts_with("::") || arg.to_ascii_lowercase().starts_with("shell:");
        // a namespace folder we can list ourselves (a phone, Network, a library…) opens here;
        // Control Panel and other applets (and anything that does not enumerate) stay with Explorer.
        // Bounded like the folder check: a device that hangs must not keep the window away.
        let shell_place = if shell_namespace { shell_place_bounded(&arg, std::time::Duration::from_secs(3)) } else { None };
        if let Some(place) = shell_place {
            start = Some(Location::Shell { parsing: place.parsing, name: place.name });
        } else {
            // a network server root (\\nas) isn't a "directory" to Rust, but we browse its shares
            let server = rf_mac::network::server_root(std::path::Path::new(&arg)).is_some();
            let is_dir = if shell_namespace {
                Some(false)
            } else if server {
                Some(true)
            } else {
                is_dir_bounded(PathBuf::from(&arg), std::time::Duration::from_secs(2))
            };
            // a browsable archive (DirectLook's "Brysk'ta aç") opens like a folder, here
            let archive = !shell_namespace && archive_view::is_browsable(std::path::Path::new(&arg));
            if is_dir == Some(false) && !archive {
                // macOS has no Explorer to hand a file back to: open its folder with the file
                // selected, which is what the Finder does for "Reveal in Finder".
                let p = PathBuf::from(&arg);
                if p.is_file()
                    && let (Some(dir), Some(name)) = (p.parent(), p.file_name())
                {
                    start = Some(Location::Path(dir.to_path_buf()));
                    *workspace::START_SELECT.lock().unwrap() = Some(name.to_string_lossy().into_owned());
                }
            }
            if start.is_none() {
                start = Some(Location::Path(PathBuf::from(arg)));
            }
        }
    }
    // Cache the registry state for the settings page (read once, off the hot path).
    // A picker started for another app's Open/Save (--pick) only reads: whichever rustyfiles.exe
    // the dialog DLL started (a test build too) must not re-point the user's registrations.
    // The dock is a side process that only reads: it neither re-points the registrations nor cleans the main app's temp copies.
    // (nor from the switcher preview, a try-out of one window: it re-points nothing in the registry, config directory or not)
    let registers = pick.is_none() && !dock && !switcher_preview && std::env::var_os("RUSTYFILES_CONFIG_DIR").is_none();
    std::thread::spawn(move || {
        // copies opened/copied out of archives days ago
        if !dock {
            crate::archive_view::clean_temp();
        }
        // default file manager whose registered exe vanished (moved / rebuilt elsewhere):
        // re-point it here, or Windows can't open any folder. Not from test instances.
        if registers {
            if let Ok(me) = std::env::current_exe() {
                if rf_mac::default_fm::heal(&me.display().to_string(), rf_mac::default_fm::CLASSES) {
                    log::warn!("default file manager re-registered to {}", me.display());
                }
                if rf_mac::default_fm::add_archives(&me.display().to_string(), rf_mac::default_fm::CLASSES) {
                    log::warn!("default file manager: archive registration updated");
                }
            }
        }
        // Open/Save dialogs: a registration whose DLL moved is pointed here (not from tests)
        if registers {
            if rf_mac::dialog_reg::is_enabled(rf_mac::dialog_reg::CLASSES) {
                if let Some(dll) = dialog_dll() {
                    if rf_mac::dialog_reg::point_to(&dll, rf_mac::dialog_reg::CLASSES) {
                        log::warn!("file dialogs now use {dll}");
                    }
                }
            }
        }
        FILE_DIALOGS.store(rf_mac::dialog_reg::is_enabled(rf_mac::dialog_reg::CLASSES), std::sync::atomic::Ordering::Relaxed);
        DEFAULT_FM.store(
            rf_mac::default_fm::is_enabled(rf_mac::default_fm::CLASSES),
            std::sync::atomic::Ordering::Relaxed,
        )
    });

    // "Show in folder" from other apps (SHOpenFolderAndSelectItems: Telegram, browsers) while we
    // are the default file manager: Windows opens the folder through our verb and names the
    // file afterwards, to a window it finds in its window list (see rf_mac::shell_window). The
    // folder opens at once; the file, if one comes, is selected in it.
    const SHELL_SELECT_WAIT: std::time::Duration = std::time::Duration::from_secs(4);
    let shell_select = match &start {
        Some(Location::Path(dir)) if select.is_none() && std::env::var_os("RUSTYFILES_MULTI_INSTANCE").is_none() && std::env::var_os("RUSTYFILES_INSTANCE").is_none() && rf_mac::default_fm::is_enabled(rf_mac::default_fm::CLASSES) => {
            let (tx, rx) = std::sync::mpsc::channel();
            let dir = dir.clone();
            std::thread::spawn(move || {
                let _ = (&dir, &tx);
            });
            Some(rx)
        }
        _ => None,
    };
    let shell_selected = move |rx: std::sync::mpsc::Receiver<Option<PathBuf>>| {
        rx.recv_timeout(SHELL_SELECT_WAIT + std::time::Duration::from_secs(1)).ok().flatten().map(|f| format!("{}{}", workspace::SELECT_HERE_PREFIX, f.display()))
    };

    // Single instance: a second launch opens its folder as a tab in the running window.
    let message = match &start {
        _ if open_look_settings => look::ipc::ToApp::OpenSettings.encode(),
        _ if pick.is_some() => format!("{}{}", picker::PICK_PREFIX, pick.as_deref().unwrap_or_default()),
        _ if new_window => rf_mac::jumplist::NEW_WINDOW_ARG.to_string(),
        _ if select.is_some() => format!("{}{}", workspace::SELECT_PREFIX, select.as_deref().unwrap_or_default()),
        Some(Location::Path(p)) => p.to_string_lossy().into_owned(),
        Some(Location::RecycleBin) => "shell:RecycleBinFolder".to_string(),
        Some(Location::Shell { parsing, .. }) => format!("{}{parsing}", workspace::SHELL_PREFIX),
        // a search link goes on to the running window as a search link
        Some(Location::Search { root, query }) => {
            let enc = |s: &str| s.replace('%', "%25").replace('&', "%26");
            format!("search-ms:query={}&crumb=location:{}", enc(query), enc(&root.to_string_lossy()))
        }
        _ => String::new(),
    };
    // RUSTYFILES_MULTI_INSTANCE=1 skips forwarding (automated tests run several copies).
    let multi = std::env::var_os("RUSTYFILES_MULTI_INSTANCE").is_some() || bar_preview || dock || snip_only;
    let dock_instance: Option<((), ())> = None;
    let (_dock_guard, mut dock_messages) = match dock_instance {
        Some((guard, rx)) => (Some(guard), Some(rx)),
        None => (None, None),
    };
    rf_mac::handover::trace(&format!("main: launch, request of {} bytes, multi {multi}", message.len()));
    let _instance = if multi {
        None
    } else {
        // (the hand-over waits for the running instance's answer, and shows the folder here when that one is leaving: see rf_mac::handover)
        match rf_mac::handover::acquire(&message) {
            rf_mac::single_instance::Role::Forwarded => {
                // the folder is on its way to the running window; the file to select follows
                if let Some(msg) = shell_select.and_then(shell_selected) {
                    rf_mac::handover::send_followup(&msg);
                }
                return;
            }
            rf_mac::single_instance::Role::Primary(guard) => Some(guard),
        }
    };
    let _primary_instance = _instance.is_some() && pick.is_none() && !bar_preview && !dock;
    let (ipc_tx, ipc_rx) = futures::channel::mpsc::unbounded::<String>();
    // second launches: each comes with the acknowledgement it waits for (the other senders of ipc_tx need none)
    let (launch_tx, launch_rx) = futures::channel::mpsc::unbounded::<(String, rf_mac::handover::Ack)>();
    if let Some(rx) = shell_select {
        let tx = ipc_tx.clone();
        std::thread::spawn(move || {
            if let Some(msg) = shell_selected(rx) {
                let _ = tx.unbounded_send(msg);
            }
        });
    }
    if !multi {
        rf_mac::handover::serve(move |m, ack| {
            let _ = launch_tx.unbounded_send((m, ack));
        });
    }

    // (the first window on the CPU renderer or on the card: what this machine was like the last time, see `fast_start`)
    fast_start::before_app(!dock && !bar_preview && pick.is_none() && !snip_only && !open_look_settings);
    start_mark("before the app");
    let application = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    // macOS: closing the window with "run in the background" on leaves the app alive;
    // clicking the Dock icon (or opening it again) has to bring a window back. GPUI's
    // application delegate reports exactly that reopen request (and only when no window is
    // visible), so it is registered on the application, before the event loop starts.
    application.on_reopen(|cx| {
        // The initial launch will open its window once the preferences are available.
        if cx.try_global::<settings::Settings>().is_none() { return; }
        if let Some(w) = workspace::main_windows(cx).into_iter().next() {
            let _ = w.update(cx, |_, window, _| window.activate_window());
        } else {
            // centred, like the first launch (the last placement is not reused on macOS)
            open_main_window(None, None, None, cx);
        }
    });
    {
        let tx = ipc_tx.clone();
        application.on_open_urls(move |urls| {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for url in urls {
                    if let Some((path, is_dir)) = rf_mac::shell::external_path_target(&url) {
                        let msg = if is_dir {
                            path.to_string_lossy().into_owned()
                        } else {
                            format!("{}{}", workspace::SELECT_PREFIX, path.to_string_lossy())
                        };
                        let _ = tx.unbounded_send(msg);
                    }
                }
            });
        });
    }
    let initialize = move |settings: settings::Settings, cx: &mut App| {
        settings.apply_side_effects();
        cx.set_global(settings);
        start_mark("settings loaded");
        rf_core::sort::set_turkish_collation(rf_mac::encoding::user_locale_is_turkish());
        // eski kod sayfalı metinlerin tahmini: Türkçe olmayan sistemde Türkçe ipucu verilmez
        if !rf_mac::encoding::user_locale_is_turkish() {
            rf_core::textload::set_locale_hint(None);
        }
        settings::apply_component_theme(cx);
        cx.set_global(tags::load());
        let ops = cx.new(status_center::Ops::new);
        // the Status Center flyout is its own Acrylic window, opened/closed with `open`
        cx.observe(&ops, |ops, cx| {
            status_center::sync_popup(&ops, cx);
            status_center::sync_taskbar(&ops, cx);
        })
        .detach();
        cx.set_global(status_center::OpsGlobal(ops));
        actions::bind(cx);
        actions::bind_user(cx);
        menu_mac::install(cx);
        keymap_editor::init(cx);
        if let Some(page) = &settings_arg {
            settings_view::open_page(
                match page.as_str() {
                    "general" => settings_view::Page::General,
                    _ => settings_view::Page::Look,
                },
                cx,
            );
        }
        // copies and moves keep a crash-safe journal there (see rf_mac::fastcopy)
        if let Some(d) = settings::app_dir() {
            rf_mac::fastcopy::set_journal_dir(d.join("jobs"));
        }
        // folder sizes survive a restart (shown at once, measured again when asked for)
        if let Some(d) = settings::local_data_dir() {
            rf_mac::foldersize::shared_cache().persist(d.join("foldersizes.bin"));
        }
        // The macOS window opens centred on the screen, like a freshly launched app, not at
        // the place the last session left it.
        let bounds = None;
        match pick.clone() {
            // started only to answer a dialog: no main window
            Some(pipe) => picker::begin(pipe, cx),
            None => {
                let first_run = cx.global::<settings::Settings>().first_start_ms == 0;
                installer::count_start(cx);
                start_mark("opening the window");
                open_main_window(if open_look_settings { Some(Location::Settings) } else { start }, None, bounds, cx);
                start_mark("window opened");
                fast_start::remember(cx);
                maceverything::start_background();
                quick_search::init(cx);
                // a copy or move cut off last time: ask to carry it on
                status_center::offer_resume(cx);
                if first_run && pick.is_none() && !cfg!(debug_assertions) {
                    crate::settings::update(cx, |s| s.first_start_ms = chrono::Utc::now().timestamp_millis());
                    cx.spawn(async move |cx| {
                        cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
                        let granted = cx.background_executor().spawn(async { rf_mac::has_full_disk_access() }).await;
                        cx.update(|cx| mac_onboarding(!granted, cx));
                    })
                    .detach();
                }
            }
        }
        if snip_only {
            // nothing else of the app runs in this process; the snip quits it when it is over
            cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
            return;
        }
        if dock {
            // a side process: no updates, no DirectLook, no tray, no drive-eject handler, and no "last window closed" saving of
            // the settings (it only ever reads them); it ends when the dock module quits it
            cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
            return;
        }
        // updates from GitHub Releases (installed copies only)
        installer::set_beta_updates(cx.global::<settings::Settings>().beta_updates);
        installer::spawn_checks(cx, |cx| cx.refresh_windows());
        // "Safely remove" / eject: let go of a drive when Windows asks (see rf_mac::removal)
        {
            let (tx, mut rx) = futures::channel::mpsc::unbounded::<(char, std::sync::mpsc::Sender<()>)>();
            rf_mac::removal::start(move |letter, ack| {
                let _ = tx.unbounded_send((letter, ack));
            });
            cx.spawn(async move |cx| {
                use futures::StreamExt;
                while let Some((letter, ack)) = rx.next().await {
                    cx.update(|cx| workspace::release_drive(letter, cx));
                    let _ = ack.send(());
                }
            })
            .detach();
        }
        // Second launches arrive here and go to whichever window is still open.
        let mut ipc_rx = ipc_rx;
        cx.spawn(async move |cx| {
            use futures::StreamExt;
            while let Some(msg) = ipc_rx.next().await {
                cx.update(|cx| workspace::route_ipc(msg, cx));
            }
        })
        .detach();
        // The launches of second processes, which wait for this answer: told once the tab or window is there. A quit that was held
        // back for the sake of a request (see save_and_quit) is looked at again when the last one is acted on, and goes ahead if the
        // request left nothing open.
        let mut launch_rx = launch_rx;
        cx.spawn(async move |cx| {
            use futures::StreamExt;
            while let Some((msg, ack)) = launch_rx.next().await {
                rf_mac::handover::trace("first: acting on a request");
                let shown = cx.update(|cx| workspace::route_ipc_shown(msg, cx));
                // (no window could be made: the second launch is told, and shows the folder itself)
                let quit_held_back = if shown { ack.done() } else { ack.refuse() };
                if quit_held_back {
                    cx.update(|cx| last_window::settle(cx, switcher_preview));
                }
            }
        })
        .detach();
        // The last window closing ends the app (GPUI does not on its own: the process would
        // linger invisibly and swallow every later launch through the single-instance pipe).
        // With "run in the background" on, the app stays in the notification area instead.
        background::init(cx);
        {
            cx.on_action(|_: &crate::actions::CheckForUpdates, cx| {
                #[cfg(target_os = "macos")]
                if let Some(handle) = cx.active_window() {
                    let _ = handle.update(cx, |_, window, cx| installer::show_update(window, cx, true));
                }
                #[cfg(not(target_os = "macos"))]
                installer::check();
                cx.refresh_windows();
            });
            // With no window the menu bar's actions have no dispatch tree of their own; the
            // few entries that make sense without one open a window first. (With a window the
            // workspace handles them, so these do nothing then.)
            cx.on_action(|_: &crate::actions::NewWindow, cx| {
                if !workspace::any_main_window(cx) {
                    open_main_window(None, None, None, cx);
                }
            });
            cx.on_action(|_: &crate::actions::NewTab, cx| {
                if !workspace::any_main_window(cx) {
                    open_main_window(None, None, None, cx);
                }
            });
            cx.on_action(|_: &crate::actions::GoSettings, cx| {
                if !workspace::any_main_window(cx) {
                    open_main_window(Some(Location::Settings), None, None, cx);
                }
            });
            cx.on_action(|_: &crate::actions::Quit, cx| {
                background::quit_app(cx);
            });
        }
        // GPUI would quit by itself when the last window closes (QuitMode::Default on Windows):
        // that cut running copies in half and makes background mode impossible. We decide.
        cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
        cx.on_window_closed(move |cx, _| last_window::settle(cx, switcher_preview))
        .detach();
        cx.activate(true);
    };
    application.run(move |cx| {
        start_mark("app running");
        gpui_kit::init(cx);
        ui_stall::start(cx);
        cx.set_quit_mode(gpui_kit::QuitMode::Explicit);
        let preferences = cx.background_spawn(async { settings::Settings::read_startup() });
        cx.spawn(async move |cx| {
            let settings = preferences.await;
            cx.update(|cx| initialize(settings, cx));
        }).detach();
    });
    rf_mac::handover::trace("main: event loop ended");
}
