//! The default permission mode, in a file that Gentle Shell also reads and
//! writes (`<config>/permission-mode.json`, `lib/permission-mode-policy.ts`).

use std::path::Path;

use gentle_core::gentle_state::PermissionMode;
use serde_json::{Value, json};

const FILE: &str = "permission-mode.json";
const SCHEMA: &str = "gentle-pi.permission-mode/v1";

/// Save the default every fresh session starts in: exactly two keys, mode
/// 0600, in one step.
pub fn save_default_mode(config: &Path, mode: PermissionMode) -> std::io::Result<()> {
    std::fs::create_dir_all(config)?;
    let body = format!(
        "{{\n  \"schema\": \"{SCHEMA}\",\n  \"mode\": \"{}\"\n}}\n",
        mode.id()
    );
    let target = config.join(FILE);
    let temp = config.join(format!(".{FILE}.{}.tmp", std::process::id()));
    std::fs::write(&temp, body)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&temp, &target).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

/// The user's default, as Gentle Shell reads it: none in a file that isn't
/// just so.
pub(crate) fn default_mode() -> Option<PermissionMode> {
    let file = crate::resolve_homes().config.join(FILE);
    let kept: Value = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    let mode = known(kept["mode"].as_str()?)?;
    (kept == json!({"schema": SCHEMA, "mode": mode.id()})).then_some(mode)
}

/// The mode Gentle Shell calls `id`.
pub(crate) fn known(id: &str) -> Option<PermissionMode> {
    PermissionMode::ALL.into_iter().find(|mode| mode.id() == id)
}
