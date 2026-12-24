//! Pictures with one button: stable-diffusion.cpp and FLUX.2 klein 4B, pinned.
//!
//! The program is MIT and all three model files are Apache 2.0. It picks the
//! graphics chip by itself, moves parts to ordinary memory when they do not
//! fit, and falls back to the processor. Nothing is uploaded.

use crate::images::{apply_style_prompts, ImageRequest};
use crate::tool_setup::{exe, Tool, ToolCatalog};
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};

const PAINTER: &str = "flux-2-klein-4b-Q4_0.gguf";
const READER: &str = "Qwen3-4B-Q4_K_M.gguf";
const DECODER: &str = "flux2-vae.safetensors";
/// The model was made for exactly this many steps.
const STEPS: u32 = 4;
/// Free memory a picture needs. Measured: 5.5 GB on the processor.
pub const NEEDED_MIB: u64 = 6 * 1024;

pub fn pictures() -> Tool {
    Tool {
        id: "pictures",
        title: "Pictures",
        catalog: catalog(),
        unpacked_bytes: 300 * 1024 * 1024,
        check: check_program,
    }
}

fn catalog() -> ToolCatalog {
    serde_json::from_str(include_str!("picture-catalog.json")).expect("bundled picture catalog")
}

fn program(home: &Path) -> PathBuf {
    exe(home.join("sd-cli"))
}

/// Starts the program once, before anybody downloads 5 GB for it.
fn check_program(home: &Path) -> Result<()> {
    let program = program(home);
    // ZIP files do not always say which file is a program.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let whole = std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755));
        anyhow::Context::context(whole, "The Pictures download was incomplete. Try again.")?;
    }
    let mut command = crate::appimage::std_command(&program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let started = command
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .output();
    if !started.is_ok_and(|output| output.status.success()) {
        bail!(
            "The picture program does not start on this computer. It needs {}.",
            match std::env::consts::OS {
                "macos" => "macOS 26 or newer",
                "windows" => "an up-to-date Windows 10 or 11",
                _ => "a newer Linux, such as Ubuntu 24.04 or Fedora 39",
            }
        );
    }
    Ok(())
}

/// The program and what to tell it. `None` when Pictures is not set up.
pub fn command(data: &Path, request: &ImageRequest, out: &Path) -> Option<(PathBuf, Vec<String>)> {
    let tool = pictures();
    let program = program(&tool.installed(data)?);
    let models = tool.models(data);
    let file = |name: &str| models.join(name).to_string_lossy().into_owned();
    // This model takes no list of things to leave out.
    let (prompt, _) = apply_style_prompts(&request.prompt, "", request.style);
    let args = [
        ("--diffusion-model", file(PAINTER)),
        ("--llm", file(READER)),
        ("--vae", file(DECODER)),
        ("--cfg-scale", "1".into()),
        ("--steps", STEPS.to_string()),
        ("-W", request.width.to_string()),
        ("-H", request.height.to_string()),
        // Without this the program draws the same picture every time.
        ("--seed", "-1".into()),
        ("-p", prompt),
        ("-o", out.to_string_lossy().into_owned()),
    ];
    Some((
        program,
        args.into_iter()
            .flat_map(|(name, value)| [name.to_string(), value])
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_download_is_pinned() {
        let catalog = catalog();
        crate::tool_setup::assert_pinned(&catalog);
        for name in [PAINTER, READER, DECODER] {
            assert!(catalog.models.iter().any(|m| m.name == name), "{name}");
        }
    }

    #[test]
    fn a_program_that_does_not_start_is_refused() {
        let home = std::env::temp_dir().join(format!("keel_pictures_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        assert!(check_program(&home).is_err(), "missing");
        std::fs::write(program(&home), "not a program").unwrap();
        assert!(check_program(&home).is_err(), "damaged");
        std::fs::remove_dir_all(home).unwrap();
    }
}
