//! Native macOS Quick Actions, Quick Look fallback, and Shortcuts integration.

use std::path::{Path, PathBuf};

/// Opens macOS's native Quick Look panel (`qlmanage -p`) for `paths`.
/// Useful as a fallback for third-party Quick Look generators that DirectLook does not render.
pub fn quick_look(paths: &[PathBuf]) -> anyhow::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    std::process::Command::new("/usr/bin/qlmanage")
        .arg("-p")
        .args(paths)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(())
}

/// Converts an image file to `format` (`png`, `jpeg`, `tiff`, `heic`) using macOS `sips`,
/// saving beside the original with a unique filename.
pub fn convert_image(path: &Path, format: &str) -> anyhow::Result<PathBuf> {
    let parent = path.parent().ok_or_else(|| anyhow::anyhow!("missing parent directory"))?;
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "image".into());
    let ext = match format {
        "jpeg" => ".jpg",
        other => &format!(".{other}"),
    };
    let out = crate::fileops::unique_name(parent, &stem, ext);
    let status = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", format])
        .arg(path)
        .arg("--out")
        .arg(&out)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .status()?;
    anyhow::ensure!(status.success(), "sips conversion failed");
    Ok(out)
}

/// Lists the user's macOS Shortcuts names.
pub fn list_shortcuts() -> Vec<String> {
    let Ok(out) = std::process::Command::new("/usr/bin/shortcuts").arg("list").output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// Runs a macOS Shortcut with `paths` as input.
pub fn run_shortcut(name: &str, paths: &[PathBuf]) -> anyhow::Result<()> {
    let mut cmd = std::process::Command::new("/usr/bin/shortcuts");
    cmd.args(["run", name]);
    for p in paths {
        cmd.arg("-i").arg(p);
    }
    cmd.stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    Ok(())
}
