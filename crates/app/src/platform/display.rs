//! The display server the window uses on Linux: X11, through XWayland under
//! a Wayland session, so the in-app browser can embed WebKitGTK as a child
//! window (Wayland has none). `GENTLE_SHELL_GPUI_WAYLAND=1` keeps it on
//! Wayland, and so does WSLg unless that is `0`, since its XWayland windows
//! wear a frame the app can't remove
//! (`gentle_core::display_server::linux_window`). Only GPUI is told: the
//! process keeps `WAYLAND_DISPLAY`, so terminals and agents still run
//! Wayland programs natively.

use gentle_core::display_server::DisplayServer;

/// The display server the window connects to (Linux; elsewhere `None`).
pub fn window() -> DisplayServer {
    if !cfg!(target_os = "linux") {
        return DisplayServer::None;
    }
    gentle_core::display_server::linux_window(
        std::env::var_os("WAYLAND_DISPLAY").as_deref(),
        std::env::var_os("DISPLAY").as_deref(),
        std::env::var_os(gentle_core::display_server::NATIVE_WAYLAND_ENV).as_deref(),
        std::env::var_os("WSL_DISTRO_NAME").as_deref(),
    )
}

/// The windowing GPUI starts in when it isn't the one it would pick itself:
/// X11 under a Wayland session. Programs GPUI launches for the app (a URL's
/// browser, `xdg-open`) get this environment, so they too start on XWayland
/// unless they are already running.
#[cfg(target_os = "linux")]
pub fn windowing() -> Option<gpui_kit::WindowingRequest> {
    let detected = gpui_kit::GraphicalEnvironment::detect();
    let on_wayland = detected
        .wayland_display
        .as_ref()
        .is_some_and(|display| !display.is_empty());
    (on_wayland && window() == DisplayServer::X11).then_some(gpui_kit::WindowingRequest::Windowed(
        gpui_kit::GraphicalEnvironment {
            wayland_display: None,
            ..detected
        },
    ))
}

/// XWayland keeps its per-session X cookie in `$XDG_RUNTIME_DIR` (`xauth_*`,
/// or `.mutter-Xwaylandauth.*` under GNOME), and a Wayland session need not
/// export `XAUTHORITY`. The window connects to X11 (so the in-app browser can
/// embed), and without the cookie that connection fails with "Authorization
/// required, but no authorization protocol specified". Under a Wayland
/// session, when `XAUTHORITY` is unset, point it at the runtime dir's newest
/// cookie with a record for `DISPLAY`, else `~/.Xauthority`
/// (`gentle_core::display_server::x11_authority_cookie`). A plain X11
/// session is left alone: the runtime dir belongs to the user, not the
/// session, so it may hold another session's cookie, and libxcb already falls
/// back to `~/.Xauthority`.
/// Terminals, agents and whatever they start inherit it, so their X11
/// programs connect too.
///
/// Call it first in `main`, and nowhere else: it changes the process
/// environment, which is only sound while no other thread exists.
#[cfg(target_os = "linux")]
pub fn ensure_x11_authority() {
    use std::path::PathBuf;
    if window() != DisplayServer::X11 {
        return;
    }
    if std::env::var_os("XAUTHORITY").is_some_and(|value| !value.is_empty()) {
        return;
    }
    // No Wayland session: nothing is chosen (`x11_authority_cookie`), so the
    // runtime dir, which may hold another session's cookie, is not even read.
    let wayland_display = std::env::var_os("WAYLAND_DISPLAY");
    if wayland_display
        .as_ref()
        .is_none_or(|value| value.is_empty())
    {
        return;
    }
    let runtime_cookies = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .map(|dir| runtime_xauth_cookies(&dir))
        .unwrap_or_default();
    let home_xauthority = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".Xauthority"))
        .filter(|path| path.is_file());
    if let Some(path) = gentle_core::display_server::x11_authority_cookie(
        wayland_display.as_deref(),
        std::env::var_os("DISPLAY").as_deref(),
        &runtime_cookies,
        home_xauthority,
    ) {
        // SAFETY: `main` calls this as its first statement, before the crash
        // handler, the single-instance listener (`instance::claim`) and GPUI
        // start any thread, so nothing else reads or writes the environment.
        unsafe {
            std::env::set_var("XAUTHORITY", path);
        }
    }
}

/// Mesa's software Vulkan driver (lavapipe) up to 24.0 leaves an X11 window
/// of GPUI's empty: it sends every frame at depth 24 to the window's 32-bit
/// visual, the X server refuses each one, and nobody hears of it. GPUI picks
/// that driver whenever no GPU draws, before GL's software driver, which does
/// draw. On X11, hide an old lavapipe from the Vulkan loader
/// (`gentle_core::vulkan_drivers::x11_steering`), unless the user chose the
/// drivers with the loader's variables. Returns what to tell the user once
/// this launch turns out to be the app (not one handing over to it).
///
/// Terminals, agents and whatever they start inherit the variables, so their
/// Vulkan programs don't see that lavapipe either.
///
/// Call it from `main` before any thread starts: it changes the process
/// environment.
#[cfg(target_os = "linux")]
pub fn hide_vulkan_drivers_that_leave_the_window_empty() -> Option<String> {
    use gentle_core::vulkan_drivers::{
        ADD_DRIVER_FILES_ENV, DRIVER_FILES_ENVS, LOADER_DRIVERS_DISABLE_ENV,
        LOADER_DRIVERS_SELECT_ENV, LoaderEnv, manifest_dirs, x11_steering,
    };
    use std::env::var_os;
    if window() != DisplayServer::X11 {
        return None;
    }
    let driver_files = DRIVER_FILES_ENVS.map(var_os);
    let drivers_select = var_os(LOADER_DRIVERS_SELECT_ENV);
    let drivers_disable = var_os(LOADER_DRIVERS_DISABLE_ENV);
    let env = LoaderEnv {
        driver_files: [driver_files[0].as_deref(), driver_files[1].as_deref()],
        drivers_select: drivers_select.as_deref(),
        drivers_disable: drivers_disable.as_deref(),
    };
    let mut manifests = Vec::new();
    for dir in manifest_dirs(
        var_os("HOME").as_deref(),
        var_os("XDG_CONFIG_HOME").as_deref(),
        var_os("XDG_CONFIG_DIRS").as_deref(),
        var_os("XDG_DATA_HOME").as_deref(),
        var_os("XDG_DATA_DIRS").as_deref(),
    ) {
        read_vulkan_manifests(&dir, &mut manifests);
    }
    // Files or directories the loader reads besides its own.
    for path in var_os(ADD_DRIVER_FILES_ENV)
        .map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
        .unwrap_or_default()
    {
        read_vulkan_manifests(&path, &mut manifests);
    }
    let steering = x11_steering(&manifests, &env, has_gpu_device())?;
    // SAFETY: `main` calls this before the single-instance listener
    // (`instance::claim`) and GPUI start any thread, so nothing else reads or
    // writes the environment.
    unsafe {
        if let Some(globs) = &steering.drivers_disable {
            std::env::set_var(LOADER_DRIVERS_DISABLE_ENV, globs);
        }
        if let Some(files) = &steering.driver_files {
            for name in DRIVER_FILES_ENVS {
                std::env::set_var(name, files);
            }
        }
    }
    let hidden: Vec<String> = steering
        .hidden
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    Some(format!(
        "gentle-shell-gpui: hid Mesa's software Vulkan driver before 24.1 ({}) from \
         the Vulkan loader, since it leaves X11 windows like this one empty; the window \
         can fall back to OpenGL. Set {} to choose the Vulkan drivers yourself.",
        hidden.join(", "),
        DRIVER_FILES_ENVS[0]
    ))
}

/// The Vulkan driver manifests at `path`: the file itself, or the `*.json`
/// regular files in it (sorted, as the loader reads a directory's manifests
/// in no particular order).
#[cfg(target_os = "linux")]
fn read_vulkan_manifests(
    path: &std::path::Path,
    manifests: &mut Vec<gentle_core::vulkan_drivers::Manifest>,
) {
    // A manifest is a few hundred bytes; anything far bigger isn't one.
    const MAX: u64 = 64 * 1024;
    let read = |path: std::path::PathBuf| {
        // Following links; a FIFO would block the read before the app starts.
        let metadata = std::fs::metadata(&path).ok()?;
        if !metadata.is_file() || metadata.len() > MAX {
            return None;
        }
        let contents = std::fs::read(&path).ok()?;
        Some(gentle_core::vulkan_drivers::Manifest { path, contents })
    };
    let Ok(entries) = std::fs::read_dir(path) else {
        manifests.extend(read(path.to_path_buf()));
        return;
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    paths.sort();
    manifests.extend(paths.into_iter().filter_map(read));
}

/// Whether the machine has a GPU a Vulkan driver could open: a DRM render
/// node, or NVIDIA's proprietary driver's device.
#[cfg(target_os = "linux")]
fn has_gpu_device() -> bool {
    let render_node = std::fs::read_dir("/dev/dri").is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.file_name().to_string_lossy().starts_with("renderD"))
    });
    render_node || std::path::Path::new("/dev/nvidiactl").exists()
}

/// XWayland's cookies in a runtime dir, read with their modification time.
#[cfg(target_os = "linux")]
fn runtime_xauth_cookies(dir: &std::path::Path) -> Vec<gentle_core::display_server::RuntimeCookie> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            if !gentle_core::display_server::is_runtime_x11_cookie(&name.to_string_lossy()) {
                return None;
            }
            let path = entry.path();
            // Following links; anything but a regular file (a FIFO would
            // block the read before the app even starts) is skipped.
            let metadata = std::fs::metadata(&path).ok()?;
            if !metadata.is_file() {
                return None;
            }
            let modified = metadata.modified().ok()?;
            let contents = std::fs::read(&path).ok()?;
            Some(gentle_core::display_server::RuntimeCookie {
                path,
                modified,
                contents,
            })
        })
        .collect()
}
