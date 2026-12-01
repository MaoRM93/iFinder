//! Directory listing, the macOS half of `rf-win::listing`.
//!
//! The list is built from `readdir` + `lstat`, with the same `rf_core::Entry` shape the UI
//! already understands. Hidden includes dot names and the macOS UF_HIDDEN flag; macOS has no
//! separate "protected operating system file" attribute a dotfile should carry, so `.git` and
//! `.config` show with "show hidden items" alone. A symbolic link is marked like a junction is
//! on Windows. Packages (`.app`, `.photoslibrary`) stay folders the user can enter, exactly as
//! they are on disk.

use std::path::Path;
use std::time::UNIX_EPOCH;

use rf_core::entry::attrs;
use rf_core::{Entry, EntryKind};

#[derive(Debug, thiserror::Error)]
pub enum ListError {
    #[error("Klasör bulunamadı")]
    NotFound,
    #[error("Erişim reddedildi")]
    AccessDenied,
    #[error("Geçersiz klasör adı")]
    InvalidName,
    #[error("Sürücü hazır değil")]
    NotReady,
    #[error("Ağ yolu bulunamadı")]
    NetworkPath,
    #[error("Listeleme hatası (kod {0})")]
    Os(u32),
    #[error("İptal edildi")]
    Cancelled,
}

fn errno(e: &std::io::Error) -> ListError {
    match e.raw_os_error() {
        Some(libc::ENOENT) => ListError::NotFound,
        Some(libc::EACCES) | Some(libc::EPERM) => ListError::AccessDenied,
        Some(libc::ENOTDIR) | Some(libc::ENAMETOOLONG) => ListError::InvalidName,
        Some(libc::ENOTCONN) | Some(libc::EHOSTDOWN) | Some(libc::EHOSTUNREACH) | Some(libc::ETIMEDOUT) => ListError::NetworkPath,
        Some(code) => ListError::Os(code as u32),
        None => ListError::Os(0),
    }
}

fn ms(t: Option<std::time::SystemTime>) -> i64 {
    t.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn entry_of(path: &Path, name: &str, md: &std::fs::Metadata) -> Entry {
    use std::os::unix::fs::MetadataExt;
    let is_dir = md.is_dir();
    let mut at = 0u32;
    if name.starts_with('.') || std::os::macos::fs::MetadataExt::st_flags(md) & libc::UF_HIDDEN != 0 {
        at |= attrs::HIDDEN;
    }
    if is_dir {
        at |= attrs::DIRECTORY;
    }
    if md.file_type().is_symlink() {
        at |= attrs::REPARSE_POINT;
    } else if !is_dir && crate::shell::is_alias_file(path) {
        at |= attrs::ALIAS;
    }
    // A cloud placeholder (iCloud "optimise storage") is not local: mark it like OneDrive's
    // online-only files so the list shows the cloud state.
    const SF_DATALESS: u32 = 0x4000_0000;
    if std::os::macos::fs::MetadataExt::st_flags(md) & SF_DATALESS != 0 {
        at |= attrs::OFFLINE | attrs::RECALL_ON_DATA_ACCESS;
    }
    let mut e = Entry::new(name, if is_dir { EntryKind::Dir } else { EntryKind::File }, md.size(), ms(md.modified().ok()), ms(md.created().ok()), at);
    if is_dir
        && !e.is_package()
        && name.rfind('.').is_some_and(|i| i > 0 && i + 1 < name.len())
        && crate::shell::is_package_dir(path)
    {
        e.attrs |= attrs::PACKAGE;
    }
    if name.chars().any(char::is_control) {
        // Keep the real filename for operations; make otherwise invisible characters visible.
        e.label = Some(name.chars().map(|c| if c.is_control() { '?' } else { c }).collect::<String>().into());
    }
    e.link = md.file_type().is_symlink();
    e
}

/// Finder's empty Utilities placeholder opens the system Utilities folder. Custom contents
/// in the user-writable folder are left alone. Runs on the listing thread.
pub fn directory_redirect(dir: &Path) -> Option<std::path::PathBuf> {
    if dir != Path::new("/Applications/Utilities") { return None; }
    let system = Path::new("/System/Applications/Utilities");
    utilities_placeholder(dir, system).then(|| system.to_path_buf())
}

fn utilities_placeholder(dir: &Path, system: &Path) -> bool {
    system.is_dir() && std::fs::read_dir(dir).is_ok_and(|items| items.into_iter().all(|item| {
        item.is_ok_and(|item| matches!(item.file_name().to_str(), Some(".localized" | ".DS_Store" | "Icon\r")))
    }))
}

/// Enumerates `dir` and streams entries to `on_batch` in chunks so the UI can show the first
/// items immediately. `cancelled` is polled between batches.
pub fn list_dir(
    dir: &Path,
    batch_size: usize,
    cancelled: &dyn Fn() -> bool,
    on_batch: &mut dyn FnMut(Vec<Entry>),
) -> Result<usize, ListError> {
    let rd = std::fs::read_dir(dir).map_err(|e| errno(&e))?;
    let mut batch = Vec::with_capacity(batch_size.max(1));
    let mut count = 0usize;
    for item in rd {
        if cancelled() {
            return Err(ListError::Cancelled);
        }
        let Ok(item) = item else { continue };
        let raw_name = item.file_name();
        let name = raw_name.to_string_lossy();
        // `DirEntry::metadata` follows a link; `symlink_metadata` keeps it a link.
        let p = item.path();
        let md = match std::fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(_) => continue,
        };
        batch.push(entry_of(&p, &name, &md));
        count += 1;
        if batch.len() >= batch_size.max(1) {
            on_batch(std::mem::take(&mut batch));
            if cancelled() {
                return Err(ListError::Cancelled);
            }
        }
    }
    if !batch.is_empty() {
        on_batch(batch);
    }
    Ok(count)
}

/// One name inside `dir`, for a watcher's incremental update.
pub fn stat_entry(dir: &Path, name: &str) -> Result<Option<Entry>, ListError> {
    let p = dir.join(name);
    match std::fs::symlink_metadata(&p) {
        Ok(md) => {
            let actual = disk_name(&p).unwrap_or_else(|_| name.to_string());
            Ok(Some(entry_of(&p, &actual, &md)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(errno(&e)),
    }
}

/// A case-insensitive lookup can find a renamed file through its old spelling. FSEvents
/// reports both names; return the spelling on disk so the patch adds the item only once.
fn disk_name(path: &Path) -> std::io::Result<String> {
    use std::os::unix::ffi::OsStrExt;
    #[repr(C)]
    struct Name {
        length: u32,
        reference: libc::attrreference_t,
        bytes: [u8; 1024],
    }
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    let mut attrs: libc::attrlist = unsafe { std::mem::zeroed() };
    attrs.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
    attrs.commonattr = libc::ATTR_CMN_NAME;
    let mut name: Name = unsafe { std::mem::zeroed() };
    if unsafe { libc::getattrlist(path.as_ptr(), (&mut attrs as *mut libc::attrlist).cast(), (&mut name as *mut Name).cast(), std::mem::size_of::<Name>(), libc::FSOPT_NOFOLLOW as _) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let start = 4i64 + i64::from(name.reference.attr_dataoffset);
    let length = name.reference.attr_length as usize;
    let bytes = unsafe { std::slice::from_raw_parts((&name as *const Name).cast::<u8>(), std::mem::size_of::<Name>()) };
    let value = usize::try_from(start).ok().and_then(|i| bytes.get(i..i.checked_add(length)?)).and_then(|s| s.strip_suffix(&[0]));
    value.map(|s| String::from_utf8_lossy(s).into_owned()).ok_or_else(|| std::io::Error::other("Geçersiz dosya adı"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_icon_keeps_its_real_name_and_shows_its_hidden_control_character() {
        use std::os::unix::ffi::OsStrExt;
        let dir = std::env::temp_dir().join(format!("brysk-icon-name-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("Icon\r");
        std::fs::write(&path, b"icon").unwrap();
        let cpath = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::chflags(cpath.as_ptr(), libc::UF_HIDDEN) }, 0);
        let mut entries = Vec::new();
        list_dir(&dir, 16, &|| false, &mut |b| entries.extend(b)).unwrap();
        let entry = &entries[0];
        assert_eq!(entry.name.as_ref(), "Icon\r");
        assert_eq!(entry.shown(), "Icon?");
        assert!(entry.is_hidden());
        assert!(dir.join(&*entry.name).is_file());
        let patched = stat_entry(&dir, "Icon\r").unwrap().unwrap();
        assert_eq!(patched.shown(), "Icon?");
        assert!(patched.is_hidden());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn utilities_redirects_only_an_empty_placeholder_not_custom_user_contents() {
        let root = std::env::temp_dir().join(format!("brysk-utilities-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let user = root.join("user");
        let system = root.join("system");
        std::fs::create_dir(&user).unwrap();
        std::fs::create_dir(&system).unwrap();
        std::fs::write(user.join(".localized"), b"").unwrap();
        assert!(utilities_placeholder(&user, &system));
        std::fs::write(user.join("Custom Utility.app"), b"custom").unwrap();
        assert!(!utilities_placeholder(&user, &system));
        std::fs::remove_dir_all(root).unwrap();
        assert_eq!(directory_redirect(Path::new("/tmp/Applications/Utilities")), None);
    }

    #[test]
    fn watcher_stats_use_the_disk_spelling_and_keep_symlink_identity() {
        let dir = std::env::temp_dir().join(format!("brysk-stat-name-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("report.txt"), b"x").unwrap();
        crate::fileops::rename(&dir.join("report.txt"), "Report.txt").unwrap();
        // On case-sensitive volumes the old name is gone; on APFS it resolves to the new one.
        if let Some(entry) = stat_entry(&dir, "report.txt").unwrap() { assert_eq!(&*entry.name, "Report.txt"); }
        assert_eq!(&*stat_entry(&dir, "Report.txt").unwrap().unwrap().name, "Report.txt");
        std::os::unix::fs::symlink("Report.txt", dir.join("Link")).unwrap();
        let link = stat_entry(&dir, "Link").unwrap().unwrap();
        assert_eq!(&*link.name, "Link");
        assert!(link.link);
        assert!(!link.is_cloud_placeholder());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_user_dot_folder_is_hidden_not_a_system_file() {
        let d = std::env::temp_dir().join(format!("rf-mac-dot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join(".git")).unwrap();
        std::fs::write(d.join("visible.txt"), b"x").unwrap();
        let mut out = Vec::new();
        list_dir(&d, 16, &|| false, &mut |b| out.extend(b)).unwrap();
        let git = out.iter().find(|e| e.name.as_ref() == ".git").expect(".git is listed");
        assert!(git.is_hidden(), "a dot folder is hidden");
        assert!(!git.is_system(), "but it is not a protected system file");
        let plain = out.iter().find(|e| e.name.as_ref() == "visible.txt").unwrap();
        assert!(!plain.is_hidden());
        let _ = std::fs::remove_dir_all(&d);
    }
}
