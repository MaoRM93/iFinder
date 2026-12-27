//! Optional Finder Dock-click redirection, ported from mishamyrt/finder-replace (MIT).
//! Copyright (c) 2026 Mikhail Khrustik. See NOTICE for the full upstream licence.
//! AX hit testing and the event tap run on a dedicated thread, never the app's UI thread.

use std::ffi::{CStr, c_void};
use std::ptr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::mach_port::{CFMachPort, CFMachPortInvalidate, CFMachPortRef};
use core_foundation::runloop::{CFRunLoop, CFRunLoopRef, CFRunLoopWakeUp, kCFRunLoopCommonModes};
use core_foundation::string::{CFString, CFStringRef};
use core_foundation::url::CFURL;
use core_graphics::display::CGDisplay;
use core_graphics::geometry::{CGPoint, CGRect};

const FINDER: &str = "/System/Library/CoreServices/Finder.app";
const DOCK: &[u8] = b"/System/Library/CoreServices/Dock.app/Contents/MacOS/Dock";
const DOWN: u32 = 1;
const UP: u32 = 2;
const DRAG: u32 = 6;
const MODIFIERS: u64 = 0x0002_0000 | 0x0004_0000 | 0x0008_0000 | 0x0010_0000;
const AX_BUDGET: Duration = Duration::from_millis(80);

static ENABLED: AtomicBool = AtomicBool::new(false);
static APP_AVAILABLE: AtomicBool = AtomicBool::new(false);
static STATUS: AtomicU8 = AtomicU8::new(0);
static WORKER: OnceLock<std::thread::Thread> = OnceLock::new();
static RUNLOOP: OnceLock<CFRunLoop> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Status {
    Off,
    NeedsAccessibility,
    Active,
    TapUnavailable,
    AppUnavailable,
}

pub fn status() -> Status {
    match STATUS.load(Ordering::SeqCst) {
        1 => Status::NeedsAccessibility,
        2 => Status::Active,
        3 => Status::TapUnavailable,
        4 => Status::AppUnavailable,
        _ => Status::Off,
    }
}

pub fn set_enabled(enabled: bool) {
    if ENABLED.swap(enabled, Ordering::SeqCst) != enabled {
        wake_worker();
    }
}

/// Recheck permissions after returning from System Settings or explicitly retrying.
pub fn retry() {
    if ENABLED.load(Ordering::SeqCst) && status() != Status::Active {
        wake_worker();
    }
}

/// Verify the tap thread can service its run loop without restarting a healthy tap.
pub(crate) fn when_responsive(reply: impl Fn() + Send + Sync + 'static) {
    if status() == Status::Active && let Some(runloop) = RUNLOOP.get() {
        let probe = block2::RcBlock::new(reply);
        unsafe {
            CFRunLoopPerformBlock(runloop.as_concrete_TypeRef(), kCFRunLoopCommonModes.cast(), &*probe);
            CFRunLoopWakeUp(runloop.as_concrete_TypeRef());
        }
    } else {
        // No tap is expected while waiting for Accessibility permission.
        reply();
    }
}

fn wake_worker() {
    if status() == Status::Active
        && let Some(runloop) = RUNLOOP.get()
    {
        stop_runloop(runloop);
    }
    if let Some(thread) = WORKER.get() {
        thread.unpark();
    }
}

fn stop_runloop(runloop: &CFRunLoop) {
    let target = runloop.clone();
    let stop = block2::RcBlock::new(move || target.stop());
    // Queue the stop as work, so a notification arriving just before Run cannot be lost.
    unsafe {
        CFRunLoopPerformBlock(
            runloop.as_concrete_TypeRef(),
            kCFRunLoopCommonModes.cast(),
            &*stop,
        );
        CFRunLoopWakeUp(runloop.as_concrete_TypeRef());
    }
}

/// Called only by the Finder agent. No permission prompt or tap while disabled.
pub fn start(
    executable: std::path::PathBuf,
    open: impl Fn() -> bool + Send + Sync + 'static,
    changed: impl Fn(Status) + Send + 'static,
) {
    let open = Arc::new(open);
    WORKER.get_or_init(|| {
        std::thread::spawn(move || {
            let _ = RUNLOOP.set(CFRunLoop::get_current());
            let mut failures = 0;
            loop {
                let available = executable.is_file();
                APP_AVAILABLE.store(available, Ordering::SeqCst);
                if !ENABLED.load(Ordering::SeqCst) {
                    publish(Status::Off, &changed);
                    std::thread::park();
                    failures = 0;
                    continue;
                } else if !available {
                    // Bundle replacement can remove the executable and its watcher together.
                    publish(Status::AppUnavailable, &changed);
                } else if !trusted() {
                    publish(Status::NeedsAccessibility, &changed);
                    // Permission grants do not reliably send a notification to this agent.
                } else if !run_tap(&executable, &*open, &changed) {
                    publish(Status::TapUnavailable, &changed);
                } else {
                    failures = 0;
                    continue;
                }
                std::thread::park_timeout(recovery_delay(failures));
                failures = (failures + 1).min(5);
            }
        })
        .thread()
        .clone()
    });
}

fn recovery_delay(failures: u32) -> Duration {
    Duration::from_millis((100_u64 << failures.min(5)).min(2000))
}

fn publish(status: Status, changed: &dyn Fn(Status)) {
    if STATUS.swap(status as u8, Ordering::SeqCst) != status as u8 {
        changed(status);
    }
}

fn trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Only an explicit opt-in or the permission button calls this; checking status never prompts.
pub fn request_permission() {
    let key = unsafe { CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt) };
    let options =
        CFDictionary::from_CFType_pairs(&[(key.as_CFType(), CFBoolean::true_value().as_CFType())]);
    unsafe {
        AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef());
    }
    retry();
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopPerformBlock(
        runloop: CFRunLoopRef,
        mode: CFTypeRef,
        block: &block2::Block<dyn Fn()>,
    );
}

type AxRef = *const c_void;
type EventRef = *mut c_void;
type TapCallback = unsafe extern "C" fn(*const c_void, u32, EventRef, *mut c_void) -> EventRef;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXUIElementCreateSystemWide() -> AxRef;
    fn AXUIElementGetTypeID() -> usize;
    fn AXUIElementGetPid(element: AxRef, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(element: AxRef, timeout: f32) -> i32;
    fn AXUIElementCopyElementAtPosition(element: AxRef, x: f32, y: f32, result: *mut AxRef) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: AxRef,
        name: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementPerformAction(element: AxRef, action: CFStringRef) -> i32;
    fn CGEventTapCreate(
        location: u32,
        placement: u32,
        options: u32,
        mask: u64,
        callback: TapCallback,
        context: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapEnable(tap: CFMachPortRef, enabled: bool);
    fn CGEventGetFlags(event: EventRef) -> u64;
    fn CGEventGetIntegerValueField(event: EventRef, field: u32) -> i64;
    fn CGEventGetLocation(event: EventRef) -> CGPoint;
    fn proc_pidpath(pid: i32, buffer: *mut c_void, size: u32) -> i32;
}

struct TapContext<'a> {
    system: CFType,
    executable: PathBuf,
    tap: CFMachPortRef,
    swallowing: bool,
    open: &'a dyn Fn() -> bool,
}

fn run_tap(
    executable: &std::path::Path,
    open: &dyn Fn() -> bool,
    changed: &dyn Fn(Status),
) -> bool {
    let _watch = match watch_application(executable, || {
        if APP_AVAILABLE.swap(false, Ordering::SeqCst) {
            wake_worker();
        }
    }) {
        Ok(watch) => watch,
        Err(e) => {
            log::warn!("Finder click app watch: {e}");
            return false;
        }
    };
    let system = unsafe { AXUIElementCreateSystemWide() };
    if system.is_null() {
        return false;
    }
    let mut context = TapContext {
        system: unsafe { CFType::wrap_under_create_rule(system) },
        executable: executable.to_path_buf(),
        tap: ptr::null_mut(),
        swallowing: false,
        open,
    };
    // The core-graphics crate's tap wrapper treats None as "pass"; the raw callback is
    // needed here to return null and suppress a matched click.
    let tap = unsafe {
        CGEventTapCreate(
            1,
            0,
            0,
            (1 << DOWN) | (1 << UP) | (1 << DRAG),
            on_mouse,
            &mut context as *mut _ as *mut c_void,
        )
    };
    if tap.is_null() {
        return false;
    }
    let tap = unsafe { CFMachPort::wrap_under_create_rule(tap) };
    context.tap = tap.as_concrete_TypeRef();
    let Ok(source) = tap.create_runloop_source(0) else {
        unsafe {
            CFMachPortInvalidate(context.tap);
        }
        return false;
    };
    let runloop = CFRunLoop::get_current();
    unsafe {
        runloop.add_source(&source, kCFRunLoopCommonModes);
        CGEventTapEnable(context.tap, true);
    }
    publish(Status::Active, changed);
    if ENABLED.load(Ordering::SeqCst) && APP_AVAILABLE.load(Ordering::SeqCst) {
        CFRunLoop::run_current();
    }
    unsafe {
        CGEventTapEnable(context.tap, false);
        runloop.remove_source(&source, kCFRunLoopCommonModes);
        CFMachPortInvalidate(context.tap);
    }
    true
}

fn watch_application(
    executable: &std::path::Path,
    unavailable: impl Fn() + Send + 'static,
) -> notify::Result<notify::RecommendedWatcher> {
    use notify::{RecursiveMode, Watcher};
    let path = executable.to_path_buf();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let replaced = event.as_ref().is_ok_and(|e| {
            matches!(
                e.kind,
                notify::EventKind::Remove(_)
                    | notify::EventKind::Modify(notify::event::ModifyKind::Name(_))
            ) || matches!(
                e.kind,
                notify::EventKind::Modify(notify::event::ModifyKind::Data(_))
            ) && e.paths.contains(&path)
        });
        if replaced || event.is_err() || !path.is_file() {
            unavailable();
        }
    })?;
    // Watch both the executable and the bundle root: Trash usually renames the whole .app.
    watcher.watch(executable, RecursiveMode::NonRecursive)?;
    if let Some(bundle) = executable
        .ancestors()
        .find(|p| p.extension().is_some_and(|ext| ext == "app"))
    {
        watcher.watch(bundle, RecursiveMode::NonRecursive)?;
    }
    // Close the race between registering the watch and installing the tap.
    if !executable.is_file() {
        return Err(notify::Error::path_not_found());
    }
    Ok(watcher)
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Pass,
    Swallow,
    Open,
}

fn mouse_action(active: &mut bool, kind: u32, finder: bool) -> Action {
    match kind {
        DOWN => {
            *active = finder;
            if finder { Action::Open } else { Action::Pass }
        }
        UP => {
            if std::mem::take(active) {
                Action::Swallow
            } else {
                Action::Pass
            }
        }
        DRAG if *active => Action::Swallow,
        _ => Action::Pass,
    }
}

fn plain_click(enabled: bool, app_available: bool, flags: u64) -> bool {
    enabled && app_available && flags & MODIFIERS == 0
}

unsafe extern "C" fn on_mouse(
    _: *const c_void,
    kind: u32,
    event: EventRef,
    context: *mut c_void,
) -> EventRef {
    // The tap invokes this only on its owning run loop; context outlives the invalidated tap.
    let context = unsafe { &mut *(context as *mut TapContext<'_>) };
    if kind == 0xffff_fffe || kind == 0xffff_ffff {
        context.swallowing = false;
        if !trusted() {
            CFRunLoop::get_current().stop();
            return event;
        }
        unsafe {
            CGEventTapEnable(context.tap, ENABLED.load(Ordering::SeqCst));
        }
        return event;
    }
    if event.is_null() {
        return event;
    }
    let enabled = ENABLED.load(Ordering::SeqCst);
    let available = APP_AVAILABLE.load(Ordering::SeqCst);
    if kind == DOWN && plain_click(enabled, available, unsafe { CGEventGetFlags(event) }) {
        let deadline = Instant::now() + AX_BUDGET;
        let point = unsafe { CGEventGetLocation(event) };
        let Some(element) = element_at(&context.system, point, deadline) else {
            context.swallowing = false;
            return event;
        };
        if unsafe { CGEventGetIntegerValueField(event, 1) } == 2 {
            if let Some(path) = desktop_item_at(&context.system, element.clone(), deadline) {
                if let Some(target) = resolve_desktop_target(path)
                .flatten()
                {
                    if launch_folder(&context.executable, target) {
                        context.swallowing = true;
                        return ptr::null_mut();
                    }
                }
            }
        }
        match dock_click_target(&context.system, element, deadline) {
            Some(DockTarget::FinderApp) => {
                context.swallowing = true;
                if (context.open)() {
                    return ptr::null_mut();
                }
                context.swallowing = false;
                return event;
            }
            Some(DockTarget::StackFolder { path, dock_item }) => {
                if launch_folder(&context.executable, path) {
                    // Dismiss the open Dock stack since the button click itself is swallowed.
                    if time_left(&dock_item, deadline) { unsafe {
                        AXUIElementPerformAction(
                            dock_item.as_CFTypeRef(),
                            CFString::new("AXPress").as_concrete_TypeRef(),
                        );
                    } }
                    context.swallowing = true;
                    return ptr::null_mut();
                }
                return event;
            }
            None => {}
        }
    }
    match mouse_action(&mut context.swallowing, kind, false) {
        Action::Pass => event,
        Action::Swallow => ptr::null_mut(),
        Action::Open => event,
    }
}

fn time_left(system: &CFType, deadline: Instant) -> bool {
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .as_secs_f32();
    remaining > 0.
        && unsafe { AXUIElementSetMessagingTimeout(system.as_CFTypeRef(), remaining.min(0.1)) == 0 }
}

fn attribute(system: &CFType, element: &CFType, name: &str, deadline: Instant) -> Option<CFType> {
    if !time_left(system, deadline) || !time_left(element, deadline) {
        return None;
    }
    let mut value = ptr::null();
    let error = unsafe {
        AXUIElementCopyAttributeValue(
            element.as_CFTypeRef(),
            CFString::new(name).as_concrete_TypeRef(),
            &mut value,
        )
    };
    owned_value(error, value)
}

fn owned_value(error: i32, value: CFTypeRef) -> Option<CFType> {
    if value.is_null() {
        return None;
    }
    let value = unsafe { CFType::wrap_under_create_rule(value) };
    (error == 0).then_some(value)
}

fn string_value(value: Option<CFType>) -> Option<String> {
    value
        .and_then(|v| v.downcast_into::<CFString>())
        .map(|v| v.to_string())
}

fn string_is(value: Option<CFType>, expected: &str) -> bool {
    string_value(value).is_some_and(|v| v == expected)
}

fn element_process_is(element: &CFType, expected: &[u8]) -> bool {
    let mut pid = 0;
    let mut executable = [0u8; 4096];
    let got_pid = unsafe { AXUIElementGetPid(element.as_CFTypeRef(), &mut pid) } == 0;
    got_pid
        && unsafe { proc_pidpath(pid, executable.as_mut_ptr().cast(), executable.len() as u32) } > 0
        && CStr::from_bytes_until_nul(&executable)
            .ok()
            .map(CStr::to_bytes)
            == Some(expected)
}

fn finder_url(value: Option<CFType>) -> bool {
    value
        .and_then(|v| v.downcast_into::<CFURL>())
        .and_then(|url| url.to_path())
        .is_some_and(|p| p == std::path::Path::new(FINDER))
}

fn element_at(system: &CFType, mut point: CGPoint, deadline: Instant) -> Option<CFType> {
    let mut retried = false;
    for _ in 0..3 {
        if !time_left(system, deadline) {
            break;
        }
        let mut element = ptr::null();
        let error = unsafe {
            AXUIElementCopyElementAtPosition(
                system.as_CFTypeRef(),
                point.x as f32,
                point.y as f32,
                &mut element,
            )
        };
        let element = owned_value(error, element);
        if error == 0 {
            return element;
        }
        if error == -25204 && !retried {
            // kAXErrorCannotComplete: a cold Dock may miss once.
            retried = true;
            continue;
        }
        if error == -25212 {
            // kAXErrorNoValue at the Dock's outer edge.
            let displays: Vec<_> = CGDisplay::active_displays()
                .unwrap_or_default()
                .into_iter()
                .map(|id| CGDisplay::new(id).bounds())
                .collect();
            let adjusted = screen_point(point, &displays);
            if adjusted.x != point.x || adjusted.y != point.y {
                point = adjusted;
                continue;
            }
        }
        break;
    }
    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FinderButtonPattern {
    Exact(String),
    Template { prefix: String, suffix: String },
}

impl FinderButtonPattern {
    fn from_localized(raw: &str) -> Self {
        for placeholder in ["%@", "%1$@"] {
            if let Some((prefix, suffix)) = raw.split_once(placeholder) {
                return Self::Template {
                    prefix: prefix.to_string(),
                    suffix: suffix.to_string(),
                };
            }
        }
        Self::Exact(raw.to_string())
    }

    fn matches(&self, text: &str) -> bool {
        match self {
            Self::Exact(s) => text == s,
            Self::Template { prefix, suffix } => {
                text.len() > prefix.len() + suffix.len()
                    && text.starts_with(prefix)
                    && text.ends_with(suffix)
                    && text[prefix.len()..text.len() - suffix.len()]
                        .chars()
                        .any(char::is_numeric)
            }
        }
    }
}

fn load_dock_patterns_for_lproj(dock: &objc2_foundation::NSBundle, lang: &str, out: &mut Vec<FinderButtonPattern>) {
    use objc2_foundation::{NSBundle, NSString};
    let Some(lproj) = dock.pathForResource_ofType(Some(&NSString::from_str(lang)), Some(&NSString::from_str("lproj"))) else {
        return;
    };
    let Some(sub) = NSBundle::bundleWithPath(&lproj) else {
        return;
    };
    for key in ["SHOW_IN_FINDER", "%@ MORE_IN_FINDER", "%@ ONE_MORE_IN_FINDER"] {
        let val = sub
            .localizedStringForKey_value_table(&NSString::from_str(key), Some(&NSString::from_str("")), None)
            .to_string();
        if !val.is_empty() && val != key {
            let pat = FinderButtonPattern::from_localized(&val);
            if !out.contains(&pat) {
                out.push(pat);
            }
        }
    }
}

fn dock_finder_button_patterns() -> &'static [FinderButtonPattern] {
    static PATTERNS: OnceLock<Vec<FinderButtonPattern>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        objc2::rc::autoreleasepool(|_| {
            use objc2_foundation::{NSBundle, NSString};
            let mut out = Vec::new();
            if let Some(dock) = NSBundle::bundleWithPath(&NSString::from_str("/System/Library/CoreServices/Dock.app")) {
                let available = dock.localizations();
                let preferred = NSBundle::preferredLocalizationsFromArray_forPreferences(&available, None);
                for i in 0..preferred.count() {
                    let lang = preferred.objectAtIndex(i).to_string();
                    load_dock_patterns_for_lproj(&dock, &lang, &mut out);
                }
                load_dock_patterns_for_lproj(&dock, "en", &mut out);
            }
            if out.is_empty() {
                out.push(FinderButtonPattern::Exact("Open in Finder".into()));
                out.push(FinderButtonPattern::Template {
                    prefix: "".into(),
                    suffix: " More in Finder".into(),
                });
            }
            out
        })
    })
}

fn is_dock_open_in_finder_label(text: &str) -> bool {
    dock_finder_button_patterns().iter().any(|p| p.matches(text))
}

enum DockTarget {
    FinderApp,
    StackFolder { path: PathBuf, dock_item: CFType },
}

fn dock_click_target(system: &CFType, mut element: CFType, deadline: Instant) -> Option<DockTarget> {
    if !element_process_is(&element, DOCK) {
        return None;
    }
    let mut saw_open_in_finder = false;
    // Recheck the live Dock item, rather than caching a rectangle that magnification changes.
    for _ in 0..6 {
        if string_is(
            attribute(system, &element, "AXRole", deadline),
            "AXDockItem",
        ) {
            let subrole = string_value(attribute(system, &element, "AXSubrole", deadline));
            if subrole.as_deref() == Some("AXApplicationDockItem") {
                return (finder_url(attribute(system, &element, "AXURL", deadline))
                    && Instant::now() < deadline)
                    .then_some(DockTarget::FinderApp);
            }
            if subrole.as_deref() == Some("AXFolderDockItem") && saw_open_in_finder {
                let path = attribute(system, &element, "AXURL", deadline)
                    .and_then(|v| v.downcast_into::<CFURL>())
                    .and_then(|url| url.to_path())?;
                return (Instant::now() < deadline).then_some(DockTarget::StackFolder {
                    path,
                    dock_item: element,
                });
            }
            return None;
        }
        if !saw_open_in_finder {
            let title = string_value(attribute(system, &element, "AXTitle", deadline));
            let desc = string_value(attribute(system, &element, "AXDescription", deadline));
            saw_open_in_finder = title.as_deref().is_some_and(is_dock_open_in_finder_label)
                || desc.as_deref().is_some_and(is_dock_open_in_finder_label);
        }
        let parent = attribute(system, &element, "AXParent", deadline)?;
        if parent.type_of() != unsafe { AXUIElementGetTypeID() } {
            break;
        }
        element = parent;
    }
    None
}

fn screen_point(point: CGPoint, displays: &[CGRect]) -> CGPoint {
    let mut adjusted = point;
    for bounds in displays {
        let (x, y, w, h) = (
            bounds.origin.x,
            bounds.origin.y,
            bounds.size.width,
            bounds.size.height,
        );
        if w <= 0. || h <= 0. || point.x < x || point.x > x + w || point.y < y || point.y > y + h {
            continue;
        }
        // shortcut: Dock AX stops a few points short of the edge; use live item geometry if that gap grows.
        adjusted = CGPoint::new(
            if point.x >= x + w - 1. {
                x + w - 8.
            } else {
                point.x
            },
            if point.y >= y + h - 1. {
                y + h - 8.
            } else {
                point.y
            },
        );
        if point.x < x + w && point.y < y + h {
            return adjusted;
        }
    }
    adjusted
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_foundation::url::kCFURLPOSIXPathStyle;

    #[test]
    fn recovery_starts_fast_and_caps_background_polling() {
        assert_eq!(recovery_delay(0), Duration::from_millis(100));
        assert_eq!(recovery_delay(3), Duration::from_millis(800));
        assert_eq!(recovery_delay(u32::MAX), Duration::from_secs(2));
    }

    #[test]
    fn file_notifications_report_executable_deletion_and_whole_app_move() {
        for remove_file in [true, false] {
            let root = std::env::temp_dir().join(format!(
                "ifinder-finder-watch-{}-{remove_file}",
                std::process::id()
            ));
            std::fs::create_dir(&root).unwrap();
            let bundle = root.join("Brysk.app");
            let exe = bundle.join("Contents/MacOS/ifinder");
            std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
            std::fs::write(&exe, b"test executable").unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let watch = watch_application(&exe, move || {
                let _ = tx.send(());
            })
            .unwrap();
            if remove_file {
                std::fs::remove_file(exe).unwrap();
            } else {
                std::fs::rename(bundle, root.join("Removed.app")).unwrap();
            }
            let reported = rx.recv_timeout(Duration::from_secs(5));
            drop(watch);
            std::fs::remove_dir_all(root).unwrap();
            reported.expect("native file event must stop redirection");
        }
    }

    #[test]
    fn wake_queued_before_run_is_not_lost() {
        use core_foundation::runloop::{CFRunLoopTimer, kCFRunLoopDefaultMode};
        extern "C" fn unused_timer(_: core_foundation::runloop::CFRunLoopTimerRef, _: *mut c_void) {
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            let runloop = CFRunLoop::get_current();
            // An inert source keeps this test loop alive; production has the mouse event tap.
            let timer = CFRunLoopTimer::new(
                unsafe { core_foundation::date::CFAbsoluteTimeGetCurrent() } + 60.,
                0.,
                0,
                0,
                unused_timer,
                ptr::null_mut(),
            );
            unsafe {
                runloop.add_timer(&timer, kCFRunLoopDefaultMode);
            }
            tx.send(runloop.clone()).unwrap();
            go_rx.recv().unwrap();
            CFRunLoop::run_current();
            unsafe {
                runloop.remove_timer(&timer, kCFRunLoopDefaultMode);
            }
            let _ = done_tx.send(());
        });
        stop_runloop(&rx.recv().unwrap());
        go_tx.send(()).unwrap();
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("notification must wake the worker");
        thread.join().unwrap();
    }

    #[test]
    fn only_plain_clicks_are_candidates() {
        assert!(plain_click(true, true, 0));
        assert!(plain_click(true, true, 0x10000)); // Caps Lock is not a click modifier.
        assert!(!plain_click(false, true, 0));
        assert!(!plain_click(true, false, 0)); // An uninstalled/moved app cannot swallow clicks.
        for flag in [0x20000, 0x40000, 0x80000, 0x100000] {
            assert!(!plain_click(true, true, flag));
        }
    }

    #[test]
    fn matched_mouse_sequence_is_consumed_and_unrelated_clicks_pass() {
        let mut active = false;
        assert_eq!(mouse_action(&mut active, DOWN, true), Action::Open);
        assert_eq!(mouse_action(&mut active, DRAG, false), Action::Swallow);
        assert_eq!(mouse_action(&mut active, UP, false), Action::Swallow);
        assert_eq!(mouse_action(&mut active, UP, false), Action::Pass);
        assert_eq!(mouse_action(&mut active, DOWN, false), Action::Pass);
        assert_eq!(mouse_action(&mut active, DRAG, false), Action::Pass);
        assert_eq!(mouse_action(&mut active, 3, true), Action::Pass); // Right-click.
        assert_eq!(mouse_action(&mut active, DOWN, true), Action::Open);
        assert_eq!(mouse_action(&mut active, DOWN, false), Action::Pass); // Reset a stale down.
        assert!(!active);
    }

    #[test]
    fn finder_identity_requires_a_file_url_to_the_system_application() {
        assert!(!finder_url(None));
        assert!(!finder_url(Some(CFString::new(FINDER).as_CFType())));
        for (path, expected) in [
            (FINDER, true),
            ("/Applications/Finder.app", false),
            ("/System/Library/CoreServices/Finder.app.evil", false),
        ] {
            let url = CFURL::from_file_system_path(CFString::new(path), kCFURLPOSIXPathStyle, true);
            assert_eq!(finder_url(Some(url.as_CFType())), expected);
        }
    }

    #[test]
    fn stack_open_in_finder_patterns_match_localized_labels_and_reject_files() {
        let zh_exact = FinderButtonPattern::from_localized("在访达中打开");
        let zh_more = FinderButtonPattern::from_localized("“访达”中还有%@个");
        let en_exact = FinderButtonPattern::from_localized("Open in Finder");
        let en_more = FinderButtonPattern::from_localized("%@ More in Finder");
        let ja_more = FinderButtonPattern::from_localized("その他%@項目をFinderで開く");

        assert!(zh_exact.matches("在访达中打开"));
        assert!(!zh_exact.matches("在访达中打开.txt"));
        assert!(zh_more.matches("“访达”中还有1个"));
        assert!(zh_more.matches("“访达”中还有128个"));
        assert!(!zh_more.matches("“访达”中还有个"));
        assert!(!zh_more.matches("“访达”中还有abc个"));
        assert!(en_exact.matches("Open in Finder"));
        assert!(en_more.matches("5 More in Finder"));
        assert!(!en_more.matches("More in Finder"));
        assert!(ja_more.matches("その他12項目をFinderで開く"));

        // Ensure patterns load cleanly from the installed Dock bundle.
        let loaded = dock_finder_button_patterns();
        assert!(!loaded.is_empty());
        assert!(is_dock_open_in_finder_label("Open in Finder"));
        assert!(is_dock_open_in_finder_label("3 More in Finder"));
        assert!(!is_dock_open_in_finder_label("paper.png"));
    }

    #[test]
    fn edge_probe_handles_multiple_displays_and_does_not_pull_in_offscreen_points() {
        let displays = [
            CGRect::new(
                &CGPoint::new(0., 0.),
                &core_graphics::geometry::CGSize::new(1920., 1080.),
            ),
            CGRect::new(
                &CGPoint::new(204., 1080.),
                &core_graphics::geometry::CGSize::new(1512., 982.),
            ),
            CGRect::new(
                &CGPoint::new(-1280., 0.),
                &core_graphics::geometry::CGSize::new(1280., 1024.),
            ),
        ];
        for (point, expected) in [
            ((521., 2062.), (521., 2054.)),
            ((1919.999, 500.), (1912., 500.)),
            ((521., 1080.), (521., 1080.)),
            ((-500., 1024.), (-500., 1016.)),
            ((-1280., 500.), (-1280., 500.)),
            ((521., 2063.), (521., 2063.)),
        ] {
            let actual = screen_point(CGPoint::new(point.0, point.1), &displays);
            assert_eq!((actual.x, actual.y), expected);
        }
    }
}

fn launch_folder(executable: &std::path::Path, target: PathBuf) -> bool {
    let executable = executable.to_path_buf();
    std::thread::Builder::new().name("finder-launch".into()).spawn(move || {
        let result = std::process::Command::new(executable).arg(&target).status();
        if !result.is_ok_and(|s| s.success()) {
            let _ = std::process::Command::new("/usr/bin/open").arg("-a")
                .arg(FINDER).arg(&target).status();
        }
    }).is_ok()
}

// One outstanding filesystem lookup, including timed-out lookups on slow volumes.
static RESOLVING: AtomicBool = AtomicBool::new(false);
fn resolve_desktop_target(path: PathBuf) -> Option<Option<PathBuf>> {
    if RESOLVING.compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed).is_err() {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    if std::thread::Builder::new().name("finder-resolve".into()).spawn(move || {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) { RESOLVING.store(false, Ordering::Release); }
        }
        let _reset = Reset;
        let result = crate::shell::external_folder_target(&path.to_string_lossy());
        let _ = tx.send(result);
    }).is_err() {
        RESOLVING.store(false, Ordering::Release);
        return None;
    }
    rx.recv_timeout(Duration::from_millis(40)).ok()
}

fn ax_file_path(value: CFType) -> Option<PathBuf> {
    if let Some(url) = value.downcast::<CFURL>() {
        return url.to_path();
    }
    let text = value.downcast::<CFString>()?.to_string();
    let url = objc2_foundation::NSURL::URLWithString(
        &objc2_foundation::NSString::from_str(&text),
    )?;
    if !url.isFileURL() { return None; }
    url.path().map(|p| PathBuf::from(p.to_string()))
}

fn desktop_icon_path(path: &std::path::Path, desktop: &std::path::Path) -> bool {
    path.parent() == Some(desktop)
        || path.parent() == Some(std::path::Path::new("/Volumes"))
}

#[test]
fn desktop_and_volume_icons_are_candidates() {
    let desktop = std::path::Path::new("/Users/test/Desktop");
    for path in ["/Users/test/Desktop/folder", "/Users/test/Desktop/alias", "/Volumes/USB"] {
        assert!(desktop_icon_path(std::path::Path::new(path), desktop));
    }
    for path in ["/Users/test/Documents/folder", "/Volumes/USB/subfolder", "/Volumes"] {
        assert!(!desktop_icon_path(std::path::Path::new(path), desktop));
    }
}

/// Finder-owned desktop items and volume roots; document targets still pass through.
fn desktop_item_at(system: &CFType, mut element: CFType, deadline: Instant) -> Option<PathBuf> {
    if !element_process_is(
        &element,
        b"/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder",
    ) {
        return None;
    }
    let desktop = dirs::desktop_dir()?;
    for _ in 0..8 {
        if let Some(path) = attribute(system, &element, "AXURL", deadline)
            .and_then(ax_file_path) {
            // The first URL identifies the hit item. Never substitute a parent URL.
            return desktop_icon_path(&path, &desktop).then_some(path);
        }
        element = attribute(system, &element, "AXParent", deadline)?;
        if element.type_of() != unsafe { AXUIElementGetTypeID() } { return None; }
    }
    None
}
