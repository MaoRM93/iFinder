//! Official 7-Zip (`7zz`) engine integration for macOS.
//!
//! Invokes the bundled universal `7zz` binary directly via `std::process::Command` (no shell),
//! passes passwords via `stdin` (never as `-p<pw>` command-line arguments), parses `-bsp1`
//! progress on a non-blocking reader thread, and extracts into a private `0700` staging
//! directory before safely committing to `dest` (preventing Zip Slip, symlink-parent escapes,
//! existing-file overwrites, and partial-file leftovers on cancel/error).

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

use super::{
    ArchiveEntry, Cancelled, CompressCtx, CompressStats, ExtractStats, MAX_EXTRACT_BYTES, Only,
    Options, PasswordError, Progress, mtime_ms, restore_links, safe_destination, sanitize,
    timeconv, unique_path,
};


/// Locates the bundled official `7zz` binary without searching Homebrew or `PATH`.
pub fn sevenzip_exe() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("IFINDER_7ZZ").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for cand in [
                dir.join("7zz"),
                dir.join("../Helpers/7zz"),
                dir.join("../../../MacOS/7zz"),
            ] {
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    #[cfg(any(test, debug_assertions))]
    {
        let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/macos/bin/7zz");
        if dev.is_file() {
            return Some(dev);
        }
    }
    None
}

fn require_exe() -> Result<PathBuf> {
    sevenzip_exe().context("7zz motoru bulunamadı (uygulama paketi eksik olabilir)")
}

/// Runs `7zz` with optional `stdin` password, capturing bounded stdout/stderr and polling `cancelled`.
struct RunOut {
    code: i32,
    stdout: Vec<u8>,
    stdout_truncated: bool,
    stderr: Vec<u8>,
}

enum ToolProgress {
    Percent(u8),
    Entry(String),
}

fn spawn_and_wait(
    exe: &Path,
    args: &[OsString],
    password: Option<&str>,
    total_bytes: u64,
    mut on_pct: Option<&mut dyn FnMut(u8, Option<&str>)>,
    cancelled: &dyn Fn() -> bool,
) -> Result<RunOut> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdin(if password.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn().context("7zz başlatılamadı")?;

    if let Some(pw) = password {
        if let Some(mut stdin) = child.stdin.take() {
            // Write password to stdin and close immediately so 7zz sees EOF after the line.
            let _ = writeln!(stdin, "{pw}");
            let _ = stdin.flush();
        }
    }

    let stdout_pipe = child.stdout.take().unwrap();
    let stderr_pipe = child.stderr.take().unwrap();

    let track_entries = args.iter().any(|arg| arg == "-bb1");
    let (pct_tx, pct_rx) = mpsc::channel::<ToolProgress>();
    let out_handle = std::thread::spawn(move || -> (Vec<u8>, bool) {
        const MAX_STDOUT: usize = 8 * 1024 * 1024;
        let mut reader = stdout_pipe;
        let mut all = Vec::new();
        let mut truncated = false;
        let mut buf = [0u8; 4096];
        let mut tok = Vec::new();
        let mut last_pct: u8 = 255;
        let mut line = Vec::new();
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if all.len() < MAX_STDOUT {
                        let take = (MAX_STDOUT - all.len()).min(n);
                        all.extend_from_slice(&buf[..take]);
                        if take < n {
                            truncated = true;
                        }
                    } else {
                        truncated = true;
                    }
                    for &b in &buf[..n] {
                        if track_entries {
                            match b {
                                b'\n' | b'\r' => {
                                    if let Some(name) = line.strip_prefix(b"- ").and_then(|name| std::str::from_utf8(name).ok()) {
                                        let _ = pct_tx.send(ToolProgress::Entry(name.to_owned()));
                                    }
                                    line.clear();
                                }
                                0x08 => { line.clear(); }
                                _ if line.len() < 4096 => line.push(b),
                                _ => {}
                            }
                        }
                        if matches!(b, b'\r' | b'\n' | 0x08 | b' ') {
                            if tok.ends_with(b"%") && tok.len() >= 2 && tok.len() <= 4 {
                                if let Ok(s) = std::str::from_utf8(&tok[..tok.len() - 1]) {
                                    if let Ok(p) = s.parse::<u8>() {
                                        let p = p.min(100);
                                        if p != last_pct {
                                            last_pct = p;
                                            let _ = pct_tx.send(ToolProgress::Percent(p));
                                        }
                                    }
                                }
                            }
                            tok.clear();
                        } else if tok.len() < 16 {
                            tok.push(b);
                        }
                    }
                }
            }
        }
        (all, truncated)
    });

    let err_handle = std::thread::spawn(move || -> Vec<u8> {
        let mut reader = stderr_pipe;
        let mut all = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if all.len() < 128 * 1024 {
                        all.extend_from_slice(&buf[..n]);
                    }
                }
            }
        }
        all
    });

    let _ = total_bytes;
    let mut last_emit = Instant::now();
    let mut percent = 0;
    let mut entry = None;
    let mut report = |event: ToolProgress, force| {
        let changed = match event {
            ToolProgress::Percent(value) => { percent = value; false }
            ToolProgress::Entry(name) => { entry = Some(name); true }
        };
        if (force || changed || percent == 100 || last_emit.elapsed() >= Duration::from_millis(40))
            && let Some(cb) = on_pct.as_deref_mut()
        {
            cb(percent, entry.as_deref());
            last_emit = Instant::now();
        }
    };
    let status = loop {
        while let Ok(event) = pct_rx.try_recv() {
            report(event, false);
        }
        if cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_handle.join();
            let _ = err_handle.join();
            return Err(Cancelled.into());
        }
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(anyhow::Error::new(e).context("7zz izlenemedi"));
            }
        }
    };

    let (stdout, stdout_truncated) = out_handle.join().unwrap_or_default();
    while let Ok(event) = pct_rx.try_recv() {
        report(event, true);
    }
    let stderr = err_handle.join().unwrap_or_default();
    Ok(RunOut {
        code: status.code().unwrap_or(-1),
        stdout,
        stdout_truncated,
        stderr,
    })
}

fn classify_7zz_error(out: &RunOut, had_password: bool) -> anyhow::Error {
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let lower = combined.to_ascii_lowercase();
    if lower.contains("wrong password")
        || lower.contains("can not open encrypted archive")
        || lower.contains("cannot open encrypted archive")
    {
        return if had_password {
            PasswordError::Wrong.into()
        } else {
            PasswordError::Required.into()
        };
    }
    if out.code == 255 && lower.contains("enter password") {
        return PasswordError::Required.into();
    }
    if lower.contains("missing volume") || lower.contains("missing") && lower.contains("volume") {
        return anyhow!("Çok parçalı arşivin bir parçası eksik.");
    }
    if lower.contains("cannot open the file as") || lower.contains("can not open the file as") || lower.contains("is not archive") {
        return anyhow!("Bu dosya bir arşiv değil ya da başı bozuk.");
    }
    if lower.contains("can not open") || lower.contains("cannot open") {
        return anyhow!("Arşiv açılamadı veya bir parçası eksik");
    }
    // Extract concise error lines without leaking anything sensitive.
    let msg: Vec<&str> = combined
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("ERROR:") || l.starts_with("ERRORS:") || l.contains("Unsupported"))
        .take(3)
        .collect();
    if msg.is_empty() {
        anyhow!("7zz işlemi başarısız oldu (kod {})", out.code)
    } else {
        anyhow!("{}", msg.join(" | "))
    }
}

/// Parses `7zz`'s `Modified = YYYY-MM-DD HH:MM:SS` into Unix milliseconds.
fn parse_7zz_mtime(s: &str) -> i64 {
    let s = s.trim();
    if !s.as_bytes().get(..19).is_some_and(|prefix| prefix.is_ascii()) {
        return 0;
    }
    let y: u16 = s[0..4].parse().unwrap_or(0);
    let mo: u8 = s[5..7].parse().unwrap_or(0);
    let d: u8 = s[8..10].parse().unwrap_or(0);
    let h: u8 = s[11..13].parse().unwrap_or(0);
    let mi: u8 = s[14..16].parse().unwrap_or(0);
    let sec: u8 = s[17..19].parse().unwrap_or(0);
    if y < 1970 || mo == 0 || d == 0 {
        return 0;
    }
    timeconv::dos_local_to_systemtime(y, mo, d, h, mi, sec).map_or(0, mtime_ms)
}

#[derive(Debug, Clone)]
pub(crate) struct SltEntry {
    pub entry: ArchiveEntry,
    pub is_symlink: bool,
}

/// For RAR multi-volume sets (e.g. `vol.part2.rar`, `vol.r00`), `7zz` expects the first volume.
fn resolve_first_volume(path: &Path) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    if name.ends_with(".rar") || crate::volume::volume_set(path).first().is_some_and(|p| p != path) {
        if let Some(first) = crate::volume::volume_set(path).into_iter().next() {
            if first.is_file() {
                return first;
            }
        }
    }
    path.to_path_buf()
}

fn check_rar_legacy_magic(path: &Path) -> Result<()> {
    if let Ok(mut f) = fs::File::open(path) {
        let mut magic = [0u8; 4];
        if std::io::Read::read_exact(&mut f, &mut magic).is_ok() && &magic == b"RE~^" {
            bail!("Bu, RAR 1.3/1.4 biçiminde çok eski bir arşiv.");
        }
    }
    Ok(())
}

pub(crate) fn list_slt(path: &Path, opts: &Options) -> Result<Vec<SltEntry>> {
    let exe = require_exe()?;
    let path = resolve_first_volume(path);
    check_rar_legacy_magic(&path)?;
    let args = vec![
        OsString::from("l"),
        OsString::from("-slt"),
        OsString::from("-sccUTF-8"),
        OsString::from("--"),
        path.as_os_str().to_owned(),
    ];
    let out = spawn_and_wait(&exe, &args, opts.pw(), 0, None, &|| false)?;
    if out.code != 0 && out.code != 1 {
        return Err(classify_7zz_error(&out, opts.pw().is_some()));
    }
    if out.stdout_truncated {
        bail!("Arşiv listesi çok büyük (çıktı sınırı aşıldı)");
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut entries = Vec::new();
    let mut in_entries = false;

    let mut cur_path: Option<String> = None;
    let mut cur_size: u64 = 0;
    let mut cur_packed: u64 = 0;
    let mut cur_is_dir = false;
    let mut cur_mtime: i64 = 0;
    let mut cur_encrypted = false;
    let mut cur_symlink = false;

    let flush = |entries: &mut Vec<SltEntry>,
                 cur_path: &mut Option<String>,
                 cur_size: &mut u64,
                 cur_packed: &mut u64,
                 cur_is_dir: &mut bool,
                 cur_mtime: &mut i64,
                 cur_encrypted: &mut bool,
                 cur_symlink: &mut bool| {
        if let Some(p) = cur_path.take() {
            if !p.is_empty() {
                entries.push(SltEntry {
                    entry: ArchiveEntry {
                        path: p,
                        size: if *cur_is_dir { 0 } else { *cur_size },
                        packed: if *cur_is_dir { 0 } else { *cur_packed },
                        is_dir: *cur_is_dir,
                        modified_ms: *cur_mtime,
                        encrypted: *cur_encrypted,
                    },
                    is_symlink: *cur_symlink,
                });
            }
        }
        *cur_size = 0;
        *cur_packed = 0;
        *cur_is_dir = false;
        *cur_mtime = 0;
        *cur_encrypted = false;
        *cur_symlink = false;
    };

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line == "----------" {
            in_entries = true;
            continue;
        }
        if !in_entries {
            continue;
        }
        if line.is_empty() {
            flush(
                &mut entries,
                &mut cur_path,
                &mut cur_size,
                &mut cur_packed,
                &mut cur_is_dir,
                &mut cur_mtime,
                &mut cur_encrypted,
                &mut cur_symlink,
            );
            continue;
        }
        if let Some((k, v)) = line.split_once(" = ") {
            match k {
                "Path" => cur_path = Some(v.to_string()),
                "Size" => cur_size = v.trim().parse().unwrap_or(0),
                "Packed Size" => cur_packed = v.trim().parse().unwrap_or(0),
                "Folder" => cur_is_dir = v.trim() == "+",
                "Attributes" => {
                    if v.contains("D") && !v.contains("l") {
                        cur_is_dir = true;
                    }
                    if v.contains(" l") || v.starts_with('l') {
                        cur_symlink = true;
                    }
                }
                "Symbolic Link" => {
                    if !v.trim().is_empty() {
                        cur_symlink = true;
                    }
                }
                "Modified" => cur_mtime = parse_7zz_mtime(v),
                "Encrypted" => cur_encrypted = v.trim() == "+",
                _ => {}
            }
        }
    }
    flush(
        &mut entries,
        &mut cur_path,
        &mut cur_size,
        &mut cur_packed,
        &mut cur_is_dir,
        &mut cur_mtime,
        &mut cur_encrypted,
        &mut cur_symlink,
    );
    Ok(entries)
}

pub fn list(path: &Path, opts: &Options) -> Result<Vec<ArchiveEntry>> {
    Ok(list_slt(path, opts)?.into_iter().map(|s| s.entry).collect())
}

pub fn needs_password(path: &Path) -> Result<bool> {
    match list_slt(path, &Options::default()) {
        Ok(entries) => Ok(entries.iter().any(|e| e.entry.encrypted)),
        Err(e) if e.downcast_ref::<PasswordError>().is_some() => Ok(true),
        Err(e) => Err(e),
    }
}

pub fn check_password(path: &Path, opts: &Options) -> Result<()> {
    let exe = require_exe()?;
    let path = resolve_first_volume(path);
    let entries = match list_slt(&path, opts) {
        Ok(e) => e,
        Err(e) => return Err(e),
    };
    if !entries.iter().any(|e| e.entry.encrypted) {
        return Ok(());
    }
    let Some(pw) = opts.pw() else {
        return Err(PasswordError::Required.into());
    };
    let args = vec![
        OsString::from("t"),
        OsString::from("-y"),
        OsString::from("-sccUTF-8"),
        OsString::from("--"),
        path.as_os_str().to_owned(),
    ];
    let out = spawn_and_wait(&exe, &args, Some(pw), 0, None, &|| false)?;
    if out.code != 0 {
        return Err(classify_7zz_error(&out, true));
    }
    Ok(())
}

pub fn test(
    path: &Path,
    opts: &Options,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let exe = require_exe()?;
    let entries = list_slt(path, opts)?;
    let total: u64 = entries.iter().filter(|e| !e.entry.is_dir).map(|e| e.entry.size).sum();
    let args = vec![
        OsString::from("t"),
        OsString::from("-y"),
        OsString::from("-bsp1"),
        OsString::from("-sccUTF-8"),
        OsString::from("--"),
        path.as_os_str().to_owned(),
    ];
    let mut on_pct = |pct: u8, _: Option<&str>| {
        progress(Progress {
            done_bytes: total.saturating_mul(pct as u64) / 100,
            total_bytes: total,
            current: String::new(),
            entry_bytes: None,
        });
    };
    let out = spawn_and_wait(&exe, &args, opts.pw(), total, Some(&mut on_pct), cancelled)?;
    if out.code != 0 {
        return Err(classify_7zz_error(&out, opts.pw().is_some()));
    }
    Ok(())
}

pub fn extract(
    path: &Path,
    dest: &Path,
    opts: &Options,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    let exe = require_exe()?;
    let path = resolve_first_volume(path);
    let entries = list_slt(&path, opts)?;

    // Validate every entry name & size BEFORE extracting anything.
    let only = Only::new(&opts.only);
    let mut total: u64 = 0;
    let mut symlink_dirs: HashSet<PathBuf> = HashSet::new();
    let mut all_parents: HashSet<PathBuf> = HashSet::new();
    let mut selected_raw: Vec<String> = Vec::new();
    let mut has_encrypted = false;

    for s in &entries {
        if s.entry.encrypted {
            has_encrypted = true;
        }
        let Some(rel) = sanitize(&s.entry.path)? else { continue };
        if s.is_symlink {
            symlink_dirs.insert(rel.clone());
        }
        let mut cur = rel.parent();
        while let Some(p) = cur {
            if !p.as_os_str().is_empty() {
                all_parents.insert(p.to_path_buf());
            }
            cur = p.parent();
        }
        if !s.entry.is_dir && only.wants(&rel) {
            total = total.checked_add(s.entry.size).context("Arşiv çıkarım boyut sınırını aşıyor")?;
            if total > MAX_EXTRACT_BYTES {
                bail!("Arşiv çıkarım boyut sınırını aşıyor");
            }
            selected_raw.push(s.entry.path.clone());
        } else if s.entry.is_dir && only.wants(&rel) {
            selected_raw.push(s.entry.path.clone());
        }
    }

    // Reject archives where a symlink entry is also used as a parent directory for another entry.
    for sym in &symlink_dirs {
        if all_parents.contains(sym) {
            bail!("Güvensiz arşiv bağlantısı (klasör yönlendirmesi): {}", sym.display());
        }
    }

    if has_encrypted && opts.pw().is_none() {
        return Err(PasswordError::Required.into());
    }

    fs::create_dir_all(dest).with_context(|| format!("Klasör oluşturulamadı: {}", dest.display()))?;
    let stage = tempfile::Builder::new().prefix(".rf-stage-").tempdir_in(dest)?;

    let mut args = vec![
        OsString::from("x"),
        OsString::from("-y"),
        OsString::from("-snld"),
        OsString::from("-bsp1"),
        OsString::from("-bb1"),
        OsString::from("-sccUTF-8"),
        OsString::from(format!("-o{}", stage.path().display())),
        OsString::from("--"),
        path.as_os_str().to_owned(),
    ];
    if !opts.only.is_empty() {
        if selected_raw.is_empty() {
            progress(Progress { done_bytes: 0, total_bytes: 0, current: String::new(), entry_bytes: None });
            return Ok(ExtractStats::default());
        }
        for p in &selected_raw {
            args.push(OsString::from(p));
        }
    }

    let entry_sizes: std::collections::HashMap<_, _> = entries.iter()
        .filter(|member| !member.entry.is_dir && !member.is_symlink)
        .map(|member| (member.entry.path.as_str(), member.entry.size)).collect();
    let mut on_pct = |pct: u8, current: Option<&str>| {
        let entry_bytes = current.and_then(|name| {
            let size = *entry_sizes.get(name)?;
            let path = sanitize(name).ok()??;
            let metadata = std::fs::symlink_metadata(stage.path().join(path)).ok();
            let done = metadata.filter(|m| m.is_file()).map_or(0, |m| m.len().min(size));
            Some((done, size))
        });
        progress(Progress {
            done_bytes: total.saturating_mul(pct as u64) / 100,
            total_bytes: total,
            current: current.unwrap_or_default().to_owned(),
            entry_bytes,
        });
    };

    let out = spawn_and_wait(&exe, &args, opts.pw(), total, Some(&mut on_pct), cancelled)?;
    if out.code != 0 {
        return Err(classify_7zz_error(&out, opts.pw().is_some()));
    }
    // Safe commit from staging to `dest`.
    let mut stats = ExtractStats::default();
    let mut links: Vec<(PathBuf, PathBuf)> = Vec::new();
    commit_stage(&stage.path(), &stage.path(), dest, &mut stats, &mut links, cancelled)?;
    restore_links(dest, links, &mut stats, cancelled)?;
    progress(Progress {
        done_bytes: total,
        total_bytes: total,
        current: String::new(),
            entry_bytes: None,
    });
    Ok(stats)
}

fn commit_stage(
    stage_root: &Path,
    dir: &Path,
    dest: &Path,
    stats: &mut ExtractStats,
    links: &mut Vec<(PathBuf, PathBuf)>,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        if cancelled() {
            return Err(Cancelled.into());
        }
        let entry = entry?;
        let src = entry.path();
        let md = fs::symlink_metadata(&src)?;
        let rel = src.strip_prefix(stage_root).unwrap_or(&src).to_path_buf();
        let ft = md.file_type();
        if ft.is_symlink() {
            let target = fs::read_link(&src)?;
            links.push((rel, target));
        } else if ft.is_dir() {
            let target_dir = safe_destination(dest, &rel)?;
            if let Ok(existing) = fs::symlink_metadata(&target_dir) {
                anyhow::ensure!(
                    existing.is_dir() && !existing.file_type().is_symlink(),
                    "Güvensiz arşiv yolu: {}",
                    target_dir.display()
                );
            }
            fs::create_dir_all(&target_dir)
                .with_context(|| format!("Klasör oluşturulamadı: {}", target_dir.display()))?;
            stats.dirs += 1;
            commit_stage(stage_root, &src, dest, stats, links, cancelled)?;
        } else if ft.is_file() {
            let wanted = safe_destination(dest, &rel)?;
            if let Some(parent) = wanted.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("Klasör oluşturulamadı: {}", parent.display()))?;
            }
            atomic_publish_file(&src, &wanted, &md, stats, cancelled)?;
            stats.files += 1;
            stats.bytes += md.len();
        } else {
            // Special device, FIFO, socket: skip safely.
            stats.skipped += 1;
        }
    }
    Ok(())
}

fn rename_excl(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c_src = std::ffi::CString::new(src.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in path"))?;
    let c_dst = std::ffi::CString::new(dst.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL in path"))?;
    let rc = unsafe { libc::renamex_np(c_src.as_ptr(), c_dst.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn atomic_publish_file(
    src: &Path,
    wanted: &Path,
    md: &fs::Metadata,
    stats: &mut ExtractStats,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    for _ in 0..64 {
        if cancelled() {
            return Err(Cancelled.into());
        }
        let target = unique_path(wanted, true);
        match rename_excl(src, &target) {
            Ok(()) => {
                if target != wanted {
                    stats.renamed += 1;
                }
                return Ok(());
            }
            Err(e) if e.raw_os_error() == Some(libc::EEXIST) => continue,
            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                // Cross-volume: copy to a private temp file on the destination volume, then RENAME_EXCL.
                let parent = target.parent().unwrap_or_else(|| Path::new("."));
                let local_stage = tempfile::Builder::new().prefix(".rf-part-").tempdir_in(parent)?;
                let part = local_stage.path().join("file");
                {
                    use std::io::{Read, Write};
                    let mut input = fs::File::open(src)?;
                    let mut output = fs::File::create(&part)?;
                    let mut buf = [0u8; 64 * 1024];
                    loop {
                        if cancelled() { return Err(Cancelled.into()); }
                        let n = input.read(&mut buf)?;
                        if n == 0 { break; }
                        output.write_all(&buf[..n])?;
                    }
                    let _ = output.set_permissions(md.permissions());
                    if let Ok(mt) = md.modified() {
                        let _ = output.set_modified(mt);
                    }
                }
                for _ in 0..64 {
                    let final_target = unique_path(wanted, true);
                    match rename_excl(&part, &final_target) {
                        Ok(()) => {
                            if final_target != wanted {
                                stats.renamed += 1;
                            }
                            return Ok(());
                        }
                        Err(e) if e.raw_os_error() == Some(libc::EEXIST) => continue,
                        Err(e) => return Err(e.into()),
                    }
                }
                bail!("Hedef dosya adı çakışması çözülemedi: {}", wanted.display());
            }
            Err(e) => return Err(e.into()),
        }
    }
    bail!("Hedef dosya adı çakışması çözülemedi: {}", wanted.display());
}

/// Compresses `sources` into `part` (7z format) using `7zz a`.
pub(crate) fn compress_7z(
    sources: &[PathBuf],
    part: &Path,
    level: u32,
    password: Option<&str>,
    opts: &super::CompressOptions,
    excluded: &[String],
    ctx: &mut CompressCtx,
) -> Result<()> {
    let exe = require_exe()?;
    let mut args = vec![
        OsString::from("a"),
        OsString::from("-t7z"),
        OsString::from(format!("-mx={}", level.min(9))),
        OsString::from("-snl"),
        OsString::from("-bsp1"),
        OsString::from("-sccUTF-8"),
        OsString::from("-y"),
    ];
    if let Some(d) = opts.dict_size.filter(|_| level > 0) {
        args.push(OsString::from(format!("-md={}b", d)));
    }
    if let Some(threads) = opts.threads {
        args.push(OsString::from(format!("-mmt={threads}")));
    }
    if !excluded.is_empty() {
        args.push(OsString::from("-spd"));
        args.extend(excluded.iter().map(|name| OsString::from(format!("-x!{name}"))));
    }
    if password.is_some() {
        // -p without value reads password from stdin (never exposed in argv); -mhe=on encrypts headers.
        args.push(OsString::from("-p"));
        args.push(OsString::from("-mhe=on"));
    }
    args.push(OsString::from("--"));
    args.push(part.as_os_str().to_owned());
    for s in sources {
        args.push(s.as_os_str().to_owned());
    }

    let total = ctx.total;
    let cancelled = ctx.cancelled;
    let current = ctx.current.clone();
    let progress = &mut *ctx.progress;
    let mut on_pct = |pct: u8, _: Option<&str>| {
        progress(Progress {
            done_bytes: total.saturating_mul(pct as u64) / 100,
            total_bytes: total,
            current: current.clone(),
            entry_bytes: None,
        });
    };
    let out = spawn_and_wait(&exe, &args, password, total, Some(&mut on_pct), cancelled)?;
    if out.code != 0 {
        return Err(classify_7zz_error(&out, password.is_some()));
    }
    ctx.done = total;
    ctx.emit(true);
    Ok(())
}

/// Compresses `sources` into `part` with `7zz` for formats where `zipwrite` isn't used (not needed
/// for plain ZIP, available if needed).
#[allow(dead_code)]
pub(crate) fn compress_7z_stats(items: &[super::Item]) -> CompressStats {
    CompressStats {
        path: PathBuf::new(),
        files: items.iter().filter(|i| !i.is_dir).count() as u64,
        dirs: items.iter().filter(|i| i.is_dir).count() as u64,
        bytes: items.iter().map(|i| i.size).sum(),
        archive_bytes: 0,
    }
}
