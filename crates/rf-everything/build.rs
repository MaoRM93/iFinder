use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn locate_core_dir(manifest_dir: &Path) -> PathBuf {
    if let Ok(p) = env::var("MACEVERYTHING_CORE_DIR") {
        let pb = PathBuf::from(p);
        if pb.is_dir() {
            return pb;
        }
    }
    let candidates = [
        manifest_dir.join("../../../macEverythingGlass/MacEverything/Core"),
        manifest_dir.join("../../../../macEverythingGlass/MacEverything/Core"),
    ];
    for c in candidates {
        if c.is_dir() {
            return c.canonicalize().unwrap_or(c);
        }
    }
    panic!(
        "Cannot locate MacEverything/Core directory. Set MACEVERYTHING_CORE_DIR to macEverythingGlass/MacEverything/Core."
    );
}

fn locate_re2() -> (Vec<PathBuf>, PathBuf) {
    let prefixes = [
        env::var("RE2_PREFIX").ok(),
        Some("/opt/homebrew/opt/re2".to_string()),
        Some("/usr/local/opt/re2".to_string()),
    ];
    for p in prefixes.into_iter().flatten() {
        let root = PathBuf::from(p);
        let inc = root.join("include");
        let lib = root.join("lib");
        if inc.join("re2/re2.h").exists() && lib.is_dir() {
            let mut incs = vec![inc];
            for absl in [
                root.parent().map(|pp| pp.join("abseil/include")),
                Some(PathBuf::from("/opt/homebrew/opt/abseil/include")),
                Some(PathBuf::from("/opt/homebrew/include")),
                Some(PathBuf::from("/usr/local/opt/abseil/include")),
            ]
            .into_iter()
            .flatten()
            {
                if absl.join("absl/base/call_once.h").exists() && !incs.contains(&absl) {
                    incs.push(absl);
                }
            }
            return (incs, lib);
        }
    }
    panic!("Cannot locate RE2 headers/libs. Install re2 via Homebrew or set RE2_PREFIX.");
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let core_dir = locate_core_dir(&manifest_dir);
    let ffi_dir = manifest_dir.join("ffi");
    let (re2_incs, re2_lib) = locate_re2();

    println!("cargo:rerun-if-changed={}", ffi_dir.join("rf_everything_ffi.h").display());
    println!("cargo:rerun-if-changed={}", ffi_dir.join("rf_everything_ffi.cpp").display());
    println!("cargo:rerun-if-env-changed=MACEVERYTHING_CORE_DIR");
    println!("cargo:rerun-if-env-changed=RE2_PREFIX");

    let mut srcs = vec![ffi_dir.join("rf_everything_ffi.cpp")];
    for entry in fs::read_dir(&core_dir).expect("read MacEverything/Core") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("cpp") {
            // Skip HeapArena.cpp in embedded iFinder: overriding global ::operator new
            // hijacks Metal/AppKit/CoreText/PDFKit allocations into a leaky 4 GB sparse
            // bump arena that eventually overflows into system malloc. Stubs live in
            // rf_everything_ffi.cpp.
            if path.file_name().and_then(|n| n.to_str()) == Some("HeapArena.cpp") {
                continue;
            }
            println!("cargo:rerun-if-changed={}", path.display());
            srcs.push(path);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("h" | "hpp")) {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
    srcs.sort();

    let obj_dir = out_dir.join("objs");
    fs::create_dir_all(&obj_dir).expect("create obj dir");

    assert_eq!(env::var("CARGO_CFG_TARGET_ARCH").as_deref(), Ok("aarch64"),
        "The macOS embedded search engine requires Apple Silicon");
    let arch = "arm64";
    let opt = if env::var("OPT_LEVEL").as_deref() == Ok("0") {
        "-O0"
    } else {
        "-O2"
    };

    let objs: Vec<PathBuf> = std::thread::scope(|s| {
        let jobs = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        let chunks = (srcs.len() + jobs - 1) / jobs.max(1);
        let handles: Vec<_> = srcs
            .chunks(chunks.max(1))
            .map(|chunk| {
                let core_dir = &core_dir;
                let ffi_dir = &ffi_dir;
                let re2_incs = &re2_incs;
                let obj_dir = &obj_dir;
                s.spawn(move || {
                    let mut built = Vec::with_capacity(chunk.len());
                    for src in chunk {
                        let stem = src.file_stem().unwrap().to_string_lossy();
                        let obj = obj_dir.join(format!("{stem}.o"));
                        let mut cmd = Command::new("clang++");
                        cmd.args(["-std=c++20", opt, "-fPIC", "-arch", arch, "-w", "-c"])
                            .arg("-I")
                            .arg(core_dir)
                            .arg("-I")
                            .arg(ffi_dir);
                        for inc in re2_incs {
                            cmd.arg("-I").arg(inc);
                        }
                        let status = cmd
                            .arg(src)
                            .arg("-o")
                            .arg(&obj)
                            .status()
                            .expect("invoke clang++");
                        assert!(status.success(), "clang++ failed compiling {}", src.display());
                        built.push(obj);
                    }
                    built
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });

    let lib_path = out_dir.join("libeverything_core.a");
    let _ = fs::remove_file(&lib_path);
    let mut ar = Command::new("ar");
    ar.arg("rcs").arg(&lib_path).args(&objs);
    let status = ar.status().expect("invoke ar");
    assert!(status.success(), "ar failed creating {}", lib_path.display());

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=everything_core");
    println!("cargo:rustc-link-search=native={}", re2_lib.display());
    println!("cargo:rustc-link-lib=dylib=re2");
    println!("cargo:rustc-link-lib=c++");
    println!("cargo:rustc-link-lib=framework=CoreServices");
    println!("cargo:rustc-link-lib=framework=CoreFoundation");
}
