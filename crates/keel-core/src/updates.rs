use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/olivermikkola/keel-desktop/releases/latest";
pub const RELEASES_PAGE_URL: &str = "https://github.com/olivermikkola/keel-desktop/releases/latest";

/// Result of checking whether a newer Keel Desktop version is published.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppUpdateInfo {
    pub current_version: String,
    pub available: bool,
    pub version: Option<String>,
    pub notes: Option<String>,
    pub release_url: String,
    /// True on macOS, Windows, and Linux AppImage where Tauri's signed updater can
    /// replace the running app in place and relaunch. False on `.deb`/`.rpm`/dev builds.
    pub can_install_in_place: bool,
}

#[derive(Debug, Deserialize)]
struct GithubReleasePayload {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
}

/// How this copy of Keel Desktop can update itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallMethod {
    /// Tauri's signed updater replaces the app (macOS, Windows, Linux AppImage).
    InPlace,
    /// Installed from the `.deb`: download the signed `.deb` and install it with apt.
    Deb,
    /// Installed from the `.rpm`: download the signed `.rpm` and install it with dnf/rpm.
    Rpm,
    /// Dev build or unknown copy: only the release page can help.
    Manual,
}

/// The running executable, without the " (deleted)" suffix Linux adds once a
/// package upgrade has replaced the file on disk.
pub fn running_executable() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let text = exe.to_string_lossy();
    Some(match text.strip_suffix(" (deleted)") {
        Some(stripped) => std::path::PathBuf::from(stripped),
        None => exe,
    })
}

fn package_owns(program: &str, args: &[&str]) -> bool {
    crate::appimage::std_command(program)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn install_method_on_this_host() -> InstallMethod {
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("APPIMAGE").is_some() {
            return InstallMethod::InPlace;
        }
        match running_executable() {
            Some(exe) => install_method_for_executable(&exe),
            None => InstallMethod::Manual,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        InstallMethod::InPlace
    }
}

/// Which package manager owns `exe` (Linux). Copies outside `/usr` are never package-owned.
pub fn install_method_for_executable(exe: &std::path::Path) -> InstallMethod {
    if !exe.starts_with("/usr/") {
        return InstallMethod::Manual;
    }
    let path = exe.to_string_lossy().to_string();
    if package_owns("dpkg-query", &["-S", &path]) {
        InstallMethod::Deb
    } else if package_owns("rpm", &["-qf", &path]) {
        InstallMethod::Rpm
    } else {
        InstallMethod::Manual
    }
}

/// True when an install method can update automatically on `arch`.
pub fn can_install_in_place_for(method: InstallMethod, arch: &str) -> bool {
    match method {
        InstallMethod::InPlace => true,
        InstallMethod::Deb | InstallMethod::Rpm => {
            linux_package_asset(method, "0.0.1", arch).is_some()
        }
        InstallMethod::Manual => false,
    }
}

/// True when Keel can install an update itself (signed updater or system package).
pub fn can_install_in_place_on_this_host() -> bool {
    can_install_in_place_for(install_method_on_this_host(), std::env::consts::ARCH)
}

/// Release asset for a Linux package update, matching the names the release workflow publishes.
pub fn linux_package_asset(method: InstallMethod, version: &str, arch: &str) -> Option<String> {
    parse_semver(version)?;
    let v = version.trim().trim_start_matches(['v', 'V']);
    match (method, arch) {
        (InstallMethod::Deb, "x86_64") => Some(format!("Keel.Desktop_{v}_amd64.deb")),
        (InstallMethod::Rpm, "x86_64") => Some(format!("Keel.Desktop-{v}-1.x86_64.rpm")),
        _ => None,
    }
}

pub fn release_asset_url(version: &str, asset: &str) -> String {
    let v = version.trim().trim_start_matches(['v', 'V']);
    format!("https://github.com/olivermikkola/keel-desktop/releases/download/v{v}/{asset}")
}

/// Compares semantic versions (`0.7.0`, `v0.7.1`, `0.8.0-rc.1`).
/// Returns `true` strictly when `candidate` is newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let Some((c_core, c_pre)) = parse_semver(current) else {
        return false;
    };
    let Some((n_core, n_pre)) = parse_semver(candidate) else {
        return false;
    };
    if n_core != c_core {
        return n_core > c_core;
    }
    // Stable release (no prerelease tag) is newer than a prerelease of the same core version.
    match (c_pre.is_empty(), n_pre.is_empty()) {
        (false, true) => true,
        (true, false) => false,
        _ => n_pre > c_pre,
    }
}

fn parse_semver(raw: &str) -> Option<([u64; 3], &str)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    let (core, pre) = match trimmed.split_once('-') {
        Some((c, p)) => {
            if p.is_empty()
                || p.contains("..")
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
            {
                return None;
            }
            (c, p)
        }
        None => (trimmed, ""),
    };
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next().unwrap_or("0").parse().ok()?;
    let patch: u64 = parts.next().unwrap_or("0").parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(([major, minor, patch], pre))
}

pub fn parse_github_latest_release(current_version: &str, body: &[u8]) -> Result<AppUpdateInfo> {
    let payload: GithubReleasePayload =
        serde_json::from_slice(body).context("Unexpected response from GitHub Releases")?;
    let latest = payload.tag_name.trim().trim_start_matches(['v', 'V']);
    let available = is_newer_version(current_version, latest);
    let release_url = payload
        .html_url
        .filter(|u| u.starts_with("https://github.com/"))
        .unwrap_or_else(|| RELEASES_PAGE_URL.to_string());
    Ok(AppUpdateInfo {
        current_version: current_version.to_string(),
        available,
        version: available.then(|| latest.to_string()),
        notes: available.then_some(payload.body).flatten(),
        release_url,
        can_install_in_place: false,
    })
}

/// Checks GitHub's `/releases/latest` endpoint as a fallback when no signed
/// `latest.json` updater manifest is available for this platform or release.
pub async fn fetch_github_latest_release(current_version: &str) -> Result<AppUpdateInfo> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("keel-desktop/{current_version}"))
        .build()?;
    let resp = client
        .get(LATEST_RELEASE_API_URL)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .context("Could not reach GitHub to check for updates")?;
    if !resp.status().is_success() {
        anyhow::bail!("GitHub update check returned HTTP {}", resp.status());
    }
    let bytes = resp.bytes().await?;
    parse_github_latest_release(current_version, &bytes)
}

/// Root half of a `.deb`/`.rpm` update, run once under `pkexec /bin/sh -c`.
///
/// Keel checks the download's signature as the user, but the root installer
/// must not read that file from a folder the user (or anything running as the
/// user) can still change. So, as root: copy it into a fresh root-only folder,
/// check the copy is byte-for-byte what was verified (SHA-256), install the
/// copy, and clean up. Exit 3 means the file changed after it was checked.
///
/// Arguments: `<file> <sha256> <package-name> <installer command...>`.
pub const VERIFIED_INSTALL_SCRIPT: &str = r#"set -eu
src=$1; sha=$2; name=$3; shift 3
if [ ! -f "$src" ] || [ -L "$src" ]; then
  echo "The update file changed after it was checked; nothing was installed." >&2
  exit 3
fi
dir=$(mktemp -d "${TMPDIR:-/var/tmp}/keel-update.XXXXXX")
trap 'rm -rf "$dir"' EXIT
cp -- "$src" "$dir/$name"
if ! printf '%s  %s\n' "$sha" "$dir/$name" | sha256sum -c --status; then
  echo "The update file changed after it was checked; nothing was installed." >&2
  exit 3
fi
"$@" "$dir/$name"
"#;

/// Exit code of [`VERIFIED_INSTALL_SCRIPT`] when the file was swapped.
pub const VERIFIED_INSTALL_CHANGED: i32 = 3;

/// `pkexec` arguments that install `package` only if it still matches `data`.
pub fn verified_install_args(
    package: &std::path::Path,
    data: &[u8],
    installer: &[&str],
) -> Vec<String> {
    use sha2::{Digest, Sha256};
    let name = package
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "update.pkg".to_string());
    let mut args = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        VERIFIED_INSTALL_SCRIPT.to_string(),
        "keel-update".to_string(),
        package.to_string_lossy().into_owned(),
        hex::encode(Sha256::digest(data)),
        name,
    ];
    args.extend(installer.iter().map(|s| s.to_string()));
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_cleanly() {
        assert!(is_newer_version("0.7.0", "0.7.1"));
        assert!(is_newer_version("0.7.0", "v0.8.0"));
        assert!(is_newer_version("0.7.0", "1.0.0"));
        assert!(is_newer_version("0.7.1-rc.1", "0.7.1"));
        assert!(!is_newer_version("0.7.0", "0.7.0"));
        assert!(!is_newer_version("0.7.1", "0.7.0"));
        assert!(!is_newer_version("0.7.1", "0.7.1-rc.1"));
        assert!(!is_newer_version("0.7.0", "not-a-version"));
        assert!(!is_newer_version("0.7.0", "9.0.0-../../evil"));
        assert!(!is_newer_version("0.7.0", "9.0.0.extra"));
        assert!(linux_package_asset(InstallMethod::Deb, "9.0.0-../../evil", "x86_64").is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn detects_package_owned_executable() {
        // A hand-copied binary (how the Beelink ran 0.8.2) can't update itself.
        assert_eq!(
            install_method_for_executable(std::path::Path::new(
                "/home/someone/.local/bin/keel-desktop"
            )),
            InstallMethod::Manual
        );
        assert_eq!(
            install_method_for_executable(std::path::Path::new(
                "/usr/bin/definitely-not-a-keel-binary"
            )),
            InstallMethod::Manual
        );
        // On a machine with the .deb installed, the real binary is apt-owned.
        if std::path::Path::new("/usr/bin/keel-desktop").exists()
            && std::path::Path::new("/usr/bin/dpkg-query").exists()
        {
            let m = install_method_for_executable(std::path::Path::new("/usr/bin/keel-desktop"));
            println!("/usr/bin/keel-desktop -> {m:?}");
            assert_eq!(m, InstallMethod::Deb);
        }
    }

    #[test]
    fn linux_package_assets_match_release_names() {
        // Names published on the v0.8.3 release.
        assert_eq!(
            linux_package_asset(InstallMethod::Deb, "v0.8.3", "x86_64").as_deref(),
            Some("Keel.Desktop_0.8.3_amd64.deb")
        );
        assert_eq!(
            linux_package_asset(InstallMethod::Rpm, "0.8.3", "x86_64").as_deref(),
            Some("Keel.Desktop-0.8.3-1.x86_64.rpm")
        );
        assert_eq!(
            linux_package_asset(InstallMethod::Deb, "0.8.3", "aarch64"),
            None
        );
        assert_eq!(
            linux_package_asset(InstallMethod::Manual, "0.8.3", "x86_64"),
            None
        );
        assert_eq!(
            release_asset_url("0.8.3", "Keel.Desktop_0.8.3_amd64.deb"),
            "https://github.com/olivermikkola/keel-desktop/releases/download/v0.8.3/Keel.Desktop_0.8.3_amd64.deb"
        );
        assert!(can_install_in_place_for(InstallMethod::Deb, "x86_64"));
        assert!(!can_install_in_place_for(InstallMethod::Deb, "aarch64"));
        assert!(!can_install_in_place_for(InstallMethod::Rpm, "aarch64"));
        assert!(can_install_in_place_for(InstallMethod::InPlace, "aarch64"));
        assert!(!can_install_in_place_for(InstallMethod::Manual, "x86_64"));
    }

    #[test]
    fn parses_github_latest_release_payload() {
        let json = br#"{
            "tag_name": "v0.8.0",
            "body": "In-app updates and polish.",
            "html_url": "https://github.com/olivermikkola/keel-desktop/releases/tag/v0.8.0"
        }"#;
        let info = parse_github_latest_release("0.7.0", json).unwrap();
        assert!(info.available);
        assert_eq!(info.version.as_deref(), Some("0.8.0"));
        assert_eq!(info.notes.as_deref(), Some("In-app updates and polish."));
        assert!(!info.can_install_in_place);
        assert!(info.release_url.ends_with("/tag/v0.8.0"));

        let same = parse_github_latest_release("0.8.0", json).unwrap();
        assert!(!same.available);
        assert!(same.version.is_none());
    }

    /// Runs the real script (as this user, without pkexec) with a stand-in
    /// installer that records what it was asked to install.
    #[cfg(target_os = "linux")]
    fn run_install(
        package: &std::path::Path,
        verified: &[u8],
        tmp: &std::path::Path,
    ) -> (i32, String) {
        let record = tmp.join("installed");
        let installer = format!("cp \"$0\" '{}'", record.display());
        let args = verified_install_args(package, verified, &["/bin/sh", "-c", &installer]);
        let out = crate::appimage::std_command(&args[0])
            .args(&args[1..])
            .env("TMPDIR", tmp)
            .output()
            .unwrap();
        let installed = std::fs::read_to_string(&record).unwrap_or_default();
        let _ = std::fs::remove_file(&record);
        (out.status.code().unwrap_or(-1), installed)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn verified_install_installs_a_private_copy_and_refuses_a_swapped_file() {
        let tmp = std::env::temp_dir().join(format!("keel_upd_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let pkg = tmp.join("Keel.Desktop_9.9.9_amd64.deb");
        std::fs::write(&pkg, b"signed package bytes").unwrap();

        // Unchanged: installed, from a copy (not the user-writable original), then cleaned up.
        let (code, installed) = run_install(&pkg, b"signed package bytes", &tmp);
        assert_eq!(code, 0);
        assert_eq!(installed, "signed package bytes");
        let leftovers: Vec<_> = std::fs::read_dir(&tmp)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("keel-update."))
            .collect();
        assert!(leftovers.is_empty(), "private copy folder was not removed");

        // Swapped after the signature check: refused, installer never runs.
        std::fs::write(&pkg, b"something else entirely").unwrap();
        let (code, installed) = run_install(&pkg, b"signed package bytes", &tmp);
        assert_eq!(code, VERIFIED_INSTALL_CHANGED);
        assert!(
            installed.is_empty(),
            "swapped package reached the installer"
        );

        // Swapped for a symlink: refused before copying as root.
        let decoy = tmp.join("decoy.deb");
        std::fs::write(&decoy, b"signed package bytes").unwrap();
        std::fs::remove_file(&pkg).unwrap();
        std::os::unix::fs::symlink(&decoy, &pkg).unwrap();
        let (code, installed) = run_install(&pkg, b"signed package bytes", &tmp);
        assert_eq!(code, VERIFIED_INSTALL_CHANGED);
        assert!(installed.is_empty(), "symlinked package must not be copied");
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
