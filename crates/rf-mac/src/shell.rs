//! Opening files and folders with the system's default application (or a named program), the
//! macOS half of `rf-win::shell`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// Returns true if `path` has the Finder alias bit (`kIsAlias`, 0x8000) in `com.apple.FinderInfo`.
pub fn is_alias_file(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(cpath) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    let mut info = [0u8; 32];
    let n = unsafe {
        libc::getxattr(
            cpath.as_ptr(),
            c"com.apple.FinderInfo".as_ptr(),
            info.as_mut_ptr().cast(),
            info.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    if n >= 10 {
        let flags = u16::from_be_bytes([info[8], info[9]]);
        return flags & 0x8000 != 0;
    }
    false
}

/// Resolves a macOS Finder alias file to its target path, if it is an alias and resolves.
pub fn resolve_alias(path: &Path) -> Option<PathBuf> {
    if !is_alias_file(path) {
        return None;
    }
    objc2::rc::autoreleasepool(|_| {
        use objc2::rc::Retained;
        use objc2::{class, msg_send};
        use objc2_foundation::{NSError, NSString, NSURL};
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let mut err: *mut NSError = std::ptr::null_mut();
        let resolved: Option<Retained<NSURL>> = unsafe {
            msg_send![class!(NSURL), URLByResolvingAliasFileAtURL: &*url, options: 0usize, error: &mut err]
        };
        let target = resolved.and_then(|u| u.path()).map(|s| PathBuf::from(s.to_string()))?;
        (target != path).then_some(target)
    })
}

/// Creates a macOS Finder alias (替身) file at `link_path` pointing to `target`.
pub fn create_alias(link_path: &Path, target: &Path) -> Result<()> {
    objc2::rc::autoreleasepool(|_| {
        use objc2::rc::Retained;
        use objc2::{class, msg_send};
        use objc2_foundation::{NSData, NSError, NSString, NSURL};
        const NSURL_BOOKMARK_CREATION_SUITABLE_FOR_BOOKMARK_FILE: usize = 1 << 10;
        let target_url = NSURL::fileURLWithPath(&NSString::from_str(&target.to_string_lossy()));
        let link_url = NSURL::fileURLWithPath(&NSString::from_str(&link_path.to_string_lossy()));
        let mut err: *mut NSError = std::ptr::null_mut();
        let bookmark: Option<Retained<NSData>> = unsafe {
            msg_send![
                &*target_url,
                bookmarkDataWithOptions: NSURL_BOOKMARK_CREATION_SUITABLE_FOR_BOOKMARK_FILE,
                includingResourceValuesForKeys: std::ptr::null::<objc2::runtime::AnyObject>(),
                relativeToURL: std::ptr::null::<NSURL>(),
                error: &mut err
            ]
        };
        let bookmark = bookmark.ok_or_else(|| {
            let msg = unsafe { err.as_ref() }.map(|e| e.localizedDescription().to_string()).unwrap_or_else(|| "bookmark creation failed".into());
            anyhow::anyhow!(msg)
        })?;
        let mut write_err: *mut NSError = std::ptr::null_mut();
        let ok: bool = unsafe {
            msg_send![
                class!(NSURL),
                writeBookmarkData: &*bookmark,
                toURL: &*link_url,
                options: 0usize,
                error: &mut write_err
            ]
        };
        if !ok {
            let msg = unsafe { write_err.as_ref() }.map(|e| e.localizedDescription().to_string()).unwrap_or_else(|| "writeBookmarkData failed".into());
            anyhow::bail!(msg);
        }
        Ok(())
    })
}

/// Returns true if macOS treats the directory at `path` as a package/bundle (`NSURLIsPackageKey`).
pub fn is_package_dir(path: &Path) -> bool {
    objc2::rc::autoreleasepool(|_| {
        use objc2::rc::Retained;
        use objc2::{AnyThread, msg_send};
        use objc2_foundation::{NSError, NSNumber, NSString, NSURL, NSURLIsPackageKey};
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let mut val: *mut objc2::runtime::AnyObject = std::ptr::null_mut();
        let mut err: *mut NSError = std::ptr::null_mut();
        let ok: bool = unsafe {
            msg_send![&*url, getResourceValue: &mut val, forKey: NSURLIsPackageKey, error: &mut err]
        };
        if !ok || val.is_null() {
            return false;
        }
        let num: Option<Retained<NSNumber>> = unsafe { Retained::retain(val.cast()) };
        let _ = <NSNumber as AnyThread>::alloc;
        num.is_some_and(|n| n.boolValue())
    })
}

/// Opens `path` with its default application (or in the Finder for folders).
pub fn open(path: &Path) -> Result<()> {
    use objc2_app_kit::{NSRunningApplication, NSWorkspace};
    use objc2_foundation::NSError;
    let url = open_url(path)?;
    let config = open_configuration();
    let done = block2::RcBlock::new(|_: *mut NSRunningApplication, error: *mut NSError| {
        if let Some(error) = unsafe { error.as_ref() } { log::warn!("open: {error}"); }
    });
    // NSWorkspace can present macOS' missing-application/error UI; the `open` CLI cannot.
    NSWorkspace::sharedWorkspace().openURL_configuration_completionHandler(&url, &config, Some(&done));
    Ok(())
}

fn open_configuration() -> objc2::rc::Retained<objc2_app_kit::NSWorkspaceOpenConfiguration> {
    let config = objc2_app_kit::NSWorkspaceOpenConfiguration::configuration();
    config.setPromptsUserIfNeeded(true);
    config
}

fn open_url(path: &Path) -> Result<objc2::rc::Retained<objc2_foundation::NSURL>> {
    use objc2_foundation::{NSString, NSURL};
    let text = path.to_string_lossy();
    let scheme = text.split_once(':').map(|(s, _)| s).filter(|s| {
        s.starts_with(|c: char| c.is_ascii_alphabetic()) && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c))
    });
    if !path.is_absolute() && scheme.is_some() && !path.exists() {
        NSURL::URLWithString(&NSString::from_str(&text)).context("Geçersiz URL")
    } else {
        Ok(NSURL::fileURLWithPath(&NSString::from_str(&text)))
    }
}

#[cfg(test)]
mod open_tests {
    use super::*;

    #[test]
    fn system_open_enables_native_prompts_and_preserves_files_and_url_schemes() {
        assert!(open_configuration().promptsUserIfNeeded());
        for path in ["/tmp/test.nsp", "/tmp/a file #1.txt", "relative.nsp"] {
            let url = open_url(Path::new(path)).unwrap();
            assert!(url.isFileURL());
            assert!(url.path().unwrap().to_string().ends_with(path));
        }
        for link in ["https://ko-fi.com/J3J3WWZKO", "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"] {
            let url = open_url(Path::new(link)).unwrap();
            assert!(!url.isFileURL());
            assert_eq!(url.absoluteString().unwrap().to_string(), link);
        }
    }
}

/// "Open with…": choose an application (`/Applications`) and open the file with it.
pub fn open_with(path: &Path) -> Result<()> {
    let Some(app) = crate::dialogs::pick_application("Birlikte aç") else { return Ok(()) };
    let status = std::process::Command::new("/usr/bin/open").arg("-a").arg(&app).arg(path).status().context("open başlatılamadı")?;
    anyhow::ensure!(status.success(), "open {status}");
    Ok(())
}

/// Opens `path` with the application at `app` (a `.app` bundle).
pub fn open_with_app(path: &Path, app: &Path) -> Result<()> {
    let status = std::process::Command::new("/usr/bin/open").arg("-a").arg(app).arg(path).status().context("open başlatılamadı")?;
    anyhow::ensure!(status.success(), "open {status}");
    Ok(())
}

/// Returns the `.app` bundle path of the current system default application for `path`,
/// queried live from `NSWorkspace` so changes to default associations take effect immediately.
pub fn default_application_for_document(path: &Path) -> Option<PathBuf> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSString, NSURL};

    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let app_url = NSWorkspace::sharedWorkspace().URLForApplicationToOpenURL(&url)?;
        let app_path = app_url.path()?.to_string();
        if app_path.is_empty() { None } else { Some(PathBuf::from(app_path)) }
    })
}

/// Runs `program` with `args`, in `cwd` when given, detached from this process.
pub fn run_program(program: &Path, args: &str, cwd: Option<&Path>) -> Result<()> {
    let mut cmd = std::process::Command::new(program);
    if !args.is_empty() {
        cmd.args(args.split_whitespace());
    }
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let mut child = cmd.spawn().with_context(|| format!("{} başlatılamadı", program.display()))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Windows-only: stops the OS from putting up a "this program stopped working" dialog.
pub fn suppress_critical_error_dialogs() {}

/// Shows `path` in the Finder with the item selected (`reveal in Finder`).
pub fn reveal(path: &Path) -> Result<()> {
    let status = std::process::Command::new("/usr/bin/open").arg("-R").arg(path).status().context("open başlatılamadı")?;
    anyhow::ensure!(status.success(), "open {status}");
    Ok(())
}

/// Opens macOS Finder's native Get Info window ("显示简介") for each path in `paths`.
pub fn show_info(paths: &[PathBuf]) -> Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let script = r#"
on run argv
    repeat with pathArgument in argv
        set targetItem to (POSIX file (contents of pathArgument)) as alias
        tell application id "com.apple.finder"
            set infoWindow to information window of targetItem
            open infoWindow
            set index of infoWindow to 1
        end tell
    end repeat
    tell application id "com.apple.finder" to activate
end run
"#;
    let mut cmd = std::process::Command::new("/usr/bin/osascript");
    cmd.arg("-e").arg(script);
    for p in paths {
        cmd.arg(p);
    }
    let output = cmd.output().context("Finder Get Info failed")?;
    anyhow::ensure!(
        output.status.success(),
        "Finder Get Info failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

/// macOS has no COM apartments; the callers only use this to mark shell work.
pub fn ensure_com() {}

/// `shell:` names and `::`-CLSIDs are Windows; a path that exists is returned as it is.
pub fn resolve_shell_path(s: &str) -> Option<std::path::PathBuf> {
    let p = std::path::PathBuf::from(s.trim());
    p.exists().then_some(p)
}

/// Opening a terminal as administrator: `sudo` lives in the terminal on macOS.
pub fn open_terminal_admin(dir: &Path) -> Result<()> {
    open_terminal(dir)
}

/// Opens Terminal.app in `dir`.
///
/// Through LaunchServices, not AppleScript: `open -a Terminal <folder>` asks Terminal itself
/// to open a window at that folder and activates the app, so the window comes to the front of
/// Brysk. `tell application "Terminal" to do script` made a window but often left Terminal
/// behind the active app.
pub fn open_terminal(dir: &Path) -> Result<()> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg("-a")
        .arg("Terminal")
        .arg(dir)
        .status()
        .context("Terminal açılamadı")?;
    anyhow::ensure!(status.success(), "Terminal açılamadı");
    Ok(())
}

 
/// Applications registered for all selected documents, queried on the menu worker.
pub fn applications_for_documents(paths: &[PathBuf]) -> Vec<PathBuf> {
    objc2::rc::autoreleasepool(|_| {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::{NSString, NSURL};
        let workspace = NSWorkspace::sharedWorkspace();
        let mut common: Option<Vec<PathBuf>> = None;
        for path in paths {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            let urls = workspace.URLsForApplicationsToOpenURL(&url);
            let apps: Vec<PathBuf> = urls.iter().filter_map(|url| url.path())
                .map(|p| PathBuf::from(p.to_string())).filter(|p| p.is_dir()).collect();
            match &mut common {
                None => common = Some(apps),
                Some(common) => common.retain(|p| apps.contains(p)),
            }
        }
        let mut apps = common.unwrap_or_default();
        apps.sort();
        apps.dedup();
        apps
    })
}

/// Resolve external file URLs, Finder aliases and symlinks before opening a folder.
pub fn external_path_target(input: &str) -> Option<(PathBuf, bool)> {
    objc2::rc::autoreleasepool(|_| {
        use objc2_foundation::{NSString, NSURL};
        let path = if input.starts_with("file:") {
            let url = NSURL::URLWithString(&NSString::from_str(input))?;
            PathBuf::from(url.path()?.to_string())
        } else { PathBuf::from(input) };
        let path = resolve_alias(&path).unwrap_or(path);
        let path = std::fs::canonicalize(&path).unwrap_or(path);
        if path.is_dir() {
            Some((path, true))
        } else if path.exists() {
            Some((path, false))
        } else {
            None
        }
    })
}

pub fn external_folder_target(input: &str) -> Option<PathBuf> {
    external_path_target(input).and_then(|(p, is_dir)| is_dir.then_some(p))
}
