//! rf-archive: archive reading / extraction / creation / editing for the "Sıkıştır / Çıkar" actions
//! and for browsing archives like folders.
//!
//! Windows-only (ZIP timestamps go through the Windows time-zone APIs). Every function here is
//! blocking (disk + CPU): call off the UI thread. Rust / C dependencies: `zip`, `sevenz-rust2`,
//! `tar` + `flate2` / `zstd` / `lzma-rust2` / `bzip2` (libbz2-rs, pure Rust), our own `rarchive`
//! (RAR, and ZIP / 7z reading), `hadris-iso` / `hadris-udf` (pure Rust).
//!
//! | Format | List / extract | Create | Add / delete | Password |
//! |---|---|---|---|---|
//! | zip | yes | yes (deflate / store) | yes (raw copy of untouched entries) | read ZipCrypto + AES; write AES-256 |
//! | 7z | yes | yes (LZMA2 / copy) | yes (full re-encode) | read + write AES-256 (+ header encryption) |
//! | tar, tar.gz / tgz, tar.zst / tzst, tar.xz / txz, tar.bz2 / tbz2 | yes | yes | yes (same codec) | no |
//! | gz, xz, zst, bz2 (single file) | yes | no | no | no |
//! | rar 1.5 - 5 (incl. `.partN.rar`, `.r00` sets) | yes | no | no | read (RAR 3 - 5) |
//! | iso (ISO 9660 + Rock Ridge + Joliet, UDF 1.02 - 2.01) | yes | no | no | no |
//!
//! Split volumes (`name.7z.001`, `name.zip.001`, `name.tar.zst.001`, `name.001`, `name.iso.001`)
//! are read through one chained reader; give the first part (`.001`). The inner format comes from
//! the name before `.001` or from the magic bytes (zip / 7z). See [`volume_set`]. RAR sets are
//! followed by rarchive from any part's path.
//!
//! Known gaps:
//! * Creating RAR / ISO.
//! * RAR 1.3 / 1.4, the RAR 1.5 / 2.0 encryption, a set with a part missing and RAR 7
//!   dictionaries over 4 GB are refused with a message saying why (nothing is written); RAR split
//!   as `x.rar.001` is not supported.
//! * UDF 2.50+ (metadata / virtual partitions: Blu-ray, rewritable media) and multi-session ISOs.
//! * Spanned zips in the `.z01` style (only 7-Zip style `.001` splits).
//! * Editing: 7z loses its solid layout, tar entries other than files / dirs / links are
//!   dropped, non-UTF-8 tar names are rewritten lossily; archives are rewritten as a whole.
//!
//! # Passwords
//! [`list_with`], [`extract_with`], [`add`], [`delete`] take [`Options`]. A missing / wrong
//! password surfaces as a [`PasswordError`] inside the `anyhow::Error` (`downcast_ref`).
//! [`needs_password`] is a cheap probe. [`compress_with`] encrypts zip / 7z; tar.zst refuses.
//!
//! # Extraction policy
//! * Entry names are validated before anything is written to disk (zip / 7z) or when reached
//!   (tar streams): absolute paths, drive prefixes (`C:`), `..` components and alternate data
//!   stream syntax (`:`) abort the whole extraction with an error (zip-slip protection).
//! * **Existing files are never overwritten**: a colliding file is auto-renamed to
//!   `name (2).ext`, `name (3).ext`, ... Directories merge into existing directories.
//! * On Unix, relative symbolic links in ZIP / tar / 7z are restored last and may not escape
//!   the destination. Hard links and unsupported link types are skipped.
//! * File modification times and Unix executable permissions are restored; directory times are not.

mod names;
mod timeconv;
mod edit;
mod iso;
mod libarchive_ffi;
mod own;
mod parwrite;
mod rar;
mod sevenzip;
mod volume;
mod zipwrite;

pub use edit::{EditStats, add, create_dir, delete, is_editable, rename};
pub use sevenzip::{sevenzip_exe, test as test_archive};
pub use volume::volume_set;
use volume::{open_source, source_len};

use std::cell::Cell;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use anyhow::{Context, Result, bail};

const CHUNK: usize = 256 * 1024;
/// Maximum total decompressed bytes per extraction (16 GiB) to guard against zip bombs.
pub(crate) const MAX_EXTRACT_BYTES: u64 = 16 * 1024 * 1024 * 1024;

/// Returned (inside `anyhow::Error`, detect with `downcast_ref::<Cancelled>()`) when the
/// `cancelled` callback fired.
#[derive(Debug, Clone, Copy)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("İptal edildi")
    }
}
impl std::error::Error for Cancelled {}

/// Returned (inside `anyhow::Error`, detect with `downcast_ref::<PasswordError>()`) when an
/// archive is encrypted and no password / a wrong password was supplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordError {
    /// The archive is encrypted and no password was given.
    Required,
    /// A password was given but it does not decrypt the archive.
    Wrong,
}

impl std::fmt::Display for PasswordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PasswordError::Required => "Bu arşiv parolalı",
            PasswordError::Wrong => "Parola yanlış",
        })
    }
}
impl std::error::Error for PasswordError {}

/// Options for reading ([`list_with`], [`extract_with`], [`add`], [`delete`]).
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub password: Option<String>,
    /// Extraction only: paths inside the archive to write (a folder brings everything under
    /// it); empty = everything. Zip, 7z and RAR skip the other members without decoding them
    /// where the format allows; other formats read past them.
    pub only: Vec<String>,
}

/// The `Options::only` matcher.
#[derive(Debug, Clone, Default)]
pub(crate) struct Only(Vec<String>);

impl Only {
    pub(crate) fn new(list: &[String]) -> Only {
        Only(list.iter().map(|s| only_norm(s)).filter(|s| !s.is_empty()).collect())
    }

    pub(crate) fn wants(&self, rel: &Path) -> bool {
        if self.0.is_empty() {
            return true;
        }
        let p = only_norm(&rel.to_string_lossy());
        self.0.iter().any(|s| p == *s || (p.len() > s.len() && p.starts_with(s.as_str()) && p.as_bytes()[s.len()] == b'/'))
    }
}

fn only_norm(s: &str) -> String {
    s.replace('\\', "/").trim_matches('/').to_lowercase()
}

impl Options {
    /// The password, `None` when absent or empty.
    fn pw(&self) -> Option<&str> {
        self.password.as_deref().filter(|p| !p.is_empty())
    }
}

/// Options for creating archives ([`compress_with`]).
#[derive(Debug, Clone, Default)]
pub struct CompressOptions {
    /// Encrypts the archive: AES-256 for zip, AES-256 with header encryption for 7z.
    pub password: Option<String>,
    /// 7z only: the LZMA2 dictionary in bytes instead of the level's own (a bigger one finds
    /// repeats further apart and needs about 11 times its size in memory per thread).
    pub dict_size: Option<u64>,
    /// Splits the finished archive into parts of this many bytes (`name.zip.001`, `.002`, ...,
    /// as 7-Zip does); an archive that fits in one part stays one file.
    pub volume_size: Option<u64>,
    pub threads: Option<u32>,
    pub windows_names: bool,
    pub skip_macos_metadata: bool,
}

/// One archive member as shown in the preview list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    /// Name inside the archive, `/` separated, as stored (not sanitized).
    pub path: String,
    /// Uncompressed size (0 for directories).
    pub size: u64,
    /// Compressed size when the format records it per entry (zip, 7z); 0 = unknown (tar family).
    pub packed: u64,
    pub is_dir: bool,
    /// Unix milliseconds, 0 when unknown.
    pub modified_ms: i64,
    /// The member's content is encrypted (a password is needed to read it).
    pub encrypted: bool,
}

/// Progress report. For zip / 7z the unit is uncompressed bytes. For tar-family streams and
/// single-file gz / xz / zst the unit is *compressed* bytes consumed from the archive file
/// (the uncompressed total is not known without a full pass).
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// Entry currently being processed (archive-relative name).
    pub current: String,
    pub entry_bytes: Option<(u64, u64)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExtractStats {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    /// Files that were auto-renamed because the name already existed.
    pub renamed: u64,
    /// Links / unsupported entry types that were skipped.
    pub skipped: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZ,
    TarZst,
    /// Plain tar: nothing is compressed.
    Tar,
    TarGz,
    TarXz,
    TarBz2,
}

impl Format {
    /// Conventional file extension (without dot).
    pub fn extension(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::SevenZ => "7z",
            Format::TarZst => "tar.zst",
            Format::Tar => "tar",
            Format::TarGz => "tar.gz",
            Format::TarXz => "tar.xz",
            Format::TarBz2 => "tar.bz2",
        }
    }

    /// Whether [`CompressOptions::password`] can be used with it.
    pub fn encrypts(self) -> bool {
        matches!(self, Format::Zip | Format::SevenZ)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressStats {
    /// Final archive path (may differ from the requested one if that name was taken).
    pub path: PathBuf,
    pub files: u64,
    pub dirs: u64,
    /// Total uncompressed bytes added.
    pub bytes: u64,
    pub archive_bytes: u64,
}

// ---------------------------------------------------------------- format detection

/// Underlying engine selected for an archive format/operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    NativeZip,
    SevenZip,
    Libarchive,
    NativeIso,
    NativeRar,
}

/// Capabilities supported for a given archive path or creation format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatCapabilities {
    pub engine: Engine,
    pub can_list: bool,
    pub can_extract: bool,
    pub can_create: bool,
    pub can_edit: bool,
    pub can_test: bool,
    pub supports_password: bool,
    pub supports_volumes: bool,
}

/// Queries engine capabilities for an existing archive path.
pub fn capabilities(path: &Path) -> Option<FormatCapabilities> {
    let kind = kind_of(path)?;
    Some(match kind {
        Kind::Zip => FormatCapabilities {
            engine: Engine::NativeZip,
            can_list: true,
            can_extract: true,
            can_create: true,
            can_edit: edit::is_editable(path),
            can_test: sevenzip::sevenzip_exe().is_some(),
            supports_password: true,
            supports_volumes: true,
        },
        Kind::SevenZ => FormatCapabilities {
            engine: Engine::SevenZip,
            can_list: true,
            can_extract: true,
            can_create: true,
            can_edit: edit::is_editable(path),
            can_test: true,
            supports_password: true,
            supports_volumes: true,
        },
        Kind::Rar => FormatCapabilities {
            engine: Engine::SevenZip,
            can_list: true,
            can_extract: true,
            can_create: false,
            can_edit: false,
            can_test: true,
            supports_password: true,
            supports_volumes: true,
        },
        Kind::Zipx | Kind::Cab | Kind::Wim | Kind::Dmg | Kind::Arj | Kind::Lzh | Kind::External => FormatCapabilities {
            engine: Engine::SevenZip,
            can_list: true,
            can_extract: true,
            can_create: false,
            can_edit: false,
            can_test: true,
            supports_password: matches!(kind, Kind::Zipx | Kind::Arj),
            supports_volumes: false,
        },
        Kind::Iso => FormatCapabilities {
            engine: Engine::NativeIso,
            can_list: true,
            can_extract: true,
            can_create: false,
            can_edit: false,
            can_test: sevenzip::sevenzip_exe().is_some(),
            supports_password: false,
            supports_volumes: true,
        },
        k if is_tar(k) || matches!(k, Kind::Cpio | Kind::Deb | Kind::Rpm | Kind::Xar) => FormatCapabilities {
            engine: Engine::Libarchive,
            can_list: true,
            can_extract: true,
            can_create: matches!(k, Kind::Tar | Kind::TarGz | Kind::TarZst),
            can_edit: edit::is_editable(path),
            can_test: false,
            supports_password: false,
            supports_volumes: true,
        },
        _ => FormatCapabilities {
            engine: Engine::Libarchive,
            can_list: true,
            can_extract: true,
            can_create: false,
            can_edit: false,
            can_test: false,
            supports_password: false,
            supports_volumes: false,
        },
    })
}

/// Queries engine capabilities for a creation [`Format`].
pub fn capabilities_for_format(format: Format) -> FormatCapabilities {
    match format {
        Format::Zip => FormatCapabilities {
            engine: Engine::NativeZip,
            can_list: true,
            can_extract: true,
            can_create: true,
            can_edit: true,
            can_test: true,
            supports_password: true,
            supports_volumes: true,
        },
        Format::SevenZ => FormatCapabilities {
            engine: Engine::SevenZip,
            can_list: true,
            can_extract: true,
            can_create: true,
            can_edit: true,
            can_test: true,
            supports_password: true,
            supports_volumes: true,
        },
        Format::Tar | Format::TarGz | Format::TarZst | Format::TarXz | Format::TarBz2 => FormatCapabilities {
            engine: Engine::Libarchive,
            can_list: true,
            can_extract: true,
            can_create: true,
            can_edit: true,
            can_test: false,
            supports_password: false,
            supports_volumes: true,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Zip,
    Zipx,
    SevenZ,
    Tar,
    TarGz,
    TarZst,
    TarXz,
    TarBz2,
    Gz,
    Xz,
    Zst,
    Bz2,
    Rar,
    Iso,
    Cab,
    Wim,
    Dmg,
    Cpio,
    Deb,
    Rpm,
    Xar,
    Arj,
    Lzh,
    External,
}

/// (suffix, kind) — longest suffixes first.
const SUFFIXES: &[(&str, Kind)] = &[
    (".tar.gz", Kind::TarGz),
    (".tar.zst", Kind::TarZst),
    (".tar.xz", Kind::TarXz),
    (".tar.bz2", Kind::TarBz2),
    (".tbz2", Kind::TarBz2),
    (".tbz", Kind::TarBz2),
    (".tgz", Kind::TarGz),
    (".tzst", Kind::TarZst),
    (".txz", Kind::TarXz),
    (".zipx", Kind::Zipx),
    (".cpio", Kind::Cpio),
    (".zip", Kind::Zip),
    (".rar", Kind::Rar),
    (".iso", Kind::Iso),
    (".cab", Kind::Cab),
    (".wim", Kind::Wim),
    (".dmg", Kind::Dmg),
    (".deb", Kind::Deb),
    (".rpm", Kind::Rpm),
    (".xar", Kind::Xar),
    (".arj", Kind::Arj),
    (".lzh", Kind::Lzh),
    (".lha", Kind::Lzh),
    (".pkg", Kind::Xar),
    (".xip", Kind::Xar),
    (".msi", Kind::External),
    (".msp", Kind::External),
    (".chm", Kind::External),
    (".esd", Kind::External),
    (".swm", Kind::External),
    (".squashfs", Kind::External),
    (".vhd", Kind::External),
    (".vhdx", Kind::External),
    (".vmdk", Kind::External),
    (".vdi", Kind::External),
    (".qcow", Kind::External),
    (".qcow2", Kind::External),
    (".ext2", Kind::External),
    (".ext3", Kind::External),
    (".ext4", Kind::External),
    (".ntfs", Kind::External),
    (".apfs", Kind::External),
    (".hfs", Kind::External),
    (".hfsx", Kind::External),
    (".z", Kind::External),
    (".taz", Kind::External),
    (".lzma", Kind::External),
    (".lzma86", Kind::External),
    (".z01", Kind::External),
    (".udf", Kind::External),
    (".7z", Kind::SevenZ),
    (".tar", Kind::Tar),
    (".gz", Kind::Gz),
    (".xz", Kind::Xz),
    (".zst", Kind::Zst),
    (".bz2", Kind::Bz2),
    // comic book archives
    (".cbz", Kind::Zip),
    (".cbr", Kind::Rar),
    (".cb7", Kind::SevenZ),
    (".cbt", Kind::Tar),
];

/// Extensions (without dot) that [`list`] / [`extract`] can read.
pub fn formats() -> &'static [&'static str] {
    &[
        "zip", "zipx", "7z", "rar", "iso", "tar", "tar.gz", "tgz", "tar.zst", "tzst",
        "tar.xz", "txz", "tar.bz2", "tbz2", "tbz", "gz", "xz", "zst", "bz2",
        "cab", "wim", "dmg", "cpio", "deb", "rpm", "xar", "arj", "lzh",
        "lha", "pkg", "xip",
        "msi", "msp", "chm", "esd", "swm", "squashfs", "vhd", "vhdx", "vmdk", "vdi", "qcow", "qcow2", "ext2", "ext3", "ext4", "ntfs", "apfs", "hfs", "hfsx", "z", "taz", "lzma", "lzma86", "z01", "udf",
        "001", "cbz", "cbr", "cb7", "cbt",
    ]
}

/// Whether `path` has an extension we can read.
pub fn is_supported(path: &Path) -> bool {
    kind_of(path).is_some()
}

/// Whether removing just this pathname can preserve the integrity of volume sets.
pub fn is_single_volume(path: &Path) -> bool {
    let name = file_name_lower(path);
    if volume::split_number(&name).is_some() || name.ends_with(".z01") || name.ends_with(".swm") {
        return false;
    }
    if kind_of(path) == Some(Kind::Rar) {
        return name.ends_with(".rar") && !name.rsplit_once(".part").is_some_and(|(_, suffix)| {
            suffix.strip_suffix(".rar").is_some_and(|suffix| !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()))
        }) && volume_set(path).len() == 1;
    }
    if name.ends_with(".zip") && (path.with_extension("z01").exists() || path.with_extension("Z01").exists()) {
        return false;
    }
    true
}

fn file_name_lower(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn kind_of_name(n: &str) -> Option<Kind> {
    if let Some(k) = SUFFIXES.iter().find(|(s, _)| n.len() > s.len() && n.ends_with(s)).map(|(_, k)| *k) {
        return Some(k);
    }
    // Old-style RAR continuation volumes: x.r00, x.r01, ...
    let ext = n.rsplit_once('.').map(|(_, e)| e)?;
    let d = ext.strip_prefix('r')?;
    (d.len() >= 2 && d.bytes().all(|b| b.is_ascii_digit())).then_some(Kind::Rar)
}

/// Format of `path`: by (lowercase) name suffix; for a split set (`x.7z.001`, `x.001`) by the name
/// before `.001`, falling back to the magic bytes of the first part. Only the first part counts.
fn kind_of(path: &Path) -> Option<Kind> {
    let n = file_name_lower(path);
    if let Some((base, num)) = volume::split_number(&n) {
        if num != 1 {
            return None;
        }
        return kind_of_name(base).or_else(|| sniff_kind(path));
    }
    // Comic book archives are often misnamed (a zip called .cbr): trust the content.
    if [".cbz", ".cbr", ".cb7"].iter().any(|s| n.ends_with(s)) {
        if let Some(k) = sniff_kind(path) {
            return Some(k);
        }
    }
    kind_of_name(&n)
}

/// Detects archive format by magic bytes (for `.001` split sets or misnamed files).
fn sniff_kind(path: &Path) -> Option<Kind> {
    let mut f = File::open(path).ok()?;
    let mut b = [0u8; 8];
    let n = f.read(&mut b).ok()?;
    if n >= 6 && &b[..6] == b"7z\xBC\xAF\x27\x1C" {
        Some(Kind::SevenZ)
    } else if n >= 4 && b[0] == b'P' && b[1] == b'K' && matches!((b[2], b[3]), (3, 4) | (5, 6)) {
        Some(Kind::Zip)
    } else if n >= 6 && &b[..6] == b"Rar!\x1a\x07" {
        Some(Kind::Rar)
    } else if n >= 6 && &b[..6] == b"\xFD7zXZ\x00" {
        Some(Kind::Xz)
    } else if n >= 4 && &b[..4] == b"\x28\xB5\x2F\xFD" {
        Some(Kind::Zst)
    } else if n >= 3 && &b[..3] == b"\x1F\x8B\x08" {
        Some(Kind::Gz)
    } else if n >= 3 && &b[..3] == b"BZh" {
        Some(Kind::Bz2)
    } else if n >= 8 && &b[..8] == b"MSCF\x00\x00\x00\x00" {
        Some(Kind::Cab)
    } else if n >= 8 && &b[..8] == b"MSWIM\x00\x00\x00" {
        Some(Kind::Wim)
    } else if n >= 4 && &b[..4] == b"xar!" {
        Some(Kind::Xar)
    } else if n >= 8 && &b[..8] == b"!<arch>\n" {
        Some(Kind::Deb)
    } else if n >= 4 && &b[..4] == b"\xED\xAB\xEE\xDB" {
        Some(Kind::Rpm)
    } else {
        None
    }
}

/// Splits `a.tar.gz` -> (`a`, `.tar.gz`); falls back to the last extension.
fn split_name(name: &str) -> (&str, &str) {
    if let Some((base, _)) = volume::split_number(name) {
        let (stem, _) = split_name(base);
        return (stem, &name[stem.len()..]);
    }
    // x.part1.rar -> stem "x"
    let lower_name = name.to_ascii_lowercase();
    if let Some(stem) = lower_name.strip_suffix(".rar") {
        if let Some(i) = stem.rfind(".part") {
            let digits = &stem[i + 5..];
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return (&name[..i], &name[i..]);
            }
        }
    }
    let lower = name.to_lowercase();
    for (s, _) in SUFFIXES {
        if lower.len() > s.len() && lower.ends_with(s) {
            // lowercasing can change byte lengths (İ): only cut on a real char boundary
            let cut = name.len().saturating_sub(s.len());
            if let (Some(a), Some(b)) = (name.get(..cut), name.get(cut..)) {
                return (a, b);
            }
        }
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// First free `dir\name`, `dir\name (2)`, ... If `keep_ext`, the number goes before the
/// extension (`name (2).ext`, known archive suffixes such as `.tar.gz` count as one extension).
fn unique_path(p: &Path, keep_ext: bool) -> PathBuf {
    if fs::symlink_metadata(p).is_err() {
        return p.to_path_buf();
    }
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, ext) = if keep_ext { split_name(&name) } else { (name.as_str(), "") };
    let dir = p.parent().unwrap_or(Path::new(""));
    for n in 2..100_000u32 {
        let cand = dir.join(format!("{stem} ({n}){ext}"));
        if fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
    }
    p.to_path_buf()
}

/// Files' "Extract to <name>\" target: a folder next to the archive, named after it without the
/// archive extension (`photos.tar.gz` -> `photos`), made unique (`photos (2)`) if it exists.
pub fn smart_extract_dir(archive: &Path) -> PathBuf {
    let name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, _) = split_name(&name);
    let stem = if stem.is_empty() { "Arşiv" } else { stem };
    let dir = archive.parent().unwrap_or(Path::new("")).join(stem);
    unique_path(&dir, false)
}

/// The one top-level name everything in the archive is under (`photos/a.jpg`, `photos/b/c.jpg`
/// -> `photos`), when it is a folder. None for loose members, several top-level names, a
/// single file, or an empty archive.
pub fn single_root(entries: &[ArchiveEntry]) -> Option<String> {
    let mut root: Option<&str> = None;
    let mut is_dir = false;
    for e in entries {
        let p = e.path.trim_matches(|c| c == '/' || c == '\\');
        if p.is_empty() {
            continue;
        }
        let (top, rest) = match p.find(['/', '\\']) {
            Some(i) => (&p[..i], true),
            None => (p, false),
        };
        match root {
            None => root = Some(top),
            Some(r) if r.eq_ignore_ascii_case(top) => {}
            Some(_) => return None,
        }
        is_dir |= rest || e.is_dir;
    }
    root.filter(|_| is_dir).map(str::to_string)
}

/// Where a "smart" extraction into `into` writes, and the folder that then holds the result.
/// An archive whose members are all under one folder is extracted as is (no second wrapper
/// folder around it); one with a single file too; anything else goes into a new folder named
/// after the archive.
pub fn smart_dest(archive: &Path, into: &Path, entries: &[ArchiveEntry]) -> (PathBuf, PathBuf) {
    if let Some(root) = single_root(entries) {
        return (into.to_path_buf(), into.join(windows_safe(&root)));
    }
    let files = entries.iter().filter(|e| !e.is_dir).count();
    if files == 1 && entries.iter().all(|e| !e.path.trim_matches('/').contains(['/', '\\'])) {
        return (into.to_path_buf(), into.to_path_buf());
    }
    let d = named_dir(archive, into);
    (d.clone(), d)
}

/// A new folder in `into` named after the archive (`photos.tar.gz` -> `photos`, `photos (2)`).
pub fn named_dir(archive: &Path, into: &Path) -> PathBuf {
    let name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, _) = split_name(&name);
    let stem = if stem.is_empty() { "Arşiv" } else { stem };
    unique_path(&into.join(stem), false)
}

// ---------------------------------------------------------------- name sanitizing

/// A device name of Windows (CON, NUL, COM1… with or without an extension) can't be a file:
/// written as is it vanishes (NUL) or fails. Such a member is kept as `NUL_.txt`.
fn windows_safe(comp: &str) -> String {
    let base = comp.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ((base.starts_with("COM") || base.starts_with("LPT")) && base.len() == 4 && matches!(base.as_bytes()[3], b'1'..=b'9'))
        || ((base.starts_with("COM") || base.starts_with("LPT")) && ["¹", "²", "³"].iter().any(|s| base[3..] == **s));
    if !reserved {
        return comp.to_string();
    }
    match comp.find('.') {
        Some(i) => format!("{}_{}", &comp[..i], &comp[i..]),
        None => format!("{comp}_"),
    }
}

/// Validates an archive member name and turns it into a relative path. `Ok(None)` for names
/// that denote the archive root (`./`, empty). Errors on anything that could escape the target.
fn sanitize(name: &str) -> Result<Option<PathBuf>> {
    let n = name.replace('\\', "/");
    if n.starts_with('/') {
        bail!("Güvensiz arşiv girdisi (mutlak yol): {name}");
    }
    let mut out = PathBuf::new();
    for comp in n.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." || comp.contains(':') || comp.contains('\0') {
            bail!("Güvensiz arşiv girdisi (yol geçişi): {name}");
        }
        // Win32 strips trailing dots/spaces, so ".. " would resolve to "..".
        if comp.trim_end_matches(['.', ' ']).is_empty() {
            bail!("Güvensiz arşiv girdisi (geçersiz ad): {name}");
        }
        out.push(windows_safe(comp));
    }
    Ok(if out.as_os_str().is_empty() { None } else { Some(out) })
}

// ---------------------------------------------------------------- readers

struct Counting<R> {
    inner: R,
    n: Rc<Cell<u64>>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let k = self.inner.read(buf)?;
        self.n.set(self.n.get() + k as u64);
        Ok(k)
    }
}

/// Opens the byte stream of a libarchive-handled or single-file archive.
/// Note: system `libarchive` on macOS does not include `zstd`, so `.tar.zst` / `.zst` are
/// decoded via the `zstd` crate before feeding `libarchive`.
fn open_stream(kind: Kind, path: &Path, counter: Rc<Cell<u64>>) -> Result<Box<dyn Read>> {
    let f = open_source(path).with_context(|| format!("Arşiv açılamadı: {}", path.display()))?;
    let raw = BufReader::with_capacity(CHUNK, Counting { inner: f, n: counter });
    Ok(match kind {
        Kind::TarZst | Kind::Zst => Box::new(BufReader::with_capacity(CHUNK, zstd::Decoder::with_buffer(raw)?)),
        _ => Box::new(raw),
    })
}

fn is_tar(kind: Kind) -> bool {
    matches!(kind, Kind::Tar | Kind::TarGz | Kind::TarZst | Kind::TarXz | Kind::TarBz2)
}

fn is_libarchive_container(kind: Kind) -> bool {
    is_tar(kind) || matches!(kind, Kind::Cpio | Kind::Deb | Kind::Rpm | Kind::Xar)
}

fn is_sevenzip_only(kind: Kind) -> bool {
    matches!(kind, Kind::SevenZ | Kind::Rar | Kind::Zipx | Kind::Cab | Kind::Wim | Kind::Dmg | Kind::Arj | Kind::Lzh | Kind::External)
}

fn mtime_ms(t: SystemTime) -> i64 {
    timeconv::unix_ms(t)
}

fn zip_mtime(dt: Option<zip::DateTime>) -> Option<SystemTime> {
    let d = dt?;
    timeconv::dos_local_to_systemtime(d.year(), d.month(), d.day(), d.hour(), d.minute(), d.second())
}

fn tar_mtime(secs: u64) -> Option<SystemTime> {
    (secs > 0).then(|| std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(secs)).unwrap_or(std::time::UNIX_EPOCH))
}

// ---------------------------------------------------------------- list

/// Lists the archive contents for a preview. zip / 7z read only the central directory; tar
/// streams must be decompressed end to end (can be slow for huge archives).
pub fn list(path: &Path) -> Result<Vec<ArchiveEntry>> {
    list_with(path, &Options::default())
}

/// [`list`] with options (password). Zip names are never encrypted, so a zip lists without a
/// password; a 7z with encrypted headers fails with [`PasswordError`] when none / a wrong one is given.
pub fn list_with(path: &Path, opts: &Options) -> Result<Vec<ArchiveEntry>> {
    let kind = kind_of(path).with_context(|| format!("Desteklenmeyen arşiv türü: {}", path.display()))?;
    match kind {
        Kind::Zip => {
            if let Ok(a) = rarchive::Archive::open(path) {
            // our own reader lists anything with a readable directory (split sets too)
            let encoding = own::zip_encoding(a.entries());
            return Ok(a.entries()
                .iter()
                .map(|e| ArchiveEntry {
                    path: own::display_name(e, encoding),
                    size: e.size,
                    packed: e.packed_size,
                    is_dir: e.is_dir,
                    modified_ms: own::mtime(e).map_or(0, mtime_ms),
                    encrypted: e.encrypted,
                })
                .collect());
            }
            if let Ok(mut za) = zip::ZipArchive::new(BufReader::new(open_source(path)?)) {
                let encoding = names::zip_encoding(&mut za);
                let mut out = Vec::with_capacity(za.len());
                for i in 0..za.len() {
                    let f = za.by_index_raw(i).context("Zip girdisi okunamadı")?;
                    out.push(ArchiveEntry {
                        path: f.name().map(|n| names::entry_name_with(f.name_raw(), n, encoding).into_owned()).unwrap_or_default(),
                        size: f.size(),
                        packed: f.compressed_size(),
                        is_dir: f.is_dir(),
                        modified_ms: zip_mtime(f.last_modified()).map_or(0, mtime_ms),
                        encrypted: f.encrypted(),
                    });
                }
                Ok(out)
            } else {
                sevenzip::list(path, opts)
            }
        }
        k if is_sevenzip_only(k) => {
            if k == Kind::Rar {
                // Fast pure-Rust listing when rarchive supports it; fall back to 7zz for RAR7 / old encryption / etc.
                if let Ok(entries) = rar::list(path, opts) {
                    return Ok(entries);
                }
            }
            sevenzip::list(path, opts)
        }
        Kind::Iso => iso::list(path, opts).or_else(|_| sevenzip::list(path, opts)),
        k if is_libarchive_container(k) => {
            let counter = Rc::new(Cell::new(0));
            let stream = open_stream(k, path, counter)?;
            libarchive_ffi::list_archive(stream)
        }
        k => {
            // Single compressed file.
            let meta = fs::metadata(path)?;
            let packed = source_len(path)?;
            let size = match k {
                Kind::Gz => gzip_isize(path).unwrap_or(0),
                _ => 0,
            };
            Ok(vec![ArchiveEntry {
                path: single_name(path),
                size,
                packed,
                is_dir: false,
                modified_ms: meta.modified().map_or(0, mtime_ms),
                encrypted: false,
            }])
        }
    }
}

/// Cheap probe: does reading this archive's content need a password? Zip: any encrypted entry
/// (central directory only); 7z: encrypted header or an AES coder. Other formats: `false`.
pub fn needs_password(path: &Path) -> Result<bool> {
    let kind = kind_of(path).with_context(|| format!("Desteklenmeyen arşiv türü: {}", path.display()))?;
    match kind {
        Kind::Zip if own_zip(path, &Options::default()).is_some() => Ok(own_zip(path, &Options::default()).unwrap().needs_password()),
        Kind::Zip => {
            let mut za = zip::ZipArchive::new(BufReader::new(open_source(path)?)).context("Zip dosyası okunamadı")?;
            for i in 0..za.len() {
                if za.by_index_raw(i).context("Zip girdisi okunamadı")?.encrypted() {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        k if is_sevenzip_only(k) => {
            if k == Kind::Rar {
                if let Ok(b) = rar::needs_password(path) {
                    return Ok(b);
                }
            }
            sevenzip::needs_password(path)
        }
        _ => Ok(false),
    }
}

/// Checks a password before anything is extracted: `Err(PasswordError::Wrong)` when it does
/// not open the archive. ZIP names are never encrypted, so a listing alone can't tell; this
/// decrypts the start of the first protected entry instead (AES has a verifier, ZipCrypto a
/// check byte — the rare false positive surfaces later as a CRC error mapped to `Wrong`).
pub fn check_password(path: &Path, opts: &Options) -> Result<()> {
    let kind = kind_of(path).with_context(|| format!("Desteklenmeyen arşiv türü: {}", path.display()))?;
    match kind {
        Kind::Zip if own_zip(path, opts).is_some() => {
            own_zip(path, opts).unwrap().verify_password().map_err(own::map_err)
        }
        Kind::Zip => {
            let Some(pw) = opts.password.as_deref() else { return Err(PasswordError::Required.into()) };
            let mut za = zip::ZipArchive::new(BufReader::new(open_source(path)?)).context("Zip dosyası okunamadı")?;
            for i in 0..za.len() {
                if !za.by_index_raw(i).context("Zip girdisi okunamadı")?.encrypted() {
                    continue;
                }
                let mut f = match za.by_index_decrypt(i, pw.as_bytes()) {
                    Ok(f) => f,
                    Err(zip::result::ZipError::InvalidPassword) => return Err(PasswordError::Wrong.into()),
                    Err(e) => return Err(e).context("Zip girdisi okunamadı"),
                };
                let mut buf = [0u8; 4096];
                return match f.read(&mut buf) {
                    Ok(_) => Ok(()),
                    Err(_) => Err(PasswordError::Wrong.into()),
                };
            }
            Ok(())
        }
        k if is_sevenzip_only(k) => {
            if k == Kind::Rar {
                if let Ok(()) = rar::check_password(path, opts) {
                    return Ok(());
                }
            }
            sevenzip::check_password(path, opts)
        }
        _ => list_with(path, opts).map(|_| ()),
    }
}

fn gzip_isize(path: &Path) -> Option<u64> {
    let mut f = open_source(path).ok()?;
    f.seek(SeekFrom::End(-4)).ok()?;
    let mut b = [0u8; 4];
    f.read_exact(&mut b).ok()?;
    Some(u32::from_le_bytes(b) as u64)
}

fn single_name(path: &Path) -> String {
    let n = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, _) = split_name(&n);
    if stem.is_empty() { "çıktı".to_string() } else { stem.to_string() }
}

// ---------------------------------------------------------------- extract

/// Refuse existing symlink parents as well as lexical traversal: archive members cannot
/// write through a link already in the destination. Links from this archive are made last.
fn safe_destination(dest: &Path, rel: &Path) -> Result<PathBuf> {
    let mut path = dest.to_path_buf();
    if let Some(parent) = rel.parent() {
        for part in parent.components() {
            path.push(part);
            if let Ok(md) = fs::symlink_metadata(&path) {
                anyhow::ensure!(md.is_dir() && !md.file_type().is_symlink(), "Güvensiz arşiv yolu: {}", path.display());
            }
        }
    }
    Ok(dest.join(rel))
}

/// Links are restored after all regular files, so no later member can write through one.
fn restore_links(dest: &Path, links: Vec<(PathBuf, PathBuf)>, stats: &mut ExtractStats, cancelled: &dyn Fn() -> bool) -> Result<()> {
    #[cfg(unix)]
    for (rel, target) in links {
        use std::path::Component;
        if cancelled() { return Err(Cancelled.into()); }
        anyhow::ensure!(!target.as_os_str().is_empty(), "Boş arşiv bağlantısı");
        let mut depth = rel.parent().map_or(0, |p| p.components().count());
        for c in target.components() {
            match c {
                Component::Normal(_) => depth += 1,
                Component::CurDir => {},
                Component::ParentDir if depth > 0 => depth -= 1,
                _ => bail!("Arşiv dışına çıkan bağlantı: {}", rel.display()),
            }
        }
        let wanted = safe_destination(dest, &rel)?;
        if let Some(parent) = wanted.parent() { fs::create_dir_all(parent)?; }
        let mut path = unique_path(&wanted, true);
        loop {
            match std::os::unix::fs::symlink(&target, &path) {
                Ok(()) => break,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let next = unique_path(&wanted, true);
                    if next == path {
                        return Err(e.into());
                    }
                    path = next;
                }
                Err(e) => return Err(e.into()),
            }
        }
        stats.renamed += u64::from(path != wanted);
        stats.files += 1;
    }
    #[cfg(not(unix))]
    let _ = (dest, links, stats, cancelled);
    Ok(())
}

struct Extractor<'a> {
    dest: &'a Path,
    progress: &'a mut dyn FnMut(Progress),
    cancelled: &'a dyn Fn() -> bool,
    total: u64,
    done: u64,
    /// When set, progress is measured in compressed bytes read from the archive file.
    packed: Option<Rc<Cell<u64>>>,
    stats: ExtractStats,
    buf: Vec<u8>,
    last_emit: u64,
    /// Set when reading from the archive (not writing to disk) failed.
    read_failed: bool,
    entry_bytes: Option<(u64, u64)>,
    only: Only,
}

impl<'a> Extractor<'a> {
    fn new(
        dest: &'a Path,
        total: u64,
        packed: Option<Rc<Cell<u64>>>,
        progress: &'a mut dyn FnMut(Progress),
        cancelled: &'a dyn Fn() -> bool,
    ) -> Self {
        Extractor {
            dest,
            progress,
            cancelled,
            total,
            done: 0,
            packed,
            stats: ExtractStats::default(),
            buf: vec![0u8; CHUNK],
            last_emit: 0,
            read_failed: false,
            entry_bytes: None,
            only: Only::default(),
        }
    }

    fn only(mut self, only: Only) -> Self {
        self.only = only;
        self
    }

    fn emit(&mut self, current: &str, force: bool) {
        let done = self.packed.as_ref().map_or(self.done, |c| c.get());
        if force || done.saturating_sub(self.last_emit) >= 128 * 1024 || done >= self.total {
            self.last_emit = done;
            (self.progress)(Progress { done_bytes: done, total_bytes: self.total, current: current.to_string(), entry_bytes: self.entry_bytes });
        }
    }

    fn check_cancel(&self) -> Result<()> {
        if (self.cancelled)() { Err(Cancelled.into()) } else { Ok(()) }
    }

    fn dir(&mut self, rel: &Path, display: &str) -> Result<()> {
        self.check_cancel()?;
        if !self.only.wants(rel) {
            return Ok(());
        }
        let target = safe_destination(self.dest, rel)?;
        if let Ok(md) = fs::symlink_metadata(&target) {
            anyhow::ensure!(md.is_dir() && !md.file_type().is_symlink(), "Güvensiz arşiv yolu: {}", target.display());
        }
        fs::create_dir_all(&target).with_context(|| format!("Klasör oluşturulamadı: {}", target.display()))?;
        self.stats.dirs += 1;
        self.emit(display, false);
        Ok(())
    }

    fn file(&mut self, rel: &Path, display: &str, r: &mut dyn Read, mtime: Option<SystemTime>) -> Result<()> {
        self.file_mode(rel, display, r, mtime, None, None)
    }

    fn file_mode(&mut self, rel: &Path, display: &str, r: &mut dyn Read, mtime: Option<SystemTime>, mode: Option<u32>, size: Option<u64>) -> Result<()> {
        self.check_cancel()?;
        if !self.only.wants(rel) {
            // read past it: some readers (solid 7z) expect each member to be consumed
            io::copy(r, &mut io::sink()).with_context(|| format!("Arşiv girdisi okunamadı: {display}"))?;
            return Ok(());
        }
        let wanted = safe_destination(self.dest, rel)?;
        if let Some(parent) = wanted.parent() {
            fs::create_dir_all(parent).with_context(|| format!("Klasör oluşturulamadı: {}", parent.display()))?;
        }
        // Never overwrite: pick a free name; create_new closes the race window.
        let mut target = unique_path(&wanted, true);
        let mut file = loop {
            match fs::OpenOptions::new().write(true).create_new(true).open(&target) {
                Ok(f) => break f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    let next = unique_path(&wanted, true);
                    if next == target {
                        return Err(e).with_context(|| format!("Dosya oluşturulamadı: {}", target.display()));
                    }
                    target = next;
                }
                Err(e) => return Err(e).with_context(|| format!("Dosya oluşturulamadı: {}", target.display())),
            }
        };
        if target != wanted {
            self.stats.renamed += 1;
        }
        self.entry_bytes = size.map(|size| (0, size));
        self.emit(display, true);
        let res = (|| -> Result<u64> {
            let mut w = BufWriter::with_capacity(CHUNK, &mut file);
            let mut n = 0u64;
            loop {
                self.check_cancel()?;
                let k = match r.read(&mut self.buf) {
                    Ok(k) => k,
                    Err(e) => {
                        self.read_failed = true;
                        return Err(anyhow::Error::new(e).context(format!("Arşiv girdisi okunamadı: {display}")));
                    }
                };
                if k == 0 {
                    break;
                }
                let next_done = self.done.checked_add(k as u64);
                if next_done.is_none_or(|d| d > MAX_EXTRACT_BYTES) {
                    bail!("Arşiv çıkarım boyut sınırını aşıyor");
                }
                w.write_all(&self.buf[..k]).with_context(|| format!("Yazılamadı: {}", target.display()))?;
                n += k as u64;
                self.done = next_done.unwrap();
                self.entry_bytes = size.map(|size| (n, size));
                self.emit(display, false);
            }
            w.flush()?;
            drop(w);
            if let Some(t) = mtime {
                let _ = file.set_modified(t);
            }
            #[cfg(unix)]
            if let Some(mode) = mode {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
            }
            #[cfg(not(unix))]
            let _ = mode;
            Ok(n)
        })();
        drop(file);
        self.entry_bytes = None;
        match res {
            Ok(n) => {
                self.stats.files += 1;
                self.stats.bytes += n;
                Ok(())
            }
            Err(e) => {
                let _ = fs::remove_file(&target); // partial file
                Err(e)
            }
        }
    }
}

/// Extracts `archive` into `dest_dir` (created if missing). See the module docs for the
/// path-safety and existing-file policy. `progress` is invoked from the calling thread,
/// roughly every 128 KiB; `cancelled` is polled between chunks (partial file is removed and
/// an error downcastable to [`Cancelled`] is returned).
pub fn extract(
    archive: &Path,
    dest_dir: &Path,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    extract_with(archive, dest_dir, &Options::default(), progress, cancelled)
}

/// [`extract`] with options (password). Encrypted archives without / with a wrong password fail
/// with a [`PasswordError`] (the first encrypted entry is probed up front, so normally nothing
/// is written).
pub fn extract_with(
    archive: &Path,
    dest_dir: &Path,
    opts: &Options,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    let kind = kind_of(archive).with_context(|| format!("Desteklenmeyen arşiv türü: {}", archive.display()))?;
    fs::create_dir_all(dest_dir).with_context(|| format!("Klasör oluşturulamadı: {}", dest_dir.display()))?;
    anyhow::ensure!(fs::symlink_metadata(dest_dir)?.is_dir(), "解压目标必须是目录，不能是符号链接");
    match kind {
        Kind::Zip => extract_zip(archive, dest_dir, opts, progress, cancelled),
        k if is_sevenzip_only(k) => sevenzip::extract(archive, dest_dir, opts, progress, cancelled),
        Kind::Iso => iso::extract(archive, dest_dir, opts, progress, cancelled)
            .or_else(|_| sevenzip::extract(archive, dest_dir, opts, progress, cancelled)),
        k if is_libarchive_container(k) => {
            let total = source_len(archive)?;
            let counter = Rc::new(Cell::new(0u64));
            let stream = open_stream(k, archive, counter.clone())?;
            libarchive_ffi::extract_archive(stream, total, counter, dest_dir, opts, progress, cancelled)
        }
        k => extract_single(k, archive, dest_dir, progress, cancelled),
    }
}

fn extract_zip(
    archive: &Path,
    dest: &Path,
    opts: &Options,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    // Our own decoder when it can do the whole archive: parallel, low priority.
    if let Some(a) = own_zip(archive, opts).filter(|a| !cfg!(unix) || !a.entries().iter().any(|e| e.is_link)) {
        if a.needs_password() {
            a.verify_password().map_err(own::map_err)?;
        }
        return own::extract(a, dest, &Only::new(&opts.only), progress, cancelled);
    }
    let za_res = zip::ZipArchive::new(BufReader::new(open_source(archive)?));
    let mut za = match za_res {
        Ok(za) => za,
        Err(_) => return sevenzip::extract(archive, dest, opts, progress, cancelled),
    };
    let encoding = names::zip_encoding(&mut za);
    // Validate every name first so a hostile archive writes nothing at all.
    let mut total = 0u64;
    let mut first_encrypted = None;
    for i in 0..za.len() {
        let f = za.by_index_raw(i).context("Zip girdisi okunamadı")?;
        sanitize(&names::entry_name_with(f.name_raw(), f.name().context("Zip girdi adı çözülemedi")?, encoding))?;
        if f.encrypted() && !f.is_dir() && first_encrypted.is_none() {
            first_encrypted = Some(i);
        }
        total = total.saturating_add(f.size());
    }
    let pw = opts.pw().map(|p| p.as_bytes());
    if let Some(i) = first_encrypted {
        // Up-front password probe: opening the entry verifies the password check value.
        let Some(pw) = pw else { return Err(PasswordError::Required.into()) };
        zip_open(&mut za, i, Some(pw))?;
    }
    let mut ex = Extractor::new(dest, total, None, progress, cancelled).only(Only::new(&opts.only));
    let mut links = Vec::new();
    for i in 0..za.len() {
        let mut f = zip_open(&mut za, i, pw)?;
        let name = names::entry_name_with(f.name_raw(), f.name().context("Zip girdi adı çözülemedi")?, encoding).into_owned();
        let Some(rel) = sanitize(&name)? else { continue };
        let encrypted = f.encrypted();
        let r = if f.is_symlink() {
            #[cfg(unix)]
            if ex.only.wants(&rel) {
                let mut target = Vec::new();
                (&mut f).take(16 * 1024).read_to_end(&mut target)?;
                use std::os::unix::ffi::OsStringExt;
                links.push((rel, PathBuf::from(std::ffi::OsString::from_vec(target))));
            }
            #[cfg(not(unix))]
            { ex.stats.skipped += 1; }
            Ok(())
        } else if f.is_dir() {
            ex.dir(&rel, &name)
        } else {
            let mt = zip_mtime(f.last_modified());
            let mode = f.unix_mode();
            let size = f.size();
            ex.file_mode(&rel, &name, &mut f, mt, mode, Some(size))
        };
        if let Err(e) = r {
            // ZipCrypto's check byte lets 1 in 256 wrong passwords through: the CRC then fails.
            return Err(if encrypted && ex.read_failed { PasswordError::Wrong.into() } else { e });
        }
    }
    restore_links(dest, links, &mut ex.stats, cancelled)?;
    ex.emit("", true);
    Ok(ex.stats)
}

/// An archive's members as listed by our own reader.
fn own_entries(a: &rarchive::Archive) -> Vec<ArchiveEntry> {
    a.entries()
        .iter()
        .map(|e| ArchiveEntry {
            path: own::display_name(e, None),
            size: e.size,
            packed: e.packed_size,
            is_dir: e.is_dir,
            modified_ms: own::mtime(e).map_or(0, mtime_ms),
            encrypted: e.encrypted,
        })
        .collect()
}

/// The ZIP through our own decoder, when it can do all of it (split and spanned sets
/// included; unsupported methods / encryption go through the zip crate).
fn own_zip(path: &Path, opts: &Options) -> Option<rarchive::Archive> {
    rarchive::Archive::open_with_password(path, opts.pw()).ok().filter(|a| a.can_extract())
}

/// Opens one zip entry, decrypting when needed; password problems become [`PasswordError`].
fn zip_open<'a, R: Read + Seek>(
    za: &'a mut zip::ZipArchive<R>,
    i: usize,
    pw: Option<&[u8]>,
) -> Result<zip::read::ZipFile<'a, R>> {
    let res = match pw {
        Some(p) => za.by_index_decrypt(i, p),
        None => za.by_index(i),
    };
    res.map_err(|e| match e {
        zip::result::ZipError::InvalidPassword => PasswordError::Wrong.into(),
        zip::result::ZipError::UnsupportedArchive(m) if m == zip::result::ZipError::PASSWORD_REQUIRED => {
            PasswordError::Required.into()
        }
        e => anyhow::Error::new(e).context("Zip girdisi okunamadı"),
    })
}

fn extract_single(
    kind: Kind,
    archive: &Path,
    dest: &Path,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    let meta = fs::metadata(archive)?;
    let total = source_len(archive)?;
    let counter = Rc::new(Cell::new(0u64));
    let name = single_name(archive);
    let stream = open_stream(kind, archive, counter.clone())?;
    if kind == Kind::Zst {
        // Zst is already decoded by `open_stream` via the `zstd` crate.
        let mut ex = Extractor::new(dest, total, Some(counter), progress, cancelled);
        let rel = sanitize(&name)?.context("Geçersiz dosya adı")?;
        let mut s = stream;
        ex.file(&rel, &name, &mut s, meta.modified().ok())?;
        ex.emit("", true);
        return Ok(ex.stats);
    }
    libarchive_ffi::extract_single_raw(stream, total, counter, &name, meta.modified().ok(), dest, progress, cancelled)
}

// ---------------------------------------------------------------- compress

struct Item {
    path: PathBuf,
    name: String,
    is_dir: bool,
    size: u64,
    mtime: Option<SystemTime>,
}

impl Item {
    fn mode(&self) -> Option<u32> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            fs::symlink_metadata(&self.path).ok().map(|m| m.mode())
        }
        #[cfg(not(unix))]
        { None }
    }

    fn link(&self) -> Option<PathBuf> {
        fs::read_link(&self.path).ok()
    }
}

fn is_reparse(m: &fs::Metadata) -> bool {
    // APFS/HFS+ have no reparse points; symbolic links are followed/kept as links elsewhere.
    let _ = m;
    false
}

fn collect(sources: &[PathBuf], skip: &[PathBuf]) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    let mut used: HashSet<String> = HashSet::new();
    let skip_names: Vec<_> = skip.iter().filter_map(|p| p.file_name().map(|n| n.to_os_string())).collect();
    let skip_canon: Vec<PathBuf> = skip
        .iter()
        .filter_map(|p| Some(fs::canonicalize(p.parent()?).ok()?.join(p.file_name()?)))
        .collect();
    let is_skipped = |p: &Path| -> bool {
        let Some(n) = p.file_name() else { return false };
        if !skip_names.iter().any(|s| s.eq_ignore_ascii_case(n)) {
            return false;
        }
        fs::canonicalize(p).map(|c| skip_canon.iter().any(|s| s.as_os_str().eq_ignore_ascii_case(c.as_os_str()))).unwrap_or(false)
    };

    fn walk(dir: &Path, prefix: &str, items: &mut Vec<Item>, is_skipped: &dyn Fn(&Path) -> bool) -> Result<()> {
        let mut children: Vec<_> = fs::read_dir(dir)
            .with_context(|| format!("Klasör okunamadı: {}", dir.display()))?
            .filter_map(|e| e.ok())
            .collect();
        children.sort_by_key(|e| e.file_name());
        for c in children {
            let p = c.path();
            let Ok(m) = fs::symlink_metadata(&p) else { continue };
            if is_reparse(&m) || is_skipped(&p) {
                continue;
            }
            let name = format!("{prefix}/{}", c.file_name().to_string_lossy());
            if m.is_dir() {
                items.push(Item { path: p.clone(), name: name.clone(), is_dir: true, size: 0, mtime: m.modified().ok() });
                walk(&p, &name, items, is_skipped)?;
            } else if m.is_file() || m.file_type().is_symlink() {
                items.push(Item { path: p, name, is_dir: false, size: m.len(), mtime: m.modified().ok() });
            }
        }
        Ok(())
    }

    for src in sources {
        let m = fs::symlink_metadata(src).with_context(|| format!("Kaynak bulunamadı: {}", src.display()))?;
        if is_reparse(&m) || is_skipped(src) {
            continue;
        }
        let base = src.file_name().map(|n| n.to_string_lossy().into_owned()).context("Geçersiz kaynak yolu")?;
        // Unique top-level names so two sources called "a" do not collide inside the archive.
        let mut name = base.clone();
        let mut n = 2;
        while !used.insert(name.to_lowercase()) {
            let (stem, ext) = split_name(&base);
            name = format!("{stem} ({n}){ext}");
            n += 1;
        }
        if m.is_dir() {
            items.push(Item { path: src.clone(), name: name.clone(), is_dir: true, size: 0, mtime: m.modified().ok() });
            walk(src, &name, &mut items, &is_skipped)?;
        } else if m.is_file() || m.file_type().is_symlink() {
            items.push(Item { path: src.clone(), name, is_dir: false, size: m.len(), mtime: m.modified().ok() });
        }
    }
    Ok(items)
}

struct CompressCtx<'a> {
    progress: &'a mut dyn FnMut(Progress),
    cancelled: &'a dyn Fn() -> bool,
    done: u64,
    total: u64,
    last_emit: u64,
    was_cancelled: bool,
    current: String,
}

impl CompressCtx<'_> {
    fn emit(&mut self, force: bool) {
        if force || self.done.saturating_sub(self.last_emit) >= 128 * 1024 || self.done >= self.total {
            self.last_emit = self.done;
            (self.progress)(Progress { done_bytes: self.done, total_bytes: self.total, current: self.current.clone(), entry_bytes: None });
        }
    }
}

/// File reader that reports progress and honours cancellation.
struct Feed<'a, 'b> {
    file: Box<dyn Read + Send>,
    ctx: &'a mut CompressCtx<'b>,
}

impl Read for Feed<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.ctx.cancelled)() {
            self.ctx.was_cancelled = true;
            return Err(io::Error::other("iptal"));
        }
        let n = self.file.read(buf)?;
        self.ctx.done += n as u64;
        self.ctx.emit(false);
        Ok(n)
    }
}

fn zstd_level(level: u32) -> i32 {
    [1, 3, 5, 7, 9, 11, 13, 15, 17, 19][level.min(9) as usize]
}

fn macos_metadata(item: &Item) -> bool {
    let Some(name) = item.path.file_name().and_then(|name| name.to_str()) else { return false };
    if item.is_dir || item.link().is_some() {
        return false;
    }
    let mut magic = [0; 4];
    name == ".DS_Store" || (name.starts_with("._") && File::open(&item.path)
        .and_then(|mut file| file.read_exact(&mut magic)).is_ok() && magic == [0, 5, 22, 7])
}

fn check_windows_names(items: &[Item]) -> Result<()> {
    let mut seen = HashSet::new();
    for item in items {
        let valid = item.name.split('/').all(|part| {
            !part.ends_with(['.', ' ']) && !part.chars().any(|c| c < ' ' || "\\:*?\"<>|".contains(c))
                && windows_safe(part) == part
        });
        anyhow::ensure!(valid && seen.insert(item.name.to_lowercase()),
            "Windows 文件名不兼容或存在同名条目：{}", item.name);
    }
    Ok(())
}

/// Creates `dest_archive` from files / folders. `level` is 0 (store / fastest) to 9 (smallest);
/// 5 is a good default. Folders are added recursively under their own name; Unix symlinks
/// are stored as links and Windows junctions are skipped. If `dest_archive` already exists a free name (`x (2).zip`) is used —
/// see [`CompressStats::path`]. The archive is written in a private directory, then published
/// on success without replacing an existing file.
pub fn compress(
    sources: &[PathBuf],
    dest_archive: &Path,
    format: Format,
    level: u32,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<CompressStats> {
    compress_with(sources, dest_archive, format, level, &CompressOptions::default(), progress, cancelled)
}

/// [`compress`] with options. With a password zip uses AES-256 and 7z uses AES-256 plus
/// header encryption (file names hidden); tar.zst cannot be encrypted and fails with
/// "Bu biçim parolayı desteklemiyor".
pub fn compress_with(
    sources: &[PathBuf],
    dest_archive: &Path,
    format: Format,
    level: u32,
    opts: &CompressOptions,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<CompressStats> {
    if sources.is_empty() {
        bail!("Sıkıştırılacak öğe yok");
    }
    let password = opts.password.as_deref().filter(|p| !p.is_empty());
    if password.is_some() && !format.encrypts() {
        bail!("Bu biçim parolayı desteklemiyor");
    }
    let level = level.min(9);
    let volume = opts.volume_size.filter(|v| *v > 0);
    let final_path = match volume {
        Some(_) => unique_split_path(dest_archive),
        None => unique_path(dest_archive, true),
    };
    let parent = final_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut items = collect(sources, std::slice::from_ref(&final_path))?;
    let mut excluded = Vec::new();
    if opts.skip_macos_metadata {
        items.retain(|item| {
            if macos_metadata(item) {
                excluded.push(item.name.clone());
                false
            } else {
                true
            }
        });
    }
    if opts.windows_names {
        if format != Format::SevenZ {
            let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
            for item in &mut items {
                if let std::borrow::Cow::Owned(name) = nfc.normalize(&item.name) {
                    item.name = name;
                }
            }
        }
        check_windows_names(&items)?;
    }
    anyhow::ensure!(!items.is_empty(), "没有可压缩的文件");
    let total: u64 = items.iter().map(|i| i.size).sum();
    let mut ctx = CompressCtx { progress, cancelled, done: 0, total, last_emit: 0, was_cancelled: false, current: String::new() };

    let staging = tempfile::Builder::new().prefix(".rf-compress-").tempdir_in(parent)?;
    let part = staging.path().join("archive.part");
    if format == Format::SevenZ {
        // 7zz walks the inputs again. Keep the private output directory out of that walk.
        let staged = staging.path().canonicalize()?;
        for source in sources {
            if let (Ok(path), Some(name)) = (source.canonicalize(), source.file_name())
                && let Ok(relative) = staged.strip_prefix(path)
            {
                excluded.push(Path::new(name).join(relative).to_string_lossy().into_owned());
            }
        }
    }
    let res = match format {
        Format::Zip => write_zip(&items, &part, level, password, opts.threads, &mut ctx),
        Format::SevenZ => sevenzip::compress_7z(sources, &part, level, password, opts, &excluded, &mut ctx),
        Format::TarZst | Format::Tar | Format::TarGz | Format::TarXz | Format::TarBz2 => libarchive_ffi::write_tar(format, &items, &part, level, opts.threads, &mut ctx),
    };
    match res {
        Ok(()) => {
            if (ctx.cancelled)() { return Err(Cancelled.into()); }
            let archive_bytes = fs::metadata(&part)?.len();
            let path = match volume {
                Some(v) if archive_bytes > v => match split_into_volumes(&part, &final_path, v, ctx.cancelled) {
                    Ok(first) => first,
                    Err(e) => {
                        let _ = fs::remove_file(&part);
                        return if (ctx.cancelled)() { Err(Cancelled.into()) } else { Err(e) };
                    }
                },
                _ => {
                    publish_archive(&part, &final_path).with_context(|| format!("Arşiv kaydedilemedi: {}", final_path.display()))?;
                    final_path.clone()
                }
            };
            ctx.emit(true);
            Ok(CompressStats {
                path,
                files: items.iter().filter(|i| !i.is_dir).count() as u64,
                dirs: items.iter().filter(|i| i.is_dir).count() as u64,
                bytes: total,
                archive_bytes,
            })
        }
        Err(e) => {
            let _ = fs::remove_file(&part);
            if ctx.was_cancelled || (ctx.cancelled)() { Err(Cancelled.into()) } else { Err(e) }
        }
    }
}

/// Publish on the destination volume without overwriting files created during compression.
fn publish_archive(part: &Path, destination: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let part = std::ffi::CString::new(part.as_os_str().as_bytes())?;
        let destination = std::ffi::CString::new(destination.as_os_str().as_bytes())?;
        if unsafe { libc::renamex_np(part.as_ptr(), destination.as_ptr(), libc::RENAME_EXCL) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        fs::hard_link(part, destination)
    }
}

/// A free name for an archive that may be split: neither `x.zip` nor `x.zip.001` exists
/// (`x (2).zip` and so on otherwise).
fn unique_split_path(p: &Path) -> PathBuf {
    let first = |p: &Path| {
        let mut s = p.as_os_str().to_os_string();
        s.push(".001");
        PathBuf::from(s)
    };
    let free = |p: &Path| fs::symlink_metadata(p).is_err() && fs::symlink_metadata(first(p)).is_err();
    if free(p) {
        return p.to_path_buf();
    }
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, ext) = split_name(&name);
    let dir = p.parent().unwrap_or(Path::new(""));
    (2..100_000u32).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|c| free(c)).unwrap_or_else(|| p.to_path_buf())
}

/// Cuts the finished archive `part` into `final.001`, `final.002`, ... of `size` bytes (the
/// last one shorter) and removes `part`. Returns the first part. On failure the parts written
/// so far are removed.
fn split_into_volumes(part: &Path, final_path: &Path, size: u64, cancelled: &dyn Fn() -> bool) -> Result<PathBuf> {
    let name = |n: u32| {
        let mut s = final_path.as_os_str().to_os_string();
        s.push(format!(".{n:03}"));
        PathBuf::from(s)
    };
    let mut written: Vec<PathBuf> = Vec::new();
    let mut run = || -> Result<()> {
        let mut src = File::open(part)?;
        let total = src.metadata()?.len();
        let mut buf = vec![0u8; CHUNK.min(1 << 20)];
        let mut done = 0u64;
        let mut n = 1u32;
        while done < total {
            let path = name(n);
            let mut out = fs::OpenOptions::new().write(true).create_new(true).open(&path).with_context(|| format!("Arşiv kaydedilemedi: {}", path.display()))?;
            written.push(path);
            let mut left = size.min(total - done);
            while left > 0 {
                if cancelled() {
                    bail!("iptal");
                }
                let want = (buf.len() as u64).min(left) as usize;
                src.read_exact(&mut buf[..want])?;
                out.write_all(&buf[..want])?;
                left -= want as u64;
                done += want as u64;
            }
            out.flush()?;
            n += 1;
        }
        Ok(())
    };
    match run() {
        Ok(()) => {
            let _ = fs::remove_file(part);
            Ok(name(1))
        }
        Err(e) => {
            for p in &written {
                let _ = fs::remove_file(p);
            }
            Err(e)
        }
    }
}

fn source_reader(path: &Path) -> io::Result<Box<dyn Read + Send>> {
    #[cfg(unix)]
    if let Ok(target) = fs::read_link(path) {
        use std::os::unix::ffi::OsStrExt;
        return Ok(Box::new(io::Cursor::new(target.as_os_str().as_bytes().to_vec())));
    }
    Ok(Box::new(File::open(path)?))
}

fn feed<'a, 'b>(item: &Item, ctx: &'a mut CompressCtx<'b>) -> Result<Feed<'a, 'b>> {
    ctx.current = item.name.clone();
    ctx.emit(true);
    let file = source_reader(&item.path).with_context(|| format!("Dosya açılamadı: {}", item.path.display()))?;
    Ok(Feed { file, ctx })
}

fn zip_put<W: Write + Seek>(
    zw: &mut zip::ZipWriter<W>,
    item: &Item,
    level: u32,
    password: Option<&str>,
    ctx: &mut CompressCtx,
) -> Result<()> {
    use zip::write::SimpleFileOptions;
    if (ctx.cancelled)() {
        ctx.was_cancelled = true;
        bail!("iptal");
    }
    let method = if level == 0 { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
    let mut opts = SimpleFileOptions::default().compression_method(method);
    if let Some(mode) = item.mode() {
        opts = opts.unix_permissions(mode);
    }
    if level > 0 {
        opts = opts.compression_level(Some(level as i64));
    }
    if let Some(dt) = item.mtime.and_then(timeconv::systemtime_to_local_fields).and_then(|(y, mo, d, h, mi, s)| {
        zip::DateTime::from_date_and_time(y, mo, d, h, mi, s).ok()
    }) {
        opts = opts.last_modified_time(dt);
    }
    if let Some(target) = item.link() {
        zw.add_symlink(item.name.clone(), target.to_string_lossy(), opts)?;
    } else if item.is_dir {
        zw.add_directory(item.name.clone(), opts)?;
    } else {
        opts = opts.large_file(item.size >= 0xFFFF_0000);
        if let Some(pw) = password {
            let opts = opts.with_aes_encryption(zip::AesMode::Aes256, pw);
            zw.start_file(item.name.clone(), opts)?;
        } else {
            zw.start_file(item.name.clone(), opts)?;
        }
        let src = feed(item, ctx)?;
        io::copy(&mut BufReader::with_capacity(CHUNK, src), zw)
            .with_context(|| format!("Eklenemedi: {}", item.path.display()))?;
    }
    Ok(())
}

fn write_zip(items: &[Item], part: &Path, level: u32, password: Option<&str>, threads: Option<u32>, ctx: &mut CompressCtx) -> Result<()> {
    // our parallel writer; a password needs WinZip AES from the zip crate
    if password.is_none() {
        return zipwrite::write(items, part, level, ctx, false, threads);
    }
    let mut zw = zip::ZipWriter::new(BufWriter::with_capacity(CHUNK, File::create(part)?));
    for item in items {
        zip_put(&mut zw, item, level, password, ctx)?;
    }
    zw.finish()?.flush()?;
    Ok(())
}

/// The 7z dictionary sizes a caller may ask for ([`CompressOptions::dict_size`]).
pub const DICT_MIN: u64 = 64 << 10;
pub const DICT_MAX: u64 = 1 << 30;

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    fn ent(path: &str, is_dir: bool) -> ArchiveEntry {
        ArchiveEntry { path: path.into(), size: 1, packed: 0, is_dir, modified_ms: 0, encrypted: false }
    }

    #[test]
    fn smart_extraction_wraps_only_loose_members() {
        // everything under one folder: no wrapper
        let one = [ent("photos/", true), ent("photos/a.jpg", false), ent("photos/sub/b.jpg", false)];
        assert_eq!(single_root(&one).as_deref(), Some("photos"));
        // (no directory entry of its own, back slashes)
        assert_eq!(single_root(&[ent(r"Photos\a.jpg", false), ent(r"photos\b.jpg", false)]).as_deref(), Some("Photos"));
        // loose members, a single file, nothing
        assert_eq!(single_root(&[ent("a.txt", false), ent("b/c.txt", false)]), None);
        assert_eq!(single_root(&[ent("a.txt", false)]), None);
        assert_eq!(single_root(&[]), None);

        let dir = std::env::temp_dir().join(format!("rf-smart-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let arc = dir.join("stuff.tar.gz");
        assert_eq!(smart_dest(&arc, &dir, &one), (dir.clone(), dir.join("photos")));
        assert_eq!(smart_dest(&arc, &dir, &[ent("a.txt", false)]), (dir.clone(), dir.clone()));
        let loose = [ent("a.txt", false), ent("b.txt", false)];
        assert_eq!(smart_dest(&arc, &dir, &loose), (dir.join("stuff"), dir.join("stuff")));
        // the name is taken: a new one
        fs::create_dir_all(dir.join("stuff")).unwrap();
        assert_eq!(smart_dest(&arc, &dir, &loose).0, dir.join("stuff (2)"));
        let _ = fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn device_names_keep_their_data() {
        assert_eq!(windows_safe("NUL"), "NUL_");
        assert_eq!(windows_safe("con.txt"), "con_.txt");
        assert_eq!(windows_safe("COM1.tar.gz"), "COM1_.tar.gz");
        assert_eq!(windows_safe("Console.txt"), "Console.txt");
        assert_eq!(windows_safe("COM10"), "COM10");
        assert_eq!(sanitize("a/AUX/b.txt").unwrap(), Some(PathBuf::from("a/AUX_/b.txt")));
    }
    use std::sync::atomic::{AtomicU32, Ordering};

    static N: AtomicU32 = AtomicU32::new(0);

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rf-archive-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// root/{a.txt, big.bin, sub/b.txt, sub/deep/c.txt, empty/}
    fn make_tree() -> PathBuf {
        let root = tmp("src").join("proje");
        fs::create_dir_all(root.join("sub/deep")).unwrap();
        fs::create_dir_all(root.join("empty")).unwrap();
        fs::write(root.join("a.txt"), b"merhaba dunya").unwrap();
        fs::write(root.join("sub/b.txt"), b"ikinci").unwrap();
        fs::write(root.join("sub/deep/c.txt"), "çğüşiö unicode içerik").unwrap();
        let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(root.join("big.bin"), big).unwrap();
        root
    }

    fn assert_same(a: &Path, b: &Path) {
        for e in fs::read_dir(a).unwrap() {
            let e = e.unwrap();
            let other = b.join(e.file_name());
            assert!(other.exists(), "eksik: {}", other.display());
            if e.path().is_dir() {
                assert_same(&e.path(), &other);
            } else {
                assert_eq!(fs::read(e.path()).unwrap(), fs::read(&other).unwrap(), "{}", other.display());
            }
        }
    }

    #[test]
    fn extracts_only_the_selected_entries() {
        for (format, name) in [(Format::Zip, "s.zip"), (Format::SevenZ, "s.7z"), (Format::TarZst, "s.tar.zst")] {
            let root = make_tree();
            let out = tmp("only");
            let arch = out.join(name);
            compress(&[root.clone()], &arch, format, 5, &mut |_| {}, &|| false).unwrap();

            // one file (case and separators don't matter)
            let dest = out.join("tek");
            let opts = Options { only: vec![r"Proje\SUB\b.txt".into()], ..Default::default() };
            let st = extract_with(&arch, &dest, &opts, &mut |_| {}, &|| false).unwrap();
            assert_eq!(st.files, 1, "{name}");
            assert_eq!(fs::read(dest.join("proje/sub/b.txt")).unwrap(), b"ikinci");
            assert!(!dest.join("proje/a.txt").exists() && !dest.join("proje/big.bin").exists(), "{name}");

            // a folder brings everything under it, nothing else
            let dest = out.join("klasor");
            let opts = Options { only: vec!["proje/sub".into()], ..Default::default() };
            let st = extract_with(&arch, &dest, &opts, &mut |_| {}, &|| false).unwrap();
            assert_eq!(st.files, 2, "{name}");
            assert_same(&root.join("sub"), &dest.join("proje/sub"));
            assert!(!dest.join("proje/a.txt").exists() && !dest.join("proje/empty").exists(), "{name}");
        }
    }

    fn roundtrip(format: Format, name: &str) {
        let root = make_tree();
        let out = tmp("out");
        let arch = out.join(name);
        let mut last = Progress::default();
        let st = compress(&[root.clone()], &arch, format, 5, &mut |p| last = p, &|| false).unwrap();
        assert_eq!(st.path, arch);
        assert_eq!(st.files, 4);
        assert!(st.dirs >= 4); // proje, sub, deep, empty
        assert!(arch.exists() && !out.join(format!("{name}.part")).exists());
        assert_eq!(last.done_bytes, last.total_bytes);

        let listed = list(&arch).unwrap();
        assert!(listed.iter().any(|e| e.path.trim_end_matches('/') == "proje/sub/deep/c.txt" && !e.is_dir), "{listed:?}");
        let big = listed.iter().find(|e| e.path.ends_with("big.bin")).unwrap();
        assert_eq!(big.size, 700_000);

        let dest = smart_extract_dir(&arch);
        assert_eq!(dest.file_name().unwrap().to_string_lossy(), name.split('.').next().unwrap());
        let mut prog = Vec::new();
        let es = extract(&arch, &dest, &mut |p| prog.push(p), &|| false).unwrap();
        assert_eq!(es.files, 4);
        assert_eq!(es.renamed, 0);
        assert!(!prog.is_empty());
        assert_same(&root, &dest.join("proje"));
        assert!(dest.join("proje/empty").is_dir());

        // mtime survives (seconds precision is enough; zip is 2 s)
        let m1 = fs::metadata(root.join("a.txt")).unwrap().modified().unwrap();
        let m2 = fs::metadata(dest.join("proje/a.txt")).unwrap().modified().unwrap();
        let diff = m1.duration_since(m2).or_else(|e| Ok::<_, ()>(e.duration())).unwrap();
        assert!(diff.as_secs() <= 2, "mtime kaydı: {diff:?}");

        // Second extraction into the same dir auto-renames instead of overwriting.
        let es2 = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es2.renamed, 4);
        assert!(dest.join("proje/a (2).txt").exists());
        assert_eq!(fs::read(dest.join("proje/a (2).txt")).unwrap(), b"merhaba dunya");
        assert_eq!(smart_extract_dir(&arch).file_name().unwrap().to_string_lossy(), format!("{} (2)", name.split('.').next().unwrap()));

        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn zip_roundtrip() {
        roundtrip(Format::Zip, "proje.zip");
    }

    #[test]
    fn sevenz_roundtrip() {
        roundtrip(Format::SevenZ, "proje.7z");
    }

    #[test]
    fn tar_zst_roundtrip() {
        roundtrip(Format::TarZst, "proje.tar.zst");
    }

    #[test]
    fn tar_and_tar_gz_roundtrip() {
        roundtrip(Format::Tar, "proje.tar");
        roundtrip(Format::TarGz, "proje.tar.gz");
    }

    #[test]
    fn tar_xz_and_bz2_roundtrip() {
        roundtrip(Format::TarXz, "proje.tar.xz");
        roundtrip(Format::TarBz2, "proje.tar.bz2");
    }

    #[test]
    fn compatibility_mode_filters_metadata_and_keeps_regular_dot_underscore_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("source");
        fs::create_dir(&root).unwrap();
        fs::write(root.join(".DS_Store"), b"Finder metadata").unwrap();
        fs::write(root.join("._sidecar"), [0, 5, 22, 7]).unwrap();
        fs::write(root.join("._ordinary"), b"keep").unwrap();
        fs::write(root.join("cafe\u{301}.txt"), b"keep").unwrap();
        let opts = CompressOptions { windows_names: true, skip_macos_metadata: true, ..Default::default() };
        for format in [Format::Zip, Format::SevenZ, Format::TarXz] {
            let path = root.join(format!("output.{}", format.extension()));
            compress_with(&[root.clone()], &path, format, 5, &opts, &mut |_| {}, &|| false).unwrap();
            let entries = list(&path).unwrap();
            assert!(entries.iter().any(|entry| entry.path.ends_with("/._ordinary")), "{format:?}: {entries:?}");
            assert!(!entries.iter().any(|entry| {
                [".DS_Store", "._sidecar", ".rf-compress-", "archive.part"].iter().any(|s| entry.path.contains(s))
            }));
            if format == Format::Zip {
                assert!(entries.iter().any(|entry| entry.path.ends_with("/café.txt")));
            }
            let nfc = icu_normalizer::ComposingNormalizerBorrowed::new_nfc();
            assert!(entries.iter().any(|entry| nfc.normalize(&entry.path).ends_with("/café.txt")));
        }
        fs::write(root.join("NUL.txt"), b"keep").unwrap();
        let out = temp.path().join("invalid.zip");
        assert!(compress_with(&[root], &out, Format::Zip, 5, &opts, &mut |_| {}, &|| false).is_err());
        assert!(!out.exists());
    }

    #[test]
    fn publishing_archive_never_overwrites_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("new");
        let destination = dir.path().join("existing");
        fs::write(&part, b"new").unwrap();
        fs::write(&destination, b"existing").unwrap();
        assert!(publish_archive(&part, &destination).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"existing");
        assert_eq!(fs::read(&part).unwrap(), b"new");
    }

    /// An archive cut into parts reads back like the whole one; one that fits stays one file.
    #[test]
    fn split_volumes_roundtrip() {
        for (format, name) in [(Format::Zip, "proje.zip"), (Format::SevenZ, "proje.7z")] {
            let root = make_tree();
            let out = tmp("split");
            // (the name is taken by a part of an older set: a new name is used)
            fs::write(out.join(format!("{name}.001")), b"x").unwrap();
            let opts = CompressOptions { volume_size: Some(100_000), dict_size: Some(1 << 20), ..Default::default() };
            let st = compress_with(&[root.clone()], &out.join(name), format, 0, &opts, &mut |_| {}, &|| false).unwrap();
            let first = st.path.clone();
            let fname = first.file_name().unwrap().to_string_lossy().into_owned();
            assert!(fname.starts_with("proje (2).") && fname.ends_with(".001"), "{fname}");
            let parts: Vec<_> = fs::read_dir(&out).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("proje (2).")).collect();
            assert!(parts.len() >= 7, "{} parts", parts.len());
            assert!(parts.iter().all(|e| e.metadata().unwrap().len() <= 100_000));
            assert_eq!(parts.iter().map(|e| e.metadata().unwrap().len()).sum::<u64>(), st.archive_bytes);
            let dest = out.join("back");
            let es = extract(&first, &dest, &mut |_| {}, &|| false).unwrap();
            assert_eq!(es.files, 4);
            assert_same(&root, &dest.join("proje"));

            let big = CompressOptions { volume_size: Some(1 << 30), ..Default::default() };
            let st = compress_with(&[root.clone()], &out.join("tek.zip"), Format::Zip, 5, &big, &mut |_| {}, &|| false).unwrap();
            assert_eq!(st.path, out.join("tek.zip"));
            let _ = fs::remove_dir_all(&out);
            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn zip_slip_rejected() {
        let out = tmp("slip");
        let arch = out.join("kotu.zip");
        {
            let mut zw = zip::ZipWriter::new(File::create(&arch).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            zw.start_file("iyi.txt", o).unwrap();
            zw.write_all(b"ok").unwrap();
            zw.start_file("../evil.txt", o).unwrap();
            zw.write_all(b"pwn").unwrap();
            zw.finish().unwrap();
        }
        let dest = out.join("hedef");
        let err = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap_err();
        assert!(err.to_string().contains("Güvensiz"), "{err}");
        assert!(!out.join("evil.txt").exists());
        assert!(!dest.join("iyi.txt").exists(), "doğrulama yazmadan önce yapılmalı");
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn sanitize_cases() {
        assert!(sanitize("../x").is_err());
        assert!(sanitize("a/../../x").is_err());
        assert!(sanitize("/etc/passwd").is_err());
        assert!(sanitize("C:/Windows/x").is_err());
        assert!(sanitize("a\\..\\b").is_err());
        assert!(sanitize(".. /x").is_err());
        assert!(sanitize("file.txt:stream").is_err());
        assert_eq!(sanitize("./a//b/").unwrap().unwrap(), PathBuf::from("a").join("b"));
        assert_eq!(sanitize("./").unwrap(), None);
    }

    #[test]
    fn cancel_cleans_up() {
        let root = make_tree();
        let out = tmp("cancel");
        let arch = out.join("x.zip");
        let err = compress(&[root.clone()], &arch, Format::Zip, 5, &mut |_| {}, &|| true).unwrap_err();
        assert!(err.downcast_ref::<Cancelled>().is_some());
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn gz_and_tar_gz_read() {
        let out = tmp("gz");
        // single .gz
        let gz = out.join("not.txt.gz");
        {
            let mut e = flate2::write::GzEncoder::new(File::create(&gz).unwrap(), flate2::Compression::default());
            e.write_all(b"gz icerik").unwrap();
            e.finish().unwrap();
        }
        let l = list(&gz).unwrap();
        assert_eq!((l[0].path.as_str(), l[0].size), ("not.txt", 9));
        let dest = out.join("d");
        extract(&gz, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(dest.join("not.txt")).unwrap(), b"gz icerik");

        // tar.gz
        let tgz = out.join("p.tar.gz");
        {
            let k_dir = out.join("k");
            fs::create_dir_all(&k_dir).unwrap();
            fs::write(k_dir.join("x.txt"), b"abc").unwrap();
            compress(&[k_dir], &tgz, Format::TarGz, 5, &mut |_| {}, &|| false).unwrap();
        }
        assert!(list(&tgz).unwrap().iter().any(|e| e.path == "k/x.txt"));
        let dest = smart_extract_dir(&tgz);
        assert_eq!(dest.file_name().unwrap(), "p");
        extract(&tgz, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(dest.join("k/x.txt")).unwrap(), b"abc");
        let _ = fs::remove_dir_all(&out);
    }

    fn pw_opts(p: &str) -> Options {
        Options { password: Some(p.to_string()), ..Default::default() }
    }

    fn is_pw(e: &anyhow::Error, want: PasswordError) -> bool {
        e.downcast_ref::<PasswordError>() == Some(&want)
    }

    fn password_roundtrip(format: Format, name: &str) {
        let root = make_tree();
        let out = tmp("pw");
        let arch = out.join(name);
        let co = CompressOptions { password: Some("gizli-şifre 1".into()), ..Default::default() };
        compress_with(&[root.clone()], &arch, format, 5, &co, &mut |_| {}, &|| false).unwrap();
        assert!(needs_password(&arch).unwrap());

        // no password / wrong password: typed errors, nothing written
        let dest = out.join("d");
        let e = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap_err();
        assert!(is_pw(&e, PasswordError::Required), "{e:?}");
        let e = extract_with(&arch, &dest, &pw_opts("yanlis"), &mut |_| {}, &|| false).unwrap_err();
        assert!(is_pw(&e, PasswordError::Wrong), "{e:?}");
        assert!(!dest.join("proje/a.txt").exists());

        // listing: zip names are public; 7z hides them behind the header encryption
        match format {
            Format::Zip => {
                let l = list(&arch).unwrap();
                assert!(l.iter().any(|e| e.path.ends_with("a.txt")));
                // members are marked encrypted (the list shows a lock); folders are not
                assert!(l.iter().filter(|e| !e.is_dir).all(|e| e.encrypted), "{l:?}");
            }
            _ => {
                let e = list(&arch).unwrap_err();
                assert!(is_pw(&e, PasswordError::Required), "{e:?}");
                let e = list_with(&arch, &pw_opts("yanlis")).unwrap_err();
                assert!(is_pw(&e, PasswordError::Wrong), "{e:?}");
            }
        }
        let l = list_with(&arch, &pw_opts("gizli-şifre 1")).unwrap();
        assert!(l.iter().any(|e| e.path.trim_end_matches('/') == "proje/sub/deep/c.txt"), "{l:?}");

        let es = extract_with(&arch, &dest, &pw_opts("gizli-şifre 1"), &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.files, 4);
        assert_same(&root, &dest.join("proje"));
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn zip_password_roundtrip() {
        password_roundtrip(Format::Zip, "p.zip");
    }

    #[test]
    fn sevenz_password_roundtrip() {
        password_roundtrip(Format::SevenZ, "p.7z");
    }

    #[test]
    fn zip_zipcrypto_read() {
        // Legacy ZipCrypto archive (what older tools write).
        let out = tmp("zc");
        let arch = out.join("z.zip");
        {
            let mut zw = zip::ZipWriter::new(File::create(&arch).unwrap());
            use zip::unstable::write::FileOptionsExt;
            let o = zip::write::SimpleFileOptions::default().with_deprecated_encryption(b"pw").unwrap();
            zw.start_file("x.txt", o).unwrap();
            zw.write_all(b"zipcrypto icerik").unwrap();
            zw.finish().unwrap();
        }
        assert!(needs_password(&arch).unwrap());
        let e = extract(&arch, &out.join("d"), &mut |_| {}, &|| false).unwrap_err();
        assert!(is_pw(&e, PasswordError::Required));
        let e = extract_with(&arch, &out.join("d"), &pw_opts("nope"), &mut |_| {}, &|| false).unwrap_err();
        assert!(is_pw(&e, PasswordError::Wrong), "{e:?}");
        extract_with(&arch, &out.join("d"), &pw_opts("pw"), &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(out.join("d/x.txt")).unwrap(), b"zipcrypto icerik");
        let _ = fs::remove_dir_all(&out);
    }

    /// The password is checked up front (ZIP lists fine without one, so a listing can't tell).
    #[test]
    fn check_password_zip_and_7z() {
        let root = make_tree();
        for (fmt, name) in [(Format::Zip, "c.zip"), (Format::SevenZ, "c.7z")] {
            let out = tmp("chk");
            let arch = out.join(name);
            let co = CompressOptions { password: Some("doğru".into()), ..Default::default() };
            compress_with(&[root.clone()], &arch, fmt, 5, &co, &mut |_| {}, &|| false).unwrap();
            check_password(&arch, &pw_opts("doğru")).unwrap();
            let e = check_password(&arch, &pw_opts("yanlış")).unwrap_err();
            assert!(is_pw(&e, PasswordError::Wrong), "{name}: {e:?}");
            let _ = fs::remove_dir_all(&out);
        }
    }

    #[test]
    fn password_unsupported_for_tar_zst_and_plain_probe() {
        let root = make_tree();
        let out = tmp("pwz");
        let co = CompressOptions { password: Some("x".into()), ..Default::default() };
        let e = compress_with(&[root.clone()], &out.join("a.tar.zst"), Format::TarZst, 5, &co, &mut |_| {}, &|| false).unwrap_err();
        assert!(e.to_string().contains("parolayı desteklemiyor"));
        assert!(!out.join("a.tar.zst").exists());
        compress(&[root.clone()], &out.join("a.7z"), Format::SevenZ, 3, &mut |_| {}, &|| false).unwrap();
        compress(&[root.clone()], &out.join("a.zip"), Format::Zip, 3, &mut |_| {}, &|| false).unwrap();
        assert!(!needs_password(&out.join("a.7z")).unwrap() && !needs_password(&out.join("a.zip")).unwrap());
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    /// Splits `file` into `n` parts `<stem>.001`, `.002`, ... in `dir`; returns the first part.
    fn split_into(file: &Path, dir: &Path, stem: &str, n: usize) -> PathBuf {
        let data = fs::read(file).unwrap();
        let chunk = data.len().div_ceil(n);
        for (i, c) in data.chunks(chunk).enumerate() {
            fs::write(dir.join(format!("{stem}.{:03}", i + 1)), c).unwrap();
        }
        dir.join(format!("{stem}.001"))
    }

    fn split_roundtrip(format: Format, name: &str, split_stem: &str, password: Option<&str>) {
        let root = make_tree();
        let out = tmp("split");
        let arch = out.join(name);
        let co = CompressOptions { password: password.map(str::to_string), ..Default::default() };
        compress_with(&[root.clone()], &arch, format, 0, &co, &mut |_| {}, &|| false).unwrap();
        let parts = out.join("parts");
        fs::create_dir_all(&parts).unwrap();
        let first = split_into(&arch, &parts, split_stem, 3);
        assert_eq!(volume_set(&first).len(), 3);
        assert_eq!(volume_set(&parts.join(format!("{split_stem}.002"))).len(), 3);
        assert!(is_supported(&first), "{first:?}");
        assert!(!is_supported(&parts.join(format!("{split_stem}.002"))));
        let opts = Options { password: password.map(str::to_string), ..Default::default() };
        let l = list_with(&first, &opts).unwrap();
        assert!(l.iter().any(|e| e.path.trim_end_matches('/') == "proje/sub/b.txt"), "{l:?}");
        let dest = out.join("d");
        let es = extract_with(&first, &dest, &opts, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.files, 4);
        assert_same(&root, &dest.join("proje"));
        assert_eq!(needs_password(&first).unwrap(), password.is_some());
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn split_7z_volumes() {
        split_roundtrip(Format::SevenZ, "a.7z", "a.7z", None);
    }

    #[test]
    fn split_zip_volumes() {
        split_roundtrip(Format::Zip, "a.zip", "a.zip", None);
    }

    #[test]
    fn split_name_without_inner_extension_uses_magic() {
        split_roundtrip(Format::SevenZ, "a.7z", "yedek", None);
        split_roundtrip(Format::Zip, "a.zip", "yedek", None);
    }

    #[test]
    fn split_encrypted_volumes() {
        split_roundtrip(Format::SevenZ, "a.7z", "s.7z", Some("pw 1"));
        split_roundtrip(Format::Zip, "a.zip", "s.zip", Some("pw 1"));
    }

    #[test]
    fn split_tar_zst_volumes_and_extract_dir_name() {
        let root = make_tree();
        let out = tmp("splittar");
        let arch = out.join("t.tar.zst");
        compress(&[root.clone()], &arch, Format::TarZst, 3, &mut |_| {}, &|| false).unwrap();
        let first = split_into(&arch, &out, "t.tar.zst", 2);
        assert_eq!(smart_extract_dir(&first).file_name().unwrap().to_string_lossy(), "t");
        let dest = out.join("d");
        assert_eq!(extract(&first, &dest, &mut |_| {}, &|| false).unwrap().files, 4);
        assert_same(&root, &dest.join("proje"));
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn volume_reader_seek_and_read() {
        let out = tmp("vr");
        fs::write(out.join("x.001"), b"0123").unwrap();
        fs::write(out.join("x.002"), b"").unwrap();
        fs::write(out.join("x.003"), b"456789").unwrap();
        let set = volume_set(&out.join("x.001"));
        assert_eq!(set.len(), 3);
        let mut r = volume::VolumeReader::open(&set).unwrap();
        let mut all = Vec::new();
        r.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"0123456789");
        r.seek(SeekFrom::Start(3)).unwrap();
        let mut b = [0u8; 3];
        r.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"345");
        assert_eq!(r.seek(SeekFrom::End(-2)).unwrap(), 8);
        let mut t = Vec::new();
        r.read_to_end(&mut t).unwrap();
        assert_eq!(t, b"89");
        let _ = fs::remove_dir_all(&out);
    }

    // RAR fixtures are generated by the tiny RAR 5 "store" writer in rar::fixture (no UnRAR
    // binary / network needed). Encrypted RAR cannot be generated here, so password handling
    // for RAR is covered only by the error mapping, not by a round trip.
    #[test]
    fn rar_list_extract_single_volume() {
        use rar::fixture::{Item, volume};
        let out = tmp("rar");
        let arch = out.join("proje.rar");
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(
            &arch,
            volume(
                &[
                    Item::Dir("proje"),
                    Item::File("proje/a.txt", b"merhaba rar"),
                    Item::Dir("proje/sub"),
                    Item::File("proje/sub/b\u{15f}.bin", &big),
                ],
                0,
                false,
            ),
        )
        .unwrap();
        assert!(is_supported(&arch));
        assert!(!needs_password(&arch).unwrap());
        let l = list(&arch).unwrap();
        assert_eq!(l.len(), 4, "{l:?}");
        assert!(l.iter().any(|e| e.path == "proje" && e.is_dir));
        let b = l.iter().find(|e| e.path == "proje/sub/b\u{15f}.bin").unwrap();
        assert_eq!((b.size, b.is_dir), (300_000, false));

        let dest = smart_extract_dir(&arch);
        assert_eq!(dest.file_name().unwrap(), "proje");
        let es = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.files, 2);
        assert_eq!(fs::read(dest.join("proje/a.txt")).unwrap(), b"merhaba rar");
        assert_eq!(fs::read(dest.join("proje/sub/b\u{15f}.bin")).unwrap(), big);
        // never overwrite
        let es = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.renamed, 2);
        assert!(dest.join("proje/a (2).txt").exists());
        // cancellation leaves no temp / partial files
        let c = extract(&arch, &out.join("c"), &mut |_| {}, &|| true).unwrap_err();
        assert!(c.downcast_ref::<Cancelled>().is_some(), "{c:?}");
        let _ = fs::remove_dir_all(&out);
    }

    /// Real WinRAR archives (CC0 corpus in rarchive's tests) through our own decoder: contents,
    /// times, and the solid / compressed paths.
    #[test]
    fn rar_winrar_archives_via_rarchive() {
        // third-party (CC0) archives: not in the repository, see rarchive's tests/data/winrar
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/winrar");
        if !corpus.join("testfile.rar5.rar").exists() {
            eprintln!("skipped: tests/data/winrar is not in the repository");
            return;
        }
        // RAR 5 and RAR 3.x (WinRAR's own), plain, solid, with recovery record, locked
        for name in [
            "testfile.rar5.rar",
            "testfile.rar5.solid.cbr",
            "testfile.rar5.rr.cbr",
            "testfile.rar3.solid.rar",
            "testfile.rar3.rr.rar",
            "testfile.rar3.locked.rar",
            "testfile.rar3.av.rar",
        ] {
            let out = tmp("rarw");
            let es = extract(&corpus.join(name), &out, &mut |_| {}, &|| false).unwrap();
            assert!(es.files >= 1, "{name}");
            for e in list(&corpus.join(name)).unwrap() {
                let got = fs::read(out.join(&e.path)).unwrap();
                assert_eq!(got, fs::read(corpus.join(&e.path)).unwrap(), "{name}: {}", e.path);
                assert!(e.modified_ms > 946_684_800_000, "{name}: {} has no time", e.path);
                // the stored time lands on the file
                let mt = fs::metadata(out.join(&e.path)).unwrap().modified().unwrap();
                assert_eq!(mtime_ms(mt) / 1000, e.modified_ms / 1000, "{name}: {}", e.path);
            }
            let _ = fs::remove_dir_all(&out);
        }
    }

    /// Encrypted RAR 4 through rarchive: there is no check value, yet a wrong password is still
    /// refused up front (a small member is decoded to tell) and nothing gets written.
    #[test]
    fn rar4_encrypted_via_rarchive() {
        // made by the rars crate, checked with UnRAR (rarchive's tests/data/rar4/enc.rar)
        let arch = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/rar4-enc.rar");
        let pw = |p: &str| Options { password: Some(p.into()), ..Default::default() };
        assert!(needs_password(&arch).unwrap());
        let e = check_password(&arch, &pw("yanlış")).unwrap_err();
        assert_eq!(e.downcast_ref::<PasswordError>(), Some(&PasswordError::Wrong), "{e:?}");
        let out = tmp("rar4enc");
        let e = extract_with(&arch, &out, &pw("yanlış"), &mut |_| {}, &|| false).unwrap_err();
        assert_eq!(e.downcast_ref::<PasswordError>(), Some(&PasswordError::Wrong), "{e:?}");
        assert!(fs::read_dir(&out).map_or(true, |mut d| d.next().is_none()), "nothing written");
        check_password(&arch, &pw("parola ✓ 123")).unwrap();
        let es = extract_with(&arch, &out, &pw("parola ✓ 123"), &mut |_| {}, &|| false).unwrap();
        assert!(es.files >= 1);
        let _ = fs::remove_dir_all(&out);
    }

    /// Encrypted RAR 5 through rarchive: password asked, checked up front, contents right.
    #[test]
    fn rar_encrypted_via_rarchive() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/generated");
        let pw = |p: &str| Options { password: Some(p.into()), ..Default::default() };
        for name in ["enc-files.rar", "enc-solid-headers.rar"] {
            let arch = corpus.join(name);
            assert!(needs_password(&arch).unwrap(), "{name}");
            let out = tmp("rarenc");
            let e = extract_with(&arch, &out, &Options::default(), &mut |_| {}, &|| false).unwrap_err();
            assert_eq!(e.downcast_ref::<PasswordError>(), Some(&PasswordError::Required), "{name}: {e:?}");
            let e = check_password(&arch, &pw("yanlış")).unwrap_err();
            assert_eq!(e.downcast_ref::<PasswordError>(), Some(&PasswordError::Wrong), "{name}: {e:?}");
            let e = extract_with(&arch, &out, &pw("yanlış"), &mut |_| {}, &|| false).unwrap_err();
            assert_eq!(e.downcast_ref::<PasswordError>(), Some(&PasswordError::Wrong), "{name}: {e:?}");
            assert!(fs::read_dir(&out).map_or(true, |mut d| d.next().is_none()), "{name}: wrote files with a wrong password");
            check_password(&arch, &pw("şifre 123")).unwrap();
            let es = extract_with(&arch, &out, &pw("şifre 123"), &mut |_| {}, &|| false).unwrap();
            assert_eq!(es.files, 3, "{name}");
            for f in ["a.txt", "klasör/b.bin", "klasör/boş.txt"] {
                assert_eq!(fs::read(out.join(f)).unwrap(), fs::read(corpus.join("src").join(f)).unwrap(), "{name}: {f}");
            }
            let _ = fs::remove_dir_all(&out);
        }
    }

    /// Members split across volumes (and an encrypted set) through rarchive, from a middle volume.
    #[test]
    fn rar_split_volumes_via_rarchive() {
        let vols = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/volumes");
        for (open, pw) in [("vol.part2.rar", None), ("vol-solid.r00", None), ("vol-enc.part3.rar", Some("parça şifresi"))] {
            let out = tmp("rarvol");
            let opts = Options { password: pw.map(Into::into), ..Default::default() };
            let es = extract_with(&vols.join(open), &out, &opts, &mut |_| {}, &|| false).unwrap();
            assert_eq!(es.files, 3, "{open}");
            for f in ["gürültü.bin", "metin.txt", "küçük.txt"] {
                assert_eq!(fs::read(out.join(f)).unwrap(), fs::read(vols.join("src").join(f)).unwrap(), "{open}: {f}");
            }
            let _ = fs::remove_dir_all(&out);
        }
    }

    #[test]
    fn rar_multi_volume_part_naming() {
        use rar::fixture::{Item, volume};
        let out = tmp("rarmv");
        fs::write(out.join("m.part1.rar"), volume(&[Item::File("bir.txt", b"1")], 0, true)).unwrap();
        fs::write(out.join("m.part2.rar"), volume(&[Item::File("iki.txt", b"22")], 1, false)).unwrap();
        for open in ["m.part1.rar", "m.part2.rar"] {
            let p = out.join(open);
            assert!(is_supported(&p));
            let names: Vec<String> = list(&p).unwrap().into_iter().map(|e| e.path).collect();
            assert_eq!(names, ["bir.txt", "iki.txt"], "{open}");
        }
        assert_eq!(volume_set(&out.join("m.part2.rar")).len(), 2);
        assert_eq!(smart_extract_dir(&out.join("m.part1.rar")).file_name().unwrap(), "m");
        let dest = out.join("d");
        assert_eq!(extract(&out.join("m.part2.rar"), &dest, &mut |_| {}, &|| false).unwrap().files, 2);
        assert_eq!(fs::read(dest.join("iki.txt")).unwrap(), b"22");
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn rar_old_style_volume_names() {
        use rar::fixture::{Item, volume};
        let out = tmp("rarold");
        fs::write(out.join("o.rar"), volume(&[Item::File("a.txt", b"a")], 0, true)).unwrap();
        fs::write(out.join("o.r00"), volume(&[Item::File("b.txt", b"b")], 1, false)).unwrap();
        assert_eq!(volume_set(&out.join("o.r00")).len(), 2);
        assert_eq!(volume_set(&out.join("o.rar")).len(), 2);
        assert!(is_supported(&out.join("o.r00")));
        let names: Vec<String> = list(&out.join("o.r00")).unwrap().into_iter().map(|e| e.path).collect();
        assert_eq!(names, ["a.txt", "b.txt"]);
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn rar_garbage_is_an_error_not_a_panic() {
        let out = tmp("rarbad");
        fs::write(out.join("kotu.rar"), b"bu bir rar degil").unwrap();
        assert!(list(&out.join("kotu.rar")).is_err());
        let e = extract(&out.join("kotu.rar"), &out.join("d"), &mut |_| {}, &|| false).unwrap_err();
        assert!(e.to_string().contains("arşiv değil"), "{e}");
        let _ = fs::remove_dir_all(&out);
    }

    /// What can't be opened says why, in the user's words, and writes nothing.
    #[test]
    fn rar_refusals_explain_themselves() {
        let out = tmp("rarwhy");
        // a set with its last part missing
        let vols = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/volumes");
        for f in ["vol.part1.rar", "vol.part2.rar"] {
            fs::copy(vols.join(f), out.join(f)).unwrap();
        }
        let dest = out.join("d");
        let e = extract(&out.join("vol.part1.rar"), &dest, &mut |_| {}, &|| false).unwrap_err();
        assert!(e.to_string().contains("parçası eksik"), "{e}");
        assert!(!dest.exists() || fs::read_dir(&dest).unwrap().next().is_none(), "nothing written");
        // the names still list
        assert!(!list(&out.join("vol.part1.rar")).unwrap().is_empty());

        // RAR 1.3 / 1.4 (signature "RE~^")
        let mut old = b"RE~^".to_vec();
        old.extend_from_slice(&[0u8; 64]);
        fs::write(out.join("eski.rar"), &old).unwrap();
        let e = extract(&out.join("eski.rar"), &out.join("d2"), &mut |_| {}, &|| false).unwrap_err();
        assert!(e.to_string().contains("RAR 1.3/1.4"), "{e}");
        let _ = fs::remove_dir_all(&out);
    }

    /// Builds a tiny ISO with hadris-iso's writer (dev-dependency only).
    fn make_iso(path: &Path, joliet: bool, rock_ridge: bool) -> Vec<u8> {
        use hadris_fs::{Content, Node, Tree};
        use hadris_iso::{IsoId, IsoOptions};
        let big: Vec<u8> = (0..100_000u32).map(|i| (i % 253) as u8).collect();
        let mut tree = Tree::new();
        tree.insert("readme.txt", Node::file(Content::bytes("merhaba iso"))).unwrap();
        tree.insert("docs/big.bin", Node::file(Content::bytes(big.clone()))).unwrap();
        tree.insert("docs/T\u{fc}rk\u{e7}e uzun dosya ad\u{131}.txt", Node::file(Content::bytes("uzun ad"))).unwrap();
        tree.insert("bos", Node::dir()).unwrap();
        tree.insert("a/b/c/derin.txt", Node::file(Content::bytes("derin"))).unwrap();
        let mut o = IsoOptions::default().with_id(IsoId::Volume, "TEST");
        if joliet {
            o = o.with_joliet();
        }
        if rock_ridge {
            o = o.with_rock_ridge();
        }
        let file = fs::File::options().read(true).write(true).create(true).truncate(true).open(path).unwrap();
        hadris_iso::sync::write(hadris_storage::host::FileDevice::new(file).unwrap(), &tree, &o).unwrap();
        big
    }

    fn check_iso(first: &Path, big: &[u8], long_names: bool) {
        let l = list(first).unwrap();
        let find = |n: &str| l.iter().find(|e| e.path.eq_ignore_ascii_case(n));
        assert!(find("docs").is_some_and(|e| e.is_dir), "{l:?}");
        assert!(find("bos").is_some_and(|e| e.is_dir), "{l:?}");
        assert_eq!(find("docs/big.bin").map(|e| (e.size, e.is_dir)), Some((100_000, false)), "{l:?}");
        assert!(find("a/b/c/derin.txt").is_some(), "{l:?}");
        let long = "docs/T\u{fc}rk\u{e7}e uzun dosya ad\u{131}.txt";
        assert_eq!(find(long).is_some(), long_names, "{l:?}");
        assert!(l.iter().all(|e| !e.path.contains(';')), "{l:?}");

        let out = first.parent().unwrap().join("cikti");
        let es = extract(first, &out, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.files, if long_names { 4 } else { 3 + 1 });
        let docs = fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_lowercase()).collect::<Vec<_>>();
        assert!(docs.contains(&"docs".to_string()), "{docs:?}");
        let docs_dir = fs::read_dir(&out).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_string_lossy().eq_ignore_ascii_case("docs")).unwrap();
        let bigf = fs::read_dir(&docs_dir).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_string_lossy().eq_ignore_ascii_case("big.bin")).unwrap();
        assert_eq!(fs::read(bigf).unwrap(), big);
        // never overwrite
        let es2 = extract(first, &out, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es2.renamed, es.files);
    }

    #[test]
    fn iso_joliet_and_rock_ridge_and_primary() {
        for (joliet, rr, long) in [(true, false, true), (true, true, true), (false, false, false)] {
            let out = tmp("iso");
            let iso = out.join("disk.iso");
            let big = make_iso(&iso, joliet, rr);
            assert!(is_supported(&iso));
            check_iso(&iso, &big, long);
            if joliet && !rr {
                // exact long Unicode name survives
                let l = list(&iso).unwrap();
                assert!(l.iter().any(|e| e.path == "docs/T\u{fc}rk\u{e7}e uzun dosya ad\u{131}.txt"), "{l:?}");
            }
            let _ = fs::remove_dir_all(&out);
        }
    }

    #[test]
    fn iso_split_volumes() {
        let out = tmp("isosplit");
        let iso = out.join("disk.iso");
        let big = make_iso(&iso, true, false);
        let parts = out.join("p");
        fs::create_dir_all(&parts).unwrap();
        let first = split_into(&iso, &parts, "disk.iso", 3);
        check_iso(&first, &big, true);
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn udf_only_image_in_iso_file() {
        use hadris_fs::{Content, Node, Tree};
        use hadris_udf::{UdfId, UdfOptions};
        let out = tmp("udf");
        let mut tree = Tree::new();
        tree.insert("Windows Kurulum/sources/install.wim", Node::file(Content::bytes(vec![9u8; 50_000]))).unwrap();
        tree.insert("T\u{fc}rk\u{e7}e.txt", Node::file(Content::bytes("udf"))).unwrap();
        let o = UdfOptions::default().with_id(UdfId::Volume, "UDFTEST");
        let file = fs::File::options().read(true).write(true).create(true).truncate(true).open(out.join("w.iso")).unwrap();
        hadris_udf::sync::write(hadris_storage::host::FileDevice::new(file).unwrap(), &tree, &o).unwrap();
        let l = list(&out.join("w.iso")).unwrap();
        assert!(l.iter().any(|e| e.path == "Windows Kurulum/sources/install.wim" && e.size == 50_000), "{l:?}");
        assert!(l.iter().any(|e| e.path == "T\u{fc}rk\u{e7}e.txt"), "{l:?}");
        let es = extract(&out.join("w.iso"), &out.join("d"), &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.files, 2);
        assert_eq!(fs::read(out.join("d/Windows Kurulum/sources/install.wim")).unwrap(), vec![9u8; 50_000]);
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn iso_garbage_is_an_error() {
        let out = tmp("isobad");
        fs::write(out.join("x.iso"), vec![7u8; 100_000]).unwrap();
        assert!(list(&out.join("x.iso")).is_err());
        let _ = fs::remove_dir_all(&out);
    }

    // ------------------------------------------------------------ editing

    fn make_tar_variant(path: &Path, kind_str: &str, root: &Path) {
        let items = collect(&[root.to_path_buf()], &[]).unwrap();
        let kind = match kind_str {
            "tar" => Kind::Tar,
            "tar.gz" => Kind::TarGz,
            "tar.xz" => Kind::TarXz,
            "tar.bz2" => Kind::TarBz2,
            _ => unreachable!(),
        };
        let f = BufWriter::new(File::create(path).unwrap());
        let mut iter = items.iter().map(|item| {
            Ok(libarchive_ffi::TarWriteEntry {
                name: item.name.clone(),
                is_dir: item.is_dir,
                size: item.size,
                mtime: item.mtime,
                mode: item.mode(),
                symlink: item.link().map(|l| l.to_string_lossy().into_owned()),
                reader: if item.is_dir || item.link().is_some() {
                    None
                } else {
                    Some(Box::new(File::open(&item.path)?))
                },
            })
        });
        let mut w = libarchive_ffi::write_tar_kind(kind, &mut iter, f, 5).unwrap();
        w.flush().unwrap();
    }

    fn paths_of(arch: &Path, opts: &Options) -> Vec<String> {
        let mut v: Vec<String> =
            list_with(arch, opts).unwrap().into_iter().map(|e| e.path.trim_end_matches('/').to_string()).collect();
        v.sort();
        v
    }

    /// Creates an archive from the sample tree (plus an empty file), then exercises add / delete.
    fn edit_roundtrip(name: &str, make: &dyn Fn(&Path, &Path), opts: &Options) {
        let root = make_tree();
        fs::write(root.join("sifir.txt"), b"").unwrap();
        let out = tmp("edit");
        let arch = out.join(name);
        make(&arch, &root);
        assert!(is_editable(&arch), "{name}");
        let before = paths_of(&arch, opts);

        // sources: folder "ek" (x.txt, a.txt), file "b.txt" (collides with proje/sub/b.txt)
        let src = tmp("editsrc");
        fs::create_dir_all(src.join("ek")).unwrap();
        fs::write(src.join("ek/x.txt"), "yeni x").unwrap();
        fs::write(src.join("ek/a.txt"), "yeni a").unwrap();
        fs::write(src.join("b.txt"), "yeni b").unwrap();

        // 1. add into a sub folder; collision gets "(2)"
        let st = add(&arch, &[src.join("ek"), src.join("b.txt")], "proje/sub", opts, &mut |_| {}, &|| false).unwrap();
        assert_eq!((st.added_files, st.added_dirs, st.renamed), (3, 1, 1), "{st:?}");
        let after = paths_of(&arch, opts);
        for want in ["proje/sub/ek", "proje/sub/ek/x.txt", "proje/sub/ek/a.txt", "proje/sub/b (2).txt", "proje/sub/b.txt", "proje/a.txt", "proje/sifir.txt"] {
            assert!(after.iter().any(|p| p == want), "{name}: {want} yok: {after:?}");
        }
        assert_eq!(after.len(), before.len() + 4, "{name}");
        assert!(!out.join(format!("{name}.part")).exists());

        // 2. adding the same folder again renames the folder, not the files
        let st = add(&arch, &[src.join("ek")], "proje/sub", opts, &mut |_| {}, &|| false).unwrap();
        assert_eq!(st.renamed, 1);
        assert!(paths_of(&arch, opts).iter().any(|p| p == "proje/sub/ek (2)/x.txt"));

        // 3. add at the root
        add(&arch, &[src.join("b.txt")], "", opts, &mut |_| {}, &|| false).unwrap();
        assert!(paths_of(&arch, opts).iter().any(|p| p == "b.txt"));

        // 4. content survives the rewrite
        let dest = out.join("d1");
        extract_with(&arch, &dest, opts, &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(dest.join("proje/sub/ek/x.txt")).unwrap(), b"yeni x");
        assert_eq!(fs::read(dest.join("proje/sub/b (2).txt")).unwrap(), b"yeni b");
        assert_eq!(fs::read(dest.join("proje/sub/b.txt")).unwrap(), b"ikinci");
        assert_eq!(fs::read(dest.join("proje/big.bin")).unwrap(), fs::read(root.join("big.bin")).unwrap());
        assert_eq!(fs::read(dest.join("proje/sifir.txt")).unwrap(), b"");
        assert_eq!(fs::read(dest.join("proje/sub/deep/c.txt")).unwrap(), "çğüşiö unicode içerik".as_bytes());
        assert!(dest.join("proje/empty").is_dir());

        // 5. delete a folder (everything below) and a file
        let bytes_before = fs::read(&arch).unwrap();
        let st = delete(&arch, &["proje/sub".into(), "proje/a.txt".into()], opts, &mut |_| {}, &|| false).unwrap();
        assert!(st.removed >= 6, "{name}: {st:?}");
        let left = paths_of(&arch, opts);
        assert!(!left.iter().any(|p| p.starts_with("proje/sub") || p == "proje/a.txt"), "{name}: {left:?}");
        assert!(left.iter().any(|p| p == "proje/big.bin") && left.iter().any(|p| p == "b.txt"), "{name}: {left:?}");
        let dest = out.join("d2");
        extract_with(&arch, &dest, opts, &mut |_| {}, &|| false).unwrap();
        assert!(!dest.join("proje/sub").exists() && !dest.join("proje/a.txt").exists());
        assert_eq!(fs::read(dest.join("proje/big.bin")).unwrap().len(), 700_000);
        assert_ne!(fs::read(&arch).unwrap(), bytes_before);

        // 6. nothing matches: archive untouched, no .part
        let same = fs::read(&arch).unwrap();
        let st = delete(&arch, &["yok/boyle/bir/yol".into()], opts, &mut |_| {}, &|| false).unwrap();
        assert_eq!(st.removed, 0);
        assert_eq!(fs::read(&arch).unwrap(), same);

        // 7. cancellation keeps the original and leaves no .part
        let e = add(&arch, &[src.join("ek")], "", opts, &mut |_| {}, &|| true).unwrap_err();
        assert!(e.downcast_ref::<Cancelled>().is_some(), "{name}: {e:?}");
        let e = delete(&arch, &["proje".into()], opts, &mut |_| {}, &|| true).unwrap_err();
        assert!(e.downcast_ref::<Cancelled>().is_some(), "{name}: {e:?}");
        assert_eq!(fs::read(&arch).unwrap(), same);
        assert!(!out.join(format!("{name}.part")).exists());
        assert_eq!(fs::read_dir(&out).unwrap().filter(|e| e.as_ref().unwrap().path().is_file()).count(), 1);

        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&out);
    }

    fn make_with(format: Format) -> impl Fn(&Path, &Path) {
        move |arch, root| {
            compress(&[root.to_path_buf()], arch, format, 3, &mut |_| {}, &|| false).unwrap();
        }
    }

    #[test]
    fn edit_zip() {
        edit_roundtrip("e.zip", &make_with(Format::Zip), &Options::default());
    }

    #[test]
    fn edit_7z() {
        edit_roundtrip("e.7z", &make_with(Format::SevenZ), &Options::default());
    }

    #[test]
    fn edit_tar_zst() {
        edit_roundtrip("e.tar.zst", &make_with(Format::TarZst), &Options::default());
    }

    /// tar.bz2 (we don't create it in UI): made here via libarchive, then the same
    /// list / extract / add / delete round trip as the others.
    #[test]
    fn edit_tar_bz2() {
        edit_roundtrip("e.tar.bz2", &|arch, root| make_tar_variant(arch, "tar.bz2", root), &Options::default());
    }

    #[test]
    fn single_bz2_file() {
        let d = tmp("bz2one");
        let raw_file = d.join("not defteri.txt");
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 97) as u8).collect();
        fs::write(&raw_file, &data).unwrap();
        let arch = d.join("not defteri.txt.bz2");
        let st = std::process::Command::new("/usr/bin/bzip2").arg("-k").arg(&raw_file).status().unwrap();
        assert!(st.success());
        assert!(is_supported(&arch));
        let out = d.join("çıktı");
        extract(&arch, &out, &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(out.join("not defteri.txt")).unwrap(), data);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn edit_tar_family() {
        for (name, kind) in [("e.tar", "tar"), ("e.tar.gz", "tar.gz"), ("e.tar.xz", "tar.xz")] {
            edit_roundtrip(name, &|arch, root| make_tar_variant(arch, kind, root), &Options::default());
        }
    }

    #[test]
    fn edit_encrypted_archives_keep_protection() {
        let pw = Options { password: Some("edit-pw".into()), ..Default::default() };
        for (name, format) in [("p.zip", Format::Zip), ("p.7z", Format::SevenZ)] {
            let co = CompressOptions { password: Some("edit-pw".into()), ..Default::default() };
            edit_roundtrip(name, &|arch, root| {
                compress_with(&[root.to_path_buf()], arch, format, 3, &co, &mut |_| {}, &|| false).unwrap();
            }, &pw);

            // protection state survives an edit; wrong password leaves the archive alone
            let root = make_tree();
            let out = tmp("editpw");
            let arch = out.join(name);
            compress_with(&[root.clone()], &arch, format, 3, &co, &mut |_| {}, &|| false).unwrap();
            let src = out.join("n.txt");
            fs::write(&src, "gizli ek").unwrap();
            let orig = fs::read(&arch).unwrap();
            let bad = Options { password: Some("yanlis".into()), ..Default::default() };
            if format == Format::SevenZ {
                let e = add(&arch, &[src.clone()], "", &bad, &mut |_| {}, &|| false).unwrap_err();
                assert!(is_pw(&e, PasswordError::Wrong), "{e:?}");
                let e = add(&arch, &[src.clone()], "", &Options::default(), &mut |_| {}, &|| false).unwrap_err();
                assert!(is_pw(&e, PasswordError::Required), "{e:?}");
                assert_eq!(fs::read(&arch).unwrap(), orig);
            }
            add(&arch, &[src.clone()], "proje", &pw, &mut |_| {}, &|| false).unwrap();
            assert!(needs_password(&arch).unwrap(), "{name}");
            let dest = out.join("d");
            let e = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap_err();
            assert!(is_pw(&e, PasswordError::Required), "{name}: {e:?}");
            extract_with(&arch, &dest, &pw, &mut |_| {}, &|| false).unwrap();
            assert_eq!(fs::read(dest.join("proje/n.txt")).unwrap(), b"gizli ek");
            assert_eq!(fs::read(dest.join("proje/a.txt")).unwrap(), b"merhaba dunya");
            let _ = fs::remove_dir_all(root.parent().unwrap());
            let _ = fs::remove_dir_all(&out);
        }
    }

    #[test]
    fn edit_unprotected_archive_stays_unprotected() {
        let root = make_tree();
        let out = tmp("editnopw");
        let pw = Options { password: Some("x".into()), ..Default::default() };
        for (name, format) in [("a.zip", Format::Zip), ("a.7z", Format::SevenZ)] {
            let arch = out.join(name);
            compress(&[root.clone()], &arch, format, 3, &mut |_| {}, &|| false).unwrap();
            add(&arch, &[root.join("a.txt")], "", &pw, &mut |_| {}, &|| false).unwrap();
            assert!(!needs_password(&arch).unwrap(), "{name}");
        }
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn edit_rejects_unsupported_formats() {
        let out = tmp("editno");
        let gz = out.join("not.txt.gz");
        {
            let mut e = flate2::write::GzEncoder::new(File::create(&gz).unwrap(), flate2::Compression::default());
            e.write_all(b"x").unwrap();
            e.finish().unwrap();
        }
        fs::write(out.join("r.rar"), rar::fixture::volume(&[rar::fixture::Item::File("a", b"a")], 0, false)).unwrap();
        fs::write(out.join("d.iso"), b"x").unwrap();
        fs::write(out.join("s.zip.001"), b"PK\x03\x04").unwrap();
        let src = out.join("n.txt");
        fs::write(&src, "x").unwrap();
        for f in ["not.txt.gz", "r.rar", "d.iso", "s.zip.001", "yok.docx"] {
            let p = out.join(f);
            assert!(!is_editable(&p), "{f}");
            let e = add(&p, &[src.clone()], "", &Options::default(), &mut |_| {}, &|| false).unwrap_err();
            assert!(e.to_string().contains("düzenlenemez"), "{f}: {e}");
            let e = delete(&p, &["a".into()], &Options::default(), &mut |_| {}, &|| false).unwrap_err();
            assert!(e.to_string().contains("düzenlenemez"), "{f}: {e}");
        }
        assert!(is_editable(Path::new("x.zip")) && is_editable(Path::new("x.TAR.XZ")) && is_editable(Path::new("x.7z")));
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn edit_never_adds_archive_to_itself() {
        let root = make_tree();
        let arch = root.join("kendi.zip");
        compress(&[root.join("a.txt")], &arch, Format::Zip, 3, &mut |_| {}, &|| false).unwrap();
        // adding the folder that contains the archive must skip the archive itself
        add(&arch, &[root.clone()], "", &Options::default(), &mut |_| {}, &|| false).unwrap();
        let l = paths_of(&arch, &Options::default());
        assert!(!l.iter().any(|p| p.ends_with("kendi.zip")), "{l:?}");
        assert!(l.iter().any(|p| p == "proje/sub/b.txt"), "{l:?}");
        let _ = fs::remove_dir_all(root.parent().unwrap());
    }

    #[test]
    fn formats_listed() {
        assert!(formats().contains(&"7z") && formats().contains(&"tar.zst"));
        assert!(is_supported(Path::new("a.TAR.GZ")) && !is_supported(Path::new("a.docx")));
    }
}
