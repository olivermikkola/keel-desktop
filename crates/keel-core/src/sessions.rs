use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::apps::AppPreset;
use crate::tools::StagedEdit;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesktopConfig {
    pub selected_model_id: String,
    #[serde(default)]
    pub image_endpoint: Option<String>,
    /// Optional local `stable-diffusion.cpp` (`sd-cli`) binary path for direct image generation.
    #[serde(default)]
    pub sd_cli_path: Option<String>,
    /// Optional local diffusion model file (`.gguf` or `.safetensors`) used by `sd-cli`.
    #[serde(default)]
    pub sd_model_path: Option<String>,
    #[serde(default)]
    pub personal_context: String,
    pub external_base_url: Option<String>,
    pub external_model_name: Option<String>,
    pub llama_server_path: Option<String>,
    /// Only read from older settings files: `load_config` moves it into `personal_context`.
    #[serde(default)]
    pub custom_instructions: String,
    pub auto_apply_edits: bool,
    pub harness_mode: String,
    /// Set when the person chooses an engine, or after the first switch to an installed Keel CLI.
    #[serde(default)]
    pub harness_pinned: bool,
    pub custom_model_paths: HashMap<String, String>,
    pub recent_workspaces: Vec<String>,
    #[serde(default)]
    pub trusted_mcp_workspaces: Vec<String>,
    /// Preferred context window in tokens (`0` = automatic RAM-aware default).
    #[serde(default)]
    pub context_window: u32,
    /// Where the model runs: `auto`, `graphics`, or `processor`.
    #[serde(default = "default_auto_choice")]
    pub run_where: String,
    /// How much of the model sits on the graphics chip: `auto`, `full`, or `partial`.
    #[serde(default = "default_auto_choice")]
    pub graphics_share: String,
    /// Optional local HTTPS host for pairing Keel Mobile via QR code.
    #[serde(default)]
    pub mobile_host_enabled: bool,
    /// Keep the process (and its schedules) alive in the tray when the window closes,
    /// and start Keel at login. Off by default.
    #[serde(default)]
    pub run_in_background: bool,
    /// Port for the Keel Mobile local HTTPS host (default 11488).
    #[serde(default = "default_mobile_host_port")]
    pub mobile_host_port: u16,
    #[serde(default)]
    pub lan_host_enabled: bool,
    #[serde(default = "default_true")]
    pub lan_require_pin: bool,
    #[serde(default)]
    pub lan_pairing_pin: Option<String>,
    /// Keel CLI tool set for Code mode (`keel --profile`): `minimal`,
    /// `standard` or `full` (the CLI's own default).
    #[serde(default = "default_code_profile")]
    pub code_profile: String,
}

fn default_code_profile() -> String {
    "full".to_string()
}

fn default_true() -> bool {
    true
}

fn default_auto_choice() -> String {
    "auto".to_string()
}

fn default_mobile_host_port() -> u16 {
    crate::mobile_host::DEFAULT_MOBILE_HOST_PORT
}

impl Default for DesktopConfig {
    fn default() -> Self {
        Self {
            image_endpoint: None,
            sd_cli_path: None,
            sd_model_path: None,
            personal_context: String::new(),
            selected_model_id: "bonsai-4b".to_string(),
            external_base_url: None,
            external_model_name: None,
            llama_server_path: None,
            custom_instructions: String::new(),
            auto_apply_edits: false,
            harness_mode: "keel".to_string(),
            harness_pinned: false,
            custom_model_paths: HashMap::new(),
            recent_workspaces: Vec::new(),
            trusted_mcp_workspaces: Vec::new(),
            context_window: 0,
            run_where: default_auto_choice(),
            graphics_share: default_auto_choice(),
            mobile_host_enabled: false,
            run_in_background: false,
            mobile_host_port: default_mobile_host_port(),
            lan_host_enabled: false,
            lan_require_pin: true,
            lan_pairing_pin: None,
            code_profile: default_code_profile(),
        }
    }
}

impl DesktopConfig {
    pub fn normalize_workspace_key(workspace: &Path) -> String {
        crate::tools::plain_path(
            std::fs::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf()),
        )
        .to_string_lossy()
        .into_owned()
    }

    pub fn is_mcp_workspace_trusted(&self, workspace: &Path) -> bool {
        let key = Self::normalize_workspace_key(workspace);
        let raw = workspace.to_string_lossy();
        self.trusted_mcp_workspaces
            .iter()
            .any(|item| item == &key || item == raw.as_ref())
    }

    /// Code's canonical engine is the Keel CLI. An unpinned built-in choice moves
    /// there once, when `keel` is installed. A later Settings choice stays put.
    pub fn adopt_keel_cli_if_unpinned(&mut self, cli_available: bool) -> bool {
        if self.harness_pinned || !cli_available || self.harness_mode != "keel" {
            return false;
        }
        self.harness_mode = "keel-cli".to_string();
        self.harness_pinned = true;
        true
    }

    pub fn set_mcp_workspace_trusted(&mut self, workspace: &Path, trusted: bool) {
        let key = Self::normalize_workspace_key(workspace);
        let raw = workspace.to_string_lossy().into_owned();
        self.trusted_mcp_workspaces
            .retain(|item| item != &key && item != &raw);
        if trusted {
            self.trusted_mcp_workspaces.push(key);
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiToolLog {
    pub name: String,
    pub arguments: serde_json::Value,
    pub result: Option<String>,
    pub is_error: bool,
    #[serde(default)]
    pub edit_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub thinking: Option<String>,
    pub tool_calls: Vec<UiToolLog>,
    #[serde(default)]
    pub attachments: Vec<crate::documents::Document>,
    #[serde(default = "default_status")]
    pub status: String,
}

fn default_status() -> String {
    "complete".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatSession {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    pub app_preset: AppPreset,
    #[serde(default, deserialize_with = "crate::tools::read_plain_path")]
    pub workspace_path: Option<String>,
    #[serde(default)]
    pub keel_session_log: Option<PathBuf>,
    #[serde(default)]
    pub code_checkout: Option<crate::worktrees::CodeCheckout>,
    #[serde(default)]
    pub applied_code_patch: Option<crate::worktrees::CodePatch>,
    #[serde(default)]
    pub last_code_test: Option<crate::worktrees::CodeTestResult>,
    pub messages: Vec<UiMessage>,
    pub staged_edits: Vec<StagedEdit>,
    pub updated_at: u64,
    /// Tools the person allowed "for this chat", kept with the thread so an
    /// app restart doesn't ask again. Valid only for `allowed_tools_workspace`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "crate::tools::read_plain_path")]
    pub allowed_tools_workspace: Option<String>,
    /// Accounts this chat may read. Such a chat stays sealed for good: see
    /// [`crate::accounts`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<crate::accounts::Account>,
    /// Made by a timed Keelbot job, so Chat and Work don't open it by themselves.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scheduled: bool,
}

impl ChatSession {
    /// Tools allowed for this chat, if they were granted for its current folder.
    pub fn remembered_allowances(&self) -> std::collections::HashSet<String> {
        if self.allowed_tools_workspace == self.workspace_path {
            self.allowed_tools.iter().cloned().collect()
        } else {
            Default::default()
        }
    }

    /// Keep the chat's allowances (for its current folder) with the thread.
    pub fn remember_allowances(&mut self, tools: &std::collections::HashSet<String>) {
        let mut tools: Vec<String> = tools.iter().cloned().collect();
        tools.sort();
        self.allowed_tools_workspace = (!tools.is_empty())
            .then(|| self.workspace_path.clone())
            .flatten();
        self.allowed_tools = tools;
    }
}

impl ChatSession {
    /// Active working directory for tools: the detached Code worktree when present.
    pub fn active_workspace(&self) -> Option<PathBuf> {
        if self.app_preset == AppPreset::Code {
            if let Some(ref checkout) = self.code_checkout {
                return Some(checkout.isolated.clone());
            }
        }
        self.workspace_path.as_deref().map(PathBuf::from)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    pub app_preset: AppPreset,
    #[serde(default, deserialize_with = "crate::tools::read_plain_path")]
    pub workspace_path: Option<String>,
    pub message_count: usize,
    pub updated_at: u64,
    #[serde(default)]
    pub latest_reply_status: Option<String>,
    #[serde(default)]
    pub pending_edits: usize,
    #[serde(default)]
    pub scheduled: bool,
}

impl From<ChatSession> for SessionSummary {
    fn from(session: ChatSession) -> Self {
        let latest_reply_status = session
            .messages
            .iter()
            .rev()
            .find(|message| message.role == "assistant")
            .map(|message| message.status.clone());
        let pending_edits = session
            .staged_edits
            .iter()
            .filter(|edit| edit.status == crate::tools::StagedEditStatus::Pending)
            .count();
        Self {
            id: session.id,
            title: session.title,
            project_id: session.project_id,
            pinned: session.pinned,
            app_preset: session.app_preset,
            workspace_path: session.workspace_path,
            message_count: session.messages.len(),
            updated_at: session.updated_at,
            latest_reply_status,
            pending_edits,
            scheduled: session.scheduled,
        }
    }
}

pub fn default_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("keel-desktop")
}

pub fn default_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("keel-desktop")
}

/// Chats, memory and connector keys are for this user only. Closing the folders
/// also covers what earlier versions saved in them.
pub fn keep_folders_private() {
    for dir in [default_data_dir(), default_config_dir()] {
        if let Err(error) = make_private(&dir) {
            eprintln!("Could not make {} private: {error}", dir.display());
        }
    }
}

/// On Windows these folders are already inside the user's own profile.
fn make_private(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Model ids that left the catalog, with the entry an existing config should
/// follow instead. The files are the same kind of model; the id only named a
/// duplicate listing.
const RETIRED_MODEL_IDS: &[(&str, &str)] = &[("bonsai-27b", "bonsai-2.5-27b")];

/// Point a config that still selects a retired model id at its replacement.
fn migrate_selected_model(cfg: &mut DesktopConfig) {
    if let Some((_, replacement)) = RETIRED_MODEL_IDS
        .iter()
        .find(|(old, _)| *old == cfg.selected_model_id)
    {
        cfg.selected_model_id = (*replacement).to_string();
    }
}

pub fn load_config(config_dir: &Path) -> DesktopConfig {
    let path = config_dir.join("config.json");
    let mut cfg = match std::fs::read(&path) {
        Ok(raw) => serde_json::from_slice(&raw).unwrap_or_else(|_| {
            let (cfg, lost_something) = salvage_config(&raw);
            if lost_something {
                // The next save replaces the file, so keep what could not be read.
                let _ = std::fs::copy(&path, config_dir.join("config.unreadable.json"));
            }
            cfg
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => DesktopConfig::default(),
        Err(error) => {
            eprintln!("Could not read {}: {error}", path.display());
            DesktopConfig::default()
        }
    };
    migrate_selected_model(&mut cfg);
    for saved in [&mut cfg.recent_workspaces, &mut cfg.trusted_mcp_workspaces] {
        for folder in saved.iter_mut() {
            *folder = crate::tools::plain_path_text(std::mem::take(folder));
        }
    }
    join_memories(&mut cfg);
    cfg
}

/// Settings once had its own text beside the sidebar's Memory. Now there is only Memory.
fn join_memories(cfg: &mut DesktopConfig) {
    let from_settings = std::mem::take(&mut cfg.custom_instructions);
    let from_settings = from_settings.trim();
    let memory = cfg.personal_context.trim();
    if from_settings.is_empty() || memory.contains(from_settings) {
        return;
    }
    cfg.personal_context = format!("{from_settings}\n{memory}").trim().to_string();
}

/// Read a settings file one setting at a time, so a missing or damaged setting
/// only resets itself. The flag is true when something in the file was unusable.
fn salvage_config(raw: &[u8]) -> (DesktopConfig, bool) {
    let defaults = DesktopConfig::default();
    let Ok(serde_json::Value::Object(saved)) = serde_json::from_slice(raw) else {
        return (defaults, true);
    };
    let Ok(mut merged) = serde_json::to_value(&defaults) else {
        return (defaults, true);
    };
    let mut cfg = defaults;
    let mut lost_something = false;
    for (key, value) in saved {
        let previous = merged[&key].take();
        merged[&key] = value;
        match serde_json::from_value(merged.clone()) {
            Ok(next) => cfg = next,
            Err(_) => {
                merged[&key] = previous;
                lost_something = true;
            }
        }
    }
    (cfg, lost_something)
}

pub fn save_config(config_dir: &Path, cfg: &DesktopConfig) -> Result<()> {
    std::fs::create_dir_all(config_dir)?;
    let path = config_dir.join("config.json");
    crate::projects::write_json(&path, cfg)?;
    Ok(())
}

pub fn sessions_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("sessions")
}

pub fn save_session(data_dir: &Path, session: &ChatSession) -> Result<()> {
    let dir = sessions_dir(data_dir);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.json", session.id));
    crate::projects::valid_id(&session.id)?;
    crate::projects::write_json(&path, session)?;
    Ok(())
}

pub fn load_session(data_dir: &Path, id: &str) -> Result<ChatSession> {
    crate::projects::valid_id(id)?;
    let path = sessions_dir(data_dir).join(format!("{id}.json"));
    let raw = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&raw)?)
}

pub fn delete_session(data_dir: &Path, id: &str) -> Result<()> {
    crate::projects::valid_id(id)?;
    let path = sessions_dir(data_dir).join(format!("{id}.json"));
    if path.is_file() {
        let trash = data_dir.join("trash");
        std::fs::create_dir_all(&trash)?;
        std::fs::rename(path, trash.join(format!("{id}.json")))?;
    }
    Ok(())
}

/// Permanently removes all trashed session files and cleans up any detached
/// git worktrees owned by those sessions.
pub fn purge_trashed_sessions(data_dir: &Path) -> Result<usize> {
    let dir = data_dir.join("trash");
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(err.into()),
    };
    let mut purged = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = std::fs::read(&path) {
            if let Ok(session) = serde_json::from_slice::<ChatSession>(&raw) {
                if let Some(checkout) = session.code_checkout {
                    let _ = checkout.remove();
                }
            }
        }
        if std::fs::remove_file(&path).is_ok() {
            purged += 1;
        }
    }
    Ok(purged)
}

/// Cache format for the session list. Bump when entry fields change.
const SESSION_INDEX_VERSION: u32 = 1;

/// One cached session summary plus the text used for search.
///
/// The index exists because listing re-read and re-parsed every session file,
/// including attachment payloads; a cached summary only has to be rebuilt when
/// a file's size or mtime changes.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct SessionIndexEntry {
    id: String,
    title: String,
    project_id: Option<String>,
    pinned: bool,
    app_preset: AppPreset,
    #[serde(default, deserialize_with = "crate::tools::read_plain_path")]
    workspace_path: Option<String>,
    message_count: usize,
    updated_at: u64,
    #[serde(default)]
    latest_reply_status: Option<String>,
    #[serde(default)]
    pending_edits: usize,
    #[serde(default)]
    scheduled: bool,
    mtime_nanos: u64,
    size: u64,
    /// Lowercased message text and attachment names (never image pixels).
    search_text: String,
}

impl SessionIndexEntry {
    fn summary(&self) -> SessionSummary {
        SessionSummary {
            id: self.id.clone(),
            title: self.title.clone(),
            project_id: self.project_id.clone(),
            pinned: self.pinned,
            app_preset: self.app_preset,
            workspace_path: self.workspace_path.clone(),
            message_count: self.message_count,
            updated_at: self.updated_at,
            latest_reply_status: self.latest_reply_status.clone(),
            pending_edits: self.pending_edits,
            scheduled: self.scheduled,
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SessionIndexFile {
    version: u32,
    entries: Vec<SessionIndexEntry>,
}

fn session_index_path(data_dir: &Path) -> PathBuf {
    data_dir.join("session-index.json")
}

fn load_session_index(data_dir: &Path) -> HashMap<String, SessionIndexEntry> {
    let Ok(raw) = std::fs::read_to_string(session_index_path(data_dir)) else {
        return HashMap::new();
    };
    let Ok(file) = serde_json::from_str::<SessionIndexFile>(&raw) else {
        return HashMap::new();
    };
    if file.version != SESSION_INDEX_VERSION {
        return HashMap::new();
    }
    file.entries
        .into_iter()
        .map(|entry| (entry.id.clone(), entry))
        .collect()
}

fn save_session_index(data_dir: &Path, entries: &[SessionIndexEntry]) {
    let file = SessionIndexFile {
        version: SESSION_INDEX_VERSION,
        entries: entries.to_vec(),
    };
    // Best-effort: a read-only data dir must not break listing.
    let _ = crate::projects::write_json(&session_index_path(data_dir), &file);
}

fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let nanos = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos() as u64;
    Some((nanos, meta.len()))
}

/// Build the searchable text once per changed session file.
fn session_search_text(session: &ChatSession) -> String {
    const MAX_SEARCH_CHARS: usize = 512 * 1024;
    let mut out = String::new();
    for message in &session.messages {
        if !message.content.is_empty() {
            out.push_str(&message.content);
            out.push('\n');
        }
        for attachment in &message.attachments {
            out.push_str(&attachment.name);
            out.push('\n');
        }
        if out.len() >= MAX_SEARCH_CHARS {
            break;
        }
    }
    if out.len() > MAX_SEARCH_CHARS {
        let mut end = MAX_SEARCH_CHARS;
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    out.to_lowercase()
}

fn index_entry(session: ChatSession, mtime_nanos: u64, size: u64) -> SessionIndexEntry {
    let search_text = session_search_text(&session);
    let summary = SessionSummary::from(session);
    SessionIndexEntry {
        id: summary.id,
        title: summary.title,
        project_id: summary.project_id,
        pinned: summary.pinned,
        app_preset: summary.app_preset,
        workspace_path: summary.workspace_path,
        message_count: summary.message_count,
        updated_at: summary.updated_at,
        latest_reply_status: summary.latest_reply_status,
        pending_edits: summary.pending_edits,
        scheduled: summary.scheduled,
        mtime_nanos,
        size,
        search_text,
    }
}

/// Read every session summary through the on-disk index, re-parsing only files
/// whose size or mtime changed and pruning deleted ones.
fn scan_sessions(data_dir: &Path) -> Vec<SessionIndexEntry> {
    let dir = sessions_dir(data_dir);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut cached = load_session_index(data_dir);
    let mut fresh: Vec<SessionIndexEntry> = Vec::new();
    let mut changed = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some((mtime_nanos, size)) = file_stamp(&path) else {
            continue;
        };
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Some(hit) = cached.remove(id) {
            if hit.mtime_nanos == mtime_nanos && hit.size == size {
                fresh.push(hit);
                continue;
            }
            changed = true;
        } else {
            changed = true;
        }
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(session) = serde_json::from_str::<ChatSession>(&raw) {
                fresh.push(index_entry(session, mtime_nanos, size));
            }
        }
    }
    // Anything left in the cache no longer has a file.
    if !cached.is_empty() {
        changed = true;
    }
    fresh.sort_by_key(|b| (std::cmp::Reverse(b.pinned), std::cmp::Reverse(b.updated_at)));
    if changed {
        save_session_index(data_dir, &fresh);
    }
    fresh
}

pub fn list_sessions(data_dir: &Path) -> Vec<SessionSummary> {
    scan_sessions(data_dir)
        .iter()
        .map(SessionIndexEntry::summary)
        .collect()
}

/// Title and message-text search over the cached index.
///
/// Same matching rules the sidebar used before, without re-reading every
/// session file (or its attachment payloads) per keystroke.
pub fn search_sessions(
    data_dir: &Path,
    query: &str,
    project_id: Option<&str>,
) -> Vec<SessionSummary> {
    let query = query.trim().to_lowercase();
    scan_sessions(data_dir)
        .into_iter()
        .filter(|entry| {
            if let Some(project) = project_id {
                if entry.project_id.as_deref() != Some(project) {
                    return false;
                }
            }
            query.is_empty()
                || entry.title.to_lowercase().contains(&query)
                || entry.search_text.contains(&query)
        })
        .take(100)
        .map(|entry| entry.summary())
        .collect()
}

/// The sentences and lines of a message. "e.g. this" stays together, because
/// a new sentence starts with a capital letter or a number.
fn sentences(text: &str) -> Vec<Vec<&str>> {
    let mut all = Vec::new();
    for line in text.lines() {
        let mut words: Vec<&str> = Vec::new();
        for word in line.split_whitespace() {
            let ended = words.last().is_some_and(|w| w.ends_with(['.', '!', '?']));
            if ended && word.starts_with(|c: char| c.is_uppercase() || c.is_numeric()) {
                all.push(std::mem::take(&mut words));
            }
            // "a a yellow yacht" is a slip of the finger.
            if words.last().is_none_or(|w| !w.eq_ignore_ascii_case(word)) {
                words.push(word);
            }
        }
        all.push(words);
    }
    all.retain(|words| words.iter().any(|w| w.contains(char::is_alphanumeric)));
    all
}

/// A chat's name, from its first message: the first sentence that says what it
/// is about, without "Hi" and "Could you please".
pub fn tidy_chat_title(raw: &str, limit: usize) -> String {
    /// Fewer words than this, such as "The test", need the next sentence too.
    const ENOUGH_WORDS: usize = 3;
    const OPENERS: &[&[&str]] = &[
        &["i", "want", "you", "to"],
        &["i'd", "like", "you", "to"],
        &["can", "you"],
        &["could", "you"],
        &["would", "you"],
        &["will", "you"],
        &["help", "me"],
        &["please"],
        &["hey"],
        &["hi"],
        &["hello"],
        &["voisitko"],
        &["voitko"],
        &["hei"],
        &["moi"],
        &["terve"],
    ];
    const GREETINGS: &[&str] = &[
        "hi", "hey", "hello", "thanks", "hei", "moi", "terve", "kiitos", "keel",
    ];
    const TRAILING_FILLERS: &[&str] = &[
        "a", "an", "and", "the", "of", "to", "for", "in", "on", "with", "my", "or", "ja", "tai",
        "että", "sekä",
    ];

    fn bare(word: &str) -> String {
        word.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')
            .to_lowercase()
    }

    if limit == 0 {
        return String::new();
    }
    let mut all = sentences(raw);
    let greeting = |words: &Vec<&str>| words.iter().all(|w| GREETINGS.contains(&bare(w).as_str()));
    if !all.iter().all(greeting) {
        all.retain(|words| !greeting(words));
    }
    let mut short = String::new();
    let mut words: Vec<&str> = Vec::new();
    for mut sentence in all {
        while let Some(opener) = OPENERS.iter().find(|opener| {
            opener.len() < sentence.len()
                && sentence
                    .iter()
                    .zip(opener.iter())
                    .all(|(w, o)| bare(w) == *o)
        }) {
            sentence.drain(..opener.len());
        }
        if words.is_empty() {
            words = sentence;
        } else {
            let start = words.join(" ");
            short = format!("{}:", start.trim_end_matches(['.', '!', '?', ':', ',']));
            words = sentence;
            break;
        }
        if words.len() >= ENOUGH_WORDS {
            break;
        }
    }
    if !short.is_empty() {
        words.insert(0, &short);
    }

    let full = words.join(" ");
    let mut kept: Vec<&str> = Vec::new();
    let mut len = 0usize;
    for word in &words {
        let wlen = word.chars().count();
        let next_len = if kept.is_empty() {
            wlen
        } else {
            len + 1 + wlen
        };
        if next_len > limit {
            break;
        }
        kept.push(word);
        len = next_len;
    }

    let mut title = if kept.is_empty() {
        words
            .first()
            .map(|w| w.chars().take(limit).collect::<String>())
            .unwrap_or_default()
    } else {
        if kept.len() < words.len() {
            while kept.len() > 1
                && kept
                    .last()
                    .is_some_and(|w| TRAILING_FILLERS.contains(&bare(w).as_str()))
            {
                kept.pop();
            }
        }
        kept.join(" ")
    };

    if title.is_empty() {
        title = full.chars().take(limit).collect();
    }

    let trimmed =
        title.trim_matches(|c: char| matches!(c, '?' | '!' | '.' | ',' | ';' | ':' | ' '));
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

pub fn recover_interrupted(data: &Path) -> anyhow::Result<()> {
    for summary in list_sessions(data) {
        let mut session = match load_session(data, &summary.id) {
            Ok(session) => session,
            Err(error) => {
                eprintln!(
                    "Skipping unreadable session `{}` during recovery: {error}",
                    summary.id
                );
                continue;
            }
        };
        let mut changed = false;
        for message in &mut session.messages {
            if message.status == "streaming" {
                message.status = "failed".into();
                message.content.push_str("\n\nKeel closed before this reply finished. The partial answer and proposed edits have been kept.");
                changed = true;
            }
        }
        if changed {
            if let Err(error) = save_session(data, &session) {
                eprintln!("Could not save recovered session `{}`: {error}", summary.id);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn folders_saved_in_the_resolved_form_read_as_ordinary_ones() {
        let dir = std::env::temp_dir().join(format!("keel-plain-{}", uuid::Uuid::new_v4()));
        let id = uuid::Uuid::new_v4().to_string();
        std::fs::create_dir_all(sessions_dir(&dir)).unwrap();
        let old = serde_json::json!({
            "id": id, "title": "t", "app_preset": "general",
            "workspace_path": r"\\?\C:\Bills", "allowed_tools_workspace": r"\\?\C:\Bills",
            "messages": [], "staged_edits": [], "updated_at": 1
        });
        std::fs::write(
            sessions_dir(&dir).join(format!("{id}.json")),
            old.to_string(),
        )
        .unwrap();
        std::fs::write(
            dir.join("config.json"),
            serde_json::json!({"recent_workspaces": [r"\\?\C:\Bills"]}).to_string(),
        )
        .unwrap();
        let session = load_session(&dir, &id).unwrap();
        assert_eq!(session.workspace_path.as_deref(), Some(r"C:\Bills"));
        assert_eq!(session.allowed_tools_workspace, session.workspace_path);
        assert_eq!(
            list_sessions(&dir)[0].workspace_path.as_deref(),
            Some(r"C:\Bills")
        );
        assert_eq!(load_config(&dir).recent_workspaces, [r"C:\Bills"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn allow_for_this_chat_survives_a_reload_but_not_a_new_folder() {
        let dir = std::env::temp_dir().join(format!("keel_allow_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut sess: ChatSession = serde_json::from_value(serde_json::json!({
            "id": "s-allow", "title": "t", "app_preset": "code",
            "workspace_path": "/w/a", "messages": [], "staged_edits": [], "updated_at": 1
        }))
        .expect("a thread saved before this field existed still loads");
        assert!(sess.remembered_allowances().is_empty());

        sess.remember_allowances(&["shell".to_string(), "edit_file".to_string()].into());
        save_session(&dir, &sess).unwrap();
        let mut back = load_session(&dir, "s-allow").unwrap();
        let tools = back.remembered_allowances();
        assert!(
            tools.contains("shell") && tools.contains("edit_file"),
            "{tools:?}"
        );

        // Moving the chat to another folder doesn't carry the allowances along.
        back.workspace_path = Some("/w/b".into());
        assert!(back.remembered_allowances().is_empty());
        back.remember_allowances(&Default::default());
        assert!(back.allowed_tools.is_empty() && back.allowed_tools_workspace.is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn round_trips_config_and_sessions() {
        let dir = std::env::temp_dir().join(format!("keel_sess_test_{}", uuid::Uuid::new_v4()));
        let cfg = DesktopConfig {
            personal_context: "Be concise.".to_string(),
            ..Default::default()
        };
        save_config(&dir, &cfg).unwrap();
        let loaded = load_config(&dir);
        assert_eq!(loaded.personal_context, "Be concise.");

        let sess = ChatSession {
            id: "s1".to_string(),
            title: "Test".to_string(),
            project_id: None,
            pinned: false,
            app_preset: AppPreset::Docs,
            workspace_path: None,
            keel_session_log: None,
            code_checkout: None,
            applied_code_patch: None,
            last_code_test: None,
            messages: vec![],
            staged_edits: vec![],
            updated_at: 42,
            allowed_tools: Vec::new(),
            allowed_tools_workspace: None,
            accounts: Vec::new(),
            scheduled: false,
        };
        save_session(&dir, &sess).unwrap();
        let list = list_sessions(&dir);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Test");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_index_rebuilds_on_change_and_prunes_deleted() {
        let dir = std::env::temp_dir().join(format!("keel_idx_{}", uuid::Uuid::new_v4()));
        let mut session = ChatSession {
            id: "idx1".to_string(),
            title: "First title".to_string(),
            project_id: None,
            pinned: false,
            app_preset: AppPreset::Chat,
            workspace_path: None,
            keel_session_log: None,
            code_checkout: None,
            applied_code_patch: None,
            last_code_test: None,
            messages: vec![UiMessage {
                id: "m1".to_string(),
                role: "user".to_string(),
                content: "The buried word is LANTERN".to_string(),
                thinking: None,
                tool_calls: vec![],
                attachments: vec![],
                status: "complete".to_string(),
            }],
            staged_edits: vec![],
            updated_at: 1,
            allowed_tools: Vec::new(),
            allowed_tools_workspace: None,
            accounts: Vec::new(),
            scheduled: false,
        };
        save_session(&dir, &session).unwrap();
        let first = list_sessions(&dir);
        assert_eq!(first.len(), 1);
        assert!(dir.join("session-index.json").is_file(), "index written");

        // Same file, same stamp: the cache is used and still correct.
        assert_eq!(list_sessions(&dir)[0].title, "First title");

        // A real edit invalidates the cached entry.
        session.title = "Second title".to_string();
        session.updated_at = 2;
        save_session(&dir, &session).unwrap();
        let second = list_sessions(&dir);
        assert_eq!(second[0].title, "Second title");
        assert_eq!(second[0].message_count, 1);

        // Removing the file prunes it from the index.
        std::fs::remove_file(sessions_dir(&dir).join("idx1.json")).unwrap();
        assert!(list_sessions(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_uses_message_text_attachment_names_and_project_scope() {
        let dir = std::env::temp_dir().join(format!("keel_idx_search_{}", uuid::Uuid::new_v4()));
        let make =
            |id: &str, title: &str, project: Option<&str>, content: &str, attachment: &str| {
                ChatSession {
                    id: id.to_string(),
                    title: title.to_string(),
                    project_id: project.map(str::to_string),
                    pinned: false,
                    app_preset: AppPreset::Chat,
                    workspace_path: None,
                    keel_session_log: None,
                    code_checkout: None,
                    applied_code_patch: None,
                    last_code_test: None,
                    messages: vec![UiMessage {
                        id: "m".to_string(),
                        role: "user".to_string(),
                        content: content.to_string(),
                        thinking: None,
                        tool_calls: vec![],
                        attachments: vec![crate::documents::Document {
                            id: "d".to_string(),
                            name: attachment.to_string(),
                            kind: "text".to_string(),
                            text: String::new(),
                            truncated: false,
                            image_data_url: Some("data:image/png;base64,ZZZ".to_string()),
                            image_only: false,
                        }],
                        status: "complete".to_string(),
                    }],
                    staged_edits: vec![],
                    updated_at: 1,
                    allowed_tools: Vec::new(),
                    allowed_tools_workspace: None,
                    accounts: Vec::new(),
                    scheduled: false,
                }
            };
        save_session(
            &dir,
            &make("a", "Budget", None, "quarterly figures", "invoice.csv"),
        )
        .unwrap();
        save_session(
            &dir,
            &make("b", "Notes", Some("p1"), "the lantern story", "photo.png"),
        )
        .unwrap();

        let by_text = search_sessions(&dir, "LANTERN", None);
        assert_eq!(by_text.len(), 1);
        assert_eq!(by_text[0].id, "b");
        let by_attachment = search_sessions(&dir, "invoice.csv", None);
        assert_eq!(by_attachment.len(), 1);
        assert_eq!(by_attachment[0].id, "a");
        let by_title = search_sessions(&dir, "budget", None);
        assert_eq!(by_title[0].id, "a");
        assert!(search_sessions(&dir, "", Some("p1"))[0].id == "b");
        assert!(search_sessions(&dir, "", Some("nope")).is_empty());
        // Search text never contains the image payload.
        let index = std::fs::read_to_string(dir.join("session-index.json")).unwrap();
        assert!(!index.contains("ZZZ"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn older_config_keeps_the_selected_model_and_defaults_speed_choices() {
        let dir = std::env::temp_dir().join(format!("keel_cfg_old_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            r#"{"selected_model_id":"lfm3-1.7b","external_base_url":null,"external_model_name":null,"llama_server_path":"/kept/llama-server","custom_instructions":"","auto_apply_edits":false,"harness_mode":"keel","custom_model_paths":{},"recent_workspaces":[]}"#,
        )
        .unwrap();
        let mut loaded = load_config(&dir);
        assert!(!loaded.harness_pinned);
        assert!(!loaded.run_in_background);
        assert!(loaded.adopt_keel_cli_if_unpinned(true));
        assert_eq!(loaded.harness_mode, "keel-cli");
        assert!(!loaded.adopt_keel_cli_if_unpinned(true));
        loaded.harness_mode = "keel".into();
        assert!(!loaded.adopt_keel_cli_if_unpinned(true));
        assert_eq!(loaded.selected_model_id, "lfm3-1.7b");
        assert_eq!(loaded.run_where, "auto");
        assert_eq!(loaded.graphics_share, "auto");
        assert_eq!(
            loaded.llama_server_path.as_deref(),
            Some("/kept/llama-server")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_text_from_settings_moves_into_memory_once() {
        let dir = std::env::temp_dir().join(format!("keel_cfg_memory_{}", uuid::Uuid::new_v4()));
        for (settings, memory, joined) in [
            ("Answer in Finnish.\n", "", "Answer in Finnish."),
            ("", "I am vegetarian.", "I am vegetarian."),
            (
                "Answer in Finnish.",
                "I am vegetarian.",
                "Answer in Finnish.\nI am vegetarian.",
            ),
            ("I am vegetarian.", "I am vegetarian.", "I am vegetarian."),
        ] {
            let old = DesktopConfig {
                custom_instructions: settings.into(),
                personal_context: memory.into(),
                ..Default::default()
            };
            save_config(&dir, &old).unwrap();
            for _ in 0..2 {
                let loaded = load_config(&dir);
                assert_eq!(loaded.personal_context, joined);
                assert!(loaded.custom_instructions.is_empty());
                save_config(&dir, &loaded).unwrap();
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_or_damaged_setting_only_resets_itself() {
        let dir = std::env::temp_dir().join(format!("keel_cfg_salvage_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        let copy = dir.join("config.unreadable.json");

        // `custom_instructions` and `recent_workspaces` are missing: nothing is lost.
        std::fs::write(
            &path,
            r#"{"selected_model_id":"lfm3-1.7b","external_base_url":"http://127.0.0.1:1/v1","run_where":"graphics","harness_mode":"keel-cli"}"#,
        )
        .unwrap();
        let loaded = load_config(&dir);
        assert_eq!(loaded.selected_model_id, "lfm3-1.7b");
        assert_eq!(
            loaded.external_base_url.as_deref(),
            Some("http://127.0.0.1:1/v1")
        );
        assert_eq!(loaded.run_where, "graphics");
        assert_eq!(loaded.harness_mode, "keel-cli");
        assert!(!copy.exists());

        // One setting has the wrong type: it resets, the rest stay, the file is kept.
        let damaged = r#"{"selected_model_id":"lfm3-1.7b","mobile_host_port":"soon","personal_context":"Call me Sam"}"#;
        std::fs::write(&path, damaged).unwrap();
        let loaded = load_config(&dir);
        assert_eq!(loaded.selected_model_id, "lfm3-1.7b");
        assert_eq!(loaded.personal_context, "Call me Sam");
        assert_eq!(
            loaded.mobile_host_port,
            DesktopConfig::default().mobile_host_port
        );
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), damaged);

        // Not JSON at all: defaults, and the file is kept.
        std::fs::write(&path, "{\"selected_model_id\":\"lfm").unwrap();
        assert_eq!(load_config(&dir).selected_model_id, "bonsai-4b");
        assert_eq!(
            std::fs::read_to_string(&copy).unwrap(),
            "{\"selected_model_id\":\"lfm"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_config_pointing_at_the_retired_27b_follows_the_remaining_one() {
        let dir = std::env::temp_dir().join(format!("keel_cfg_retired_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = DesktopConfig {
            selected_model_id: "bonsai-27b".into(),
            ..DesktopConfig::default()
        };
        save_config(&dir, &cfg).unwrap();
        assert_eq!(load_config(&dir).selected_model_id, "bonsai-2.5-27b");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tidies_automatic_chat_titles() {
        assert_eq!(
            tidy_chat_title("Can you please make a a yellow yacht photo?", 60),
            "Make a yellow yacht photo"
        );
        assert_eq!(
            tidy_chat_title("Hey, could you summarize the quarterly financial report for the board of directors", 32),
            "Summarize the quarterly"
        );
        assert_eq!(
            tidy_chat_title("\n\n  fix login timeout\nmore details on line 2", 48),
            "Fix login timeout"
        );
        assert_eq!(tidy_chat_title("   ", 48), "");
        for (message, name) in [
            (
                "The test\n\nfails on login since Monday",
                "The test: fails on login since Monday",
            ),
            (
                "Hi! Thanks. Read the bills in this folder. Then add them up.",
                "Read the bills in this folder",
            ),
            (
                "Hei Keel! Voisitko kirjoittaa kirjeen vuokranantajalle?",
                "Kirjoittaa kirjeen vuokranantajalle",
            ),
            (
                "Compare v1.2 and v1.3, e.g. the speed",
                "Compare v1.2 and v1.3, e.g. the speed",
            ),
            ("Fix it", "Fix it"),
            ("Hello", "Hello"),
            ("---\nWhat is 5 + 5? 10 or 11?", "What is 5 + 5"),
        ] {
            assert_eq!(tidy_chat_title(message, 56), name);
        }
    }

    #[test]
    fn recover_interrupted_skips_unreadable_sessions_and_recovers_the_rest() {
        let dir = std::env::temp_dir().join(format!("keel_recover_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(sessions_dir(&dir)).unwrap();

        // A stray file with an invalid id (underscore) would make load_session fail;
        // recovery must log and continue so valid interrupted sessions still recover.
        let bad = serde_json::json!({
            "id": "bad_id",
            "title": "Stray",
            "app_preset": "general",
            "messages": [{"id": "m0", "role": "assistant", "content": "", "status": "streaming"}],
            "staged_edits": [],
            "updated_at": 100
        });
        std::fs::write(sessions_dir(&dir).join("bad_id.json"), bad.to_string()).unwrap();

        let good = ChatSession {
            id: "good-session".to_string(),
            title: "Interrupted".to_string(),
            project_id: None,
            pinned: false,
            app_preset: AppPreset::Chat,
            workspace_path: None,
            keel_session_log: None,
            code_checkout: None,
            applied_code_patch: None,
            last_code_test: None,
            messages: vec![UiMessage {
                id: "m1".to_string(),
                role: "assistant".to_string(),
                content: "Partial".to_string(),
                thinking: None,
                tool_calls: vec![],
                attachments: vec![],
                status: "streaming".to_string(),
            }],
            staged_edits: vec![],
            updated_at: 50,
            allowed_tools: Vec::new(),
            allowed_tools_workspace: None,
            accounts: Vec::new(),
            scheduled: false,
        };
        save_session(&dir, &good).unwrap();

        recover_interrupted(&dir).expect("recovery should not abort on a single unreadable file");
        let recovered = load_session(&dir, "good-session").unwrap();
        assert_eq!(recovered.messages[0].status, "failed");
        assert!(recovered.messages[0].content.contains("Keel closed"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_trashed_sessions_keeps_worktree_for_undo_then_removes_it() {
        let root = std::env::temp_dir().join(format!("keel_trash_wt_{}", uuid::Uuid::new_v4()));
        let data_dir = root.join("data");
        let repo = root.join("repo");
        let wt_dest = root.join("worktrees").join("code-1");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("README.md"), "hello\n").unwrap();
        let git = |args: &[&str]| {
            let status = crate::appimage::std_command("git")
                .current_dir(&repo)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        git(&["init"]);
        git(&["config", "user.name", "Keel Test"]);
        git(&["config", "user.email", "test@example.invalid"]);
        git(&["add", "README.md"]);
        git(&["commit", "-m", "init"]);

        let checkout = crate::worktrees::CodeCheckout::create(&repo, &wt_dest).unwrap();
        assert!(checkout.isolated.is_dir());

        let session = ChatSession {
            id: "trash-wt-session".to_string(),
            title: "Code".to_string(),
            project_id: None,
            pinned: false,
            app_preset: AppPreset::Code,
            workspace_path: Some(repo.to_string_lossy().into_owned()),
            keel_session_log: None,
            code_checkout: Some(checkout.clone()),
            applied_code_patch: None,
            last_code_test: None,
            messages: vec![],
            staged_edits: vec![],
            updated_at: 10,
            allowed_tools: Vec::new(),
            allowed_tools_workspace: None,
            accounts: Vec::new(),
            scheduled: false,
        };
        save_session(&data_dir, &session).unwrap();

        // Moving to trash preserves the worktree so Undo/Restore still works.
        delete_session(&data_dir, &session.id).unwrap();
        assert!(checkout.isolated.is_dir());
        assert!(data_dir.join("trash/trash-wt-session.json").is_file());

        // Emptying trash removes both the session file and the detached worktree.
        let purged = purge_trashed_sessions(&data_dir).unwrap();
        assert_eq!(purged, 1);
        assert!(!checkout.isolated.exists());
        assert!(!data_dir.join("trash/trash-wt-session.json").exists());
        let list = crate::appimage::std_command("git")
            .current_dir(&repo)
            .args(["worktree", "list", "--porcelain"])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&list.stdout);
        assert_eq!(stdout.matches("worktree ").count(), 1, "{stdout}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
