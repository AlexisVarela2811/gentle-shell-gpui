//! Vulkan drivers that open the window on Linux X11 and then never show a
//! frame. GPUI draws with the first adapter that configures the window's
//! surface, Vulkan before OpenGL, and an X11 window of its always has a
//! 32-bit (ARGB) visual. Mesa's software Vulkan driver (lavapipe) up to 24.0
//! presents through `xcb_put_image` with a hard-coded depth of 24 whenever
//! the X server lacks DRI3 shared-memory pixmaps (Xvfb, WSLg, VNC servers),
//! so the server rejects every frame with `BadMatch` and the window stays
//! empty, with no error anywhere. Mesa 24.0.2 and 24.1 pass the window's
//! depth instead. GL's software driver (llvmpipe through EGL) draws there, so
//! hiding the old lavapipe from the Vulkan loader before GPUI starts lets GPUI
//! fall back to it. With a GPU the hidden driver changes nothing: GPUI ranks
//! software adapters last.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

/// The Vulkan loader (1.3.234 and later) skips the drivers whose manifest
/// file name matches one of these comma-separated globs.
pub const LOADER_DRIVERS_DISABLE_ENV: &str = "VK_LOADER_DRIVERS_DISABLE";
/// Any loader: only these `:`-separated manifests are loaded. The second name
/// is the older spelling every loader reads.
pub const DRIVER_FILES_ENVS: [&str; 2] = ["VK_DRIVER_FILES", "VK_ICD_FILENAMES"];
/// Manifests the loader reads besides the ones in its search directories.
pub const ADD_DRIVER_FILES_ENV: &str = "VK_ADD_DRIVER_FILES";
/// The loader loads only the drivers whose manifest name matches.
pub const LOADER_DRIVERS_SELECT_ENV: &str = "VK_LOADER_DRIVERS_SELECT";

/// The first Vulkan header Mesa shipped in a release that presents to a
/// 32-bit window with its own depth: 24.1.0 bundles header 278. 24.0.2 to
/// 24.0.9 are fixed too, but share 24.0.0's header (274) with the broken
/// 24.0.0 and 24.0.1, so they count as broken: GL draws there all the same.
const FIXED_LAVAPIPE_HEADER: u32 = 278;

/// A Vulkan driver manifest (`*.json` in an `icd.d` directory) the caller
/// read: its path and its bytes.
pub struct Manifest {
    pub path: PathBuf,
    pub contents: Vec<u8>,
}

/// The loader's environment that decides which drivers it loads.
#[derive(Default)]
pub struct LoaderEnv<'a> {
    /// `VK_DRIVER_FILES` and `VK_ICD_FILENAMES`.
    pub driver_files: [Option<&'a OsStr>; 2],
    /// `VK_LOADER_DRIVERS_SELECT`.
    pub drivers_select: Option<&'a OsStr>,
    /// `VK_LOADER_DRIVERS_DISABLE`.
    pub drivers_disable: Option<&'a OsStr>,
}

/// What to set before GPUI starts so the window draws with another driver.
#[derive(Debug, PartialEq, Eq)]
pub struct Steering {
    /// The manifests hidden, for the log line.
    pub hidden: Vec<PathBuf>,
    /// The new [`LOADER_DRIVERS_DISABLE_ENV`]: what the user had there and
    /// the hidden manifests' file names. The loader matches its globs against
    /// file names only, so `None` when a kept manifest has a hidden one's
    /// name (a newer Mesa in `~/.local/share`): the list would hide it too.
    pub drivers_disable: Option<OsString>,
    /// Both [`DRIVER_FILES_ENVS`]: every other manifest, for loaders older
    /// than 1.3.234, which ignore the disable list, and for the name clash
    /// above. Empty when no other manifest is left: an empty list loads no
    /// driver. Only without a GPU (the case where lavapipe would draw): with
    /// one, its manifest may be outside the directories the caller searched,
    /// and would be hidden too.
    pub driver_files: Option<OsString>,
}

/// The directories a distribution's Vulkan loader searches for driver
/// manifests on Linux, in its order (one built with another prefix also
/// looks in that prefix's `etc`): `$XDG_CONFIG_HOME` (`~/.config`), `$XDG_CONFIG_DIRS`
/// (`/etc/xdg`), `/etc`, `$XDG_DATA_HOME` (`~/.local/share`) and
/// `$XDG_DATA_DIRS` (`/usr/local/share:/usr/share`), each with
/// `vulkan/icd.d`. Unset or empty variables take their defaults; the home
/// ones are skipped without a home.
pub fn manifest_dirs(
    home: Option<&OsStr>,
    xdg_config_home: Option<&OsStr>,
    xdg_config_dirs: Option<&OsStr>,
    xdg_data_home: Option<&OsStr>,
    xdg_data_dirs: Option<&OsStr>,
) -> Vec<PathBuf> {
    fn set(value: Option<&OsStr>) -> Option<&OsStr> {
        value.filter(|value| !value.is_empty())
    }
    let home_dir = |value: Option<&OsStr>, default: &str| {
        set(value)
            .map(PathBuf::from)
            .or_else(|| set(home).map(|home| Path::new(home).join(default)))
    };
    let list = |value: Option<&OsStr>, default: &str| -> Vec<PathBuf> {
        std::env::split_paths(set(value).unwrap_or(OsStr::new(default)))
            .filter(|dir| !dir.as_os_str().is_empty())
            .collect()
    };
    home_dir(xdg_config_home, ".config")
        .into_iter()
        .chain(list(xdg_config_dirs, "/etc/xdg"))
        .chain([PathBuf::from("/etc")])
        .chain(home_dir(xdg_data_home, ".local/share"))
        .chain(list(xdg_data_dirs, "/usr/local/share:/usr/share"))
        .map(|dir| dir.join("vulkan").join("icd.d"))
        .collect()
}

/// Whether a manifest names Mesa's lavapipe from a release that leaves a
/// 32-bit X11 window empty. Its `api_version` ends in the Vulkan header Mesa
/// bundled (`"1.1.230"` in Mesa 22.3.6), which only grows between releases.
fn leaves_x11_window_empty(contents: &[u8]) -> bool {
    let Ok(manifest) = serde_json::from_slice::<serde_json::Value>(contents) else {
        return false;
    };
    let icd = &manifest["ICD"];
    let lavapipe = icd["library_path"].as_str().is_some_and(|library| {
        Path::new(library)
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with("libvulkan_lvp."))
    });
    let header = icd["api_version"].as_str().and_then(|version| {
        let mut parts = version.split('.').map(str::parse::<u32>);
        match (parts.next(), parts.next(), parts.next()) {
            (Some(Ok(1)), Some(Ok(_)), Some(Ok(patch))) => Some(patch),
            _ => None,
        }
    });
    lavapipe && header.is_some_and(|header| header < FIXED_LAVAPIPE_HEADER)
}

/// What to change so a window on X11 draws (see the module docs), or `None`
/// when no manifest is an old lavapipe, or when the user already chose the
/// drivers (`VK_DRIVER_FILES`, `VK_ICD_FILENAMES`, `VK_LOADER_DRIVERS_SELECT`;
/// a driver file variable set to nothing chooses no driver).
/// `manifests` are those of [`manifest_dirs`] and `VK_ADD_DRIVER_FILES`;
/// `gpu`: the machine has a GPU device node (`/dev/dri/renderD*`, NVIDIA's).
pub fn x11_steering(manifests: &[Manifest], env: &LoaderEnv, gpu: bool) -> Option<Steering> {
    if env.driver_files.into_iter().any(|value| value.is_some())
        || env.drivers_select.is_some_and(|value| !value.is_empty())
    {
        return None;
    }
    let (hidden, kept): (Vec<&Manifest>, Vec<&Manifest>) = manifests
        .iter()
        .partition(|manifest| leaves_x11_window_empty(&manifest.contents));
    if hidden.is_empty() {
        return None;
    }
    let mut globs: Vec<&OsStr> = env
        .drivers_disable
        .map(|value| value.as_bytes().split(|&byte| byte == b','))
        .into_iter()
        .flatten()
        .filter(|glob| !glob.is_empty())
        .map(OsStr::from_bytes)
        .collect();
    let hidden_names: Vec<&OsStr> = hidden
        .iter()
        .filter_map(|manifest| manifest.path.file_name())
        .collect();
    let name_clash = kept
        .iter()
        .filter_map(|manifest| manifest.path.file_name())
        .any(|name| hidden_names.contains(&name));
    for name in hidden_names {
        if !globs.contains(&name) {
            globs.push(name);
        }
    }
    let drivers_disable = (!name_clash).then(|| globs.join(OsStr::new(",")));
    let driver_files = (!gpu)
        .then(|| std::env::join_paths(kept.iter().map(|manifest| &manifest.path)).ok())
        .flatten();
    // A name clash with a GPU: nothing hides only the old one, and GPUI picks
    // the GPU before it.
    if drivers_disable.is_none() && driver_files.is_none() {
        return None;
    }
    Some(Steering {
        hidden: hidden
            .iter()
            .map(|manifest| manifest.path.clone())
            .collect(),
        drivers_disable,
        driver_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(path: &str, library: &str, api: &str) -> Manifest {
        Manifest {
            path: PathBuf::from(path),
            contents: format!(
                r#"{{"file_format_version":"1.0.0","ICD":{{"library_path":"{library}","api_version":"{api}"}}}}"#
            )
            .into_bytes(),
        }
    }

    /// Debian 12's drivers (Mesa 22.3.6).
    fn bookworm() -> Vec<Manifest> {
        vec![
            manifest(
                "/usr/share/vulkan/icd.d/intel_icd.x86_64.json",
                "/usr/lib/x86_64-linux-gnu/libvulkan_intel.so",
                "1.3.230",
            ),
            manifest(
                "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
                "/usr/lib/x86_64-linux-gnu/libvulkan_lvp.so",
                "1.1.230",
            ),
            manifest(
                "/usr/share/vulkan/icd.d/radeon_icd.x86_64.json",
                "/usr/lib/x86_64-linux-gnu/libvulkan_radeon.so",
                "1.3.230",
            ),
        ]
    }

    #[test]
    fn an_old_lavapipe_is_hidden_and_without_a_gpu_only_the_other_drivers_are_listed() {
        let steering = x11_steering(&bookworm(), &LoaderEnv::default(), false).unwrap();
        assert_eq!(
            steering.hidden,
            [PathBuf::from("/usr/share/vulkan/icd.d/lvp_icd.x86_64.json")]
        );
        assert_eq!(steering.drivers_disable.unwrap(), "lvp_icd.x86_64.json");
        assert_eq!(
            steering.driver_files.unwrap(),
            "/usr/share/vulkan/icd.d/intel_icd.x86_64.json:\
             /usr/share/vulkan/icd.d/radeon_icd.x86_64.json"
        );
    }

    #[test]
    fn with_a_gpu_only_the_disable_list_changes() {
        // A GPU's manifest may live where the scan didn't look: listing
        // drivers could hide it.
        let steering = x11_steering(&bookworm(), &LoaderEnv::default(), true).unwrap();
        assert_eq!(steering.drivers_disable.unwrap(), "lvp_icd.x86_64.json");
        assert_eq!(steering.driver_files, None);
    }

    #[test]
    fn lavapipe_alone_without_a_gpu_gets_an_empty_driver_list_which_loads_nothing() {
        // Ubuntu 22.04's loader (1.3.204) ignores the disable list.
        let only = vec![manifest(
            "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
            "libvulkan_lvp.so",
            "1.1.255",
        )];
        let steering = x11_steering(&only, &LoaderEnv::default(), false).unwrap();
        assert_eq!(steering.drivers_disable.unwrap(), "lvp_icd.x86_64.json");
        assert_eq!(steering.driver_files.unwrap(), "");
    }

    #[test]
    fn a_kept_driver_named_like_the_hidden_one_is_kept_by_listing_drivers() {
        // A newer Mesa in the home with the system's file name: the loader's
        // disable globs match names only, so they would hide both.
        let mut manifests = bookworm();
        manifests.push(manifest(
            "/home/u/.local/share/vulkan/icd.d/lvp_icd.x86_64.json",
            "/home/u/mesa/lib/libvulkan_lvp.so",
            "1.4.305",
        ));
        let steering = x11_steering(&manifests, &LoaderEnv::default(), false).unwrap();
        assert_eq!(steering.drivers_disable, None);
        assert_eq!(
            steering.driver_files.unwrap(),
            "/usr/share/vulkan/icd.d/intel_icd.x86_64.json:\
             /usr/share/vulkan/icd.d/radeon_icd.x86_64.json:\
             /home/u/.local/share/vulkan/icd.d/lvp_icd.x86_64.json"
        );
        // With a GPU a list could hide its driver, and it draws first anyway.
        assert_eq!(x11_steering(&manifests, &LoaderEnv::default(), true), None);
    }

    #[test]
    fn lavapipe_from_mesa_24_1_on_and_other_drivers_are_left_alone() {
        // 24.1.0 bundles header 278; 25.0 lists 1.4.
        for api in ["1.3.278", "1.4.305"] {
            let fixed = vec![manifest(
                "/usr/share/vulkan/icd.d/lvp_icd.x86_64.json",
                "/usr/lib/libvulkan_lvp.so",
                api,
            )];
            assert_eq!(x11_steering(&fixed, &LoaderEnv::default(), false), None);
        }
        // Mesa 24.0.x (header 274) can't be told apart from 24.0.0: hidden.
        let ambiguous = vec![manifest("/a/lvp_icd.json", "libvulkan_lvp.so", "1.3.274")];
        assert!(x11_steering(&ambiguous, &LoaderEnv::default(), false).is_some());
        // Same header, another driver; and what isn't a manifest.
        let others = vec![
            manifest(
                "/a/intel_hasvk_icd.json",
                "libvulkan_intel_hasvk.so",
                "1.3.230",
            ),
            manifest("/a/lvp_like.json", "libvulkan_lvpx.so", "1.1.230"),
            Manifest {
                path: PathBuf::from("/a/broken.json"),
                contents: b"{\"ICD\": ".to_vec(),
            },
        ];
        assert_eq!(x11_steering(&others, &LoaderEnv::default(), false), None);
    }

    #[test]
    fn drivers_the_user_chose_are_respected() {
        for env in [
            LoaderEnv {
                driver_files: [Some(OsStr::new("/x/lvp.json")), None],
                ..LoaderEnv::default()
            },
            LoaderEnv {
                driver_files: [None, Some(OsStr::new("/x/lvp.json"))],
                ..LoaderEnv::default()
            },
            LoaderEnv {
                drivers_select: Some(OsStr::new("*lvp*")),
                ..LoaderEnv::default()
            },
            // Set to nothing, a driver file variable loads no driver.
            LoaderEnv {
                driver_files: [Some(OsStr::new("")), None],
                ..LoaderEnv::default()
            },
            LoaderEnv {
                driver_files: [None, Some(OsStr::new(""))],
                ..LoaderEnv::default()
            },
        ] {
            assert_eq!(x11_steering(&bookworm(), &env, false), None);
        }
        // An empty select list chooses nothing; a disable list grows without
        // repeats.
        let env = LoaderEnv {
            drivers_select: Some(OsStr::new("")),
            drivers_disable: Some(OsStr::new("*nouveau*,lvp_icd.x86_64.json")),
            ..LoaderEnv::default()
        };
        let steering = x11_steering(&bookworm(), &env, true).unwrap();
        assert_eq!(
            steering.drivers_disable.unwrap(),
            "*nouveau*,lvp_icd.x86_64.json"
        );
    }

    #[test]
    fn manifest_dirs_follow_the_loader_with_its_defaults() {
        let os = |value: &'static str| Some(OsStr::new(value));
        let dirs = |dirs: Vec<PathBuf>| -> Vec<String> {
            dirs.iter().map(|dir| dir.display().to_string()).collect()
        };
        assert_eq!(
            dirs(manifest_dirs(os("/home/u"), None, os(""), None, None)),
            [
                "/home/u/.config/vulkan/icd.d",
                "/etc/xdg/vulkan/icd.d",
                "/etc/vulkan/icd.d",
                "/home/u/.local/share/vulkan/icd.d",
                "/usr/local/share/vulkan/icd.d",
                "/usr/share/vulkan/icd.d",
            ]
        );
        assert_eq!(
            dirs(manifest_dirs(
                None,
                os("/c"),
                os("/x1:/x2"),
                None,
                os("/run/opengl-driver/share:/d")
            )),
            [
                "/c/vulkan/icd.d",
                "/x1/vulkan/icd.d",
                "/x2/vulkan/icd.d",
                "/etc/vulkan/icd.d",
                "/run/opengl-driver/share/vulkan/icd.d",
                "/d/vulkan/icd.d",
            ]
        );
    }
}
