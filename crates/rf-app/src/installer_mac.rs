//! Checks public iFinder releases and presents update details on demand.

use gpui_kit::App;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

pub const APP_ID: &str = "brysk";
pub const REPO: &str = "https://github.com/rexmont/brysk";
pub const DONATE: &str = "https://ko-fi.com/J3J3WWZKO";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// A Cargo binary without its app bundle cannot update itself.
    NotInstalled,
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Installing,
    Downloading(String, u8),
    Ready(String),
    Failed(String),
}

pub fn startup() {}

static STATE: Mutex<State> = Mutex::new(State::NotInstalled);

pub fn state() -> State {
    STATE.lock().unwrap().clone()
}

pub fn ready_since() -> Option<std::time::Instant> {
    None
}

pub fn is_important(_version: &str) -> bool {
    false
}

pub fn set_beta_updates(_on: bool) {}

pub fn is_beta(_version: &str) -> bool {
    _version.split('+').next().unwrap_or("").contains('-')
}

pub fn version_full() -> String {
    option_env!("IFINDER_FULL_VERSION")
        .filter(|s| !s.is_empty())
        .unwrap_or(env!("CARGO_PKG_VERSION"))
        .to_string()
}

const GITHUB: &str = "https://github.com/MaoRM93/iFinder/releases";
const CNB: &str = "https://cnb.cool/Roaming593/iFinder/-/releases";
static AUTOMATIC: AtomicBool = AtomicBool::new(true);
static SOURCE: Mutex<&'static str> = Mutex::new(GITHUB);

pub fn automatic_checks() -> bool { AUTOMATIC.load(Ordering::Relaxed) }

pub fn set_automatic_checks(on: bool) {
    AUTOMATIC.store(on, Ordering::Relaxed);
    let _ = std::process::Command::new("/usr/bin/defaults")
        .args(["write", "com.ifinder.app", "AutomaticReleaseChecks", "-bool", if on { "true" } else { "false" }])
        .spawn();
}

fn version(value: &str) -> Option<[u32; 4]> {
    let mut parts = value.trim_start_matches('v').split('.');
    let mut result = [0; 4];
    for slot in &mut result { *slot = parts.next()?.parse().ok()?; }
    parts.next().is_none().then_some(result)
}

fn package_version(name: &str) -> Option<[u32; 4]> {
    let stem = name.strip_prefix("iFinder-")?.strip_suffix(".dmg")?;
    // Supports:
    // - iFinder-<ver>.dmg
    // - iFinder-<ver>-<arch>.dmg
    // - iFinder-<ver>-<system>-<platform>.dmg (e.g. iFinder-102.0.0.105-macos-arm64.dmg)
    let ver_part = stem.split('-').next()?;
    version(ver_part)
}

fn asset_score(name: &str, v: [u32; 4]) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    if !lower.ends_with(".dmg") {
        return None;
    }
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    let other_arch = if cfg!(target_arch = "aarch64") { "x64" } else { "arm64" };
    if lower.contains(other_arch) && !lower.contains("universal") {
        return None;
    }
    if package_version(name) == Some(v) {
        if lower.contains("macos") && lower.contains(arch) {
            return Some(4);
        }
        if lower.contains(arch) {
            return Some(3);
        }
        return Some(2);
    }
    Some(1)
}

fn latest_package(body: &str) -> Option<[u32; 4]> {
    let prefix = "/Roaming593/iFinder/-/releases/download/";
    body.split(prefix).skip(1).filter_map(|suffix| {
        let url = suffix.split(['"', '\'', '<', '>', '?', '#']).next()?;
        let (tag, _name) = url.split_once('/')?;
        version(tag)
    }).max()
}

fn fetch(url: &str) -> Option<String> {
    let response = std::process::Command::new("/usr/bin/curl")
        .args(["-fsSL", "--connect-timeout", "5", "--max-time", "12", "--max-filesize", "4194304", "--proto", "=https", "--proto-redir", "=https", "-A", "iFinder", url])
        .output().ok()?;
    response.status.success().then(|| String::from_utf8_lossy(&response.stdout).into_owned())
}

#[derive(Clone)]
struct Release {
    version: [u32; 4],
    page: &'static str,
    download: String,
    date: String,
    notes: String,
    size: u64,
}

impl Release {
    fn parse(r: &serde_json::Value, cnb: bool) -> Option<Self> {
        let (tag, page, date) = if cnb {
            if r["is_draft"].as_bool()? || r["is_prerelease"].as_bool()? { return None; }
            (r["tag_ref"].as_str()?.strip_prefix("refs/tags/")?, CNB, r["published_at"].as_str()?)
        } else {
            if r["draft"].as_bool()? || r["prerelease"].as_bool()? { return None; }
            (r["tag_name"].as_str()?, GITHUB, r["published_at"].as_str()?)
        };
        let v = version(tag)?;
        let asset = r["assets"].as_array().and_then(|assets| {
            assets
                .iter()
                .filter_map(|a| Some((asset_score(a["name"].as_str()?, v)?, a)))
                .max_by_key(|(score, _)| *score)
                .map(|(_, a)| a)
        });
        let (download, size) = match asset {
            Some(a) => {
                let name = a["name"].as_str()?;
                let sz = a[if cnb { "size_in_byte" } else { "size" }].as_u64().unwrap_or(0);
                (format!("{page}/download/{tag}/{name}"), sz)
            }
            None => (format!("{page}/tag/{tag}"), 0),
        };
        Some(Self { version: v, page, download,
            date: chrono::DateTime::parse_from_rfc3339(date).ok()?.with_timezone(&chrono::Local).format("%Y/%m/%d %H:%M").to_string(),
            notes: r["body"].as_str().unwrap_or_default().into(),
            size, })
    }
}

fn releases() -> Option<Vec<Release>> {
    let (cnb, github) = std::thread::scope(|scope| {
        let cnb = scope.spawn(|| fetch(CNB));
        let github = fetch("https://api.github.com/repos/MaoRM93/iFinder/releases?per_page=30");
        (cnb.join().ok().flatten(), github)
    });
    let cnb = cnb.as_deref().and_then(|body| {
        let (_, json) = body.split_once("\"releasesInfo\":")?;
        serde_json::Deserializer::from_str(json).into_iter::<serde_json::Value>().next()?.ok()
    });
    let github = github.as_deref().and_then(|body| serde_json::from_str::<Vec<serde_json::Value>>(body).ok());
    if cnb.is_none() && github.is_none() { return None; }
    Some(github.into_iter().flatten().filter_map(|r| Release::parse(&r, false))
        .chain(cnb.iter().filter_map(|r| r["releases"].as_array()).flatten().filter_map(|r| Release::parse(r, true))).collect())
}

fn preference(key: &str) -> String {
    std::process::Command::new("/usr/bin/defaults").args(["read", "com.ifinder.app", key]).output().ok()
        .filter(|r| r.status.success()).map(|r| String::from_utf8_lossy(&r.stdout).trim().into()).unwrap_or_default()
}

fn suppressed(v: [u32; 4]) -> bool {
    if version(&preference("IgnoredUpdate")) == Some(v) { return true; }
    let reminder = preference("DeferredUpdate");
    reminder.split_once(' ').is_some_and(|(name, until)| version(name) == Some(v)
        && until.parse::<i64>().is_ok_and(|t| t > chrono::Utc::now().timestamp()))
}

fn label(v: [u32; 4]) -> String { format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3]) }

fn remember(key: &str, value: String) -> Result<(), String> {
    let status = std::process::Command::new("/usr/bin/defaults").args(["write", "com.ifinder.app", key, "-string", &value]).status().map_err(|e| e.to_string())?;
    if !status.success() { return Err(String::new()); }
    *STATE.lock().unwrap() = State::UpToDate;
    Ok(())
}

pub(crate) struct Download {
    pub bytes: std::sync::atomic::AtomicU64,
    pub total: u64,
    pub paused: AtomicBool,
    pub cancelled: AtomicBool,
    pub result: Mutex<Option<Result<(), String>>>,
}

fn begin_download(release: Release) -> std::sync::Arc<Download> {
    let job = std::sync::Arc::new(Download { bytes: 0.into(), total: release.size, paused: false.into(), cancelled: false.into(), result: Mutex::new(None) });
    let work = job.clone();
    std::thread::spawn(move || {
        let result = download(release, &work).map_err(|e| e.to_string());
        *work.result.lock().unwrap() = Some(result);
    });
    job
}

fn download(release: Release, job: &Download) -> anyhow::Result<()> {
    use std::process::Command;
    let dir = dirs::cache_dir().ok_or_else(|| anyhow::anyhow!("missing cache"))?.join("iFinder/Updates");
    std::fs::create_dir_all(&dir)?;
    let name = format!("iFinder-{}.dmg", label(release.version));
    let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
    let part = dir.join(format!(".{stamp}-{name}"));
    let result = (|| {
        let mut curl = Command::new("/usr/bin/curl").args(["-fsSL", "--connect-timeout", "10", "--proto", "=https", "--proto-redir", "=https", "-o"]).arg(&part).arg(&release.download).spawn()?;
        let mut paused = false;
        loop {
            if job.cancelled.load(Ordering::Relaxed) {
                let _ = curl.kill();
                let _ = curl.wait();
                anyhow::bail!("cancelled");
            }
            if let Some(status) = curl.try_wait()? {
                anyhow::ensure!(status.success(), "下载失败");
                break;
            }
            let pause = job.paused.load(Ordering::Relaxed);
            if pause != paused {
                unsafe { libc::kill(curl.id() as libc::pid_t, if pause { libc::SIGSTOP } else { libc::SIGCONT }); }
                paused = pause;
            }
            job.bytes.store(std::fs::metadata(&part).map_or(0, |m| m.len()), Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        job.bytes.store(release.size, Ordering::Relaxed);
        anyhow::ensure!(std::fs::metadata(&part)?.len() == release.size, "安装包大小不符");
        anyhow::ensure!(Command::new("/usr/bin/codesign").arg("--verify").arg(&part).status()?.success(), "安装包签名验证失败");
        if job.cancelled.load(Ordering::Relaxed) { anyhow::bail!("cancelled"); }
        let dmg = dir.join(name);
        std::fs::rename(&part, &dmg)?;
        let mount = dir.join(format!("iFinder-{stamp}"));
        std::fs::create_dir(&mount)?;
        anyhow::ensure!(Command::new("/usr/bin/hdiutil").args(["attach", "-readonly", "-nobrowse", "-mountpoint"]).arg(&mount).arg(dmg).status()?.success(), "无法挂载安装包");
        if job.cancelled.load(Ordering::Relaxed) {
            let _ = Command::new("/usr/bin/hdiutil").arg("detach").arg(&mount).status();
            anyhow::bail!("cancelled");
        }
        anyhow::ensure!(Command::new("/usr/bin/open").arg(&mount).status()?.success(), "无法打开安装包");
        Ok(())
    })();
    if result.is_err() { let _ = std::fs::remove_file(part); }
    result
}

pub fn show_update(window: &mut gpui_kit::Window, cx: &mut App, manual: bool) {
    use crate::prompt::{Button, Kind};
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let found = cx.background_executor().spawn(async { releases() }).await;
        let Some(found) = found else { return };
        let current = version_full();
        let Some(installed) = version(&current) else { return };
        let _ = handle.update(cx, |_, window, cx| {
            if let Some(r) = found.iter().filter(|r| r.version > installed).max_by_key(|r| r.version).cloned() {
                let v = label(r.version);
                let message = format!("新版本：{v}\n更新日期：{}\n安装包大小：{:.1} MB", r.date, r.size as f64 / 1_000_000.);
                let page = r.page;
                let remind = v.clone();
                let notes = r.notes.clone();
                crate::prompt::show_update("检测到软件更新", message, &notes, vec![
                    Button::new("打开发布页", Kind::Normal, move |_, _, _| {
                        std::process::Command::new("/usr/bin/open").arg(page).spawn().map(|_| ()).map_err(|e| e.to_string())
                    }),
                    Button::new("忽略这个版本", Kind::Normal, move |_, _, _| remember("IgnoredUpdate", v.clone())),
                    Button::new("稍后提醒", Kind::Normal, move |_, _, _| remember("DeferredUpdate", format!("{} {}", remind, chrono::Utc::now().timestamp()+86_400))),
                    Button::new("下载并安装", Kind::Primary, |_, _, _| Ok(())),
                ], Some(std::rc::Rc::new(move || begin_download(r.clone()))), window, cx);
            } else if manual {
                let notes = found.iter().rev().find(|r| r.version == installed).map(|r| r.notes.as_str()).unwrap_or_else(|| if current == "102.0.0.100" { include_str!("../../../docs/releases/102.0.0.100.md") } else { "" });
                crate::prompt::show_update("当前已是最新版本", format!("版本号：{current}"), notes,
                    vec![Button::new("好", Kind::Primary, |_, _, _| Ok(()))], None, window, cx);
            }
        });
    }).detach();
}

pub fn check() {
    let mut state = STATE.lock().unwrap();
    match &*state {
        State::Available(_) => {
            let _ = std::process::Command::new("/usr/bin/open").arg(*SOURCE.lock().unwrap()).spawn();
            return;
        }
        State::Checking | State::NotInstalled => return,
        _ => {}
    }
    *state = State::Checking;
    if let Err(error) = std::thread::Builder::new().name("ifinder-updates".into()).spawn(|| {
        let (cnb, github) = std::thread::scope(|scope| {
            let cnb = scope.spawn(|| fetch(CNB));
            let github = fetch("https://api.github.com/repos/MaoRM93/iFinder/releases?per_page=30");
            (cnb.join().ok().flatten(), github)
        });
        let github_versions = github.as_deref().and_then(|body| serde_json::from_str::<Vec<serde_json::Value>>(body).ok())
            .into_iter().flatten()
            .filter(|release| release["draft"].as_bool() == Some(false) && release["prerelease"].as_bool() == Some(false))
            .filter_map(|release| {
                let tag = version(release["tag_name"].as_str()?)?;
                release["assets"].as_array()?.iter()
                    .any(|asset| asset["name"].as_str().and_then(package_version) == Some(tag)).then_some(tag)
            }).max();
        let best = [(github_versions, GITHUB), (cnb.as_deref().and_then(latest_package), CNB)]
            .into_iter().filter_map(|(v, source)| Some((v?, source))).max_by_key(|(v, _)| *v);
        let next = match best {
            Some((v, source)) if version(&version_full()).is_some_and(|current| v > current) && !suppressed(v) => {
                *SOURCE.lock().unwrap() = source;
                State::Available(format!("{}.{}.{}.{}", v[0], v[1], v[2], v[3]))
            }
            _ if cnb.is_some() || github.is_some() => State::UpToDate,
            _ => State::Failed("CNB / GitHub".into()),
        };
        *STATE.lock().unwrap() = next;
    }) {
        *state = State::Failed(error.to_string());
    }
}

pub async fn redraw_while_busy(_cx: &mut gpui_kit::AsyncApp) {}

pub fn spawn_checks(cx: &mut App, changed: impl Fn(&mut App) + 'static) {
    if cfg!(debug_assertions) { return; }
    if let Ok(output) = std::process::Command::new("/usr/bin/defaults")
        .args(["read", "com.ifinder.app", "AutomaticReleaseChecks"]).output()
        && output.status.success()
    {
        AUTOMATIC.store(String::from_utf8_lossy(&output.stdout).trim() != "0", Ordering::Relaxed);
    }
    *STATE.lock().unwrap() = State::Idle;
    if automatic_checks() { check(); }
    cx.spawn(async move |cx| {
        let mut previous = State::NotInstalled;
        let mut last = std::time::Instant::now();
        loop {
            cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
            if automatic_checks() && last.elapsed() >= std::time::Duration::from_secs(86_400) {
                last = std::time::Instant::now();
                if !matches!(state(), State::Available(_)) { check(); }
            }
            let current = state();
            if current != previous {
                previous = current;
                let _ = cx.update(&changed);
            }
        }
    }).detach();
}

pub fn restart_to_update() { check(); }

pub fn count_start(_cx: &mut gpui_kit::App) {}

pub fn star_due(_s: &crate::settings::Settings) -> bool {
    false
}

pub fn donate_due(_s: &crate::settings::Settings) -> bool {
    false
}

pub fn donate_answered(s: &mut crate::settings::Settings, _donated: bool) {
    s.donate_never = true;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selects_newest_four_part_dmg_version() {
        assert_eq!(latest_package("/Roaming593/iFinder/-/releases/download/v101.1.0.9/iFinder-101.1.0.9.dmg\" /Roaming593/iFinder/-/releases/download/v101.1.0.131/iFinder-101.1.0.131.dmg\""), Some([101, 1, 0, 131]));
        assert_eq!(version("v101.1.0.131"), Some([101, 1, 0, 131]));
    }
}
