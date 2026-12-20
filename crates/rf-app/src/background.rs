//! Running in the background, optional tray visibility and notifications for
//! long operations — Files' "leave app running in the background" and its toasts.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui_kit::*;

use crate::status_center::{OpPhase, Ops};
use crate::t;

/// Set while "Quit" from the tray closes the windows (so closing them really exits).
static QUITTING: AtomicBool = AtomicBool::new(false);
static TRAY_ON: AtomicBool = AtomicBool::new(false);

/// Operations shorter than this never notify.
const NOTIFY_AFTER: Duration = Duration::from_secs(10);

pub fn quitting() -> bool {
    QUITTING.load(Ordering::Relaxed)
}

fn labels() -> rf_mac::tray::Labels {
    rf_mac::tray::Labels {
        tooltip: "iFinder".into(),
        open: t!("Brysk'ı aç").into(),
        new_window: t!("Yeni pencere").into(),
        settings: t!("Ayarlar").into(),
        quit: crate::i18n::tx("Çık", "Quit").into(),
    }
}

/// Bu süreç DirectLook: Brysk'ın bildirim alanı simgesi gösterilmez (DirectLook'un kendisi var).
pub static DIRECTLOOK_PROCESS: AtomicBool = AtomicBool::new(false);

/// This process is the dock (`Brysk --dock`): a side process like DirectLook, so it owns no tray icon, no name index and no
/// hotkey, and does not start or stop the dock itself.
pub static DOCK_PROCESS: AtomicBool = AtomicBool::new(false);

/// A process that only helps the main Brysk (DirectLook, the dock) and must leave the machine-wide things to it.
pub fn side_process() -> bool {
    DIRECTLOOK_PROCESS.load(Ordering::Relaxed) || DOCK_PROCESS.load(Ordering::Relaxed)
}

/// Synchronizes icon visibility; macOS controls this independently of background mode.
pub fn sync_tray(on: bool) {
    if side_process() {
        return;
    }
    if TRAY_ON.swap(on, Ordering::Relaxed) == on {
        return;
    }
    if on {
        rf_mac::tray::show(labels());
    } else {
        rf_mac::tray::hide();
    }
    // One icon in the notification area: while ours is there, DirectLook leaves its own out
    // (it reads this setting when told to reload; see look::app::tray_wanted).
    crate::look::ipc::send(crate::look::ipc::Msg::Reload, false);
}

/// A deliberate full exit; the Finder helper has an independent opt-in lifetime.
pub(crate) fn quit_app(cx: &mut App) {
    cx.defer(|cx| on_tray(rf_mac::tray::TrayEvent::Quit, cx));
}

/// Routes tray clicks to the app (call once at startup).
pub fn init(cx: &mut App) {
    {
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        rf_mac::finder_replace::start(move || { let _ = tx.unbounded_send(()); });
        cx.spawn(async move |cx| {
            use futures::StreamExt;
            while rx.next().await.is_some() {
                cx.update(|cx| cx.refresh_windows());
            }
        }).detach();
    }
    let (tx, mut rx) = futures::channel::mpsc::unbounded::<rf_mac::tray::TrayEvent>();
    rf_mac::tray::set_handler(move |e| {
        let _ = tx.unbounded_send(e);
    });
    cx.spawn(async move |cx| {
        use futures::StreamExt;
        while let Some(e) = rx.next().await {
            cx.update(|cx| on_tray(e, cx));
        }
    })
    .detach();
}

fn on_tray(e: rf_mac::tray::TrayEvent, cx: &mut App) {
    use rf_mac::tray::TrayEvent;
    match e {
        TrayEvent::Open => {
            // Ordering a window does not activate its app when another macOS app is in front.
            cx.activate(true);
            // bring an open main window forward (not whichever window comes first: that can be a pop-up), or open one (restoring
            // the last session)
            let first = crate::workspace::main_windows(cx).into_iter().next();
            match first {
                Some(w) => {
                    let _ = w.update(cx, |_, window, _| window.activate_window());
                }
                None => crate::open_main_window(None, None, None, cx),
            }
        }
        TrayEvent::NewWindow => crate::open_main_window(Some(rf_core::Location::Home), None, None, cx),
        TrayEvent::Settings => {
            crate::workspace::show_settings(cx);
        }
        TrayEvent::Quit => {
            if crate::workspace::guard_editors(cx) { return; }
            QUITTING.store(true, Ordering::Relaxed);
            let windows = cx.windows();
            if !crate::workspace::any_main_window(cx) {
                crate::quit_when_idle(cx);
            }
            for w in windows {
                let _ = w.update(cx, |_, window, _| window.remove_window());
            }
        }
    }
}

/// An operation ended: notify when it was long and Brysk is not in front.
pub fn op_finished(ops: &Entity<Ops>, id: u64, cx: &mut App) {
    if !cx.global::<crate::settings::Settings>().notify_long_ops {
        return;
    }
    // quiet work (ejecting a disk, opening with an app) never raises a notification
    if ops.read(cx).is_quiet(id) {
        return;
    }
    let Some((title, phase, took)) = ops.read(cx).summary(id) else { return };
    if took < NOTIFY_AFTER || rf_mac::window::app_in_front() {
        return;
    }
    let (head, body) = match phase {
        OpPhase::Done => (t!("İşlem tamamlandı"), title),
        OpPhase::Failed(e) => (t!("İşlem başarısız oldu"), format!("{title}\n{e}")),
        OpPhase::Cancelled | OpPhase::Running => return,
    };
    rf_mac::tray::notify(head, &body);
}


/// Render from the last completed probe. Only one protected-file read may be pending.
pub fn full_disk_access(cx: &mut App) -> Option<bool> {
    use std::cell::Cell;
    use std::time::Instant;
    thread_local! {
        static RESULT: Cell<Option<(Instant, bool)>> = const { Cell::new(None) };
        static PENDING: Cell<bool> = const { Cell::new(false) };
    }
    let last = RESULT.get();
    if last.is_none_or(|(at, _)| at.elapsed() >= Duration::from_secs(2)) && !PENDING.replace(true) {
        cx.spawn(async move |cx| {
            let granted = cx.background_executor().spawn(async { rf_mac::has_full_disk_access() }).await;
            PENDING.set(false);
            RESULT.set(Some((Instant::now(), granted)));
            if last.map(|(_, granted)| granted) != Some(granted) {
                cx.update(|cx| cx.refresh_windows());
            }
        }).detach();
    }
    last.map(|(_, granted)| granted)
}
