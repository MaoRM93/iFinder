//! The system-wide quick-search shortcut, the macOS half of `rf-win::hotkey`.
//!
//! Carbon's `RegisterEventHotKey` is the supported way for an app to own a global key
//! combination; it needs no Accessibility permission (unlike an event tap) and delivers the
//! press to the application's Carbon event target, which the AppKit run loop processes.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Maximum number of keys allowed in a single global shortcut (modifiers + primary key).
pub const MAX_KEYS: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyError {
    /// Not a shortcut we can register (no modifier, unknown key, or malformed).
    Invalid,
    /// More than [`MAX_KEYS`] keys pressed simultaneously.
    TooManyKeys,
    /// Another app (or the system) has it.
    Taken,
}

// ---- Carbon -----------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

const K_EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const K_EVENT_HOTKEY_PRESSED: u32 = 5;
const K_EVENT_HOTKEY_RELEASED: u32 = 6;

#[repr(C)]
#[derive(Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

type EventHandlerProc = extern "C" fn(*mut std::ffi::c_void, *mut std::ffi::c_void, *mut std::ffi::c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetEventKind(event: *mut std::ffi::c_void) -> u32;
    fn GetApplicationEventTarget() -> *mut std::ffi::c_void;
    fn InstallEventHandler(
        target: *mut std::ffi::c_void,
        handler: EventHandlerProc,
        num_types: u32,
        event_types: *const std::ffi::c_void,
        user_data: *mut std::ffi::c_void,
        out_ref: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        key_code: u32,
        modifiers: u32,
        hotkey_id: EventHotKeyID,
        target: *mut std::ffi::c_void,
        options: u32,
        out_ref: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn UnregisterEventHotKey(hotkey: *mut std::ffi::c_void) -> i32;
}

const SIGNATURE: u32 = u32::from_be_bytes(*b"RFSH");
const OPTION_KEY: u32 = 0x0800;
const CONTROL_KEY: u32 = 0x1000;
const SHIFT_KEY: u32 = 0x0200;
const CMD_KEY: u32 = 0x0100;

static CALLBACK: Mutex<Option<Box<dyn Fn() + Send + 'static>>> = Mutex::new(None);
static HOTKEY: Mutex<Option<usize>> = Mutex::new(None);
static PRESSES: AtomicU32 = AtomicU32::new(0);
static DOWN: AtomicBool = AtomicBool::new(false);

fn first_press(down: &AtomicBool, pressed: bool) -> bool {
    let was_down = down.swap(pressed, Ordering::Relaxed);
    pressed && !was_down
}

extern "C" fn on_event(_handler: *mut std::ffi::c_void, event: *mut std::ffi::c_void, _user: *mut std::ffi::c_void) -> i32 {
    // Carbon can repeat pressed events while held. Toggle once, then wait for release.
    if !first_press(&DOWN, unsafe { GetEventKind(event) } == K_EVENT_HOTKEY_PRESSED) { return 0; }
    PRESSES.fetch_add(1, Ordering::Relaxed);
    if let Some(f) = CALLBACK.lock().unwrap().as_ref() {
        f();
    }
    0 // noErr
}

fn key_code(name: &str) -> Option<u32> {
    // Carbon virtual key codes (HIToolbox/Events.h).
    Some(match name {
        "space" => 49,
        "return" | "enter" => 36,
        "tab" => 48,
        "escape" | "esc" => 53,
        "backspace" => 51,
        "delete" => 117,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        "home" => 115,
        "end" => 119,
        "pageup" => 116,
        "pagedown" => 121,
        "`" => 50,
        "-" => 27,
        "=" => 24,
        "[" => 33,
        "]" => 30,
        "\\" => 42,
        ";" => 41,
        "'" => 39,
        "," => 43,
        "." => 47,
        "/" => 44,
        "a" => 0,
        "b" => 11,
        "c" => 8,
        "d" => 2,
        "e" => 14,
        "f" => 3,
        "g" => 5,
        "h" => 4,
        "i" => 34,
        "j" => 38,
        "k" => 40,
        "l" => 37,
        "m" => 46,
        "n" => 45,
        "o" => 31,
        "p" => 35,
        "q" => 12,
        "r" => 15,
        "s" => 1,
        "t" => 17,
        "u" => 32,
        "v" => 9,
        "w" => 13,
        "x" => 7,
        "y" => 16,
        "z" => 6,
        "0" => 29,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "5" => 23,
        "6" => 22,
        "7" => 26,
        "8" => 28,
        "9" => 25,
        _ => {
            if let Some(n) = name.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
                // F1..F20 Carbon virtual key codes
                const F: [u32; 20] = [
                    122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111,
                    105, 107, 113, 106, 64, 79, 80, 90,
                ];
                return (1..=20).contains(&n).then(|| F[(n - 1) as usize]);
            }
            return None;
        }
    })
}

/// Whether `name` (lowercase GPUI key name) can be bound as the primary key of a global hotkey.
pub fn is_supported_key(name: &str) -> bool {
    key_code(&name.to_ascii_lowercase()).is_some()
}

fn with_main<T: Send + 'static>(job: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    // Already on the main thread (the usual case at start-up): run it here. Dispatching to the
    // main queue and waiting would wait on ourselves until the timeout.
    if objc2_foundation::MainThreadMarker::new().is_some() {
        return Some(job());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    dispatch2::DispatchQueue::main().exec_async(move || {
        let _ = tx.send(job());
    });
    rx.recv_timeout(std::time::Duration::from_secs(5)).ok()
}

fn unregister() -> Option<usize> {
    DOWN.store(false, Ordering::Relaxed);
    let old = HOTKEY.lock().unwrap().take();
    if let Some(hk) = old {
        unsafe {
            let _ = UnregisterEventHotKey(hk as *mut _);
        }
    }
    old
}

/// Installs `f` as the handler of the registered shortcut.
pub fn set_handler(f: impl Fn() + Send + 'static) {
    *CALLBACK.lock().unwrap() = Some(Box::new(f));
}

fn parse(keys: &str) -> Result<(u32, u32), HotkeyError> {
    let lower = keys.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Err(HotkeyError::Invalid);
    }
    let mut mods = 0u32;
    let mut code = None;
    let mut token_count = 0usize;

    // Handle trailing "--" or "+-" where "-" is the primary key (e.g. "alt--").
    let (head, trailing_minus) = if let Some(prefix) = lower.strip_suffix("--").or_else(|| lower.strip_suffix("+-")) {
        (prefix, true)
    } else {
        (lower.as_str(), false)
    };

    for raw in head.split(['-', '+']) {
        let part = raw.trim();
        if part.is_empty() {
            return Err(HotkeyError::Invalid);
        }
        match part {
            "alt" | "option" | "opt" => {
                if mods & OPTION_KEY == 0 {
                    mods |= OPTION_KEY;
                    token_count += 1;
                }
            }
            "ctrl" | "control" => {
                if mods & CONTROL_KEY == 0 {
                    mods |= CONTROL_KEY;
                    token_count += 1;
                }
            }
            "shift" => {
                if mods & SHIFT_KEY == 0 {
                    mods |= SHIFT_KEY;
                    token_count += 1;
                }
            }
            "cmd" | "meta" | "super" | "win" => {
                if mods & CMD_KEY == 0 {
                    mods |= CMD_KEY;
                    token_count += 1;
                }
            }
            other => {
                if code.is_some() {
                    return Err(HotkeyError::Invalid);
                }
                code = Some(key_code(other).ok_or(HotkeyError::Invalid)?);
                token_count += 1;
            }
        }
    }
    if trailing_minus {
        if code.is_some() {
            return Err(HotkeyError::Invalid);
        }
        code = key_code("-");
        token_count += 1;
    }

    let code = code.ok_or(HotkeyError::Invalid)?;
    if mods == 0 {
        return Err(HotkeyError::Invalid);
    }
    if token_count > MAX_KEYS {
        return Err(HotkeyError::TooManyKeys);
    }
    Ok((code, mods))
}

/// Validates a global shortcut string without registering it.
pub fn validate(keys: &str) -> Result<(), HotkeyError> {
    parse(keys).map(|_| ())
}

/// Makes `keys` (GPUI syntax: "alt-space", "ctrl-shift-k") the global shortcut, or drops it.
pub fn set(keys: Option<&str>) -> Result<(), HotkeyError> {
    let Some(keys) = keys else {
        unregister();
        return Ok(());
    };
    let (code, mods) = parse(keys)?;
    unregister();
    let installed = with_main(move || unsafe {
        // one handler for the application's key events, installed once per process
        static HANDLER: Mutex<bool> = Mutex::new(false);
        let target = GetApplicationEventTarget();
        if !*HANDLER.lock().unwrap() {
            let specs = [K_EVENT_HOTKEY_PRESSED, K_EVENT_HOTKEY_RELEASED].map(|event_kind| EventTypeSpec { event_class: K_EVENT_CLASS_KEYBOARD, event_kind });
            let mut out = std::ptr::null_mut();
            if InstallEventHandler(target, on_event, specs.len() as u32, specs.as_ptr().cast(), std::ptr::null_mut(), &mut out) != 0 {
                return None;
            }
            *HANDLER.lock().unwrap() = true;
        }
        let mut hk = std::ptr::null_mut();
        let id = EventHotKeyID { signature: SIGNATURE, id: 1 };
        (RegisterEventHotKey(code, mods, id, target, 0, &mut hk) == 0).then_some(hk as usize)
    })
    .flatten();
    match installed {
        Some(hk) => {
            *HOTKEY.lock().unwrap() = Some(hk);
            Ok(())
        }
        None => Err(HotkeyError::Taken),
    }
}

/// How many times the shortcut fired (a cheap check for tests and the log).
pub fn presses() -> u32 {
    PRESSES.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_shortcut_only_toggles_once_until_released() {
        let down = AtomicBool::new(false);
        assert!(first_press(&down, true));
        for _ in 0..10 { assert!(!first_press(&down, true)); }
        assert!(!first_press(&down, false));
        assert!(!first_press(&down, false));
        assert!(first_press(&down, true));
    }

    #[test]
    fn recorded_shortcuts_preserve_mac_modifiers() {
        assert_eq!(parse("alt-space"), Ok((49, OPTION_KEY)));
        assert_eq!(parse("ctrl-shift-k"), Ok((40, CONTROL_KEY | SHIFT_KEY)));
        assert_eq!(parse("win-shift-k"), Ok((40, CMD_KEY | SHIFT_KEY)));
        assert_eq!(parse("cmd-shift-k"), parse("win-shift-k"));
        assert_eq!(parse("alt--"), Ok((27, OPTION_KEY)));
        assert_eq!(parse("cmd-f13"), Ok((105, CMD_KEY)));
        assert_eq!(parse("alt-left"), Ok((123, OPTION_KEY)));
        assert_eq!(parse("space"), Err(HotkeyError::Invalid));
        assert_eq!(parse("alt"), Err(HotkeyError::Invalid));
        assert_eq!(parse("alt-a-b"), Err(HotkeyError::Invalid));
        assert_eq!(parse("alt-unknown"), Err(HotkeyError::Invalid));
    }

    #[test]
    fn rejects_combinations_exceeding_three_keys() {
        // 2 keys and 3 keys are accepted
        assert_eq!(validate("alt-space"), Ok(()));
        assert_eq!(validate("cmd-shift-space"), Ok(()));
        assert_eq!(validate("ctrl-alt-f5"), Ok(()));
        // 4 keys (3 modifiers + 1 key) and 5 keys are rejected
        assert_eq!(parse("ctrl-alt-shift-space"), Err(HotkeyError::TooManyKeys));
        assert_eq!(parse("ctrl-alt-cmd-k"), Err(HotkeyError::TooManyKeys));
        assert_eq!(parse("ctrl-alt-shift-cmd-k"), Err(HotkeyError::TooManyKeys));
    }
}
