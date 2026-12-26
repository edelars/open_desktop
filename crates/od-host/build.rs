use std::env;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const DDI_IMAGE_SIZE: usize = 33_088;
const DDI_IMAGE_SHA256: &str = "681208168b6121907d8b24d89c06bd1eb056bd7b0eeea589dcdbe5f060bb4a8b";

fn embed_graphics_lab_ddi_image(out_dir: &Path) {
    println!("cargo:rerun-if-env-changed=OD_GRAPHICS_LAB_DDI_IMAGE");
    let Some(image_path) = env::var_os("OD_GRAPHICS_LAB_DDI_IMAGE") else {
        return;
    };
    let image_path = PathBuf::from(image_path);
    assert!(
        image_path.is_absolute(),
        "OD_GRAPHICS_LAB_DDI_IMAGE must be an absolute path"
    );
    let image_path_string = image_path.to_string_lossy();
    assert!(
        !image_path_string.contains('\n') && !image_path_string.contains('\r'),
        "OD_GRAPHICS_LAB_DDI_IMAGE cannot contain a newline"
    );
    println!("cargo:rerun-if-changed={}", image_path.display());

    // Read at most the expected payload plus one byte, so an oversized input is never
    // loaded into build-script memory. The digest is computed over these exact bytes.
    let metadata = std::fs::metadata(&image_path)
        .unwrap_or_else(|error| panic!("inspect DDI image {}: {error}", image_path.display()));
    assert!(metadata.is_file(), "DDI image must be a regular file");
    let file = std::fs::File::open(&image_path)
        .unwrap_or_else(|error| panic!("open DDI image {}: {error}", image_path.display()));
    let mut bytes = Vec::with_capacity(DDI_IMAGE_SIZE + 1);
    file.take((DDI_IMAGE_SIZE + 1) as u64)
        .read_to_end(&mut bytes)
        .unwrap_or_else(|error| panic!("read DDI image {}: {error}", image_path.display()));
    assert_eq!(
        bytes.len(),
        DDI_IMAGE_SIZE,
        "DDI image must be exactly {DDI_IMAGE_SIZE} bytes"
    );

    let mut hasher = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run /usr/bin/shasum to verify DDI image");
    hasher
        .stdin
        .take()
        .expect("shasum stdin")
        .write_all(&bytes)
        .expect("write exact DDI image bytes to shasum");
    let result = hasher.wait_with_output().expect("wait for shasum");
    assert!(
        result.status.success(),
        "shasum failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let digest = String::from_utf8(result.stdout).expect("shasum output is UTF-8");
    let actual = digest
        .split_whitespace()
        .next()
        .expect("shasum returned a digest");
    assert_eq!(
        actual, DDI_IMAGE_SHA256,
        "DDI image SHA-256 does not match the verified fixture"
    );

    std::fs::write(out_dir.join("od3d11_guest.bin"), &bytes)
        .expect("write verified DDI image to OUT_DIR");
    println!("cargo:rustc-cfg=od_graphics_lab_ddi");
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(od_graphics_lab_native)");
    println!("cargo:rustc-check-cfg=cfg(od_graphics_lab_ddi)");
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
    embed_graphics_lab_ddi_image(&out_dir);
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
