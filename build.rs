//! Embeds the application icon into `luma.exe` on Windows.
//!
//! `assets/luma.rc` references `icon.ico` (the same file the installer ships). `windres` from the
//! MinGW toolchain compiles it to a COFF object whose `.rsrc` section is linked into the binary.
//! When `windres` is unavailable the build still succeeds and only the embedded icon is skipped.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/luma.rc");
    println!("cargo:rerun-if-changed=assets/icon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("out dir"));
    let object = out_dir.join("luma-icon.o");

    let windres = std::env::var_os("WINDRES")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("windres"));

    let status = Command::new(&windres)
        .current_dir(&manifest)
        .args([
            "--input",
            "assets/luma.rc",
            "--include-dir",
            "assets",
            "--output-format=coff",
            "--output",
        ])
        .arg(&object)
        .status();

    match status {
        Ok(code) if code.success() => {
            println!("cargo:rustc-link-arg-bins={}", object.display());
        }
        Ok(code) => {
            println!(
                "cargo:warning=windres 退出码 {code}，luma.exe 将不包含嵌入图标"
            );
        }
        Err(error) => {
            println!(
                "cargo:warning=无法运行 windres（{error}），luma.exe 将不包含嵌入图标"
            );
        }
    }
}