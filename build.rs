// Embeds the application icon into the executable (GNU toolchain only).

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/app.rc");

    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("gnu") {
        return;
    }

    // The host windres emits an x64 object, which cannot be linked into an
    // Arm64 gnullvm build. The tray icon comes from include_bytes!, and the
    // Store package carries its own tile assets, so skipping is harmless.
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("x86_64") {
        return;
    }

    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let object = out.join("app_icon.o");
    let status = Command::new("windres")
        .args(["assets/app.rc", "-O", "coff", "-o"])
        .arg(&object)
        .status();

    match status {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg={}", object.display());
        }
        _ => println!("cargo:warning=could not embed the executable icon (windres missing)"),
    }
}
