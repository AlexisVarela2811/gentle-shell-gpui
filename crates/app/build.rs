//! Windows: embeds the app icon (resource id 1, which GPUI loads for its
//! window class) and version info into the exe. A no-op on other targets.

include!("../../packaging/windows/version_info.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../packaging/windows/version_info.rs");
    // GPUI constructs and lays out large element trees on the native UI
    // thread. Unoptimized Rust frames can exceed the MSVC default 1 MiB
    // executable stack, especially when an agent is first rendered.
    // Reserve virtual address space, not 8 MiB of committed memory.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg-bin=gentle-shell-gpui=/STACK:8388608");
    }
    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            windows_resources();
        }
    }
}

#[cfg(windows)]
fn windows_resources() {
    use std::path::PathBuf;

    let env = |key: &str| std::env::var(key).unwrap_or_else(|_| panic!("{key} is not set"));
    let icon = PathBuf::from(env("CARGO_MANIFEST_DIR")).join("../../packaging/icons/icon.ico");
    let icon = icon
        .canonicalize()
        .expect("packaging/icons/icon.ico is missing");
    println!("cargo:rerun-if-changed={}", icon.display());

    // `canonicalize` yields a `\\?\` verbatim path, which rc.exe rejects.
    let icon = icon.display().to_string();
    let icon = icon
        .strip_prefix(r"\\?\")
        .unwrap_or(&icon)
        .replace('\\', "\\\\");
    embed_version_info(
        "gentle-shell-gpui",
        "Gentle Shell",
        &format!("1 ICON \"{icon}\"\n"),
    );
}
