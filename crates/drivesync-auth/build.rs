//! Reads the Desktop OAuth client from the git-ignored `local.properties` at the repository root (or from the
//! DRIVESYNC_DESKTOP_CLIENT_ID / DRIVESYNC_DESKTOP_CLIENT_SECRET environment variables on CI) and bakes it into
//! the binary. Builds without it still work; only sign-in fails, with a clear message.
use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let props = root.join("local.properties");
    println!("cargo:rerun-if-changed={}", props.display());
    println!("cargo:rerun-if-env-changed=DRIVESYNC_DESKTOP_CLIENT_ID");
    println!("cargo:rerun-if-env-changed=DRIVESYNC_DESKTOP_CLIENT_SECRET");
    let text = std::fs::read_to_string(&props).unwrap_or_default();
    let prop = |key: &str| {
        text.lines()
            .filter_map(|l| l.split_once('='))
            .find(|(k, _)| k.trim() == key)
            .map(|(_, v)| v.trim().to_string())
    };
    let id = std::env::var("DRIVESYNC_DESKTOP_CLIENT_ID")
        .ok()
        .or_else(|| prop("drivesync.desktopClientId"))
        .unwrap_or_default();
    let secret = std::env::var("DRIVESYNC_DESKTOP_CLIENT_SECRET")
        .ok()
        .or_else(|| prop("drivesync.desktopClientSecret"))
        .unwrap_or_default();
    println!("cargo:rustc-env=DRIVESYNC_BUILT_CLIENT_ID={id}");
    println!("cargo:rustc-env=DRIVESYNC_BUILT_CLIENT_SECRET={secret}");
}
