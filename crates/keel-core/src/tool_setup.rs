//! Downloads one pinned program and its models with one button.
//!
//! Voice and Pictures both work this way: every file has a fixed address and
//! checksum, and what is already there is not downloaded again.

use crate::models::DownloadProgress;
use crate::setup::{require_download_space, unpack_runtime, RuntimeAsset};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tokio::sync::watch;

#[derive(Debug, Clone, Deserialize)]
pub struct ToolCatalog {
    pub programs: BTreeMap<String, RuntimeAsset>,
    pub models: Vec<RuntimeAsset>,
}

/// One of Keel's own tools.
#[derive(Debug, Clone)]
pub struct Tool {
    /// Its folder in Keel's data, and what its progress events are called.
    pub id: &'static str,
    /// For messages: "Voice is not available…".
    pub title: &'static str,
    pub catalog: ToolCatalog,
    /// Room for the unpacked program.
    pub unpacked_bytes: u64,
    /// Whether the unpacked program is whole and starts on this computer.
    pub check: fn(&Path) -> Result<()>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolStatus {
    /// False when there are no programs for this kind of computer.
    pub available: bool,
    pub installed: bool,
    /// The whole download, for the button.
    pub bytes: u64,
}

impl Tool {
    fn root(&self, data: &Path) -> PathBuf {
        data.join(self.id)
    }

    pub fn models(&self, data: &Path) -> PathBuf {
        self.root(data).join("models")
    }

    pub(crate) fn program(&self) -> Option<&RuntimeAsset> {
        let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        self.catalog.programs.get(&platform)
    }

    /// The program lives in a folder named after its checksum, so a new version
    /// of Keel never runs the old one.
    pub(crate) fn home(&self, data: &Path, asset: &RuntimeAsset) -> PathBuf {
        self.root(data)
            .join(format!("programs-{}", &asset.sha256[..12]))
    }

    /// Where the program is, when everything has been downloaded.
    pub fn installed(&self, data: &Path) -> Option<PathBuf> {
        let home = self.home(data, self.program()?);
        let models = self.models(data);
        // Downloads get their final name only after the checksum matched.
        let complete = self
            .catalog
            .models
            .iter()
            .all(|m| models.join(&m.name).is_file());
        (complete && home.is_dir()).then_some(home)
    }

    pub fn status(&self, data: &Path) -> ToolStatus {
        let program = self.program();
        ToolStatus {
            available: program.is_some(),
            installed: self.installed(data).is_some(),
            bytes: program.map_or(0, |p| p.bytes)
                + self.catalog.models.iter().map(|m| m.bytes).sum::<u64>(),
        }
    }

    /// Downloads what is missing. A cancelled or lost download continues next time.
    pub async fn install<F>(
        &self,
        data: &Path,
        mut cancel: watch::Receiver<bool>,
        mut progress: F,
    ) -> Result<()>
    where
        F: FnMut(DownloadProgress),
    {
        let program = self.program().with_context(|| {
            format!(
                "{} is not available for this kind of computer yet.",
                self.title
            )
        })?;
        let total = self.status(data).bytes;
        let models = self.models(data);
        std::fs::create_dir_all(&models)?;
        let home = self.home(data, program);
        let archive = self.root(data).join(&program.name);

        // The program comes first: when it cannot start here, nobody waits for
        // the big files.
        let mut jobs = Vec::new();
        if !home.is_dir() {
            jobs.push((program, archive.clone()));
        }
        for model in &self.catalog.models {
            let file = models.join(&model.name);
            if !file.is_file() {
                jobs.push((model, file));
            }
        }
        let missing: u64 = jobs.iter().map(|(asset, _)| asset.bytes).sum();
        require_download_space(&archive, missing, self.unpacked_bytes)?;
        let mut before = total - missing;
        for (asset, file) in jobs {
            crate::models::download_with_pause(
                &asset.url,
                &file,
                Some(&asset.sha256),
                self.id,
                Some(&mut cancel),
                |step| {
                    progress(DownloadProgress {
                        model_id: self.id.into(),
                        downloaded_bytes: before + step.downloaded_bytes,
                        total_bytes: Some(total),
                        done: false,
                        error: step.error,
                    })
                },
            )
            .await?;
            before += asset.bytes;
            if file == archive {
                self.unpack(&archive, &home)?;
            }
        }
        if self.installed(data).is_none() {
            bail!("The {} download was incomplete. Try again.", self.title);
        }
        Ok(())
    }

    fn unpack(&self, archive: &Path, home: &Path) -> Result<()> {
        let temporary = home.with_extension("unpacking");
        let _ = std::fs::remove_dir_all(&temporary);
        std::fs::create_dir_all(&temporary)?;
        if let Err(error) =
            unpack_runtime(archive, &temporary).and_then(|()| (self.check)(&temporary))
        {
            let _ = std::fs::remove_dir_all(&temporary);
            return Err(error);
        }
        std::fs::rename(&temporary, home)?;
        let _ = std::fs::remove_file(archive);
        prune_old_program_dirs(home);
        Ok(())
    }

    /// Deletes the programs and models Keel downloaded for this tool.
    pub fn remove(&self, data: &Path) -> Result<()> {
        match std::fs::remove_dir_all(self.root(data)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }
}

/// `path` with `.exe` where programs are called that.
pub fn exe(path: PathBuf) -> PathBuf {
    path.with_extension(std::env::consts::EXE_EXTENSION)
}

#[cfg(test)]
pub fn assert_pinned(catalog: &ToolCatalog) {
    for asset in catalog.programs.values().chain(&catalog.models) {
        assert!(asset.url.starts_with("https://"), "{}", asset.name);
        assert!(!asset.url.contains("/main/"), "{}", asset.name);
        assert_eq!(asset.sha256.len(), 64, "{}", asset.name);
        assert!(asset.bytes > 0, "{}", asset.name);
    }
}

fn prune_old_program_dirs(keep: &Path) {
    let (Some(parent), Some(keep_name)) = (keep.parent(), keep.file_name()) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = entry.file_name();
        if name == keep_name {
            continue;
        }
        if name.to_string_lossy().starts_with("programs-") {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok_check(_path: &Path) -> Result<()> {
        Ok(())
    }

    #[test]
    fn unpack_prunes_stale_program_dirs_and_keeps_models() {
        let dir = std::env::temp_dir().join(format!("keel-tool-prune-{}", uuid::Uuid::new_v4()));
        let old = dir.join("programs-000000000000");
        let models = dir.join("models");
        let home = dir.join("programs-111111111111");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(old.join("stale"), b"x").unwrap();
        std::fs::write(models.join("voice.bin"), b"keep").unwrap();

        let archive = dir.join("tool.zip");
        {
            let file = std::fs::File::create(&archive).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("runner", zip::write::SimpleFileOptions::default())
                .unwrap();
            std::io::Write::write_all(&mut zip, b"bin").unwrap();
            zip.finish().unwrap();
        }
        let tool = Tool {
            id: "test-tool",
            title: "Test tool",
            catalog: ToolCatalog {
                programs: BTreeMap::new(),
                models: Vec::new(),
            },
            unpacked_bytes: 1024,
            check: ok_check,
        };
        tool.unpack(&archive, &home).unwrap();
        assert!(!old.exists());
        assert!(home.join("runner").is_file());
        assert!(models.join("voice.bin").is_file());
        assert!(!archive.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
