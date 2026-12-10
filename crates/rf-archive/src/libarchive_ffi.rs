//! Safe Rust FFI wrapper around macOS system `/usr/lib/libarchive.2.dylib`.
//!
//! Used for streaming TAR-family archives (`.tar`, `.tar.gz`, `.tar.xz`, `.tar.bz2`, and
//! `.tar.zst` via `zstd` callback bridge), as well as UNIX archive formats (`cpio`, `ar`/`deb`,
//! `xar`). All extraction goes through `rf-archive`'s own path sanitizer, `ParWriter`, and
//! `Extractor` rather than `archive_write_disk`.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};

use super::{
    ArchiveEntry, CHUNK, CompressCtx, ExtractStats, Extractor, Format, Item, Kind, Only, Progress,
    mtime_ms, parwrite, restore_links, safe_destination, sanitize, tar_mtime, zstd_level,
};

#[repr(C)]
struct Archive {
    _private: [u8; 0],
}

#[repr(C)]
struct ArchiveEntryRaw {
    _private: [u8; 0],
}

const ARCHIVE_EOF: c_int = 1;
const ARCHIVE_OK: c_int = 0;
const ARCHIVE_RETRY: c_int = -10;
const ARCHIVE_WARN: c_int = -20;

const AE_IFMT: u32 = 0o170000;
const AE_IFREG: u32 = 0o100000;
const AE_IFLNK: u32 = 0o120000;
const AE_IFDIR: u32 = 0o040000;

type ReadOpenCb = unsafe extern "C" fn(*mut Archive, *mut c_void) -> c_int;
type ReadDataCb = unsafe extern "C" fn(*mut Archive, *mut c_void, *mut *const c_void) -> isize;
type CloseCb = unsafe extern "C" fn(*mut Archive, *mut c_void) -> c_int;
type WriteDataCb = unsafe extern "C" fn(*mut Archive, *mut c_void, *const c_void, usize) -> isize;

unsafe extern "C" {
    fn archive_read_new() -> *mut Archive;
    fn archive_read_support_filter_all(a: *mut Archive) -> c_int;
    fn archive_read_support_format_all(a: *mut Archive) -> c_int;
    fn archive_read_support_format_raw(a: *mut Archive) -> c_int;
    fn archive_read_set_format_option(a: *mut Archive, module: *const c_char, option: *const c_char, value: *const c_char) -> c_int;
    fn archive_read_open(
        a: *mut Archive,
        client_data: *mut c_void,
        open_cb: Option<ReadOpenCb>,
        read_cb: ReadDataCb,
        close_cb: Option<CloseCb>,
    ) -> c_int;
    fn archive_read_next_header(a: *mut Archive, entry: *mut *mut ArchiveEntryRaw) -> c_int;
    fn archive_read_data(a: *mut Archive, buff: *mut c_void, len: usize) -> isize;
    fn archive_read_data_skip(a: *mut Archive) -> c_int;
    fn archive_read_free(a: *mut Archive) -> c_int;

    fn archive_write_new() -> *mut Archive;
    fn archive_write_add_filter_none(a: *mut Archive) -> c_int;
    fn archive_write_add_filter_gzip(a: *mut Archive) -> c_int;
    fn archive_write_add_filter_xz(a: *mut Archive) -> c_int;
    fn archive_write_add_filter_bzip2(a: *mut Archive) -> c_int;
    fn archive_write_set_format_pax_restricted(a: *mut Archive) -> c_int;
    fn archive_write_set_options(a: *mut Archive, opts: *const c_char) -> c_int;
    fn archive_write_open(
        a: *mut Archive,
        client_data: *mut c_void,
        open_cb: Option<ReadOpenCb>,
        write_cb: WriteDataCb,
        close_cb: Option<CloseCb>,
    ) -> c_int;
    fn archive_write_header(a: *mut Archive, entry: *mut ArchiveEntryRaw) -> c_int;
    fn archive_write_data(a: *mut Archive, data: *const c_void, len: usize) -> isize;
    fn archive_write_finish_entry(a: *mut Archive) -> c_int;
    fn archive_write_close(a: *mut Archive) -> c_int;
    fn archive_write_free(a: *mut Archive) -> c_int;

    fn archive_entry_new() -> *mut ArchiveEntryRaw;
    fn archive_entry_free(entry: *mut ArchiveEntryRaw);
    fn archive_entry_pathname_utf8(entry: *mut ArchiveEntryRaw) -> *const c_char;
    fn archive_entry_pathname(entry: *mut ArchiveEntryRaw) -> *const c_char;
    fn archive_entry_size(entry: *mut ArchiveEntryRaw) -> i64;
    fn archive_entry_filetype(entry: *mut ArchiveEntryRaw) -> libc::mode_t;
    fn archive_entry_perm(entry: *mut ArchiveEntryRaw) -> libc::mode_t;
    fn archive_entry_mtime(entry: *mut ArchiveEntryRaw) -> libc::time_t;
    fn archive_entry_symlink_utf8(entry: *mut ArchiveEntryRaw) -> *const c_char;
    fn archive_entry_symlink(entry: *mut ArchiveEntryRaw) -> *const c_char;

    fn archive_entry_set_pathname(entry: *mut ArchiveEntryRaw, name: *const c_char);
    fn archive_entry_set_pathname_utf8(entry: *mut ArchiveEntryRaw, name: *const c_char);
    fn archive_entry_set_size(entry: *mut ArchiveEntryRaw, size: i64);
    fn archive_entry_set_filetype(entry: *mut ArchiveEntryRaw, ft: c_int);
    fn archive_entry_set_perm(entry: *mut ArchiveEntryRaw, perm: libc::mode_t);
    fn archive_entry_set_mtime(entry: *mut ArchiveEntryRaw, t: libc::time_t, ns: libc::c_long);
    fn archive_entry_set_symlink(entry: *mut ArchiveEntryRaw, link: *const c_char);

    fn archive_error_string(a: *mut Archive) -> *const c_char;
    fn archive_set_error(a: *mut Archive, err: c_int, fmt: *const c_char, ...);
}

fn err_str(a: *mut Archive) -> String {
    if a.is_null() {
        return "libarchive null handle".into();
    }
    let p = unsafe { archive_error_string(a) };
    if p.is_null() {
        "libarchive bilinmeyen hata".into()
    } else {
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

fn check_rc(a: *mut Archive, rc: c_int, ctx: &str) -> Result<()> {
    if rc == ARCHIVE_OK || rc == ARCHIVE_WARN {
        Ok(())
    } else {
        Err(anyhow!("{ctx}: {}", err_str(a)))
    }
}

struct ReadGuard(*mut Archive);
impl Drop for ReadGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                archive_read_free(self.0);
            }
        }
    }
}

struct WriteGuard(*mut Archive);
impl Drop for WriteGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                archive_write_free(self.0);
            }
        }
    }
}

struct EntryGuard(*mut ArchiveEntryRaw);
impl Drop for EntryGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                archive_entry_free(self.0);
            }
        }
    }
}

struct ReadStreamState {
    reader: Box<dyn Read>,
    buf: Vec<u8>,
    io_err: Option<io::Error>,
}

unsafe extern "C" fn read_cb(
    a: *mut Archive,
    client_data: *mut c_void,
    buff: *mut *const c_void,
) -> isize {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let st = unsafe { &mut *(client_data as *mut ReadStreamState) };
        match st.reader.read(&mut st.buf) {
            Ok(0) => {
                unsafe { *buff = ptr::null() };
                0
            }
            Ok(n) => {
                unsafe { *buff = st.buf.as_ptr() as *const c_void };
                n as isize
            }
            Err(e) => {
                let msg = CString::new(e.to_string()).unwrap_or_else(|_| CString::new("I/O error").unwrap());
                unsafe { archive_set_error(a, e.raw_os_error().unwrap_or(libc::EIO), c"%s".as_ptr(), msg.as_ptr()) };
                st.io_err = Some(e);
                -1
            }
        }
    }));
    res.unwrap_or(-1)
}

struct WriteStreamState<W: Write> {
    writer: W,
    io_err: Option<io::Error>,
}

struct WriteSession<W: Write> {
    // Field order is critical: `guard` MUST be dropped before `state` so `archive_write_free`
    // never invokes `write_cb` after `state` is freed.
    guard: WriteGuard,
    state: Box<WriteStreamState<W>>,
}

impl<W: Write> WriteSession<W> {
    fn open(guard: WriteGuard, writer: W) -> Result<Self> {
        let mut session = Self {
            guard,
            state: Box::new(WriteStreamState { writer, io_err: None }),
        };
        let rc = unsafe {
            archive_write_open(
                session.guard.0,
                (&mut *session.state as *mut WriteStreamState<W>) as *mut c_void,
                None,
                write_cb::<W>,
                None,
            )
        };
        check_rc(session.guard.0, rc, "Arşiv yazımı başlatılamadı")?;
        Ok(session)
    }

    fn close(self) -> Result<W> {
        let a = self.guard.0;
        let rc = unsafe { archive_write_close(a) };
        check_rc(a, rc, "Arşiv kapatılamadı")?;
        drop(self.guard);
        Ok(self.state.writer)
    }
}

unsafe extern "C" fn write_cb<W: Write>(
    a: *mut Archive,
    client_data: *mut c_void,
    buff: *const c_void,
    len: usize,
) -> isize {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let st = unsafe { &mut *(client_data as *mut WriteStreamState<W>) };
        if len == 0 {
            return 0;
        }
        let slice = unsafe { std::slice::from_raw_parts(buff as *const u8, len) };
        match st.writer.write_all(slice) {
            Ok(()) => len as isize,
            Err(e) => {
                let msg = CString::new(e.to_string()).unwrap_or_else(|_| CString::new("write error").unwrap());
                unsafe { archive_set_error(a, e.raw_os_error().unwrap_or(libc::EIO), c"%s".as_ptr(), msg.as_ptr()) };
                st.io_err = Some(e);
                -1
            }
        }
    }));
    res.unwrap_or(-1)
}

fn entry_path(e: *mut ArchiveEntryRaw) -> String {
    unsafe {
        let p = archive_entry_pathname_utf8(e);
        let p = if p.is_null() { archive_entry_pathname(e) } else { p };
        if p.is_null() {
            String::new()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        }
    }
}

fn entry_symlink(e: *mut ArchiveEntryRaw) -> Option<String> {
    unsafe {
        let p = archive_entry_symlink_utf8(e);
        let p = if p.is_null() { archive_entry_symlink(e) } else { p };
        if p.is_null() {
            None
        } else {
            Some(CStr::from_ptr(p).to_string_lossy().into_owned())
        }
    }
}

fn open_read_archive(reader: Box<dyn Read>, raw_format: bool) -> Result<(ReadGuard, Box<ReadStreamState>)> {
    let a = unsafe { archive_read_new() };
    if a.is_null() {
        bail!("libarchive okuyucu oluşturulamadı");
    }
    let guard = ReadGuard(a);
    unsafe {
        check_rc(a, archive_read_support_filter_all(a), "libarchive filtre")?;
        if raw_format {
            check_rc(a, archive_read_support_format_raw(a), "libarchive ham biçim")?;
        } else {
            check_rc(a, archive_read_support_format_all(a), "libarchive biçim")?;
            // Keep literal ._* members. libarchive's mac-ext reader otherwise consumes
            // them as AppleDouble metadata, even when they are ordinary files.
            let _ = archive_read_set_format_option(a, c"tar".as_ptr(), c"mac-ext".as_ptr(), ptr::null());
        }
    }
    let mut state = Box::new(ReadStreamState { reader, buf: vec![0u8; CHUNK], io_err: None });
    let rc = unsafe {
        archive_read_open(
            a,
            (&mut *state as *mut ReadStreamState) as *mut c_void,
            None,
            read_cb,
            None,
        )
    };
    check_rc(a, rc, "Arşiv açılamadı")?;
    Ok((guard, state))
}

/// Lists entries of any libarchive-supported stream (`.tar`, `.tar.gz`, `.tar.zst`, `.tar.xz`,
/// `.tar.bz2`, `.cpio`, `.deb`, `.xar`, `.rpm`).
pub(crate) fn list_archive(reader: Box<dyn Read>) -> Result<Vec<ArchiveEntry>> {
    let (guard, _state) = open_read_archive(reader, false)?;
    let mut out = Vec::new();
    let mut entry: *mut ArchiveEntryRaw = ptr::null_mut();
    loop {
        let rc = unsafe { archive_read_next_header(guard.0, &mut entry) };
        if rc == ARCHIVE_EOF {
            break;
        }
        if rc == ARCHIVE_RETRY {
            continue;
        }
        check_rc(guard.0, rc, "Arşiv başlığı okunamadı")?;
        let ft = unsafe { archive_entry_filetype(entry) as u32 } & AE_IFMT;
        if ft != AE_IFREG && ft != AE_IFDIR {
            unsafe { archive_read_data_skip(guard.0) };
            continue;
        }
        let path = entry_path(entry);
        let is_dir = ft == AE_IFDIR;
        let size = if is_dir { 0 } else { unsafe { archive_entry_size(entry).max(0) as u64 } };
        let mt = unsafe { archive_entry_mtime(entry) };
        let modified_ms = if mt > 0 { tar_mtime(mt as u64).map_or(0, mtime_ms) } else { 0 };
        out.push(ArchiveEntry {
            path,
            size,
            packed: 0,
            is_dir,
            modified_ms,
            encrypted: false,
        });
        unsafe { archive_read_data_skip(guard.0) };
    }
    Ok(out)
}

struct ArchiveEntryReader(*mut Archive);

impl Read for ArchiveEntryReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let n = unsafe { archive_read_data(self.0, buf.as_mut_ptr() as *mut c_void, buf.len()) };
        if n < 0 {
            return Err(io::Error::other(err_str(self.0)));
        }
        Ok(n as usize)
    }
}

/// Extracts a libarchive stream into `dest` using `ParWriter` for small files and `Extractor`
/// for large files, enforcing `sanitize()`, `safe_destination()`, `MAX_EXTRACT_BYTES`, and
/// deferred `restore_links()`.
pub(crate) fn extract_archive(
    reader: Box<dyn Read>,
    total_compressed: u64,
    counter: std::rc::Rc<std::cell::Cell<u64>>,
    dest: &Path,
    opts: &super::Options,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    let (guard, _state) = open_read_archive(reader, false)?;
    let mut ex = Extractor::new(dest, total_compressed, Some(counter), progress, cancelled)
        .only(Only::new(&opts.only));
    let mut links = Vec::new();
    let pw = parwrite::ParWriter::new(parwrite::threads());

    let res = (|| -> Result<()> {
        let mut entry: *mut ArchiveEntryRaw = ptr::null_mut();
        loop {
            ex.check_cancel()?;
            pw.check()?;
            let rc = unsafe { archive_read_next_header(guard.0, &mut entry) };
            if rc == ARCHIVE_EOF {
                break;
            }
            if rc == ARCHIVE_RETRY {
                continue;
            }
            check_rc(guard.0, rc, "Arşiv okunamadı")?;
            // A warning may indicate an unrepresentable name or a damaged member. It must
            // prevent callers from treating the archive as safe to discard.
            if rc == ARCHIVE_WARN {
                ex.stats.skipped += 1;
            }

            let name = entry_path(entry);
            let ft = unsafe { archive_entry_filetype(entry) as u32 } & AE_IFMT;
            let mt_secs = unsafe { archive_entry_mtime(entry) };
            let mt = if mt_secs > 0 { tar_mtime(mt_secs as u64) } else { None };
            let mode = unsafe { archive_entry_perm(entry) as u32 };

            if ft == AE_IFDIR {
                if let Some(rel) = sanitize(&name)? {
                    ex.dir(&rel, &name)?;
                }
                unsafe { archive_read_data_skip(guard.0) };
            } else if ft == AE_IFREG {
                let Some(rel) = sanitize(&name)? else {
                    unsafe { archive_read_data_skip(guard.0) };
                    continue;
                };
                if !ex.only.wants(&rel) {
                    unsafe { archive_read_data_skip(guard.0) };
                    continue;
                }
                let size = unsafe { archive_entry_size(entry).max(0) as u64 };
                // Only use the in-memory small-file fast path when the header declares a positive
                // size within `parwrite::SMALL`, and cap reading so lying/streaming headers cannot OOM
                // or bypass `MAX_EXTRACT_BYTES`.
                if size > 0 && size <= parwrite::SMALL {
                    ex.entry_bytes = Some((0, size));
                    ex.emit(&name, true);
                    let mut r = ArchiveEntryReader(guard.0);
                    let mut data = Vec::with_capacity((size as usize).min(parwrite::SMALL as usize));
                    let mut limited = (&mut r).take(parwrite::SMALL + 1);
                    if let Err(err) = limited.read_to_end(&mut data) {
                        ex.read_failed = true;
                        return Err(anyhow::Error::new(err).context(format!("Arşiv girdisi okunamadı: {name}")));
                    }
                    if data.len() as u64 <= parwrite::SMALL {
                        let next_done = ex.done.checked_add(data.len() as u64);
                        if next_done.is_none_or(|d| d > crate::MAX_EXTRACT_BYTES) {
                            anyhow::bail!("Arşiv çıkarılan boyut sınırını aştı");
                        }
                        ex.done = next_done.unwrap();
                        ex.entry_bytes = Some((data.len() as u64, size));
                        ex.emit(&name, false);
                        ex.entry_bytes = None;
                        pw.submit_mode(safe_destination(dest, &rel)?, data, mt, Some(mode))?;
                    } else {
                        // Entry exceeded its declared small size: stream already-read prefix + rest.
                        let mut chained = std::io::Cursor::new(data).chain(r);
                        ex.file_mode(&rel, &name, &mut chained, mt, Some(mode), Some(size))?;
                    }
                } else {
                    let mut r = ArchiveEntryReader(guard.0);
                    ex.file_mode(&rel, &name, &mut r, mt, Some(mode), Some(size))?;
                }
            } else if ft == AE_IFLNK {
                if let Some(rel) = sanitize(&name)? {
                    if ex.only.wants(&rel) {
                        if let Some(target) = entry_symlink(entry) {
                            links.push((rel, std::path::PathBuf::from(target)));
                        }
                    } else {
                        ex.stats.skipped += 1;
                    }
                }
                unsafe { archive_read_data_skip(guard.0) };
            } else {
                // Hard links, FIFOs, character/block devices, sockets: validate name & skip safely.
                sanitize(&name)?;
                ex.stats.skipped += 1;
                unsafe { archive_read_data_skip(guard.0) };
            }
        }
        Ok(())
    })();

    if res.is_err() {
        pw.abandon();
        drop(pw);
        return res.map(|_| ex.stats);
    }
    let (files, bytes, renamed) = pw.finish()?;
    ex.stats.files += files;
    ex.stats.bytes += bytes;
    ex.stats.renamed += renamed;
    restore_links(dest, links, &mut ex.stats, cancelled)?;
    ex.emit("", true);
    Ok(ex.stats)
}

/// Extracts a single compressed stream (`.gz`, `.xz`, `.bz2`, `.zst`) via libarchive raw mode.
pub(crate) fn extract_single_raw(
    reader: Box<dyn Read>,
    total_compressed: u64,
    counter: std::rc::Rc<std::cell::Cell<u64>>,
    out_name: &str,
    mtime: Option<SystemTime>,
    dest: &Path,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    let (guard, _state) = open_read_archive(reader, true)?;
    let mut entry: *mut ArchiveEntryRaw = ptr::null_mut();
    let rc = unsafe { archive_read_next_header(guard.0, &mut entry) };
    if rc == ARCHIVE_EOF {
        bail!("Arşiv boş");
    }
    check_rc(guard.0, rc, "Arşiv okunamadı")?;
    let mut ex = Extractor::new(dest, total_compressed, Some(counter), progress, cancelled);
    let rel = sanitize(out_name)?.context("Geçersiz dosya adı")?;
    let mut r = ArchiveEntryReader(guard.0);
    ex.file(&rel, out_name, &mut r, mtime)?;
    ex.emit("", true);
    Ok(ex.stats)
}

/// Writes `items` into a PAX-restricted TAR stream using libarchive (with gzip/xz/bz2/none,
/// or zstd via the `zstd` crate callback bridge).
pub(crate) fn write_tar(
    format: Format,
    items: &[Item],
    part: &Path,
    level: u32,
    threads: Option<u32>,
    ctx: &mut CompressCtx,
) -> Result<()> {
    let file = BufWriter::with_capacity(CHUNK, File::create(part)?);
    match format {
        Format::TarZst => {
            let mut enc = zstd::Encoder::new(file, zstd_level(level))?;
            let workers = threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get().min(4) as u32));
            if workers > 1 && ctx.total >= 8 * 1024 * 1024 {
                enc.multithread(workers)?;
            }
            let enc = write_tar_with_writer(None, items, enc, level, ctx)?;
            enc.finish()?.flush()?;
        }
        Format::Tar => {
            let mut w = write_tar_with_writer(Some(Format::Tar), items, file, level, ctx)?;
            w.flush()?;
        }
        Format::TarGz | Format::TarXz | Format::TarBz2 => {
            let mut w = write_tar_with_writer(Some(format), items, file, level, ctx)?;
            w.flush()?;
        }
        Format::Zip | Format::SevenZ => bail!("Desteklenmeyen TAR yazma biçimi"),
    }
    Ok(())
}

/// Writes a TAR stream with an explicit `Kind` (used by `edit.rs` for `Tar`, `TarGz`, `TarZst`,
/// `TarXz`, `TarBz2`).
pub(crate) fn write_tar_kind<W: Write>(
    kind: Kind,
    items_iter: &mut dyn Iterator<Item = Result<TarWriteEntry>>,
    writer: W,
    level: u32,
) -> Result<W> {
    let a = unsafe { archive_write_new() };
    if a.is_null() {
        bail!("libarchive yazıcı oluşturulamadı");
    }
    let guard = WriteGuard(a);
    unsafe {
        check_rc(a, archive_write_set_format_pax_restricted(a), "PAX biçimi")?;
        match kind {
            Kind::Tar | Kind::TarZst => check_rc(a, archive_write_add_filter_none(a), "filtre")?,
            Kind::TarGz => {
                check_rc(a, archive_write_add_filter_gzip(a), "gzip filtre")?;
                let opt = CString::new(format!("gzip:compression-level={}", level.clamp(1, 9))).unwrap();
                let _ = archive_write_set_options(a, opt.as_ptr());
            }
            Kind::TarXz => {
                check_rc(a, archive_write_add_filter_xz(a), "xz filtre")?;
                let opt = CString::new(format!("xz:compression-level={}", level.clamp(0, 9))).unwrap();
                let _ = archive_write_set_options(a, opt.as_ptr());
            }
            Kind::TarBz2 => {
                check_rc(a, archive_write_add_filter_bzip2(a), "bzip2 filtre")?;
                let opt = CString::new(format!("bzip2:compression-level={}", level.clamp(1, 9))).unwrap();
                let _ = archive_write_set_options(a, opt.as_ptr());
            }
            _ => bail!("TAR dışı biçim"),
        }
    }

    let mut session = WriteSession::open(guard, writer)?;

    let mut buf = vec![0u8; CHUNK];
    for item_res in items_iter {
        let mut item = item_res?;
        let e = unsafe { archive_entry_new() };
        if e.is_null() {
            bail!("libarchive girdi oluşturulamadı");
        }
        let eg = EntryGuard(e);
        let c_name = CString::new(item.name.as_str()).context("Geçersiz arşiv girdi adı")?;
        unsafe {
            archive_entry_set_pathname_utf8(eg.0, c_name.as_ptr());
            if let Some(mt) = item.mtime {
                if let Ok(d) = mt.duration_since(UNIX_EPOCH) {
                    archive_entry_set_mtime(eg.0, d.as_secs() as libc::time_t, d.subsec_nanos() as libc::c_long);
                }
            }
            if let Some(target) = &item.symlink {
                let c_link = CString::new(target.as_str()).context("Geçersiz bağlantı hedefi")?;
                archive_entry_set_filetype(eg.0, AE_IFLNK as c_int);
                archive_entry_set_perm(eg.0, (item.mode.unwrap_or(0o777) & 0o777) as libc::mode_t);
                archive_entry_set_size(eg.0, 0);
                archive_entry_set_symlink(eg.0, c_link.as_ptr());
                check_rc(a, archive_write_header(eg_archive(a), eg.0), "Bağlantı başlığı")?;
                check_rc(a, archive_write_finish_entry(a), "Bağlantı bitir")?;
            } else if item.is_dir {
                archive_entry_set_filetype(eg.0, AE_IFDIR as c_int);
                archive_entry_set_perm(eg.0, (item.mode.unwrap_or(0o755) & 0o777) as libc::mode_t);
                archive_entry_set_size(eg.0, 0);
                check_rc(a, archive_write_header(a, eg.0), "Klasör başlığı")?;
                check_rc(a, archive_write_finish_entry(a), "Klasör bitir")?;
            } else {
                archive_entry_set_filetype(eg.0, AE_IFREG as c_int);
                archive_entry_set_perm(eg.0, (item.mode.unwrap_or(0o644) & 0o777) as libc::mode_t);
                archive_entry_set_size(eg.0, item.size as i64);
                check_rc(a, archive_write_header(a, eg.0), "Dosya başlığı")?;
                if let Some(ref mut r) = item.reader {
                    loop {
                        let k = r.read(&mut buf)?;
                        if k == 0 {
                            break;
                        }
                        let mut off = 0;
                        while off < k {
                            let w = archive_write_data(a, buf[off..k].as_ptr() as *const c_void, k - off);
                            if w < 0 {
                                if let Some(ioe) = session.state.io_err.take() {
                                    return Err(ioe.into());
                                }
                                bail!("libarchive yazma hatası: {}", err_str(a));
                            }
                            off += w as usize;
                        }
                    }
                }
                check_rc(a, archive_write_finish_entry(a), "Dosya bitir")?;
            }
        }
    }

    session.close()
}

#[inline(always)]
fn eg_archive(a: *mut Archive) -> *mut Archive {
    a
}

pub(crate) struct TarWriteEntry<'a> {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: Option<SystemTime>,
    pub mode: Option<u32>,
    pub symlink: Option<String>,
    pub reader: Option<Box<dyn Read + 'a>>,
}

fn write_tar_with_writer<W: Write>(
    filter_fmt: Option<Format>,
    items: &[Item],
    writer: W,
    level: u32,
    ctx: &mut CompressCtx,
) -> Result<W> {
    let kind = match filter_fmt {
        Some(Format::Tar) | None => Kind::Tar,
        Some(Format::TarGz) => Kind::TarGz,
        Some(Format::TarXz) => Kind::TarXz,
        Some(Format::TarBz2) => Kind::TarBz2,
        _ => Kind::Tar,
    };
    let ctx_ptr = ctx as *mut CompressCtx;
    let mut idx = 0usize;
    let mut iter = std::iter::from_fn(|| -> Option<Result<TarWriteEntry<'_>>> {
        if idx >= items.len() {
            return None;
        }
        let item = &items[idx];
        idx += 1;
        let c = unsafe { &mut *ctx_ptr };
        if (c.cancelled)() {
            c.was_cancelled = true;
            return Some(Err(anyhow!("iptal")));
        }
        c.current = item.name.clone();
        c.emit(true);
        let mode = item.mode();
        if let Some(target) = item.link() {
            return Some(Ok(TarWriteEntry {
                name: item.name.clone(),
                is_dir: false,
                size: 0,
                mtime: item.mtime,
                mode,
                symlink: Some(target.to_string_lossy().into_owned()),
                reader: None,
            }));
        }
        if item.is_dir {
            return Some(Ok(TarWriteEntry {
                name: item.name.clone(),
                is_dir: true,
                size: 0,
                mtime: item.mtime,
                mode,
                symlink: None,
                reader: None,
            }));
        }
        let file = match File::open(&item.path) {
            Ok(f) => f,
            Err(e) => return Some(Err(anyhow::Error::new(e).context(format!("Dosya açılamadı: {}", item.path.display())))),
        };
        let feed = Box::new(super::Feed {
            file: Box::new(BufReader::with_capacity(CHUNK, file)),
            ctx: unsafe { &mut *ctx_ptr },
        });
        Some(Ok(TarWriteEntry {
            name: item.name.clone(),
            is_dir: false,
            size: item.size,
            mtime: item.mtime,
            mode,
            symlink: None,
            reader: Some(feed),
        }))
    });
    write_tar_kind(kind, &mut iter, writer, level)
}

/// Rewrites a tar-family archive (`Tar`, `TarGz`, `TarZst`, `TarXz`, `TarBz2`) by streaming
/// entries from `reader` through `libarchive`, dropping `removed`, renaming with `map`, and
/// appending `items`.
pub(crate) fn rewrite_tar_archive(
    kind: Kind,
    reader: Box<dyn Read>,
    part: &Path,
    old_len: u64,
    counter: std::rc::Rc<std::cell::Cell<u64>>,
    removed: &dyn Fn(&str) -> bool,
    map: &dyn Fn(&str) -> Option<String>,
    items: &[Item],
    ctx: &mut CompressCtx,
) -> Result<u64> {
    let (guard, _state) = open_read_archive(reader, false)?;
    let out = BufWriter::with_capacity(CHUNK, File::create(part)?);

    let a_out = unsafe { archive_write_new() };
    if a_out.is_null() {
        bail!("libarchive yazıcı oluşturulamadı");
    }
    let write_guard = WriteGuard(a_out);
    unsafe {
        check_rc(a_out, archive_write_set_format_pax_restricted(a_out), "PAX biçimi")?;
        match kind {
            Kind::Tar | Kind::TarZst => check_rc(a_out, archive_write_add_filter_none(a_out), "filtre")?,
            Kind::TarGz => {
                check_rc(a_out, archive_write_add_filter_gzip(a_out), "gzip filtre")?;
                let _ = archive_write_set_options(a_out, c"gzip:compression-level=6".as_ptr());
            }
            Kind::TarXz => {
                check_rc(a_out, archive_write_add_filter_xz(a_out), "xz filtre")?;
                let _ = archive_write_set_options(a_out, c"xz:compression-level=5".as_ptr());
            }
            Kind::TarBz2 => {
                check_rc(a_out, archive_write_add_filter_bzip2(a_out), "bzip2 filtre")?;
                let _ = archive_write_set_options(a_out, c"bzip2:compression-level=6".as_ptr());
            }
            _ => bail!("Bu arşiv biçimi düzenlenemez"),
        }
    }

    fn run_rewrite<W: Write>(
        a_in: *mut Archive,
        a_out: *mut Archive,
        writer: W,
        old_len: u64,
        counter: std::rc::Rc<std::cell::Cell<u64>>,
        removed: &dyn Fn(&str) -> bool,
        map: &dyn Fn(&str) -> Option<String>,
        items: &[Item],
        ctx: &mut CompressCtx,
    ) -> Result<(u64, W)> {
        let mut session = WriteSession::open(WriteGuard(a_out), writer)?;

        let mut n_removed = 0u64;
        let mut buf = vec![0u8; CHUNK];
        let mut entry: *mut ArchiveEntryRaw = ptr::null_mut();

        loop {
            if (ctx.cancelled)() {
                ctx.was_cancelled = true;
                bail!("iptal");
            }
            let rc = unsafe { archive_read_next_header(a_in, &mut entry) };
            if rc == ARCHIVE_EOF {
                break;
            }
            if rc == ARCHIVE_RETRY {
                continue;
            }
            check_rc(a_in, rc, "Tar okunamadı")?;

            let ft = unsafe { archive_entry_filetype(entry) as u32 } & AE_IFMT;
            if ft != AE_IFREG && ft != AE_IFDIR && ft != AE_IFLNK {
                unsafe { archive_read_data_skip(a_in) };
                continue;
            }
            let name = entry_path(entry);
            if removed(&name) {
                n_removed += 1;
                unsafe { archive_read_data_skip(a_in) };
                continue;
            }
            let new_name = map(&name).unwrap_or_else(|| name.clone());
            let size = unsafe { archive_entry_size(entry).max(0) as u64 };
            let perm = unsafe { archive_entry_perm(entry) };
            let mt = unsafe { archive_entry_mtime(entry) };
            let sym = if ft == AE_IFLNK { entry_symlink(entry) } else { None };

            let e_out = unsafe { archive_entry_new() };
            if e_out.is_null() {
                bail!("libarchive girdi oluşturulamadı");
            }
            let eg = EntryGuard(e_out);
            let c_name = CString::new(new_name.as_str()).context("Geçersiz girdi adı")?;
            unsafe {
                archive_entry_set_pathname(eg.0, c_name.as_ptr());
                archive_entry_set_filetype(eg.0, ft as c_int);
                archive_entry_set_perm(eg.0, perm);
                if mt > 0 {
                    archive_entry_set_mtime(eg.0, mt, 0);
                }
                if let Some(ref target) = sym {
                    let c_link = CString::new(target.as_str()).context("Geçersiz bağlantı hedefi")?;
                    archive_entry_set_symlink(eg.0, c_link.as_ptr());
                    archive_entry_set_size(eg.0, 0);
                    check_rc(a_out, archive_write_header(a_out, eg.0), "Bağlantı başlığı")?;
                    check_rc(a_out, archive_write_finish_entry(a_out), "Bağlantı bitir")?;
                } else if ft == AE_IFDIR {
                    archive_entry_set_size(eg.0, 0);
                    check_rc(a_out, archive_write_header(a_out, eg.0), "Klasör başlığı")?;
                    check_rc(a_out, archive_write_finish_entry(a_out), "Klasör bitir")?;
                } else {
                    archive_entry_set_size(eg.0, size as i64);
                    check_rc(a_out, archive_write_header(a_out, eg.0), "Dosya başlığı")?;
                    loop {
                        if (ctx.cancelled)() {
                            ctx.was_cancelled = true;
                            bail!("iptal");
                        }
                        let k = archive_read_data(a_in, buf.as_mut_ptr() as *mut c_void, buf.len());
                        if k < 0 {
                            bail!("Tar okunamadı: {}", err_str(a_in));
                        }
                        if k == 0 {
                            break;
                        }
                        let mut off = 0usize;
                        let ku = k as usize;
                        while off < ku {
                            let w = archive_write_data(a_out, buf[off..ku].as_ptr() as *const c_void, ku - off);
                            if w < 0 {
                                if let Some(ioe) = session.state.io_err.take() {
                                    return Err(ioe.into());
                                }
                                bail!("Tar yazılamadı: {}", err_str(a_out));
                            }
                            off += w as usize;
                        }
                    }
                    check_rc(a_out, archive_write_finish_entry(a_out), "Dosya bitir")?;
                }
            }
            ctx.current = name;
            ctx.done = counter.get();
            ctx.emit(false);
        }

        ctx.done = old_len;
        for item in items {
            if (ctx.cancelled)() {
                ctx.was_cancelled = true;
                bail!("iptal");
            }
            ctx.current = item.name.clone();
            ctx.emit(true);
            let e_out = unsafe { archive_entry_new() };
            if e_out.is_null() {
                bail!("libarchive girdi oluşturulamadı");
            }
            let eg = EntryGuard(e_out);
            let c_name = CString::new(item.name.as_str()).context("Geçersiz girdi adı")?;
            let mode = item.mode().unwrap_or(if item.is_dir { 0o755 } else { 0o644 });
            unsafe {
                archive_entry_set_pathname(eg.0, c_name.as_ptr());
                archive_entry_set_perm(eg.0, (mode & 0o777) as libc::mode_t);
                if let Some(mt) = item.mtime {
                    if let Ok(d) = mt.duration_since(UNIX_EPOCH) {
                        archive_entry_set_mtime(eg.0, d.as_secs() as libc::time_t, d.subsec_nanos() as libc::c_long);
                    }
                }
                if let Some(target) = item.link() {
                    let c_link = CString::new(target.to_string_lossy().as_ref()).context("Geçersiz bağlantı")?;
                    archive_entry_set_filetype(eg.0, AE_IFLNK as c_int);
                    archive_entry_set_symlink(eg.0, c_link.as_ptr());
                    archive_entry_set_size(eg.0, 0);
                    check_rc(a_out, archive_write_header(a_out, eg.0), "Bağlantı başlığı")?;
                    check_rc(a_out, archive_write_finish_entry(a_out), "Bağlantı bitir")?;
                } else if item.is_dir {
                    archive_entry_set_filetype(eg.0, AE_IFDIR as c_int);
                    archive_entry_set_size(eg.0, 0);
                    check_rc(a_out, archive_write_header(a_out, eg.0), "Klasör başlığı")?;
                    check_rc(a_out, archive_write_finish_entry(a_out), "Klasör bitir")?;
                } else {
                    archive_entry_set_filetype(eg.0, AE_IFREG as c_int);
                    archive_entry_set_size(eg.0, item.size as i64);
                    check_rc(a_out, archive_write_header(a_out, eg.0), "Dosya başlığı")?;
                    let mut f = BufReader::with_capacity(CHUNK, File::open(&item.path)?);
                    loop {
                        if (ctx.cancelled)() {
                            ctx.was_cancelled = true;
                            bail!("iptal");
                        }
                        let k = f.read(&mut buf)?;
                        if k == 0 {
                            break;
                        }
                        ctx.done += k as u64;
                        ctx.emit(false);
                        let mut off = 0usize;
                        while off < k {
                            let w = archive_write_data(a_out, buf[off..k].as_ptr() as *const c_void, k - off);
                            if w < 0 {
                                if let Some(ioe) = session.state.io_err.take() {
                                    return Err(ioe.into());
                                }
                                bail!("Tar yazılamadı: {}", err_str(a_out));
                            }
                            off += w as usize;
                        }
                    }
                    check_rc(a_out, archive_write_finish_entry(a_out), "Dosya bitir")?;
                }
            }
        }
        let w = session.close()?;
        Ok((n_removed, w))
    }

    let n = match kind {
        Kind::TarZst => {
            let enc = zstd::Encoder::new(out, zstd_level(5))?;
            std::mem::forget(write_guard);
            let (n, enc) = run_rewrite(guard.0, a_out, enc, old_len, counter, removed, map, items, ctx)?;
            enc.finish()?.flush()?;
            n
        }
        _ => {
            std::mem::forget(write_guard);
            let (n, mut w) = run_rewrite(guard.0, a_out, out, old_len, counter, removed, map, items, ctx)?;
            w.flush()?;
            n
        }
    };
    Ok(n)
}
