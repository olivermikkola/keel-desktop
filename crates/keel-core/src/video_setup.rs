//! Short Videos with one button: FFmpeg 9.1, pinned.
//!
//! Keel downloads it from the people who build it and runs it as a separate
//! program. Both builds are GPL 3 without FFmpeg's "nonfree" parts, which
//! nobody may pass on. There is no such build for Linux here yet; there the
//! system's own FFmpeg is used.

use crate::tool_setup::{exe, Tool, ToolCatalog};
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

pub fn videos() -> Tool {
    Tool {
        id: "videos",
        title: "Short Videos",
        catalog: catalog(),
        unpacked_bytes: 400 * 1024 * 1024,
        check: check_program,
    }
}

fn catalog() -> ToolCatalog {
    serde_json::from_str(include_str!("video-catalog.json")).expect("bundled video catalog")
}

/// The Windows package keeps the program in a folder of its own.
fn program(home: &Path) -> PathBuf {
    let folder = if cfg!(windows) {
        home.join("ffmpeg-9.1-essentials_build").join("bin")
    } else {
        home.to_path_buf()
    };
    exe(folder.join("ffmpeg"))
}

fn check_program(home: &Path) -> Result<()> {
    let program = program(home);
    // ZIP files do not always say which file is a program.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let whole = std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755));
        anyhow::Context::context(whole, "The video download was incomplete. Try again.")?;
    }
    let mut command = crate::appimage::std_command(&program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let started = command
        .arg("-version")
        .stdin(std::process::Stdio::null())
        .output();
    if !started.is_ok_and(|output| output.status.success()) {
        bail!(
            "The video program does not start on this computer. It needs {}.",
            if cfg!(windows) {
                "an up-to-date Windows 10 or 11"
            } else {
                "macOS 12 or newer"
            }
        );
    }
    Ok(())
}

/// The FFmpeg to use: the system's own, or the one Keel downloaded.
pub fn ffmpeg(data: &Path) -> Option<String> {
    crate::video::detect_ffmpeg_binary().or_else(|| {
        let home = videos().installed(data)?;
        Some(program(&home).to_string_lossy().into_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_download_is_pinned() {
        crate::tool_setup::assert_pinned(&catalog());
    }

    #[test]
    fn a_program_that_does_not_start_is_refused() {
        let home = std::env::temp_dir().join(format!("keel_videos_{}", uuid::Uuid::new_v4()));
        let file = program(&home);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        assert!(check_program(&home).is_err(), "missing");
        std::fs::write(&file, "not a program").unwrap();
        assert!(check_program(&home).is_err(), "damaged");
        std::fs::remove_dir_all(home).unwrap();
    }
}
