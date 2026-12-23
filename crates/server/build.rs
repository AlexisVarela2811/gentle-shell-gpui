//! Windows: embeds version info into the exe. A no-op on other targets.

include!("../../packaging/windows/version_info.rs");

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../packaging/windows/version_info.rs");
    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            embed_version_info("gentle-shell-server", "Gentle Shell server", "");
        }
    }
}
