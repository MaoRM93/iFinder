//! Mounted volumes, the macOS counterpart of `rf_mac::drives`.
//!
//! Volumes can be mounted anywhere, including Mountain Duck's application support folder.
//! The macOS interface uses volume names and mount paths; letters only serve the shared API.

use std::ffi::CStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    RamDisk,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct Drive {
    /// The mount point: `/`, `/Volumes/Data`, …
    pub root: PathBuf,
    /// A compatibility letter, repeated after Z; never used for macOS navigation.
    pub letter: char,
    pub label: String,
    pub kind: DriveKind,
    pub total: u64,
    pub free: u64,
    pub fs: String,
}

impl Drive {
    pub fn display_name(&self) -> String {
        if !self.label.is_empty() {
            return self.label.clone();
        }
        if self.root == Path::new("/") {
            return "Macintosh HD".into();
        }
        self.root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Disk".into())
    }

    pub fn is_portable(&self) -> bool {
        self.root != Path::new("/")
            && matches!(self.kind, DriveKind::Removable | DriveKind::Optical | DriveKind::Network)
    }

    pub fn used_fraction(&self) -> f32 {
        if self.total == 0 { 0.0 } else { 1.0 - self.free as f32 / self.total as f32 }
    }
}

// ---------------------------------------------------------------- drive masks

/// The Windows settings keep hidden drives as a bit mask of letters. macOS has no letters and
/// no such setting: the mask is always empty, so nothing is hidden and nothing is written.
pub fn letter_bit(letter: char) -> Option<u32> {
    let l = letter.to_ascii_uppercase();
    l.is_ascii_uppercase().then(|| 1u32 << (l as u8 - b'A'))
}

pub fn mask_of_letters<S: AsRef<str>>(letters: &[S]) -> u32 {
    letters.iter().filter_map(|s| s.as_ref().trim().chars().next().and_then(letter_bit)).fold(0, |m, b| m | b)
}

pub fn letters_of_mask(mask: u32) -> Vec<char> {
    (0..26u8).filter(|i| mask & (1 << i) != 0).map(|i| (b'A' + i) as char).collect()
}

pub fn set_hidden(_mask: u32) {}
pub fn hidden() -> u32 {
    0
}
pub fn policy_hidden() -> u32 {
    0
}
pub fn drive_mask() -> u32 {
    mount_mask(&drives_from_mounts(&mount_snapshot()))
}

fn mount_mask(drives: &[Drive]) -> u32 {
    let mut h = 0x811C_9DC5u32;
    for drive in drives {
        for part in [drive.root.as_os_str().as_bytes(), drive.fs.as_bytes()] {
            for &b in part {
                h = (h ^ u32::from(b)).wrapping_mul(0x0100_0193);
            }
            h = h.wrapping_mul(0x0100_0193);
        }
        h = (h ^ drive.kind as u32).wrapping_mul(0x0100_0193);
    }
    h
}

// ---------------------------------------------------------------- enumeration

/// Cached kernel data only: disconnected network volumes must not stall discovery.
fn mount_snapshot() -> Vec<libc::statfs> {
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    if count < 0 {
        return Vec::new();
    }
    let mut mounts = vec![unsafe { std::mem::zeroed::<libc::statfs>() }; count as usize + 1];
    loop {
        let Ok(bytes) = libc::c_int::try_from(std::mem::size_of_val(mounts.as_slice())) else { return Vec::new() };
        let count = unsafe { libc::getfsstat(mounts.as_mut_ptr(), bytes, libc::MNT_NOWAIT) };
        if count < 0 {
            return Vec::new();
        }
        if (count as usize) < mounts.len() {
            mounts.truncate(count as usize);
            return mounts;
        }
        // A volume may have connected between the count and the snapshot.
        mounts.resize(mounts.len() * 2, unsafe { std::mem::zeroed() });
    }
}

fn kind_of(fs: &str, flags: u32) -> DriveKind {
    const MNT_LOCAL: u32 = 0x0000_1000;
    match fs {
        "smbfs" | "nfs" | "afpfs" | "webdav" | "ftp" => DriveKind::Network,
        "cd9660" | "udf" => DriveKind::Optical,
        "devfs" => DriveKind::RamDisk,
        _ if flags & MNT_LOCAL == 0 => DriveKind::Network,
        "apfs" | "hfs" | "exfat" | "msdos" | "ntfs" => DriveKind::Fixed,
        _ => DriveKind::Unknown,
    }
}

/// Filesystem type alone cannot distinguish an internal APFS volume from a USB SSD or DMG.
fn mounted_kind(root: &Path, kind: DriveKind) -> DriveKind {
    use objc2_foundation::{
        NSNumber, NSURL, NSURLResourceKey, NSURLVolumeIsEjectableKey, NSURLVolumeIsInternalKey,
        NSURLVolumeIsRemovableKey,
    };

    if root == Path::new("/") || matches!(kind, DriveKind::Network | DriveKind::Optical | DriveKind::RamDisk) {
        return kind;
    }
    let Ok(path) = std::ffi::CString::new(root.as_os_str().as_bytes()) else { return kind };
    objc2::rc::autoreleasepool(|_| {
        // The URL receives the original filesystem bytes, including non-UTF-8 mount names.
        let url = unsafe {
            NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(std::ptr::NonNull::from(&path.to_bytes_with_nul()[0]).cast(), true, None)
        };
        let flag = |key: &NSURLResourceKey| {
            let mut value = None;
            unsafe { url.getResourceValue_forKey_error(&mut value, key) }.ok()?;
            value?.downcast::<NSNumber>().ok().map(|value| value.boolValue())
        };
        // An external fixed-media SSD need not report the removable-media flag.
        let external = unsafe {
            flag(NSURLVolumeIsEjectableKey) == Some(true)
                || flag(NSURLVolumeIsRemovableKey) == Some(true)
                || flag(NSURLVolumeIsInternalKey) == Some(false)
        };
        if external { DriveKind::Removable } else { kind }
    })
}

fn labels() -> &'static std::collections::HashMap<PathBuf, String> {
    use std::sync::OnceLock;
    static LABELS: OnceLock<std::collections::HashMap<PathBuf, String>> = OnceLock::new();
    LABELS.get_or_init(|| {
        // `diskutil` names the volume the way the Finder shows it (e.g. "Macintosh HD - Data");
        // it is a local, fast call, and only for the names.
        let mut out = std::collections::HashMap::new();
        if let Ok(o) = std::process::Command::new("/usr/sbin/diskutil").args(["info", "-plist", "/"]).output() {
            if let Ok(text) = String::from_utf8(o.stdout) {
                // Keep it dependency-free: the plist has one <key>VolumeName</key><string>…</string>.
                if let Some(i) = text.find("<key>VolumeName</key>") {
                    let rest = &text[i..];
                    if let (Some(a), Some(b)) = (rest.find("<string>"), rest.find("</string>")) {
                        if b > a {
                            out.insert(PathBuf::from("/"), rest[a + 8..b].to_string());
                        }
                    }
                }
            }
        }
        out
    })
}

fn drives_from_mounts(mounts: &[libc::statfs]) -> Vec<Drive> {
    let mut out = Vec::new();
    for st in mounts {
        let root = PathBuf::from(std::ffi::OsStr::from_bytes(unsafe { CStr::from_ptr(st.f_mntonname.as_ptr()) }.to_bytes()));
        let fs = unsafe { CStr::from_ptr(st.f_fstypename.as_ptr()) }.to_string_lossy().into_owned();
        if root != Path::new("/") && (st.f_flags & libc::MNT_DONTBROWSE as u32 != 0 || matches!(fs.as_str(), "devfs" | "autofs")) {
            continue;
        }
        let name = root.file_name().map(|n| n.to_string_lossy()).unwrap_or("Macintosh HD".into());
        let label = name.strip_suffix(".localized").unwrap_or(&name).to_string();
        out.push(Drive {
            root,
            letter: 'A',
            label,
            kind: kind_of(&fs, st.f_flags),
            total: st.f_blocks.saturating_mul(u64::from(st.f_bsize)),
            free: st.f_bavail.saturating_mul(u64::from(st.f_bsize)),
            fs,
        });
    }
    out.sort_by_cached_key(|d| (d.root != Path::new("/"), d.kind == DriveKind::Network, d.label.to_lowercase(), d.root.clone()));
    for (i, drive) in out.iter_mut().enumerate() {
        drive.letter = (b'A' + i.min(25) as u8) as char;
    }
    out
}

/// The startup volume, then physical volumes, then network mounts, each group sorted by name.
pub fn list_drives() -> Vec<Drive> {
    let mut out = drives_from_mounts(&mount_snapshot());
    for drive in &mut out {
        drive.kind = mounted_kind(&drive.root, drive.kind);
    }
    if let Some(name) = labels().get(Path::new("/")) {
        if let Some(root) = out.iter_mut().find(|d| d.root == Path::new("/")) {
            root.label = name.clone();
        }
    }
    out
}

fn volume_of(root: &Path, letter: char, fallback_label: Option<String>) -> Option<Drive> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(root.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let mount = PathBuf::from(unsafe { CStr::from_ptr(st.f_mntonname.as_ptr()) }.to_string_lossy().into_owned());
    // /Volumes/Macintosh HD may be a link to /; ordinary directories are not mounts either.
    if mount != root { return None; }
    let fs = unsafe { CStr::from_ptr(st.f_fstypename.as_ptr()) }.to_string_lossy().into_owned();
    let mut total = 0u64;
    let mut free = 0u64;
    let mut vfs: libc::statvfs = unsafe { std::mem::zeroed() };
    let c2 = std::ffi::CString::new(root.as_os_str().as_bytes()).ok()?;
    if unsafe { libc::statvfs(c2.as_ptr(), &mut vfs) } == 0 {
        total = vfs.f_blocks as u64 * vfs.f_frsize as u64;
        free = vfs.f_bavail as u64 * vfs.f_frsize as u64;
    }
    let label = fallback_label.or_else(|| Some(unsafe { CStr::from_ptr(st.f_mntonname.as_ptr()) }.to_string_lossy().into_owned()))
        .unwrap_or_default();
    Some(Drive { root: root.to_path_buf(), letter, label, kind: mounted_kind(root, kind_of(&fs, st.f_flags)), total, free, fs })
}

pub fn visible_drives() -> Vec<Drive> {
    list_drives()
}

/// Owns the workspace observers for a window's volume list.
pub struct VolumeObserver {
    center: objc2::rc::Retained<objc2_foundation::NSNotificationCenter>,
    tokens: Vec<objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>>,
}

impl VolumeObserver {
    pub fn new(on_change: impl Fn() + Send + Sync + 'static) -> Self {
        use objc2_app_kit::{
            NSWorkspace, NSWorkspaceDidMountNotification, NSWorkspaceDidRenameVolumeNotification,
            NSWorkspaceDidUnmountNotification,
        };
        let center = NSWorkspace::sharedWorkspace().notificationCenter();
        let callback = block2::RcBlock::new(move |_: std::ptr::NonNull<objc2_foundation::NSNotification>| on_change());
        let tokens = unsafe {
            [
                NSWorkspaceDidMountNotification,
                NSWorkspaceDidUnmountNotification,
                NSWorkspaceDidRenameVolumeNotification,
            ]
            .into_iter()
            .map(|name| center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &callback))
            .collect()
        };
        Self { center, tokens }
    }
}

impl Drop for VolumeObserver {
    fn drop(&mut self) {
        for token in &self.tokens {
            unsafe { self.center.removeObserver((&**token).as_ref()) };
        }
    }
}

/// Unmount/eject the volume containing `path`. Never offer the startup volume.
pub fn eject(path: &Path) -> anyhow::Result<()> {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    eject_cancellable(path, &cancel)
}

/// Unmount/eject the volume containing `path`, sweeping macOS junk files (`.DS_Store` and
/// magic-verified AppleDouble `._*`) beforehand when the disk cleanup preference is enabled
/// and the volume is neither internal nor a Time Machine backup disk.
pub fn eject_cancellable(path: &Path, cancel: &std::sync::atomic::AtomicBool) -> anyhow::Result<()> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::NSURL;
    use std::sync::atomic::Ordering;
    let drive = mount_of(path).ok_or_else(|| anyhow::anyhow!("Volume is no longer mounted"))?;
    anyhow::ensure!(drive.is_portable(), "This volume cannot be ejected");
    if cancel.load(Ordering::Relaxed) {
        return Ok(());
    }
    if clean_disk_junk_enabled() && volume_clean_policy(&drive.root).cleans_junk_files() {
        let _ = clean_macos_junk_tree(&drive.root, cancel);
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
    }
    let status = std::process::Command::new("/usr/sbin/diskutil")
        .arg("eject")
        .arg(&drive.root)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output();
    if let Ok(out) = status {
        if out.status.success() {
            return Ok(());
        }
    }
    let mount_path = std::ffi::CString::new(drive.root.as_os_str().as_bytes())?;
    objc2::rc::autoreleasepool(|_| {
        let url = unsafe {
            NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(std::ptr::NonNull::from(&mount_path.to_bytes_with_nul()[0]).cast(), true, None)
        };
        NSWorkspace::sharedWorkspace().unmountAndEjectDeviceAtURL_error(&url).map_err(|e| anyhow::anyhow!("{e}"))
    })
}

// ---------------------------------------------------------------- macOS disk junk & volume policy

static CLEAN_DISK_JUNK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_clean_disk_junk(enabled: bool) {
    CLEAN_DISK_JUNK.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

pub fn clean_disk_junk_enabled() -> bool {
    CLEAN_DISK_JUNK.load(std::sync::atomic::Ordering::Relaxed)
}

/// RFC 1740 AppleDouble header magic (`0x00051607`).
pub const APPLE_DOUBLE_MAGIC: [u8; 4] = [0x00, 0x05, 0x16, 0x07];

/// True when `path` is a regular `.DS_Store` file (never a folder or symlink).
pub fn is_ds_store_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    if !name.eq_ignore_ascii_case(".ds_store") {
        return false;
    }
    std::fs::symlink_metadata(path).is_ok_and(|md| md.file_type().is_file())
}

/// True when `path` is a regular `._*` file starting with the 4-byte RFC 1740 AppleDouble
/// magic `0x00051607`. User files whose names merely start with `._` are never matched.
pub fn is_apple_double_file(path: &Path) -> bool {
    use std::io::Read;
    let Some(name) = path.file_name() else { return false };
    let bytes = name.as_bytes();
    if bytes.len() <= 2 || &bytes[..2] != b"._" {
        return false;
    }
    let Ok(md) = std::fs::symlink_metadata(path) else { return false };
    if !md.file_type().is_file() || md.len() < 4 {
        return false;
    }
    let Ok(mut f) = std::fs::File::open(path) else { return false };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && magic == APPLE_DOUBLE_MAGIC
}

/// True when `path` on disk is a Finder `.DS_Store` or a magic-verified AppleDouble `._*` file.
pub fn is_macos_disk_junk(path: &Path) -> bool {
    is_ds_store_file(path) || is_apple_double_file(path)
}

const TIME_MACHINE_MARKERS: &[&str] = &[
    "backup_manifest.plist",
    "Backups.backupdb",
    "com.apple.TimeMachine.MachineID.plist",
    ".com.apple.timemachine.donotpresent",
    ".com.apple.TimeMachine.supported",
    "tmbootpicker.efi",
];

fn is_time_machine_markers(root: &Path, mntfrom: &str) -> bool {
    if root == Path::new("/") {
        return false;
    }
    let root_s = root.to_string_lossy();
    if root_s.contains("/.timemachine/")
        || mntfrom.starts_with("com.apple.TimeMachine.")
        || mntfrom.contains("TimeMachine")
    {
        return true;
    }
    TIME_MACHINE_MARKERS
        .iter()
        .any(|marker| std::fs::symlink_metadata(root.join(marker)).is_ok())
}

/// Whether `path` resides on a Time Machine backup volume (APFS, HFS+, or mounted sparsebundle).
pub fn is_time_machine(path: &Path) -> bool {
    let Some((root, mntfrom, _, _)) = statfs_existing(path) else { return false };
    is_time_machine_markers(&root, &mntfrom)
}

fn statfs_existing(path: &Path) -> Option<(PathBuf, String, String, u32)> {
    let existing = path
        .ancestors()
        .find(|p| !p.as_os_str().is_empty() && std::fs::symlink_metadata(p).is_ok())
        .unwrap_or(Path::new("/"));
    let c = std::ffi::CString::new(existing.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let root = PathBuf::from(std::ffi::OsStr::from_bytes(
        unsafe { CStr::from_ptr(st.f_mntonname.as_ptr()) }.to_bytes(),
    ));
    let mntfrom = unsafe { CStr::from_ptr(st.f_mntfromname.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    let fs = unsafe { CStr::from_ptr(st.f_fstypename.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    Some((root, mntfrom, fs, st.f_flags))
}

fn supports_native_xattr_at_root(root: &Path, fs: &str) -> bool {
    const ATTR_VOL_INFO: u32 = 0x8000_0000;
    const ATTR_VOL_CAPABILITIES: u32 = 0x0002_0000;
    const VOL_CAPABILITIES_INTERFACES: usize = 1;
    const VOL_CAP_INT_EXTENDED_ATTR: u32 = 0x0000_4000;

    #[repr(C)]
    struct VolCapsBuf {
        length: u32,
        capabilities: [u32; 4],
        valid: [u32; 4],
    }

    if let Ok(c_root) = std::ffi::CString::new(root.as_os_str().as_bytes()) {
        let mut al: libc::attrlist = unsafe { std::mem::zeroed() };
        al.bitmapcount = libc::ATTR_BIT_MAP_COUNT;
        al.volattr = ATTR_VOL_INFO | ATTR_VOL_CAPABILITIES;
        let mut buf: VolCapsBuf = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::getattrlist(
                c_root.as_ptr(),
                (&mut al as *mut libc::attrlist).cast(),
                (&mut buf as *mut VolCapsBuf).cast(),
                std::mem::size_of::<VolCapsBuf>(),
                0,
            )
        };
        if rc == 0 && (buf.valid[VOL_CAPABILITIES_INTERFACES] & VOL_CAP_INT_EXTENDED_ATTR) != 0 {
            return (buf.capabilities[VOL_CAPABILITIES_INTERFACES] & VOL_CAP_INT_EXTENDED_ATTR) != 0;
        }
    }
    matches!(fs, "apfs" | "hfs")
}

/// Whether the volume containing `path` stores extended attributes natively (without `._*` sidecars).
pub fn supports_native_xattr(path: &Path) -> bool {
    match statfs_existing(path) {
        Some((root, _, fs, _)) => supports_native_xattr_at_root(&root, &fs),
        None => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VolumeCleanPolicy {
    /// Internal volumes, read-only mounts, optical/RAM disks, and Time Machine volumes:
    /// keep every file, extended attribute, and Trash behavior untouched.
    PreserveAll,
    /// External/portable APFS or HFS+ volumes (non-Time-Machine):
    /// preserve all native extended attributes (`COPYFILE_METADATA`) and Trash, while cleaning
    /// `.DS_Store` and stray AppleDouble `._*` files when disk cleanup is enabled.
    AppleNativeExternal,
    /// External/portable or network non-Apple volumes (exFAT, FAT32/msdos, NTFS, SMB…):
    /// omit xattrs on copy when `!native_xattr` (`COPYFILE_STAT`), clean `.DS_Store` and
    /// AppleDouble `._*`, and bypass `.Trashes` when deleting on removable drives.
    CrossPlatformExternal { native_xattr: bool, removable: bool },
}

impl VolumeCleanPolicy {
    pub fn cleans_junk_files(self) -> bool {
        !matches!(self, Self::PreserveAll)
    }

    pub fn strips_xattrs_on_copy(self) -> bool {
        matches!(self, Self::CrossPlatformExternal { native_xattr: false, .. })
    }

    pub fn bypasses_trash_on_delete(self) -> bool {
        matches!(self, Self::CrossPlatformExternal { removable: true, .. })
    }
}

fn classify_volume_policy(
    root: &Path,
    mntfrom: &str,
    fs: &str,
    flags: u32,
    kind: DriveKind,
    native_xattr: bool,
) -> VolumeCleanPolicy {
    if flags & (libc::MNT_RDONLY as u32) != 0 {
        return VolumeCleanPolicy::PreserveAll;
    }
    if root == Path::new("/") || root.starts_with("/System/Volumes/") {
        return VolumeCleanPolicy::PreserveAll;
    }
    if !matches!(kind, DriveKind::Removable | DriveKind::Network) {
        return VolumeCleanPolicy::PreserveAll;
    }
    if is_time_machine_markers(root, mntfrom) {
        return VolumeCleanPolicy::PreserveAll;
    }
    if matches!(fs, "apfs" | "hfs") {
        return VolumeCleanPolicy::AppleNativeExternal;
    }
    VolumeCleanPolicy::CrossPlatformExternal {
        native_xattr,
        removable: kind == DriveKind::Removable,
    }
}

/// Evaluates how macOS metadata and junk files should be handled on the volume containing `path`.
pub fn volume_clean_policy(path: &Path) -> VolumeCleanPolicy {
    let Some((root, mntfrom, fs, flags)) = statfs_existing(path) else {
        return VolumeCleanPolicy::PreserveAll;
    };
    let kind = mounted_kind(&root, kind_of(&fs, flags));
    let native_xattr = supports_native_xattr_at_root(&root, &fs);
    classify_volume_policy(&root, &mntfrom, &fs, flags, kind, native_xattr)
}

/// Whether deleting `path` should bypass `/Volumes/<USB>/.Trashes` and perform a confirmed
/// permanent delete to immediately release space on cross-platform removable USB media.
pub fn bypass_trash_on_delete(path: &Path) -> bool {
    clean_disk_junk_enabled() && volume_clean_policy(path).bypasses_trash_on_delete()
}

/// Removes `.DS_Store` and magic-verified AppleDouble `._*` files directly inside `dir` (non-recursive).
pub fn clean_macos_junk_in_dir_shallow(dir: &Path) -> usize {
    let Ok(rd) = std::fs::read_dir(dir) else { return 0 };
    let mut removed = 0usize;
    for entry in rd.flatten() {
        let p = entry.path();
        if is_macos_disk_junk(&p) && std::fs::remove_file(&p).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Recursively removes `.DS_Store` and magic-verified AppleDouble `._*` files under `root`,
/// skipping system-protected indexing/journal directories and never following symlinks.
pub fn clean_macos_junk_tree(root: &Path, cancel: &std::sync::atomic::AtomicBool) -> usize {
    use std::sync::atomic::Ordering;
    const SKIP_ROOT_DIRS: &[&str] = &[
        ".Spotlight-V100",
        ".fseventsd",
        ".DocumentRevisions-V100",
        ".TemporaryItems",
        "System Volume Information",
    ];

    const MAX_DIRS: usize = 256;
    const MAX_DURATION: std::time::Duration = std::time::Duration::from_millis(350);
    let started = std::time::Instant::now();
    let mut visited_dirs = 0usize;
    let mut removed = 0usize;
    let mut stack = vec![root.to_path_buf()];
    let mut trash_dirs = Vec::new();
    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) || visited_dirs >= MAX_DIRS || started.elapsed() >= MAX_DURATION {
            break;
        }
        visited_dirs += 1;
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            if cancel.load(Ordering::Relaxed) || started.elapsed() >= MAX_DURATION {
                break;
            }
            let Ok(ft) = entry.file_type() else { continue };
            let p = entry.path();
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                let name = entry.file_name();
                let name_s = name.to_string_lossy();
                if dir == root && SKIP_ROOT_DIRS.iter().any(|s| name_s.eq_ignore_ascii_case(s)) {
                    continue;
                }
                if name_s == ".Trashes" || dir.ends_with(".Trashes") {
                    trash_dirs.push(p.clone());
                }
                stack.push(p);
            } else if ft.is_file() && is_macos_disk_junk(&p) && std::fs::remove_file(&p).is_ok() {
                removed += 1;
            }
        }
    }
    // Prune `.Trashes/<uid>` and `.Trashes` only if they hold zero user files (completely empty).
    trash_dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for td in trash_dirs {
        let _ = std::fs::remove_dir(&td);
    }
    removed
}

/// Whether `path` is on removable media (an external disk or a mounted image).
pub fn is_removable(path: &Path) -> bool {
    mount_of(path).is_some_and(|d| d.kind == DriveKind::Removable)
}

/// A network share is slower to read: the folder listing follows the same rule as on Windows.
pub fn slow_to_read(path: &Path) -> bool {
    mount_of(path).is_some_and(|d| d.kind == DriveKind::Network)
}

pub fn seek_penalty(path: &Path) -> Option<bool> {
    // No cheap per-volume rotation query on macOS (an APFS fusion volume is both): unknown.
    let _ = path;
    None
}

/// The volume a path lives on.
pub fn mount_of(path: &Path) -> Option<Drive> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(path.as_ptr(), &mut st) } != 0 { return None; }
    let root = PathBuf::from(unsafe { CStr::from_ptr(st.f_mntonname.as_ptr()) }.to_string_lossy().into_owned());
    let label = if root == Path::new("/") { labels().get(&root).cloned() } else { root.file_name().map(|n| n.to_string_lossy().into_owned()) };
    volume_of(&root, 'A', label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mount(root: &str, fs: &str, flags: u32) -> libc::statfs {
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        for (field, text) in [(&mut st.f_mntonname[..], root), (&mut st.f_fstypename[..], fs)] {
            assert!(text.len() < field.len());
            for (slot, byte) in field.iter_mut().zip(text.bytes()) {
                *slot = byte as libc::c_char;
            }
        }
        st.f_flags = flags;
        st.f_bsize = 4096;
        st.f_blocks = 100;
        st.f_bavail = 25;
        st
    }

    #[test]
    fn custom_network_mounts_follow_physical_volumes() {
        let duck = "/Users/alex/Library/Application Support/Mountain Duck/Volumes.noindex/Google Drive.localized";
        let drives = drives_from_mounts(&[
            mount(duck, "nfs", libc::MNT_LOCAL as u32),
            mount("/Volumes/Z Backup", "exfat", libc::MNT_LOCAL as u32),
            mount("/Volumes/Archive", "smbfs", 0),
            mount("/", "apfs", libc::MNT_LOCAL as u32),
            mount("/Volumes/alpha", "apfs", libc::MNT_LOCAL as u32),
        ]);
        assert_eq!(drives.iter().map(|d| d.root.as_path()).collect::<Vec<_>>(), ["/", "/Volumes/alpha", "/Volumes/Z Backup", "/Volumes/Archive", duck].map(Path::new));
        assert_eq!(drives[4].label, "Google Drive");
        assert_eq!(drives[4].kind, DriveKind::Network);
        assert_eq!((drives[4].total, drives[4].free), (409600, 102400));
    }

    #[test]
    fn system_mounts_stay_hidden() {
        let drives = drives_from_mounts(&[
            mount("/", "apfs", libc::MNT_DONTBROWSE as u32),
            mount("/System/Volumes/Data", "apfs", libc::MNT_DONTBROWSE as u32),
            mount("/Library/Developer/CoreSimulator/Volumes/iOS", "apfs", libc::MNT_DONTBROWSE as u32),
            mount("/dev", "devfs", libc::MNT_LOCAL as u32),
            mount("/home", "autofs", 0),
        ]);
        assert_eq!(drives.len(), 1);
        assert_eq!(drives[0].root, Path::new("/"));
    }

    #[test]
    fn mount_changes_outside_volumes_refresh_the_sidebar() {
        let root = mount("/", "apfs", libc::MNT_LOCAL as u32);
        let duck = mount("/custom-mounts/Cloud", "nfs", 0);
        let before = mount_mask(&drives_from_mounts(&[root]));
        let after = mount_mask(&drives_from_mounts(&[root, duck]));
        assert_ne!(before, after);
        assert_eq!(after, mount_mask(&drives_from_mounts(&[duck, root])), "kernel enumeration order is irrelevant");
        let mut changed_space = duck;
        changed_space.f_bavail = 1;
        assert_eq!(after, mount_mask(&drives_from_mounts(&[root, changed_space])), "free space is not a mount change");
        assert_eq!(before, mount_mask(&drives_from_mounts(&[root])), "disconnect restores the original set");
    }

    #[test]
    fn macos_volumes_are_not_limited_by_windows_drive_letters() {
        let mounts: Vec<_> = (0..30).map(|i| mount(&format!("/custom-mounts/{i}"), "nfs", 0)).collect();
        assert_eq!(drives_from_mounts(&mounts).len(), 30);
    }

    #[test]
    fn cached_kernel_snapshot_includes_the_startup_volume() {
        let drives = drives_from_mounts(&mount_snapshot());
        assert_eq!(drives.first().map(|d| d.root.as_path()), Some(Path::new("/")));
    }

    #[test]
    fn apple_double_magic_and_ds_store_detection_spare_real_user_files() {
        let dir = std::env::temp_dir().join(format!("rf-mac-junk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::create_dir_all(dir.join(".Trashes/501")).unwrap();
        std::fs::create_dir_all(dir.join(".Spotlight-V100")).unwrap();

        let ds = dir.join(".DS_Store");
        let ad = dir.join("sub/._photo.jpg");
        let trash_ds = dir.join(".Trashes/501/.DS_Store");
        let spotlight_ad = dir.join(".Spotlight-V100/._index");
        let real_dot_under = dir.join("sub/._config.json");
        let gitignore = dir.join(".gitignore");

        std::fs::write(&ds, b"\x00\x00\x00\x01Bud1test").unwrap();
        std::fs::write(&ad, [0x00, 0x05, 0x16, 0x07, 0x00, 0x02, 0x00, 0x00]).unwrap();
        std::fs::write(&trash_ds, b"").unwrap();
        std::fs::write(&spotlight_ad, [0x00, 0x05, 0x16, 0x07, 1, 2, 3, 4]).unwrap();
        std::fs::write(&real_dot_under, b"{\"keep\":true}").unwrap();
        std::fs::write(&gitignore, b"target/\n").unwrap();

        assert!(is_macos_disk_junk(&ds));
        assert!(is_macos_disk_junk(&ad));
        assert!(!is_macos_disk_junk(&real_dot_under), "non-AppleDouble ._ file must be spared");
        assert!(!is_macos_disk_junk(&gitignore));

        let cancel = std::sync::atomic::AtomicBool::new(false);
        let removed = clean_macos_junk_tree(&dir, &cancel);
        assert_eq!(removed, 3);
        assert!(!ds.exists());
        assert!(!ad.exists());
        assert!(!dir.join(".Trashes").exists(), "empty .Trashes pruned after junk removal");
        assert!(spotlight_ad.exists(), "protected Spotlight root directory skipped");
        assert!(real_dot_under.exists(), "user ._config.json preserved");
        assert!(gitignore.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn volume_policy_preserves_apfs_attributes_and_time_machine_volumes() {
        let tm_apfs = std::env::temp_dir().join(format!("rf-mac-tm-apfs-{}", std::process::id()));
        let tm_hfs = std::env::temp_dir().join(format!("rf-mac-tm-hfs-{}", std::process::id()));
        let plain_ext = std::env::temp_dir().join(format!("rf-mac-ext-{}", std::process::id()));
        for d in [&tm_apfs, &tm_hfs, &plain_ext] {
            let _ = std::fs::remove_dir_all(d);
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(tm_apfs.join("backup_manifest.plist"), b"plist").unwrap();
        std::fs::create_dir(tm_hfs.join("Backups.backupdb")).unwrap();

        // Internal root -> PreserveAll
        assert_eq!(
            classify_volume_policy(Path::new("/"), "/dev/disk3s1", "apfs", 0, DriveKind::Fixed, true),
            VolumeCleanPolicy::PreserveAll
        );
        // Time Machine APFS / HFS+ / snapshot -> PreserveAll
        assert_eq!(
            classify_volume_policy(&tm_apfs, "/dev/disk4s2", "apfs", 0, DriveKind::Removable, true),
            VolumeCleanPolicy::PreserveAll
        );
        assert_eq!(
            classify_volume_policy(&tm_hfs, "/dev/disk5s2", "hfs", 0, DriveKind::Removable, true),
            VolumeCleanPolicy::PreserveAll
        );
        assert_eq!(
            classify_volume_policy(
                Path::new("/Volumes/.timemachine/UUID/2026-12-07.backup"),
                "com.apple.TimeMachine.2026-12-07@/dev/disk4s2",
                "apfs",
                0,
                DriveKind::Removable,
                true,
            ),
            VolumeCleanPolicy::PreserveAll
        );
        // Read-only external -> PreserveAll
        assert_eq!(
            classify_volume_policy(&plain_ext, "/dev/disk6s1", "exfat", libc::MNT_RDONLY as u32, DriveKind::Removable, false),
            VolumeCleanPolicy::PreserveAll
        );
        // External APFS SSD (non-TM) -> keeps xattrs & Trash, cleans junk
        let apfs_ext = classify_volume_policy(&plain_ext, "/dev/disk7s1", "apfs", 0, DriveKind::Removable, true);
        assert_eq!(apfs_ext, VolumeCleanPolicy::AppleNativeExternal);
        assert!(apfs_ext.cleans_junk_files());
        assert!(!apfs_ext.strips_xattrs_on_copy(), "APFS attributes must be preserved");
        assert!(!apfs_ext.bypasses_trash_on_delete(), "APFS external keeps native Trash");

        // Removable exFAT / FAT32 USB -> strips xattrs, cleans junk, bypasses .Trashes
        let usb_exfat = classify_volume_policy(&plain_ext, "/dev/disk8s1", "exfat", 0, DriveKind::Removable, false);
        assert_eq!(usb_exfat, VolumeCleanPolicy::CrossPlatformExternal { native_xattr: false, removable: true });
        assert!(usb_exfat.cleans_junk_files());
        assert!(usb_exfat.strips_xattrs_on_copy());
        assert!(usb_exfat.bypasses_trash_on_delete());

        assert!(supports_native_xattr(Path::new("/")));
        for d in [&tm_apfs, &tm_hfs, &plain_ext] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
