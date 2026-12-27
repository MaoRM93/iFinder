//! File operations.
//!
//! Copy and move are plain POSIX calls here (the Windows version goes through the shell's
//! IFileOperation for its undo record and Recycle-Bin behavior). The tracked variants keep the
//! same progress/cancel contract the Status Center uses; the parallel engine and byte-for-byte
//! verification are in `fastcopy`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Copy,
    Move,
}

impl Transfer {
    pub fn other(self) -> Transfer {
        match self {
            Transfer::Copy => Transfer::Move,
            Transfer::Move => Transfer::Copy,
        }
    }
}

/// Counts bytes for the progress bar.
pub struct ByteProgress {
    done: AtomicU64,
    total: AtomicU64,
}

impl Default for ByteProgress {
    fn default() -> Self {
        Self::new()
    }
}

impl ByteProgress {
    pub fn new() -> Self {
        Self { done: AtomicU64::new(0), total: AtomicU64::new(0) }
    }
    pub fn set(&self, done: u64, total: u64) {
        self.done.store(done, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }
    pub fn add(&self, n: u64) {
        self.done.fetch_add(n, Ordering::Relaxed);
    }
    pub fn get(&self) -> (u64, u64) {
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed))
    }
}

/// Progress, cancellation, pause and rate limit for one transfer, as the Status Center holds
/// them. Same fields as the Windows tracker so `rf-app` is unchanged.
pub struct Tracker {
    pub bytes: Arc<ByteProgress>,
    pub on_progress: Box<dyn Fn(u32, u32, Option<String>) + Send + Sync>,
    pub cancel: Arc<AtomicBool>,
    pub results: std::sync::Mutex<Vec<(PathBuf, PathBuf)>>,
    pub paused: Arc<AtomicBool>,
    pub limit: AtomicU64,
    pub verify: AtomicU8,
    pub ask: Option<Box<dyn Fn(&[crate::fastcopy::Conflict]) -> Option<Vec<crate::fastcopy::Resolve>> + Send + Sync>>,
}

impl Tracker {
    pub fn set_verify(&self, v: crate::fastcopy::Verify) {
        self.verify.store(v as u8, Ordering::Relaxed);
    }
    pub fn verify_mode(&self) -> crate::fastcopy::Verify {
        match self.verify.load(Ordering::Relaxed) {
            1 => crate::fastcopy::Verify::Quick,
            2 => crate::fastcopy::Verify::Full,
            _ => crate::fastcopy::Verify::Off,
        }
    }

    pub fn new(on_progress: Box<dyn Fn(u32, u32, Option<String>) + Send + Sync>, cancel: Arc<AtomicBool>) -> Self {
        Self {
            bytes: Arc::new(ByteProgress::new()),
            on_progress,
            cancel,
            results: std::sync::Mutex::new(Vec::new()),
            paused: Arc::new(AtomicBool::new(false)),
            limit: AtomicU64::new(0),
            verify: AtomicU8::new(0),
            ask: None,
        }
    }
}

/// Whether a name is taken, including by a dangling symlink (which `Path::exists` misses).
fn taken(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// A name not taken in `dir`, the Finder's new-item style: "report.txt", "report 2.txt", …
pub fn unique_name(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let fmt = |n: u32| if n <= 1 { format!("{stem}{ext}") } else { format!("{stem} {n}{ext}") };
    let mut n = 1;
    loop {
        let p = dir.join(fmt(n));
        if !taken(&p) {
            return p;
        }
        n += 1;
    }
}

/// The Finder's duplicate name for a file: "report copy.txt", then "report copy 2.txt".
pub fn duplicate_name(dir: &Path, name: &str) -> PathBuf {
    duplicate_name_in(dir, name, false)
}

/// [`duplicate_name`] for an item that may be a folder. A folder's dots are part of its name,
/// so "Photos.2024" becomes "Photos.2024 copy", not "Photos copy.2024".
pub fn duplicate_name_in(dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    duplicate_name_avoiding(dir, name, is_dir, &std::collections::HashSet::new())
}

/// [`duplicate_name_in`] that also avoids names already planned by the same operation (two
/// sources with one name pasted together must not be given the same destination).
pub fn duplicate_name_avoiding(dir: &Path, name: &str, is_dir: bool, avoid: &std::collections::HashSet<PathBuf>) -> PathBuf {
    let p = Path::new(name);
    let (stem, ext) = if is_dir {
        (name.to_string(), String::new())
    } else {
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| name.to_string());
        let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        (stem, ext)
    };
    let mut n = 1;
    loop {
        let candidate = if n == 1 { format!("{stem} copy{ext}") } else { format!("{stem} copy {n}{ext}") };
        let candidate = dir.join(candidate);
        if !taken(&candidate) && !avoid.contains(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// Renames `path` inside its folder. `false` when the name did not change.
pub fn rename(path: &Path, new_name: &str) -> anyhow::Result<bool> {
    if new_name.is_empty()
        || new_name == "."
        || new_name == ".."
        || new_name.contains('/')
        || new_name.contains('\0')
    {
        anyhow::bail!("invalid file name");
    }
    let Some(parent) = path.parent() else { return Ok(false) };
    if path.file_name().is_some_and(|n| n == new_name) {
        return Ok(false);
    }
    let to = parent.join(new_name);
    rename_no_replace(path, &to)?;
    Ok(true)
}

/// Atomic no-replace rename, including a case-only change on case-insensitive APFS.
/// Never falls back to a non-atomic `rename(2)` that could overwrite an existing target.
pub fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    fn exclusive(from: &Path, to: &Path) -> std::io::Result<()> {
        use std::os::unix::ffi::OsStrExt;
        let from_c = std::ffi::CString::new(from.as_os_str().as_bytes())?;
        let to_c = std::ffi::CString::new(to.as_os_str().as_bytes())?;
        if unsafe { libc::renamex_np(from_c.as_ptr(), to_c.as_ptr(), libc::RENAME_EXCL) } == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if matches!(err.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL)) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                format!(
                    "atomic no-replace rename is not supported on this filesystem ({err}); refusing to overwrite {}",
                    to.display()
                ),
            ));
        }
        Err(err)
    }
    rename_exclusive_with(from,to,exclusive)
}

fn rename_exclusive_with(from:&Path,to:&Path,mut exclusive:impl FnMut(&Path,&Path)->std::io::Result<()>) -> std::io::Result<()> {
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
    let same_entry = match (std::fs::symlink_metadata(from), std::fs::symlink_metadata(to)) {
        (Ok(a), Ok(b)) => {
            a.dev() == b.dev()
                && a.ino() == b.ino()
                && (a.nlink() == 1 || from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase())
        }
        _ => false,
    };
    if same_entry && from.as_os_str().as_bytes() != to.as_os_str().as_bytes() {
        let parent = from.parent().unwrap_or(Path::new("."));
        let temp = unique_name(parent, ".ifinder-rename", "");
        exclusive(from, &temp)?;
        if let Err(e) = exclusive(&temp, to) {
            if let Err(rb_err) = exclusive(&temp, from) {
                return Err(std::io::Error::new(
                    e.kind(),
                    format!(
                        "{e}; rollback also failed ({rb_err}); original file preserved at {}",
                        temp.display()
                    ),
                ));
            }
            return Err(e);
        }
        Ok(())
    } else {
        exclusive(from, to)
    }
}

/// Copies or moves `sources` into `dest_dir` without progress (small drag-and-drop cases).
pub fn transfer(kind: Transfer, sources: &[PathBuf], dest_dir: &Path) -> anyhow::Result<bool> {
    let tracker = Arc::new(Tracker::new(Box::new(|_, _, _| {}), Arc::new(AtomicBool::new(false))));
    crate::fastcopy::transfer(kind, sources, dest_dir, tracker)
}

/// The tracked variant used by the Status Center: reports bytes and honours cancel/pause.
pub fn transfer_tracked(kind: Transfer, sources: &[PathBuf], dest_dir: &Path, tracker: Arc<Tracker>) -> anyhow::Result<bool> {
    crate::fastcopy::transfer(kind, sources, dest_dir, tracker)
}

pub fn delete_tracked(paths: &[PathBuf], permanent: bool, tracker: Arc<Tracker>) -> anyhow::Result<bool> {
    for p in paths {
        if tracker.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let bin = if permanent {
            if !crate::fastdelete::delete_permanent(std::slice::from_ref(p), tracker.clone(), 1)? {
                return Ok(false);
            }
            PathBuf::new()
        } else {
            crate::recycle::trash(p)?
        };
        tracker.results.lock().unwrap().push((p.clone(), bin));
    }
    Ok(true)
}

pub fn remove_recursive(src: &Path) -> anyhow::Result<()> {
    let md = std::fs::symlink_metadata(src)?;
    if !md.is_dir() || md.file_type().is_symlink() {
        std::fs::remove_file(src)?;
        return Ok(());
    }
    let mut stack: Vec<(PathBuf, std::fs::ReadDir)> = vec![(src.to_path_buf(), std::fs::read_dir(src)?)];
    while let Some((dir, mut iter)) = stack.pop() {
        match iter.next() {
            Some(Ok(entry)) => {
                let ep = entry.path();
                let ft = entry.file_type()?;
                if ft.is_dir() && !ft.is_symlink() {
                    stack.push((dir, iter));
                    stack.push((ep.clone(), std::fs::read_dir(&ep)?));
                } else {
                    std::fs::remove_file(&ep)?;
                    stack.push((dir, iter));
                }
            }
            Some(Err(e)) => return Err(e.into()),
            None => {
                std::fs::remove_dir(&dir)?;
            }
        }
    }
    Ok(())
}
/// A new folder in `dir` ("New folder", "New folder (2)").
pub fn new_folder(dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let p = unique_name(dir, name, "");
    std::fs::create_dir(&p)?;
    Ok(p)
}

/// A new empty text file in `dir`.
pub fn new_text_file(dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    new_file(dir, name, ".txt", b"")
}

/// A new file in `dir` with the given stem, extension (including `.`), and initial bytes.
pub fn new_file(dir: &Path, stem: &str, ext: &str, bytes: &[u8]) -> anyhow::Result<PathBuf> {
    use std::io::Write;
    let mut n = 1u32;
    loop {
        let name = if n <= 1 { format!("{stem}{ext}") } else { format!("{stem} {n}{ext}") };
        let p = dir.join(name);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(mut f) => {
                f.write_all(bytes)?;
                return Ok(p);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                n += 1;
            }
            Err(e) => return Err(e.into()),
        }
    }
}

fn build_zip(entries: &[(&str, &str)]) -> anyhow::Result<Vec<u8>> {
    use std::io::Write;
    let buf = std::io::Cursor::new(Vec::new());
    let mut zw = zip::ZipWriter::new(buf);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for &(name, body) in entries {
        zw.start_file(name, opts)?;
        zw.write_all(body.as_bytes())?;
    }
    Ok(zw.finish()?.into_inner())
}

/// Minimal valid `.docx` (OOXML) bytes so Office/WPS/QuickLook open it without warnings.
pub fn minimal_docx_bytes() -> anyhow::Result<Vec<u8>> {
    build_zip(&[
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
        ),
        (
            "word/document.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/><w:sectPr/></w:body></w:document>"#,
        ),
    ])
}

/// Minimal valid `.xlsx` (OOXML) bytes.
pub fn minimal_xlsx_bytes() -> anyhow::Result<Vec<u8>> {
    build_zip(&[
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        (
            "xl/workbook.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData/></worksheet>"#,
        ),
    ])
}

/// Minimal valid `.pptx` (OOXML) bytes.
pub fn minimal_pptx_bytes() -> anyhow::Result<Vec<u8>> {
    build_zip(&[
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/ppt/presentation.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"/><Override PartName="/ppt/slides/slide1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slide+xml"/><Override PartName="/ppt/slideLayouts/slideLayout1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideLayout+xml"/><Override PartName="/ppt/slideMasters/slideMaster1.xml" ContentType="application/vnd.openxmlformats-officedocument.presentationml.slideMaster+xml"/><Override PartName="/ppt/theme/theme1.xml" ContentType="application/vnd.openxmlformats-officedocument.theme+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="ppt/presentation.xml"/></Relationships>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="slideMasters/slideMaster1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="theme/theme1.xml"/></Relationships>"#,
        ),
        (
            "ppt/presentation.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:presentation xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst><p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst><p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/></p:presentation>"#,
        ),
        (
            "ppt/slides/slide1.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sld xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld></p:sld>"#,
        ),
        (
            "ppt/slides/_rels/slide1.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slideLayouts/slideLayout1.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldLayout xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" type="blank"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld></p:sldLayout>"#,
        ),
        (
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slideMasters/slideMaster1.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><p:sldMaster xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr><p:grpSpPr/></p:spTree></p:cSld><p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/><p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst></p:sldMaster>"#,
        ),
        (
            "ppt/slideMasters/_rels/slideMaster1.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/></Relationships>"#,
        ),
        (
            "ppt/theme/theme1.xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><a:theme xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" name="Office Theme"><a:themeElements><a:clrScheme name="Office"><a:dk1><a:sysClr val="windowText" lastClr="000000"/></a:dk1><a:lt1><a:sysClr val="window" lastClr="FFFFFF"/></a:lt1><a:dk2><a:srgbClr val="44546A"/></a:dk2><a:lt2><a:srgbClr val="E7E6E6"/></a:lt2><a:accent1><a:srgbClr val="4472C4"/></a:accent1><a:accent2><a:srgbClr val="ED7D31"/></a:accent2><a:accent3><a:srgbClr val="A5A5A5"/></a:accent3><a:accent4><a:srgbClr val="FFC000"/></a:accent4><a:accent5><a:srgbClr val="5B9BD5"/></a:accent5><a:accent6><a:srgbClr val="70AD47"/></a:accent6><a:hlink><a:srgbClr val="0563C1"/></a:hlink><a:folHlink><a:srgbClr val="954F72"/></a:folHlink></a:clrScheme><a:fontScheme name="Office"><a:majorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont><a:minorFont><a:latin typeface="Calibri"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont></a:fontScheme><a:fmtScheme name="Office"><a:fillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:fillStyleLst><a:lnStyleLst><a:ln w="6350"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="12700"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln><a:ln w="19050"><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:ln></a:lnStyleLst><a:effectStyleLst><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle><a:effectStyle><a:effectLst/></a:effectStyle></a:effectStyleLst><a:bgFillStyleLst><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill><a:solidFill><a:schemeClr val="phClr"/></a:solidFill></a:bgFillStyleLst></a:fmtScheme></a:themeElements></a:theme>"#,
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_atomic_rename_preserves_source() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("source");
        let dest = d.path().join("destination");
        std::fs::write(&path,b"original").unwrap();
        let err = rename_exclusive_with(&path,&dest,|_,_| Err(std::io::ErrorKind::Unsupported.into())).unwrap_err();
        assert_eq!(err.kind(),std::io::ErrorKind::Unsupported);
        assert_eq!(std::fs::read(path).unwrap(),b"original");
        assert!(!dest.exists());
    }

    #[test]
    fn rollback_failure_reports_recoverable_path() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("name");
        let dest = d.path().join("NAME");
        std::fs::write(&src,b"original").unwrap();
        if !dest.exists() { std::fs::hard_link(&src,&dest).unwrap(); }
        let mut saved = PathBuf::new();
        let err = rename_exclusive_with(&src,&dest,|a,b| {
            if a == src {
                saved = b.to_owned();
                rename_no_replace(a,b)?;
                std::fs::write(&src,b"other")?;
                Ok(())
            } else {Err(std::io::ErrorKind::AlreadyExists.into())}
        }).unwrap_err();
        assert!(err.to_string().contains(saved.to_str().unwrap()));
        assert_eq!(std::fs::read(saved).unwrap(),b"original");
        assert_eq!(std::fs::read(src).unwrap(),b"other");
    }

    #[test]
    fn case_only_rename_works_without_replacing_a_different_file() {
        let dir = std::env::temp_dir().join(format!("ifinder-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("report.txt");
        std::fs::write(&path, b"original").unwrap();
        assert!(rename(&path, "Report.txt").unwrap());
        assert!(std::fs::read_dir(&dir).unwrap().any(|e| e.unwrap().file_name() == "Report.txt"));
        std::fs::write(dir.join("other.txt"), b"other").unwrap();
        assert!(rename(&dir.join("Report.txt"), "other.txt").is_err());
        assert_eq!(std::fs::read(dir.join("Report.txt")).unwrap(), b"original");
        assert_eq!(std::fs::read(dir.join("other.txt")).unwrap(), b"other");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
