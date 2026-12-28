use keel_core::agent::{
    run_agent_turn, AgentEvent, ApprovalDecision, EndpointUnreachable, TurnParams, WaitClock,
    CONNECTED_AI_UNREACHABLE,
};
use keel_core::apps::{AppPreset, AppPresetInfo};
use keel_core::audio::{self, AudioArtifact, AudioPackManifest};
use keel_core::download_queue::{
    hydrate_queue_from_disk, persist_enqueued_download, remove_persisted_download,
    DownloadQueueSnapshot, DownloadQueueState,
};
use keel_core::harnesses::{
    code_execution_boundary, detect_harnesses, run_external_harness, run_keel_acp_turn,
    run_keel_cli_turn, CodeExecutionBoundary, HarnessOption, KeelAcpTurn, KeelAcpUnsupported,
    KeelCliTurn,
};
use keel_core::lan_host::{generate_pairing_pin, LanHostManager, LanHostStatus};
use keel_core::mcp::{
    inspect_mcp_servers_with_trust, load_global_mcp_config, load_mcp_configs_with_trust,
    load_workspace_mcp_config, save_global_mcp_config, save_workspace_mcp_config, McpScope,
    McpServerConfig, McpServerStatus, McpToolInfo,
};
use keel_core::mobile_host::MobileHostStatus;
use keel_core::model_check::{self, ModelCheckReport};
use keel_core::models::{
    candidate_models_for_auto_start, catalog_download_url, clear_pending_download,
    default_user_models_dir, delete_model_file, discover_huggingface_models, download_gguf,
    download_with_pause, link_model_file, list_models, models_dir, record_pending_download,
    resolve_huggingface_input, scan_local_ggufs_in_dir, CatalogModel, DiscoveredModel,
    DownloadPaused,
};
use keel_core::picture_setup::{self, pictures};
use keel_core::runtime::{
    check_runner_starts, find_llama_server, runner_build_number, ModelLaunch, RuntimeManager,
    RuntimeStatus,
};
use keel_core::sessions::{
    delete_session, list_sessions, load_session, save_config, save_session, ChatSession,
    DesktopConfig, SessionSummary, UiMessage,
};
use keel_core::tool_setup::{Tool, ToolStatus};
use keel_core::tools::{
    apply_staged_edit, list_workspace_files, validate_workspace_root, StagedEditStatus,
};
use keel_core::video_setup::videos;
use keel_core::voice_setup::{self, voice};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::{oneshot, watch, Mutex};
use tokio::task::AbortHandle;

#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

/// Test spy: increments when the real keep-alive unload path runs.
#[cfg(test)]
static PREPARE_PACK_VRAM_CALLS: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
pub struct DownloadQueueController {
    pub state: Mutex<DownloadQueueState>,
    pub active_pause: Mutex<Option<watch::Sender<bool>>>,
    pub worker_running: Mutex<bool>,
}

pub struct AppState {
    pub images: keel_core::images::ImageService,
    pub videos: keel_core::video::VideoService,
    pub turn_lock: Arc<Mutex<()>>,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub initial_workspace: Option<String>,
    /// Model id from `--setup-local-ai`; empty means the offered model. Taken once.
    pub setup_request: std::sync::Mutex<Option<String>>,
    pub config: Arc<Mutex<DesktopConfig>>,
    /// Lock-free mirror of `config.run_in_background` for synchronous window close events.
    pub run_in_background: Arc<std::sync::atomic::AtomicBool>,
    pub runtime: Arc<Mutex<RuntimeManager>>,
    pub mobile_host: Arc<Mutex<Option<keel_core::mobile_host::MobileHostHandle>>>,
    /// Keelbot's jobs and the chats phones start. Exists whether or not a
    /// phone is allowed to connect.
    pub keelbot: Arc<keel_core::mobile_host::MobileHostRuntime>,
    pub lan_host: Arc<Mutex<LanHostManager>>,
    pub approvals: Arc<Mutex<HashMap<String, oneshot::Sender<ApprovalDecision>>>>,
    pub always_allowed: Arc<Mutex<HashMap<String, HashSet<String>>>>,
    pub active_abort: Arc<Mutex<Option<AbortHandle>>>,
    pub download_lock: Mutex<()>,
    pub download_queue: Arc<DownloadQueueController>,
    pub setup_pause: Mutex<Option<watch::Sender<bool>>>,
    /// Cancels the running download from Discover or a pasted link.
    pub link_download_cancel: Mutex<Option<watch::Sender<bool>>>,
    /// Cancels the running download of Voice or Pictures.
    pub tool_download_cancel: Mutex<Option<watch::Sender<bool>>>,
    pub active_cli_stop: Mutex<Option<watch::Sender<bool>>>,
    pub document_check: crate::document_check::DocumentCheckControl,
    pub(crate) placement_cache: Mutex<Option<PlacementCache>>,
    pub(crate) mcp_cache: Mutex<Option<McpCache>>,
}

pub(crate) struct McpCache {
    workspace_key: Option<String>,
    trusted: bool,
    statuses: Vec<McpServerStatus>,
}

pub(crate) struct PlacementCache {
    run_where: String,
    graphics_share: String,
    model_bytes: u64,
    graphics_installed: bool,
    advice: keel_core::hardware::ComputerAdvice,
}

#[derive(Debug, Clone, Serialize)]
pub struct BootstrapState {
    pub version: String,
    pub config: DesktopConfig,
    pub models: Vec<CatalogModel>,
    pub runtime: RuntimeStatus,
    pub sessions: Vec<SessionSummary>,
    pub projects: Vec<keel_core::projects::ProjectInfo>,
    pub presets: Vec<AppPresetInfo>,
    pub harnesses: Vec<HarnessOption>,
    pub code_execution: CodeExecutionBoundary,
    pub mcp_servers: Vec<McpServerStatus>,
    pub system_ram_gb: u64,
    pub computer: keel_core::hardware::ComputerAdvice,
    pub model_checks: std::collections::BTreeMap<String, ModelCheckReport>,
    pub offered_model_id: String,
    pub initial_workspace: Option<String>,
    /// The open folder was deleted, moved, or is on a disk that is not connected.
    pub workspace_missing: bool,
    pub download_queue: DownloadQueueSnapshot,
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[tauri::command]
pub async fn get_bootstrap_state(
    state: State<'_, AppState>,
    workspace_path: Option<String>,
) -> Result<BootstrapState, String> {
    let mut cfg = state.config.lock().await.clone();
    // Only the copy for the window: a disk that is not connected now can come back.
    cfg.recent_workspaces
        .retain(|path| Path::new(path).is_dir());
    let models = list_models(&state.data_dir, &cfg.custom_model_paths);
    let mut runtime = state.runtime.lock().await.status();
    // Ollama and LM Studio only report a window once the model is loaded, which
    // is usually the first reply. A server on this computer answers at once,
    // so ask again on refresh; a remote one waits for the next send.
    if runtime.state == "external"
        && runtime.active_context_size.is_none()
        && keel_core::runtime::is_loopback_url(&runtime.base_url)
    {
        runtime.active_context_size = remember_external_context_size(&state).await;
    }
    let sessions = list_sessions(&state.data_dir);
    let presets = AppPreset::all().iter().map(|p| p.info()).collect();
    let harnesses = detect_harnesses();
    let ws = workspace_path.as_deref().map(Path::new);
    let ws_trusted = ws.map(|p| cfg.is_mcp_workspace_trusted(p)).unwrap_or(false);
    let mcp_servers = cached_mcp_servers(&state, ws, ws_trusted, false).await;
    let selected_bytes = models
        .iter()
        .find(|model| model.id == cfg.selected_model_id)
        .map(|model| model.bytes)
        .unwrap_or(0);
    let mut computer = cached_advice(&state, selected_bytes).await;
    let model_checks = model_check::load_checks(&state.data_dir);
    let failed: Vec<String> = model_checks
        .iter()
        .filter(|(_, report)| !report.passed)
        .map(|(id, _)| id.clone())
        .collect();
    let offered_model_id = model_check::offered_model_id(&computer.recommended_model_id, &failed);
    computer.recommended_model_id = offered_model_id.clone();

    let download_queue = state.download_queue.state.lock().await.snapshot();
    Ok(BootstrapState {
        version: keel_core::version().to_string(),
        config: cfg,
        models,
        runtime,
        sessions,
        projects: keel_core::projects::project_info(&state.data_dir),
        presets,
        harnesses,
        code_execution: code_execution_boundary(),
        mcp_servers,
        system_ram_gb: keel_core::setup::system_ram_gb(),
        computer,
        model_checks,
        offered_model_id,
        initial_workspace: state.initial_workspace.clone(),
        workspace_missing: ws.is_some_and(|path| !path.is_dir()),
        download_queue,
    })
}

/// The folder a new chat starts in: the open one, or the latest that still exists.
fn existing_folder(open: String, recent: &[String]) -> Option<String> {
    std::iter::once(&open)
        .chain(recent)
        .find(|path| Path::new(path).is_dir())
        .cloned()
}

#[tauri::command]
pub async fn folder_for_new_chat(
    state: State<'_, AppState>,
    workspace_path: Option<String>,
) -> Result<Option<String>, String> {
    let recent = state.config.lock().await.recent_workspaces.clone();
    Ok(workspace_path.and_then(|open| existing_folder(open, &recent)))
}

fn default_folder_picker_dir(current_path: Option<&str>) -> Option<PathBuf> {
    if let Some(raw) = current_path {
        let candidate = PathBuf::from(raw);
        if candidate.is_dir() {
            return Some(candidate);
        }
    }
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
    {
        let projects = home.join("Projects");
        if projects.is_dir() {
            return Some(projects);
        }
        if home.is_dir() {
            return Some(home);
        }
    }
    None
}

#[tauri::command]
pub async fn pick_workspace_folder(
    app: AppHandle,
    current_path: Option<String>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let start_dir = default_folder_picker_dir(current_path.as_deref());
    tokio::task::spawn_blocking(move || {
        let mut dialog = app.dialog().file().set_title("Open a folder");
        if let Some(dir) = start_dir {
            dialog = dialog.set_directory(dir);
        }
        dialog
            .blocking_pick_folder()
            .map(|selection| {
                selection
                    .into_path()
                    .map(|path| path.to_string_lossy().into_owned())
                    .map_err(|error| error.to_string())
            })
            .transpose()
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn prepare_sample_workspace(state: State<'_, AppState>) -> Result<String, String> {
    use std::io::Write;
    let folder = state.data_dir.join("Sample Work");
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    for (name, content) in [
        ("handoff.md", include_str!("../samples/handoff.md")),
        ("budget.md", include_str!("../samples/budget.md")),
        ("orders.csv", include_str!("../samples/orders.csv")),
    ] {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(folder.join(name))
        {
            Ok(mut file) => file
                .write_all(content.as_bytes())
                .map_err(|error| error.to_string())?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    Ok(folder.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn prepare_creation_workspace(
    state: State<'_, AppState>,
    preset: AppPreset,
) -> Result<String, String> {
    let title = match preset {
        AppPreset::Websites
        | AppPreset::Sheets
        | AppPreset::Docs
        | AppPreset::Study
        | AppPreset::Slides => preset.title(),
        _ => return Err("Choose what you want to make first.".into()),
    };
    let projects = state.data_dir.join("Creations");
    std::fs::create_dir_all(&projects).map_err(|error| error.to_string())?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let folder = projects.join(format!("{title} {}", &id[..8]));
    std::fs::create_dir(&folder).map_err(|error| error.to_string())?;
    Ok(folder.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn set_workspace_folder(
    state: State<'_, AppState>,
    path: String,
    session_id: Option<String>,
) -> Result<String, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before opening a folder")?;
    let canon = validate_workspace_root(Path::new(&path)).map_err(|e| e.to_string())?;
    let canon_str = canon.to_string_lossy().to_string();
    if let Some(id) = session_id {
        let _chat = state.keelbot.hold_chat(&id).map_err(|e| e.to_string())?;
        let mut session = load_session(&state.data_dir, &id).map_err(|error| error.to_string())?;
        if session.workspace_path.as_deref() != Some(&canon_str) {
            if !session.messages.is_empty() || !session.staged_edits.is_empty() {
                return Err("Open a new thread to work in a different folder".to_string());
            }
            session.workspace_path = Some(canon_str.clone());
            session.updated_at = now_epoch();
            save_session(&state.data_dir, &session).map_err(|error| error.to_string())?;
        }
    }
    let mut cfg = state.config.lock().await;
    cfg.recent_workspaces.retain(|w| w != &canon_str);
    cfg.recent_workspaces.insert(0, canon_str.clone());
    cfg.recent_workspaces.truncate(8);
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    Ok(canon_str)
}

#[tauri::command]
pub async fn list_workspace_files_cmd(workspace_path: String) -> Result<Vec<String>, String> {
    let raw = list_workspace_files(Path::new(&workspace_path), None).map_err(|e| e.to_string())?;
    if raw == "(workspace is empty)" {
        return Ok(Vec::new());
    }
    Ok(raw
        .lines()
        .filter(|l| !l.starts_with("... (truncated"))
        .map(String::from)
        .collect())
}

#[tauri::command]
pub async fn read_workspace_file_raw(
    workspace_path: String,
    rel_path: String,
) -> Result<String, String> {
    let root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    let target = keel_core::tools::confine_path(&root, &rel_path).map_err(|e| e.to_string())?;
    let meta = std::fs::metadata(&target).map_err(|e| e.to_string())?;
    if meta.len() > 1024 * 1024 {
        return Err("File is larger than 1 MB preview limit".to_string());
    }
    let bytes = std::fs::read(&target).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

fn read_document_preview(target: &Path) -> anyhow::Result<String> {
    let ext = target
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "pdf" | "pptx" | "pptm" | "ppsx" => {
            let doc = keel_core::documents::import_document(target)?;
            Ok(if doc.truncated {
                format!(
                    "{}\n\n_(Preview truncated to the first portion of this file.)_",
                    doc.text
                )
            } else {
                doc.text
            })
        }
        "docx" => {
            if std::fs::metadata(target)?.len() > keel_core::documents::MAX_FILE {
                anyhow::bail!("The Word file is too large for the preview");
            }
            keel_core::word::to_markdown(&std::fs::read(target)?)
        }
        _ => anyhow::bail!("Unsupported document preview format."),
    }
}

/// A Word, PDF, or PowerPoint file as readable text/Markdown for the preview.
#[tauri::command]
pub async fn read_workspace_document(
    workspace_path: String,
    rel_path: String,
) -> Result<String, String> {
    let root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    let target = keel_core::tools::confine_path(&root, &rel_path).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || read_document_preview(&target))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

/// The sheets of an Excel file, for the preview.
#[tauri::command]
pub async fn read_workspace_workbook(
    workspace_path: String,
    rel_path: String,
) -> Result<Vec<keel_core::spreadsheets::PreviewSheet>, String> {
    let root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    let target = keel_core::tools::confine_path(&root, &rel_path).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        keel_core::spreadsheets::read_workbook_file(&target).map(keel_core::spreadsheets::preview)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub async fn create_session(
    state: State<'_, AppState>,
    preset: AppPreset,
    workspace_path: Option<String>,
    project_id: Option<String>,
) -> Result<ChatSession, String> {
    if let Some(id) = &project_id {
        keel_core::projects::load_project(&state.data_dir, id).map_err(|e| e.to_string())?;
    }
    let session = ChatSession {
        id: uuid::Uuid::new_v4().to_string(),
        title: format!("New {} thread", preset.title()),
        project_id,
        pinned: false,
        app_preset: preset,
        workspace_path,
        keel_session_log: None,
        code_checkout: None,
        applied_code_patch: None,
        last_code_test: None,
        messages: Vec::new(),
        staged_edits: Vec::new(),
        updated_at: now_epoch(),
        allowed_tools: Vec::new(),
        allowed_tools_workspace: None,
        accounts: Vec::new(),
        scheduled: false,
    };
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn import_keel_session(
    app: AppHandle,
    state: State<'_, AppState>,
    workspace_path: String,
) -> Result<Option<ChatSession>, String> {
    use tauri_plugin_dialog::DialogExt;
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish")?;
    let root =
        validate_workspace_root(Path::new(&workspace_path)).map_err(|error| error.to_string())?;
    let selected = tokio::task::spawn_blocking(move || {
        let mut picker = app
            .dialog()
            .file()
            .set_title("Open a Keel Code session")
            .add_filter("Keel session logs", &["jsonl"]);
        // Prefer the CLI's default journal folder when it exists (~/.keel/sessions).
        if let Some(sessions) = keel_core::harnesses::default_keel_sessions_dir() {
            picker = picker.set_directory(sessions);
        }
        picker.blocking_pick_file()
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some(file) = selected else {
        return Ok(None);
    };
    let path = file.into_path().map_err(|error| error.to_string())?;
    // Opening a journal that already has a thread continues that thread.
    if let Ok(canonical) = path.canonicalize() {
        for summary in keel_core::sessions::list_sessions(&state.data_dir) {
            let Ok(mut existing) = load_session(&state.data_dir, &summary.id) else {
                continue;
            };
            let same = existing
                .keel_session_log
                .as_ref()
                .and_then(|log| log.canonicalize().ok())
                .is_some_and(|log| log == canonical);
            if same {
                if keel_core::harnesses::sync_keel_journal(&mut existing).unwrap_or(0) > 0 {
                    save_session(&state.data_dir, &existing).map_err(|e| e.to_string())?;
                }
                return Ok(Some(existing));
            }
        }
    }
    let session = keel_core::harnesses::chat_session_from_keel_journal(&path, &root)
        .map_err(|error| error.to_string())?;
    save_session(&state.data_dir, &session).map_err(|error| error.to_string())?;
    Ok(Some(session))
}

fn session_keel_log(session: &ChatSession) -> Result<PathBuf, String> {
    keel_core::harnesses::require_code_session_journal(session).map_err(|e| e.to_string())
}

/// Reveal the Code session's Keel CLI journal in the system file manager.
#[tauri::command]
pub async fn reveal_keel_session_log(
    app: AppHandle,
    state: State<'_, AppState>,
    session_id: String,
) -> Result<String, String> {
    let session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let path = session_keel_log(&session)?;
    let folder = path
        .parent()
        .ok_or_else(|| "Journal path has no parent folder".to_string())?;
    crate::productivity::open_with_desktop(&app, &folder.to_string_lossy())?;
    Ok(path.to_string_lossy().into_owned())
}

/// Copy the validated Keel CLI journal into `~/.keel/sessions` under a safe name.
#[tauri::command]
pub async fn export_keel_session_log(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<String, String> {
    let session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let log = session_keel_log(&session)?;
    let exported = keel_core::harnesses::export_keel_session_log(&log, &session.id, &session.title)
        .map_err(|e| e.to_string())?;
    Ok(exported.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn load_session_cmd(
    state: State<'_, AppState>,
    id: String,
) -> Result<ChatSession, String> {
    let mut session = load_session(&state.data_dir, &id).map_err(|e| e.to_string())?;
    // Show turns a terminal added to this thread's Keel journal. Skip while a
    // reply is running so the live draft is never overwritten.
    if let (Ok(_guard), Ok(_chat)) = (state.turn_lock.try_lock(), state.keelbot.hold_chat(&id)) {
        if keel_core::harnesses::sync_keel_journal(&mut session).unwrap_or(0) > 0 {
            save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
        }
    }
    Ok(session)
}

#[tauri::command]
pub async fn delete_session_cmd(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<SessionSummary>, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before changing this thread")?;
    let _chat = state.keelbot.hold_chat(&id).map_err(|e| e.to_string())?;
    delete_session(&state.data_dir, &id).map_err(|e| e.to_string())?;
    Ok(list_sessions(&state.data_dir))
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelFallbackNotice {
    pub from_id: String,
    pub from_name: String,
    pub to_id: String,
    pub to_name: String,
    pub reason: String,
}

async fn clear_managed_llama_path(state: &AppState) {
    let mut cfg = state.config.lock().await;
    if cfg
        .llama_server_path
        .as_deref()
        .is_some_and(|p| keel_core::setup::is_managed_runtime_path(&state.data_dir, Path::new(p)))
    {
        cfg.llama_server_path = None;
        let _ = save_config(&state.config_dir, &cfg);
    }
}

/// Ensures Keel's built-in local AI engine is available, automatically downloading
/// and verifying the pinned runner when missing on a supported platform.
async fn resolve_or_install_engine(app: &AppHandle, state: &AppState) -> Result<PathBuf, String> {
    let explicit_path = state.config.lock().await.llama_server_path.clone();

    if let Some(pb) =
        keel_core::setup::explicit_user_engine(&state.data_dir, explicit_path.as_deref())
    {
        if check_runner_starts(&pb).is_ok() {
            return Ok(pb);
        }
    }

    let found_external = find_llama_server(None).filter(|p| check_runner_starts(p).is_ok());
    if let Some(installed) = keel_core::setup::installed_runtime(&state.data_dir) {
        match check_runner_starts(&installed) {
            Ok(()) => {
                let chosen = match found_external {
                    Some(ref ext)
                        if runner_build_number(ext).unwrap_or(0)
                            > runner_build_number(&installed).unwrap_or(0) =>
                    {
                        ext.clone()
                    }
                    _ => installed,
                };
                clear_managed_llama_path(state).await;
                return Ok(chosen);
            }
            Err(error) => {
                let msg = error.to_string();
                if msg.contains("needs a system library") && found_external.is_none() {
                    return Err(msg);
                }
            }
        }
    }

    if let Some(found) = found_external {
        clear_managed_llama_path(state).await;
        return Ok(found);
    }

    let plan = keel_core::setup::plan(&state.data_dir, explicit_path.as_deref());
    if plan.runtime_asset.is_some() {
        let _download = state.download_lock.lock().await;
        if let Some(installed) = keel_core::setup::installed_runtime(&state.data_dir) {
            if check_runner_starts(&installed).is_ok() {
                clear_managed_llama_path(state).await;
                return Ok(installed);
            }
        }
        let installed = keel_core::setup::install_runtime(&state.data_dir, |prog| {
            let _ = app.emit("keel://download-progress", prog);
        })
        .await
        .map_err(|e| e.to_string())?;
        clear_managed_llama_path(state).await;
        return Ok(installed);
    }

    Err("Keel's built-in AI engine isn't available on this computer yet. You can connect Ollama or LM Studio in Models.".to_string())
}

async fn cached_advice(state: &AppState, model_bytes: u64) -> keel_core::hardware::ComputerAdvice {
    let cfg = state.config.lock().await.clone();
    let graphics_installed =
        keel_core::setup::installed_graphics_runtime(&state.data_dir).is_some();
    {
        let cache = state.placement_cache.lock().await;
        if let Some(hit) = cache.as_ref() {
            if hit.run_where == cfg.run_where
                && hit.graphics_share == cfg.graphics_share
                && hit.model_bytes == model_bytes
                && hit.graphics_installed == graphics_installed
            {
                return hit.advice.clone();
            }
        }
    }
    let devices = keel_core::setup::installed_graphics_runtime(&state.data_dir)
        .map(|bin| keel_core::hardware::probe_devices(&bin))
        .unwrap_or_default();
    let machine = keel_core::hardware::detect_machine();
    let mut advice = keel_core::hardware::advise(
        &machine,
        &cfg.run_where,
        &cfg.graphics_share,
        model_bytes,
        &devices,
    );
    advice.amd_npu_ready = keel_core::hardware::detect_amd_npu();
    *state.placement_cache.lock().await = Some(PlacementCache {
        run_where: cfg.run_where,
        graphics_share: cfg.graphics_share,
        model_bytes,
        graphics_installed,
        advice: advice.clone(),
    });
    advice
}

/// Picks the graphics build when that is the fast path, and the processor
/// build otherwise. A failed graphics install stays on the processor.
async fn prepare_launch_engine(app: &AppHandle, state: &AppState) -> Result<PathBuf, String> {
    let cfg = state.config.lock().await.clone();
    let machine = keel_core::hardware::detect_machine();
    let already = keel_core::setup::installed_graphics_runtime(&state.data_dir).is_some();
    let want = keel_core::hardware::should_prepare_graphics(
        &cfg.run_where,
        machine.graphics_chip(),
        already,
    );
    let path = if want {
        match prepare_graphics_engine(app, state).await {
            Ok(path) => path,
            Err(_) => resolve_or_install_engine(app, state).await?,
        }
    } else {
        resolve_or_install_engine(app, state).await?
    };
    Ok(path)
}

async fn prepare_graphics_engine(app: &AppHandle, state: &AppState) -> Result<PathBuf, String> {
    // An explicit engine set in Settings always wins over the bundled build,
    // except stale paths pointing into Keel's own managed runtime folder.
    let explicit = state.config.lock().await.llama_server_path.clone();
    let explicit_user =
        keel_core::setup::explicit_user_engine(&state.data_dir, explicit.as_deref());
    if let Some(ref path) = explicit_user {
        if check_runner_starts(path).is_ok() {
            return Ok(path.clone());
        }
    }
    let found_external = find_llama_server(None).filter(|p| {
        keel_core::hardware::graphics_library_present(p) && check_runner_starts(p).is_ok()
    });
    if let Some(path) = keel_core::setup::installed_graphics_runtime(&state.data_dir) {
        if check_runner_starts(&path).is_ok() {
            if let Some(ref ext) = found_external {
                if runner_build_number(ext).unwrap_or(0) > runner_build_number(&path).unwrap_or(0) {
                    return Ok(ext.clone());
                }
            }
            clear_managed_llama_path(state).await;
            return Ok(path);
        }
    }
    let explicit_user_str = explicit_user
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    if let Some(path) = keel_core::hardware::graphics_binary(explicit_user_str.as_deref()) {
        if check_runner_starts(&path).is_ok() {
            return Ok(path);
        }
    }
    if keel_core::setup::graphics_runtime_asset().is_none() {
        return Err("The graphics chip can't be used on this computer yet.".into());
    }
    let _download = state.download_lock.lock().await;
    if let Some(path) = keel_core::setup::installed_graphics_runtime(&state.data_dir) {
        if check_runner_starts(&path).is_ok() {
            clear_managed_llama_path(state).await;
            return Ok(path);
        }
    }
    let installed = keel_core::setup::install_graphics_runtime(&state.data_dir, |prog| {
        let _ = app.emit("keel://download-progress", prog);
    })
    .await
    .map_err(|error| error.to_string())?;
    clear_managed_llama_path(state).await;
    Ok(installed)
}

fn user_settings_bin<'a>(data_dir: &Path, configured: Option<&'a str>) -> Option<&'a str> {
    configured.filter(|bin| {
        let trimmed = bin.trim();
        !trimmed.is_empty()
            && !keel_core::setup::is_managed_runtime_path(data_dir, Path::new(trimmed))
    })
}

#[allow(clippy::too_many_arguments)]
fn launch_for<'a>(
    data_dir: &Path,
    model_id: &'a str,
    model_path: &'a Path,
    context_size: u32,
    bin: &'a str,
    advice: &'a keel_core::hardware::ComputerAdvice,
    cfg: &'a DesktopConfig,
    mmproj_path: Option<&'a Path>,
) -> ModelLaunch<'a> {
    ModelLaunch {
        model_id,
        model_path,
        context_size,
        custom_bin: Some(bin),
        offload_args: &advice.args,
        run_where: &cfg.run_where,
        graphics_share: &cfg.graphics_share,
        settings_bin: user_settings_bin(data_dir, cfg.llama_server_path.as_deref()),
        mmproj_path,
    }
}

/// Keeps the managed runner when the model and the graphics-or-processor choice
/// have not changed. The next message does not pay for another load.
/// Pack starts should call [`prepare_pack_vram`] first so a VRAM-hungry pack can
/// stop this keep-alive via `plan_pack_vram` / `should_stop_keep_alive_for_pack`.
async fn loaded_model_can_stay(state: &AppState) -> Option<RuntimeStatus> {
    let cfg = state.config.lock().await.clone();
    if cfg.external_base_url.is_some() {
        return None;
    }
    let models = list_models(&state.data_dir, &cfg.custom_model_paths);
    let model = models
        .iter()
        .find(|m| m.id == cfg.selected_model_id && m.installed && !m.damaged)?;
    let path = model.local_path.as_deref()?;
    let ctx = keel_core::setup::effective_context_size(
        model.context_size,
        cfg.context_window,
        keel_core::setup::system_ram_gb(),
    );
    let mmproj = keel_core::models::find_mmproj_for_model(Path::new(path));
    let mut rt = state.runtime.lock().await;
    if rt.still_loaded(
        &model.id,
        path,
        ctx,
        &cfg.run_where,
        &cfg.graphics_share,
        user_settings_bin(&state.data_dir, cfg.llama_server_path.as_deref()),
        mmproj.as_deref(),
    ) {
        Some(rt.status())
    } else {
        None
    }
}

async fn auto_start_local_model(
    app: &AppHandle,
    state: &AppState,
) -> Result<RuntimeStatus, String> {
    {
        let mut rt = state.runtime.lock().await;
        let current = rt.status();
        if current.state == "external" {
            return Ok(current);
        }
    }
    if let Some(status) = loaded_model_can_stay(state).await {
        return Ok(status);
    }
    let cfg_snapshot = state.config.lock().await.clone();
    let models = list_models(&state.data_dir, &cfg_snapshot.custom_model_paths);
    let failed = model_check::failed_model_ids(&state.data_dir);
    let preferred_id = if failed
        .iter()
        .any(|id| id == &cfg_snapshot.selected_model_id)
    {
        model_check::offered_model_id(&cfg_snapshot.selected_model_id, &failed)
    } else {
        cfg_snapshot.selected_model_id.clone()
    };
    let preferred = models.iter().find(|m| m.id == preferred_id).cloned();
    let mut pool: Vec<CatalogModel> = models
        .iter()
        .filter(|model| !failed.iter().any(|id| id == &model.id))
        .cloned()
        .collect();
    let pool_can_start = pool
        .iter()
        .any(|model| model.installed && !model.damaged && model.local_path.is_some());
    if !pool_can_start {
        pool.clone_from(&models);
    }
    let candidates = candidate_models_for_auto_start(&pool, &preferred_id);
    if candidates.is_empty() {
        if models.iter().any(|m| m.damaged) {
            return Err("Your downloaded model looks damaged. Open Models and click Repair to download a clean copy.".to_string());
        }
        return Err("Your AI isn't set up yet. Click Set up my AI to get started.".to_string());
    }

    // Starting next to a picture on a small computer would fail, and then a
    // lighter model would take this one's place for good.
    let wanted_mib = candidates[0].bytes / (1024 * 1024) + picture_setup::NEEDED_MIB;
    while state.images.is_drawing().await
        && keel_core::hardware::available_memory_mib() < wanted_mib
    {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }

    let engine = prepare_launch_engine(app, state).await?;
    let engine_str = engine.to_string_lossy().into_owned();
    let mut last_error: Option<String> = None;

    for cand in candidates {
        let Some(path_str) = cand.local_path.as_deref() else {
            continue;
        };
        let mut cfg_now = state.config.lock().await;
        let mut rt = state.runtime.lock().await;
        if rt.status().state == "external" {
            return Ok(rt.status());
        }
        let ram_gb = keel_core::setup::system_ram_gb();
        let ctx_size = keel_core::setup::effective_context_size(
            cand.context_size,
            cfg_now.context_window,
            ram_gb,
        );
        let mmproj = keel_core::models::find_mmproj_for_model(Path::new(path_str));
        let mmproj_bytes = mmproj
            .as_deref()
            .and_then(|p| std::fs::metadata(p).ok())
            .map(|m| m.len())
            .unwrap_or(0);
        let devices = rt.make_room(&engine).await;
        let advice = keel_core::hardware::advise(
            &keel_core::hardware::detect_machine(),
            &cfg_now.run_where,
            &cfg_now.graphics_share,
            cand.bytes.saturating_add(mmproj_bytes),
            &devices,
        );
        let started = rt
            .start_model(launch_for(
                &state.data_dir,
                &cand.id,
                Path::new(path_str),
                ctx_size,
                &engine_str,
                &advice,
                &cfg_now,
                mmproj.as_deref(),
            ))
            .await;
        match started {
            Ok(status) => {
                if cand.id != preferred_id {
                    if let Some(prev) = preferred
                        .as_ref()
                        .filter(|p| p.damaged || p.installed || p.local_path.is_some())
                    {
                        let reason = prev
                            .damage_reason
                            .clone()
                            .or_else(|| last_error.clone())
                            .unwrap_or_else(|| "couldn't start on this computer".to_string());
                        let _ = app.emit(
                            "keel://model-fallback",
                            ModelFallbackNotice {
                                from_id: prev.id.clone(),
                                from_name: prev.name.clone(),
                                to_id: cand.id.clone(),
                                to_name: cand.name.clone(),
                                reason,
                            },
                        );
                    }
                }
                cfg_now.selected_model_id = cand.id;
                cfg_now.external_base_url = None;
                cfg_now.external_model_name = None;
                let _ = keel_core::remote::clear_external_api_key(&state.data_dir);
                save_config(&state.config_dir, &cfg_now).map_err(|e| e.to_string())?;
                return Ok(status);
            }
            Err(error) => {
                let msg = error.to_string();
                if msg.contains("needs a system library") {
                    return Err(msg);
                }
                last_error = Some(msg);
            }
        }
    }

    Err(last_error.unwrap_or_else(|| {
        "None of your downloaded models could start on this computer. Try a lighter model in Models."
            .to_string()
    }))
}

#[tauri::command]
pub async fn start_model(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<RuntimeStatus, String> {
    let cfg_snapshot = state.config.lock().await.clone();
    let models = list_models(&state.data_dir, &cfg_snapshot.custom_model_paths);
    let model = models
        .into_iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| format!("Unknown model: {model_id}"))?;
    if model.damaged {
        return Err(format!(
            "{} looks damaged. Click Repair in Models to download a clean copy.",
            model.name
        ));
    }
    let path_str = model
        .local_path
        .ok_or_else(|| format!("{} isn't downloaded yet.", model.name))?;

    let engine = prepare_launch_engine(&app, &state).await?;
    let engine_str = engine.to_string_lossy().into_owned();
    let ram_gb = keel_core::setup::system_ram_gb();
    let ctx_size = keel_core::setup::effective_context_size(
        model.context_size,
        cfg_snapshot.context_window,
        ram_gb,
    );
    let mmproj = keel_core::models::find_mmproj_for_model(Path::new(&path_str));
    let mut cfg = state.config.lock().await;
    let mut rt = state.runtime.lock().await;
    let status = if rt.still_loaded(
        &model.id,
        &path_str,
        ctx_size,
        &cfg_snapshot.run_where,
        &cfg_snapshot.graphics_share,
        user_settings_bin(&state.data_dir, cfg_snapshot.llama_server_path.as_deref()),
        mmproj.as_deref(),
    ) {
        rt.status()
    } else {
        let mmproj_bytes = mmproj
            .as_deref()
            .and_then(|p| std::fs::metadata(p).ok())
            .map(|m| m.len())
            .unwrap_or(0);
        let devices = rt.make_room(&engine).await;
        let advice = keel_core::hardware::advise(
            &keel_core::hardware::detect_machine(),
            &cfg_snapshot.run_where,
            &cfg_snapshot.graphics_share,
            model.bytes.saturating_add(mmproj_bytes),
            &devices,
        );
        rt.start_model(launch_for(
            &state.data_dir,
            &model.id,
            Path::new(&path_str),
            ctx_size,
            &engine_str,
            &advice,
            &cfg_snapshot,
            mmproj.as_deref(),
        ))
        .await
        .map_err(|e| e.to_string())?
    };
    // It was measured with other memory taken.
    *state.placement_cache.lock().await = None;
    cfg.selected_model_id = model.id;
    cfg.external_base_url = None;
    cfg.external_model_name = None;
    let _ = keel_core::remote::clear_external_api_key(&state.data_dir);
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    Ok(status)
}

#[tauri::command]
pub async fn auto_start_model(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<RuntimeStatus, String> {
    auto_start_local_model(&app, &state).await
}

/// Phone messages and due schedules start the same local model a desktop
/// message would. Opening the app does not.
pub(crate) fn model_starter(app: AppHandle) -> keel_core::mobile_host::EnsureModel {
    Arc::new(move || {
        let app = app.clone();
        Box::pin(async move {
            let state = app.state::<AppState>();
            auto_start_local_model(&app, &state)
                .await
                .map(|_| ())
                .map_err(anyhow::Error::msg)
        })
    })
}

#[tauri::command]
pub async fn check_current_model(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ModelCheckReport, String> {
    let _turn = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish.".to_string())?;
    let mut status = state.runtime.lock().await.status();
    if !matches!(status.state.as_str(), "running" | "external") {
        status = auto_start_local_model(&app, &state).await?;
    }
    let model_id = status
        .active_model_id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| {
            "Your AI isn't ready yet. Start it in Models, then try the check again.".to_string()
        })?;
    // External endpoints may require the stored Bearer key; local keep-alive does not.
    let api_key = if status.state == "external" {
        keel_core::remote::load_external_api_key(&state.data_dir, &status.base_url)
    } else {
        None
    };
    let report =
        model_check::run_model_check_with_auth(&status.base_url, &model_id, api_key.as_deref())
            .await
            .map_err(|_| {
                "This model didn't answer the check. Make sure your AI is running and try again."
                    .to_string()
            })?;
    if report
        .items
        .iter()
        .all(|item| item.detail == "This question didn't finish.")
    {
        return Err(
            "This model didn't answer the check. Make sure your AI is running and try again."
                .into(),
        );
    }
    model_check::save_report(&state.data_dir, &report)
        .map_err(|_| "The check finished, but Keel couldn't save it.".to_string())?;
    Ok(report)
}

#[tauri::command]
pub async fn stop_runtime(state: State<'_, AppState>) -> Result<RuntimeStatus, String> {
    // Use the same lock order as start_model.
    let mut cfg = state.config.lock().await;
    let mut rt = state.runtime.lock().await;
    rt.stop().await;
    cfg.external_base_url = None;
    cfg.external_model_name = None;
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    keel_core::remote::clear_external_api_key(&state.data_dir).map_err(|e| e.to_string())?;
    Ok(rt.status())
}

/// Result of probing VRAM and optionally stopping keep-alive for a pack.
#[derive(Debug, Clone, Serialize)]
pub struct PackVramResult {
    /// `unloaded` | `already_free` | `processor_fallback`
    pub status: String,
    pub reason: String,
    pub capability_id: String,
    pub usable_free_mib: u64,
    pub runtime: RuntimeStatus,
}

fn fresh_vram_inventory(state: &AppState) -> keel_core::hardware::VramInventory {
    let devices = keel_core::setup::installed_graphics_runtime(&state.data_dir)
        .map(|bin| keel_core::hardware::probe_devices(&bin))
        .unwrap_or_default();
    let machine = keel_core::hardware::detect_machine();
    keel_core::hardware::inventory(&machine, &devices)
}

/// Probe current VRAM and stop keep-alive when a pack needs the graphics memory.
async fn prepare_pack_vram_for_manifest(
    state: &AppState,
    pack: keel_core::packs::PackManifest,
) -> Result<PackVramResult, String> {
    #[cfg(test)]
    PREPARE_PACK_VRAM_CALLS.fetch_add(1, Ordering::SeqCst);
    let inventory = fresh_vram_inventory(state);

    let mut rt = state.runtime.lock().await;
    let plan = keel_core::runtime::plan_pack_vram(&inventory, &pack, rt.loaded_launch());
    if plan.stop_keep_alive {
        // Same managed-runner stop as stop_runtime; leave external endpoint alone.
        rt.stop().await;
        drop(rt);
        *state.placement_cache.lock().await = None;
        let mut rt = state.runtime.lock().await;
        return Ok(PackVramResult {
            status: "unloaded".into(),
            reason: plan.reason,
            capability_id: pack.capability_id,
            usable_free_mib: inventory.usable_free_mib,
            runtime: rt.status(),
        });
    }
    let status = match plan.status {
        keel_core::runtime::PackVramStatus::Unloaded => "unloaded",
        keel_core::runtime::PackVramStatus::AlreadyFree => "already_free",
        keel_core::runtime::PackVramStatus::ProcessorFallback => "processor_fallback",
    };
    Ok(PackVramResult {
        status: status.to_string(),
        reason: plan.reason,
        capability_id: pack.capability_id,
        usable_free_mib: inventory.usable_free_mib,
        runtime: rt.status(),
    })
}

/// Probe current VRAM and stop keep-alive when a pack needs the graphics memory.
///
/// Returns `unloaded` when the managed runner was stopped, `already_free` when
/// the pack can use graphics without unloading, or `processor_fallback` when
/// the pack should run on the processor.
#[tauri::command]
pub async fn prepare_pack_vram(
    state: State<'_, AppState>,
    capability_id: String,
    min_vram_mib: u64,
    runner_kind: Option<String>,
) -> Result<PackVramResult, String> {
    let kind = match runner_kind.as_deref() {
        Some(raw) => keel_core::packs::parse_runner_kind(raw)?,
        None => keel_core::packs::RunnerKind::Text,
    };
    let pack = keel_core::packs::PackManifest::new(capability_id.trim(), min_vram_mib, kind);
    prepare_pack_vram_for_manifest(&state, pack).await
}

/// List capability packs with on-disk install status under the data directory.
#[tauri::command]
pub async fn list_capability_packs(
    state: State<'_, AppState>,
) -> Result<Vec<keel_core::packs::CapabilityPack>, String> {
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || keel_core::packs::list_capability_packs(&data_dir))
        .await
        .map_err(|e| e.to_string())
}

/// Download a checksummed catalog pack into `{data_dir}/packs/<id>/`.
#[tauri::command]
pub async fn download_capability_pack(
    app: AppHandle,
    state: State<'_, AppState>,
    capability_id: String,
) -> Result<Vec<keel_core::packs::CapabilityPack>, String> {
    let _download = state
        .download_lock
        .try_lock()
        .map_err(|_| "Another download is running")?;
    let data_dir = state.data_dir.clone();
    let id = capability_id.trim().to_string();
    keel_core::packs::download_capability_pack(&data_dir, &id, |prog| {
        let _ = app.emit("keel://download-progress", prog);
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(keel_core::packs::list_capability_packs(&data_dir))
}

/// Remove an installed capability pack from disk.
#[tauri::command]
pub async fn remove_capability_pack(
    state: State<'_, AppState>,
    capability_id: String,
) -> Result<Vec<keel_core::packs::CapabilityPack>, String> {
    let _download = state
        .download_lock
        .try_lock()
        .map_err(|_| "Wait for the current download to finish before removing a pack")?;
    let data_dir = state.data_dir.clone();
    let id = capability_id.trim().to_string();
    tokio::task::spawn_blocking(move || {
        keel_core::packs::remove_capability_pack(&data_dir, &id).map_err(|e| e.to_string())?;
        Ok(keel_core::packs::list_capability_packs(&data_dir))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The real window of a connected external llama.cpp server (`/props` n_ctx),
/// asked once and kept for this app run. The runtime forgets it on restart,
/// so startup and the next send ask again; `None` when not external or the
/// server doesn't say (callers keep their fallback).
pub async fn remember_external_context_size(state: &AppState) -> Option<u32> {
    let status = state.runtime.lock().await.status();
    if status.state != "external" {
        return None;
    }
    if status.active_context_size.is_some() {
        return status.active_context_size;
    }
    let (url, model) = {
        let cfg = state.config.lock().await;
        (
            cfg.external_base_url.clone()?,
            cfg.external_model_name.clone(),
        )
    };
    let key = keel_core::remote::load_external_api_key(&state.data_dir, &url);
    let ctx =
        keel_core::runtime::probe_external_context_size(&url, key.as_deref(), model.as_deref())
            .await?;
    state.runtime.lock().await.set_external_context_size(ctx);
    Some(ctx)
}

#[tauri::command]
pub async fn set_external_endpoint(
    state: State<'_, AppState>,
    base_url: String,
    model_name: Option<String>,
    confirm_remote: Option<bool>,
    api_key: Option<String>,
) -> Result<RuntimeStatus, String> {
    let base_url = base_url.trim().trim_end_matches('/');
    keel_core::remote::validate_external_connect(base_url, confirm_remote.unwrap_or(false))
        .map_err(|e| e.to_string())?;
    let mut cfg = state.config.lock().await;
    let key_for_request = match api_key.as_deref().map(str::trim) {
        Some("") => None,
        Some(key) => Some(key.to_string()),
        None => keel_core::remote::load_external_api_key(&state.data_dir, base_url),
    };
    if key_for_request.is_some() {
        keel_core::remote::validate_external_key_transport(base_url).map_err(|e| e.to_string())?;
    }
    let probed = keel_core::runtime::probe_openai_models_details_with_auth(
        base_url,
        key_for_request.as_deref(),
    )
    .await
    .map_err(|_| {
        if keel_core::runtime::is_loopback_url(base_url) {
            format!(
                "Nothing answered at {base_url}. Make sure your AI app (Ollama, LM Studio, FastFlowLM, or a llama.cpp server) is running at that address, then try again."
            )
        } else {
            "Couldn't connect to that server. Check the address, API key, and that you confirmed a remote server."
                .to_string()
        }
    })?;
    let detected_backend = probed.backend.clone();
    let chosen = model_name
        .filter(|s| !s.trim().is_empty())
        .or_else(|| probed.ids.into_iter().next())
        .unwrap_or_else(|| "default".to_string());

    let mut rt = state.runtime.lock().await;
    let mut updated = cfg.clone();
    updated.external_base_url = Some(base_url.to_string());
    updated.external_model_name = Some(chosen.clone());
    let previous_url = cfg.external_base_url.as_deref().unwrap_or_default();
    let previous_key = keel_core::remote::load_external_api_key(&state.data_dir, previous_url);
    keel_core::remote::save_external_api_key(&state.data_dir, base_url, key_for_request.as_deref())
        .map_err(|e| e.to_string())?;
    if let Err(error) = save_config(&state.config_dir, &updated) {
        keel_core::remote::save_external_api_key(
            &state.data_dir,
            previous_url,
            previous_key.as_deref(),
        )
        .map_err(|restore| format!("{error}. Could not restore the previous API key: {restore}"))?;
        return Err(error.to_string());
    }
    *cfg = updated;
    rt.set_external_url(base_url, Some(chosen.clone()));
    rt.set_external_backend(detected_backend);
    // Ask the server (llama.cpp, Ollama, LM Studio, or FastFlowLM) for the window it really
    // runs the model with, instead of the 8K catalog fallback.
    let probed_ctx =
        keel_core::runtime::parse_fastflowlm_models_ctx(&probed.raw_json, Some(chosen.as_str()));
    let ctx = if probed_ctx.is_some() {
        probed_ctx
    } else {
        keel_core::runtime::probe_external_context_size(
            base_url,
            key_for_request.as_deref(),
            Some(chosen.as_str()),
        )
        .await
    };
    if let Some(ctx) = ctx {
        rt.set_external_context_size(ctx);
    }
    let status = rt.status();
    Ok(status)
}

/// Result of asking a connected provider whether it is reachable right now.
/// A failure is reported in `error` with `reachable: false` so the UI can show
/// the reason instead of an exception.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ExternalProviderHealth {
    pub base_url: String,
    pub reachable: bool,
    pub latency_ms: u64,
    pub models: Vec<String>,
    pub error: Option<String>,
}

/// Check the saved external endpoint with its stored key: one `/models` call,
/// timed. Nothing is written; the endpoint stays connected either way.
#[tauri::command]
pub async fn check_external_provider(
    state: State<'_, AppState>,
) -> Result<ExternalProviderHealth, String> {
    external_provider_health(&state).await
}

pub async fn external_provider_health(state: &AppState) -> Result<ExternalProviderHealth, String> {
    let cfg = state.config.lock().await.clone();
    let base_url = cfg
        .external_base_url
        .clone()
        .filter(|url| !url.trim().is_empty())
        .ok_or_else(|| "No external server is connected.".to_string())?;
    let key = keel_core::remote::load_external_api_key(&state.data_dir, &base_url);
    let started = std::time::Instant::now();
    let probe = keel_core::runtime::probe_openai_models_with_auth(&base_url, key.as_deref()).await;
    let latency_ms = started.elapsed().as_millis() as u64;
    state.runtime.lock().await.note_external_answer(
        &base_url,
        probe.is_err().then(|| CONNECTED_AI_UNREACHABLE.to_string()),
    );
    Ok(match probe {
        Ok(models) => ExternalProviderHealth {
            base_url,
            reachable: true,
            latency_ms,
            models,
            error: None,
        },
        Err(error) => ExternalProviderHealth {
            base_url,
            reachable: false,
            latency_ms,
            models: Vec::new(),
            error: Some(error.to_string()),
        },
    })
}

#[tauri::command]
pub async fn clear_external_endpoint(state: State<'_, AppState>) -> Result<RuntimeStatus, String> {
    stop_runtime(state).await
}

#[tauri::command]
pub async fn download_catalog_model(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<Vec<CatalogModel>, String> {
    let _download = state
        .download_lock
        .try_lock()
        .map_err(|_| "Another download is running")?;
    let cfg = state.config.lock().await.clone();
    let models = list_models(&state.data_dir, &cfg.custom_model_paths);
    let model = models
        .into_iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| format!("Unknown model: {model_id}"))?;
    let url = catalog_download_url(&model);
    let dest = models_dir(&state.data_dir).join(&model.file_name);
    if model.damaged && dest.is_file() {
        let _ = std::fs::remove_file(&dest);
    }

    // Remember the attempt before the first byte lands so a quit or a crash
    // resumes this model on the next launch.
    record_pending_download(&state.data_dir, &model.id).map_err(|e| e.to_string())?;
    let result = download_gguf(&url, &dest, model.sha256.as_deref(), &model.id, |prog| {
        let _ = app.emit("keel://download-progress", prog);
    })
    .await;

    match result {
        Ok(_) => {
            let _ = clear_pending_download(&state.data_dir, &model.id);
            Ok(list_models(&state.data_dir, &cfg.custom_model_paths))
        }
        // Keep the note: the partial file can be resumed, but only if we still
        // know which model it belongs to.
        Err(error) => Err(error.to_string()),
    }
}

fn emit_download_queue(app: &AppHandle, snapshot: &DownloadQueueSnapshot) {
    let _ = app.emit("keel://download-queue-changed", snapshot);
}

async fn spawn_download_queue_worker(app: AppHandle) {
    let state = app.state::<AppState>();
    let mut running = state.download_queue.worker_running.lock().await;
    if *running {
        return;
    }
    *running = true;
    drop(running);

    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        loop {
            let next_id = {
                let mut running = state.download_queue.worker_running.lock().await;
                let mut q = state.download_queue.state.lock().await;
                let Some(id) = q.next_queued() else {
                    *running = false;
                    break;
                };
                q.mark_downloading(&id);
                let snap = q.snapshot();
                drop(q);
                drop(running);
                emit_download_queue(&app, &snap);
                id
            };

            let _download = state.download_lock.lock().await;
            let cfg = state.config.lock().await.clone();
            let models_now = list_models(&state.data_dir, &cfg.custom_model_paths);
            let Some(model) = models_now.into_iter().find(|m| m.id == next_id) else {
                let _ = remove_persisted_download(&state.data_dir, &next_id);
                let mut q = state.download_queue.state.lock().await;
                q.mark_completed(&next_id);
                emit_download_queue(&app, &q.snapshot());
                continue;
            };

            if model.installed && !model.damaged {
                let _ = remove_persisted_download(&state.data_dir, &next_id);
                let mut q = state.download_queue.state.lock().await;
                q.mark_completed(&next_id);
                emit_download_queue(&app, &q.snapshot());
                continue;
            }

            let url = catalog_download_url(&model);
            let dest = models_dir(&state.data_dir).join(&model.file_name);
            if model.damaged && dest.is_file() {
                let _ = std::fs::remove_file(&dest);
            }

            let (pause_tx, mut pause_rx) = watch::channel(false);
            {
                let mut slot = state.download_queue.active_pause.lock().await;
                *slot = Some(pause_tx);
            }
            // If pause or cancel arrived right before we installed the channel,
            // reflect it immediately.
            {
                let q = state.download_queue.state.lock().await;
                if q.is_paused() || !q.contains(&next_id) {
                    if let Some(tx) = state.download_queue.active_pause.lock().await.as_ref() {
                        let _ = tx.send(true);
                    }
                }
            }

            let model_id_for_cb = model.id.clone();
            let app_for_cb = app.clone();
            let queue_for_cb = Arc::clone(&state.download_queue);
            let result = download_with_pause(
                &url,
                &dest,
                model.sha256.as_deref(),
                &model_id_for_cb,
                Some(&mut pause_rx),
                |prog| {
                    if let Ok(mut q) = queue_for_cb.state.try_lock() {
                        q.update_progress(&prog.model_id, prog.downloaded_bytes, prog.total_bytes);
                    }
                    let _ = app_for_cb.emit("keel://download-progress", prog);
                },
            )
            .await;

            {
                let mut slot = state.download_queue.active_pause.lock().await;
                *slot = None;
            }

            match result {
                Ok(_) => {
                    let _ = remove_persisted_download(&state.data_dir, &next_id);
                    let mut q = state.download_queue.state.lock().await;
                    q.mark_completed(&next_id);
                    let snap = q.snapshot();
                    drop(q);
                    emit_download_queue(&app, &snap);
                    let _ = app.emit(
                        "keel://download-queue-finished",
                        serde_json::json!({
                            "model_id": next_id,
                            "name": model.name,
                        }),
                    );
                }
                Err(error) if error.is::<DownloadPaused>() => {
                    let mut q = state.download_queue.state.lock().await;
                    let still_present = q.contains(&next_id);
                    if still_present {
                        if q.is_paused() {
                            q.mark_paused(&next_id);
                        } else {
                            q.requeue(&next_id);
                        }
                    }
                    let snap = q.snapshot();
                    drop(q);
                    if !still_present {
                        let _ =
                            std::fs::remove_file(keel_core::models::partial_download_path(&dest));
                    }
                    emit_download_queue(&app, &snap);
                }
                Err(error) => {
                    let mut q = state.download_queue.state.lock().await;
                    if q.contains(&next_id) {
                        q.mark_failed(&next_id, error.to_string());
                    }
                    let snap = q.snapshot();
                    drop(q);
                    emit_download_queue(&app, &snap);
                }
            }
        }
    });
}

#[tauri::command]
pub async fn get_download_queue(
    state: State<'_, AppState>,
) -> Result<DownloadQueueSnapshot, String> {
    Ok(state.download_queue.state.lock().await.snapshot())
}

#[tauri::command]
pub async fn enqueue_model_download(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<DownloadQueueSnapshot, String> {
    let cfg = state.config.lock().await.clone();
    let models = list_models(&state.data_dir, &cfg.custom_model_paths);
    let model = models
        .into_iter()
        .find(|m| m.id == model_id)
        .ok_or_else(|| format!("Unknown model: {model_id}"))?;
    if model.installed && !model.damaged {
        return Err(format!("{} is already downloaded.", model.name));
    }

    persist_enqueued_download(&state.data_dir, &model.id).map_err(|e| e.to_string())?;
    let snapshot = {
        let mut q = state.download_queue.state.lock().await;
        q.enqueue(&model.id, &model.name, Some(model.bytes));
        q.snapshot()
    };
    emit_download_queue(&app, &snapshot);
    spawn_download_queue_worker(app).await;
    Ok(snapshot)
}

#[tauri::command]
pub async fn cancel_model_download(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<DownloadQueueSnapshot, String> {
    let _ = remove_persisted_download(&state.data_dir, &model_id);
    let (snapshot, was_active) = {
        let mut q = state.download_queue.state.lock().await;
        let (_, was_active) = q.cancel(&model_id);
        (q.snapshot(), was_active)
    };
    if was_active {
        if let Some(tx) = state.download_queue.active_pause.lock().await.as_ref() {
            let _ = tx.send(true);
        }
    } else {
        let cfg = state.config.lock().await.clone();
        if let Some(model) = list_models(&state.data_dir, &cfg.custom_model_paths)
            .into_iter()
            .find(|m| m.id == model_id)
        {
            let dest = models_dir(&state.data_dir).join(&model.file_name);
            let _ = std::fs::remove_file(keel_core::models::partial_download_path(&dest));
        }
    }
    emit_download_queue(&app, &snapshot);
    Ok(snapshot)
}

#[tauri::command]
pub async fn pause_download_queue(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<DownloadQueueSnapshot, String> {
    let (snapshot, was_active) = {
        let mut q = state.download_queue.state.lock().await;
        let was_active = q.pause();
        (q.snapshot(), was_active)
    };
    if was_active {
        if let Some(tx) = state.download_queue.active_pause.lock().await.as_ref() {
            let _ = tx.send(true);
        }
    }
    emit_download_queue(&app, &snapshot);
    Ok(snapshot)
}

#[tauri::command]
pub async fn resume_download_queue(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<DownloadQueueSnapshot, String> {
    let snapshot = {
        let mut q = state.download_queue.state.lock().await;
        q.resume();
        q.snapshot()
    };
    emit_download_queue(&app, &snapshot);
    spawn_download_queue_worker(app).await;
    Ok(snapshot)
}

#[tauri::command]
pub async fn prioritize_model_download(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<DownloadQueueSnapshot, String> {
    let snapshot = {
        let mut q = state.download_queue.state.lock().await;
        q.prioritize(&model_id);
        q.snapshot()
    };
    emit_download_queue(&app, &snapshot);
    Ok(snapshot)
}

/// Pick up catalog downloads that a quit or a crash interrupted. Runs once at
/// startup; models that finished are cleared, and remaining ones are hydrated
/// into the background download queue so they resume sequentially.
pub async fn resume_interrupted_downloads(app: AppHandle) -> Vec<String> {
    let state = app.state::<AppState>();
    let cfg = state.config.lock().await.clone();
    let models_now = list_models(&state.data_dir, &cfg.custom_model_paths);
    let enqueued = {
        let mut q = state.download_queue.state.lock().await;
        let ids = hydrate_queue_from_disk(&state.data_dir, &mut q, |id| {
            models_now
                .iter()
                .find(|m| m.id == id)
                .map(|m| (m.name.clone(), Some(m.bytes), m.installed && !m.damaged))
        });
        if !ids.is_empty() {
            emit_download_queue(&app, &q.snapshot());
        }
        ids
    };
    if !enqueued.is_empty() {
        spawn_download_queue_worker(app).await;
    }
    enqueued
}

#[tauri::command]
pub async fn delete_model(
    state: State<'_, AppState>,
    model_id: String,
) -> Result<Vec<CatalogModel>, String> {
    let _download = state
        .download_lock
        .try_lock()
        .map_err(|_| "Wait for the current download to finish before removing a model")?;
    let _turn = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before removing a model")?;
    let mut cfg = state.config.lock().await;
    let mut rt = state.runtime.lock().await;
    if rt.active_model_id.as_deref() == Some(model_id.as_str()) && rt.is_managed() {
        rt.stop().await;
    }
    delete_model_file(&state.data_dir, &model_id, &mut cfg.custom_model_paths)
        .map_err(|e| e.to_string())?;
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    Ok(list_models(&state.data_dir, &cfg.custom_model_paths))
}

#[tauri::command]
pub async fn pick_model_file(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    tokio::task::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Choose a local AI model file")
            .add_filter("Local AI models", &["gguf"])
            .blocking_pick_file()
            .map(|selection| {
                selection
                    .into_path()
                    .map(|path| path.to_string_lossy().into_owned())
                    .map_err(|error| error.to_string())
            })
            .transpose()
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Pick a local audio clip for Settings → Try STT (no download).
#[tauri::command]
pub async fn pick_audio_file(app: AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    tokio::task::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Choose a local audio clip for speech-to-text")
            .add_filter("Audio", &["wav", "mp3", "flac", "ogg", "m4a"])
            .blocking_pick_file()
            .map(|selection| {
                selection
                    .into_path()
                    .map(|path| path.to_string_lossy().into_owned())
                    .map_err(|error| error.to_string())
            })
            .transpose()
    })
    .await
    .map_err(|error| error.to_string())?
}

/// Nothing can check such a file later, so a cancelled download is not kept to continue from.
async fn download_from_link(
    url: &str,
    folder: &Path,
    mut cancelled: watch::Receiver<bool>,
    on_progress: impl FnMut(keel_core::models::DownloadProgress),
) -> anyhow::Result<()> {
    let mut also_cancelled = cancelled.clone();
    let (_repo, _rev, file_name, resolve_url) = tokio::select! {
        biased;
        Ok(_) = also_cancelled.wait_for(|stop| *stop) => anyhow::bail!("Download cancelled."),
        found = resolve_huggingface_input(url) => found?,
    };
    keel_core::models::ensure_non_catalog_filename(&file_name)?;
    fetch_or_clean_up(
        &resolve_url,
        &folder.join(&file_name),
        &mut cancelled,
        on_progress,
    )
    .await
}

async fn fetch_or_clean_up(
    url: &str,
    dest: &Path,
    cancelled: &mut watch::Receiver<bool>,
    on_progress: impl FnMut(keel_core::models::DownloadProgress),
) -> anyhow::Result<()> {
    let file_name = dest.file_name().unwrap_or_default().to_string_lossy();
    let id = format!("local:{file_name}");
    let result = download_with_pause(url, dest, None, &id, Some(cancelled), on_progress).await;
    match result {
        Err(error) if error.is::<DownloadPaused>() => {
            let _ = std::fs::remove_file(keel_core::models::partial_download_path(dest));
            anyhow::bail!("Download cancelled.")
        }
        other => other.map(|_| ()),
    }
}

/// True when there was a download from Discover or a link to cancel.
#[tauri::command]
pub async fn cancel_huggingface_download(state: State<'_, AppState>) -> Result<bool, String> {
    let slot = state.link_download_cancel.lock().await;
    Ok(slot
        .as_ref()
        .is_some_and(|cancel| cancel.send(true).is_ok()))
}

#[tauri::command]
pub async fn download_huggingface_gguf(
    app: AppHandle,
    state: State<'_, AppState>,
    url: String,
) -> Result<Vec<CatalogModel>, String> {
    let _download = state
        .download_lock
        .try_lock()
        .map_err(|_| "Another download is running")?;
    let (cancel, cancelled) = watch::channel(false);
    *state.link_download_cancel.lock().await = Some(cancel);
    let result = download_from_link(&url, &models_dir(&state.data_dir), cancelled, |prog| {
        let _ = app.emit("keel://download-progress", prog);
    })
    .await;
    *state.link_download_cancel.lock().await = None;
    result.map_err(|e| e.to_string())?;

    let cfg = state.config.lock().await;
    Ok(list_models(&state.data_dir, &cfg.custom_model_paths))
}

#[tauri::command]
pub async fn discover_models_cmd(
    query: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<DiscoveredModel>, String> {
    discover_huggingface_models(query.as_deref(), limit.unwrap_or(24))
        .await
        .map_err(|e| e.to_string())
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanModelsResult {
    pub folder: String,
    pub added_ids: Vec<String>,
    pub models: Vec<CatalogModel>,
}

/// Keeps the chosen model chosen when its file moves to another list entry.
fn follow_relinked_model(
    cfg: &mut keel_core::sessions::DesktopConfig,
    before: &std::collections::HashMap<String, String>,
    new_id: &str,
) {
    let old = before.get(&cfg.selected_model_id);
    if old.is_some() && old == cfg.custom_model_paths.get(new_id) {
        cfg.selected_model_id = new_id.to_string();
    }
}

#[tauri::command]
pub async fn scan_user_models_folder(
    state: State<'_, AppState>,
) -> Result<ScanModelsResult, String> {
    let Some(folder) = default_user_models_dir() else {
        return Err("No ~/Models folder was found on this computer. Use Choose file or drop a .gguf file onto the window.".to_string());
    };
    let folder_for_scan = folder.clone();
    let paths = tokio::task::spawn_blocking(move || scan_local_ggufs_in_dir(&folder_for_scan, 2))
        .await
        .map_err(|e| e.to_string())?;

    let mut cfg = state.config.lock().await;
    // Earlier scans also listed voices and add-ons; take those off the list.
    let known = cfg.custom_model_paths.len();
    cfg.custom_model_paths
        .retain(|_, path| keel_core::models::not_a_chat_model(Path::new(path)).is_none());
    let cleaned = cfg.custom_model_paths.len() != known;
    let mut added_ids = Vec::new();
    for path in paths {
        let before = cfg.custom_model_paths.clone();
        let (id, changed) = link_model_file(&mut cfg.custom_model_paths, &path);
        if changed {
            follow_relinked_model(&mut cfg, &before, &id);
            added_ids.push(id);
        }
    }
    if cleaned || !added_ids.is_empty() {
        save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    }
    Ok(ScanModelsResult {
        folder: folder.to_string_lossy().to_string(),
        added_ids,
        models: list_models(&state.data_dir, &cfg.custom_model_paths),
    })
}

#[tauri::command]
pub async fn import_local_gguf(
    state: State<'_, AppState>,
    path: String,
) -> Result<Vec<CatalogModel>, String> {
    let pb = PathBuf::from(path.trim());
    if !pb.is_file() {
        return Err("That file could not be found.".to_string());
    }
    keel_core::models::validate_gguf_file(&pb, None)?;
    if let Some(reason) = keel_core::models::not_a_chat_model(&pb) {
        return Err(reason.to_string());
    }

    let mut cfg = state.config.lock().await;
    let before = cfg.custom_model_paths.clone();
    let (id, _) = link_model_file(&mut cfg.custom_model_paths, &pb);
    follow_relinked_model(&mut cfg, &before, &id);
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    Ok(list_models(&state.data_dir, &cfg.custom_model_paths))
}

#[derive(Debug, Deserialize)]
pub struct SendMessageInput {
    pub session_id: String,
    pub prompt: String,
    pub enable_thinking: bool,
    #[serde(default)]
    pub attachments: Vec<keel_core::documents::Document>,
    #[serde(default)]
    pub selected_file: Option<String>,
    pub workspace_path: Option<String>,
}

#[tauri::command]
pub async fn send_message(
    app: AppHandle,
    state: State<'_, AppState>,
    input: SendMessageInput,
) -> Result<ChatSession, String> {
    let _turn_guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "A reply is already running. Stop it or wait for it to finish.")?;
    let _chat = state
        .keelbot
        .hold_chat(&input.session_id)
        .map_err(|e| e.to_string())?;
    let mut session =
        load_session(&state.data_dir, &input.session_id).map_err(|e| e.to_string())?;
    if let Some(path) = input
        .workspace_path
        .as_deref()
        .filter(|_| session.app_preset != AppPreset::Chat)
    {
        let root = validate_workspace_root(Path::new(path)).map_err(|error| error.to_string())?;
        let root = root.to_string_lossy();
        if session
            .workspace_path
            .as_deref()
            .is_some_and(|old| old != root)
            && (!session.messages.is_empty() || !session.staged_edits.is_empty())
        {
            return Err("Open a new thread to work in a different folder".into());
        }
        session.workspace_path = Some(root.into_owned());
    }

    if input.attachments.len() > 8
        || input
            .attachments
            .iter()
            .any(|d| d.text.chars().count() > keel_core::documents::MAX_TEXT_CHARS)
    {
        return Err("Attach up to 8 documents per message".into());
    }
    if input.prompt.chars().count() > 20000 {
        return Err("This message is too long. Attach the text as a document instead, or keep the message under 20,000 characters.".into());
    }
    if input.prompt.trim().is_empty() {
        return Err("Write a message first".to_string());
    }
    let cfg = {
        let mut cfg = state.config.lock().await;
        if keel_core::context::remember_requested(&mut cfg, &input.prompt)
            .map_err(|e| e.to_string())?
        {
            save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
            let _ = app.emit("keel://preference-saved", cfg.personal_context.clone());
        }
        cfg.clone()
    };
    let mut rt_status = state.runtime.lock().await.status();
    if rt_status.active_context_size.is_none() {
        rt_status.active_context_size = remember_external_context_size(&state).await;
    }
    // A chat that reads an account must stay on the engine that seals it.
    let use_external_harness = cfg.harness_mode != "keel"
        && session.app_preset == AppPreset::Code
        && session.accounts.is_empty();
    let use_keel_cli = use_external_harness && cfg.harness_mode == "keel-cli";
    if session.app_preset != AppPreset::Chat && session.workspace_path.is_none() {
        return Err("Choose a workspace folder for Work or Code first".to_string());
    }
    if (!use_external_harness || use_keel_cli)
        && !matches!(rt_status.state.as_str(), "running" | "external")
    {
        if cfg.external_base_url.is_none() {
            rt_status = auto_start_local_model(&app, &state).await?;
        } else {
            return Err(CONNECTED_AI_UNREACHABLE.to_string());
        }
    }
    let cli_log = if use_keel_cli {
        if !input.attachments.is_empty() {
            return Err("Open the attachment's folder and refer to its filename, or use Work for attachments.".into());
        }
        if !session.messages.is_empty() && session.keel_session_log.is_none() {
            return Err("Start a new Code thread to use Keel Code (CLI). This thread belongs to the previous engine.".into());
        }
        if let Some(log) = &session.keel_session_log {
            let answered = session
                .messages
                .iter()
                .any(|m| m.role == "assistant" && m.status == "complete");
            if answered && !log.is_file() {
                return Err(format!(
                    "This thread's Keel journal is gone ({}), so Keel Code can't remember it. Start a new Code thread.",
                    log.display()
                ));
            }
        }
        // Turns typed in a terminal (`keel run --resume …`) since Desktop last ran.
        if keel_core::harnesses::sync_keel_journal(&mut session).unwrap_or(0) > 0 {
            save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
        }
        let log = session.keel_session_log.get_or_insert_with(|| {
            keel_core::harnesses::desktop_thread_journal(&session.id).unwrap_or_else(|| {
                state
                    .data_dir
                    .join("cli-sessions")
                    .join(format!("{}.jsonl", session.id))
            })
        });
        Some(log.clone())
    } else {
        None
    };

    if session.messages.is_empty() && !input.prompt.trim().is_empty() {
        let tidy = keel_core::sessions::tidy_chat_title(&input.prompt, 56);
        if !tidy.is_empty() {
            session.title = tidy;
        }
    }

    session.messages.push(UiMessage {
        id: uuid::Uuid::new_v4().to_string(),
        role: "user".to_string(),
        content: input.prompt.clone(),
        thinking: None,
        tool_calls: Vec::new(),
        attachments: input.attachments.clone(),
        status: "complete".into(),
    });
    session.updated_at = now_epoch();
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;

    if let Some(log) = cli_log {
        let profile = cfg.code_profile.clone();
        let options = KeelCliOptions {
            log: &log,
            profile: &profile,
            shadow: !cfg.auto_apply_edits,
        };
        return stream_keel_cli(&app, &state, session, &input.prompt, &rt_status, options).await;
    }

    // External harnesses are explicitly a Code capability; Chat never runs them.
    if use_external_harness {
        let ws = session.active_workspace().ok_or_else(|| {
            "Select a workspace folder before using an external CLI harness".to_string()
        })?;
        let harness_mode = cfg.harness_mode.clone();
        let prompt_owned = input.prompt.clone();
        let base_url = rt_status.base_url.clone();
        let model_id = rt_status.active_model_id.clone();
        let started = Instant::now();
        let handle = tokio::spawn(async move {
            run_external_harness(
                &harness_mode,
                &ws,
                &prompt_owned,
                Some(&base_url),
                model_id.as_deref(),
            )
            .await
        });
        {
            let mut abort_slot = state.active_abort.lock().await;
            *abort_slot = Some(handle.abort_handle());
        }
        let run_res = handle.await;
        {
            let mut abort_slot = state.active_abort.lock().await;
            *abort_slot = None;
        }
        let text = match run_res {
            Ok(Ok(text)) => text,
            Ok(Err(e)) => {
                session.messages.pop();
                let _ = save_session(&state.data_dir, &session);
                return Err(e.to_string());
            }
            Err(_) => {
                session.messages.pop();
                let _ = save_session(&state.data_dir, &session);
                return Err("Stopped external harness run.".to_string());
            }
        };

        session.messages.push(UiMessage {
            id: uuid::Uuid::new_v4().to_string(),
            role: "assistant".to_string(),
            content: text.clone(),
            thinking: None,
            tool_calls: Vec::new(),
            attachments: Vec::new(),
            status: "complete".into(),
        });
        session.updated_at = now_epoch();
        save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
        let _ = app.emit(
            "keel://agent-event",
            AgentEvent::TurnFinished {
                content: text,
                thinking: None,
                prompt_tokens: 0,
                completion_tokens: 0,
                context_tokens: 0,
                tokens_per_sec: 0.0,
                elapsed_secs: started.elapsed().as_secs_f64(),
            },
        );
        return Ok(session);
    }

    let mut base_url = rt_status.base_url.clone();
    let mut model_name = rt_status
        .active_model_id
        .clone()
        .unwrap_or_else(|| cfg.selected_model_id.clone());

    let ram_gb = keel_core::setup::system_ram_gb();
    let catalog = list_models(&state.data_dir, &cfg.custom_model_paths);
    let catalog_ctx = catalog.iter().find(|m| m.id == model_name).map(|m| {
        keel_core::setup::effective_context_size(m.context_size, cfg.context_window, ram_gb)
            as usize
    });
    // When our managed llama-server or an external server reports its real
    // window (the -c context, or `/props` n_ctx), always budget against that.
    // An off-catalog external model keeps the 8K fallback only when the server
    // never said; never a hard 8192 that ignores the Settings window.
    let reported_ctx = rt_status.active_context_size.map(|c| c as usize);
    let context_size = reported_ctx.or(catalog_ctx).unwrap_or_else(|| {
        keel_core::setup::effective_context_size(8192, cfg.context_window, ram_gb) as usize
    });

    let ws_path = if session.app_preset == AppPreset::Chat {
        None
    } else {
        session.active_workspace()
    };
    let ws_trusted = session
        .workspace_path
        .as_deref()
        .map(Path::new)
        .map(|p| cfg.is_mcp_workspace_trusted(p))
        .unwrap_or(false)
        || ws_path
            .as_deref()
            .map(|p| cfg.is_mcp_workspace_trusted(p))
            .unwrap_or(false);
    let loaded_mcp = load_mcp_configs_with_trust(&state.config_dir, ws_path.as_deref(), ws_trusted);
    let mcp_cfg = loaded_mcp.active.clone();
    let mcp_statuses = if session.app_preset == AppPreset::Chat {
        Vec::new()
    } else {
        cached_mcp_servers(&state, ws_path.as_deref(), ws_trusted, false).await
    };
    let mcp_tools: Vec<McpToolInfo> = mcp_statuses.into_iter().flat_map(|s| s.tools).collect();

    let project = session
        .project_id
        .as_deref()
        .map(|id| keel_core::projects::load_project(&state.data_dir, id))
        .transpose()
        .map_err(|e| e.to_string())?;
    let vision = true;
    let history = keel_core::context::history_for_turn_with_vision(
        &session,
        &cfg,
        project.as_ref(),
        context_size,
        vision,
    );

    let allowance_key = format!(
        "{}:{}",
        session.id,
        session.workspace_path.as_deref().unwrap_or("")
    );
    let mut allowed = state
        .always_allowed
        .lock()
        .await
        .get(&allowance_key)
        .cloned()
        .unwrap_or_default();
    // "Allow for this chat" from an earlier app run, kept with the thread.
    allowed.extend(session.remembered_allowances());

    let mut custom_instructions = keel_core::context::instructions(&cfg, project.as_ref());
    if let (Some(file), Some(root)) = (&input.selected_file, &ws_path) {
        keel_core::tools::confine_path(root, file).map_err(|e| e.to_string())?;
        custom_instructions.push_str(&format!("\n\nThe user currently has `{file}` selected in the workspace inspector. Use it as context when the request refers to this file, and inspect it before editing."));
    }

    let mut final_allowed = allowed.clone();
    let mut final_session = session.clone();

    for attempt in 0..2 {
        let external_api_key = if rt_status.state == "external" {
            keel_core::remote::load_external_api_key(&state.data_dir, &base_url)
        } else {
            None
        };
        let params = TurnParams {
            base_url: base_url.clone(),
            model_name: model_name.clone(),
            context_size,
            app_preset: session.app_preset,
            custom_instructions: custom_instructions.clone(),
            workspace_root: ws_path.clone(),
            auto_apply_edits: cfg.auto_apply_edits,
            enable_thinking: input.enable_thinking,
            history: history.clone(),
            waiting_edits: session.staged_edits.clone(),
            mcp_config: mcp_cfg.clone(),
            mcp_tools: mcp_tools.clone(),
            max_steps: 20,
            api_key: external_api_key,
            accounts: keel_core::accounts::AccountAccess::new(&state.data_dir, &session.accounts),
            allow_commands: true,
        };

        let mut recorder =
            keel_core::recording::TurnRecorder::new(&state.data_dir, session.clone())
                .map_err(|e| e.to_string())?;
        let mut recording_error: Option<String> = None;
        let mut emitted_any = false;
        let mut attempt_allowed = allowed.clone();
        let approvals_map = Arc::clone(&state.approvals);
        let app_for_emit = app.clone();
        let app_for_approval = app.clone();

        let handle = tokio::spawn(async move {
            let res = run_agent_turn(
                params,
                &mut attempt_allowed,
                |ev| {
                    if matches!(
                        ev,
                        AgentEvent::ContentDelta { .. }
                            | AgentEvent::ThinkingDelta { .. }
                            | AgentEvent::ToolCallStart { .. }
                            | AgentEvent::StagedEditAdded { .. }
                    ) {
                        emitted_any = true;
                    }
                    if let Err(error) = recorder.record(&ev) {
                        recording_error = Some(error.to_string());
                    }
                    if !matches!(ev, AgentEvent::ApprovalRequired { .. }) {
                        let _ = app_for_emit.emit("keel://agent-event", ev);
                    }
                },
                |req_id, tool, summary, arguments| {
                    let app = app_for_approval.clone();
                    let map = Arc::clone(&approvals_map);
                    async move {
                        let (tx, rx) = oneshot::channel();
                        map.lock().await.insert(req_id.clone(), tx);
                        let _ = app.emit(
                            "keel://agent-event",
                            AgentEvent::ApprovalRequired {
                                id: req_id,
                                tool,
                                summary,
                                arguments,
                            },
                        );
                        rx.await.unwrap_or(ApprovalDecision::Deny)
                    }
                },
            )
            .await;
            (res, emitted_any, recording_error, attempt_allowed, recorder)
        });

        {
            let mut abort_slot = state.active_abort.lock().await;
            *abort_slot = Some(handle.abort_handle());
        }

        let join_res = handle.await;
        {
            let mut abort_slot = state.active_abort.lock().await;
            *abort_slot = None;
        }

        let (turn_res, emitted_any, recording_error, updated_allowed, mut recorder) = match join_res
        {
            Ok(result) => result,
            Err(error) => {
                let mut restored =
                    load_session(&state.data_dir, &input.session_id).map_err(|e| e.to_string())?;
                if let Some(message) = restored
                    .messages
                    .last_mut()
                    .filter(|message| message.role == "assistant")
                {
                    message.status = if error.is_cancelled() {
                        "stopped"
                    } else {
                        "failed"
                    }
                    .into();
                    message.content.push_str(if error.is_cancelled() {
                        "\n\nReply stopped. Your partial answer and proposed edits have been kept."
                    } else {
                        "\n\nThis reply was interrupted. You can try again."
                    });
                }
                save_session(&state.data_dir, &restored).map_err(|e| e.to_string())?;
                state.approvals.lock().await.clear();
                return Ok(restored);
            }
        };

        let should_recover = attempt == 0
            && !emitted_any
            && cfg.external_base_url.is_none()
            && turn_res
                .as_ref()
                .err()
                .is_some_and(|e| e.downcast_ref::<EndpointUnreachable>().is_some());

        if should_recover {
            state.runtime.lock().await.stop().await;
            if let Ok(recovered) = auto_start_local_model(&app, &state).await {
                base_url = recovered.base_url;
                model_name = recovered
                    .active_model_id
                    .unwrap_or_else(|| cfg.selected_model_id.clone());
                allowed = updated_allowed;
                continue;
            }
        }

        let unreachable = turn_res
            .as_ref()
            .err()
            .is_some_and(|e| e.downcast_ref::<EndpointUnreachable>().is_some());
        let connected_is_gone = unreachable && rt_status.state == "external";
        if rt_status.state == "external" && (turn_res.is_ok() || unreachable) {
            state.runtime.lock().await.note_external_answer(
                &base_url,
                unreachable.then(|| CONNECTED_AI_UNREACHABLE.to_string()),
            );
        }
        if let Err(error) = &turn_res {
            let _ = if connected_is_gone {
                recorder.fail(CONNECTED_AI_UNREACHABLE)
            } else {
                recorder.fail(&error.to_string())
            };
        }
        if let Some(error) = recording_error {
            let _ = recorder.fail(&format!("Could not save part of this reply: {error}"));
        }
        final_allowed = updated_allowed;
        final_session = recorder.session;
        break;
    }

    state
        .always_allowed
        .lock()
        .await
        .insert(allowance_key, final_allowed.clone());
    state.approvals.lock().await.clear();
    session = final_session;
    // Never persist blanket shell approval across app restarts.
    let persisted_allowed: HashSet<String> = final_allowed
        .iter()
        .filter(|tool| !matches!(tool.as_str(), "run_shell" | "shell"))
        .cloned()
        .collect();
    session.remember_allowances(&persisted_allowed);
    session.updated_at = now_epoch();
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;

    Ok(session)
}

struct KeelCliOptions<'a> {
    log: &'a Path,
    profile: &'a str,
    shadow: bool,
}

async fn stream_keel_cli(
    app: &AppHandle,
    state: &AppState,
    session: ChatSession,
    prompt: &str,
    runtime: &RuntimeStatus,
    options: KeelCliOptions<'_>,
) -> Result<ChatSession, String> {
    let root = session
        .active_workspace()
        .ok_or("Choose a Code folder first")?;
    let model = runtime
        .active_model_id
        .as_deref()
        .ok_or("Load a model for Code first")?;
    let mut recorder = keel_core::recording::TurnRecorder::new(&state.data_dir, session)
        .map_err(|error| error.to_string())?;
    let (stop, receiver) = watch::channel(false);
    *state.active_cli_stop.lock().await = Some(stop);
    let mut recording_error = None;
    let started = Instant::now();
    let waits = WaitClock::default();
    let allowance_key = format!(
        "{}:{}",
        recorder.session.id,
        recorder.session.workspace_path.as_deref().unwrap_or("")
    );
    state
        .always_allowed
        .lock()
        .await
        .entry(allowance_key.clone())
        .or_default()
        .extend(recorder.session.remembered_allowances());
    let always_allowed = Arc::clone(&state.always_allowed);
    let approvals = Arc::clone(&state.approvals);
    let app_for_approval = app.clone();
    let mut emit = |event: AgentEvent| {
        if let Err(error) = recorder.record(&event) {
            recording_error = Some(error);
        }
        let _ = app.emit("keel://agent-event", event);
    };
    let mut approve = |id: String, tool: String, summary: String, arguments: serde_json::Value| {
        let always_allowed = Arc::clone(&always_allowed);
        let approvals = Arc::clone(&approvals);
        let app_for_approval = app_for_approval.clone();
        let allowance_key = allowance_key.clone();
        let waits = waits.clone();
        async move {
            if always_allowed
                .lock()
                .await
                .get(&allowance_key)
                .is_some_and(|allowed| allowed.contains(&tool))
            {
                return ApprovalDecision::AllowOnce;
            }
            let (sender, receiver) = oneshot::channel();
            approvals.lock().await.insert(id.clone(), sender);
            let _ = app_for_approval.emit(
                "keel://agent-event",
                AgentEvent::ApprovalRequired {
                    id,
                    tool: tool.clone(),
                    summary,
                    arguments,
                },
            );
            let decision = waits.time(receiver).await.unwrap_or(ApprovalDecision::Deny);
            if decision == ApprovalDecision::AllowAlways {
                always_allowed
                    .lock()
                    .await
                    .entry(allowance_key)
                    .or_default()
                    .insert(tool);
            }
            decision
        }
    };
    // Code mode speaks ACP to the CLI (`keel --acp`): live updates, permission
    // requests and a real session/cancel. A CLI from before ACP gets the older
    // `keel run --json` path for this turn.
    let max_context_tokens = runtime.active_context_size.map(|n| n as usize);
    let result = match run_keel_acp_turn(
        KeelAcpTurn {
            root: &root,
            log: options.log,
            prompt,
            base_url: &runtime.base_url,
            model,
            profile: Some(options.profile),
            max_context_tokens,
            shadow: options.shadow,
        },
        receiver.clone(),
        &mut emit,
        &mut approve,
    )
    .await
    {
        Err(error) if error.downcast_ref::<KeelAcpUnsupported>().is_some() => {
            emit(AgentEvent::Compacted {
                note: "This Keel CLI is older than ACP, so Code used `keel run --json` and the Code tool set setting was skipped. Update Keel CLI to get both.".into(),
            });
            run_keel_cli_turn(
                KeelCliTurn {
                    root: &root,
                    log: options.log,
                    prompt,
                    base_url: &runtime.base_url,
                    model,
                    max_context_tokens,
                    shadow: options.shadow,
                },
                receiver,
                &mut emit,
                &mut approve,
            )
            .await
        }
        other => other,
    };
    *state.active_cli_stop.lock().await = None;
    state.approvals.lock().await.clear();
    let allowed_now: HashSet<String> = state
        .always_allowed
        .lock()
        .await
        .get(&allowance_key)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|tool| !matches!(tool.as_str(), "run_shell" | "shell"))
        .collect();
    recorder.session.remember_allowances(&allowed_now);
    if let Some(error) = recording_error {
        recorder.fail(&format!("Could not save part of this reply: {error}"))
    } else {
        match result {
            Ok(Some(outcome)) => {
                let content = keel_cli_final_content(
                    outcome.answer,
                    recorder
                        .session
                        .messages
                        .last()
                        .map(|message| message.content.as_str())
                        .unwrap_or_default(),
                );
                let event = AgentEvent::TurnFinished {
                    content,
                    thinking: recorder
                        .session
                        .messages
                        .last()
                        .and_then(|message| message.thinking.clone()),
                    prompt_tokens: 0,
                    completion_tokens: 0,
                    context_tokens: outcome.context_tokens,
                    tokens_per_sec: 0.0,
                    elapsed_secs: waits.worked_since(started).as_secs_f64(),
                };
                let _ = app.emit("keel://agent-event", &event);
                recorder.record(&event)
            }
            Ok(None) => recorder.fail(
                "Code run stopped. Your partial answer and any approved changes have been kept.",
            ),
            Err(error) => recorder.fail(&code_run_failure_text(&error.to_string())),
        }
    }
    .map_err(|error| error.to_string())?;
    Ok(recorder.session)
}

/// Plain words for a failed Code run. When the model server stopped answering
/// (shut down, restarted, or not running), say so and point at Continue instead
/// of pasting the raw HTTP error and JSON body into the reply.
fn code_run_failure_text(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("step limit") {
        return "Keel used all its steps for this turn before finishing. \
                Press Continue to let it keep going from here."
            .to_string();
    }
    let server_gone = [
        "connection refused",
        "error sending request",
        "shutting down",
        "status code 502",
        "status code 503",
        "connection reset",
        "unexpected eof",
    ]
    .iter()
    .any(|needle| lower.contains(needle));
    if !server_gone {
        return format!("Could not finish this Code run: {error}");
    }
    let said = error
        .split("\"message\":\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(|message| format!(" (it said: {message})"))
        .unwrap_or_default();
    format!(
        "Your AI server stopped answering, so this Code run couldn't finish{said}. \
         Check that it is running, then press Continue to pick up where it left off."
    )
}

/// Small models sometimes end a Code run with an empty final message after
/// their tool steps. Keep what was streamed instead of blanking the reply.
fn keel_cli_final_content(answer: String, streamed: &str) -> String {
    if !answer.trim().is_empty() {
        answer.trim_end().to_string()
    } else if !streamed.trim().is_empty() {
        streamed.trim_end().to_string()
    } else {
        "Keel Code finished without a written answer. The steps above show what it did.".into()
    }
}

#[tauri::command]
pub async fn stop_generation(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(stop) = state.active_cli_stop.lock().await.as_ref() {
        let _ = stop.send(true);
    }
    if let Some(handle) = state.active_abort.lock().await.take() {
        handle.abort();
    }
    let mut map = state.approvals.lock().await;
    for (_, tx) in map.drain() {
        let _ = tx.send(ApprovalDecision::Deny);
    }
    Ok(())
}

#[tauri::command]
pub async fn respond_approval(
    state: State<'_, AppState>,
    id: String,
    decision: ApprovalDecision,
) -> Result<(), String> {
    if let Some(tx) = state.approvals.lock().await.remove(&id) {
        let _ = tx.send(decision);
    }
    Ok(())
}

#[tauri::command]
pub async fn apply_staged_edit_cmd(
    state: State<'_, AppState>,
    session_id: String,
    edit_id: String,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before changing this thread")?;
    let _chat = state
        .keelbot
        .hold_chat(&session_id)
        .map_err(|e| e.to_string())?;
    let mut session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let root = session
        .active_workspace()
        .ok_or_else(|| "No workspace folder selected".to_string())?;

    let edit = session
        .staged_edits
        .iter_mut()
        .find(|e| e.id == edit_id)
        .ok_or_else(|| "Staged edit not found".to_string())?;

    apply_staged_edit(&root, edit).map_err(|e| format!("{e:#}"))?;
    session.last_code_test = None;
    session.updated_at = now_epoch();
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

/// A waiting change and the folder it belongs to.
fn waiting_edit(
    data_dir: &Path,
    session_id: &str,
    edit_id: &str,
) -> Result<(PathBuf, keel_core::tools::StagedEdit), String> {
    let session = load_session(data_dir, session_id).map_err(|e| e.to_string())?;
    let root = session
        .active_workspace()
        .ok_or_else(|| "No workspace folder selected".to_string())?;
    let edit = session
        .staged_edits
        .into_iter()
        .find(|e| e.id == edit_id)
        .ok_or_else(|| "Staged edit not found".to_string())?;
    Ok((root, edit))
}

/// The Word file a waiting change would make, as Markdown for the preview.
#[tauri::command]
pub async fn preview_word_draft(
    state: State<'_, AppState>,
    session_id: String,
    edit_id: String,
) -> Result<String, String> {
    let (root, edit) = waiting_edit(&state.data_dir, &session_id, &edit_id)?;
    tokio::task::spawn_blocking(move || {
        // A new document is Markdown already, with its bold words and links.
        match &edit.new_content {
            Some(content) if edit.old_content.is_none() => Ok(content.clone()),
            _ => keel_core::word::to_markdown(&keel_core::tools::word_bytes(&root, &edit)?),
        }
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e: anyhow::Error| format!("{e:#}"))
}

/// The workbook a waiting change would make, for the preview.
#[tauri::command]
pub async fn preview_workbook_draft(
    state: State<'_, AppState>,
    session_id: String,
    edit_id: String,
) -> Result<Vec<keel_core::spreadsheets::PreviewSheet>, String> {
    let (root, edit) = waiting_edit(&state.data_dir, &session_id, &edit_id)?;
    tokio::task::spawn_blocking(move || {
        let made = keel_core::tools::workbook_bytes(&root, &edit)?;
        keel_core::spreadsheets::read_workbook(&made.bytes).map(keel_core::spreadsheets::preview)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e: anyhow::Error| format!("{e:#}"))
}

/// Forget "Allow for this chat": the next tool step asks again.
#[tauri::command]
pub async fn clear_chat_allowances(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before changing this thread")?;
    let _chat = state
        .keelbot
        .hold_chat(&session_id)
        .map_err(|e| e.to_string())?;
    let mut session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    session.remember_allowances(&Default::default());
    let prefix = format!("{session_id}:");
    state
        .always_allowed
        .lock()
        .await
        .retain(|key, _| !key.starts_with(&prefix));
    state.keelbot.clear_thread_allowances(&session_id);
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn undo_staged_edit_cmd(
    state: State<'_, AppState>,
    session_id: String,
    edit_id: String,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before changing this thread")?;
    let _chat = state
        .keelbot
        .hold_chat(&session_id)
        .map_err(|e| e.to_string())?;
    let mut session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let root = session
        .active_workspace()
        .ok_or_else(|| "No workspace folder selected".to_string())?;
    let edit = session
        .staged_edits
        .iter_mut()
        .find(|e| e.id == edit_id)
        .ok_or_else(|| "Staged edit not found".to_string())?;
    keel_core::tools::undo_applied_edit(&root, edit).map_err(|e| format!("{e:#}"))?;
    session.last_code_test = None;
    session.updated_at = now_epoch();
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn discard_staged_edit_cmd(
    state: State<'_, AppState>,
    session_id: String,
    edit_id: String,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before changing this thread")?;
    let _chat = state
        .keelbot
        .hold_chat(&session_id)
        .map_err(|e| e.to_string())?;
    let mut session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let edit = session
        .staged_edits
        .iter_mut()
        .find(|e| e.id == edit_id)
        .ok_or_else(|| "Staged edit not found".to_string())?;
    edit.status = StagedEditStatus::Discarded;
    session.updated_at = now_epoch();
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn apply_all_staged_edits(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before changing this thread")?;
    let _chat = state
        .keelbot
        .hold_chat(&session_id)
        .map_err(|e| e.to_string())?;
    let mut session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let root = session
        .active_workspace()
        .ok_or_else(|| "No workspace folder selected".to_string())?;

    let mut applied_any = false;
    let mut first_err: Option<String> = None;
    for edit in &mut session.staged_edits {
        if edit.status == StagedEditStatus::Pending {
            match apply_staged_edit(&root, edit) {
                Ok(()) => applied_any = true,
                Err(e) => {
                    first_err = Some(e.to_string());
                    break;
                }
            }
        }
    }
    if applied_any {
        session.last_code_test = None;
        session.updated_at = now_epoch();
        save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    }
    if let Some(err) = first_err {
        return Err(err);
    }
    Ok(session)
}

#[derive(Debug, Deserialize)]
pub struct CustomizeUpdate {
    pub auto_apply_edits: bool,
    pub harness_mode: String,
    pub llama_server_path: Option<String>,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub run_where: Option<String>,
    #[serde(default)]
    pub graphics_share: Option<String>,
    /// Code tool set for Keel CLI (`--profile`): minimal, standard or full.
    #[serde(default)]
    pub code_profile: Option<String>,
}

/// The Settings UI offers 0 (Auto) and 4K–128K. Keep every offered window as
/// chosen, only bounding out-of-range values to the UI's own limits.
fn canonical_context_window(ctx: u32) -> u32 {
    if ctx == 0 {
        0
    } else {
        ctx.clamp(2048, 131_072)
    }
}

#[tauri::command]
pub async fn save_customize_settings(
    state: State<'_, AppState>,
    update: CustomizeUpdate,
) -> Result<DesktopConfig, String> {
    let mut cfg = state.config.lock().await;
    cfg.auto_apply_edits = update.auto_apply_edits;
    // Settings saves on every change, so only an actual engine choice pins it.
    if cfg.harness_mode != update.harness_mode {
        cfg.harness_mode = update.harness_mode;
        cfg.harness_pinned = true;
    }
    cfg.llama_server_path = update.llama_server_path.filter(|s| !s.trim().is_empty());
    if let Some(ctx) = update.context_window {
        cfg.context_window = canonical_context_window(ctx);
    }
    if let Some(run_where) = update.run_where {
        cfg.run_where = keel_core::hardware::canonical_run_where(&run_where);
    }
    if let Some(graphics_share) = update.graphics_share {
        cfg.graphics_share = keel_core::hardware::canonical_graphics_share(&graphics_share);
    }
    if let Some(profile) = update.code_profile {
        if !keel_core::harnesses::KEEL_PROFILES.contains(&profile.as_str()) {
            return Err(format!("Unknown Code tool set: {profile}"));
        }
        cfg.code_profile = profile;
    }
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    Ok(cfg.clone())
}

fn default_mcp_enabled() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct McpServerInput {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default = "default_mcp_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub scope: McpScope,
    #[serde(default)]
    pub workspace_path: Option<String>,
}

async fn cached_mcp_servers(
    state: &State<'_, AppState>,
    workspace: Option<&Path>,
    ws_trusted: bool,
    force_refresh: bool,
) -> Vec<McpServerStatus> {
    let ws_key = workspace.map(|p| p.to_string_lossy().into_owned());
    if !force_refresh {
        let guard = state.mcp_cache.lock().await;
        if let Some(cache) = guard.as_ref() {
            if cache.workspace_key == ws_key && cache.trusted == ws_trusted {
                return cache.statuses.clone();
            }
        }
    }
    let loaded = load_mcp_configs_with_trust(&state.config_dir, workspace, ws_trusted);
    let statuses = inspect_mcp_servers_with_trust(&loaded, workspace).await;
    let mut guard = state.mcp_cache.lock().await;
    *guard = Some(McpCache {
        workspace_key: ws_key,
        trusted: ws_trusted,
        statuses: statuses.clone(),
    });
    statuses
}

async fn inspect_current_mcp(
    state: &State<'_, AppState>,
    workspace: Option<&Path>,
) -> Vec<McpServerStatus> {
    let ws_trusted = {
        let cfg = state.config.lock().await;
        workspace
            .map(|p| cfg.is_mcp_workspace_trusted(p))
            .unwrap_or(false)
    };
    cached_mcp_servers(state, workspace, ws_trusted, true).await
}

#[tauri::command]
pub async fn save_mcp_server(
    state: State<'_, AppState>,
    input: McpServerInput,
    workspace_path: Option<String>,
) -> Result<Vec<McpServerStatus>, String> {
    let name = input.name.trim().to_string();
    if name.is_empty() || input.command.trim().is_empty() {
        return Err("Server name and command are required".to_string());
    }
    let effective_ws = workspace_path
        .or(input.workspace_path)
        .filter(|s| !s.trim().is_empty());
    let server = McpServerConfig {
        command: input.command.trim().to_string(),
        args: input.args,
        env: input.env,
        enabled: input.enabled,
    };

    match input.scope {
        McpScope::Workspace => {
            let Some(ref ws_str) = effective_ws else {
                return Err("Pick a folder before saving a workspace MCP server.".to_string());
            };
            let ws_root = validate_workspace_root(Path::new(ws_str)).map_err(|e| e.to_string())?;
            let mut local = load_workspace_mcp_config(&ws_root);
            let had_other_entries = local.mcp_servers.keys().any(|k| k != &name);
            local.mcp_servers.insert(name, server);
            save_workspace_mcp_config(&ws_root, &local).map_err(|e| e.to_string())?;
            // Only auto-trust when this file had no other pre-existing unreviewed servers.
            if !had_other_entries {
                let mut cfg = state.config.lock().await;
                cfg.set_mcp_workspace_trusted(&ws_root, true);
                save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
            }
        }
        McpScope::Global => {
            let mut global = load_global_mcp_config(&state.config_dir);
            global.mcp_servers.insert(name, server);
            save_global_mcp_config(&state.config_dir, &global).map_err(|e| e.to_string())?;
        }
    }

    let ws = effective_ws.as_deref().map(Path::new);
    Ok(inspect_current_mcp(&state, ws).await)
}

#[tauri::command]
pub async fn remove_mcp_server(
    state: State<'_, AppState>,
    name: String,
    scope: Option<McpScope>,
    workspace_path: Option<String>,
) -> Result<Vec<McpServerStatus>, String> {
    let ws = workspace_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(Path::new);

    match scope {
        Some(McpScope::Workspace) => {
            let Some(ws_path) = ws else {
                return Err("Pick a folder to remove a workspace MCP server.".to_string());
            };
            let ws_root = validate_workspace_root(ws_path).map_err(|e| e.to_string())?;
            let mut local = load_workspace_mcp_config(&ws_root);
            local.mcp_servers.remove(&name);
            save_workspace_mcp_config(&ws_root, &local).map_err(|e| e.to_string())?;
        }
        Some(McpScope::Global) => {
            let mut global = load_global_mcp_config(&state.config_dir);
            global.mcp_servers.remove(&name);
            save_global_mcp_config(&state.config_dir, &global).map_err(|e| e.to_string())?;
        }
        None => {
            let mut removed = false;
            if let Some(ws_path) = ws {
                if let Ok(ws_root) = validate_workspace_root(ws_path) {
                    let mut local = load_workspace_mcp_config(&ws_root);
                    if local.mcp_servers.remove(&name).is_some() {
                        save_workspace_mcp_config(&ws_root, &local).map_err(|e| e.to_string())?;
                        removed = true;
                    }
                }
            }
            let mut global = load_global_mcp_config(&state.config_dir);
            if global.mcp_servers.remove(&name).is_some() || !removed {
                save_global_mcp_config(&state.config_dir, &global).map_err(|e| e.to_string())?;
            }
        }
    }

    Ok(inspect_current_mcp(&state, ws).await)
}

#[tauri::command]
pub async fn set_workspace_mcp_trust(
    state: State<'_, AppState>,
    workspace_path: String,
    trusted: bool,
) -> Result<Vec<McpServerStatus>, String> {
    let ws_root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    {
        let mut cfg = state.config.lock().await;
        cfg.set_mcp_workspace_trusted(&ws_root, trusted);
        save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    }
    Ok(inspect_current_mcp(&state, Some(&ws_root)).await)
}

#[tauri::command]
pub async fn toggle_mcp_server(
    state: State<'_, AppState>,
    name: String,
    scope: McpScope,
    enabled: bool,
    workspace_path: Option<String>,
) -> Result<Vec<McpServerStatus>, String> {
    let ws = workspace_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(Path::new);
    match scope {
        McpScope::Workspace => {
            let Some(ws_path) = ws else {
                return Err("Pick a folder to update a workspace MCP server.".to_string());
            };
            let ws_root = validate_workspace_root(ws_path).map_err(|e| e.to_string())?;
            let mut local = load_workspace_mcp_config(&ws_root);
            let entry = local
                .mcp_servers
                .get_mut(&name)
                .ok_or_else(|| format!("MCP server `{name}` not found in this folder"))?;
            entry.enabled = enabled;
            save_workspace_mcp_config(&ws_root, &local).map_err(|e| e.to_string())?;
        }
        McpScope::Global => {
            let mut global = load_global_mcp_config(&state.config_dir);
            let entry = global
                .mcp_servers
                .get_mut(&name)
                .ok_or_else(|| format!("MCP server `{name}` not found"))?;
            entry.enabled = enabled;
            save_global_mcp_config(&state.config_dir, &global).map_err(|e| e.to_string())?;
        }
    }
    Ok(inspect_current_mcp(&state, ws).await)
}

#[tauri::command]
pub async fn refresh_mcp_servers(
    state: State<'_, AppState>,
    workspace_path: Option<String>,
) -> Result<Vec<McpServerStatus>, String> {
    let ws = workspace_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(Path::new);
    Ok(inspect_current_mcp(&state, ws).await)
}

#[tauri::command]
pub async fn connect_image_server(
    state: State<'_, AppState>,
    endpoint: String,
) -> Result<Vec<String>, String> {
    let endpoint = keel_core::images::local_endpoint(&endpoint).map_err(|e| e.to_string())?;
    let checkpoints = keel_core::images::probe_checkpoints(&endpoint)
        .await
        .map_err(|e| format!("Could not connect. Start AUTOMATIC1111 or Forge with --api. {e}"))?;
    let mut cfg = state.config.lock().await;
    cfg.image_endpoint = Some(endpoint);
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    Ok(checkpoints)
}

#[tauri::command]
pub async fn disconnect_image_server(state: State<'_, AppState>) -> Result<(), String> {
    let mut cfg = state.config.lock().await;
    cfg.image_endpoint = None;
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn list_image_jobs(
    state: State<'_, AppState>,
) -> Result<Vec<keel_core::images::ImageJob>, String> {
    Ok(state.images.list().await)
}

#[tauri::command]
pub async fn start_image_job(
    app: AppHandle,
    state: State<'_, AppState>,
    workspace_path: String,
    mut request: keel_core::images::ImageRequest,
) -> Result<keel_core::images::ImageJob, String> {
    if request.backend == keel_core::images::ImageBackendKind::Keel {
        make_room_for_picture(&app, &state).await?;
    }
    {
        let cfg = state.config.lock().await;
        match request.backend {
            keel_core::images::ImageBackendKind::Keel => {}
            keel_core::images::ImageBackendKind::Server => {
                request.endpoint = cfg
                    .image_endpoint
                    .clone()
                    .ok_or("Connect an image server first")?;
            }
            keel_core::images::ImageBackendKind::StableDiffusionCpp => {
                if request
                    .sd_cli_path
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                {
                    request.sd_cli_path = cfg
                        .sd_cli_path
                        .clone()
                        .or_else(keel_core::images::detect_sd_cli_binary);
                }
                if request
                    .model_path
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                {
                    request.model_path = cfg.sd_model_path.clone();
                }
            }
        }
    }
    state
        .images
        .start(Path::new(&workspace_path), request, move |job| {
            let _ = app.emit("keel://image-job", job);
        })
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn configure_sd_cli_images(
    state: State<'_, AppState>,
    sd_cli_path: String,
    model_path: String,
) -> Result<(), String> {
    let cli = sd_cli_path.trim().to_string();
    let model = model_path.trim().to_string();
    if cli.is_empty() {
        return Err("Provide an sd-cli binary path or PATH name.".to_string());
    }
    let cli_p = Path::new(&cli);
    if (cli_p.is_absolute() || cli.contains('/') || cli.contains('\\')) && !cli_p.is_file() {
        return Err(format!("sd-cli binary '{cli}' was not found."));
    }
    if model.is_empty() || !Path::new(&model).is_file() {
        return Err(format!(
            "Image model '{model}' was not found on this computer."
        ));
    }
    let mut cfg = state.config.lock().await;
    cfg.sd_cli_path = Some(cli);
    cfg.sd_model_path = Some(model);
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn clear_sd_cli_images(state: State<'_, AppState>) -> Result<(), String> {
    let mut cfg = state.config.lock().await;
    cfg.sd_cli_path = None;
    cfg.sd_model_path = None;
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn detect_local_media_tools() -> Result<keel_core::images::LocalMediaTools, String> {
    Ok(keel_core::images::detect_local_media_tools())
}

#[tauri::command]
pub async fn cancel_image_job(
    state: State<'_, AppState>,
    id: String,
) -> Result<keel_core::images::ImageJob, String> {
    state.images.cancel(&id).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn read_workspace_png(
    workspace_path: String,
    rel_path: String,
) -> Result<String, String> {
    let root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    keel_core::images::read_workspace_png(&root, &rel_path).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn read_workspace_image(
    workspace_path: String,
    rel_path: String,
) -> Result<String, String> {
    let root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    keel_core::images::read_workspace_image(&root, &rel_path).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_video_jobs(
    state: State<'_, AppState>,
) -> Result<Vec<keel_core::video::VideoJob>, String> {
    Ok(state.videos.list().await)
}

#[tauri::command]
pub async fn start_video_job(
    app: AppHandle,
    state: State<'_, AppState>,
    workspace_path: String,
    request: keel_core::video::VideoRequest,
) -> Result<keel_core::video::VideoJob, String> {
    state
        .videos
        .start(Path::new(&workspace_path), request, move |job| {
            let _ = app.emit("keel://video-job", job);
        })
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn cancel_video_job(
    state: State<'_, AppState>,
    id: String,
) -> Result<keel_core::video::VideoJob, String> {
    state.videos.cancel(&id).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn read_workspace_video(
    workspace_path: String,
    rel_path: String,
) -> Result<String, String> {
    let root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    keel_core::video::read_workspace_video(&root, &rel_path).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn detect_video_tools(state: State<'_, AppState>) -> Result<serde_json::Value, String> {
    Ok(serde_json::json!({
        "ffmpeg": keel_core::video_setup::ffmpeg(&state.data_dir),
        "keel": videos().status(&state.data_dir),
    }))
}

#[tauri::command]
pub async fn install_videos(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ToolStatus, String> {
    install_tool(&app, &state, videos()).await
}

#[tauri::command]
pub async fn remove_videos(state: State<'_, AppState>) -> Result<ToolStatus, String> {
    let running = keel_core::video::VideoJobStatus::Running;
    if state
        .videos
        .list()
        .await
        .iter()
        .any(|j| j.status == running)
    {
        return Err("Wait for the video to finish first".into());
    }
    remove_tool(&state, videos())
}

#[tauri::command]
pub async fn generate_video_script(
    app: AppHandle,
    state: State<'_, AppState>,
    description: String,
    media_paths: Vec<String>,
    previous_lines: Vec<keel_core::video::VideoScriptLine>,
    change: Option<String>,
) -> Result<Vec<keel_core::video::VideoScene>, String> {
    let (system, user) = keel_core::video::build_video_script_prompt(
        &description,
        &media_paths,
        &previous_lines,
        change.as_deref(),
    )
    .map_err(|e| e.to_string())?;

    let cfg = state.config.lock().await.clone();
    let mut rt_status = state.runtime.lock().await.status();
    if !matches!(rt_status.state.as_str(), "running" | "external") {
        if cfg.external_base_url.is_none() {
            rt_status = auto_start_local_model(&app, &state).await?;
        } else {
            return Err("Choose a model in Models first so Keel can write the lines.".into());
        }
    }
    let base_url = rt_status.base_url.clone();
    let model_name = rt_status
        .active_model_id
        .clone()
        .or(cfg.external_model_name.clone())
        .ok_or_else(|| "Choose a model in Models first so Keel can write the lines.".to_string())?;
    let api_key = if rt_status.state == "external" {
        keel_core::remote::load_external_api_key(&state.data_dir, &base_url)
    } else {
        None
    };

    let limit = keel_core::video::script_reply_tokens(media_paths.len());
    let mut last_err = String::new();
    for _ in 0..2 {
        let reply = keel_core::agent::complete_plain_text(
            &base_url,
            &model_name,
            &system,
            &user,
            limit,
            api_key.as_deref(),
        )
        .await
        .map_err(|e| e.to_string())?;
        match keel_core::video::parse_video_script_reply(&reply, media_paths.len()) {
            Ok(lines) => {
                return Ok(keel_core::video::script_lines_to_scenes(
                    &lines,
                    &media_paths,
                ));
            }
            Err(err) => last_err = err.to_string(),
        }
    }
    Err(last_err)
}

#[tauri::command]
pub async fn build_photo_slides(
    workspace_path: String,
    request: keel_core::carousel::CarouselBuildRequest,
) -> Result<keel_core::carousel::CarouselDeckSummary, String> {
    let root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || keel_core::carousel::build_carousel_deck(&root, &request))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn list_photo_slides(
    workspace_path: String,
) -> Result<Vec<keel_core::carousel::CarouselDeckSummary>, String> {
    let root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || keel_core::carousel::list_workspace_carousels(&root))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn save_slide_pictures(
    workspace_path: String,
    rel_path: String,
    pictures: Vec<String>,
) -> Result<String, String> {
    let root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        keel_core::carousel::save_slide_pictures(&root, &rel_path, &pictures)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn read_photo_slides_html(
    workspace_path: String,
    rel_path: String,
) -> Result<String, String> {
    if !keel_core::carousel::is_valid_output_path(&rel_path) {
        return Err(
            "Photo Slides preview only opens relative .html files inside your folder.".into(),
        );
    }
    let root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    let target = keel_core::tools::confine_path(&root, &rel_path).map_err(|e| e.to_string())?;
    let meta = std::fs::metadata(&target).map_err(|e| e.to_string())?;
    if meta.len() > 32 * 1024 * 1024 {
        return Err("Photo Slides file is larger than the 32 MB preview limit.".into());
    }
    let bytes = std::fs::read(&target).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).to_string())
}

#[tauri::command]
pub async fn generate_photo_slides_text(
    app: AppHandle,
    state: State<'_, AppState>,
    description: String,
    photo_paths: Vec<String>,
    previous_slides: Vec<keel_core::carousel::CarouselTextSlide>,
    change: Option<String>,
) -> Result<Vec<keel_core::carousel::CarouselTextSlide>, String> {
    let (system, user) = keel_core::carousel::build_carousel_prompt(
        &description,
        &photo_paths,
        &previous_slides,
        change.as_deref(),
    )
    .map_err(|e| e.to_string())?;

    let cfg = state.config.lock().await.clone();
    let mut rt_status = state.runtime.lock().await.status();
    if !matches!(rt_status.state.as_str(), "running" | "external") {
        if cfg.external_base_url.is_none() {
            rt_status = auto_start_local_model(&app, &state).await?;
        } else {
            return Err("Choose a model in Models first so Keel can write the slide text.".into());
        }
    }
    let base_url = rt_status.base_url.clone();
    let model_name = rt_status
        .active_model_id
        .clone()
        .or(cfg.external_model_name.clone())
        .ok_or_else(|| {
            "Choose a model in Models first so Keel can write the slide text.".to_string()
        })?;
    let api_key = if rt_status.state == "external" {
        keel_core::remote::load_external_api_key(&state.data_dir, &base_url)
    } else {
        None
    };

    let limit = keel_core::carousel::reply_tokens(photo_paths.len());
    let mut last_err = String::new();
    for _ in 0..2 {
        let reply = keel_core::agent::complete_plain_text(
            &base_url,
            &model_name,
            &system,
            &user,
            limit,
            api_key.as_deref(),
        )
        .await
        .map_err(|e| e.to_string())?;
        match keel_core::carousel::parse_carousel_reply(&reply, photo_paths.len()) {
            Ok(slides) => return Ok(slides),
            Err(err) => last_err = err.to_string(),
        }
    }
    Err(last_err)
}

#[tauri::command]
pub async fn run_document_check(
    app: AppHandle,
    state: State<'_, AppState>,
    run_id: String,
    documents: Vec<keel_core::decide::CheckDocumentInput>,
    questions: Vec<keel_core::decide::CheckQuestion>,
) -> Result<Option<Vec<keel_core::decide::CheckDocumentResult>>, String> {
    if documents.is_empty() || documents.len() > keel_core::decide::MAX_DOCUMENTS {
        return Err(format!(
            "Add between 1 and {} documents to check.",
            keel_core::decide::MAX_DOCUMENTS
        ));
    }
    if questions.is_empty() || questions.len() > keel_core::decide::MAX_QUESTIONS {
        return Err(format!(
            "Add between 1 and {} questions.",
            keel_core::decide::MAX_QUESTIONS
        ));
    }
    for question in &questions {
        question.validate().map_err(|e| e.to_string())?;
    }

    let mut batch = state.document_check.begin(run_id.clone())?;
    let documents: Vec<_> = documents
        .into_iter()
        .map(keel_core::decide::CheckDocumentInput::into_readable)
        .collect();
    if documents.iter().all(Result::is_err) {
        return Ok(
            (!batch.is_stopped()).then(|| documents.into_iter().filter_map(Result::err).collect())
        );
    }
    let cfg = state.config.lock().await.clone();
    let mut rt_status = state.runtime.lock().await.status();
    if !matches!(rt_status.state.as_str(), "running" | "external") {
        if cfg.external_base_url.is_none() {
            rt_status = auto_start_local_model(&app, &state).await?;
        } else {
            return Err("Choose a model in Models first so Keel can check your documents.".into());
        }
    }
    let base_url = rt_status.base_url.clone();
    let model_name = rt_status
        .active_model_id
        .clone()
        .or(cfg.external_model_name.clone())
        .ok_or_else(|| {
            "Choose a model in Models first so Keel can check your documents.".to_string()
        })?;
    let api_key = if rt_status.state == "external" {
        keel_core::remote::load_external_api_key(&state.data_dir, &base_url)
    } else {
        None
    };

    let document_total = documents.len();
    let mut results = Vec::with_capacity(document_total);
    for (document_index, document) in documents.into_iter().enumerate() {
        let doc = match document {
            Ok(doc) => doc,
            Err(result) => {
                results.push(result);
                continue;
            }
        };
        let chunks =
            keel_core::decide::split_document_chunks(&doc.text, keel_core::decide::MAX_CHUNK_CHARS);
        let mut answers = Vec::with_capacity(questions.len());
        let mut doc_error = None;
        for (question_index, question) in questions.iter().enumerate() {
            if batch.is_stopped() {
                return Ok(None);
            }
            let _ = app.emit(
                "keel://document-check-progress",
                serde_json::json!({
                    "run_id": run_id,
                    "document_index": document_index + 1,
                    "document_total": document_total,
                    "question_index": question_index + 1,
                    "question_total": questions.len(),
                }),
            );
            let base_url = base_url.as_str();
            let model_name = model_name.as_str();
            let api_key = api_key.as_deref();
            let check = keel_core::decide::check_question(
                &doc.name,
                &chunks,
                question,
                |system, user| async move {
                    keel_core::agent::complete_plain_text(
                        base_url, model_name, &system, &user, 160, api_key,
                    )
                    .await
                },
            );
            match batch.request(check).await {
                Some(Ok(Some(answer))) => answers.push(answer),
                Some(Ok(None)) => {}
                Some(Err(err)) => {
                    doc_error = Some(err.to_string());
                    break;
                }
                None => return Ok(None),
            }
        }
        results.push(keel_core::decide::CheckDocumentResult {
            document_id: doc.id,
            document_name: doc.name,
            truncated: doc.truncated,
            answers,
            error: doc_error,
        });
    }
    Ok((!batch.is_stopped()).then_some(results))
}

#[tauri::command]
pub fn stop_document_check(state: State<'_, AppState>, run_id: String) -> bool {
    state.document_check.stop(&run_id)
}

#[tauri::command]
pub async fn export_document_check_csv(
    workspace_path: String,
    questions: Vec<keel_core::decide::CheckQuestion>,
    results: Vec<keel_core::decide::CheckDocumentResult>,
) -> Result<String, String> {
    let root = validate_workspace_root(Path::new(&workspace_path)).map_err(|e| e.to_string())?;
    keel_core::decide::save_csv(&root, &questions, &results).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_runtime_status(state: State<'_, AppState>) -> Result<RuntimeStatus, String> {
    Ok(state.runtime.lock().await.status())
}

#[tauri::command]
pub async fn create_code_worktree(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before creating an isolated checkout")?;
    let _chat = state
        .keelbot
        .hold_chat(&session_id)
        .map_err(|e| e.to_string())?;
    let mut session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    if session.app_preset != AppPreset::Code {
        return Err("Isolated checkouts are available in Code mode".to_string());
    }
    if session.code_checkout.is_some() {
        return Ok(session);
    }
    let folder = session
        .workspace_path
        .clone()
        .ok_or_else(|| "Choose a Git repository folder first".to_string())?;
    let destination = state.data_dir.join("worktrees").join(&session.id);
    let checkout = tokio::task::spawn_blocking(move || {
        keel_core::worktrees::CodeCheckout::create(Path::new(&folder), &destination)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    session.code_checkout = Some(checkout);
    session.applied_code_patch = None;
    session.last_code_test = None;
    session.updated_at = now_epoch();
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn review_code_worktree(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<keel_core::worktrees::CodePatch, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before reviewing changes")?;
    let session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let checkout = session
        .code_checkout
        .ok_or_else(|| "Start an isolated checkout first".to_string())?;
    tokio::task::spawn_blocking(move || checkout.review())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn run_code_test(
    state: State<'_, AppState>,
    session_id: String,
    command: String,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before running tests")?;
    let _chat = state
        .keelbot
        .hold_chat(&session_id)
        .map_err(|e| e.to_string())?;
    let mut session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let checkout = session
        .code_checkout
        .clone()
        .ok_or_else(|| "Start an isolated checkout first".to_string())?;
    let handle = tokio::spawn(async move {
        checkout
            .run_test_async(&command, keel_core::worktrees::DEFAULT_TEST_TIMEOUT)
            .await
    });
    *state.active_abort.lock().await = Some(handle.abort_handle());
    let joined = handle.await;
    *state.active_abort.lock().await = None;
    let result = match joined {
        Ok(res) => res.map_err(|e| e.to_string())?,
        Err(err) if err.is_cancelled() => return Err("Test run stopped.".to_string()),
        Err(err) => return Err(err.to_string()),
    };
    session.last_code_test = Some(result);
    session.updated_at = now_epoch();
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn apply_code_worktree(
    state: State<'_, AppState>,
    session_id: String,
    patch: keel_core::worktrees::CodePatch,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before applying changes")?;
    let _chat = state
        .keelbot
        .hold_chat(&session_id)
        .map_err(|e| e.to_string())?;
    let mut session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let checkout = session
        .code_checkout
        .clone()
        .ok_or_else(|| "Start an isolated checkout first".to_string())?;
    let patch_clone = patch.clone();
    tokio::task::spawn_blocking(move || checkout.apply(&patch_clone))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    session.applied_code_patch = Some(patch);
    session.updated_at = now_epoch();
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn undo_code_worktree(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before undoing changes")?;
    let _chat = state
        .keelbot
        .hold_chat(&session_id)
        .map_err(|e| e.to_string())?;
    let mut session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let checkout = session
        .code_checkout
        .clone()
        .ok_or_else(|| "No isolated checkout on this thread".to_string())?;
    let applied = session
        .applied_code_patch
        .clone()
        .ok_or_else(|| "No applied patch to undo".to_string())?;
    tokio::task::spawn_blocking(move || checkout.undo(&applied))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    session.applied_code_patch = None;
    session.updated_at = now_epoch();
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn remove_code_worktree(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before removing checkout")?;
    let _chat = state
        .keelbot
        .hold_chat(&session_id)
        .map_err(|e| e.to_string())?;
    let mut session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    if let Some(checkout) = session.code_checkout.take() {
        tokio::task::spawn_blocking(move || checkout.remove())
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
    }
    session.applied_code_patch = None;
    session.last_code_test = None;
    session.updated_at = now_epoch();
    save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn inspect_publish_status(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<keel_core::publish::PublishStatus, String> {
    let session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let folder = session
        .workspace_path
        .ok_or_else(|| "Choose a Git repository folder first".to_string())?;
    tokio::task::spawn_blocking(move || keel_core::publish::inspect_repo(Path::new(&folder)))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn publish_code_changes(
    state: State<'_, AppState>,
    session_id: String,
    mut plan: keel_core::publish::PublishPlan,
    test_passed: Option<bool>,
) -> Result<keel_core::publish::PublishResult, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before publishing")?;
    let session = load_session(&state.data_dir, &session_id).map_err(|e| e.to_string())?;
    let folder = session
        .workspace_path
        .ok_or_else(|| "Choose a Git repository folder first".to_string())?;
    // Enforce server-recorded test status rather than trusting a stale client flag.
    let effective_test_passed = match (&session.last_code_test, &session.code_checkout) {
        (Some(result), _) => Some(result.passed),
        (None, Some(_)) => None,
        (None, None) => test_passed,
    };
    if plan.files.is_empty() {
        if let Some(ref applied) = session.applied_code_patch {
            plan.files = applied.paths.clone();
        }
    }
    tokio::task::spawn_blocking(move || {
        keel_core::publish::publish_changes(Path::new(&folder), &plan, effective_test_passed)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

/// List STT/TTS packs. `installed` / `runner_path` reflect on-disk state under the data dir.
#[tauri::command]
pub async fn list_audio_packs(
    state: State<'_, AppState>,
) -> Result<Vec<AudioPackManifest>, String> {
    Ok(audio::list_audio_packs_resolved(&state.data_dir))
}

/// List recent STT transcripts / TTS wav copies under `{data_dir}/audio-artifacts/`.
#[tauri::command]
pub async fn list_audio_artifacts(
    state: State<'_, AppState>,
) -> Result<Vec<AudioArtifact>, String> {
    Ok(audio::list_audio_artifacts(&state.data_dir))
}

/// Remove all files under `{data_dir}/audio-artifacts/`.
#[tauri::command]
pub async fn clear_audio_artifacts(state: State<'_, AppState>) -> Result<(), String> {
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || {
        audio::clear_audio_artifacts(&data_dir).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Register a local binary/script as the pack runner and mark it installed.
#[tauri::command]
pub async fn register_audio_pack_runner(
    state: State<'_, AppState>,
    pack_id: String,
    command: String,
    args: Option<Vec<String>>,
) -> Result<AudioPackManifest, String> {
    let data_dir = state.data_dir.clone();
    let extra = args.unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        audio::register_audio_pack_runner(&data_dir, &pack_id, &command, &extra)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Register a Whisper.cpp runner (`-m <model> -f <audio>`) and mark the pack installed.
///
/// Requires an existing ggml model file on disk; does not download weights.
#[tauri::command]
pub async fn register_whisper_cpp_runner(
    state: State<'_, AppState>,
    pack_id: String,
    command: String,
    model: String,
    args: Option<Vec<String>>,
) -> Result<AudioPackManifest, String> {
    let data_dir = state.data_dir.clone();
    let extra = args.unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        audio::register_whisper_cpp_runner(&data_dir, &pack_id, &command, &model, &extra)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Register a Piper TTS runner (stdin text; `--model` / `-f`) and mark installed.
///
/// Requires an existing ONNX voice (+ sibling `.onnx.json`) on disk.
#[tauri::command]
pub async fn register_piper_runner(
    state: State<'_, AppState>,
    pack_id: String,
    command: String,
    model: String,
    args: Option<Vec<String>>,
) -> Result<AudioPackManifest, String> {
    let data_dir = state.data_dir.clone();
    let extra = args.unwrap_or_default();
    tokio::task::spawn_blocking(move || {
        audio::register_piper_runner(&data_dir, &pack_id, &command, &model, &extra)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Register a `0xShug0/audio.cpp` runner (VoxCPM2 / Qwen3-TTS / Ming-3.0 / Whisper) and mark installed.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn register_audio_cpp_runner(
    state: State<'_, AppState>,
    pack_id: String,
    command: String,
    model: String,
    family: String,
    backend: Option<String>,
    args: Option<Vec<String>>,
) -> Result<AudioPackManifest, String> {
    let data_dir = state.data_dir.clone();
    let extra = args.unwrap_or_default();
    let backend = backend.unwrap_or_else(|| "best".to_string());
    tokio::task::spawn_blocking(move || {
        audio::register_audio_cpp_runner(
            &data_dir, &pack_id, &command, &model, &family, &backend, &extra,
        )
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Download a checksum-pinned audio pack (refuses unpinned Whisper placeholders).
#[tauri::command]
pub async fn download_audio_pack(
    app: AppHandle,
    state: State<'_, AppState>,
    pack_id: String,
) -> Result<AudioPackManifest, String> {
    let _download = state
        .download_lock
        .try_lock()
        .map_err(|_| "Another download is running")?;
    let data_dir = state.data_dir.clone();
    let id = pack_id.trim().to_string();
    audio::download_audio_pack(&data_dir, &id, |prog| {
        let _ = app.emit("keel://download-progress", prog);
    })
    .await
    .map_err(|e| e.to_string())
}

/// Remove an installed audio pack directory.
#[tauri::command]
pub async fn remove_audio_pack(state: State<'_, AppState>, pack_id: String) -> Result<(), String> {
    let _download = state
        .download_lock
        .try_lock()
        .map_err(|_| "Wait for the current download to finish before removing a pack")?;
    let data_dir = state.data_dir.clone();
    let id = pack_id.trim().to_string();
    tokio::task::spawn_blocking(move || {
        audio::remove_audio_pack(&data_dir, &id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Prepare VRAM for an audio catalog pack (real keep-alive unload via [`prepare_pack_vram_for_manifest`]).
#[tauri::command]
pub async fn prepare_audio_pack_vram(
    state: State<'_, AppState>,
    pack_id: String,
) -> Result<PackVramResult, String> {
    let pack = audio::find_audio_pack(&pack_id)
        .ok_or_else(|| format!("Unknown audio pack id '{pack_id}'."))?;
    prepare_pack_vram_for_manifest(&state, pack.to_pack_manifest()).await
}

/// Resolve the runner once so scheduling and execution use the same pack.
async fn prepare_audio_runner(
    state: &AppState,
    capability: audio::AudioCapability,
) -> Result<(AudioPackManifest, audio::AudioRunnerConfig), String> {
    let data_dir = state.data_dir.clone();
    let (pack, runner) = tokio::task::spawn_blocking(move || {
        audio::resolve_audio_runner(&data_dir, capability).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    prepare_pack_vram_for_manifest(state, pack.to_pack_manifest()).await?;
    Ok((pack, runner))
}

async fn run_audio_stt_prepared(state: &AppState, audio_path: String) -> Result<String, String> {
    let (pack, runner) = prepare_audio_runner(state, audio::AudioCapability::Stt).await?;
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || {
        audio::run_stt_with_runner(&data_dir, Path::new(&audio_path), &pack, runner)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Use a new output file for each try so one run cannot reuse another run's WAV.
async fn run_audio_tts_prepared(
    state: &AppState,
    text: String,
    output_path: Option<String>,
) -> Result<String, String> {
    let (pack, runner) = prepare_audio_runner(state, audio::AudioCapability::Tts).await?;
    let data_dir = state.data_dir.clone();
    let resolved = output_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            data_dir
                .join("audio-try")
                .join(format!("{}.wav", uuid::Uuid::new_v4()))
        });
    let out_display = resolved.to_string_lossy().into_owned();
    tokio::task::spawn_blocking(move || {
        audio::run_tts_with_runner(&data_dir, &text, &resolved, &pack, runner)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    Ok(out_display)
}

/// Speech-to-text entry. Surfaces not-installed / missing-runner errors as strings.
///
/// Calls real [`prepare_pack_vram_for_manifest`] first so a VRAM-hungry STT pack
/// can unload keep-alive before the local runner starts.
#[tauri::command]
pub async fn run_audio_stt(
    state: State<'_, AppState>,
    audio_path: String,
) -> Result<String, String> {
    run_audio_stt_prepared(&state, audio_path).await
}

/// Text-to-speech entry. Surfaces not-installed / missing-runner errors as strings.
///
/// Calls real [`prepare_pack_vram_for_manifest`] first so a VRAM-hungry TTS pack
/// can unload keep-alive before the local runner starts.
///
/// Omit or blank `output_path` to write a new WAV under `{data_dir}/audio-try/`
/// (Settings → Try TTS). Returns the path used.
#[tauri::command]
pub async fn run_audio_tts(
    state: State<'_, AppState>,
    text: String,
    output_path: Option<String>,
) -> Result<String, String> {
    let confined = match output_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        Some(rel) => {
            let dir = state.data_dir.join("audio-try");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let target = keel_core::tools::confine_path(&dir, rel).map_err(|e| e.to_string())?;
            Some(target.to_string_lossy().into_owned())
        }
        None => None,
    };
    run_audio_tts_prepared(&state, text, confined).await
}

/// Downloads one of Keel's own tools. Cancelling is not an error: the returned
/// status then says it is not installed.
async fn install_tool(app: &AppHandle, state: &AppState, tool: Tool) -> Result<ToolStatus, String> {
    let _download = state
        .download_lock
        .try_lock()
        .map_err(|_| "Another download is running")?;
    let (cancel, cancelled) = watch::channel(false);
    *state.tool_download_cancel.lock().await = Some(cancel);
    let result = tool
        .install(&state.data_dir, cancelled, |progress| {
            let _ = app.emit("keel://download-progress", progress);
        })
        .await;
    *state.tool_download_cancel.lock().await = None;
    match result {
        Err(error) if !error.is::<DownloadPaused>() => Err(error.to_string()),
        _ => Ok(tool.status(&state.data_dir)),
    }
}

fn remove_tool(state: &AppState, tool: Tool) -> Result<ToolStatus, String> {
    let _download = state.download_lock.try_lock().map_err(|_| {
        format!(
            "Wait for the current download to finish before removing {}",
            tool.title
        )
    })?;
    tool.remove(&state.data_dir)
        .map_err(|error| error.to_string())?;
    Ok(tool.status(&state.data_dir))
}

#[tauri::command]
pub async fn cancel_tool_download(state: State<'_, AppState>) -> Result<(), String> {
    if let Some(cancel) = state.tool_download_cancel.lock().await.as_ref() {
        let _ = cancel.send(true);
    }
    Ok(())
}

#[tauri::command]
pub async fn voice_status(state: State<'_, AppState>) -> Result<ToolStatus, String> {
    Ok(voice().status(&state.data_dir))
}

#[tauri::command]
pub async fn install_voice(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ToolStatus, String> {
    install_tool(&app, &state, voice()).await
}

#[tauri::command]
pub async fn remove_voice(state: State<'_, AppState>) -> Result<ToolStatus, String> {
    remove_tool(&state, voice())
}

#[tauri::command]
pub async fn pictures_status(state: State<'_, AppState>) -> Result<ToolStatus, String> {
    Ok(pictures().status(&state.data_dir))
}

#[tauri::command]
pub async fn install_pictures(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ToolStatus, String> {
    install_tool(&app, &state, pictures()).await
}

#[tauri::command]
pub async fn remove_pictures(state: State<'_, AppState>) -> Result<ToolStatus, String> {
    let running = keel_core::images::ImageJobStatus::Running;
    if state
        .images
        .list()
        .await
        .iter()
        .any(|j| j.status == running)
    {
        return Err("Wait for the picture to finish first".into());
    }
    remove_tool(&state, pictures())
}

/// A picture and the chat model may not fit in memory together. The chat model
/// starts again by itself with the next message.
async fn make_room_for_picture(app: &AppHandle, state: &AppState) -> Result<(), String> {
    if state.runtime.lock().await.loaded_launch().is_none() {
        return Ok(());
    }
    let inventory = fresh_vram_inventory(state);
    let memory_mib = keel_core::hardware::available_memory_mib();
    let graphics_short =
        inventory.kind == "discrete" && !inventory.has_free(picture_setup::NEEDED_MIB);
    if memory_mib >= picture_setup::NEEDED_MIB && !graphics_short {
        return Ok(());
    }
    let busy = "Keel is answering, and there is not enough memory to draw at the same time. Try again when the answer is ready.";
    let _turn = state.turn_lock.try_lock().map_err(|_| busy)?;
    if state.keelbot.activity_counts().await.0 > 0 {
        return Err(busy.into());
    }
    state.runtime.lock().await.stop().await;
    *state.placement_cache.lock().await = None;
    // The screen must know, or the next message goes to a model that is gone.
    let _ = app.emit("keel://runtime-context", ());
    Ok(())
}

/// Transcribe a microphone clip recorded in the composer.
///
/// The frontend encodes 16 kHz mono PCM WAV; `keel_core::voice` re-validates it
/// before the clip is written under `{data_dir}/voice-clips/` and handed to the
/// same local STT path Settings → Try STT uses. The scratch clip is removed
/// after transcription, whether the runner succeeded or not.
#[tauri::command]
pub async fn transcribe_voice(
    state: State<'_, AppState>,
    audio_base64: String,
) -> Result<String, String> {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine;
    let bytes = STANDARD
        .decode(audio_base64.trim())
        .map_err(|_| "Voice clip could not be decoded.".to_string())?;
    let path = keel_core::voice::save_voice_clip(&state.data_dir, &bytes)
        .map_err(|error| error.to_string())?;
    let (data_dir, clip) = (state.data_dir.clone(), path.clone());
    let built_in = tokio::task::spawn_blocking(move || voice_setup::listen(&data_dir, &clip))
        .await
        .map_err(|error| error.to_string())?;
    let transcript = match built_in {
        Some(heard) => heard.map_err(|error| error.to_string()),
        // Voice is not set up: use the programs the user chose themselves.
        None => run_audio_stt_prepared(&state, path.to_string_lossy().into_owned()).await,
    };
    let _ = std::fs::remove_file(&path);
    transcript
}

/// Speak one reply and return a bounded data URL the webview can play. The WAV
/// of a program the user chose stays under `{data_dir}/audio-try/`; the one
/// from Keel's own voice is deleted.
#[tauri::command]
pub async fn speak_reply(state: State<'_, AppState>, text: String) -> Result<String, String> {
    let speech = keel_core::voice::speech_text(&text).map_err(|error| error.to_string())?;
    let output = state
        .data_dir
        .join("audio-try")
        .join(format!("read-aloud-{}.wav", uuid::Uuid::new_v4()));
    let (data_dir, words, wav) = (state.data_dir.clone(), speech.clone(), output.clone());
    let built_in = tokio::task::spawn_blocking(move || {
        let spoken = voice_setup::speak(&data_dir, &words, &wav)?;
        let audio = spoken.and_then(|()| keel_core::voice::wav_data_url(&wav));
        let _ = std::fs::remove_file(&wav);
        Some(audio)
    })
    .await
    .map_err(|error| error.to_string())?;
    if let Some(audio) = built_in {
        return audio.map_err(|error| error.to_string());
    }
    let path =
        run_audio_tts_prepared(&state, speech, Some(output.to_string_lossy().into_owned())).await?;
    keel_core::voice::wav_data_url(std::path::Path::new(&path)).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_mobile_host_status(
    state: State<'_, AppState>,
) -> Result<MobileHostStatus, String> {
    let guard = state.mobile_host.lock().await;
    if let Some(ref handle) = *guard {
        Ok(handle.status().await)
    } else {
        let port = state.config.lock().await.mobile_host_port;
        Ok(MobileHostStatus {
            phones: state.keelbot.phones().phones(),
            ..keel_core::mobile_host::stopped_status(port, None)
        })
    }
}

/// Opens the Keel Mobile port in the computer's firewall (ufw or firewalld)
/// behind one system password prompt, then returns the refreshed status.
#[tauri::command]
pub async fn allow_mobile_host_firewall(
    state: State<'_, AppState>,
) -> Result<MobileHostStatus, String> {
    let port = {
        let guard = state.mobile_host.lock().await;
        match *guard {
            Some(ref handle) => handle.port,
            None => state.config.lock().await.mobile_host_port,
        }
    };
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || keel_core::firewall::allow_port(&data_dir, port))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    get_mobile_host_status(state).await
}

#[tauri::command]
pub async fn set_mobile_host_enabled(
    state: State<'_, AppState>,
    enabled: bool,
    port: Option<u16>,
) -> Result<MobileHostStatus, String> {
    let chosen_port = {
        let mut cfg = state.config.lock().await;
        if let Some(p) = port.filter(|&p| p >= 1024) {
            cfg.mobile_host_port = p;
        } else if cfg.mobile_host_port == 0 {
            cfg.mobile_host_port = keel_core::mobile_host::DEFAULT_MOBILE_HOST_PORT;
        }
        cfg.mobile_host_enabled = enabled;
        save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
        cfg.mobile_host_port
    };

    let mut guard = state.mobile_host.lock().await;
    if !enabled {
        if let Some(handle) = guard.take() {
            handle.stop();
        }
        return Ok(MobileHostStatus {
            phones: state.keelbot.phones().phones(),
            ..keel_core::mobile_host::stopped_status(chosen_port, None)
        });
    }

    if let Some(ref existing) = *guard {
        if existing.port == chosen_port {
            return Ok(existing.status().await);
        }
        if let Some(old) = guard.take() {
            old.stop();
        }
    }

    let bind: std::net::SocketAddr = ([0, 0, 0, 0], chosen_port).into();
    let handle = keel_core::mobile_host::serve_mobile_host(bind, Arc::clone(&state.keelbot), None)
        .await
        .map_err(|e| e.to_string())?;
    let status = handle.status().await;
    *guard = Some(handle);
    Ok(status)
}

#[tauri::command]
pub async fn list_phones(
    state: State<'_, AppState>,
) -> Result<Vec<keel_core::phone_keys::Phone>, String> {
    Ok(state.keelbot.phones().phones())
}

/// A new QR code. The old one stops working; paired phones stay.
#[tauri::command]
pub async fn new_phone_code(state: State<'_, AppState>) -> Result<(), String> {
    let result = state.keelbot.phones().new_invitation();
    result.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub async fn rename_phone(
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> Result<(), String> {
    let result = state.keelbot.phones().rename(&id, &name);
    result.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub async fn set_phone_commands(
    state: State<'_, AppState>,
    id: String,
    allowed: bool,
) -> Result<(), String> {
    let result = state.keelbot.set_phone_commands(&id, allowed).await;
    result.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub async fn remove_phone(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let result = state.keelbot.remove_phone(&id).await;
    result.map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub async fn list_accounts(
    state: State<'_, AppState>,
) -> Result<Vec<keel_core::accounts::AccountStatus>, String> {
    Ok(keel_core::accounts::statuses(&state.data_dir))
}

#[tauri::command]
pub async fn connect_github(
    state: State<'_, AppState>,
    key: String,
) -> Result<Vec<keel_core::accounts::AccountStatus>, String> {
    keel_core::accounts::connect_github(&state.data_dir, &key)
        .await
        .map_err(|e| e.to_string())?;
    Ok(keel_core::accounts::statuses(&state.data_dir))
}

/// Opens Google's sign-in page and waits until the user has answered there.
#[tauri::command]
pub async fn connect_gmail(
    app: AppHandle,
    state: State<'_, AppState>,
    client_file: String,
) -> Result<Vec<keel_core::accounts::AccountStatus>, String> {
    keel_core::accounts::connect_gmail(&state.data_dir, &client_file, |page| {
        crate::productivity::open_with_desktop(&app, page).map_err(anyhow::Error::msg)
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(keel_core::accounts::statuses(&state.data_dir))
}

#[tauri::command]
pub async fn disconnect_account(
    state: State<'_, AppState>,
    account: keel_core::accounts::Account,
) -> Result<Vec<keel_core::accounts::AccountStatus>, String> {
    keel_core::accounts::disconnect(&state.data_dir, account)
        .await
        .map_err(|e| e.to_string())?;
    Ok(keel_core::accounts::statuses(&state.data_dir))
}

#[tauri::command]
pub async fn get_search_service(
    state: State<'_, AppState>,
) -> Result<keel_core::web_search::SearchService, String> {
    keel_core::web_search::search_service(&state.data_dir).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn save_search_key(
    state: State<'_, AppState>,
    service: keel_core::web_search::SearchService,
    key: String,
) -> Result<keel_core::web_search::SearchService, String> {
    keel_core::web_search::save_key(&state.data_dir, service, &key)
        .await
        .map_err(|e| e.to_string())?;
    get_search_service(state).await
}

#[tauri::command]
pub async fn remove_search_key(
    state: State<'_, AppState>,
) -> Result<keel_core::web_search::SearchService, String> {
    keel_core::web_search::remove_key(&state.data_dir).map_err(|e| e.to_string())?;
    get_search_service(state).await
}

/// Jobs and phone chats that would stop when the model does.
#[tauri::command]
pub async fn running_work(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    Ok(state.keelbot.running_work().await)
}

#[tauri::command]
pub async fn list_host_schedules(
    state: State<'_, AppState>,
) -> Result<Vec<keel_core::mobile_host::ScheduleOverview>, String> {
    Ok(state.keelbot.schedule_overview().await)
}

/// Adds a job, or changes the one with `id`.
#[tauri::command]
pub async fn save_host_schedule(
    state: State<'_, AppState>,
    id: Option<String>,
    input: keel_core::mobile_host::ScheduleInput,
) -> Result<keel_core::mobile_host::HostSchedule, String> {
    match id {
        Some(id) => state.keelbot.update_schedule(&id, input).await,
        None => state.keelbot.create_schedule(input).await,
    }
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn set_host_schedule_enabled(
    state: State<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<(), String> {
    state
        .keelbot
        .set_schedule_enabled(&id, enabled)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn delete_host_schedule(state: State<'_, AppState>, id: String) -> Result<bool, String> {
    state
        .keelbot
        .delete_schedule(&id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn trigger_host_schedule(
    state: State<'_, AppState>,
    id: String,
) -> Result<String, String> {
    state
        .keelbot
        .trigger_schedule(&id, false)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn stop_host_schedule(state: State<'_, AppState>, id: String) -> Result<bool, String> {
    Ok(state.keelbot.stop_schedule_run(&id).await)
}

/// Answers a question a job is waiting on.
#[tauri::command]
pub async fn respond_host_approval(
    state: State<'_, AppState>,
    thread_id: String,
    approval_id: String,
    decision: ApprovalDecision,
) -> Result<(), String> {
    state
        .keelbot
        .resolve_approval(&thread_id, &approval_id, decision)
        .await
        .map_err(|e| e.to_string())
}

/// Copy a user-picked Keel Code binary into Desktop's private CLI directory.
///
/// Verifies the file actually runs and identifies itself as Keel before copying;
/// the copy is what `detect_harnesses()` finds even when a `keel` shim for a
/// different tool sits earlier on PATH.
#[tauri::command]
pub async fn install_keel_cli(app: AppHandle) -> Result<Vec<HarnessOption>, String> {
    use tauri_plugin_dialog::DialogExt;
    let picked = tokio::task::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Choose the keel executable")
            .blocking_pick_file()
    })
    .await
    .map_err(|error| error.to_string())?;
    let Some(file) = picked else {
        return Ok(detect_harnesses());
    };
    let src = file.into_path().map_err(|error| error.to_string())?;
    let output = keel_core::appimage::std_command(&src)
        .arg("--version")
        .output()
        .map_err(|_| "That file could not run. Choose the keel executable itself.".to_string())?;
    if !output.status.success() {
        return Err("That file could not run cleanly. Choose the keel executable itself.".into());
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !text.to_ascii_lowercase().contains("keel") {
        return Err("That program did not identify itself as Keel Code.".into());
    }
    keel_core::harnesses::install_desktop_cli(&src).map_err(|error| error.to_string())?;
    Ok(detect_harnesses())
}

/// Keep Keel running in the tray after the window closes, and start it at login.
///
/// Both effects belong to one user-facing choice: a background app that does
/// not come back after a reboot would silently stop schedules and phone access.
#[tauri::command]
pub async fn set_run_in_background(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<keel_core::sessions::DesktopConfig, String> {
    use std::sync::atomic::Ordering;
    use tauri_plugin_autostart::ManagerExt;
    let mut cfg = state.config.lock().await;
    let launch = app.autolaunch();
    if enabled {
        launch
            .enable()
            .map_err(|error| format!("Could not add Keel to login items: {error}"))?;
    } else {
        let _ = launch.disable();
    }
    let previous = cfg.run_in_background;
    cfg.run_in_background = enabled;
    if let Err(error) = keel_core::sessions::save_config(&state.config_dir, &cfg) {
        cfg.run_in_background = previous;
        if enabled && !previous {
            let _ = launch.disable();
        }
        return Err(error.to_string());
    }
    state.run_in_background.store(enabled, Ordering::Relaxed);
    Ok(cfg.clone())
}

/// Desktop notification for a reply that finished while the window was hidden.
///
/// Only called by the frontend when `document.visibilityState === "hidden"`, so
/// an open window never duplicates its own result in a system toast.
#[tauri::command]
pub async fn notify_turn_finished(
    app: AppHandle,
    title: String,
    body: String,
) -> Result<(), String> {
    use tauri_plugin_notification::NotificationExt;
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .show()
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn get_lan_host_status(state: State<'_, AppState>) -> Result<LanHostStatus, String> {
    Ok(state.lan_host.lock().await.status().await)
}

#[tauri::command]
pub async fn set_lan_host_enabled(
    state: State<'_, AppState>,
    enabled: bool,
    require_pin: Option<bool>,
) -> Result<LanHostStatus, String> {
    let mut cfg = state.config.lock().await;
    if let Some(rp) = require_pin {
        cfg.lan_require_pin = rp;
    }
    if cfg.lan_require_pin && cfg.lan_pairing_pin.is_none() {
        cfg.lan_pairing_pin = Some(generate_pairing_pin());
    }
    cfg.lan_host_enabled = enabled;
    let pin = if cfg.lan_require_pin {
        cfg.lan_pairing_pin.clone()
    } else {
        None
    };
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    drop(cfg);

    let mut lan = state.lan_host.lock().await;
    if enabled {
        lan.start(pin).await.map_err(|e| e.to_string())
    } else {
        lan.stop().await;
        Ok(lan.status().await)
    }
}

#[tauri::command]
pub async fn regenerate_lan_pairing_pin(
    state: State<'_, AppState>,
) -> Result<LanHostStatus, String> {
    let new_pin = generate_pairing_pin();
    let mut cfg = state.config.lock().await;
    cfg.lan_require_pin = true;
    cfg.lan_pairing_pin = Some(new_pin.clone());
    save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
    drop(cfg);

    let lan = state.lan_host.lock().await;
    lan.set_pairing_pin(Some(new_pin)).await;
    Ok(lan.status().await)
}

#[cfg(test)]
mod audio_prepare_pack_vram_wiring {
    use super::*;
    use keel_core::sessions::DesktopConfig;
    use std::fs;

    /// Serialize spy-counter assertions; Tokio runs these tests in parallel.
    static WIRING_TEST_LOCK: Mutex<()> = Mutex::const_new(());

    fn temp_root(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "keel-audio-vram-{}-{}-{}",
            label,
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_app_state(root: &Path) -> AppState {
        let data_dir = root.join("data");
        let config_dir = root.join("config");
        fs::create_dir_all(&data_dir).unwrap();
        fs::create_dir_all(&config_dir).unwrap();
        let config = Arc::new(Mutex::new(DesktopConfig::default()));
        let runtime = Arc::new(Mutex::new(RuntimeManager::new(19191)));
        AppState {
            keelbot: keel_core::mobile_host::MobileHostRuntime::new(
                data_dir.clone(),
                Arc::clone(&config),
                Arc::clone(&runtime),
                "test-host".to_string(),
                None,
                None,
            ),
            images: keel_core::images::ImageService::new(&data_dir).expect("image service"),
            videos: keel_core::video::VideoService::new(&data_dir).expect("video service"),
            turn_lock: Arc::new(Mutex::new(())),
            config_dir,
            data_dir,
            initial_workspace: None,
            setup_request: std::sync::Mutex::new(None),
            config,
            run_in_background: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            runtime,
            mobile_host: Arc::new(Mutex::new(None)),
            lan_host: Arc::new(Mutex::new(LanHostManager::default())),
            approvals: Arc::new(Mutex::new(HashMap::new())),
            always_allowed: Arc::new(Mutex::new(HashMap::new())),
            active_abort: Arc::new(Mutex::new(None)),
            download_lock: Mutex::new(()),
            download_queue: Arc::new(DownloadQueueController::default()),
            setup_pause: Mutex::new(None),
            link_download_cancel: Mutex::new(None),
            tool_download_cancel: Mutex::new(None),
            active_cli_stop: Mutex::new(None),
            document_check: Default::default(),
            placement_cache: Mutex::new(None),
            mcp_cache: Mutex::new(None),
        }
    }

    #[tokio::test]
    async fn run_audio_stt_calls_real_prepare_pack_vram_without_gpu() {
        let _guard = WIRING_TEST_LOCK.lock().await;
        let root = temp_root("stt");
        let state = test_app_state(&root);
        audio::register_audio_pack_runner(
            &state.data_dir,
            "stt-whisper-base",
            "unused-stt-fixture",
            &[],
        )
        .unwrap();

        let before = PREPARE_PACK_VRAM_CALLS.load(Ordering::SeqCst);
        // The fixture runner is registered and the input file is absent.
        let err = run_audio_stt_prepared(&state, root.join("missing.wav").display().to_string())
            .await
            .expect_err("STT should fail after prepare without an audio file");
        let after = PREPARE_PACK_VRAM_CALLS.load(Ordering::SeqCst);

        assert_eq!(
            after,
            before + 1,
            "run_audio_stt must invoke real prepare_pack_vram_for_manifest before the runner"
        );
        assert!(
            err.contains("Audio file not found"),
            "expected runner/audio failure after prepare, got: {err}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn run_audio_tts_calls_real_prepare_pack_vram_without_gpu() {
        let _guard = WIRING_TEST_LOCK.lock().await;
        let root = temp_root("tts");
        let state = test_app_state(&root);
        audio::register_audio_pack_runner(
            &state.data_dir,
            "tts-local-en",
            "unused-tts-fixture",
            &[],
        )
        .unwrap();

        let before = PREPARE_PACK_VRAM_CALLS.load(Ordering::SeqCst);
        let err = run_audio_tts_prepared(
            &state,
            String::new(),
            Some(root.join("out.wav").display().to_string()),
        )
        .await
        .expect_err("TTS should fail after prepare for empty text");
        let after = PREPARE_PACK_VRAM_CALLS.load(Ordering::SeqCst);

        assert_eq!(
            after,
            before + 1,
            "run_audio_tts must invoke real prepare_pack_vram_for_manifest before the runner"
        );
        assert!(
            err.contains("Provide text"),
            "expected empty-input failure after prepare, got: {err}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn audio_start_skips_prepare_pack_vram_when_pack_is_not_installed() {
        let _guard = WIRING_TEST_LOCK.lock().await;
        let root = temp_root("skip");
        let state = test_app_state(&root);

        let before = PREPARE_PACK_VRAM_CALLS.load(Ordering::SeqCst);
        let stt_err = run_audio_stt_prepared(&state, root.join("x.wav").display().to_string())
            .await
            .expect_err("STT without pack");
        let tts_err = run_audio_tts_prepared(
            &state,
            "hi".into(),
            Some(root.join("o.wav").display().to_string()),
        )
        .await
        .expect_err("TTS without pack");
        let after = PREPARE_PACK_VRAM_CALLS.load(Ordering::SeqCst);

        assert_eq!(
            after, before,
            "prepare_pack_vram must not run when no audio pack is installed"
        );
        assert!(stt_err.contains("installed"), "got: {stt_err}");
        assert!(tts_err.contains("installed"), "got: {tts_err}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tauri_audio_commands_delegate_to_prepared_helpers() {
        // Lock the public entrypoints to the helpers the spy tests cover.
        let src = include_str!("commands.rs");
        let stt = src
            .split("pub async fn run_audio_stt(")
            .nth(1)
            .and_then(|rest| rest.split("pub async fn run_audio_tts(").next())
            .expect("run_audio_stt");
        let tts = src
            .split("pub async fn run_audio_tts(")
            .nth(1)
            .and_then(|rest| rest.split("#[cfg(test)]").next())
            .expect("run_audio_tts");
        assert!(
            stt.contains("run_audio_stt_prepared"),
            "run_audio_stt must call run_audio_stt_prepared"
        );
        assert!(
            tts.contains("run_audio_tts_prepared"),
            "run_audio_tts must call run_audio_tts_prepared"
        );
    }

    #[tokio::test]
    async fn provider_health_needs_a_connected_endpoint() {
        let root = temp_root("provider-health-none");
        let state = test_app_state(&root);
        let err = external_provider_health(&state)
            .await
            .expect_err("no endpoint must be an error");
        assert!(err.contains("No external server"), "{err}");
    }

    #[tokio::test]
    async fn provider_health_reports_an_unreachable_server_without_failing() {
        let root = temp_root("provider-health-refused");
        let state = test_app_state(&root);
        {
            let mut cfg = state.config.lock().await;
            cfg.external_base_url = Some("http://127.0.0.1:9/v1".into());
            cfg.external_model_name = Some("remote".into());
        }
        let health = external_provider_health(&state)
            .await
            .expect("an unreachable provider is a report, not an error");
        assert!(!health.reachable);
        assert!(health.models.is_empty());
        assert!(health.error.is_some(), "the reason must reach the UI");
        assert_eq!(health.base_url, "http://127.0.0.1:9/v1");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod keel_cli_reply {
    use super::{code_run_failure_text, keel_cli_final_content};

    #[test]
    fn a_stopped_server_reads_as_plain_words_not_json() {
        // The exact error a Code run got when the llama.cpp server was stopped mid-turn.
        let raw = r#"provider request failed: http://127.0.0.1:8099/v1/chat/completions: status code 503: {"error":{"code":503,"message":"server is shutting down","type":"unavailable_error"}}"#;
        let text = code_run_failure_text(raw);
        assert!(
            text.starts_with("Your AI server stopped answering"),
            "{text}"
        );
        assert!(
            text.contains("(it said: server is shutting down)"),
            "{text}"
        );
        assert!(text.contains("press Continue"), "{text}");
        assert!(!text.contains('{'), "{text}");

        let refused = code_run_failure_text("error sending request for url (http://127.0.0.1:8099/v1/chat/completions): connection refused");
        assert!(
            refused.starts_with("Your AI server stopped answering"),
            "{refused}"
        );
        assert!(!refused.contains("it said"), "{refused}");
    }

    #[test]
    fn running_out_of_steps_points_at_continue() {
        let text = code_run_failure_text("step limit (16) reached without a final answer");
        assert!(text.contains("used all its steps"), "{text}");
        assert!(text.contains("Continue"), "{text}");
    }

    #[test]
    fn other_code_run_failures_keep_their_detail() {
        assert_eq!(
            code_run_failure_text("tool `shell` failed: exit 2"),
            "Could not finish this Code run: tool `shell` failed: exit 2"
        );
    }

    #[test]
    fn keel_cli_final_content_never_blanks_a_streamed_reply() {
        assert_eq!(keel_cli_final_content("Done.".into(), "Reading…"), "Done.");
        assert_eq!(
            keel_cli_final_content("  ".into(), "Fixed calc.py."),
            "Fixed calc.py."
        );
        assert!(keel_cli_final_content(String::new(), "").contains("without a written answer"));
    }
}

#[cfg(test)]
mod context_window_settings {
    use super::canonical_context_window;

    /// The Settings UI offers 4K–128K plus Auto (0). Saving must never clamp
    /// a chosen window below what the UI offers, or 64K/128K silently become 32K.
    #[test]
    fn settings_window_survives_round_trip_up_to_the_largest_option() {
        assert_eq!(canonical_context_window(0), 0);
        assert_eq!(canonical_context_window(4096), 4096);
        assert_eq!(canonical_context_window(32768), 32768);
        assert_eq!(canonical_context_window(65536), 65536);
        assert_eq!(canonical_context_window(131072), 131072);
        // Out-of-range values are still bounded, just at the UI's own limits.
        assert_eq!(canonical_context_window(1024), 2048);
        assert_eq!(canonical_context_window(1_000_000), 131072);
    }
}

#[cfg(test)]
mod new_chat_folder {
    #[test]
    fn a_new_chat_never_starts_in_a_deleted_folder() {
        let base = std::env::temp_dir().join(format!("keel-folder-{}", uuid::Uuid::new_v4()));
        let path = |name: &str| base.join(name).to_string_lossy().into_owned();
        std::fs::create_dir_all(base.join("open")).unwrap();
        std::fs::create_dir_all(base.join("older")).unwrap();
        let recent = [path("deleted"), path("older")];
        assert_eq!(
            super::existing_folder(path("open"), &recent),
            Some(path("open"))
        );
        assert_eq!(
            super::existing_folder(path("deleted"), &recent),
            Some(path("older"))
        );
        assert_eq!(super::existing_folder(path("deleted"), &recent[..1]), None);
        std::fs::remove_dir_all(base).unwrap();
    }
}

#[cfg(test)]
mod cancel_link_download {
    use std::io::{Read, Write};
    use tokio::sync::watch;

    #[tokio::test]
    async fn cancelling_stops_the_download_and_leaves_nothing_on_disk() {
        let dir = std::env::temp_dir().join(format!("keel-link-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/model.gguf", server.local_addr().unwrap());
        // Sends a little and then keeps the connection open without sending more.
        let (finish, wait) = std::sync::mpsc::channel::<()>();
        let sender = std::thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let _ = stream.read(&mut [0; 2048]);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\n\r\nGGUF");
            let _ = wait.recv();
        });
        let (cancel, mut cancelled) = watch::channel(false);
        let dest = dir.join("model.gguf");
        let part = keel_core::models::partial_download_path(&dest);
        let watched = part.clone();
        tokio::spawn(async move {
            while !watched.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            cancel.send(true).unwrap();
        });
        let error = super::fetch_or_clean_up(&url, &dest, &mut cancelled, |_| {})
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Download cancelled.");
        assert!(!part.exists() && !dest.exists());
        drop(finish);
        sender.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod document_preview {
    use std::path::Path;

    #[test]
    fn reads_pdf_fixture_and_rejects_unsupported_extensions() {
        let pdf = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../crates/keel-core/fixtures/scans/offer.pdf");
        let text = super::read_document_preview(&pdf).expect("PDF preview should succeed");
        assert!(
            !text.trim().is_empty(),
            "expected readable text from offer.pdf fixture"
        );
        let err = super::read_document_preview(Path::new("notes.bin"))
            .expect_err("unsupported extension should fail");
        assert!(err.to_string().contains("Unsupported document preview"));
    }
}
