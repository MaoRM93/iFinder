//! Checks public release channels and opens the selected release for manual installation.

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
    version(name.strip_prefix("iFinder-")?.strip_suffix(".dmg")?)
}

fn latest_package(body: &str) -> Option<[u32; 4]> {
    let prefix = "/Roaming593/iFinder/-/releases/download/";
    body.split(prefix).skip(1).filter_map(|suffix| {
        let url = suffix.split(['"', '\'', '<', '>', '?', '#']).next()?;
        let (tag, name) = url.split_once('/')?;
        let asset = package_version(name)?;
        (version(tag)? == asset).then_some(asset)
    }).max()
}

fn fetch(url: &str) -> Option<String> {
    let response = std::process::Command::new("/usr/bin/curl")
        .args(["-fsSL", "--connect-timeout", "5", "--max-time", "12", "--max-filesize", "4194304", "--proto", "=https", "--proto-redir", "=https", "-A", "iFinder", url])
        .output().ok()?;
    response.status.success().then(|| String::from_utf8_lossy(&response.stdout).into_owned())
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
            Some((v, source)) if version(&version_full()).is_some_and(|current| v > current) => {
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
