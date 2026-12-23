// Shared by the build scripts of the two Windows programs (`include!`): the
// version info Windows shows and code signing checks. Both carry the same
// product name and version.

/// Embeds `VERSIONINFO` for `<program>.exe`, after any `resources` lines.
#[cfg(windows)]
fn embed_version_info(program: &str, description: &str, resources: &str) {
    let env = |key: &str| std::env::var(key).unwrap_or_else(|_| panic!("{key} is not set"));
    let version = env("CARGO_PKG_VERSION");
    let numeric = format!(
        "{},{},{},0",
        env("CARGO_PKG_VERSION_MAJOR"),
        env("CARGO_PKG_VERSION_MINOR"),
        env("CARGO_PKG_VERSION_PATCH")
    );
    // Numeric constants instead of <winver.h> (VOS_NT_WINDOWS32, VFT_APP), so
    // rc.exe needs no SDK include path.
    let rc = format!(
        r#"{resources}1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Gentle Shell"
      VALUE "FileDescription", "{description}"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "{program}"
      VALUE "OriginalFilename", "{program}.exe"
      VALUE "ProductName", "Gentle Shell"
      VALUE "ProductVersion", "{version}"
      VALUE "LegalCopyright", "MIT License"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let path = std::path::PathBuf::from(env("OUT_DIR")).join(format!("{program}.rc"));
    std::fs::write(&path, rc).expect("writing the resource script");
    embed_resource::compile(&path, embed_resource::NONE)
        .manifest_optional()
        .expect("compiling Windows resources");
}
