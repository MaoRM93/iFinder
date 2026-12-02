//! File operations, clipboard, inline rename and the native context menu for a FolderView.
//! Everything that can block runs on worker threads or the shell STA thread.

use crate::t;
use std::path::PathBuf;

use futures::channel::oneshot;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use rf_mac::ctxmenu::MenuOutcome;
use rf_mac::fileops::{self, Transfer};

use crate::folder_view::FolderView;
use rf_mac::ctxmenu::ExtraItem;

const MENU_NEW_TAB: u32 = 1;
const MENU_PIN: u32 = 2;
const MENU_COPY_PATH: u32 = 3;
const MENU_TERMINAL: u32 = 4;
const MENU_NEW_FOLDER: u32 = 5;
const MENU_NEW_TEXT: u32 = 6;
const MENU_PASTE: u32 = 7;
const MENU_TAG_BASE: u32 = 100;
const MENU_EXTRACT_HERE: u32 = 10;
const MENU_EXTRACT_TO: u32 = 11;
const MENU_ZIP: u32 = 12;
const MENU_7Z: u32 = 13;
const MENU_TAGS: u32 = 14;
const MENU_OPEN_LOCATION: u32 = 15;
const MENU_BULK_RENAME: u32 = 16;
const MENU_SHELF: u32 = 17;
const MENU_OTHER_OPEN: u32 = 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewFileKind {
    Txt,
    Md,
    Json,
    Docx,
    Pptx,
    Xlsx,
}

impl NewFileKind {
    fn stem_and_ext(self) -> (String, &'static str) {
        match self {
            Self::Txt => (t!("Yeni metin belgesi").to_string(), ".txt"),
            Self::Md => (crate::i18n::tx("", "New Markdown document").to_string(), ".md"),
            Self::Json => (crate::i18n::tx("", "New JSON file").to_string(), ".json"),
            Self::Docx => (crate::i18n::tx("", "New Word document").to_string(), ".docx"),
            Self::Pptx => (crate::i18n::tx("", "New PowerPoint presentation").to_string(), ".pptx"),
            Self::Xlsx => (crate::i18n::tx("", "New Excel workbook").to_string(), ".xlsx"),
        }
    }

    fn initial_bytes(self) -> anyhow::Result<Vec<u8>> {
        match self {
            Self::Txt | Self::Md => Ok(Vec::new()),
            Self::Json => Ok(b"{}\n".to_vec()),
            Self::Docx => fileops::minimal_docx_bytes(),
            Self::Pptx => fileops::minimal_pptx_bytes(),
            Self::Xlsx => fileops::minimal_xlsx_bytes(),
        }
    }
}
const MENU_OTHER_COPY: u32 = 19;
const MENU_OTHER_MOVE: u32 = 20;
const MENU_EXTRACT_SMART: u32 = 21;
const MENU_EXTRACT_PICK: u32 = 22;

/// "photos.tar.gz" → "photos" (pure string work; the unique folder is chosen at extract time).
pub(crate) fn archive_stem(p: &std::path::Path) -> String {
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let lower = name.to_lowercase();
    for suf in [".tar.gz", ".tar.zst", ".tar.xz", ".tar.bz2", ".tgz", ".tzst", ".txz", ".tbz2", ".tbz", ".zip", ".7z", ".rar", ".iso", ".tar", ".gz", ".xz", ".zst", ".bz2"] {
        if lower.ends_with(suf) && name.len() > suf.len() && name.is_char_boundary(name.len() - suf.len()) {
            return name[..name.len() - suf.len()].to_string();
        }
    }
    name
}

/// What "Flatten folder" did, for undo / redo: every file's (old, new) path and the folders it
/// removed.
#[derive(Debug, Clone, Default)]
pub struct Flattened {
    pub moves: Vec<(PathBuf, PathBuf)>,
    pub removed: Vec<PathBuf>,
}

/// Worker of "Flatten folder". `rec` gets every step that happened, also when it fails or is
/// cancelled half way, so even that can be undone.
fn flatten(dir: &std::path::Path, t: &fileops::Tracker, rec: &mut Flattened) -> anyhow::Result<bool> {
    use std::sync::atomic::Ordering;
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)?.flatten() {
            let p = e.path();
            let ft = e.file_type()?;
            if ft.is_dir() && !ft.is_symlink() {
                stack.push(p.clone());
                dirs.push(p);
            } else if d != dir {
                files.push(p);
            }
        }
    }
    let total = files.len() as u32;
    for (i, f) in files.iter().enumerate() {
        if t.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
        (t.on_progress)(total, i as u32, Some(name.clone()));
        let mut dest = dir.join(&name);
        let (stem, ext) = match name.rfind('.') {
            Some(i) if i > 0 => (name[..i].to_string(), name[i..].to_string()),
            _ => (name.clone(), String::new()),
        };
        let mut n = 2;
        while dest.exists() {
            dest = dir.join(format!("{stem} ({n}){ext}"));
            n += 1;
        }
        std::fs::rename(f, &dest)?;
        rec.moves.push((f.clone(), dest));
    }
    // deepest first: a folder is empty once its children are gone
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in dirs {
        if std::fs::remove_dir(&d).is_ok() {
            rec.removed.push(d);
        }
    }
    (t.on_progress)(total, total, None);
    Ok(true)
}

/// Undo of a flatten: the folders come back, every file goes back to where it was. A file
/// that is gone, or whose old place is taken by a new one, is left alone (and reported).
pub(crate) fn unflatten(rec: &Flattened) -> anyhow::Result<bool> {
    // shallowest first (create_dir_all would manage anyway; this keeps it obvious)
    let mut dirs = rec.removed.clone();
    dirs.sort_by_key(|d| d.components().count());
    for d in &dirs {
        std::fs::create_dir_all(d)?;
    }
    let mut failed = 0usize;
    for (old, new) in rec.moves.iter().rev() {
        if old.exists() || !new.exists() {
            failed += 1;
            continue;
        }
        if let Some(parent) = old.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::rename(new, old).is_err() {
            failed += 1;
        }
    }
    anyhow::ensure!(failed == 0, "{failed} {}", t!("dosya eski yerine taşınamadı"));
    Ok(true)
}

/// Redo of a flatten: the same moves again, then the same folders removed (if still empty).
pub(crate) fn reflatten(rec: &Flattened) -> anyhow::Result<bool> {
    let mut failed = 0usize;
    for (old, new) in &rec.moves {
        if new.exists() || !old.exists() || std::fs::rename(old, new).is_err() {
            failed += 1;
        }
    }
    let mut dirs = rec.removed.clone();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for d in dirs {
        let _ = std::fs::remove_dir(&d);
    }
    anyhow::ensure!(failed == 0, "{failed} {}", t!("dosya taşınamadı"));
    Ok(true)
}

fn bg(name: &'static str, f: impl FnOnce() -> anyhow::Result<bool> + Send + 'static) {
    std::thread::Builder::new()
        .name(format!("rf-op-{name}"))
        .spawn(move || {
            if let Err(e) = f() {
                log::warn!("{name}: {e:#}");
            }
        })
        .ok();
}

/// The name (and extension) a shortcut to `name` gets in its own folder. Explorer's "Create
/// shortcut" adds " - Kısayol" and "Paste shortcut" keeps the name (both `.lnk`); on macOS both
/// are symlinks called "<name> bağlantısı" with no extension, the Finder's way of naming a link.
/// The word comes from the existing "Bağlantı" string (Turkish takes the possessive suffix).
pub(crate) fn shortcut_name(name: &str, created: bool) -> (String, &'static str) {
    let _ = created;
    let word = t!("Bağlantı");
    let word = if word == "Bağlantı" { "bağlantısı".to_string() } else { word.to_lowercase() };
    (format!("{name} {word}"), "")
}

impl FolderView {
    pub fn current_dir(&self) -> Option<PathBuf> {
        if let rf_core::Location::Library { file, .. } = self.location() {
            // new items / paste go to the library's default save folder
            return self.library_save_dir(file);
        }
        self.location().path().map(|p| p.to_path_buf())
    }

    /// Default save folder of a library (resolved in the background by `Places`).
    fn library_save_dir(&self, file: &std::path::Path) -> Option<PathBuf> {
        self.library_save.as_ref().filter(|(f, _)| f == file).map(|(_, d)| d.clone())
    }

    /// A shell folder (a phone…) is read-only here: says so and returns true.
    pub(crate) fn shell_read_only(&self, _cx: &mut Context<Self>) -> bool {
        matches!(self.location(), rf_core::Location::Shell { .. })
    }

    pub fn copy_to_clipboard(&mut self, kind: Transfer, _window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.location(), rf_core::Location::Shell { .. }) {
            let _ = cx;
            return;
        }
        let paths = self.selection_paths();
        if paths.is_empty() {
            return;
        }
        let in_archive = self.current_dir().is_some_and(|d| crate::archive_view::is_browsable_path(&d));
        if in_archive {
            // items inside an archive: extract them (Status Center), then the copies go on
            // the clipboard; cut becomes copy
            crate::archive_view::copy_items(cx, paths);
            return;
        }
        // OpenClipboard can wait on other apps: never on the UI thread.
        rf_mac::sta::run(move |owner| {
            if let Err(e) = rf_mac::clipboard::set_files(owner, &paths, kind) {
                log::warn!("clipboard: {e:#}");
            }
        });
    }

    /// Ctrl+Shift+C: plain paths, one per line (Ctrl+Alt+C: with quotes, see `copy_path_with`).
    pub fn copy_path(&mut self, cx: &mut Context<Self>) {
        self.copy_path_with(false, cx)
    }

    pub fn copy_path_with(&mut self, quoted: bool, cx: &mut Context<Self>) {
        let paths = self.selection_paths();
        let q = |s: String| if quoted { format!("\"{s}\"") } else { s };
        // CRLF is what Windows apps expect; macOS text (Terminal, editors) uses LF.
        let sep = "\n";
        let text = if paths.is_empty() {
            self.current_dir().map(|d| q(d.to_string_lossy().into_owned())).unwrap_or_default()
        } else {
            paths.iter().map(|p| q(p.display().to_string())).collect::<Vec<_>>().join(sep)
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Files' "Rotate left / right" on the selected images (JPEG: orientation tag only, others
    /// rotated losslessly through WIC). The list reloads; new thumbnails follow the new mtime.
    pub fn rotate_selection(&mut self, clockwise: bool, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self
            .selection_paths()
            .into_iter()
            .filter(|p| rf_mac::rotate::can_rotate(p) && crate::archive_view::split(p).is_none())
            .collect();
        if paths.is_empty() {
            return;
        }
        let task = cx.background_spawn(async move {
            let mut errors = Vec::new();
            for p in &paths {
                if let Err(e) = rf_mac::rotate::rotate(p, clockwise) {
                    errors.push(format!("{}: {e:#}", p.file_name().unwrap_or_default().to_string_lossy()));
                }
            }
            errors
        });
        cx.spawn_in(window, async move |this, cx| {
            let errors = task.await;
            let _ = this.update_in(cx, |v, window, cx| {
                v.soft_reload(cx);
                if !errors.is_empty() {
                    log::warn!("rotate: {}", errors.join("; "));
                    crate::prompt::show(
                        t!("Döndürülemedi"),
                        Some(errors.join("
")),
                        None,
                        vec![crate::prompt::Button::new(t!("Tamam"), crate::prompt::Kind::Primary, |_, _, _| Ok(()))],
                        window,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shell_read_only(cx) {
            return;
        }
        let Some(dir) = self.current_dir() else { return };
        self.paste_to(dir, window, cx);
    }

    /// Ctrl+Shift+V: paste into the selected folder (falls back to the current one).
    pub fn paste_into_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shell_read_only(cx) {
            return;
        }
        let target = if self.selected_is_single_dir() && !self.selected_is_single_package() { self.selection_paths().into_iter().next() } else { None };
        match target.or_else(|| self.current_dir()) {
            Some(dir) => self.paste_to(dir, window, cx),
            None => {}
        }
    }

    /// Creates shortcuts to the clipboard items in the current folder: Windows' `.lnk` files,
    /// symlinks named "<name> bağlantısı" on macOS.
    pub fn paste_shortcuts(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.shell_read_only(cx) {
            return;
        }
        let Some(dir) = self.current_dir() else { return };
        if rf_mac::ftp::is_ftp(&dir) {
            return;
        }
        let (tx, rx) = oneshot::channel();
        rf_mac::sta::run(move |owner| {
            let _ = tx.send(rf_mac::clipboard::get_files(owner).map_err(|e| log::warn!("paste: {e:#}")).ok().flatten());
        });
        cx.spawn(async move |this, cx| {
            let Ok(Some((paths, _))) = rx.await else { return };
            let work = cx.background_spawn(async move {
                for p in paths {
                    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Kısayol".into());
                    let (base, ext) = shortcut_name(&name, false);
                    // never overwrite: the platform's unique name ("x (2).lnk" / "x bağlantısı 2")
                    let link = rf_mac::fileops::unique_name(&dir, &base, ext);
                    if let Err(e) = rf_mac::shortcut::create(&link, &p) {
                        log::warn!("shortcut {link:?}: {e:#}");
                    }
                }
            });
            work.await;
            let _ = this.update(cx, |v, cx| v.refresh(cx));
        })
        .detach();
    }

    pub(crate) fn paste_to(&mut self, dir: PathBuf, _window: &mut Window, cx: &mut Context<Self>) {
        self.paste_to_kind(dir, None, cx);
    }

    pub fn move_here(&mut self, cx: &mut Context<Self>) {
        if self.shell_read_only(cx) { return; }
        if let Some(dir) = self.current_dir() { self.paste_to_kind(dir, Some(Transfer::Move), cx); }
    }

    pub fn duplicate_items(&mut self, cx: &mut Context<Self>) {
        if self.shell_read_only(cx) { return; }
        let mut groups: std::collections::BTreeMap<PathBuf, Vec<PathBuf>> = Default::default();
        for p in self.selection_paths() {
            if let Some(parent) = p.parent() { groups.entry(parent.to_path_buf()).or_default().push(p); }
        }
        for (dir, paths) in groups { crate::status_center::transfer(cx, Transfer::Copy, paths, dir); }
    }

    fn paste_to_kind(&mut self, dir: PathBuf, force: Option<Transfer>, cx: &mut Context<Self>) {
        // GetClipboardData can block on a slow source app (delayed rendering).
        let (tx, rx) = oneshot::channel();
        rf_mac::sta::run(move |owner| {
            let _ = tx.send(rf_mac::clipboard::get_files(owner).map_err(|e| log::warn!("paste: {e:#}")).ok().flatten());
        });
        if rf_mac::ftp::is_ftp(&dir) {
            // FTP: upload the clipboard files (folders are skipped), then refresh
            let url = dir.to_string_lossy().into_owned();
            cx.spawn(async move |this, cx| {
                if let Ok(Some((paths, _))) = rx.await {
                    let work = cx.background_spawn(async move {
                        for p in paths.iter().filter(|p| p.is_file()) {
                            if let Err(e) = rf_mac::ftp::upload(p, &url) {
                                log::warn!("ftp upload {p:?}: {e}");
                            }
                        }
                    });
                    work.await;
                    let _ = this.update(cx, |v, cx| v.refresh(cx));
                }
            })
            .detach();
            return;
        }
        cx.spawn(async move |this, cx| {
            let clip = rx.await.ok().flatten();
            // No files with paths: files that live only in the program that copied them (a remote desktop session, a tool that
            // carries the clipboard between PCs) are pasted from that program's own data (`rf_mac::vfiles`).
            if clip.is_none() && !rf_mac::vfiles::clipboard_has() {
                return;
            }
            let _ = cx.update(|cx| {
                let _ = &this;
                match clip {
                    Some((paths, kind)) => crate::status_center::transfer(cx, force.unwrap_or(kind), paths, dir),
                    None => crate::status_center::paste_virtual(cx, dir, |_, _| {}),
                }
            });
        })
        .detach();
    }

    /// Deletes the selection, asking first per Settings → "Confirm before deleting".
    pub fn delete_selected(&mut self, permanent: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.shell_read_only(cx) {
            return;
        }
        let paths = self.selection_paths();
        self.delete_paths(paths, permanent, window, cx);
    }

    /// Deletes `paths` the way the selection is deleted (the same question first, the same Status Center work). The sidebar's
    /// folder menu uses it for the folder it was opened on (issue 53).
    pub fn delete_paths(&mut self, paths: Vec<PathBuf>, permanent: bool, window: &mut Window, cx: &mut Context<Self>) {
        use crate::settings::DeletePref;
        if paths.is_empty() {
            return;
        }
        // inside an archive: remove the entries from it (always asks: there is no recycle bin).
        // An archive file itself splits as its own root (an empty inner path): that is a plain
        // file to delete (#11: deleting a .zip asked to delete "" from inside it and failed)
        let inside = |p: &PathBuf| crate::archive_view::split_inside(p);
        if let Some((archive, _)) = inside(&paths[0]) {
            let inners: Vec<String> = paths
                .iter()
                .filter_map(|p| inside(p).filter(|(a, _)| *a == archive))
                .map(|(_, i)| i.to_string_lossy().replace('\\', "/"))
                .collect();
            let what = if inners.len() == 1 { format!("\"{}\"", inners[0].rsplit('/').next().unwrap_or_default()) } else { crate::i18n::items(inners.len()) };
            crate::prompt::show(
                t!("Arşivden silinsin mi?"),
                Some(format!("{what} {}", t!("arşivden kalıcı olarak silinecek."))),
                None,
                vec![
                    crate::prompt::Button::new(t!("Sil"), crate::prompt::Kind::Danger, move |_, _, cx| {
                        crate::archive_view::delete_inside(cx, archive.clone(), inners.clone());
                        Ok(())
                    }),
                    crate::prompt::Button::cancel(),
                ],
                window,
                cx,
            );
            return;
        }
        let ask = match cx.global::<crate::settings::Settings>().confirm_delete {
            DeletePref::Always => true,
            DeletePref::PermanentOnly => permanent,
            DeletePref::Never => false,
        };
        if !ask {
            crate::status_center::delete(cx, paths, permanent);
            return;
        }
        let what = if paths.len() == 1 {
            format!("\"{}\"", rf_core::history::display_name(&paths[0]))
        } else {
            crate::i18n::items(paths.len())
        };
        let (title, msg) = if permanent {
            (t!("Kalıcı olarak silinsin mi?"), format!("{what} {}", t!("geri alınamayacak şekilde silinecek.")))
        } else {
            (t!("Geri dönüşüm kutusuna taşınsın mı?"), format!("{what} {}", t!("geri dönüşüm kutusuna taşınacak.")))
        };
        crate::prompt::show(
            title,
            Some(msg),
            None,
            vec![
                crate::prompt::Button::new(t!("Sil"), if permanent { crate::prompt::Kind::Danger } else { crate::prompt::Kind::Primary }, move |_, _, cx| {
                    crate::status_center::delete(cx, paths.clone(), permanent);
                    Ok(())
                }),
                crate::prompt::Button::cancel(),
            ],
            window,
            cx,
        );
    }

    pub fn create_new(&mut self, folder: bool, cx: &mut Context<Self>) {
        if !folder {
            self.create_new_file(NewFileKind::Txt, cx);
            return;
        }
        if self.shell_read_only(cx) {
            return;
        }
        let Some(dir) = self.current_dir() else { return };
        if let Some((archive, inner)) = crate::archive_view::split(&dir) {
            let taken: Vec<String> = self.entries.iter().map(|e| e.name.to_string()).collect();
            let inner = inner.to_string_lossy().replace('\\', "/").trim_matches('/').to_string();
            let name = crate::archive_view::unique_name(t!("Yeni klasör"), "", &taken);
            crate::archive_view::mkdir_inside(cx, archive, inner, name.clone());
            self.set_reselect(name);
            return;
        }
        let name = t!("Yeni klasör").to_string();
        let task = cx.background_spawn(async move { fileops::new_folder(&dir, &name) });
        cx.spawn(async move |this, cx| match task.await {
            Ok(path) => {
                crate::undo::push(crate::undo::UndoOp::Created { path: path.clone() });
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                let _ = this.update(cx, |v, cx| {
                    v.expect_new_item(name, cx);
                });
            }
            Err(e) => log::warn!("create_new failed: {e}"),
        })
        .detach();
    }

    pub fn create_new_file(&mut self, kind: NewFileKind, cx: &mut Context<Self>) {
        if self.shell_read_only(cx) {
            return;
        }
        let Some(dir) = self.current_dir() else { return };
        let (stem, ext) = kind.stem_and_ext();
        if let Some((archive, inner)) = crate::archive_view::split(&dir) {
            let taken: Vec<String> = self.entries.iter().map(|e| e.name.to_string()).collect();
            let inner = inner.to_string_lossy().replace('\\', "/").trim_matches('/').to_string();
            let name = crate::archive_view::unique_name(&stem, ext, &taken);
            let tmp = std::env::temp_dir().join(format!("Brysk-new-{}", std::process::id()));
            let file = tmp.join(&name);
            match kind.initial_bytes().and_then(|bytes| {
                std::fs::create_dir_all(&tmp)?;
                std::fs::write(&file, bytes)?;
                Ok(())
            }) {
                Ok(()) => {
                    crate::archive_view::add_temp_into(cx, archive, std::path::PathBuf::from(inner), file);
                    self.set_reselect(name);
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&file);
                    log::warn!("create_new_file in archive failed: {e}");
                }
            }
            return;
        }
        let task = cx.background_spawn(async move {
            let bytes = kind.initial_bytes()?;
            fileops::new_file(&dir, &stem, ext, &bytes)
        });
        cx.spawn(async move |this, cx| match task.await {
            Ok(path) => {
                crate::undo::push(crate::undo::UndoOp::Created { path: path.clone() });
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
                let _ = this.update(cx, |v, cx| {
                    v.expect_new_item(name, cx);
                });
            }
            Err(e) => log::warn!("create_new_file failed: {e}"),
        })
        .detach();
    }

    /// "Create folder with selection": a new folder here, the selected items moved into it,
    /// then rename the folder inline.
    pub fn folder_with_selection(&mut self, items: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(dir) = self.current_dir() else { return };
        if items.is_empty() {
            return;
        }
        let name = t!("Yeni klasör").to_string();
        let task = cx.background_spawn(async move { fileops::new_folder(&dir, &name) });
        cx.spawn(async move |this, cx| {
            if let Ok(folder) = task.await {
                let name = folder.file_name().map(|n| n.to_string_lossy().into_owned());
                let _ = this.update(cx, |v, cx| {
                    crate::status_center::transfer(cx, Transfer::Move, items, folder.clone());
                    v.expect_new_item(name, cx);
                });
            }
        })
        .detach();
    }

    /// "Flatten folder": every file in the subfolders of `dir` moves up into `dir` (unique
    /// names on collisions), then the emptied subfolders are removed. Asks first.
    pub fn flatten_folder(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = rf_core::history::display_name(&dir);
        crate::prompt::show(
            t!("Klasör düzleştirilsin mi?"),
            Some(format!("{} \"{name}\" {}", t!("Alt klasörlerdeki tüm dosyalar"), t!("içine taşınır ve boş kalan alt klasörler silinir."))),
            None,
            vec![
                crate::prompt::Button::new(t!("Düzleştir"), crate::prompt::Kind::Primary, move |_, _, cx| {
                    let dir = dir.clone();
                    crate::status_center::start(cx, format!("{} {name}", t!("Düzleştiriliyor:")), move |t| {
                        let mut rec = Flattened::default();
                        let r = flatten(&dir, &t, &mut rec);
                        if !rec.moves.is_empty() || !rec.removed.is_empty() {
                            crate::undo::push(crate::undo::UndoOp::Flattened { dir: dir.clone(), rec });
                        }
                        r
                    });
                    Ok(())
                }),
                crate::prompt::Button::cancel(),
            ],
            window,
            cx,
        );
    }

    pub fn begin_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shell_read_only(cx) {
            return;
        }
        let Some(ei) = self.cursor_entry() else { return };
        let e = self.entry(ei);
        // Extensions hidden: edit only the name and keep the extension (as Explorer does)
        let name = match self.hidden_extension(ei, cx) {
            Some(_) => e.name[..e.stem_len()].to_string(),
            None => e.name.to_string(),
        };
        let sel_end = if e.is_dir() && !e.is_package() { name.len() } else { e.stem_len().min(name.len()) };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_rename(window, cx),
            _ => {}
        });
        input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_selected_range(0..sel_end, cx);
        });
        self.set_renaming(Some((ei, input)), Some(sub));
        cx.notify();
    }

    pub fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_renaming(None, None);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The extension (with its dot) that the list hides for this entry, if any.
    fn hidden_extension(&self, ei: u32, cx: &App) -> Option<String> {
        let e = self.entry(ei);
        let hidden = !cx.global::<crate::settings::Settings>().show_extensions
            && (e.is_package() || (!e.is_dir() && !e.ext.is_empty()));
        hidden.then(|| e.name[e.stem_len()..].to_string())
    }

    pub fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((ei, input)) = self.renaming.take() else { return };
        let value = input.read(cx).value();
        let typed = value.to_string();
        let new_name = match self.hidden_extension(ei, cx) {
            Some(ext) if !typed.is_empty() => format!("{typed}{ext}"),
            _ => typed,
        };
        let old = self.entry(ei).name.to_string();
        self.set_renaming(None, None);
        // the list has the keyboard again from here on: a dialog opened below gives it back to the list when it closes
        window.focus(&self.focus, cx);
        if let Err(error) = rf_core::rename::validate(&new_name) {
            crate::prompt::notice(crate::t!("Yeniden adlandır"), format!("{new_name}\n\n{error}"), window, cx);
            cx.notify();
            return;
        }
        // Inside an archive: rewrite the archive with the new name. An archive file ITSELF splits as its own root, with an empty
        // inner path, and is a plain file to rename (issue 36: "after zip something, I couldn't rename the .zip", with "not found"
        // in the Status Center: the .zip was asked to rename "" inside itself. The same mistake as issue 11's delete).
        if !new_name.is_empty() && new_name != old {
            let from_path = self.parent_of(ei).map(|d| d.join(&old));
            if let Some((archive, inner)) = from_path.as_deref().and_then(crate::archive_view::split_inside) {
                let inner = inner.to_string_lossy().replace('\\', "/");
                crate::archive_view::rename_inside(cx, archive, inner, new_name.clone());
                self.set_reselect(new_name);
                cx.notify();
                return;
            }
        }
        if !new_name.is_empty() && new_name != old {
            if let Some(dir) = self.parent_of(ei).map(|d| d.to_path_buf()) {
                let from = dir.join(&old);
                let to = dir.join(&new_name);
                self.set_reselect(new_name.clone());
                // (the row shows the new name at once, not the old one until the watcher has seen the rename)
                self.show_renamed(&old, &new_name);
                // Explorer-style warning when a file's extension changes.
                let ext = |n: &str| std::path::Path::new(n).extension().map(|e| e.to_string_lossy().to_lowercase());
                let warn = cx.global::<crate::settings::Settings>().warn_extension_change;
                // (a dialog of our own, in the window: it was a Windows message box, which opened behind the window, issue 30)
                let asks = warn && (!self.entry(ei).is_dir() || self.entry(ei).is_package()) && ext(&old).is_some() && ext(&old) != ext(&new_name);
                let confirm_rx = if asks {
                    let msg = crate::t!("Dosya adı uzantısını değiştirirseniz dosya kullanılamaz hale gelebilir. Değiştirmek istediğinizden emin misiniz?").to_string();
                    Some(crate::prompt::ask(crate::t!("Dosya adı uzantısı"), msg, window, cx))
                } else {
                    None
                };
                let handle = window.window_handle();
                let (f2, n2) = (from.clone(), new_name.clone());
                cx.spawn(async move |this, cx| {
                    if let Some(r) = confirm_rx {
                        if !r.await.unwrap_or(false) {
                            let _ = this.update(cx, |v, cx| v.rename_failed(cx));
                            return;
                        }
                    }
                    // Another item already has that name (a case-only change is fine): say so
                    // plainly instead of the shell's "parameter is incorrect".
                    let (src, dst) = (f2.clone(), f2.with_file_name(&n2));
                    let clash = cx
                        .background_spawn(async move {
                            let case_only = src.to_string_lossy().to_lowercase() == dst.to_string_lossy().to_lowercase();
                            !case_only && std::fs::symlink_metadata(&dst).is_ok()
                        })
                        .await;
                    if clash {
                        let msg = format!("{}\n\n{}", n2, crate::t!("Bu adda bir öğe zaten var. Başka bir ad deneyin."));
                        let _ = handle.update(cx, |_, window, cx| crate::prompt::notice(crate::t!("Yeniden adlandır"), msg, window, cx));
                        let _ = this.update(cx, |v, cx| v.rename_failed(cx));
                        return;
                    }
                    let (tx, rx) = oneshot::channel::<anyhow::Result<bool>>();
                    bg("rename", move || {
                        let _ = tx.send(fileops::rename(&f2, &n2));
                        Ok(true)
                    });
                    match rx.await {
                        Ok(Ok(true)) => {
                            crate::undo::push(crate::undo::UndoOp::Renamed { from: from.clone(), to: to.clone() });
                            let _ = cx.update(|cx| {
                                crate::tags::update(cx, |t| t.moved(&from, &to));
                                // a pinned folder renamed in the list: its pin follows it
                                crate::places::pins_follow(cx, &from, Some(&to));
                            });
                        }
                        other => {
                            if let Ok(Err(e)) = other {
                                log::warn!("rename: {e:#}");
                            }
                            // nothing to wait for
                            let _ = this.update(cx, |v, cx| v.rename_failed(cx));
                        }
                    }
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// The classic Explorer context menu (Shift+right-click) for the selection or background.
    pub fn show_native_menu(&mut self, background: bool, cx: &mut Context<Self>) {
        let Some(dir) = self.current_dir() else { return };
        let items = if background { Vec::new() } else { self.selection_paths() };
        let background = background || items.is_empty();
        // From the listing, not the disk: a stat here could hang on an offline network path.
        let single_dir = items.len() == 1 && self.selected_is_single_dir();
        let item = |id: u32, label: &str| ExtraItem { id, label: label.to_string(), enabled: true };
        let extra: Vec<ExtraItem> = if background {
            vec![
                item(MENU_NEW_FOLDER, t!("Yeni klasör\tCtrl+Shift+N")),
                item(MENU_NEW_TEXT, t!("Yeni metin belgesi")),
                ExtraItem { id: MENU_PASTE, label: t!("Yapıştır\tCtrl+V").into(), enabled: rf_mac::clipboard::can_paste() },
                item(MENU_TERMINAL, t!("Terminalde aç")),
                item(MENU_COPY_PATH, t!("Yolu kopyala")),
            ]
        } else {
            let mut v = Vec::new();
            if self.is_search() && items.len() == 1 {
                v.push(item(MENU_OPEN_LOCATION, t!("Dosya konumunu aç")));
            }
            if single_dir {
                v.push(item(MENU_NEW_TAB, t!("Yeni sekmede aç")));
                v.push(item(MENU_PIN, t!("Kenar çubuğuna sabitle")));
                v.push(item(MENU_TERMINAL, t!("Terminalde aç")));
            }
            v.push(item(MENU_COPY_PATH, t!("Yolu kopyala\tCtrl+Shift+C")));
            if items.len() > 1 && !self.is_search() {
                v.push(item(MENU_BULK_RENAME, t!("Toplu yeniden adlandır…\tF2")));
            }
            if !items.is_empty() && items.iter().all(|p| rf_archive::is_supported(p)) {
                v.push(item(MENU_EXTRACT_HERE, t!("Buraya çıkar")));
                v.push(item(MENU_EXTRACT_SMART, t!("Akıllı çıkar")));
                if items.len() == 1 {
                    v.push(item(MENU_EXTRACT_TO, &format!("{} {}\\", t!("Klasöre çıkar:"), archive_stem(&items[0]))));
                } else {
                    v.push(item(MENU_EXTRACT_TO, t!("Her birini kendi klasörüne çıkar")));
                }
                v.push(item(MENU_EXTRACT_PICK, t!("Şuraya çıkar…")));
            }
            v.push(item(MENU_ZIP, t!("ZIP olarak sıkıştır")));
            v.push(item(MENU_7Z, t!("7z olarak sıkıştır")));
            v.push(item(MENU_TAGS, t!("Etiketle…")));
            v.push(item(MENU_SHELF, t!("Rafa ekle\tCtrl+Shift+S")));
            if self.dual {
                if single_dir {
                    v.push(item(MENU_OTHER_OPEN, t!("Diğer panelde aç")));
                }
                v.push(item(MENU_OTHER_COPY, t!("Diğer panele kopyala")));
                v.push(item(MENU_OTHER_MOVE, t!("Diğer panele taşı")));
            }
            v
        };
        let target_dir = if single_dir { items[0].clone() } else { dir.clone() };
        let tag_items = items.clone();
        let paste_dir_ui = dir.clone();
        let (tx, rx) = oneshot::channel::<(MenuOutcome, Option<(Vec<PathBuf>, Transfer)>)>();
        // Read Shift here: the shell thread has its own input state.
        let extended = rf_mac::input::shift_down();
        rf_mac::sta::run(move |owner| {
            let pt = rf_mac::input::cursor_pos();
            let r = if background {
                rf_mac::ctxmenu::show_for_background(owner, &dir, pt, extended, &extra)
            } else {
                rf_mac::ctxmenu::show_for_items(owner, &items, pt, extended, &extra)
            };
            let r = r.unwrap_or_else(|e| {
                log::warn!("context menu: {e:#}");
                MenuOutcome::Dismissed
            });
            // Read the clipboard right here on the shell thread; the UI starts the transfer.
            let clip = if r == MenuOutcome::Custom(MENU_PASTE) {
                rf_mac::clipboard::get_files(owner).ok().flatten()
            } else {
                None
            };
            let _ = tx.send((r, clip));
        });
        cx.spawn(async move |this, cx| {
            let (outcome, clip) = rx.await.unwrap_or((MenuOutcome::Dismissed, None));
            let _ = this.update(cx, |v, cx| match outcome {
                MenuOutcome::Custom(MENU_PASTE) => {
                    if let Some((paths, kind)) = clip {
                        crate::status_center::transfer(cx, kind, paths, paste_dir_ui.clone());
                    } else if rf_mac::vfiles::clipboard_has() {
                        crate::status_center::paste_virtual(cx, paste_dir_ui.clone(), |_, _| {});
                    }
                }
                MenuOutcome::Rename => {
                    v.request_rename();
                    cx.notify();
                }
                MenuOutcome::Custom(MENU_NEW_FOLDER) => v.create_new(true, cx),
                MenuOutcome::Custom(MENU_NEW_TEXT) => v.create_new(false, cx),
                MenuOutcome::Custom(MENU_COPY_PATH) => v.copy_path(cx),
                MenuOutcome::Custom(MENU_TERMINAL) => {
                    let d = target_dir.clone();
                    std::thread::spawn(move || {
                        let _ = rf_mac::shell::open_terminal(&d);
                    });
                }
                MenuOutcome::Custom(MENU_NEW_TAB) => {
                    cx.emit(crate::folder_view::FolderEvent::OpenInNewTab(rf_core::Location::Path(target_dir.clone())))
                }
                MenuOutcome::Custom(MENU_PIN) => v.pin(target_dir.clone(), cx),
                MenuOutcome::Custom(id @ (MENU_EXTRACT_HERE | MENU_EXTRACT_TO | MENU_EXTRACT_SMART)) => {
                    use crate::status_center::ExtractTo;
                    let to = match id {
                        MENU_EXTRACT_HERE => ExtractTo::Here,
                        MENU_EXTRACT_TO => ExtractTo::Named,
                        _ => ExtractTo::Smart,
                    };
                    crate::status_center::extract_to(cx, tag_items.clone(), to);
                }
                MenuOutcome::Custom(MENU_EXTRACT_PICK) => crate::status_center::extract_pick(cx, tag_items.clone()),
                MenuOutcome::Custom(id @ (MENU_ZIP | MENU_7Z)) => {
                    let format = if id == MENU_ZIP { rf_archive::Format::Zip } else { rf_archive::Format::SevenZ };
                    if let Some(first) = tag_items.first() {
                        let dir = first.parent().map(|p| p.to_path_buf()).unwrap_or_default();
                        let stem = if tag_items.len() == 1 {
                            first.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Arşiv".into())
                        } else {
                            rf_core::history::display_name(&dir)
                        };
                        let dest = dir.join(format!("{stem}.{}", format.extension()));
                        crate::status_center::compress(cx, tag_items.clone(), dest, format);
                    }
                }
                MenuOutcome::Custom(MENU_TAGS) => v.tag_menu(tag_items.clone(), cx),
                MenuOutcome::Custom(MENU_SHELF) => cx.emit(crate::folder_view::FolderEvent::AddToShelf(tag_items.clone())),
                MenuOutcome::Custom(MENU_OTHER_OPEN) => {
                    cx.emit(crate::folder_view::FolderEvent::OpenInOtherPane(rf_core::Location::Path(target_dir.clone())))
                }
                MenuOutcome::Custom(id @ (MENU_OTHER_COPY | MENU_OTHER_MOVE)) => {
                    let kind = if id == MENU_OTHER_COPY { Transfer::Copy } else { Transfer::Move };
                    cx.emit(crate::folder_view::FolderEvent::ToOtherPane(kind, tag_items.clone()))
                }
                MenuOutcome::Custom(MENU_BULK_RENAME) => cx.emit(crate::folder_view::FolderEvent::BulkRename(tag_items.clone())),
                MenuOutcome::Custom(MENU_OPEN_LOCATION) => {
                    if let Some(p) = tag_items.first() {
                        if let (Some(parent), Some(name)) = (p.parent(), p.file_name()) {
                            v.set_reselect(name.to_string_lossy().into_owned());
                            v.navigate(rf_core::Location::Path(parent.to_path_buf()), cx);
                        }
                    }
                }
                _ => {}
            });
        })
        .detach();
    }

    /// Starts an OLE drag of the selection (to Explorer, the desktop, another tab…).
    pub fn start_drag_out(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        drag_paths_out(self.selection_paths());
    }
}

/// An OLE drag of `items` out of the window (the selection, or a recent item of the Home page).
pub(crate) fn drag_paths_out(items: Vec<PathBuf>) {
    {
        if items.is_empty() {
            return;
        }
        let ui_thread = 0u32;
        rf_mac::sta::run(move |owner| {
            if let Err(e) = rf_mac::dnd::drag_out(owner, ui_thread, &items) {
                log::warn!("drag: {e:#}");
            }
        });
    }
}

impl FolderView {
    /// Files dropped onto `dest` (a folder row or the current folder background).
    pub fn drop_into(&mut self, dest: PathBuf, paths: &ExternalPaths, cx: &mut Context<Self>) {
        let sources: Vec<PathBuf> = paths.paths().to_vec();
        if dest.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")) {
            crate::status_center::start(cx, t!("Şununla aç").into(), move |_| {
                for path in sources { rf_mac::shell::open_with_app(&path, &dest)?; }
                Ok(true)
            });
            return;
        }
        if sources.is_empty() || rf_mac::dnd::is_invalid_drop(&sources, &dest) {
            return;
        }
        let (ctrl, shift) = (rf_mac::input::alt_down(), rf_mac::input::cmd_down());
        let kind = rf_mac::dnd::default_transfer(&sources, &dest, ctrl, shift);
        crate::status_center::transfer(cx, kind, sources, dest);
    }

    /// Second popup listing tags (● = every selected item has it); picking toggles the tag.
    pub fn tag_menu(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        crate::tags::import_finder(cx, &paths);
        let store = &cx.global::<crate::tags::Tags>().0;
        let items: Vec<ExtraItem> = store
            .defs
            .iter()
            .map(|d| {
                let all = paths.iter().all(|p| store.has(p, d.id));
                ExtraItem { id: MENU_TAG_BASE + d.id, label: format!("{}  {}", if all { "●" } else { "○" }, crate::i18n::td(&d.name)), enabled: true }
            })
            .collect();
        let (tx, rx) = oneshot::channel::<Option<u32>>();
        rf_mac::sta::run(move |owner| {
            let pt = rf_mac::input::cursor_pos();
            let _ = tx.send(rf_mac::ctxmenu::show_simple(owner, pt, &items));
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Some(id)) = rx.await {
                let _ = this.update(cx, |_, cx| {
                    crate::tags::update(cx, |t| t.toggle(&paths, id - MENU_TAG_BASE));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn pin(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let current: Vec<PathBuf> = self.places_pinned_paths(cx);
        crate::settings::update(cx, |s| {
            let mut v = s.pinned.clone().unwrap_or(current);
            if !v.contains(&dir) {
                v.push(dir);
            }
            s.pinned = Some(v);
        });
        self.refresh_places(cx);
    }

    /// System Get Info window for the selection (or the current folder when nothing is selected).
    pub fn properties(&self, _cx: &mut App) {
        let mut paths = self.selection_paths();
        if paths.is_empty() {
            paths.extend(self.current_dir());
        }
        std::thread::spawn(move || {
            if let Err(e) = rf_mac::shell::show_info(&paths) {
                log::warn!("show_info: {e:#}");
            }
        });
    }

    /// Opens the selected files with an application selected from the system’s “Open with” list.
    /// A program that cannot be started is told to the user: this was asked for by name.
    pub fn open_selection_in(&mut self, program: String, window: &mut Window, cx: &mut Context<Self>) {
        let files = self.selection_paths();
        if files.is_empty() {
            return;
        }
        let (tx, rx) = oneshot::channel::<Option<String>>();
        for (file, is_dir) in self.selection_with_kind() {
            crate::places::record_access(&file, is_dir, cx);
        }
        let started = program.clone();
        std::thread::spawn(move || {
            let mut failed = None;
            for f in &files {
                if let Err(e) = rf_mac::shell::open_with_app(f, std::path::Path::new(&started)) {
                    log::warn!("open with {started:?}: {e:#}");
                    failed = Some(format!("{e:#}"));
                    break;
                }
            }
            let _ = tx.send(failed);
        });
        cx.spawn_in(window, async move |_, cx| {
            if let Ok(Some(why)) = rx.await {
                let _ = cx.update(|window, cx| {
                    crate::prompt::show(
                        format!("{}: {}", t!("Program başlatılamadı"), std::path::Path::new(&program).file_stem().and_then(|s| s.to_str()).unwrap_or(&program)),
                        Some(format!("{program}\n{why}")),
                        None,
                        vec![crate::prompt::Button::new(t!("Tamam"), crate::prompt::Kind::Primary, |_, _, _| Ok(()))],
                        window,
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    pub fn open_with(&self) {
        if let Some(p) = self.selection_paths().into_iter().next() {
            rf_mac::sta::run(move |_| {
                let _ = rf_mac::shell::open_with(&p);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's `test` macro would shadow the built-in one
    use super::{Flattened, fileops, flatten, reflatten, unflatten};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    fn tree(root: &std::path::Path) {
        std::fs::create_dir_all(root.join("Gün1/derin")).unwrap();
        std::fs::create_dir_all(root.join("Gün2")).unwrap();
        std::fs::create_dir_all(root.join("bos")).unwrap();
        std::fs::write(root.join("kok.txt"), b"kok").unwrap();
        std::fs::write(root.join("Gün1/a.mp4"), b"a1").unwrap();
        std::fs::write(root.join("Gün1/derin/a.mp4"), b"a2").unwrap();
        std::fs::write(root.join("Gün2/b.mp4"), b"b").unwrap();
    }

    fn listing(root: &std::path::Path) -> Vec<(String, Option<Vec<u8>>)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let rel = e.path().strip_prefix(root).unwrap().to_string_lossy().into_owned();
                if e.path().is_dir() {
                    stack.push(e.path());
                    out.push((rel, None));
                } else {
                    out.push((rel, Some(std::fs::read(e.path()).unwrap())));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn flatten_undo_redo() {
        let root = std::env::temp_dir().join(format!("rf-flatten-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        tree(&root);
        let before = listing(&root);
        let t = fileops::Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false)));

        let mut rec = Flattened::default();
        assert!(flatten(&root, &t, &mut rec).unwrap());
        let flat = listing(&root);
        // same-named files don't overwrite each other; every folder is gone
        assert_eq!(flat.iter().filter(|(_, c)| c.is_none()).count(), 0, "{flat:?}");
        assert_eq!(flat.len(), 4, "{flat:?}");
        assert!(root.join("a (2).mp4").exists());
        assert_eq!(rec.moves.len(), 3);
        assert_eq!(rec.removed.len(), 4); // Gün1, Gün1/derin, Gün2, bos

        assert!(unflatten(&rec).unwrap());
        assert_eq!(listing(&root), before); // folders (also the empty one) and files back

        assert!(reflatten(&rec).unwrap());
        assert_eq!(listing(&root), flat);

        // a file deleted after flattening: the rest still goes back, the miss is reported
        std::fs::remove_file(root.join("b.mp4")).unwrap();
        assert!(unflatten(&rec).is_err());
        assert!(root.join("Gün1/derin/a.mp4").exists() && root.join("Gün1/a.mp4").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
