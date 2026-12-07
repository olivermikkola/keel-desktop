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
//! The dynamic linker has already loaded the app by the time `main` runs, so
//! rewriting the process environment only affects children: exactly the ones
//! that must see the host's paths. The GTK/GIO module variables are left alone
//! because the running webview still needs the bundled ones.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// `true` when this process was started from an AppImage.
pub fn is_appimage() -> bool {
    std::env::var_os("APPIMAGE").is_some() || std::env::var_os("APPDIR").is_some()
}

/// Restores the user's environment for child processes. No-op when Keel was not
/// launched from an AppImage, so it is always safe to call at startup.
pub fn sanitize_process_env() {
    if !is_appimage() {
        return;
    }
    let appdir = std::env::var_os("APPDIR").map(PathBuf::from);
    for key in ["LD_LIBRARY_PATH", "LD_PRELOAD", "PYTHONHOME", "PYTHONPATH"] {
        std::env::remove_var(key);
    }
    let Some(appdir) = appdir else {
        return;
    };
    for key in ["PATH", "XDG_DATA_DIRS", "XDG_CONFIG_DIRS"] {
        let Some(existing) = std::env::var_os(key) else {
            continue;
        };
        match strip_appdir_entries(&existing, &appdir) {
            Some(cleaned) => std::env::set_var(key, cleaned),
            None => std::env::remove_var(key),
        }
    }
}

/// Drops the entries a mounted AppImage contributed to a `:`-separated path
/// list, and only those: everything the user had keeps its order.
fn strip_appdir_entries(value: &OsStr, appdir: &Path) -> Option<OsString> {
    let kept: Vec<PathBuf> = std::env::split_paths(value)
        .filter(|entry| !entry.as_os_str().is_empty())
        .filter(|entry| !entry.starts_with(appdir))
        .filter(|entry| !entry.components().any(is_mount_component))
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
        let before = std::process::Command::new(&ffmpeg)
            .arg("-version")
            .output()
            .unwrap();
        if before.status.success() {
            eprintln!("ffmpeg already runs; this mount does not reproduce the leak");
            return;
        }
        eprintln!(
            "before scrubbing: {}",
            String::from_utf8_lossy(&before.stderr).trim()
        );

        sanitize_process_env();

        let after = std::process::Command::new(&ffmpeg)
            .arg("-version")
            .output()
            .unwrap();
        assert!(
            after.status.success(),
            "ffmpeg still fails after scrubbing: {}",
            String::from_utf8_lossy(&after.stderr)
        );
    }
}
