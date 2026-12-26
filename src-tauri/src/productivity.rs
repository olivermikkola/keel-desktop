use crate::commands::AppState;
use keel_core::{
    documents::Document,
    projects::{self, Project},
    sessions::{self, ChatSession, SessionSummary},
};
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;

#[derive(Default, serde::Serialize)]
pub struct DocumentImport {
    documents: Vec<Document>,
    errors: Vec<String>,
}

/// Tells the window which file is being read. A long scan takes a second a page.
fn now_reading(app: &AppHandle, name: Option<&str>) {
    let _ = app.emit("keel://reading-document", name);
}

fn import_documents(
    paths: impl IntoIterator<Item = Result<PathBuf, String>>,
    reading: impl Fn(Option<&str>),
) -> DocumentImport {
    let mut batch = DocumentImport::default();
    for path in paths {
        let imported = path.and_then(|path| {
            reading(path.file_name().and_then(|name| name.to_str()));
            keel_core::documents::import_document(&path).map_err(|error| {
                format!(
                    "{}: {error}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                )
            })
        });
        match imported {
            Ok(document) => batch.documents.push(document),
            Err(error) => batch.errors.push(error),
        }
    }
    reading(None);
    batch
}

#[tauri::command]
pub async fn pick_documents(app: AppHandle) -> Result<DocumentImport, String> {
    tokio::task::spawn_blocking(move || {
        let files = app
            .dialog()
            .file()
            .add_filter(
                "Documents & Images",
                &[
                    "pdf", "docx", "pptx", "pptm", "ppsx", "xlsx", "xlsm", "txt", "md", "csv",
                    "tsv", "json", "yaml", "yml", "toml", "xml", "rs", "py", "js", "mjs", "cjs",
                    "ts", "tsx", "jsx", "go", "c", "cpp", "h", "hpp", "java", "kt", "swift", "rb",
                    "php", "sh", "html", "css", "scss", "sql", "log", "png", "jpg", "jpeg", "webp",
                    "bmp", "tif", "tiff",
                ],
            )
            .blocking_pick_files()
            .unwrap_or_default();
        if files.len() > 8 {
            return Err("Choose up to 8 documents at a time".to_string());
        }
        let paths = files
            .into_iter()
            .map(|file| file.into_path().map_err(|error| error.to_string()));
        Ok(import_documents(paths, |name| now_reading(&app, name)))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn is_directory(path: String) -> bool {
    std::path::Path::new(&path).is_dir()
}

#[tauri::command]
pub async fn import_documents_from_paths(
    app: AppHandle,
    paths: Vec<String>,
) -> Result<DocumentImport, String> {
    if paths.len() > 8 {
        return Err("Drop up to 8 documents at a time".to_string());
    }
    tokio::task::spawn_blocking(move || {
        let paths = paths.into_iter().map(|path| Ok(path.into()));
        import_documents(paths, |name| now_reading(&app, name))
    })
    .await
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn save_project(
    state: State<'_, AppState>,
    project: Project,
) -> Result<Vec<Project>, String> {
    if let Some(folder) = &project.workspace_path {
        keel_core::tools::validate_workspace_root(std::path::Path::new(folder))
            .map_err(|e| e.to_string())?;
    }
    projects::save_project(&state.data_dir, &project).map_err(|e| e.to_string())?;
    Ok(projects::list_projects(&state.data_dir))
}

#[tauri::command]
pub async fn delete_project(
    state: State<'_, AppState>,
    id: String,
) -> Result<Vec<Project>, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish before removing its project")?;
    projects::valid_id(&id).map_err(|e| e.to_string())?;
    let path = state.data_dir.join("projects").join(format!("{id}.json"));
    if path.exists() {
        std::fs::remove_file(path).map_err(|e| e.to_string())?;
    }
    // Threads and their files remain accessible outside the project.
    for summary in sessions::list_sessions(&state.data_dir) {
        if summary.project_id.as_deref() == Some(&id) {
            let _chat = state
                .keelbot
                .hold_chat(&summary.id)
                .map_err(|e| e.to_string())?;
            let mut session =
                sessions::load_session(&state.data_dir, &summary.id).map_err(|e| e.to_string())?;
            session.project_id = None;
            sessions::save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
        }
    }
    Ok(projects::list_projects(&state.data_dir))
}

#[tauri::command]
pub async fn search_threads(
    state: State<'_, AppState>,
    query: String,
    project_id: Option<String>,
) -> Result<Vec<SessionSummary>, String> {
    let query =
        keel_core::sessions::search_sessions(&state.data_dir, &query, project_id.as_deref());
    Ok(query)
}

#[tauri::command]
pub async fn read_conversation_context(
    state: State<'_, AppState>,
    id: String,
) -> Result<Document, String> {
    let source = sessions::load_session(&state.data_dir, &id).map_err(|error| error.to_string())?;
    if !source.accounts.is_empty() {
        return Err("This chat read one of your accounts, so its text stays in it. Copy the part you need yourself.".into());
    }
    conversation_document(source)
}

fn conversation_document(source: ChatSession) -> Result<Document, String> {
    const CHARACTER_BUDGET: usize = 12_000;
    let mut remaining = CHARACTER_BUDGET;
    let mut truncated = false;
    let mut blocks = Vec::new();
    for message in source.messages.iter().rev() {
        let role = match (message.role.as_str(), message.status.as_str()) {
            (_, "streaming") => continue,
            ("user", _) => "You",
            ("assistant", "stopped" | "failed") => "Keel (partial)",
            ("assistant", _) => "Keel",
            _ => continue,
        };
        let text = message.content.trim();
        if text.is_empty() {
            continue;
        }
        let overhead = role.len() + 4;
        if remaining <= overhead {
            truncated = true;
            break;
        }
        let excerpt: String = text.chars().take(remaining - overhead).collect();
        remaining -= excerpt.chars().count() + overhead;
        blocks.push(format!("{role}: {excerpt}"));
        if excerpt.len() < text.len() {
            truncated = true;
            break;
        }
    }
    if blocks.is_empty() {
        return Err("This conversation has no messages to use.".into());
    }
    blocks.reverse();
    Ok(Document {
        id: format!("conversation-{}", source.id),
        name: format!("Conversation · {}", source.title),
        kind: "conversation".into(),
        text: blocks.join("\n\n"),
        truncated,
        image_data_url: None,
        image_only: false,
    })
}

#[tauri::command]
pub async fn update_thread(
    state: State<'_, AppState>,
    id: String,
    title: String,
    pinned: bool,
    project_id: Option<String>,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish")?;
    let _chat = state.keelbot.hold_chat(&id).map_err(|e| e.to_string())?;
    if title.trim().is_empty() || title.chars().count() > 120 {
        return Err("Use a title of 1–120 characters".into());
    }
    if let Some(id) = &project_id {
        projects::load_project(&state.data_dir, id).map_err(|e| e.to_string())?;
    }
    let mut session = sessions::load_session(&state.data_dir, &id).map_err(|e| e.to_string())?;
    session.title = title.trim().to_string();
    session.pinned = pinned;
    session.project_id = project_id;
    sessions::save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn fork_thread(
    state: State<'_, AppState>,
    id: String,
    before_message_id: String,
) -> Result<ChatSession, String> {
    let _guard = state
        .turn_lock
        .try_lock()
        .map_err(|_| "Wait for the current reply to finish")?;
    let mut session = sessions::load_session(&state.data_dir, &id).map_err(|e| e.to_string())?;
    let index = session
        .messages
        .iter()
        .position(|m| m.id == before_message_id)
        .ok_or("Could not find that message")?;
    session.messages.truncate(index);
    session.id = uuid::Uuid::new_v4().to_string();
    session.title = format!(
        "{} (edited)",
        session.title.chars().take(100).collect::<String>()
    );
    session.pinned = false;
    session.keel_session_log = None;
    session.code_checkout = None;
    session.applied_code_patch = None;
    session.last_code_test = None;
    session.staged_edits.clear();
    for message in &mut session.messages {
        for tool in &mut message.tool_calls {
            tool.edit_id = None;
        }
    }
    sessions::save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn save_personal_context(state: State<'_, AppState>, text: String) -> Result<(), String> {
    if text.chars().count() > 4000 {
        return Err("Keep Memory under 4000 characters".into());
    }
    let mut cfg = state.config.lock().await;
    cfg.personal_context = text;
    sessions::save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn export_thread(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<Option<String>, String> {
    let session = sessions::load_session(&state.data_dir, &id).map_err(|e| e.to_string())?;
    let text = keel_core::context::export_markdown(&session);
    tokio::task::spawn_blocking(move || {
        let Some(path) = app
            .dialog()
            .file()
            .set_file_name("keel-conversation.md")
            .add_filter("Markdown", &["md"])
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = path.into_path().map_err(|e| e.to_string())?;
        std::fs::write(&path, text).map_err(|e| e.to_string())?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn get_setup_plan(
    state: State<'_, AppState>,
) -> Result<keel_core::setup::SetupPlan, String> {
    let cfg = state.config.lock().await;
    let plan = keel_core::setup::offered_plan(&state.data_dir, cfg.llama_server_path.as_deref());
    Ok(plan)
}

#[tauri::command]
pub async fn setup_local_ai(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: Option<String>,
) -> Result<keel_core::runtime::RuntimeStatus, String> {
    let _download = state
        .download_lock
        .try_lock()
        .map_err(|_| "Another download is running")?;
    let cfg = state.config.lock().await.clone();
    let plan = keel_core::setup::offered_plan(&state.data_dir, cfg.llama_server_path.as_deref());
    let model =
        keel_core::setup::resolve_model(&plan, model_id.as_deref()).map_err(|e| e.to_string())?;
    let (sender, mut pause) = tokio::sync::watch::channel(false);
    *state.setup_pause.lock().await = Some(sender);
    let runner = prepare_guided_downloads(&app, &state, &cfg, plan, &model, &mut pause).await;
    *state.setup_pause.lock().await = None;
    let _runner = runner?;
    {
        let mut cfg = state.config.lock().await;
        if cfg.llama_server_path.as_deref().is_some_and(|p| {
            keel_core::setup::is_managed_runtime_path(&state.data_dir, std::path::Path::new(p))
        }) {
            cfg.llama_server_path = None;
            sessions::save_config(&state.config_dir, &cfg).map_err(|e| e.to_string())?;
        }
    }
    drop(_download);
    let _ = app.emit("keel://setup-stage", "start");
    crate::commands::start_model(app, state, model.id).await
}

/// Returns the launch setup request once, so a reloaded window doesn't start it again.
#[tauri::command]
pub fn take_setup_request(state: State<'_, AppState>) -> Option<String> {
    state
        .setup_request
        .lock()
        .map(|mut request| request.take())
        .unwrap_or(None)
}

#[tauri::command]
pub async fn pause_local_setup(state: State<'_, AppState>) -> Result<bool, String> {
    Ok(state
        .setup_pause
        .lock()
        .await
        .as_ref()
        .is_some_and(|pause| pause.send(true).is_ok()))
}

async fn prepare_guided_downloads(
    app: &AppHandle,
    state: &AppState,
    cfg: &sessions::DesktopConfig,
    plan: keel_core::setup::SetupPlan,
    model: &keel_core::models::CatalogModel,
    pause: &mut tokio::sync::watch::Receiver<bool>,
) -> Result<std::path::PathBuf, String> {
    use keel_core::models::{catalog_download_url, download_with_pause, list_models, models_dir};

    let runner = if plan.runtime_asset.is_some() {
        let _ = app.emit("keel://setup-stage", "runner");
        keel_core::setup::install_runtime_with_pause(&state.data_dir, Some(pause), |progress| {
            let _ = app.emit("keel://download-progress", progress);
        })
        .await
        .map_err(|e| e.to_string())?
    } else if let Some(path) = plan.runtime_path {
        let path = std::path::PathBuf::from(path);
        keel_core::runtime::check_runner_starts(&path).map_err(|e| e.to_string())?;
        path
    } else {
        return Err("Automatic setup is not available for this platform. Connect an existing model server instead.".into());
    };
    let models = list_models(&state.data_dir, &cfg.custom_model_paths);
    if !models.iter().any(|m| m.id == model.id && m.installed) {
        let _ = app.emit("keel://setup-stage", "model");
        let destination = models_dir(&state.data_dir).join(&model.file_name);
        keel_core::setup::require_download_space(&destination, model.bytes, 0)
            .map_err(|e| e.to_string())?;
        download_with_pause(
            &catalog_download_url(model),
            &destination,
            model.sha256.as_deref(),
            &model.id,
            Some(pause),
            |progress| {
                let _ = app.emit("keel://download-progress", progress);
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(runner)
}

#[tauri::command]
pub async fn get_project(state: State<'_, AppState>, id: String) -> Result<Project, String> {
    projects::load_project(&state.data_dir, &id).map_err(|e| e.to_string())
}

#[derive(Clone, serde::Serialize)]
pub struct LibraryItem {
    pub id: String,
    pub name: String,
    pub path: String,
    pub workspace_path: String,
    pub project_id: Option<String>,
    pub conversation_id: Option<String>,
    pub conversation_title: Option<String>,
    pub available: bool,
    pub kind: String,
    pub updated_at: u64,
}
#[tauri::command]
pub async fn list_library(state: State<'_, AppState>) -> Result<Vec<LibraryItem>, String> {
    let mut items = std::collections::HashMap::new();
    let mut workspaces = std::collections::BTreeMap::new();
    for path in &state.config.lock().await.recent_workspaces {
        workspaces.insert(path.clone(), None);
    }
    for project in projects::list_projects(&state.data_dir) {
        if let Some(path) = project.workspace_path {
            workspaces.insert(path, Some(project.id));
        }
    }
    let mut summaries = sessions::list_sessions(&state.data_dir);
    summaries.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    for summary in summaries {
        let Ok(session) = sessions::load_session(&state.data_dir, &summary.id) else {
            continue;
        };
        let Some(workspace) = session.workspace_path else {
            continue;
        };
        let project_id = workspaces.entry(workspace.clone()).or_default();
        if project_id.is_none() {
            *project_id = session.project_id.clone();
        }
        for edit in session.staged_edits.iter().filter(|edit| {
            edit.status == keel_core::tools::StagedEditStatus::Applied
                && edit.kind != keel_core::tools::StagedEditKind::Delete
        }) {
            let path = edit.new_path.as_ref().unwrap_or(&edit.path).clone();
            let key = format!("{workspace}:{path}");
            let kind = std::path::Path::new(&path)
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let item = LibraryItem {
                id: key.clone(),
                name: path.clone(),
                path,
                workspace_path: workspace.clone(),
                project_id: session.project_id.clone(),
                conversation_id: Some(session.id.clone()),
                conversation_title: Some(session.title.clone()),
                available: false,
                kind,
                updated_at: session.updated_at,
            };
            items.entry(key).or_insert(item);
        }
    }
    for job in state.images.list().await {
        if let Some(path) = job.artifact_path {
            let key = format!("{}:{path}", job.workspace_path);
            let project_id = workspaces.get(&job.workspace_path).cloned().flatten();
            items.entry(key.clone()).or_insert(LibraryItem {
                id: key,
                name: path.clone(),
                path,
                workspace_path: job.workspace_path,
                project_id,
                conversation_id: None,
                conversation_title: None,
                available: false,
                kind: "png".into(),
                updated_at: job.created_at,
            });
        }
    }
    for job in state.videos.list().await {
        if let Some(path) = job.artifact_path {
            let key = format!("{}:{path}", job.workspace_path);
            let project_id = workspaces.get(&job.workspace_path).cloned().flatten();
            items.entry(key.clone()).or_insert(LibraryItem {
                id: key,
                name: job.request.title.clone().unwrap_or_else(|| path.clone()),
                path,
                workspace_path: job.workspace_path,
                project_id,
                conversation_id: None,
                conversation_title: None,
                available: false,
                kind: "mp4".into(),
                updated_at: job.created_at,
            });
        }
    }
    for (workspace, project_id) in workspaces {
        for deck in keel_core::carousel::list_workspace_carousels(std::path::Path::new(&workspace))
        {
            let path = deck.html_path;
            let key = format!("{workspace}:{path}");
            items.entry(key.clone()).or_insert_with(|| LibraryItem {
                id: key,
                name: deck.title,
                path,
                workspace_path: workspace.clone(),
                project_id: project_id.clone(),
                conversation_id: None,
                conversation_title: None,
                available: false,
                kind: "slides".into(),
                updated_at: deck.created_at,
            });
        }
    }
    let mut result: Vec<_> = items
        .into_values()
        .filter_map(|mut item| {
            let root = std::path::Path::new(&item.workspace_path);
            let path = keel_core::tools::confine_path(root, &item.path).ok()?;
            item.available = path.is_file();
            Some(item)
        })
        .collect();
    result.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(result)
}

#[tauri::command]
pub async fn reveal_library_file(
    app: AppHandle,
    workspace_path: String,
    rel_path: String,
) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let root = keel_core::tools::validate_workspace_root(std::path::Path::new(&workspace_path))
        .map_err(|error| error.to_string())?;
    let path =
        keel_core::tools::confine_path(&root, &rel_path).map_err(|error| error.to_string())?;
    if keel_core::appimage::is_appimage() {
        let dir = if path.is_file() {
            path.parent().filter(|p| p.is_dir()).unwrap_or(&root)
        } else {
            &root
        };
        return open_with_desktop(&app, &dir.to_string_lossy());
    }
    if path.is_file() {
        app.opener().reveal_item_in_dir(path)
    } else {
        return open_with_desktop(&app, &root.to_string_lossy());
    }
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn list_trashed_threads(
    state: State<'_, AppState>,
) -> Result<Vec<SessionSummary>, String> {
    let dir = state.data_dir.join("trash");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(&p) {
            if let Ok(s) = serde_json::from_str::<ChatSession>(&raw) {
                out.push(SessionSummary::from(s));
            }
        }
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.updated_at));
    Ok(out)
}

#[tauri::command]
pub async fn empty_trash(state: State<'_, AppState>) -> Result<(), String> {
    let dir = state.data_dir.join("trash");
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("json") {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn restore_thread(state: State<'_, AppState>, id: String) -> Result<ChatSession, String> {
    projects::valid_id(&id).map_err(|e| e.to_string())?;
    let path = state.data_dir.join("trash").join(format!("{id}.json"));
    let mut session: ChatSession =
        serde_json::from_slice(&std::fs::read(&path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if let Some(ref checkout) = session.code_checkout {
        if !checkout.isolated.is_dir() {
            session.code_checkout = None;
            session.applied_code_patch = None;
            session.last_code_test = None;
        }
    }
    sessions::save_session(&state.data_dir, &session).map_err(|e| e.to_string())?;
    std::fs::remove_file(path).map_err(|e| e.to_string())?;
    Ok(session)
}

#[tauri::command]
pub async fn export_html_file(
    app: AppHandle,
    file_name: String,
    html: String,
) -> Result<Option<String>, String> {
    let clean_name = std::path::Path::new(&file_name)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "preview.html".to_string());
    tokio::task::spawn_blocking(move || {
        let Some(path) = app
            .dialog()
            .file()
            .set_file_name(&clean_name)
            .add_filter("HTML", &["html", "htm"])
            .blocking_save_file()
        else {
            return Ok(None);
        };
        let path = path.into_path().map_err(|e| e.to_string())?;
        std::fs::write(&path, html).map_err(|e| e.to_string())?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn import_document_from_bytes(
    app: AppHandle,
    name: String,
    base64_data: String,
) -> Result<Document, String> {
    tokio::task::spawn_blocking(move || {
        now_reading(&app, Some(&name));
        let document = keel_core::documents::import_document_base64(&name, &base64_data)
            .map_err(|e| format!("{name}: {e}"));
        now_reading(&app, None);
        document
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn open_models_folder(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let dir = keel_core::models::models_dir(&state.data_dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    open_with_desktop(&app, &dir.to_string_lossy())
}

#[tauri::command]
pub async fn open_external_link(app: AppHandle, url: String) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Only web links can be opened from a response".into());
    }
    open_with_desktop(&app, &url)
}

/// Opens a folder or web link in the user's own file manager or browser. From
/// an AppImage Keel starts `xdg-open` itself: the plugin would hand the bundled
/// libraries to those programs.
pub fn open_with_desktop(app: &AppHandle, target: &str) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    if keel_core::appimage::is_appimage() {
        let mut child = keel_core::appimage::std_command("xdg-open")
            .arg(target)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not open {target}: {e}"))?;
        std::thread::spawn(move || child.wait());
        return Ok(());
    }
    if target.starts_with("https://") || target.starts_with("http://") {
        app.opener().open_url(target, None::<&str>)
    } else {
        app.opener().open_path(target, None::<&str>)
    }
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod conversation_context_tests {
    use super::*;

    fn session(messages: &[(&str, &str, &str)]) -> ChatSession {
        serde_json::from_value(serde_json::json!({
            "id": "s1",
            "title": "Trip plan",
            "app_preset": "chat",
            "workspace_path": null,
            "staged_edits": [],
            "updated_at": 0,
            "messages": messages.iter().enumerate().map(|(i, (role, status, content))| serde_json::json!({
                "id": format!("m{i}"), "role": role, "status": status, "content": content,
                "thinking": null, "tool_calls": []
            })).collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    #[test]
    fn labels_turns_and_skips_unfinished_replies() {
        let doc = conversation_document(session(&[
            ("user", "complete", "Book a train to Tampere"),
            ("assistant", "complete", "The 08:04 train works."),
            ("assistant", "stopped", "Also consider"),
            ("assistant", "streaming", "still typing"),
            ("system", "complete", "hidden"),
        ]))
        .unwrap();
        assert_eq!(doc.name, "Conversation · Trip plan");
        assert_eq!(
            doc.text,
            "You: Book a train to Tampere\n\nKeel: The 08:04 train works.\n\nKeel (partial): Also consider"
        );
        assert!(!doc.truncated);
    }

    #[test]
    fn keeps_the_newest_messages_when_the_conversation_is_long() {
        let old = "ä".repeat(11_000);
        let doc = conversation_document(session(&[
            ("user", "complete", &old),
            ("user", "complete", "newest question"),
            ("assistant", "complete", &"b".repeat(5_000)),
        ]))
        .unwrap();
        assert!(doc.truncated);
        assert!(doc.text.ends_with(&"b".repeat(5_000)));
        assert!(doc.text.contains("You: newest question"));
        assert!(doc.text.chars().count() <= 12_000);
    }

    #[test]
    fn an_empty_conversation_is_an_error() {
        assert!(conversation_document(session(&[("assistant", "streaming", "…")])).is_err());
    }
}

#[cfg(test)]
mod document_import_tests {
    use super::*;

    #[test]
    fn imports_readable_documents_on_both_sides_of_a_failure() {
        let dir = std::env::temp_dir().join(format!("keel-import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let first = dir.join("first.txt");
        let missing = dir.join("missing.txt");
        let last = dir.join("last.txt");
        std::fs::write(&first, "First document").unwrap();
        std::fs::write(&last, "Last document").unwrap();

        let batch = import_documents([first, missing, last].into_iter().map(Ok), |_| ());
        std::fs::remove_dir_all(dir).unwrap();
        let imported: Vec<_> = batch
            .documents
            .iter()
            .map(|doc| doc.name.as_str())
            .collect();
        assert_eq!(imported, ["first.txt", "last.txt"]);
        assert_eq!(batch.errors.len(), 1);
        assert!(batch.errors[0].starts_with("missing.txt:"));
    }
}
