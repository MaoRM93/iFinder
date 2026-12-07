//! Fluent UI file-type icons (`@fluentui/react-icons-file-type`).
//!
//! Maps file extensions to bundled Fluent UI file-type SVGs and rasterizes them via `resvg`
//! so regular files never query macOS `NSWorkspace` for icons.

use std::path::Path;

use crate::thumbs::{Bgra, render_svg_to_bgra};

const GENERIC_FILE_SVG: &str = include_str!("../assets/file-icons/genericfile.svg");

/// Returns the Fluent UI SVG source for a file extension (case-insensitive, without leading dot).
pub fn svg_for_extension(ext: &str) -> &'static str {
    let lower = ext.trim_start_matches('.').to_ascii_lowercase();
    match lower.as_str() {
        "accdb" | "mdb" => include_str!("../assets/file-icons/accdb.svg"),
        "work" => include_str!("../assets/file-icons/agentwork.svg"),
        "page" => include_str!("../assets/file-icons/aipage.svg"),
        "7z" | "ace" | "arc" | "arj" | "bz2" | "gz" | "lz" | "lz4" | "lzh" | "lzma" | "rar" | "sit" | "tar" | "tbz" | "tbz2" | "tgz" | "txz" | "tzst" | "xz" | "z" | "zip" | "zst" | "zstd" => include_str!("../assets/file-icons/archive.svg"),
        "aac" | "ac3" | "aif" | "aifc" | "aiff" | "alac" | "amr" | "ape" | "au" | "awb" | "caf" | "dct" | "dsf" | "dss" | "dts" | "dvf" | "flac" | "gsm" | "m4a" | "m4b" | "m4p" | "mid" | "midi" | "mmf" | "mp3" | "oga" | "opus" | "ra" | "rm" | "wav" | "wma" | "wv" => include_str!("../assets/file-icons/audio.svg"),
        "ical" | "icalendar" | "ics" | "ifb" | "vcs" => include_str!("../assets/file-icons/calendar.svg"),
        "cer" | "crt" | "csr" | "der" | "p12" | "pem" | "pfx" => include_str!("../assets/file-icons/certificate.svg"),
        "classifier" => include_str!("../assets/file-icons/classifier.svg"),
        "clipchamp" | "clpx" => include_str!("../assets/file-icons/clipchamp.svg"),
        "cliptemplate" => include_str!("../assets/file-icons/cliptemplate.svg"),
        "abap" | "ada" | "adp" | "ahk" | "as" | "as3" | "asc" | "ascx" | "asm" | "asp" | "awk" | "bash_login" | "bash_logout" | "bash_profile" | "bashrc" | "bib" | "bsh" | "build" | "builder" | "c" | "c++" | "capfile" | "cbl" | "cc" | "cfc" | "cfm" | "cfml" | "cjs" | "cl" | "clj" | "cls" | "cmake" | "coffee" | "config" | "cpp" | "cpt" | "cpy" | "cs" | "cshtml" | "cson" | "csproj" | "css" | "ctp" | "cxx" | "d" | "dart" | "ddl" | "di" | "disco" | "dml" | "dockerfile" | "dtd" | "dtml" | "el" | "emakefile" | "erb" | "erl" | "f" | "f90" | "f95" | "fish" | "fs" | "fsi" | "fsscript" | "fsx" | "gemfile" | "gemspec" | "gitattributes" | "gitconfig" | "gitignore" | "go" | "groovy" | "gvy" | "h" | "h++" | "haml" | "handlebars" | "hbs" | "hcp" | "hh" | "hpp" | "hrl" | "hs" | "htc" | "hxx" | "idl" | "iim" | "inc" | "inf" | "inl" | "ipp" | "irbrc" | "jade" | "jav" | "java" | "js" | "json" | "jsp" | "jsproj" | "jsx" | "kt" | "kts" | "l" | "less" | "lhs" | "lisp" | "lock" | "log" | "lst" | "ltx" | "lua" | "m" | "mak" | "make" | "manifest" | "master" | "mjs" | "ml" | "mli" | "mll" | "mly" | "mm" | "mud" | "nfo" | "nim" | "opml" | "osascript" | "p" | "pas" | "patch" | "php" | "php2" | "php3" | "php4" | "php5" | "phtml" | "pl" | "pm" | "pod" | "pp" | "profile" | "ps1xml" | "psd1" | "psm1" | "pss" | "pt" | "py" | "pyw" | "r" | "rake" | "rb" | "rbx" | "rc" | "rdf" | "re" | "reg" | "rest" | "resw" | "resx" | "rhtml" | "rjs" | "rprofile" | "rpy" | "rs" | "rss" | "rst" | "ruby" | "rxml" | "s" | "sass" | "scala" | "scm" | "sconscript" | "sconstruct" | "script" | "scss" | "sgml" | "shtml" | "sml" | "sql" | "sty" | "svelte" | "svn-base" | "swift" | "tcl" | "tex" | "textile" | "tld" | "tli" | "tmpl" | "tpl" | "tsx" | "vb" | "vi" | "vim" | "vmg" | "vue" | "webpart" | "wsdl" | "wsp" | "xhtml" | "xoml" | "xsd" | "xslt" | "yaws" | "zig" => include_str!("../assets/file-icons/code.svg"),
        "cfg" | "conf" | "env" | "ini" | "plist" | "toml" | "yaml" | "yml" => include_str!("../assets/file-icons/config.svg"),
        "vcf" => include_str!("../assets/file-icons/contact.svg"),
        "copilot" => include_str!("../assets/file-icons/copilot.svg"),
        "csv" => include_str!("../assets/file-icons/csv.svg"),
        "db" | "db3" | "duckdb" | "sqlite" | "sqlite3" => include_str!("../assets/file-icons/database.svg"),
        "design" => include_str!("../assets/file-icons/designer.svg"),
        "cdr" | "cue" | "dmg" | "esd" | "img" | "iso" | "mdf" | "mds" | "nrg" | "qcow" | "qcow2" | "sparsebundle" | "sparseimage" | "swm" | "toast" | "udf" | "vdi" | "vhd" | "vhdx" | "vmdk" | "wim" => include_str!("../assets/file-icons/disc.svg"),
        "xbd" | "xct" | "xdw" => include_str!("../assets/file-icons/docuworks.svg"),
        "doc" | "docb" | "docm" | "docx" => include_str!("../assets/file-icons/docx.svg"),
        "dot" | "dotm" | "dotx" => include_str!("../assets/file-icons/dotx.svg"),
        "azw" | "azw3" | "epub" | "fb2" | "mobi" => include_str!("../assets/file-icons/ebook.svg"),
        "eml" | "msg" | "oft" | "ost" | "pst" => include_str!("../assets/file-icons/email.svg"),
        "aab" | "app" | "application" | "appref-ms" | "appx" | "appxbundle" | "com" | "exe" | "msix" | "msixbundle" | "xap" => include_str!("../assets/file-icons/exe.svg"),
        "dfont" | "eot" | "otc" | "otf" | "ttc" | "ttf" | "woff" | "woff2" => include_str!("../assets/file-icons/font.svg"),
        "htm" | "html" | "mht" | "mhtml" => include_str!("../assets/file-icons/html.svg"),
        "canvas" => include_str!("../assets/file-icons/inkcanvas.svg"),
        "apk" | "deb" | "ipa" | "mpkg" | "msi" | "pkg" | "rpm" => include_str!("../assets/file-icons/installer.svg"),
        "ipynb" | "nnb" => include_str!("../assets/file-icons/ipynb.svg"),
        "link" | "lnk" | "url" | "webloc" | "website" => include_str!("../assets/file-icons/link.svg"),
        "fluid" | "loop" | "note" => include_str!("../assets/file-icons/loop.svg"),
        "mctemplate" => include_str!("../assets/file-icons/mctemplate.svg"),
        "mcworld" => include_str!("../assets/file-icons/mcworld.svg"),
        "markdn" | "markdown" | "md" | "mdown" | "mkdn" => include_str!("../assets/file-icons/md.svg"),
        "3dm" | "3ds" | "3mf" | "blend" | "cool" | "dae" | "df" | "dwfx" | "dwg" | "dxf" | "fbx" | "glb" | "gltf" | "holo" | "iges" | "igs" | "layer" | "layout" | "max" | "mtl" | "obj" | "off" | "ply" | "skp" | "step" | "stl" | "stp" | "t" | "thl" | "usd" | "usda" | "usdc" | "usdz" | "x" => include_str!("../assets/file-icons/model.svg"),
        "mpp" => include_str!("../assets/file-icons/mpp.svg"),
        "mpt" => include_str!("../assets/file-icons/mpt.svg"),
        "osts" => include_str!("../assets/file-icons/officescript.svg"),
        "one" | "onepart" => include_str!("../assets/file-icons/one.svg"),
        "onepage" => include_str!("../assets/file-icons/onepage.svg"),
        "ms-one-stub" | "onepkg" | "onetoc" | "onetoc2" => include_str!("../assets/file-icons/onetoc.svg"),
        "pdf" => include_str!("../assets/file-icons/pdf.svg"),
        "arw" | "avif" | "avifs" | "bmp" | "cr2" | "cr3" | "crw" | "dcm" | "dcm30" | "dcr" | "dds" | "dib" | "dic" | "dicm" | "dng" | "erf" | "exr" | "gif" | "hdr" | "heic" | "heif" | "icns" | "ico" | "jfi" | "jfif" | "jif" | "jpe" | "jpeg" | "jpg" | "jxl" | "jxr" | "kdc" | "mrw" | "nef" | "orf" | "pct" | "pict" | "png" | "pns" | "psb" | "psd" | "raf" | "raw" | "tga" | "tif" | "tiff" | "wdp" | "webp" => include_str!("../assets/file-icons/photo.svg"),
        "m3u" | "m3u8" | "pls" | "xspf" => include_str!("../assets/file-icons/playlist.svg"),
        "pot" | "potm" | "potx" => include_str!("../assets/file-icons/potx.svg"),
        "pbids" | "pbix" => include_str!("../assets/file-icons/powerbi.svg"),
        "pps" | "ppsm" | "ppsx" => include_str!("../assets/file-icons/ppsx.svg"),
        "ppt" | "pptm" | "pptx" | "sldm" | "sldx" => include_str!("../assets/file-icons/pptx.svg"),
        "gslides" | "key" | "odp" => include_str!("../assets/file-icons/presentation.svg"),
        "pub" => include_str!("../assets/file-icons/pub.svg"),
        "gdoc" | "odt" | "pages" | "rtf" | "wri" => include_str!("../assets/file-icons/rtf.svg"),
        "aspx" => include_str!("../assets/file-icons/spo.svg"),
        "gsheet" | "numbers" | "odc" | "ods" | "tsv" => include_str!("../assets/file-icons/spreadsheet.svg"),
        "a" | "bak" | "bin" | "cab" | "cache" | "cat" | "class" | "dat" | "dbg" | "dl_" | "dll" | "dylib" | "efi" | "ithmb" | "jar" | "kb" | "kext" | "ldt" | "lib" | "lrprev" | "o" | "pdb" | "pkpass" | "ppa" | "ppam" | "rom" | "so" | "thm" | "thmx" | "vsl" | "xla" | "xlam" | "xlb" | "xll" => include_str!("../assets/file-icons/sysfile.svg"),
        "bash" | "bat" | "cmd" | "command" | "ps1" | "sh" | "zsh" => include_str!("../assets/file-icons/terminal.svg"),
        "ass" | "dif" | "diff" | "license" | "lrc" | "out" | "properties" | "readme" | "srt" | "ssa" | "text" | "txt" | "vtt" => include_str!("../assets/file-icons/txt.svg"),
        "ai" | "ait" | "cvs" | "dgn" | "emf" | "eps" | "fig" | "gdraw" | "ind" | "indb" | "indd" | "indl" | "indt" | "oxps" | "pd" | "ps" | "sketch" | "svg" | "svgz" | "wmf" | "xd" | "xps" => include_str!("../assets/file-icons/vector.svg"),
        "3g2" | "3gp" | "3gp2" | "3gpp" | "asf" | "avi" | "divx" | "dvr-ms" | "f4v" | "flv" | "m1v" | "m2ts" | "m2v" | "m4s" | "m4v" | "mkv" | "mm4p" | "mod" | "mov" | "mp2" | "mp2v" | "mp4" | "mp4v" | "mpa" | "mpe" | "mpeg" | "mpg" | "mpv" | "mpv2" | "mts" | "mxf" | "ogg" | "ogv" | "qt" | "rmvb" | "swf" | "ts" | "vob" | "webm" | "wlmp" | "wm" | "wmv" | "wmx" => include_str!("../assets/file-icons/video.svg"),
        "vdw" | "vdx" | "vsd" | "vsdm" | "vsdx" | "vsw" => include_str!("../assets/file-icons/vsdx.svg"),
        "vss" | "vssm" | "vssx" => include_str!("../assets/file-icons/vssx.svg"),
        "vst" | "vstm" | "vstx" | "vsx" => include_str!("../assets/file-icons/vstx.svg"),
        "wbtx" | "whiteboard" => include_str!("../assets/file-icons/whiteboard.svg"),
        "xlc" | "xls" | "xlsb" | "xlsm" | "xlsx" | "xlw" => include_str!("../assets/file-icons/xlsx.svg"),
        "xlt" | "xltm" | "xltx" => include_str!("../assets/file-icons/xltx.svg"),
        "entitlements" | "mobileconfig" | "xaml" | "xml" | "xsl" => include_str!("../assets/file-icons/xml.svg"),
        "xsn" => include_str!("../assets/file-icons/xsn.svg"),
        _ => GENERIC_FILE_SVG,
    }
}

/// Decodes the unified Windows 11-style shortcut/alias icon (`shortcut.png`) into straight-alpha BGRA.
pub fn shortcut_icon() -> Option<Bgra> {
    let bytes = include_bytes!("../assets/file-icons/shortcut.png");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    let mut data = img.into_raw();
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some(Bgra { width, height, data })
}

/// Renders the Fluent UI file-type icon for `path` at `size`x`size` pixels.
pub fn icon_for_path(path: &Path, size: u32) -> anyhow::Result<Bgra> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .or_else(|| {
            // Handle dotfiles like `.bashrc` or `.gitignore` that have no extension.
            path.file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.strip_prefix('.'))
        })
        .unwrap_or("");
    if crate::shell::is_alias_file(path) || ext.eq_ignore_ascii_case("lnk") || ext.eq_ignore_ascii_case("alias") {
        if let Some(bgra) = shortcut_icon() {
            return Ok(bgra);
        }
    }
    let svg = svg_for_extension(ext);
    render_svg_to_bgra(svg, size.max(1))
        .ok_or_else(|| anyhow::anyhow!("failed to render fluent file icon for {ext}"))
}

/// Renders the Fluent UI file-type icon for an extension (with or without leading dot).
pub fn icon_for_extension(ext: &str, size: u32) -> Option<Bgra> {
    if ext.trim_start_matches('.').eq_ignore_ascii_case("epub")
        && let Ok(icon) = crate::thumbs::workspace_icon(None, "org.idpf.epub-container", size)
    {
        return Some(icon);
    }
    render_svg_to_bgra(svg_for_extension(ext), size.max(1))
}

/// Decodes a bundled Windows 11 Quick Access PNG icon (`desktop`, `downloads`, `documents`,
/// `pictures`, `music`, `videos`, `home`, `explorer-home`, `computer`, `icloud`, `apps`, `folder`)
/// into straight-alpha BGRA.
pub fn win11_quick_icon(kind: &str) -> Option<Bgra> {
    if kind == "apps" {
        return render_svg_to_bgra(include_str!("../assets/win11-icons/applications.svg"), 64);
    }
    let bytes: &[u8] = match kind {
        "desktop" => include_bytes!("../assets/win11-icons/desktop.png"),
        "downloads" => include_bytes!("../assets/win11-icons/downloads.png"),
        "documents" => include_bytes!("../assets/win11-icons/documents.png"),
        "pictures" => include_bytes!("../assets/win11-icons/pictures.png"),
        "music" => include_bytes!("../assets/win11-icons/music.png"),
        "videos" => include_bytes!("../assets/win11-icons/videos.png"),
        "home" => include_bytes!("../assets/win11-icons/home.png"),
        "explorer-home" => include_bytes!("../assets/win11-icons/explorer-home.png"),
        "computer" => include_bytes!("../assets/win11-icons/computer.png"),
        "icloud" => include_bytes!("../assets/win11-icons/icloud.png"),
        "apps" => include_bytes!("../assets/win11-icons/apps.png"),
        _ => include_bytes!("../assets/win11-icons/folder.png"),
    };
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    let mut data = img.into_raw();
    for px in data.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    Some(Bgra { width, height, data })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_and_renders_fluent_file_icons() {
        assert_ne!(svg_for_extension("docx"), GENERIC_FILE_SVG);
        assert_ne!(svg_for_extension("PDF"), GENERIC_FILE_SVG);
        assert_ne!(svg_for_extension("cpp"), GENERIC_FILE_SVG);
        assert_ne!(svg_for_extension("dmg"), svg_for_extension("tar"));
        assert_ne!(svg_for_extension("iso"), svg_for_extension("tar"));
        assert_eq!(svg_for_extension("DMG"), svg_for_extension("iso"));
        assert_eq!(svg_for_extension("unknown_ext_xyz"), GENERIC_FILE_SVG);

        let docx = icon_for_path(Path::new("/tmp/report.docx"), 32).expect("docx icon");
        assert_eq!((docx.width, docx.height), (32, 32));
        assert_eq!(docx.data.len(), 32 * 32 * 4);
        assert!(docx.data.chunks_exact(4).any(|px| px[3] > 0));

        let dotfile = icon_for_path(Path::new("/tmp/.bashrc"), 24).expect("dotfile icon");
        assert_eq!((dotfile.width, dotfile.height), (24, 24));

        let fallback = icon_for_path(Path::new("/tmp/README"), 32).expect("generic fallback");
        assert_eq!((fallback.width, fallback.height), (32, 32));

        let explorer_home = win11_quick_icon("explorer-home").expect("explorer-home icon");
        assert_eq!((explorer_home.width, explorer_home.height), (128, 128));
        assert!(explorer_home.data.chunks_exact(4).any(|px| px[3] > 0));
    }
}
