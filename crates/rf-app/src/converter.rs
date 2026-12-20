//! On-demand format conversion backed by an independently downloaded `filee-cli`.
//!
//! Design constraints:
//! - Zero startup, idle, and directory-browse cost: no process is spawned until the user
//!   explicitly clicks a target format in the right-click menu.
//! - Zero right-click latency: target formats are computed from a static Rust extension table.
//! - Independent download: `filee-cli` is never bundled in the DMG; it is downloaded on demand
//!   from CNB (domestic mirror) or GitHub (`MaoRM93/iFinder`), SHA-256 verified, and installed
//!   under `~/Library/Application Support/iFinder/Converters/filee-cli/<version>/`.

use anyhow::{Context, Result, bail, ensure};
use gpui_kit::{App, Window};
use std::{
    ffi::OsString,
    io::{BufRead, BufReader},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub const FILEE_VERSION: &str = "2.5.0-1";
pub const RELEASE_TAG: &str = "converters-filee-cli-v2.5.0-1";

const CNB_RELEASE_BASE: &str =
    "https://cnb.cool/Roaming593/iFinder/-/releases/download/converters-filee-cli-v2.5.0-1";
const GITHUB_RELEASE_BASE: &str =
    "https://github.com/MaoRM93/iFinder/releases/download/converters-filee-cli-v2.5.0-1";

#[cfg(target_arch = "aarch64")]
const ASSET_NAME: &str = "filee-cli-2.5.0-1-osx-arm64.tar.gz";
#[cfg(target_arch = "aarch64")]
const ASSET_SHA256: &str = "822fe13e88a3fd0ea1f6306c30d4aa79462a0c54ed5c6a69cb9077ea9ea9ad4d";
#[cfg(target_arch = "aarch64")]
const ASSET_SIZE_MB: u32 = 83;
#[cfg(target_arch = "aarch64")]
const ASSET_SIZE_BYTES: u64 = 86_655_564;

#[cfg(target_arch = "x86_64")]
const ASSET_NAME: &str = "filee-cli-2.5.0-1-osx-x64.tar.gz";
#[cfg(target_arch = "x86_64")]
const ASSET_SHA256: &str = "deb33ebebae9d8b42b422098ad8d04a86ad3acda41043b6969b70bd2901336ba";
#[cfg(target_arch = "x86_64")]
const ASSET_SIZE_MB: u32 = 89;
#[cfg(target_arch = "x86_64")]
const ASSET_SIZE_BYTES: u64 = 92_799_641;

/// Serialize conversion batches so multiple clicks do not overload CPU or collide on
/// LibreOffice user profiles.
static CONVERT_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetFormat {
    pub ext: &'static str,
    pub label: &'static str,
}

const IMG_TARGETS: &[TargetFormat] = &[
    TargetFormat { ext: "jpg", label: "JPG" },
    TargetFormat { ext: "png", label: "PNG" },
    TargetFormat { ext: "webp", label: "WebP" },
    TargetFormat { ext: "avif", label: "AVIF" },
    TargetFormat { ext: "tiff", label: "TIFF" },
    TargetFormat { ext: "pdf", label: "PDF" },
];

const DOC_TARGETS: &[TargetFormat] = &[
    TargetFormat { ext: "pdf", label: "PDF" },
    TargetFormat { ext: "md", label: "Markdown" },
    TargetFormat { ext: "html", label: "HTML" },
    TargetFormat { ext: "txt", label: "TXT" },
    TargetFormat { ext: "docx", label: "DOCX" },
];

const PDF_TARGETS: &[TargetFormat] = &[
    TargetFormat { ext: "png", label: "PNG" },
    TargetFormat { ext: "jpg", label: "JPG" },
    TargetFormat { ext: "txt", label: "TXT" },
    TargetFormat { ext: "md", label: "Markdown" },
    TargetFormat { ext: "docx", label: "DOCX" },
];

const SHEET_TARGETS: &[TargetFormat] = &[
    TargetFormat { ext: "csv", label: "CSV" },
    TargetFormat { ext: "xlsx", label: "XLSX" },
    TargetFormat { ext: "json", label: "JSON" },
    TargetFormat { ext: "pdf", label: "PDF" },
    TargetFormat { ext: "md", label: "Markdown" },
];

const VIDEO_TARGETS: &[TargetFormat] = &[
    TargetFormat { ext: "mp4", label: "MP4" },
    TargetFormat { ext: "mov", label: "MOV" },
    TargetFormat { ext: "webm", label: "WebM" },
    TargetFormat { ext: "mp3", label: "MP3" },
    TargetFormat { ext: "gif", label: "GIF" },
];

const AUDIO_TARGETS: &[TargetFormat] = &[
    TargetFormat { ext: "mp3", label: "MP3" },
    TargetFormat { ext: "aac", label: "AAC" },
    TargetFormat { ext: "flac", label: "FLAC" },
    TargetFormat { ext: "wav", label: "WAV" },
    TargetFormat { ext: "m4a", label: "M4A" },
];

const EBOOK_TARGETS: &[TargetFormat] = &[
    TargetFormat { ext: "epub", label: "EPUB" },
    TargetFormat { ext: "pdf", label: "PDF" },
    TargetFormat { ext: "azw3", label: "AZW3" },
    TargetFormat { ext: "txt", label: "TXT" },
];

fn targets_for_ext(ext: &str) -> &'static [TargetFormat] {
    match ext {
        "heic" | "heif" | "png" | "jpg" | "jpeg" | "webp" | "avif" | "tiff" | "tif" | "bmp"
        | "gif" | "ico" | "svg" | "psd" | "tga" | "dds" | "jxl" | "qoi" | "raw" | "dng"
        | "cr2" | "nef" | "arw" => IMG_TARGETS,
        "pdf" => PDF_TARGETS,
        "docx" | "doc" | "odt" | "rtf" | "txt" | "md" | "markdown" | "html" | "htm" | "pptx"
        | "ppt" | "odp" => DOC_TARGETS,
        "csv" | "tsv" | "xlsx" | "xls" | "ods" | "json" | "yaml" | "yml" | "xml" => SHEET_TARGETS,
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" | "flv" | "wmv" | "ts" => VIDEO_TARGETS,
        "mp3" | "wav" | "flac" | "aac" | "m4a" | "ogg" | "opus" | "wma" | "aiff" | "aif" => {
            AUDIO_TARGETS
        }
        "epub" | "mobi" | "azw3" | "fb2" | "cbz" => EBOOK_TARGETS,
        _ => &[],
    }
}

fn canonical_ext(ext: &str) -> &str {
    match ext {
        "jpeg" => "jpg",
        "tif" => "tiff",
        "markdown" => "md",
        "htm" => "html",
        other => other,
    }
}

/// Computes the common target formats for a selection of files.
/// Pure in-memory lookup; never touches disk or spawns processes.
pub fn targets_for(items: &[PathBuf]) -> Vec<TargetFormat> {
    if items.is_empty() {
        return Vec::new();
    }
    let mut common: Option<Vec<TargetFormat>> = None;
    let mut single_src_ext: Option<String> = None;

    for (idx, path) in items.iter().enumerate() {
        let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
            return Vec::new();
        };
        let lower = ext.to_ascii_lowercase();
        let list = targets_for_ext(&lower);
        if list.is_empty() {
            return Vec::new();
        }
        if idx == 0 && items.len() == 1 {
            single_src_ext = Some(canonical_ext(&lower).to_string());
        }
        common = match common {
            None => Some(list.to_vec()),
            Some(prev) => Some(prev.into_iter().filter(|t| list.contains(t)).collect()),
        };
    }

    let mut result = common.unwrap_or_default();
    if let Some(src) = single_src_ext {
        result.retain(|t| t.ext != src);
    }
    result
}

/// Download URLs in preference order: CNB domestic mirror first, then GitHub.
pub fn download_urls() -> [String; 2] {
    [
        format!("{CNB_RELEASE_BASE}/{ASSET_NAME}"),
        format!("{GITHUB_RELEASE_BASE}/{ASSET_NAME}"),
    ]
}

fn converters_root() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("无法获取用户主目录")?;
    Ok(PathBuf::from(home)
        .join("Library/Application Support/iFinder/Converters"))
}

pub fn install_dir() -> Result<PathBuf> {
    Ok(converters_root()?.join("filee-cli").join(FILEE_VERSION))
}

pub fn binary_path() -> Result<PathBuf> {
    Ok(install_dir()?.join("filee-cli"))
}

pub fn is_installed() -> bool {
    binary_path().is_ok_and(|p| p.is_file())
}

/// Entry point from the right-click menu.
/// If `filee-cli` is already installed, starts conversion immediately in Status Center.
/// Otherwise prompts the user to download the component (~83 MB) first.
pub fn request_convert(
    items: Vec<PathBuf>,
    target: TargetFormat,
    output_dir: PathBuf,
    window: &mut Window,
    cx: &mut App,
) {
    if is_installed() {
        start_convert(items, target, output_dir, cx);
        return;
    }

    let msg = format!(
        "此功能需要下载约 {ASSET_SIZE_MB} MB 的格式转换组件（filee-cli {FILEE_VERSION}）。\
         \n组件将从国内源（CNB）或 GitHub 下载并安装到本机，部分文档/音视频格式可能还需额外转换引擎。"
    );
    crate::prompt::show(
        "下载格式转换组件",
        Some(msg),
        None,
        vec![
            crate::prompt::Button::cancel(),
            crate::prompt::Button::new("下载并转换", crate::prompt::Kind::Primary, move |_, _, cx| {
                start_download_and_convert(items.clone(), target, output_dir.clone(), cx);
                Ok(())
            }),
        ],
        window,
        cx,
    );
}

fn start_download_and_convert(
    items: Vec<PathBuf>,
    target: TargetFormat,
    output_dir: PathBuf,
    cx: &mut App,
) {
    let title = format!("下载组件并转换为 {}", target.label);
    crate::status_center::start(cx, title, move |tracker| {
        if !is_installed() {
            (tracker.on_progress)(100, 5, Some("正在下载格式转换组件…".into()));
            download_and_install(&tracker.cancel, &tracker)?;
            if tracker.cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }
        }
        run_conversion(&items, target, &output_dir, &tracker)
    });
}

fn start_convert(items: Vec<PathBuf>, target: TargetFormat, output_dir: PathBuf, cx: &mut App) {
    let title = if items.len() == 1 {
        format!("转换为 {}", target.label)
    } else {
        format!("批量转换为 {}（{} 个文件）", target.label, items.len())
    };
    crate::status_center::start(cx, title, move |tracker| {
        run_conversion(&items, target, &output_dir, &tracker)
    });
}

fn download_and_install(
    cancel: &AtomicBool,
    tracker: &Arc<rf_mac::fileops::Tracker>,
) -> Result<()> {
    let root = converters_root()?;
    let base_dir = root.join("filee-cli");
    std::fs::create_dir_all(&base_dir).context("无法创建组件目录")?;

    let tmp = tempfile::tempdir_in(&base_dir).context("无法创建临时下载目录")?;
    let archive = tmp.path().join(ASSET_NAME);

    let urls = download_urls();
    let mut last_err = None;
    let mut downloaded = false;

    for (idx, url) in urls.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let source_name = if idx == 0 { "CNB 国内源" } else { "GitHub" };
        (tracker.on_progress)(
            100,
            10,
            Some(format!("正在从 {source_name} 下载格式转换组件…")),
        );
        match curl_download(url, &archive, cancel, tracker, source_name) {
            Ok(true) => {
                downloaded = true;
                break;
            }
            Ok(false) => return Ok(()), // cancelled
            Err(e) => {
                let _ = std::fs::remove_file(&archive);
                last_err = Some(e);
            }
        }
    }

    if !downloaded {
        bail!(
            "无法下载格式转换组件：{}",
            last_err
                .map(|e| e.to_string())
                .unwrap_or_else(|| "所有下载源均失败".into())
        );
    }

    (tracker.on_progress)(100, 75, Some("正在校验组件完整性…".into()));
    verify_sha256(&archive, ASSET_SHA256)?;

    (tracker.on_progress)(100, 85, Some("正在解压组件…".into()));
    let stage = tmp.path().join("stage");
    std::fs::create_dir_all(&stage)?;
    let status = Command::new("/usr/bin/tar")
        .args(["-xzf"])
        .arg(&archive)
        .args(["-C"])
        .arg(&stage)
        .status()
        .context("无法解压组件包")?;
    ensure!(status.success(), "解压格式转换组件失败");

    // Find the directory containing `filee-cli` (tarball may have a top-level folder or flat files).
    let payload_dir = locate_payload_dir(&stage).context("组件包中未找到 filee-cli 可执行文件")?;
    let bin = payload_dir.join("filee-cli");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&bin) {
            let mut perms = meta.permissions();
            perms.set_mode(perms.mode() | 0o755);
            let _ = std::fs::set_permissions(&bin, perms);
        }
    }
    let _ = Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(&payload_dir)
        .status();

    let dest = install_dir()?;
    if dest.exists() {
        let _ = std::fs::remove_dir_all(&dest);
    }
    std::fs::rename(&payload_dir, &dest).context("无法安装格式转换组件")?;

    let manifest = serde_json::json!({
        "component": "filee-cli",
        "version": FILEE_VERSION,
        "release_tag": RELEASE_TAG,
        "asset": ASSET_NAME,
        "sha256": ASSET_SHA256,
    });
    let _ = std::fs::write(
        root.join("manifest.json"),
        serde_json::to_string_pretty(&manifest).unwrap_or_default(),
    );

    (tracker.on_progress)(100, 100, Some("格式转换组件安装完成".into()));
    Ok(())
}

fn curl_download(
    url: &str,
    dest: &Path,
    cancel: &AtomicBool,
    tracker: &Arc<rf_mac::fileops::Tracker>,
    source_name: &str,
) -> Result<bool> {
    tracker.bytes.set(0, ASSET_SIZE_BYTES);

    let mut child = Command::new("/usr/bin/curl")
        .args([
            "-fsSL",
            "--connect-timeout",
            "15",
            "--max-time",
            "600",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "-A",
            "iFinder",
            "-o",
        ])
        .arg(dest)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .context("无法启动 curl 下载组件")?;

    let pid = child.id() as i32;
    loop {
        if cancel.load(Ordering::Relaxed) {
            kill_process_group(pid);
            let _ = child.wait();
            return Ok(false);
        }
        if let Ok(meta) = std::fs::metadata(dest) {
            let downloaded = meta.len().min(ASSET_SIZE_BYTES);
            tracker.bytes.set(downloaded, ASSET_SIZE_BYTES);
            // Map download progress to 10..=75% of overall install phase
            let pct = 10 + ((downloaded as f64 / ASSET_SIZE_BYTES as f64) * 65.0) as u32;
            (tracker.on_progress)(
                100,
                pct.min(75),
                Some(format!("正在从 {source_name} 下载格式转换组件…")),
            );
        }
        if let Some(status) = child.try_wait()? {
            if status.success() {
                tracker.bytes.set(ASSET_SIZE_BYTES, ASSET_SIZE_BYTES);
                return Ok(true);
            }
            bail!("下载失败（curl 退出码 {:?}）", status.code());
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

fn verify_sha256(path: &Path, expected: &str) -> Result<()> {
    let output = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()
        .context("无法执行 shasum 校验")?;
    ensure!(output.status.success(), "SHA-256 校验命令失败");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let actual = stdout.split_whitespace().next().unwrap_or_default();
    ensure!(
        actual.eq_ignore_ascii_case(expected),
        "组件校验失败（SHA-256 不匹配）"
    );
    Ok(())
}

fn locate_payload_dir(stage: &Path) -> Option<PathBuf> {
    if stage.join("filee-cli").is_file() {
        return Some(stage.to_path_buf());
    }
    let entries = std::fs::read_dir(stage).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() && p.join("filee-cli").is_file() {
            return Some(p);
        }
    }
    None
}

fn kill_process_group(pgid: i32) {
    if pgid > 0 {
        // Send SIGKILL directly to the entire process group so child engines (FFmpeg/LibreOffice) exit immediately.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
}

fn run_conversion(
    items: &[PathBuf],
    target: TargetFormat,
    output_dir: &Path,
    tracker: &Arc<rf_mac::fileops::Tracker>,
) -> Result<bool> {
    let _guard = CONVERT_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());

    let bin = binary_path()?;
    ensure!(bin.is_file(), "未找到格式转换组件");
    ensure!(!items.is_empty(), "请选择要转换的文件");

    let dest_dir = if output_dir.is_absolute() && output_dir.is_dir() {
        output_dir.to_path_buf()
    } else {
        items[0]
            .parent()
            .context("无法确定输出目录")?
            .to_path_buf()
    };

    let work_dir = tempfile::tempdir_in(&dest_dir)
        .or_else(|_| tempfile::tempdir())
        .context("无法创建临时输出目录")?;

    let total = items.len().max(1) as u32;
    (tracker.on_progress)(total, 0, Some(format!("正在转换为 {}…", target.label)));

    let mut cmd = Command::new("/usr/bin/nice");
    cmd.args(["-n", "10"])
        .arg(&bin)
        .arg("convert");
    for item in items {
        cmd.arg(item);
    }
    cmd.args(["--to", target.ext, "--output"])
        .arg(work_dir.path())
        .args(["--json", "--no-install"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);

    let mut child = cmd.spawn().context("无法启动 filee-cli")?;
    let pid = child.id() as i32;

    // Stream stderr JSON lines in a helper thread to report progress without blocking stdout.
    let stderr = child.stderr.take();
    let tracker_bg = Arc::clone(tracker);
    let stderr_thread = std::thread::spawn(move || {
        let mut last_err = String::new();
        if let Some(err) = stderr {
            let reader = BufReader::new(err);
            let mut done = 0u32;
            for line in reader.lines().map_while(Result::ok) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&line) {
                    if let Some(ev) = val.get("event").and_then(|v| v.as_str()) {
                        if ev == "file_done" || ev == "converted" {
                            done = done.saturating_add(1).min(total);
                            let name = val
                                .get("file")
                                .and_then(|v| v.as_str())
                                .map(str::to_string);
                            (tracker_bg.on_progress)(total, done, name);
                        }
                    }
                } else if !line.trim().is_empty() {
                    last_err = line;
                }
            }
        }
        last_err
    });

    let started = Instant::now();
    let max_duration = Duration::from_secs(1800);
    loop {
        if tracker.cancel.load(Ordering::Relaxed) {
            kill_process_group(pid);
            let _ = child.wait();
            let _ = stderr_thread.join();
            return Ok(false);
        }
        if started.elapsed() > max_duration {
            kill_process_group(pid);
            let _ = child.wait();
            let _ = stderr_thread.join();
            bail!("格式转换超时");
        }
        if child.try_wait()?.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    let output = child.wait_with_output()?;
    let last_stderr = stderr_thread.join().unwrap_or_default();
    let stdout = String::from_utf8_lossy(&output.stdout);

    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&stdout) {
        if let Some(files) = json.get("files").and_then(|v| v.as_array()) {
            let mut missing_engines: Vec<String> = Vec::new();
            for f in files {
                if let Some(engines) = f.get("needsEngines").and_then(|v| v.as_array()) {
                    for e in engines {
                        if let Some(name) = e.as_str() {
                            if !missing_engines.iter().any(|x| x == name) {
                                missing_engines.push(name.to_string());
                            }
                        }
                    }
                }
            }
            if !missing_engines.is_empty() {
                bail!("此格式需要额外转换引擎：{}", missing_engines.join("、"));
            }
        }

        let failed = json.get("failed").and_then(|v| v.as_u64()).unwrap_or(0);
        let converted = json.get("converted").and_then(|v| v.as_u64()).unwrap_or(0);
        if converted == 0 && failed > 0 {
            let detail = json
                .get("files")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.iter().find_map(|f| f.get("error").and_then(|e| e.as_str())))
                .unwrap_or("转换失败");
            bail!("{detail}");
        }
    } else if !output.status.success() {
        if last_stderr.is_empty() {
            bail!("转换失败（退出码 {:?}）", output.status.code());
        } else {
            bail!("转换失败：{last_stderr}");
        }
    }

    if tracker.cancel.load(Ordering::Relaxed) {
        return Ok(false);
    }

    let moved = publish_outputs(work_dir.path(), &dest_dir)?;
    ensure!(moved > 0, "未生成转换后的文件");
    (tracker.on_progress)(total, total, None);
    Ok(true)
}

/// Moves every generated file in `work_dir` into `dest_dir` without ever overwriting existing files.
fn publish_outputs(work_dir: &Path, dest_dir: &Path) -> Result<usize> {
    let mut count = 0usize;
    for entry in std::fs::read_dir(work_dir).context("无法读取转换输出目录")? {
        let entry = entry?;
        let src = entry.path();
        if !src.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let target = unique_dest(dest_dir, &file_name)?;
        if std::fs::rename(&src, &target).is_err() {
            std::fs::copy(&src, &target).context("无法保存转换后的文件")?;
            let _ = std::fs::remove_file(&src);
        }
        count += 1;
    }
    Ok(count)
}

fn unique_dest(dest_dir: &Path, file_name: &std::ffi::OsStr) -> Result<PathBuf> {
    let direct = dest_dir.join(file_name);
    if std::fs::symlink_metadata(&direct).is_err() {
        return Ok(direct);
    }
    let path = Path::new(file_name);
    let stem = path.file_stem().unwrap_or(file_name);
    let ext = path.extension();
    for n in 2..=10000 {
        let mut candidate = OsString::from(stem);
        candidate.push(format!(" ({n})"));
        if let Some(ext) = ext {
            candidate.push(".");
            candidate.push(ext);
        }
        let full = dest_dir.join(&candidate);
        if std::fs::symlink_metadata(&full).is_err() {
            return Ok(full);
        }
    }
    bail!("同名文件过多")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_file_excludes_own_format() {
        let targets = targets_for(&[PathBuf::from("/tmp/photo.jpg")]);
        assert!(targets.iter().any(|t| t.ext == "png"));
        assert!(targets.iter().any(|t| t.ext == "webp"));
        assert!(!targets.iter().any(|t| t.ext == "jpg"));

        let jpeg_targets = targets_for(&[PathBuf::from("/tmp/photo.JPEG")]);
        assert!(!jpeg_targets.iter().any(|t| t.ext == "jpg"));
    }

    #[test]
    fn multi_select_returns_intersection() {
        let mixed_imgs = targets_for(&[
            PathBuf::from("/tmp/a.heic"),
            PathBuf::from("/tmp/b.png"),
        ]);
        assert!(mixed_imgs.iter().any(|t| t.ext == "jpg"));
        assert!(mixed_imgs.iter().any(|t| t.ext == "webp"));

        let incompatible = targets_for(&[
            PathBuf::from("/tmp/a.mp3"),
            PathBuf::from("/tmp/b.heic"),
        ]);
        assert!(incompatible.is_empty());
    }

    #[test]
    fn download_urls_include_cnb_and_github() {
        let urls = download_urls();
        assert!(urls[0].starts_with("https://cnb.cool/Roaming593/iFinder/-/releases/download/"));
        assert!(urls[1].starts_with("https://github.com/MaoRM93/iFinder/releases/download/"));
        assert!(urls[0].ends_with(ASSET_NAME));
        assert!(urls[1].ends_with(ASSET_NAME));
    }

    #[test]
    fn publish_outputs_never_overwrites_existing_file() {
        let work = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        std::fs::write(dest.path().join("report.pdf"), "existing").unwrap();
        std::fs::write(work.path().join("report.pdf"), "converted").unwrap();

        let moved = publish_outputs(work.path(), dest.path()).unwrap();
        assert_eq!(moved, 1);
        assert_eq!(
            std::fs::read_to_string(dest.path().join("report.pdf")).unwrap(),
            "existing"
        );
        assert_eq!(
            std::fs::read_to_string(dest.path().join("report (2).pdf")).unwrap(),
            "converted"
        );
    }
}
