//! ZIP entry names. Entries without the UTF-8 flag are in the creating PC's OEM code page:
//! Explorer's "Compressed (zipped) folder" on Turkish Windows writes CP857, so the `zip` crate's
//! CP437 fallback turns "Şirket" into "×irket". Decode like Explorer does instead.

use std::borrow::Cow;

/// On macOS there is no OEM code page: archives written by Windows still name their entries in
/// one, and 437 is the `zip` crate's fallback anyway, so a non-UTF-8 name goes through CP437
/// unless the caller knows better.
pub fn legacy_oem_codepage() -> u32 {
    437
}

/// iconv, which macOS ships with (CP437, CP857, CP1254 … all present).
fn decode_codepage(raw: &[u8], cp: u32) -> Option<String> {
    let to = c"UTF-8";
    let from = std::ffi::CString::new(format!("CP{cp}")).ok()?;
    unsafe {
        let cd = libc::iconv_open(to.as_ptr(), from.as_ptr());
        if cd as isize == -1 {
            return None;
        }
        // UTF-8 never needs more than 3 bytes per input byte for these single-byte pages;
        // 4 leaves room for a replacement character.
        let mut out = vec![0u8; raw.len() * 4 + 4];
        let mut in_ptr = raw.as_ptr() as *mut libc::c_char;
        let mut in_left = raw.len();
        let mut out_ptr = out.as_mut_ptr() as *mut libc::c_char;
        let mut out_left = out.len();
        let n = libc::iconv(cd, &mut in_ptr, &mut in_left, &mut out_ptr, &mut out_left);
        libc::iconv_close(cd);
        if n == usize::MAX {
            return None;
        }
        out.truncate(out.len() - out_left);
        String::from_utf8(out).ok()
    }
}

/// Sample valid legacy names as a group so short names benefit from longer entries.
#[derive(Default)]
pub(crate) struct ZipNameSample {
    detector: Option<chardetng::EncodingDetector>,
    bytes: usize,
}

impl ZipNameSample {
    pub fn add(&mut self, raw: &[u8], fallback: &str) {
        if self.bytes >= 64 * 1024 || std::str::from_utf8(raw).is_ok()
            || decode_codepage(raw, 437).as_deref() != Some(fallback)
        {
            return;
        }
        self.bytes += raw.len();
        let detector = self.detector.get_or_insert_with(chardetng::EncodingDetector::new);
        detector.feed(raw, false);
        // Separate entries without looking like part of a multibyte character.
        detector.feed(b" ", false);
    }

    pub fn encoding(mut self) -> Option<&'static encoding_rs::Encoding> {
        let detector = self.detector.as_mut()?;
        if self.bytes < 8 { return None; }
        detector.feed(b"", true);
        let (encoding, scored) = detector.guess_assess(None, false);
        use encoding_rs::{BIG5, EUC_KR, GBK, SHIFT_JIS};
        (scored && [BIG5, EUC_KR, GBK, SHIFT_JIS].contains(&encoding)).then_some(encoding)
    }
}

pub(crate) fn zip_encoding<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> Option<&'static encoding_rs::Encoding> {
    let mut sample = ZipNameSample::default();
    // Sampling headers only. Cap both the number of reads and the input to the detector.
    for i in 0..archive.len().min(256) {
        let Ok(entry) = archive.by_index_raw(i) else { break };
        if let Ok(name) = entry.name() {
            sample.add(entry.name_raw(), &name);
        }
    }
    sample.encoding()
}

/// Best name for an entry: valid UTF-8 bytes are UTF-8 (flagged or not); anything else is the
/// legacy OEM code page; `fallback` (the zip crate's own decoding) if that fails too.
#[cfg(test)]
pub fn entry_name<'a>(raw: &[u8], fallback: Cow<'a, str>) -> Cow<'a, str> {
    entry_name_with(raw, fallback, None)
}

pub(crate) fn entry_name_with<'a>(
    raw: &[u8], fallback: Cow<'a, str>, encoding: Option<&'static encoding_rs::Encoding>,
) -> Cow<'a, str> {
    if raw.is_ascii() {
        return fallback;
    }
    if let Ok(s) = std::str::from_utf8(raw) {
        return Cow::Owned(s.to_string());
    }
    // An explicit Unicode extra field may already have supplied a decoded name.
    if decode_codepage(raw, 437).as_deref() != Some(fallback.as_ref()) {
        return fallback;
    }
    if let Some(name) = encoding.and_then(|encoding| encoding.decode_without_bom_handling_and_without_replacement(raw)) {
        return Cow::Owned(name.into_owned());
    }
    if let Some(name) = decode_codepage(raw, 936)
        && name.chars().filter(|c| matches!(c, '一'..='鿿')).count() >= 2
    {
        return Cow::Owned(name);
    }
    match decode_codepage(raw, legacy_oem_codepage()) {
        Some(s) => Cow::Owned(s),
        None => fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chinese_windows_names_keep_explicit_unicode() {
        let raw = [0xd6, 0xd0, 0xce, 0xc4, b'.', b'p', b'd', b'f'];
        let cp437 = decode_codepage(&raw, 437).unwrap();
        assert_eq!(entry_name(&raw, Cow::Owned(cp437)), "中文.pdf");
        assert_eq!(entry_name(&raw, Cow::Borrowed("显式.pdf")), "显式.pdf");
    }

    #[test]
    fn cp857_names() {
        // "Şirket ığüşöç" in CP857
        let raw = [0x9E, b'i', b'r', b'k', b'e', b't', b' ', 0x8D, 0xA7, 0x81, 0x9F, 0x94, 0x87];
        assert_eq!(decode_codepage(&raw, 857).as_deref(), Some("Şirket ığüşöç"));
        if legacy_oem_codepage() == 857 {
            assert_eq!(entry_name(&raw, Cow::Borrowed("?")), "Şirket ığüşöç");
        }
        assert_eq!(entry_name("Şirket".as_bytes(), Cow::Borrowed("?")), "Şirket");
        assert_eq!(entry_name(b"plain.txt", Cow::Borrowed("plain.txt")), "plain.txt");
    }
}

#[cfg(test)]
mod live {
    /// `RF_ZIP857=<zip without UTF-8 flag, CP857 names>`: listing must show the Turkish names.
    #[test]
    fn lists_cp857_zip() {
        let Ok(p) = std::env::var("RF_ZIP857") else { return };
        let names: Vec<String> = crate::list(std::path::Path::new(&p)).unwrap().into_iter().map(|e| e.path).collect();
        eprintln!("{names:?}");
        assert!(names.iter().any(|n| n == "Şirket raporu.txt"), "{names:?}");
    }
}