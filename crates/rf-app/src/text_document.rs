use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    io::{Cursor, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};

const LIMIT: usize = 64 << 20;
#[derive(Clone, Copy, PartialEq)]
enum Encoding {
    Utf8,
    Bom,
    Le,
    Be,
    Gb,
    Binary,
}

#[derive(Clone)]
pub struct Document {
    pub path: PathBuf,
    raw: Arc<[u8]>,
    pub text: Arc<str>,
    identity: (u64, u64, i64, i64),
    encoding: Encoding,
    endings: Arc<[u8]>,
}

fn snapshot(p: &Path) -> Result<(Vec<u8>, fs::Metadata)> {
    let mut f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(p)?;
    let m = f.metadata()?;
    ensure!(m.is_file(), "仅支持普通文件");
    ensure!(m.len() <= LIMIT as u64, "文件超过 64 MiB");
    let mut b = Vec::new();
    (&mut f).take(LIMIT as u64 + 1).read_to_end(&mut b)?;
    ensure!(
        b.len() <= LIMIT && identity(&m) == identity(&f.metadata()?) && b.len() as u64 == m.len(),
        "文件已变化"
    );
    Ok((b, m))
}
fn identity(m: &fs::Metadata) -> (u64, u64, i64, i64) {
    (m.dev(), m.ino(), m.ctime(), m.ctime_nsec())
}

fn decode(b: &[u8], is_plist: bool) -> Result<(String, Encoding)> {
    if is_plist && b.starts_with(b"bplist") {
        let value = plist::Value::from_reader(Cursor::new(b))?;
        let mut xml = Vec::new();
        value.to_writer_xml(&mut xml)?;
        ensure!(
            plist::Value::from_reader_xml(&xml[..])? == value,
            "无法无损转换此 plist"
        );
        return Ok((String::from_utf8(xml)?, Encoding::Binary));
    }
    if b.starts_with(&[255, 254]) || b.starts_with(&[254, 255]) {
        ensure!(b.len() % 2 == 0, "UTF-16 数据不完整");
        let le = b[0] == 255;
        let units = b[2..]
            .chunks_exact(2)
            .map(|c| {
                if le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect::<Vec<_>>();
        return Ok((
            String::from_utf16(&units)?,
            if le { Encoding::Le } else { Encoding::Be },
        ));
    }
    if let Some(bytes) = b.strip_prefix(&[239, 187, 191]) {
        return Ok((std::str::from_utf8(bytes)?.into(), Encoding::Bom));
    }
    if let Ok(s) = std::str::from_utf8(b) {
        return Ok((s.into(), Encoding::Utf8));
    }
    let s = encoding_rs::GB18030
        .decode_without_bom_handling_and_without_replacement(b)
        .context("无法识别编码")?;
    let (encoded, _, err) = encoding_rs::GB18030.encode(&s);
    ensure!(!err && encoded.as_ref() == b, "无法无损解码");
    Ok((s.into_owned(), Encoding::Gb))
}

fn normalize(s: &str) -> (String, Vec<u8>) {
    let mut text = String::with_capacity(s.len());
    let mut endings = Vec::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\r' => {
                endings.push(if it.next_if_eq(&'\n').is_some() { 1 } else { 2 });
                text.push('\n');
            }
            '\n' => {
                endings.push(0);
                text.push(c);
            }
            _ => text.push(c),
        }
    }
    (text, endings)
}

impl Document {
    pub fn load(path: PathBuf) -> Result<Self> {
        let (raw, m) = snapshot(&path)?;
        let (s, encoding) = decode(&raw, path.extension().is_some_and(|e| e.eq_ignore_ascii_case("plist")))?;
        ensure!(!s.contains('\0') && s.len() <= LIMIT, "无法编辑二进制或超大文件");
        let (text, endings) = normalize(&s);
        ensure!(!text.split('\n').any(|l| l.len() > 2 << 20), "单行超过 2 MiB");
        Ok(Self {
            path,
            raw: raw.into(),
            text: text.into(),
            identity: identity(&m),
            encoding,
            endings: endings.into(),
        })
    }
    pub fn label(&self) -> &'static str {
        match self.encoding {
            Encoding::Utf8 => "UTF-8",
            Encoding::Bom => "UTF-8 BOM",
            Encoding::Le => "UTF-16 LE",
            Encoding::Be => "UTF-16 BE",
            Encoding::Gb => "GB18030",
            Encoding::Binary => "Binary plist",
        }
    }
    pub fn eol(&self) -> &'static str {
        if self.encoding == Encoding::Binary {
            return "";
        }
        let first = self.endings.first().copied().unwrap_or(0);
        if self.endings.iter().any(|e| *e != first) {
            "混合"
        } else {
            ["LF", "CRLF", "CR"][first as usize]
        }
    }
    fn encode(&self, text: &str) -> Result<Vec<u8>> {
        if text == self.text.as_ref() {
            return Ok(self.raw.to_vec());
        }
        if self.encoding == Encoding::Binary {
            let value = plist::Value::from_reader_xml(text.as_bytes())?;
            let mut out = Vec::new();
            value.to_writer_binary(&mut out)?;
            ensure!(plist::Value::from_reader(Cursor::new(&out))? == value, "plist 校验失败");
            return Ok(out);
        }
        let mut s = String::with_capacity(text.len());
        for (i, part) in text.split_inclusive('\n').enumerate() {
            if let Some(line) = part.strip_suffix('\n') {
                s.push_str(line);
                let ending = self.endings.get(i).or(self.endings.last()).copied().unwrap_or(0);
                s.push_str(["\n", "\r\n", "\r"][ending as usize]);
            } else {
                s.push_str(part);
            }
        }
        Ok(match self.encoding {
            Encoding::Utf8 => s.into_bytes(),
            Encoding::Bom => [b"\xef\xbb\xbf".as_slice(), s.as_bytes()].concat(),
            Encoding::Le | Encoding::Be => std::iter::once(0xfeffu16)
                .chain(s.encode_utf16())
                .flat_map(|u| {
                    if self.encoding == Encoding::Le {
                        u.to_le_bytes()
                    } else {
                        u.to_be_bytes()
                    }
                })
                .collect(),
            Encoding::Gb => {
                let (b, _, err) = encoding_rs::GB18030.encode(&s);
                ensure!(!err, "编码转换失败");
                b.into_owned()
            }
            Encoding::Binary => unreachable!(),
        })
    }
    pub fn save(&self, path: PathBuf, text: &str) -> Result<Self> {
        let same = path == self.path;
        if self.encoding == Encoding::Binary {
            ensure!(
                path.extension().is_some_and(|e| e.eq_ignore_ascii_case("plist")),
                "请使用 .plist 扩展名"
            );
        }
        if self.encoding != Encoding::Binary
            && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("plist"))
            && (self.text.trim_start().starts_with('<') || text.trim_start().starts_with('<'))
        {
            plist::Value::from_reader_xml(text.as_bytes()).context("plist 格式无效")?;
        }
        let data = self.encode(text)?;
        ensure!(
            data.len() <= LIMIT
                && text.len() <= LIMIT
                && !text.contains('\0')
                && !text.split('\n').any(|l| l.len() > 2 << 20),
            "内容超出编辑限制"
        );
        let parent = path.parent().context("无效路径")?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(&data)?;
        if same {
            let (raw, m) = snapshot(&path)?;
            ensure!(
                identity(&m) == self.identity && raw == self.raw.as_ref(),
                "文件已被外部修改，请另存为"
            );
            if data == raw {
                return Ok(self.clone());
            }
            ensure!(
                m.nlink() == 1 && !m.permissions().readonly(),
                "只读文件或硬链接，请另存为"
            );
            fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)?;
            preserve_metadata(&path, temp.path())?;
            temp.as_file().set_permissions(m.permissions())?;
        }
        temp.as_file().sync_all()?;
        if same {
            ensure!(
                identity(&fs::symlink_metadata(&path)?) == self.identity,
                "文件已被外部修改，请另存为"
            );
            temp.persist(&path)?;
        } else {
            temp.persist_noclobber(&path).context("另存为需要新文件名")?;
        }
        fs::File::open(parent)?.sync_all()?;
        let mut saved = Self::load(path)?;
        ensure!(saved.raw.as_ref() == data, "保存后文件已变化");
        if self.encoding == Encoding::Gb && data.is_ascii() {
            saved.encoding = Encoding::Gb;
        }
        if saved.encoding == Encoding::Binary {
            saved.text = Arc::from(text);
        }
        Ok(saved)
    }
}

fn preserve_metadata(src: &Path, dst: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    unsafe extern "C" {
        fn copyfile(from: *const libc::c_char, to: *const libc::c_char, state: *mut libc::c_void, flags: u32) -> i32;
    }
    let (a, b) = (
        CString::new(src.as_os_str().as_bytes())?,
        CString::new(dst.as_os_str().as_bytes())?,
    );
    // COPYFILE_ACL | COPYFILE_XATTR. Leave the new modification time intact.
    if unsafe { copyfile(a.as_ptr(), b.as_ptr(), std::ptr::null_mut(), 1 | 4) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

// Preserve duplicate keys, numeric spelling and escape sequences.
pub fn format_json(input: &str, compact: bool) -> Result<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(input)?;
    let mut out = String::new();
    let (mut quoted, mut escape, mut depth, mut prev) = (false, false, 0usize, ' ');
    let indent = |s: &mut String, n: usize| {
        if !compact {
            s.push('\n');
            s.push_str(&"  ".repeat(n));
        }
    };
    for c in input.chars() {
        if out.len() > LIMIT {
            bail!("格式化结果过大");
        }
        if quoted {
            out.push(c);
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                quoted = false;
            }
            continue;
        }
        if c.is_ascii_whitespace() {
            continue;
        }
        if matches!(c, ']' | '}') {
            depth = depth.checked_sub(1).context("JSON")?;
            if !matches!(prev, '[' | '{') {
                indent(&mut out, depth);
            }
        } else if matches!(prev, '[' | '{' | ',') {
            indent(&mut out, depth);
        }
        out.push(c);
        match c {
            '"' => quoted = true,
            '{' | '[' => {
                depth += 1;
                ensure!(depth <= 512, "嵌套过深");
            }
            ':' if !compact => out.push(' '),
            _ => {}
        }
        prev = c;
    }
    if input.ends_with('\n') {
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn save_preserves_encoding_and_mixed_newlines() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("笔记.txt");
        for encoding in [Encoding::Utf8, Encoding::Bom, Encoding::Le, Encoding::Be, Encoding::Gb] {
            let original = "甲\r\n乙\n丙\r";
            let bytes = match encoding {
                Encoding::Utf8 => original.as_bytes().to_vec(),
                Encoding::Bom => [&[239, 187, 191][..], original.as_bytes()].concat(),
                Encoding::Gb => encoding_rs::GB18030.encode(original).0.to_vec(),
                _ => std::iter::once(0xfeffu16)
                    .chain(original.encode_utf16())
                    .flat_map(|u| {
                        if encoding == Encoding::Le {
                            u.to_le_bytes()
                        } else {
                            u.to_be_bytes()
                        }
                    })
                    .collect(),
            };
            fs::write(&p, &bytes).unwrap();
            let doc = Document::load(p.clone()).unwrap();
            assert_eq!(doc.text.as_ref(), "甲\n乙\n丙\n");
            doc.save(p.clone(), &doc.text).unwrap();
            assert_eq!(fs::read(&p).unwrap(), bytes);
            let saved = doc.save(p.clone(), "甲\n变\n丙\n").unwrap();
            assert!(saved.encoding == encoding);
            assert_eq!(decode(&saved.raw, false).unwrap().0, "甲\r\n变\n丙\r");
        }
    }
    #[test]
    fn stale_buffer_never_overwrites_external_edits() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("test.txt");
        fs::write(&p, "before").unwrap();
        let doc = Document::load(p.clone()).unwrap();
        fs::write(&p, "after!").unwrap();
        assert!(doc.save(p.clone(), "mine").is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "after!");
        let other = dir.path().join("other.txt");
        doc.save(other.clone(), "mine").unwrap();
        assert!(doc.save(other, "overwrite").is_err());
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&p, &link).unwrap();
        assert!(Document::load(link).is_err());
        fs::hard_link(&p, dir.path().join("hard.txt")).unwrap();
        assert!(Document::load(p.clone()).unwrap().save(p, "edit").is_err());
    }
    #[test]
    fn plist_round_trip_preserves_binary_and_invalid_xml_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.plist");
        let value = plist::Value::Array(vec![
            plist::Value::Data(vec![0, 1, 2]),
            plist::Value::String("初始".into()),
            plist::Value::Boolean(true),
        ]);
        value.to_file_binary(&path).unwrap();
        let doc = Document::load(path.clone()).unwrap();
        assert!(doc.save(path.clone(), "<broken>").is_err());
        assert_eq!(fs::read(&path).unwrap(), doc.raw.as_ref());
        let edited = doc.text.replace("初始", "完成");
        doc.save(path.clone(), &edited).unwrap();
        assert!(fs::read(&path).unwrap().starts_with(b"bplist"));
        assert_eq!(
            plist::Value::from_file(path).unwrap().as_array().unwrap()[1].as_string(),
            Some("完成")
        );
    }
    #[test]
    fn xml_plist_rejects_replacement_with_plain_text() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.plist");
        plist::Value::Boolean(true).to_file_xml(&file).unwrap();
        let doc = Document::load(file.clone()).unwrap();
        assert!(doc.save(file.clone(), "invalid").is_err());
        assert_eq!(fs::read(file).unwrap(), doc.raw.as_ref());
    }

    #[test]
    fn json_keeps_duplicate_keys_exponents_and_strings() {
        let text = r#"{"x":"a b,} \"c","x":[1.00e-8,99999999999999999999999999,{}]}"#;
        let pretty = format_json(text, false).unwrap();
        assert!(pretty.contains("\n  \"x\": "));
        assert_eq!(format_json(&pretty, true).unwrap(), text);
        assert!(format_json("{", true).is_err());
    }
}
// A draft belongs to one path and one exact on-disk revision.
#[derive(Clone, Default)]
pub struct Draft {
    generation: Arc<std::sync::atomic::AtomicU64>,
}
static DRAFT_IO: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
impl Draft {
    pub fn next(&self) -> u64 {
        self.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
    }
    fn key(doc: &Document, root: &Path) -> PathBuf {
        use sha2::{Digest, Sha256};
        use std::os::unix::ffi::OsStrExt;
        let mut hash = Sha256::new();
        hash.update(doc.path.as_os_str().as_bytes());
        hash.update([0]);
        hash.update(&doc.raw);
        root.join(format!("{:x}.draft", hash.finalize()))
    }
    fn directory() -> Result<PathBuf> {
        Ok(crate::settings::local_data_dir()
            .context("无可用草稿目录")?
            .join("EditorDrafts"))
    }
    pub fn recover(doc: &Document) -> Option<String> {
        let root = Self::directory().ok()?;
        let p = Self::key(doc, &root);
        let (bytes, _) = snapshot(&p).ok()?;
        let s = String::from_utf8(bytes).ok()?;
        (s != doc.text.as_ref() && !s.contains('\0') && !s.split('\n').any(|l| l.len() > 2 << 20)).then_some(s)
    }
    pub fn write(&self, doc: &Document, generation: u64, text: Option<&str>) -> Result<()> {
        self.commit(doc, generation, text, &Self::directory()?)
    }
    fn commit(&self, doc: &Document, generation: u64, text: Option<&str>, root: &Path) -> Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        let _guard = DRAFT_IO.lock();
        if generation != self.generation.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(());
        }
        let path = Self::key(doc, root);
        if let Some(text) = text.filter(|s| *s != doc.text.as_ref()) {
            ensure!(text.len() <= LIMIT, "草稿过大");
            fs::DirBuilder::new().mode(0o700).recursive(true).create(root)?;
            let mut tmp = tempfile::NamedTempFile::new_in(root)?;
            tmp.write_all(text.as_bytes())?;
            tmp.as_file().sync_all()?;
            tmp.persist(path)?;
        } else if let Err(e) = fs::remove_file(path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(e.into());
            }
        }
        Ok(())
    }
}
#[test]
fn draft_revision_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.txt");
    fs::write(&path, "source").unwrap();
    let doc = Document::load(path.clone()).unwrap();
    let slot = Draft::default();
    let id = slot.next();
    slot.commit(&doc, id, Some("unsaved"), dir.path()).unwrap();
    let file = Draft::key(&doc, dir.path());
    assert_eq!(fs::read_to_string(&file).unwrap(), "unsaved");
    assert_eq!(fs::metadata(&file).unwrap().mode() & 0o077, 0);
    fs::write(&path, "changed").unwrap();
    assert_ne!(file, Draft::key(&Document::load(path).unwrap(), dir.path()));
    slot.commit(&doc, slot.next(), None, dir.path()).unwrap();
    slot.commit(&doc, id, Some("stale"), dir.path()).unwrap();
    assert!(!file.exists());
}
