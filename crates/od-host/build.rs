use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(od_graphics_lab_native)");
    println!("cargo:rerun-if-changed=src/graphics_lab_metal.m");
    println!("cargo:rerun-if-changed=src/graphics_lab_metal.h");
    if env::var_os("CARGO_FEATURE_GRAPHICS_LAB").is_none()
        || env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
    {
        return;
    }
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    let object = out_dir.join("graphics_lab_metal.o");
    let architecture = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        Ok(other) => panic!("unsupported graphics-lab target architecture: {other}"),
        Err(error) => panic!("missing target architecture: {error}"),
    };
    let archive = out_dir.join("libod_graphics_lab_metal.a");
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
        .arg("src/graphics_lab_metal.m")
        .arg("-o")
        .arg(&object)
        .status()
        .expect("run xcrun clang for opt-in Metal bridge");
    assert!(status.success(), "compile opt-in Metal bridge");
    let status = Command::new("ar")
        .arg("crs")
        .arg(&archive)
        .arg(&object)
        .status()
        .expect("archive opt-in Metal bridge");
    assert!(status.success(), "archive opt-in Metal bridge");
    println!("cargo:rustc-cfg=od_graphics_lab_native");
    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=od_graphics_lab_metal");
    println!("cargo:rustc-link-lib=framework=Metal");
    println!("cargo:rustc-link-lib=framework=Foundation");
}
