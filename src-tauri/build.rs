use std::path::PathBuf;
use std::process::Command;

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        build_dock_tile_plugin();
    }
    tauri_build::build()
}

fn build_dock_tile_plugin() {
    println!("cargo:rerun-if-changed=macos/TildeDockTile/TildeDockTile.m");
    println!("cargo:rerun-if-changed=macos/TildeDockTile/Info.plist");
    println!("cargo:rerun-if-changed=Info.plist");
    println!("cargo:rerun-if-env-changed=APPLE_SIGNING_IDENTITY");

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let src_dir = manifest.join("macos/TildeDockTile");
    let bundle = manifest.join("macos/build/TildeDockTile.docktileplugin");
    let contents = bundle.join("Contents");
    let macos = contents.join("MacOS");
    std::fs::create_dir_all(&macos).expect("create dock tile plugin dir");

    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("unsupported macOS arch: {other:?}"),
    };

    let binary = macos.join("TildeDockTile");
    run(
        Command::new("clang").args([
            "-arch",
            arch,
            "-bundle",
            "-fobjc-arc",
            "-framework",
            "Cocoa",
            "-mmacosx-version-min=11.0",
            "-o",
            binary.to_str().unwrap(),
            src_dir.join("TildeDockTile.m").to_str().unwrap(),
        ]),
        "compile TildeDockTile",
    );

    std::fs::copy(src_dir.join("Info.plist"), contents.join("Info.plist"))
        .expect("copy TildeDockTile Info.plist");

    let identity = std::env::var("APPLE_SIGNING_IDENTITY")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let mut sign = Command::new("codesign");
    sign.arg("--force");
    if let Some(id) = identity {
        sign.args(["--options", "runtime", "--timestamp", "--sign", &id]);
    } else {
        sign.args(["--sign", "-"]);
    }
    sign.arg(&bundle);
    run(&mut sign, "codesign TildeDockTile");
}

fn run(cmd: &mut Command, what: &str) {
    let out = cmd.output().unwrap_or_else(|e| panic!("failed to {what}: {e}"));
    if !out.status.success() {
        panic!(
            "{what} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
