use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(od_graphics_lab_native)");
    println!("cargo:rerun-if-changed=src/graphics_lab_metal.m");
    println!("cargo:rerun-if-changed=src/graphics_lab_metal.h");
    println!("cargo:rerun-if-changed=src/graphics_lab_metal_internal.h");
    println!("cargo:rerun-if-changed=src/graphics_lab_triangle.m");
    println!("cargo:rerun-if-changed=src/graphics_lab_triangle.h");
    if env::var_os("CARGO_FEATURE_GRAPHICS_LAB").is_none()
        || env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
    {
        return;
    }
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    let architecture = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        Ok(other) => panic!("unsupported graphics-lab target architecture: {other}"),
        Err(error) => panic!("missing target architecture: {error}"),
    };
    for (name, source) in [
        ("od_graphics_lab_metal", "src/graphics_lab_metal.m"),
        ("od_graphics_lab_triangle", "src/graphics_lab_triangle.m"),
    ] {
        let object = out_dir.join(format!("{name}.o"));
        let archive = out_dir.join(format!("lib{name}.a"));
        match std::fs::remove_file(&archive) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("remove stale {name} archive: {error}"),
        }
        let status = Command::new("xcrun")
            .args([
                "clang",
                "-fobjc-arc",
                "-fmodules",
                "-mmacosx-version-min=14.0",
                "-c",
                "-arch",
                architecture,
            ])
            .arg(source)
            .arg("-o")
            .arg(&object)
            .status()
            .unwrap_or_else(|error| panic!("run xcrun clang for {name}: {error}"));
        assert!(status.success(), "compile {name}");
        let status = Command::new("ar")
            .arg("crs")
            .arg(&archive)
            .arg(&object)
            .status()
            .unwrap_or_else(|error| panic!("archive {name}: {error}"));
        assert!(status.success(), "archive {name}");
        println!("cargo:rustc-link-lib=static={name}");
    }
    println!("cargo:rustc-cfg=od_graphics_lab_native");
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=framework=Metal");
    println!("cargo:rustc-link-lib=framework=Foundation");
}
