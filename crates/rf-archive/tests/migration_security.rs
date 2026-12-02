#![cfg(target_os = "macos")]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rf_archive::{
    Cancelled, CompressOptions, Engine, Format, Options, PasswordError, capabilities,
    capabilities_for_format, check_password, compress_with, extract_with, is_supported, list_with,
    needs_password, test_archive,
};

struct Scratch(PathBuf);
impl Scratch {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("rf-mig-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn capabilities_match_hybrid_architecture() {
    assert_eq!(capabilities_for_format(Format::Zip).engine, Engine::NativeZip);
    assert_eq!(capabilities_for_format(Format::SevenZ).engine, Engine::SevenZip);
    assert_eq!(capabilities_for_format(Format::TarZst).engine, Engine::Libarchive);
    assert!(capabilities_for_format(Format::SevenZ).supports_password);
    assert!(!capabilities_for_format(Format::TarZst).supports_password);

    let d = Scratch::new("caps");
    for (name, engine, can_create) in [
        ("a.zip", Engine::NativeZip, true),
        ("a.7z", Engine::SevenZip, true),
        ("a.rar", Engine::SevenZip, false),
        ("a.cab", Engine::SevenZip, false),
        ("a.wim", Engine::SevenZip, false),
        ("a.dmg", Engine::SevenZip, false),
        ("a.tar.zst", Engine::Libarchive, true),
        ("a.cpio", Engine::Libarchive, false),
        ("a.iso", Engine::NativeIso, false),
    ] {
        let p = d.0.join(name);
        let c = capabilities(&p).expect(name);
        assert_eq!(c.engine, engine, "{name}");
        assert_eq!(c.can_create, can_create, "{name}");
    }
}

#[test]
fn integrity_test_and_header_encrypted_7z() {
    let d = Scratch::new("7ztest");
    let src = d.0.join("src");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("secret.txt"), b"top secret payload").unwrap();

    let arch = d.0.join("enc.7z");
    let co = CompressOptions {
        password: Some("p@ss word 中文".into()),
        ..Default::default()
    };
    compress_with(&[src], &arch, Format::SevenZ, 3, &co, &mut |_| {}, &|| false).unwrap();

    assert!(needs_password(&arch).unwrap());
    let wrong = Options { password: Some("wrong".into()), ..Default::default() };
    assert_eq!(
        check_password(&arch, &wrong).unwrap_err().downcast_ref::<PasswordError>(),
        Some(&PasswordError::Wrong)
    );
    assert_eq!(
        check_password(&arch, &Options::default()).unwrap_err().downcast_ref::<PasswordError>(),
        Some(&PasswordError::Required)
    );

    let right = Options { password: Some("p@ss word 中文".into()), ..Default::default() };
    check_password(&arch, &right).unwrap();
    test_archive(&arch, &right, &mut |_| {}, &|| false).unwrap();

    // Corrupting bytes in the archive must fail integrity test.
    let mut bytes = fs::read(&arch).unwrap();
    let len = bytes.len();
    bytes[len - 5] ^= 0xFF;
    let bad = d.0.join("bad.7z");
    fs::write(&bad, bytes).unwrap();
    assert!(test_archive(&bad, &right, &mut |_| {}, &|| false).is_err());
}

#[test]
fn sevenzip_symlink_parent_and_escape_rejected() {
    let d = Scratch::new("7zslip");
    let sevenzz = rf_archive::sevenzip_exe().expect("7zz available");
    let outside = d.0.join("outside");
    fs::create_dir_all(&outside).unwrap();

    let src = d.0.join("src");
    fs::create_dir_all(&src).unwrap();
    std::os::unix::fs::symlink("../outside", src.join("escape")).unwrap();

    let arch = d.0.join("escape.7z");
    let st = Command::new(&sevenzz)
        .args(["a", "-t7z", "-snl", "-bso0", "-bsp0"])
        .arg(&arch)
        .arg(src.join("escape"))
        .status()
        .unwrap();
    assert!(st.success());

    let out = d.0.join("out");
    let res = extract_with(&arch, &out, &Options::default(), &mut |_| {}, &|| false);
    assert!(res.is_err(), "escaping symlink in 7z must be rejected");
    assert!(fs::symlink_metadata(out.join("escape")).is_err());
    // Staging directory must be cleaned up.
    assert!(
        !out.exists()
            || fs::read_dir(&out)
                .unwrap()
                .filter_map(|e| e.ok())
                .all(|e| !e.file_name().to_string_lossy().starts_with(".rf-stage-"))
    );
}

#[test]
fn unicode_cjk_filenames_roundtrip_all_formats() {
    let d = Scratch::new("cjk");
    let src = d.0.join("中文目录");
    fs::create_dir_all(src.join("日本語")).unwrap();
    fs::write(src.join("日本語/テスト_Şirket.txt"), "你好世界 こんにちは Merhaba").unwrap();

    for (fmt, ext) in [
        (Format::Zip, "zip"),
        (Format::SevenZ, "7z"),
        (Format::Tar, "tar"),
        (Format::TarGz, "tar.gz"),
        (Format::TarZst, "tar.zst"),
    ] {
        let arch = d.0.join(format!("cjk.{ext}"));
        compress_with(&[src.clone()], &arch, fmt, 3, &CompressOptions::default(), &mut |_| {}, &|| false)
            .unwrap();
        let entries = list_with(&arch, &Options::default()).unwrap();
        assert!(
            entries.iter().any(|e| e.path.contains("テスト_") && e.path.contains("irket.txt")),
            "{ext}: {entries:?}"
        );
        let out = d.0.join(format!("out_{ext}"));
        extract_with(&arch, &out, &Options::default(), &mut |_| {}, &|| false).unwrap();
        assert_eq!(
            fs::read_to_string(out.join("中文目录/日本語/テスト_Şirket.txt")).unwrap(),
            "你好世界 こんにちは Merhaba"
        );
    }
}

#[test]
fn cpio_and_xar_via_libarchive() {
    let d = Scratch::new("unixfmt");
    let src = d.0.join("payload");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("hello.txt"), b"hello unix").unwrap();

    // Create cpio using macOS /usr/bin/cpio
    let cpio_path = d.0.join("test.cpio");
    let cpio_out = Command::new("sh")
        .arg("-c")
        .arg(format!("cd '{}' && printf 'hello.txt\\n' | /usr/bin/cpio -o > '{}'", src.display(), cpio_path.display()))
        .status()
        .unwrap();
    assert!(cpio_out.success());
    assert!(is_supported(&cpio_path));
    let entries = list_with(&cpio_path, &Options::default()).unwrap();
    assert!(entries.iter().any(|e| e.path.ends_with("hello.txt")));
    let out_cpio = d.0.join("out_cpio");
    extract_with(&cpio_path, &out_cpio, &Options::default(), &mut |_| {}, &|| false).unwrap();
    assert_eq!(fs::read(out_cpio.join("hello.txt")).unwrap(), b"hello unix");

    // Create xar using macOS /usr/bin/xar
    let xar_path = d.0.join("test.xar");
    let xar_st = Command::new("sh")
        .arg("-c")
        .arg(format!("cd '{}' && /usr/bin/xar -cf '{}' hello.txt", src.display(), xar_path.display()))
        .status()
        .unwrap();
    assert!(xar_st.success());
    assert!(is_supported(&xar_path));
    let out_xar = d.0.join("out_xar");
    extract_with(&xar_path, &out_xar, &Options::default(), &mut |_| {}, &|| false).unwrap();
    assert_eq!(fs::read(out_xar.join("hello.txt")).unwrap(), b"hello unix");
}

#[test]
fn concurrent_compress_and_extract() {
    let d = Scratch::new("concurrent");
    let src = d.0.join("data");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("a.bin"), vec![42u8; 256 * 1024]).unwrap();

    std::thread::scope(|s| {
        for (idx, fmt) in [Format::Zip, Format::SevenZ, Format::TarGz, Format::TarZst].into_iter().enumerate() {
            let src = src.clone();
            let root = d.0.clone();
            s.spawn(move || {
                let arch = root.join(format!("t{idx}.{}", fmt.extension()));
                compress_with(&[src], &arch, fmt, 1, &CompressOptions::default(), &mut |_| {}, &|| false).unwrap();
                let out = root.join(format!("out{idx}"));
                let es = extract_with(&arch, &out, &Options::default(), &mut |_| {}, &|| false).unwrap();
                assert_eq!(es.files, 1);
            });
        }
    });
}

#[test]
fn cancel_7z_compress_leaves_no_part_file() {
    let d = Scratch::new("cancel7z");
    let src = d.0.join("big.bin");
    fs::write(&src, vec![7u8; 4 * 1024 * 1024]).unwrap();
    let dest = d.0.join("cancelled.7z");
    let flag = Arc::new(AtomicBool::new(true));
    let flag2 = flag.clone();
    let err = compress_with(
        &[src],
        &dest,
        Format::SevenZ,
        5,
        &CompressOptions::default(),
        &mut |_| {},
        &|| flag2.load(Ordering::Relaxed),
    )
    .unwrap_err();
    assert!(err.downcast_ref::<Cancelled>().is_some(), "{err:#}");
    assert!(!dest.exists());
    assert!(!d.0.join("cancelled.7z.part").exists());
}
