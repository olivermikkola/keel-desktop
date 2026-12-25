//! Puts back the environment an AppImage launcher rewrote.
//!
//! AppImage's `AppRun` exports its own library search paths (`LD_LIBRARY_PATH`,
//! `LD_PRELOAD`), module directories (`GIO_MODULE_DIR`, `GTK_PATH`, …) and
//! `PYTHONHOME`/`PYTHONPATH` so the *bundled* app resolves its *bundled*
//! libraries. Those variables are then inherited by every child process Keel
//! spawns — ffmpeg, ffprobe, git, gh, piper, llama-server, MCP servers — and a
//! host binary that loads one of the AppImage's private copies of a system
//! library fails hard. The failure users actually hit:
//!
//! ```text
//! /usr/bin/ffmpeg: /tmp/.mount_Keel-XYZ/usr/lib/libgnutls.so.30:
//! version `GNUTLS_3_7_7' not found (required by /lib64/libsamba-hostconfig.so.0)
//! ```
//!
//! One child needs the bundled libraries: WebKit starts its web process from
//! the AppImage, and without `LD_LIBRARY_PATH` that process loads the host's
//! WebKit, a different version, and the window stays blank. So the process
//! keeps `LD_LIBRARY_PATH`, and every program Keel starts goes through
//! [`std_command`] or [`tokio_command`], which give it the user's own value.
//! `clippy.toml` refuses a plain `Command::new`. The GTK/GIO module variables
//! are left alone because the running webview still needs the bundled ones.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The user's own `LD_LIBRARY_PATH`, once [`sanitize_process_env`] found that
/// an AppImage launcher changed it. Unset means there is nothing to undo.
static USER_LIBRARY_PATH: OnceLock<Option<OsString>> = OnceLock::new();

/// Point to the AppImage's own GStreamer, which the webview needs to record and
/// play sound. A program from the system must not load those plugins.
const SOUND_VARIABLES: [&str; 5] = [
    "GST_REGISTRY_REUSE_PLUGIN_SCANNER",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
    "GST_PLUGIN_PATH_1_0",
    "GST_PLUGIN_SCANNER_1_0",
    "GST_PTP_HELPER_1_0",
];

/// `LD_LIBRARY_PATH` as the user had it, without the AppImage's entries.
pub fn user_library_path() -> Option<OsString> {
    match USER_LIBRARY_PATH.get() {
        Some(own) => own.clone(),
        None => std::env::var_os("LD_LIBRARY_PATH"),
    }
}

/// Starts a program that is not part of the AppImage, with the user's own
/// library path. Use this instead of `Command::new`.
///
/// On Windows the program gets no console window. Keel has none to share, so
/// Windows would open a black one for every program, and closing the engine's
/// window stops the AI.
#[allow(clippy::disallowed_methods)]
pub fn std_command(program: impl AsRef<OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    match USER_LIBRARY_PATH.get() {
        Some(Some(own)) => command.env("LD_LIBRARY_PATH", own),
        Some(None) => command.env_remove("LD_LIBRARY_PATH"),
        None => &mut command,
    };
    if USER_LIBRARY_PATH.get().is_some() {
        for key in SOUND_VARIABLES {
            command.env_remove(key);
        }
    }
    command
}

/// A line for the Windows command prompt, which reads it as it is written. The
/// usual `args` would put a backslash before each quote, and `cmd` does not
/// read those.
///
/// The first `cmd` switches to UTF-8 and starts a second one: `cmd` keeps the
/// character set it started with, and names with ä and ö came back broken. The
/// line travels in a variable that is filled in after the first `cmd` has read
/// its own line (`/V:ON`), so quotes and `&` reach the second one untouched.
#[cfg(windows)]
pub fn cmd_line(line: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut command = std_command("cmd");
    command
        .env("KEEL_COMMAND_LINE", line)
        .raw_arg(r#"/V:ON /S /C "chcp 65001>nul&cmd /V:OFF /S /C "!KEEL_COMMAND_LINE!"""#);
    command
}

/// [`std_command`] for async code.
pub fn tokio_command(program: impl AsRef<OsStr>) -> tokio::process::Command {
    std_command(program).into()
}

/// `true` when this process was started from an AppImage.
pub fn is_appimage() -> bool {
    std::env::var_os("APPIMAGE").is_some() || std::env::var_os("APPDIR").is_some()
}

/// Restores the user's environment for child processes, except for
/// `LD_LIBRARY_PATH`, which [`std_command`] handles per program. No-op when
/// Keel was not launched from an AppImage, so it is always safe at startup.
pub fn sanitize_process_env() {
    if !is_appimage() {
        return;
    }
    let Some(appdir) = std::env::var_os("APPDIR").map(PathBuf::from) else {
        // Nothing to tell the AppImage's entries apart by: drop the variables
        // that make host programs load bundled code.
        for key in ["LD_PRELOAD", "PYTHONHOME", "PYTHONPATH"] {
            std::env::remove_var(key);
        }
        let _ = USER_LIBRARY_PATH.set(None);
        return;
    };
    // AppRun prepends its own entries; whatever the user had (a ROCm/CUDA
    // LD_LIBRARY_PATH, their PYTHONPATH) stays for the programs Keel runs.
    let own_libraries = std::env::var_os("LD_LIBRARY_PATH")
        .and_then(|existing| strip_appdir_entries(&existing, &appdir));
    let _ = USER_LIBRARY_PATH.set(own_libraries);
    for key in ["PYTHONPATH", "PATH", "XDG_DATA_DIRS", "XDG_CONFIG_DIRS"] {
        let Some(existing) = std::env::var_os(key) else {
            continue;
        };
        match strip_appdir_entries(&existing, &appdir) {
            Some(cleaned) => std::env::set_var(key, cleaned),
            None => std::env::remove_var(key),
        }
    }
    if let Some(preload) = std::env::var_os("LD_PRELOAD") {
        match strip_preload_entries(&preload, &appdir) {
            Some(kept) => std::env::set_var("LD_PRELOAD", kept),
            None => std::env::remove_var("LD_PRELOAD"),
        }
    }
    if std::env::var_os("PYTHONHOME")
        .is_some_and(|home| is_appimage_path(Path::new(&home), &appdir))
    {
        std::env::remove_var("PYTHONHOME");
    }
}

fn is_appimage_path(entry: &Path, appdir: &Path) -> bool {
    entry.starts_with(appdir) || entry.components().any(is_mount_component)
}

/// `LD_PRELOAD` separates entries with spaces or colons.
fn strip_preload_entries(value: &OsStr, appdir: &Path) -> Option<OsString> {
    let text = value.to_string_lossy();
    let kept: Vec<&str> = text
        .split([' ', ':'])
        .filter(|entry| !entry.is_empty() && !is_appimage_path(Path::new(entry), appdir))
        .collect();
    (!kept.is_empty()).then(|| OsString::from(kept.join(" ")))
}

/// Drops the entries a mounted AppImage contributed to a `:`-separated path
/// list, and only those: everything the user had keeps its order.
fn strip_appdir_entries(value: &OsStr, appdir: &Path) -> Option<OsString> {
    let kept: Vec<PathBuf> = std::env::split_paths(value)
        .filter(|entry| !entry.as_os_str().is_empty())
        .filter(|entry| !is_appimage_path(entry, appdir))
        .collect();
    if kept.is_empty() {
        None
    } else {
        std::env::join_paths(kept).ok()
    }
}

/// AppImage mounts look like `/tmp/.mount_<AppName><id>`; an older run of the
/// same app leaves those behind in inherited environment variables.
fn is_mount_component(component: std::path::Component<'_>) -> bool {
    component
        .as_os_str()
        .to_str()
        .is_some_and(|part| part.starts_with(".mount_"))
}

#[cfg(all(test, windows))]
mod windows_tests {
    /// Asks a program started by Keel which console window it has.
    fn console_window(mut command: std::process::Command) -> String {
        let ask = "$t = Add-Type -PassThru -Name W -Namespace K -MemberDefinition \
            '[DllImport(\"kernel32.dll\")] public static extern System.IntPtr GetConsoleWindow();'; \
            $t::GetConsoleWindow().ToInt64()";
        // -EncodedCommand is UTF-16 in base64: no quoting to get wrong.
        let utf16: Vec<u8> = ask.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, utf16);
        let out = command
            .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn programs_start_without_a_console_window() {
        assert_eq!(console_window(super::std_command("powershell")), "0");
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn strips_the_appimage_mount_and_keeps_the_users_paths() {
        let appdir = Path::new("/tmp/.mount_Keel-DJnijIk");
        let path = OsStr::new(
            "/tmp/.mount_Keel-DJnijIk/usr/bin:/home/oliver/.local/bin:/usr/bin:/usr/local/bin",
        );
        let cleaned = strip_appdir_entries(path, appdir).unwrap();
        assert_eq!(
            cleaned,
            OsString::from("/home/oliver/.local/bin:/usr/bin:/usr/local/bin")
        );
    }

    #[test]
    fn strips_mounts_left_by_an_earlier_appimage_run() {
        let appdir = Path::new("/tmp/.mount_Keel-DJnijIk");
        let path = OsStr::new("/tmp/.mount_Keel-DBjBiED/usr/bin:/usr/bin");
        assert_eq!(
            strip_appdir_entries(path, appdir),
            Some(OsString::from("/usr/bin"))
        );
    }

    #[test]
    fn the_users_own_library_and_preload_entries_survive() {
        // AppRun prepends its dirs to whatever LD_LIBRARY_PATH the user had.
        let appdir = Path::new("/tmp/.mount_Keel-DJnijIk");
        let ld = OsStr::new(
            "/tmp/.mount_Keel-DJnijIk/usr/lib/:/tmp/.mount_Keel-DJnijIk/usr/lib/x86_64-linux-gnu/:/opt/rocm/lib",
        );
        assert_eq!(
            strip_appdir_entries(ld, appdir),
            Some(OsString::from("/opt/rocm/lib"))
        );
        let preload = OsStr::new("/tmp/.mount_Keel-DJnijIk/usr/lib/libhook.so /usr/lib/libmine.so");
        assert_eq!(
            strip_preload_entries(preload, appdir),
            Some(OsString::from("/usr/lib/libmine.so"))
        );
        assert_eq!(
            strip_preload_entries(
                OsStr::new("/tmp/.mount_Keel-DJnijIk/usr/lib/libhook.so"),
                appdir
            ),
            None
        );
    }

    #[test]
    fn returns_none_when_only_mount_entries_remain() {
        let appdir = Path::new("/tmp/.mount_Keel-DJnijIk");
        let path = OsStr::new("/tmp/.mount_Keel-DJnijIk/usr/bin/:/tmp/.mount_Keel-DJnijIk/bin");
        assert_eq!(strip_appdir_entries(path, appdir), None);
    }

    /// Real-run proof against a live AppImage mount. Run it from inside the
    /// AppImage's environment:
    ///
    /// ```text
    /// APPDIR=<mount> LD_LIBRARY_PATH=<mount>/usr/lib cargo test -p keel-core \
    ///     appimage -- --ignored --test-threads=1
    /// ```
    #[test]
    #[ignore = "needs a live AppImage mount in APPDIR/LD_LIBRARY_PATH"]
    fn scrubbing_lets_a_host_binary_run_again() {
        let Some(ffmpeg) = crate::video::detect_ffmpeg_binary() else {
            return;
        };
        if !is_appimage() {
            return;
        }
        let before = std_command(&ffmpeg).arg("-version").output().unwrap();
        if before.status.success() {
            eprintln!("ffmpeg already runs; this mount does not reproduce the leak");
            return;
        }
        eprintln!(
            "before scrubbing: {}",
            String::from_utf8_lossy(&before.stderr).trim()
        );

        sanitize_process_env();

        let after = std_command(&ffmpeg).arg("-version").output().unwrap();
        assert!(
            after.status.success(),
            "ffmpeg still fails after scrubbing: {}",
            String::from_utf8_lossy(&after.stderr)
        );
    }
}
