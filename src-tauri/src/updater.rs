use crate::commands::AppState;
use keel_core::updates::{
    can_install_in_place_on_this_host, fetch_github_latest_release, install_method_on_this_host,
    is_newer_version, linux_package_asset, release_asset_url, running_executable, AppUpdateInfo,
    InstallMethod, RELEASES_PAGE_URL,
};
use serde::Serialize;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_updater::UpdaterExt;

#[derive(Debug, Clone, Serialize)]
pub struct AppUpdateProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub done: bool,
    /// The system's password box opens next (Linux packages).
    pub needs_password: bool,
}

#[tauri::command]
pub async fn check_app_update(app: AppHandle) -> Result<AppUpdateInfo, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let in_place = can_install_in_place_on_this_host();

    if let Ok(updater) = app.updater() {
        match updater.check().await {
            Ok(Some(update)) => {
                if is_newer_version(&current, &update.version) {
                    let release_url = format!(
                        "https://github.com/olivermikkola/keel-desktop/releases/tag/v{}",
                        update.version.trim_start_matches('v')
                    );
                    return Ok(AppUpdateInfo {
                        current_version: current,
                        available: true,
                        version: Some(update.version),
                        notes: update.body,
                        release_url,
                        can_install_in_place: in_place,
                    });
                }
                return Ok(AppUpdateInfo {
                    current_version: current,
                    available: false,
                    version: None,
                    notes: None,
                    release_url: RELEASES_PAGE_URL.to_string(),
                    can_install_in_place: in_place,
                });
            }
            Ok(None) => {
                return Ok(AppUpdateInfo {
                    current_version: current,
                    available: false,
                    version: None,
                    notes: None,
                    release_url: RELEASES_PAGE_URL.to_string(),
                    can_install_in_place: in_place,
                });
            }
            Err(_) => {
                // Fall back to GitHub's /releases/latest API when latest.json is missing
                // for this platform or release (e.g. .deb/.rpm installs or pre-updater tags).
            }
        }
    }

    let mut info = fetch_github_latest_release(&current)
        .await
        .map_err(|e| e.to_string())?;
    info.can_install_in_place = in_place;
    Ok(info)
}

#[tauri::command]
pub async fn install_app_update(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    match install_method_on_this_host() {
        InstallMethod::InPlace => {}
        method @ (InstallMethod::Deb | InstallMethod::Rpm) => {
            return install_linux_package_update(app, state, method).await;
        }
        InstallMethod::Manual => {
            return Err(
                "This copy of Keel Desktop wasn't installed from a package, so it can't update itself. Use Download installer."
                    .to_string(),
            );
        }
    }

    let updater = app
        .updater()
        .map_err(|e| format!("Updater could not start: {e}"))?;
    let update = updater
        .check()
        .await
        .map_err(|e| format!("Could not check for updates: {e}"))?
        .ok_or_else(|| "Keel Desktop is already up to date.".to_string())?;

    // Stop any local llama-server child before replacing/restarting the app.
    state.runtime.lock().await.stop().await;

    let app_for_progress = app.clone();
    let app_for_finish = app.clone();
    let downloaded = Arc::new(AtomicU64::new(0));
    let downloaded_for_finish = Arc::clone(&downloaded);

    update
        .download_and_install(
            move |chunk_len, total_bytes| {
                let next =
                    downloaded.fetch_add(chunk_len as u64, Ordering::Relaxed) + chunk_len as u64;
                let _ = app_for_progress.emit(
                    "keel://app-update-progress",
                    AppUpdateProgress {
                        downloaded_bytes: next,
                        total_bytes,
                        done: false,
                        needs_password: false,
                    },
                );
            },
            move || {
                let final_bytes = downloaded_for_finish.load(Ordering::Relaxed);
                let _ = app_for_finish.emit(
                    "keel://app-update-progress",
                    AppUpdateProgress {
                        downloaded_bytes: final_bytes,
                        total_bytes: Some(final_bytes),
                        done: true,
                        needs_password: false,
                    },
                );
            },
        )
        .await
        .map_err(|e| format!("Update installation failed: {e}"))?;

    app.restart();
}

/// The updater public key from `tauri.conf.json`, so package downloads are
/// checked against the same signature as in-place updates.
fn updater_pubkey(app: &AppHandle) -> Result<String, String> {
    let plugins = &app.config().plugins.0;
    plugins
        .get("updater")
        .and_then(|u| u.get("pubkey"))
        .and_then(|k| k.as_str())
        .map(str::to_string)
        .ok_or_else(|| "Updater public key is missing from the app config.".to_string())
}

fn decode_b64_text(raw: &str) -> Result<String, String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(raw.trim())
        .map_err(|e| format!("Bad base64 in signature data: {e}"))?;
    String::from_utf8(bytes).map_err(|e| format!("Bad signature text: {e}"))
}

/// Verifies a release asset against its `.sig` (Tauri/minisign format).
pub(crate) fn verify_release_signature(
    pubkey_b64: &str,
    sig_b64: &str,
    data: &[u8],
) -> Result<(), String> {
    let public_key = minisign_verify::PublicKey::decode(&decode_b64_text(pubkey_b64)?)
        .map_err(|e| format!("Bad updater public key: {e}"))?;
    let signature = minisign_verify::Signature::decode(&decode_b64_text(sig_b64)?)
        .map_err(|e| format!("Bad update signature: {e}"))?;
    public_key.verify(data, &signature, true).map_err(|_| {
        "The downloaded update failed its signature check, so it was not installed.".to_string()
    })
}

async fn install_linux_package_update(
    app: AppHandle,
    state: State<'_, AppState>,
    method: InstallMethod,
) -> Result<(), String> {
    let current = env!("CARGO_PKG_VERSION");
    let info = fetch_github_latest_release(current)
        .await
        .map_err(|e| e.to_string())?;
    let version = match (info.available, info.version) {
        (true, Some(v)) => v,
        _ => return Err("Keel Desktop is already up to date.".to_string()),
    };
    let asset = linux_package_asset(method, &version, std::env::consts::ARCH).ok_or_else(|| {
        format!(
            "There is no {} package for this computer ({}). Use Download installer.",
            if method == InstallMethod::Deb {
                ".deb"
            } else {
                ".rpm"
            },
            std::env::consts::ARCH
        )
    })?;
    let pubkey = updater_pubkey(&app)?;

    let client = reqwest::Client::builder()
        .user_agent(format!("keel-desktop/{current}"))
        .build()
        .map_err(|e| e.to_string())?;
    let sig = client
        .get(release_asset_url(&version, &format!("{asset}.sig")))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Could not download the update signature: {e}"))?
        .text()
        .await
        .map_err(|e| e.to_string())?;

    const MAX_UPDATE_BYTES: u64 = 512 * 1024 * 1024;
    const INITIAL_CAPACITY_CAP: usize = 16 * 1024 * 1024;

    let mut resp = client
        .get(release_asset_url(&version, &asset))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| format!("Could not download the update: {e}"))?;
    let total = resp.content_length();
    if total.is_some_and(|len| len > MAX_UPDATE_BYTES) {
        return Err(
            "The downloaded update is larger than expected, so it was not installed.".to_string(),
        );
    }
    let initial_cap = total
        .and_then(|len| usize::try_from(len).ok())
        .map(|len| len.min(INITIAL_CAPACITY_CAP))
        .unwrap_or(0);
    let mut data: Vec<u8> = Vec::with_capacity(initial_cap);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Download interrupted: {e}"))?
    {
        if (data.len() as u64).saturating_add(chunk.len() as u64) > MAX_UPDATE_BYTES {
            return Err(
                "The downloaded update is larger than expected, so it was not installed."
                    .to_string(),
            );
        }
        data.extend_from_slice(&chunk);
        let _ = app.emit(
            "keel://app-update-progress",
            AppUpdateProgress {
                downloaded_bytes: data.len() as u64,
                total_bytes: total,
                done: false,
                needs_password: false,
            },
        );
    }
    verify_release_signature(&pubkey, &sig, &data)?;

    let dir = state.data_dir.join("updates");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(&asset);
    std::fs::write(&path, &data).map_err(|e| e.to_string())?;
    let _ = app.emit(
        "keel://app-update-progress",
        AppUpdateProgress {
            downloaded_bytes: data.len() as u64,
            total_bytes: Some(data.len() as u64),
            done: true,
            needs_password: true,
        },
    );

    let relaunch = running_executable().unwrap_or_else(|| "/usr/bin/keel-desktop".into());
    let installer: &[&str] = match method {
        InstallMethod::Deb => &["apt-get", "install", "-y"],
        _ if std::path::Path::new("/usr/bin/dnf").exists() => &["dnf", "install", "-y"],
        _ => &["rpm", "-U"],
    };
    // Root installs a private copy, and only if it is still the verified file.
    let args = keel_core::updates::verified_install_args(&path, &data, installer);
    let out = tokio::task::spawn_blocking(move || {
        keel_core::appimage::std_command("pkexec")
            .args(&args)
            .output()
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("Could not start the password prompt: {e}"))?;
    let _ = std::fs::remove_file(&path);
    match out.status.code() {
        Some(0) => {}
        Some(126) | Some(127) => {
            return Err(
                "The password prompt was cancelled, so the update wasn't installed.".to_string(),
            )
        }
        Some(keel_core::updates::VERIFIED_INSTALL_CHANGED) => {
            return Err(
                "The downloaded update changed after it was checked, so it wasn't installed."
                    .to_string(),
            )
        }
        _ => {
            let err = String::from_utf8_lossy(&out.stderr);
            let last = err
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("");
            return Err(format!("The update couldn't be installed: {last}"));
        }
    }

    // Stop the local model, then start the new version once this one has exited.
    state.runtime.lock().await.stop().await;
    let _ = keel_core::appimage::std_command("/bin/sh")
        .arg("-c")
        .arg("sleep 2; exec \"$0\"")
        .arg(&relaunch)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    app.exit(0);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::verify_release_signature;

    // Updater public key from tauri.conf.json.
    const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEY2QkY0OEI4MzBGRTlCRDcKUldUWG0vNHd1RWkvOWtSWFlUemVvb0xOV3J0R3MrRG5ZZjl3c2M2MlNibW1hVjhaNi9JQ3NxTzYK";

    #[test]
    fn rejects_garbage_signature() {
        assert!(verify_release_signature(PUBKEY, "bm90IGEgc2lnbmF0dXJl", b"data").is_err());
    }

    /// Real v0.8.3 release assets. Run with
    /// `KEEL_UPDATE_DEB=path/to/Keel.Desktop_0.8.3_amd64.deb KEEL_UPDATE_SIG=path/to/.deb.sig cargo test -p keel-desktop real_release`.
    #[test]
    fn real_release_deb_signature() {
        let (Ok(deb), Ok(sig)) = (
            std::env::var("KEEL_UPDATE_DEB"),
            std::env::var("KEEL_UPDATE_SIG"),
        ) else {
            return;
        };
        let data = std::fs::read(deb).unwrap();
        let sig = std::fs::read_to_string(sig).unwrap();
        verify_release_signature(PUBKEY, &sig, &data).expect("real release must verify");
        let mut tampered = data.clone();
        tampered[100] ^= 1;
        assert!(verify_release_signature(PUBKEY, &sig, &tampered).is_err());
        println!("verified {} bytes; tampered copy rejected", data.len());
    }
}
