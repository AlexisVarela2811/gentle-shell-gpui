//! Windows' RedirectionGuard, inherited from whatever started the app
//! ([`pi_rpc::redirection_guard`]): an installer (Inno Setup 6.7's Setup
//! passes it on to the app it starts at the end, and to the one an update's
//! Restart Manager starts again), or another program that has it (a terminal
//! its installer started, PowerToys' Command Palette). The app, the server it
//! starts and every agent and tool then can't follow a junction a standard
//! user made, such as pnpm's in the self-contained Gentle Shell install, whose
//! launcher then says there is no active Gentle Shell version.
//!
//! No process can turn it off, for itself or for the ones it starts. So an
//! app that has it starts again through the desktop shell, whose programs
//! don't, with the same arguments and folder, and exits. The copy it starts
//! gets [`RELAUNCHED_ARG`] first and never does that again: when it still has
//! the guard, a policy turns it on for every program and starting again
//! can't help. An isolated copy (`GENTLE_SHELL_GPUI_DATA_DIR`) stays as it
//! is: the shell's copy would get the shell's environment, not that one.

/// Marks the copy started again through the desktop shell. `cli` skips it.
pub const RELAUNCHED_ARG: &str = "--relaunched-unguarded";

/// Starts the app again without RedirectionGuard when this one has it.
/// `true`: the new copy is starting, this one exits now. Without the guard
/// (almost always) this is a single system call; elsewhere, nothing.
pub fn restart_unguarded() -> bool {
    #[cfg(windows)]
    {
        windows_shell::restart_unguarded()
    }
    #[cfg(not(windows))]
    false
}

#[cfg(windows)]
mod windows_shell {
    use super::RELAUNCHED_ARG;

    pub(super) fn restart_unguarded() -> bool {
        if !pi_rpc::redirection_guard() {
            return false;
        }
        let relaunched = std::env::args_os()
            .nth(1)
            .is_some_and(|arg| arg == RELAUNCHED_ARG);
        if relaunched {
            eprintln!(
                "gentle-shell-gpui: Windows' RedirectionGuard is on, also after starting again \
                 through the desktop shell (a policy turns it on): agents can't follow junctions \
                 a standard user made (error 448)"
            );
            return false;
        }
        if crate::shared::data_dir::overridden() {
            eprintln!(
                "gentle-shell-gpui: Windows' RedirectionGuard is on; an isolated copy isn't started \
                 again through the desktop shell, which would drop GENTLE_SHELL_GPUI_DATA_DIR"
            );
            return false;
        }
        // SAFETY: no arguments; it returns a window handle, or null.
        let shell = unsafe { windows::Win32::UI::WindowsAndMessaging::GetShellWindow() };
        if shell.is_invalid() {
            eprintln!(
                "gentle-shell-gpui: Windows' RedirectionGuard is on and there is no desktop shell \
                 to start again from: open Gentle Shell from the Start menu"
            );
            return false;
        }
        match relaunch() {
            Ok(()) => true,
            Err(error) => {
                eprintln!(
                    "gentle-shell-gpui: Windows' RedirectionGuard is on and starting again through \
                     the desktop shell failed ({error}): open Gentle Shell from the Start menu"
                );
                false
            }
        }
    }

    /// Starts this exe again through the desktop shell, with this copy's
    /// arguments (after [`RELAUNCHED_ARG`]) and folder. Returns once the
    /// shell has the request.
    fn relaunch() -> Result<(), String> {
        use std::os::windows::ffi::OsStrExt as _;
        use windows::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};

        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let file: Vec<u16> = exe.as_os_str().encode_wide().collect();
        let dir: Vec<u16> = std::env::current_dir()
            .map(|dir| dir.as_os_str().encode_wide().collect())
            .unwrap_or_default();
        // SAFETY: no arguments; it returns this process's command line,
        // NUL-terminated and valid for its life, copied right away.
        let command_line = unsafe { windows::Win32::System::Environment::GetCommandLineW() };
        let parameters = gentle_core::command_line::relaunch_parameters(
            // SAFETY: as above.
            unsafe { command_line.as_wide() },
            RELAUNCHED_ARG,
        );
        // The shell starts the new copy: let its window take the foreground
        // this one may have. At worst it opens behind.
        // SAFETY: no pointers.
        let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
        // On a thread of its own, so COM on the main thread is left as GPUI
        // expects to find it.
        std::thread::Builder::new()
            .name("relaunch".into())
            .spawn(move || shell_execute(&file, &parameters, &dir).map_err(|e| e.to_string()))
            .map_err(|error| error.to_string())?
            .join()
            .unwrap_or_else(|_| Err("the relaunch thread panicked".into()))
    }

    /// `ShellExecute` run by the desktop shell (Explorer) instead of this
    /// process, so the new process is Explorer's child and has none of this
    /// one's mitigations: the desktop's folder view hands out the shell's
    /// `IShellDispatch2`, whose `ShellExecute` runs in Explorer.
    fn shell_execute(file: &[u16], parameters: &[u16], dir: &[u16]) -> windows::core::Result<()> {
        use windows::Win32::System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
        };
        // SAFETY: initializes COM on this thread, which does nothing else;
        // undone below.
        let com =
            unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        // Every COM object is released inside, before COM is uninitialized.
        let result = run_in_shell(file, parameters, dir);
        if com.is_ok() {
            // SAFETY: pairs with the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
        result
    }

    /// The desktop window, its browser, its view, the view's background
    /// object (`IShellFolderViewDual`) and that one's `Application`
    /// (`IShellDispatch2`).
    fn run_in_shell(file: &[u16], parameters: &[u16], dir: &[u16]) -> windows::core::Result<()> {
        use windows::Win32::System::Com::{
            CLSCTX_ALL, CoCreateInstance, IDispatch, IServiceProvider,
        };
        use windows::Win32::System::Variant::VARIANT;
        use windows::Win32::UI::Shell::{
            IShellBrowser, IShellDispatch2, IShellFolderViewDual, IShellView, IShellWindows,
            SID_STopLevelBrowser, SVGIO_BACKGROUND, SWC_DESKTOP, SWFO_NEEDDISPATCH, ShellWindows,
        };
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::{BSTR, Interface as _};

        // SAFETY (every call below): COM calls on this thread, where the
        // caller initialized COM, on interfaces obtained here and checked
        // with `?` before use; the variants and strings outlive each call.
        let shell_windows: IShellWindows =
            unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL) }?;
        // The desktop (CSIDL_DESKTOP, 0) among the shell's windows.
        let location = VARIANT::from(0i32);
        let root = VARIANT::default();
        let mut hwnd = 0i32;
        let desktop: IDispatch = unsafe {
            shell_windows.FindWindowSW(
                &raw const location,
                &raw const root,
                SWC_DESKTOP,
                &raw mut hwnd,
                SWFO_NEEDDISPATCH,
            )
        }?;
        let provider: IServiceProvider = desktop.cast()?;
        let browser: IShellBrowser = unsafe { provider.QueryService(&SID_STopLevelBrowser) }?;
        let view: IShellView = unsafe { browser.QueryActiveShellView() }?;
        let background: IShellFolderViewDual =
            unsafe { view.GetItemObject::<IDispatch>(SVGIO_BACKGROUND) }?.cast()?;
        let shell: IShellDispatch2 = unsafe { background.Application() }?.cast()?;
        unsafe {
            shell.ShellExecute(
                &BSTR::from_wide(file),
                &VARIANT::from(BSTR::from_wide(parameters)),
                &VARIANT::from(BSTR::from_wide(dir)),
                // The default verb (open).
                &VARIANT::from(""),
                &VARIANT::from(SW_SHOWNORMAL.0),
            )
        }
    }
}
