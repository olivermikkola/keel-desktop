//! Curated, checksum-verified runtime installation. No shell installer is executed.
use crate::models::{partial_download_path, CatalogModel, DownloadProgress};
use crate::runtime::check_runner_starts;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::sync::watch;

const MAX_RUNTIME_UNPACK_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeAsset {
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
}
#[derive(Deserialize)]
struct RuntimeCatalog {
    version: String,
    assets: HashMap<String, RuntimeAsset>,
}
#[derive(Debug, Clone, Serialize)]
pub struct SetupPlan {
    pub memory_bytes: u64,
    pub platform: String,
    pub runtime_asset: Option<RuntimeAsset>,
    pub runtime_path: Option<String>,
    pub recommended_model: CatalogModel,
    /// A smaller, quicker download offered when the recommendation is the larger model.
    pub fast_model: Option<CatalogModel>,
    pub partial_runner: bool,
    pub partial_model_ids: Vec<String>,
    pub context_size: u32,
}

fn catalog() -> RuntimeCatalog {
    serde_json::from_str(include_str!("runtime-catalog.json")).expect("bundled runtime catalog")
}

pub fn system_ram_gb() -> u64 {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    system.total_memory() / (1024 * 1024 * 1024)
}

/// Computes the context window to request from `llama-server` for a model.
/// `configured == 0` picks an automatic RAM-aware window (8K on <16 GB, 16K on 16-47 GB, 32K on >=48 GB),
/// always clamped to the model's supported `model_max` and a safe 2048 minimum.
pub fn effective_context_size(model_max: u32, configured: u32, ram_gb: u64) -> u32 {
    let desired = if configured > 0 {
        configured.clamp(2048, 131_072)
    } else if ram_gb >= 48 {
        32_768
    } else if ram_gb >= 16 {
        16_384
    } else {
        8_192
    };
    desired.min(model_max.max(2048))
}

pub fn plan(data: &Path, explicit: Option<&str>) -> SetupPlan {
    let mut system = sysinfo::System::new();
    system.refresh_memory();
    let memory = system.total_memory();
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let catalog = catalog();
    let runtime_asset = catalog.assets.get(&platform).cloned();
    let explicit_user = explicit_user_engine(data, explicit);
    // Guided setup owns its runner on supported systems. An existing server is
    // an explicit choice and an arbitrary PATH binary cannot block setup.
    let runtime_path = installed_runtime(data).or_else(|| {
        if runtime_asset.is_none() {
            explicit_user.clone()
        } else {
            None
        }
    });
    let machine = crate::hardware::detect_machine();
    let graphics_devices = installed_graphics_runtime(data)
        .map(|bin| crate::hardware::probe_devices(&bin))
        .filter(|devices| !devices.is_empty())
        .or_else(|| {
            explicit_user
                .filter(|path| crate::hardware::graphics_library_present(path))
                .map(|path| crate::hardware::probe_devices(&path))
        })
        .unwrap_or_default();
    let recommended = crate::hardware::recommended_model_id(&machine, &graphics_devices);
    let find = |id: &str| {
        crate::models::default_catalog()
            .into_iter()
            .find(|m| m.id == id)
    };
    let partial_runner = runtime_asset.as_ref().is_some_and(|asset| {
        partial_download_path(&data.join("runtime").join(&asset.name)).is_file()
    });
    let partial_model_ids = crate::models::default_catalog()
        .into_iter()
        .filter(|model| {
            model.sha256.is_some()
                && partial_download_path(&data.join("models").join(&model.file_name)).is_file()
        })
        .map(|model| model.id)
        .collect();
    SetupPlan {
        memory_bytes: memory,
        platform: platform.clone(),
        runtime_asset,
        runtime_path: runtime_path.map(|p| p.to_string_lossy().into_owned()),
        recommended_model: find(recommended)
            .or_else(|| crate::models::default_catalog().into_iter().next())
            .expect("default model catalog is non-empty"),
        fast_model: crate::hardware::lighter_model_id(recommended).and_then(find),
        partial_runner,
        partial_model_ids,
        context_size: 8192,
    }
}

/// The plan guided setup offers: the hardware pick, or a lighter model when
/// that pick already failed this computer's model check.
pub fn offered_plan(data: &Path, explicit: Option<&str>) -> SetupPlan {
    let mut plan = plan(data, explicit);
    let failed = crate::model_check::failed_model_ids(data);
    let offered = crate::model_check::offered_model_id(&plan.recommended_model.id, &failed);
    let find = |id: &str| {
        crate::models::default_catalog()
            .into_iter()
            .find(|m| m.id == id)
    };
    if offered != plan.recommended_model.id {
        if let Some(model) = find(&offered) {
            plan.fast_model = crate::hardware::lighter_model_id(&offered).and_then(find);
            plan.recommended_model = model;
        }
    }
    plan
}

/// What one-click setup would install, for a first-login screen outside the app.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SetupOffer {
    pub model_id: String,
    pub model_name: String,
    /// Bytes still to download: the runner when missing, plus the model when missing.
    pub download_bytes: u64,
    /// Guided setup can download a runner for this platform or already has one.
    pub automatic: bool,
    /// The runner and the offered model are both already on this computer.
    pub ready: bool,
}

pub fn offer(plan: &SetupPlan, installed_model_ids: &[String]) -> SetupOffer {
    let model = &plan.recommended_model;
    let model_installed = installed_model_ids.iter().any(|id| id == &model.id);
    let runner_bytes = match (&plan.runtime_path, &plan.runtime_asset) {
        (None, Some(asset)) => asset.bytes,
        _ => 0,
    };
    SetupOffer {
        model_id: model.id.clone(),
        model_name: model.name.clone(),
        download_bytes: runner_bytes + if model_installed { 0 } else { model.bytes },
        automatic: plan.runtime_path.is_some() || plan.runtime_asset.is_some(),
        ready: plan.runtime_path.is_some() && model_installed,
    }
}

/// Picks the model guided setup downloads: the recommendation, or the smaller
/// option when the person asked for it. Anything else is rejected so the
/// first-run screen can only install curated, checksum-verified models.
pub fn resolve_model(plan: &SetupPlan, requested: Option<&str>) -> Result<CatalogModel> {
    match requested {
        None => Ok(plan.recommended_model.clone()),
        Some(id) if id == plan.recommended_model.id => Ok(plan.recommended_model.clone()),
        Some(id) => match &plan.fast_model {
            Some(fast) if fast.id == id => Ok(fast.clone()),
            _ => bail!("`{id}` is not offered by guided setup on this computer"),
        },
    }
}

/// True when `path` points inside Keel's own managed runtime directory (`<data>/runtime`).
pub fn is_managed_runtime_path(data: &Path, path: &Path) -> bool {
    let runtime_root = data.join("runtime");
    if let (Ok(canon_root), Ok(canon_path)) = (runtime_root.canonicalize(), path.canonicalize()) {
        return canon_path.starts_with(canon_root);
    }
    path.starts_with(&runtime_root)
}

/// Returns a custom engine path chosen by the user, ignoring blank values,
/// missing files, and paths inside Keel's managed runtime folder.
pub fn explicit_user_engine(data: &Path, configured: Option<&str>) -> Option<PathBuf> {
    let raw = configured?.trim();
    if raw.is_empty() {
        return None;
    }
    let pb = PathBuf::from(raw);
    if !pb.is_file() || is_managed_runtime_path(data, &pb) {
        return None;
    }
    Some(pb)
}

pub fn installed_runtime(data: &Path) -> Option<PathBuf> {
    locate_server(&data.join("runtime").join(catalog().version), 4)
}

/// True when Keel has a pinned engine for this kind of computer.
pub fn has_own_engine() -> bool {
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    catalog().assets.contains_key(&platform)
}

/// The newest engine Keel installed before the pinned one. It is still here
/// after an update until the new engine is downloaded, for example offline.
pub fn previous_runtime(data: &Path, graphics: bool) -> Option<PathBuf> {
    let current = catalog().version;
    let mut older: Vec<(u64, PathBuf)> = std::fs::read_dir(data.join("runtime"))
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let version = name.strip_suffix("-vulkan");
            if version.is_some() != graphics {
                return None;
            }
            let version = version.unwrap_or(&name);
            if version == current {
                return None;
            }
            Some((version.strip_prefix('b')?.parse().ok()?, entry.path()))
        })
        .collect();
    older.sort_by_key(|(build, _)| std::cmp::Reverse(*build));
    older
        .into_iter()
        .filter_map(|(_, folder)| locate_server(&folder, 4))
        .find(|bin| !graphics || crate::hardware::graphics_library_present(bin))
}

/// Graphics build from the same pinned release, kept beside the CPU package.
/// Absent on platforms that do not have a checksummed graphics package yet.
pub fn graphics_runtime_asset() -> Option<RuntimeAsset> {
    let key = format!("{}-{}-vulkan", std::env::consts::OS, std::env::consts::ARCH);
    catalog().assets.get(&key).cloned()
}

pub fn installed_graphics_runtime(data: &Path) -> Option<PathBuf> {
    let root = data
        .join("runtime")
        .join(format!("{}-vulkan", catalog().version));
    if let Some(bin) = locate_server(&root, 4) {
        if crate::hardware::graphics_library_present(&bin) {
            return Some(bin);
        }
    }
    // macOS Metal support is built into the standard macos-* binary.
    if cfg!(target_os = "macos") {
        if let Some(bin) = installed_runtime(data) {
            return Some(bin);
        }
    }
    None
}

fn locate_server(root: &Path, depth: usize) -> Option<PathBuf> {
    let executable = if cfg!(target_os = "windows") {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    if root.join(executable).is_file() {
        return Some(root.join(executable));
    }
    if depth == 0 {
        return None;
    }
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        if entry.file_type().ok()?.is_dir() {
            if let Some(path) = locate_server(&entry.path(), depth - 1) {
                return Some(path);
            }
        }
    }
    None
}

pub async fn install_runtime<F>(data: &Path, progress: F) -> Result<PathBuf>
where
    F: FnMut(DownloadProgress),
{
    install_runtime_with_pause(data, None, progress).await
}

pub async fn install_runtime_with_pause<F>(
    data: &Path,
    pause: Option<&mut watch::Receiver<bool>>,
    progress: F,
) -> Result<PathBuf>
where
    F: FnMut(DownloadProgress),
{
    if let Some(path) = installed_runtime(data).filter(|path| check_runner_starts(path).is_ok()) {
        return Ok(path);
    }
    let catalog = catalog();
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let asset = catalog
        .assets
        .get(&platform)
        .context("Automatic setup is not available for this platform yet. You can still connect Ollama or LM Studio in Models.")?
        .clone();
    install_asset(data, &asset, &catalog.version, pause, progress).await?;
    installed_runtime(data).context("Could not locate Keel's AI engine after setup. Try again.")
}

/// Installs the checksummed graphics build beside the CPU package.
/// The CPU package has no graphics library, so it cannot place a model in
/// graphics memory. This uses the project's pinned runtime catalog only.
pub async fn install_graphics_runtime<F>(data: &Path, progress: F) -> Result<PathBuf>
where
    F: FnMut(DownloadProgress),
{
    install_graphics_runtime_with_pause(data, None, progress).await
}

pub async fn install_graphics_runtime_with_pause<F>(
    data: &Path,
    pause: Option<&mut watch::Receiver<bool>>,
    progress: F,
) -> Result<PathBuf>
where
    F: FnMut(DownloadProgress),
{
    if let Some(path) =
        installed_graphics_runtime(data).filter(|path| check_runner_starts(path).is_ok())
    {
        return Ok(path);
    }
    let asset = graphics_runtime_asset()
        .context("The graphics chip can't be used on this computer yet.")?;
    let folder = format!("{}-vulkan", catalog().version);
    install_asset(data, &asset, &folder, pause, progress).await?;
    let path = installed_graphics_runtime(data)
        .context("The graphics chip can't be used on this computer yet.")?;
    if !crate::hardware::graphics_library_present(&path) {
        bail!("The graphics chip can't be used on this computer yet.");
    }
    Ok(path)
}

async fn install_asset<F>(
    data: &Path,
    asset: &RuntimeAsset,
    folder: &str,
    pause: Option<&mut watch::Receiver<bool>>,
    mut progress: F,
) -> Result<()>
where
    F: FnMut(DownloadProgress),
{
    let runtime_root = data.join("runtime");
    std::fs::create_dir_all(&runtime_root)?;
    let archive = runtime_root.join(&asset.name);
    require_download_space(&archive, asset.bytes, MAX_RUNTIME_UNPACK_BYTES)?;
    crate::models::download_with_pause(
        &asset.url,
        &archive,
        Some(&asset.sha256),
        "runtime",
        pause,
        &mut progress,
    )
    .await?;
    let temporary = runtime_root.join(format!("install-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&temporary)?;
    let prepare = unpack_runtime(&archive, &temporary).and_then(|()| {
        let runner = locate_server(&temporary, 4)
            .context("The downloaded AI engine package was incomplete. Try again.")?;
        check_runner_starts(&runner)
    });
    if let Err(error) = prepare {
        let _ = std::fs::remove_dir_all(&temporary);
        return Err(error);
    }
    let destination = runtime_root.join(folder);
    if destination.exists() {
        std::fs::remove_dir_all(&destination)?;
    }
    std::fs::rename(&temporary, &destination)?;
    let _ = std::fs::remove_file(archive);
    prune_old_runtimes(&runtime_root, folder);
    Ok(())
}

fn prune_old_runtimes(runtime_root: &Path, keep_folder: &str) {
    let keep_vulkan = keep_folder.ends_with("-vulkan");
    let Ok(entries) = std::fs::read_dir(runtime_root) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str == keep_folder
            || !name_str.starts_with('b')
            || name_str.ends_with("-vulkan") != keep_vulkan
        {
            continue;
        }
        let _ = std::fs::remove_dir_all(entry.path());
    }
}

/// Check the destination volume, accounting for bytes retained by a pause.
pub fn require_download_space(destination: &Path, bytes: u64, reserve: u64) -> Result<()> {
    let parent = destination
        .parent()
        .context("Download needs a destination folder")?;
    std::fs::create_dir_all(parent)?;
    let parent = parent.canonicalize()?;
    let partial = std::fs::metadata(partial_download_path(destination))
        .map(|file| file.len())
        .unwrap_or(0);
    let required = bytes.saturating_sub(partial).saturating_add(reserve);
    let available = sysinfo::Disks::new_with_refreshed_list()
        .iter()
        .filter_map(|disk| {
            let mount = disk.mount_point().canonicalize().ok()?;
            parent
                .starts_with(&mount)
                .then(|| (mount.components().count(), disk.available_space()))
        })
        .max_by_key(|&(depth, _)| depth)
        .map(|(_, bytes)| bytes);
    if let Some(available) = available.filter(|available| *available < required) {
        bail!(
            "Not enough disk space to finish this download (needs {} more MB)",
            (required - available).div_ceil(1024 * 1024)
        );
    }
    Ok(())
}

pub fn unpack_runtime(archive: &Path, destination: &Path) -> Result<()> {
    use std::io::Read;
    if archive.extension().and_then(|e| e.to_str()) == Some("zip") {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(archive)?)?;
        let mut total = 0u64;
        for i in 0..zip.len() {
            let file = zip.by_index(i)?;
            let name = file
                .enclosed_name()
                .context("Invalid path in runtime package")?;
            if file.unix_mode().is_some_and(|m| m & 0o170000 == 0o120000) {
                bail!("Unexpected symbolic link in ZIP runtime");
            }
            let declared_total = total
                .checked_add(file.size())
                .context("Runtime package is too large")?;
            if declared_total > MAX_RUNTIME_UNPACK_BYTES {
                bail!("Runtime package is too large");
            }
            let path = destination.join(name);
            if file.is_dir() {
                std::fs::create_dir_all(path)?;
            } else {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let remaining = MAX_RUNTIME_UNPACK_BYTES.saturating_sub(total);
                let mut limited = file.take(remaining.saturating_add(1));
                let written = std::io::copy(&mut limited, &mut std::fs::File::create(&path)?)?;
                total = total
                    .checked_add(written)
                    .context("Runtime package is too large")?;
                if total > MAX_RUNTIME_UNPACK_BYTES {
                    let _ = std::fs::remove_file(&path);
                    bail!("Runtime package is too large");
                }
            }
        }
    } else {
        let decoder = flate2::read::GzDecoder::new(std::fs::File::open(archive)?);
        let mut tar = tar::Archive::new(decoder);
        let mut total = 0u64;
        for entry in tar.entries()? {
            let mut entry = entry?;
            total = total
                .checked_add(entry.size())
                .context("Runtime package is too large")?;
            if total > MAX_RUNTIME_UNPACK_BYTES {
                bail!("Runtime package is too large");
            }
            if !entry.unpack_in(destination)? {
                bail!("Invalid path in runtime package");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_for(recommended: &str) -> SetupPlan {
        let find = |id: &str| {
            crate::models::default_catalog()
                .into_iter()
                .find(|m| m.id == id)
                .unwrap()
        };
        SetupPlan {
            memory_bytes: 16 << 30,
            platform: "test".into(),
            runtime_asset: None,
            runtime_path: None,
            recommended_model: find(recommended),
            fast_model: (recommended != "bonsai-4b").then(|| find("bonsai-4b")),
            partial_runner: false,
            partial_model_ids: Vec::new(),
            context_size: 8192,
        }
    }

    #[test]
    fn setup_offer_counts_only_what_is_still_missing() {
        let mut plan = plan_for("bonsai-9b");
        let model_bytes = plan.recommended_model.bytes;
        plan.runtime_asset = Some(RuntimeAsset {
            name: "runner.zip".into(),
            url: "https://example.invalid/runner.zip".into(),
            sha256: String::new(),
            bytes: 30_000_000,
        });
        let fresh = offer(&plan, &[]);
        assert_eq!(fresh.model_id, "bonsai-9b");
        assert_eq!(fresh.download_bytes, 30_000_000 + model_bytes);
        assert!(fresh.automatic && !fresh.ready);

        plan.runtime_path = Some("/opt/runner/llama-server".into());
        let model_only = offer(&plan, &[]);
        assert_eq!(model_only.download_bytes, model_bytes);

        let ready = offer(&plan, &["bonsai-9b".into()]);
        assert_eq!(ready.download_bytes, 0);
        assert!(ready.ready);

        plan.runtime_path = None;
        plan.runtime_asset = None;
        assert!(!offer(&plan, &[]).automatic);
    }

    #[test]
    fn guided_setup_defaults_to_the_recommendation() {
        let plan = plan_for("bonsai-9b");
        assert_eq!(resolve_model(&plan, None).unwrap().id, "bonsai-9b");
        assert_eq!(
            resolve_model(&plan, Some("bonsai-9b")).unwrap().id,
            "bonsai-9b"
        );
    }

    #[test]
    fn guided_setup_offers_the_smaller_download_on_big_machines_only() {
        let big = plan_for("bonsai-9b");
        let fast = resolve_model(&big, Some("bonsai-4b")).unwrap();
        assert!(fast.bytes < big.recommended_model.bytes);
        assert!(plan_for("bonsai-4b").fast_model.is_none());
    }

    #[test]
    fn guided_setup_rejects_models_it_did_not_offer() {
        let plan = plan_for("bonsai-9b");
        assert!(resolve_model(&plan, Some("bonsai-27b")).is_err());
        assert!(resolve_model(&plan, Some("../../etc/passwd")).is_err());
        assert!(resolve_model(&plan_for("bonsai-4b"), Some("lfm3-1.7b")).is_err());
    }

    #[test]
    fn real_plan_follows_this_computers_hardware() {
        let dir = std::env::temp_dir().join(format!("keel-plan-{}", uuid::Uuid::new_v4()));
        let plan = plan(&dir, None);
        let machine = crate::hardware::detect_machine();
        assert_eq!(
            plan.recommended_model.id,
            crate::hardware::recommended_model_id(&machine, &[])
        );
        if machine.physical_cores <= 4 && machine.logical_cpus <= 8 {
            assert_ne!(plan.recommended_model.id, "bonsai-9b");
        }
        if let Some(fast) = &plan.fast_model {
            assert!(fast.bytes < plan.recommended_model.bytes);
        }
    }

    #[test]
    fn pinned_linux_graphics_package_is_a_different_build_from_the_cpu_one() {
        let catalog = catalog();
        let cpu = &catalog.assets["linux-x86_64"];
        let graphics = &catalog.assets["linux-x86_64-vulkan"];
        assert!(graphics.url.contains("b13723") && graphics.url.contains("vulkan-x64"));
        assert_ne!(graphics.sha256, cpu.sha256);
        assert_eq!(graphics.bytes, 29_526_556);
        assert_eq!(
            graphics.sha256,
            "3aacac48c85a45077219cf5ec8b9b43535c8b0e9257c6d3fb2aa1c512cae65e8"
        );
        for (platform, asset) in &catalog.assets {
            assert_eq!(asset.sha256.len(), 64, "{platform} sha256 length");
            assert!(
                asset.sha256.bytes().all(|b| b.is_ascii_hexdigit()),
                "{platform} sha256 hex"
            );
            assert!(asset.bytes > 0, "{platform} bytes");
        }
    }

    #[test]
    fn is_managed_runtime_path_and_explicit_user_engine() {
        let dir = std::env::temp_dir().join(format!("keel-managed-{}", uuid::Uuid::new_v4()));
        let managed = dir.join("runtime").join("b12835").join("llama-server");
        let custom = dir.join("custom").join("llama-server");
        std::fs::create_dir_all(managed.parent().unwrap()).unwrap();
        std::fs::create_dir_all(custom.parent().unwrap()).unwrap();
        std::fs::write(&managed, b"old").unwrap();
        std::fs::write(&custom, b"custom").unwrap();

        assert!(is_managed_runtime_path(&dir, &managed));
        assert!(!is_managed_runtime_path(&dir, &custom));
        assert!(explicit_user_engine(&dir, managed.to_str()).is_none());
        assert_eq!(
            explicit_user_engine(&dir, custom.to_str())
                .unwrap()
                .canonicalize()
                .unwrap(),
            custom.canonicalize().unwrap()
        );
        assert!(explicit_user_engine(&dir, Some("   ")).is_none());
        assert!(explicit_user_engine(&dir, dir.join("missing").to_str()).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn previous_runtime_is_the_newest_older_engine_of_the_same_kind() {
        let dir = std::env::temp_dir().join(format!("keel-previous-{}", uuid::Uuid::new_v4()));
        let name = if cfg!(target_os = "windows") {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        assert!(previous_runtime(&dir, false).is_none());
        let current = catalog().version;
        for folder in [
            "b9999",
            "b12835",
            "b12900-vulkan",
            "bnotes",
            current.as_str(),
        ] {
            let folder = dir.join("runtime").join(folder);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(name), b"engine").unwrap();
        }
        let expected = dir.join("runtime").join("b12835").join(name);
        assert_eq!(previous_runtime(&dir, false), Some(expected));
        // Without its graphics library the folder is not a graphics engine.
        assert!(previous_runtime(&dir, true).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_old_runtimes_only_cleans_matching_lane() {
        let dir = std::env::temp_dir().join(format!("keel-prune-{}", uuid::Uuid::new_v4()));
        let old_cpu = dir.join("b12835");
        let new_cpu = dir.join("b13723");
        let old_vk = dir.join("b12835-vulkan");
        let new_vk = dir.join("b13723-vulkan");
        let other = dir.join("custom-notes");
        for p in [&old_cpu, &new_cpu, &old_vk, &new_vk, &other] {
            std::fs::create_dir_all(p).unwrap();
        }

        prune_old_runtimes(&dir, "b13723");
        assert!(!old_cpu.exists());
        assert!(new_cpu.exists());
        assert!(old_vk.exists());
        assert!(new_vk.exists());
        assert!(other.exists());

        prune_old_runtimes(&dir, "b13723-vulkan");
        assert!(!old_vk.exists());
        assert!(new_vk.exists());
        assert!(new_cpu.exists());
        assert!(other.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn guided_setup_prefers_the_managed_runner_over_an_explicit_path() {
        let dir = std::env::temp_dir().join(format!("keel-plan-{}", uuid::Uuid::new_v4()));
        let explicit = std::env::current_exe().unwrap();
        let setup = plan(&dir, explicit.to_str());
        if setup.runtime_asset.is_some() {
            assert!(setup.runtime_path.is_none());
        } else {
            assert_eq!(setup.runtime_path.as_deref(), explicit.to_str());
        }
    }

    #[test]
    fn effective_context_size_scales_with_ram_and_caps_to_model() {
        assert_eq!(effective_context_size(16384, 0, 8), 8192);
        assert_eq!(effective_context_size(16384, 0, 16), 16384);
        assert_eq!(effective_context_size(8192, 0, 32), 8192);
        assert_eq!(effective_context_size(32768, 32768, 8), 32768);
        assert_eq!(effective_context_size(16384, 32768, 32), 16384);
        assert_eq!(effective_context_size(1_048_576, 0, 60), 32768);
        assert_eq!(effective_context_size(1_048_576, 65536, 60), 65536);
        assert_eq!(effective_context_size(1_048_576, 131072, 60), 131072);
    }
}
