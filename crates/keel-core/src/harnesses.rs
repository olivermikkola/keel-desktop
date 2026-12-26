use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::watch;

use crate::agent::{AgentEvent, ApprovalDecision};
use crate::sessions::UiMessage;
use crate::tools::{StagedEdit, StagedEditKind, StagedEditStatus};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessOption {
    pub id: String,
    pub name: String,
    pub description: String,
    pub available: bool,
    pub binary_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeExecutionBoundary {
    pub can_run_commands: bool,
    pub sandbox: String,
    pub notice: Option<String>,
}

/// Evaluate whether Code mode may run shell commands on this platform.
/// On macOS, command execution requires both Seatbelt (`/usr/bin/sandbox-exec`)
/// and an installed Keel CLI; otherwise Code mode stays in inspect-and-propose mode.
/// On Windows there is no landlock/seatbelt; commands may run with approvals only
/// with the built-in or a compatible CLI engine.
pub fn code_execution_boundary() -> CodeExecutionBoundary {
    let has_sandbox_exec = Path::new("/usr/bin/sandbox-exec").is_file();
    let has_keel_cli = find_on_path("keel").is_some();
    code_execution_boundary_for(std::env::consts::OS, has_sandbox_exec, has_keel_cli)
}

pub fn code_execution_boundary_for(
    os: &str,
    has_sandbox_exec: bool,
    has_keel_cli: bool,
) -> CodeExecutionBoundary {
    match os {
        "linux" if has_keel_cli => CodeExecutionBoundary {
            can_run_commands: true,
            sandbox: "landlock".into(),
            notice: None,
        },
        "linux" => CodeExecutionBoundary {
            can_run_commands: true,
            sandbox: "none".into(),
            notice: Some(
                "Built-in shell commands on Linux need your approval and are not OS-sandboxed. Install the Keel CLI for Landlock confinement."
                    .into(),
            ),
        },
        "macos" if has_sandbox_exec && has_keel_cli => CodeExecutionBoundary {
            can_run_commands: true,
            sandbox: "seatbelt".into(),
            notice: None,
        },
        "macos" => CodeExecutionBoundary {
            can_run_commands: false,
            sandbox: "none".into(),
            notice: Some(
                "Shell commands are off on this Mac until a confined Keel CLI is installed. You can still inspect files and propose edits."
                    .into(),
            ),
        },
        "windows" => {
            // Honest: Windows has no Desktop-enforced OS sandbox equivalent to
            // landlock/seatbelt. Prefer Keel CLI (stdio approvals) when present.
            let notice = if has_keel_cli {
                "Windows has no landlock or Seatbelt confinement. Prefer Keel CLI for Code (stdio approvals); shell commands still need your approval and are not OS-sandboxed."
            } else {
                "Windows has no landlock or Seatbelt confinement. Install the Keel CLI for Code when possible; shell commands need your approval and are not OS-sandboxed."
            };
            CodeExecutionBoundary {
                can_run_commands: true,
                sandbox: "none".into(),
                notice: Some(notice.into()),
            }
        }
        _ => CodeExecutionBoundary {
            can_run_commands: true,
            sandbox: "approval-only".into(),
            notice: Some(
                "Shell commands require explicit per-command approval on this platform.".into(),
            ),
        },
    }
}

/// Lists built-in Keel Harness plus any installed external CLI coding agents.
///
/// When the standalone `keel` binary is on PATH, **Keel CLI** is listed
/// immediately after the built-in harness. Its protocol is checked when a turn starts.
pub fn detect_harnesses() -> Vec<HarnessOption> {
    let mut list = vec![HarnessOption {
        id: "keel".to_string(),
        name: "Keel Harness".to_string(),
        description:
            "Built-in small-model engine with staged diffs, SQLite/CSV sandbox, and stdio MCP. Used when Keel Code is not installed, or when you choose it in Settings."
                .to_string(),
        available: true,
        binary_path: None,
    }];

    let keel_bin = find_on_path("keel");
    list.push(HarnessOption {
        id: "keel-cli".to_string(),
        name: "Keel Code (CLI)".to_string(),
        description: if keel_bin.is_some() {
            "Requires a current Keel Code CLI (`keel`). Streams tools, requests approvals in the app, and resumes the same JSONL journal in the terminal."
                .to_string()
        } else {
            "Canonical coding engine. Install Keel Code (`keel`) on PATH to use it from Code."
                .to_string()
        },
        available: keel_bin.is_some(),
        binary_path: keel_bin.map(|p| p.to_string_lossy().to_string()),
    });

    let others = [
        (
            "opencode",
            "OpenCode",
            "Route workspace prompts through the installed `opencode` CLI",
        ),
        (
            "claude",
            "Claude Code",
            "Route workspace prompts through the installed `claude` CLI",
        ),
    ];

    for (id, name, desc) in others {
        let bin = find_on_path(id);
        list.push(HarnessOption {
            id: id.to_string(),
            name: name.to_string(),
            description: desc.to_string(),
            available: bin.is_some(),
            binary_path: bin.map(|p| p.to_string_lossy().to_string()),
        });
    }

    list
}

fn windows_exe_names(bin: &str) -> Vec<String> {
    vec![
        format!("{bin}.exe"),
        format!("{bin}.cmd"),
        format!("{bin}.bat"),
        bin.to_string(),
    ]
}

/// Typical Windows package-manager / install shim dirs under the user profile.
/// Extracted so Linux CI can assert the candidate list without a Windows host.
fn windows_home_shim_dirs(home: &Path) -> Vec<PathBuf> {
    [
        PathBuf::from(r"scoop\shims"),
        PathBuf::from(r".keel\bin"),
        PathBuf::from(r"AppData\Local\Microsoft\WinGet\Links"),
        PathBuf::from(r"AppData\Local\Programs\keel"),
        PathBuf::from(r"AppData\Local\keel\bin"),
    ]
    .into_iter()
    .map(|extra| home.join(extra))
    .collect()
}

/// Typical Windows shim dirs under `%LOCALAPPDATA%`.
fn windows_local_appdata_shim_dirs(local: &Path) -> Vec<PathBuf> {
    [
        PathBuf::from(r"Microsoft\WinGet\Links"),
        PathBuf::from(r"Programs\keel"),
        PathBuf::from(r"keel\bin"),
    ]
    .into_iter()
    .map(|extra| local.join(extra))
    .collect()
}

#[cfg(test)]
fn first_existing_in_dir(dir: &Path, names: &[String]) -> Option<PathBuf> {
    for name in names {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// A `keel` name that only forwards to Hermes is not the Keel Code CLI.
fn is_keel_code_binary(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 512];
    let n = std::io::Read::read(&mut file, &mut head).unwrap_or(0);
    let text = String::from_utf8_lossy(&head[..n]).to_ascii_lowercase();
    !(text.starts_with("#!") && text.contains("hermes"))
}

fn find_named_in_dir(dir: &Path, names: &[String], bin: &str) -> Option<PathBuf> {
    for name in names {
        let candidate = dir.join(name);
        if !candidate.is_file() {
            continue;
        }
        if bin == "keel" && !is_keel_code_binary(&candidate) {
            continue;
        }
        return Some(candidate);
    }
    None
}

fn find_on_path(bin: &str) -> Option<PathBuf> {
    find_in_places(
        bin,
        &SearchPlaces {
            path: std::env::var_os("PATH"),
            home: dirs::home_dir(),
            desktop_cli: desktop_cli_dir(),
            local_appdata: std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
        },
    )
}

/// Where [`find_on_path`] looks, so tests can pass their own places instead
/// of changing the process-wide `PATH` and `HOME` that other tests rely on.
struct SearchPlaces {
    path: Option<std::ffi::OsString>,
    home: Option<PathBuf>,
    desktop_cli: Option<PathBuf>,
    local_appdata: Option<PathBuf>,
}

fn find_in_places(bin: &str, places: &SearchPlaces) -> Option<PathBuf> {
    let names = if cfg!(target_os = "windows") {
        windows_exe_names(bin)
    } else {
        vec![bin.to_string()]
    };
    // Desktop's private copy of Keel Code wins so a different `keel` on PATH
    // cannot shadow the binary the user picked in Find Keel Code…
    if bin == "keel" {
        if let Some(dir) = &places.desktop_cli {
            if let Some(found) = find_named_in_dir(dir, &names, bin) {
                return Some(found);
            }
        }
    }
    if let Some(path_var) = &places.path {
        for dir in std::env::split_paths(path_var) {
            if let Some(found) = find_named_in_dir(&dir, &names, bin) {
                return Some(found);
            }
        }
    }
    if let Some(home) = &places.home {
        for extra in [".local/bin", ".cargo/bin", ".bun/bin"] {
            if let Some(found) = find_named_in_dir(&home.join(extra), &names, bin) {
                return Some(found);
            }
        }
        // Typical Windows install / package-manager shim locations outside PATH.
        if cfg!(target_os = "windows") {
            for dir in windows_home_shim_dirs(home) {
                if let Some(found) = find_named_in_dir(&dir, &names, bin) {
                    return Some(found);
                }
            }
        }
    }
    if bin != "keel" {
        if let Some(dir) = &places.desktop_cli {
            if let Some(found) = find_named_in_dir(dir, &names, bin) {
                return Some(found);
            }
        }
    }
    if cfg!(target_os = "windows") {
        if let Some(local) = &places.local_appdata {
            for dir in windows_local_appdata_shim_dirs(local) {
                if let Some(found) = find_named_in_dir(&dir, &names, bin) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// Directory Desktop owns for a Keel Code CLI copy (`<data>/keel-desktop/cli`).
pub fn desktop_cli_dir() -> Option<PathBuf> {
    dirs::data_local_dir().map(|dir| dir.join("keel-desktop").join("cli"))
}

/// Copy a user-picked `keel` binary into Desktop's private CLI directory.
///
/// A Hermes/other profile shim named `keel` on PATH can shadow the real binary;
/// placing the real one here gives Desktop a stable, non-shadowed engine.
pub fn install_cli_binary_into(dir: &Path, src: &Path) -> Result<PathBuf> {
    if !src.is_file() {
        bail!("Choose the keel executable file, not a folder.");
    }
    if cfg!(windows)
        && src
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| ["cmd", "bat", "ps1"].contains(&e.to_ascii_lowercase().as_str()))
    {
        bail!("Choose keel.exe itself, not a script shim (.cmd/.bat/.ps1).");
    }
    let meta = std::fs::metadata(src).context("read the chosen keel binary")?;
    if meta.len() == 0 {
        bail!("That file is empty.");
    }
    std::fs::create_dir_all(dir).context("create the Desktop CLI directory")?;
    let name = if cfg!(windows) { "keel.exe" } else { "keel" };
    let dest = dir.join(name);
    if src.canonicalize().ok().as_deref() != dest.canonicalize().ok().as_deref() {
        std::fs::copy(src, &dest).context("copy the keel binary")?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&dest)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&dest, perms)?;
    }
    Ok(dest)
}

/// Copy a picked binary into [`desktop_cli_dir`].
pub fn install_desktop_cli(src: &Path) -> Result<PathBuf> {
    let dir = desktop_cli_dir().context("no Desktop data directory on this system")?;
    install_cli_binary_into(&dir, src)
}

/// Default Keel CLI journal folder (`~/.keel/sessions`) when it exists.
pub fn default_keel_sessions_dir() -> Option<std::path::PathBuf> {
    let sessions = keel_sessions_dir()?;
    sessions.is_dir().then_some(sessions)
}

/// Home used for Keel CLI journal paths.
///
/// Prefers `KEEL_HOME` when set (tests / portable layouts). Falls back to
/// `dirs::home_dir()` — on Windows that uses the Known Folder API and does
/// **not** honor `USERPROFILE`/`HOME` overrides.
fn keel_home_dir() -> Option<std::path::PathBuf> {
    if let Some(override_home) = std::env::var_os("KEEL_HOME") {
        let path = std::path::PathBuf::from(override_home);
        if !path.as_os_str().is_empty() {
            return Some(path);
        }
    }
    dirs::home_dir()
}

/// Path of the Keel CLI journal folder (`~/.keel/sessions`), whether or not it exists yet.
pub fn keel_sessions_dir() -> Option<std::path::PathBuf> {
    Some(keel_home_dir()?.join(".keel").join("sessions"))
}

/// Create `~/.keel/sessions` if needed so Desktop can export a journal for the CLI.
pub fn ensure_keel_sessions_dir() -> Result<PathBuf> {
    let sessions = keel_sessions_dir().context("Home directory is unavailable")?;
    std::fs::create_dir_all(&sessions).context("Creating ~/.keel/sessions")?;
    Ok(sessions)
}

const MAX_JOURNAL_BYTES: u64 = 64 * 1024 * 1024;

/// Confirm a path is a regular Keel journal file before revealing or exporting it.
pub fn validate_keel_session_log(path: &Path) -> Result<PathBuf> {
    let path = path
        .canonicalize()
        .with_context(|| format!("Cannot find Keel session journal at {}", path.display()))?;
    let meta = std::fs::metadata(&path).context("Cannot read Keel session journal")?;
    if !meta.is_file() {
        bail!("Keel session journal is not a regular file");
    }
    if meta.len() > MAX_JOURNAL_BYTES {
        bail!("Keel session journal is larger than 64 MB");
    }
    Ok(path)
}

/// Build a filesystem-safe basename for an exported Desktop journal copy.
pub fn safe_journal_export_name(session_id: &str, title: &str) -> String {
    let id: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(36)
        .collect();
    let id = if id.is_empty() {
        "session".to_string()
    } else {
        id
    };
    let title_part: String = title
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(40)
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    if title_part.is_empty() {
        format!("keel-desktop-{id}.jsonl")
    } else {
        format!("keel-desktop-{id}-{title_part}.jsonl")
    }
}

/// Copy a validated journal into `~/.keel/sessions` under a safe name.
pub fn export_keel_session_log(source: &Path, session_id: &str, title: &str) -> Result<PathBuf> {
    let source = validate_keel_session_log(source)?;
    let dest_dir = ensure_keel_sessions_dir()?;
    if dest_dir
        .canonicalize()
        .is_ok_and(|dir| source.parent() == Some(dir.as_path()))
    {
        // Already where the terminal looks: hand out the live file, not a copy
        // that would drift from this thread.
        return Ok(source);
    }
    let dest = dest_dir.join(safe_journal_export_name(session_id, title));
    if source == dest {
        return Ok(dest);
    }
    std::fs::copy(&source, &dest).context("Copying Keel session journal")?;
    Ok(dest)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeelTurnOutcome {
    pub answer: String,
    pub context_tokens: u64,
}

pub struct KeelCliTurn<'a> {
    pub root: &'a Path,
    pub log: &'a Path,
    pub prompt: &'a str,
    pub base_url: &'a str,
    pub model: &'a str,
    /// Optional context window budget (`--max-context-tokens`).
    pub max_context_tokens: Option<usize>,
    /// Stage file edits in Keel CLI's in-memory shadow VFS (`--shadow`) for Diff review.
    pub shadow: bool,
}

const MAX_EVENT_BYTES: u64 = 1024 * 1024;
/// A Code turn may run as long as the CLI keeps reporting progress. Only
/// silence counts: slow local models (a 27B on CPU takes ~90 s to its first
/// token) and time spent waiting for the person to approve never end a turn.
const IDLE_TIMEOUT: Duration = Duration::from_secs(600);
const EXIT_GRACE: Duration = Duration::from_secs(5);

/// Unix stop sends SIGINT (`sigint-shell-v1`) before the grace wait; Windows
/// does not invent a SIGINT equivalent and falls through to grace → kill.
fn keel_cli_stop_sends_sigint() -> bool {
    cfg!(unix)
}

/// After the turn future settles (including stop → [`Ok(None)`]), optionally
/// SIGINT, then grace-wait / kill the child. `send_sigint = false` is the
/// Windows path: no libc SIGINT, just drop stdin → grace → `child.kill()`.
async fn reap_keel_cli_after_turn<T>(
    mut child: tokio::process::Child,
    stdin: tokio::process::ChildStdin,
    drain: tokio::task::JoinHandle<std::io::Result<u64>>,
    result: Result<Option<T>>,
    send_sigint: bool,
    grace: Duration,
) -> Result<Option<T>> {
    if send_sigint && !matches!(result, Ok(Some(_))) {
        #[cfg(unix)]
        if let Some(pid) = child.id().and_then(|p| libc::pid_t::try_from(p).ok()) {
            if pid > 0 {
                // The Child still owns this PID until wait or kill completes.
                unsafe { libc::kill(pid, libc::SIGINT) };
            }
        }
    }
    drop(stdin);
    let status = match tokio::time::timeout(grace, child.wait()).await {
        Ok(status) => status?,
        Err(_) => {
            child.kill().await.context("Stopping the Keel CLI")?;
            drain.abort();
            return result.and_then(|answer| {
                if answer.is_some() {
                    bail!("Keel CLI did not exit after reporting a result");
                }
                Ok(None)
            });
        }
    };
    let _ = tokio::time::timeout(grace, drain).await;
    if matches!(result, Ok(Some(_))) && !status.success() {
        bail!("Keel CLI exited unsuccessfully ({status})");
    }
    result
}

/// Build a Code-mode Desktop session from a Keel CLI journal under
/// `~/.keel/sessions` (or any validated JSONL path). Used by the import picker
/// after the user selects a file; kept dialog-free so tests can cover the
/// Code preset, title truncation, workspace binding, and journal path retention.
pub fn chat_session_from_keel_journal(
    journal: &Path,
    workspace_root: &Path,
) -> Result<crate::sessions::ChatSession> {
    use crate::apps::AppPreset;
    use crate::sessions::ChatSession;

    let path = journal
        .canonicalize()
        .with_context(|| format!("Cannot find Keel session journal at {}", journal.display()))?;
    let messages = read_keel_session(&path)?;
    let title = messages
        .iter()
        .find(|message| message.role == "user")
        .map(|message| message.content.chars().take(48).collect())
        .unwrap_or_else(|| "Keel CLI session".to_string());
    let updated_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Ok(ChatSession {
        id: uuid::Uuid::new_v4().to_string(),
        title,
        project_id: None,
        pinned: false,
        app_preset: AppPreset::Code,
        workspace_path: Some(workspace_root.to_string_lossy().into_owned()),
        keel_session_log: Some(path),
        code_checkout: None,
        applied_code_patch: None,
        last_code_test: None,
        messages,
        staged_edits: Vec::new(),
        updated_at,
        allowed_tools: Vec::new(),
        allowed_tools_workspace: None,
        accounts: Vec::new(),
        scheduled: false,
    })
}

/// Confirm a Code session has a reveal/exportable Keel CLI journal.
pub fn require_code_session_journal(session: &crate::sessions::ChatSession) -> Result<PathBuf> {
    use crate::apps::AppPreset;

    if session.app_preset != AppPreset::Code {
        bail!("Journal handoff is only available for Code sessions.");
    }
    let Some(log) = session.keel_session_log.as_ref() else {
        bail!(
            "This Code thread has no Keel CLI journal yet. Start a turn with Engine for Code mode set to Keel CLI, or use Open CLI session to import one."
        );
    };
    validate_keel_session_log(log)
}

/// Project a Keel journal for display: one user bubble per prompt and one
/// assistant bubble per turn, with each tool call and its result attached.
/// Reads both the current CLI shape (tool calls on the assistant entry, results
/// as `{id, content}`) and older journals that put the name on the tool entry.
pub fn read_keel_session(path: &Path) -> Result<Vec<UiMessage>> {
    use std::io::{BufRead, Read};

    let file = std::fs::File::open(path).context("Cannot open Keel session log")?;
    if !file.metadata()?.is_file() || file.metadata()?.len() > MAX_JOURNAL_BYTES {
        bail!("Select a regular Keel JSONL file smaller than 64 MB");
    }
    let mut reader = std::io::BufReader::new(file.take(MAX_JOURNAL_BYTES + 1));
    let mut entries = Vec::new();
    let mut line = Vec::new();
    let mut read = 0u64;
    loop {
        line.clear();
        let n = (&mut reader)
            .take(MAX_EVENT_BYTES + 1)
            .read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        read += n as u64;
        if n as u64 > MAX_EVENT_BYTES || read > MAX_JOURNAL_BYTES {
            bail!("Keel session log exceeded the read limit");
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let entry: Value =
            serde_json::from_slice(&line).context("Invalid entry in Keel session log")?;
        entries.push(entry);
    }
    let messages = project_keel_journal(&entries)?;
    if !messages.iter().any(|message| message.role == "user") {
        bail!("Keel session log has no conversation to open");
    }
    Ok(messages)
}

fn journal_message(role: &str) -> UiMessage {
    UiMessage {
        id: uuid::Uuid::new_v4().to_string(),
        role: role.into(),
        content: String::new(),
        thinking: None,
        tool_calls: vec![],
        attachments: vec![],
        status: "complete".into(),
    }
}

fn project_keel_journal(entries: &[Value]) -> Result<Vec<UiMessage>> {
    let mut messages: Vec<UiMessage> = Vec::new();
    // Tool call id → (message index, tool index) for results that arrive later.
    let mut open_calls = HashMap::<String, (usize, usize)>::new();
    fn current_assistant(messages: &mut Vec<UiMessage>) -> usize {
        if messages.last().map(|m| m.role.as_str()) != Some("assistant") {
            messages.push(journal_message("assistant"));
        }
        messages.len() - 1
    }
    for entry in entries {
        let kind = entry["kind"]
            .as_str()
            .context("File is not a Keel session log")?;
        let data = &entry["data"];
        match kind {
            "user" => {
                let text = data["text"]
                    .as_str()
                    .context("Invalid conversation message in Keel session log")?;
                if text.trim().is_empty() {
                    continue;
                }
                let mut message = journal_message("user");
                message.content = text.into();
                messages.push(message);
                open_calls.clear();
            }
            "assistant" => {
                let text = data["text"]
                    .as_str()
                    .context("Invalid conversation message in Keel session log")?;
                let calls = data["tool_calls"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                if text.trim().is_empty() && calls.is_empty() {
                    continue;
                }
                let index = current_assistant(&mut messages);
                let message = &mut messages[index];
                if !text.trim().is_empty() {
                    if !message.content.is_empty() {
                        message.content.push_str("\n\n");
                    }
                    message.content.push_str(text.trim());
                }
                for call in calls {
                    let Some(name) = call["name"].as_str().filter(|n| !n.trim().is_empty()) else {
                        continue;
                    };
                    message.tool_calls.push(crate::sessions::UiToolLog {
                        name: name.into(),
                        arguments: call
                            .get("args")
                            .or_else(|| call.get("arguments"))
                            .cloned()
                            .unwrap_or_else(|| Value::Object(Default::default())),
                        result: None,
                        is_error: false,
                        edit_id: None,
                    });
                    if let Some(id) = call["id"].as_str() {
                        open_calls.insert(id.into(), (index, message.tool_calls.len() - 1));
                    }
                }
            }
            "tool" => {
                if let Some((message, tool)) =
                    data["id"].as_str().and_then(|id| open_calls.remove(id))
                {
                    let result = journal_tool_result(data);
                    let log = &mut messages[message].tool_calls[tool];
                    log.is_error = result.as_deref().is_some_and(is_error_output);
                    log.result = result;
                } else if let Some(log) = tool_log_from_journal_data(data) {
                    let index = current_assistant(&mut messages);
                    messages[index].tool_calls.push(log);
                }
            }
            _ => continue,
        }
    }
    Ok(messages)
}

fn journal_tool_result(data: &Value) -> Option<String> {
    data.get("content")
        .or_else(|| data.get("output"))
        .or_else(|| data.get("result"))
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .unwrap_or_else(|| v.to_string())
        })
}

fn is_error_output(result: &str) -> bool {
    // The engine reports a command that ran but failed as `exit: 1\nstdout:…`.
    let failed_command = result
        .strip_prefix("exit: ")
        .and_then(|rest| rest.split_once("\nstdout:"))
        .is_some_and(|(code, _)| code != "0");
    failed_command || result.starts_with("error:") || result.starts_with("[Denied")
}

/// Pull in turns another program (normally `keel` in a terminal) added to this
/// thread's journal since Desktop last ran it. Walks backwards from Desktop's
/// latest user prompt so an unsent/failed Desktop prompt does not block syncing
/// later terminal turns. Returns how many messages were added. Never rewrites
/// existing messages.
pub fn sync_keel_journal(session: &mut crate::sessions::ChatSession) -> Result<usize> {
    let Some(log) = session.keel_session_log.clone() else {
        return Ok(0);
    };
    if !log.is_file() {
        return Ok(0);
    }
    let journal = read_keel_session(&log)?;
    let anchor_index = session
        .messages
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, m)| m.role == "user")
        .find_map(|(idx, anchor)| {
            // The same prompt can repeat ("continue"), so match by occurrence count.
            let occurrence = session.messages[..=idx]
                .iter()
                .filter(|m| m.role == "user" && m.content == anchor.content)
                .count();
            journal
                .iter()
                .enumerate()
                .filter(|(_, m)| m.role == "user" && m.content == anchor.content)
                .nth(occurrence - 1)
                .map(|(index, _)| index)
        });
    let Some(anchor_index) = anchor_index else {
        return Ok(0);
    };
    let Some(next_prompt) = journal[anchor_index + 1..]
        .iter()
        .position(|m| m.role == "user")
        .map(|offset| anchor_index + 1 + offset)
    else {
        return Ok(0);
    };
    let added = journal.len() - next_prompt;
    session
        .messages
        .extend(journal.into_iter().skip(next_prompt));
    Ok(added)
}

/// Where a new Desktop Code thread keeps its Keel journal: in the CLI's own
/// session folder, so `keel tui` lists it and `keel run --resume` continues it.
/// The `keel-desktop-` prefix tells the CLI not to prune it with its own runs.
pub fn desktop_thread_journal(session_id: &str) -> Option<PathBuf> {
    let dir = ensure_keel_sessions_dir().ok()?;
    let id: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(36)
        .collect();
    (!id.is_empty()).then(|| dir.join(format!("keel-desktop-{id}.jsonl")))
}

fn tool_log_from_journal_data(data: &Value) -> Option<crate::sessions::UiToolLog> {
    let name = data
        .get("name")
        .or_else(|| data.get("tool"))
        .and_then(Value::as_str)?
        .to_string();
    if name.trim().is_empty() {
        return None;
    }
    let arguments = data
        .get("arguments")
        .or_else(|| data.get("args"))
        .cloned()
        .unwrap_or_else(|| Value::Object(Default::default()));
    let result = journal_tool_result(data);
    let is_error = result.as_deref().is_some_and(is_error_output);
    Some(crate::sessions::UiToolLog {
        name,
        arguments,
        result,
        is_error,
        edit_id: None,
    })
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
enum KeelEvent {
    Capabilities {
        approval_protocol: String,
        stop_protocol: Option<String>,
        #[serde(default)]
        sandbox: Option<String>,
        /// Present on current Keel CLI builds; ignored for handshake.
        #[serde(default)]
        context_window: Option<u64>,
    },
    Text {
        content: String,
    },
    Reasoning {
        content: String,
    },
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
    },
    ToolResult {
        id: String,
        output: String,
    },
    ApprovalRequest {
        protocol: String,
        id: String,
        tool_call_id: String,
        tool: String,
        arguments: Value,
    },
    SentinelVeto {
        tool_name: String,
        reason: String,
    },
    TurnSummary {
        summary: Value,
    },
    SubagentStart {
        #[serde(default)]
        label: String,
    },
    SubagentEnd {
        #[serde(default)]
        label: String,
    },
    Done {
        status: String,
        answer: Option<String>,
        error: Option<String>,
    },
    /// Dedicated Diff/--shadow event from Keel CLI (`write_file` / `edit_file` / `patch_file`).
    /// Shape matches olivermikkola/keel#83: path + unified diff (+ optional tool_call_id).
    FileEdit {
        path: String,
        diff: String,
        #[serde(default)]
        tool_call_id: Option<String>,
    },
    #[serde(other)]
    Other,
}

/// Build a staged edit from a CLI `file_edit` NDJSON/ACP event.
/// When `shadow` is true, Keel CLI buffered the edit in memory (`--shadow`), so
/// nothing touched disk yet and Desktop stages it as `Pending` for Approve/Reject.
/// Otherwise the CLI already wrote it to disk (`Applied`, reversible via Undo).
fn staged_edit_from_cli_file_edit(
    path: String,
    diff: String,
    tool_call_id: Option<String>,
    shadow: bool,
) -> StagedEdit {
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in diff.lines() {
        if line.starts_with("+++") || line.starts_with("---") || line.starts_with("@@") {
            continue;
        }
        if line.starts_with('+') {
            added += 1;
        } else if line.starts_with('-') {
            removed += 1;
        }
    }
    let kind = if removed == 0 && added > 0 && diff.contains("--- /dev/null") {
        StagedEditKind::Create
    } else if added == 0 && removed > 0 && diff.contains("+++ /dev/null") {
        StagedEditKind::Delete
    } else {
        StagedEditKind::Edit
    };
    let summary = match kind {
        StagedEditKind::Create => format!("Keel CLI create · {path}"),
        StagedEditKind::Delete => format!("Keel CLI delete · {path}"),
        _ => format!("Keel CLI edit · {path}"),
    };
    StagedEdit {
        id: tool_call_id
            .filter(|id| !id.trim().is_empty())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        kind,
        path,
        new_path: None,
        summary,
        old_content: None,
        new_content: None,
        diff,
        added_lines: added,
        removed_lines: removed,
        cells: Vec::new(),
        saved_sha256: None,
        word_undo: None,
        shapes: Vec::new(),
        status: if shadow {
            StagedEditStatus::Pending
        } else {
            StagedEditStatus::Applied
        },
    }
}

/// The file edits reported so far in one CLI turn.
#[derive(Default)]
struct TurnEdits {
    /// Tool call id -> the edit its card shows.
    by_tool: HashMap<String, String>,
    /// Path -> its buffered (`--shadow`) edit, as last announced.
    buffered: HashMap<String, StagedEdit>,
}

impl TurnEdits {
    /// The edit to announce for this diff, or `None` when nothing changed.
    ///
    /// A buffered diff is always the whole change to the file since the turn
    /// began, and the CLI repeats it after any later step that touches the file,
    /// even a read. So each file keeps one edit that is updated in place;
    /// separate edits would overlap and could not all be applied.
    fn stage(
        &mut self,
        path: String,
        diff: String,
        tool_id: Option<String>,
        shadow: bool,
    ) -> Option<StagedEdit> {
        if !shadow {
            let edit = staged_edit_from_cli_file_edit(path, diff, tool_id.clone(), false);
            if let Some(tool_id) = tool_id {
                self.by_tool.insert(tool_id, edit.id.clone());
            }
            return Some(edit);
        }
        if let Some(buffered) = self.buffered.get_mut(&path) {
            if buffered.diff == diff {
                return None;
            }
            let edit_id = Some(buffered.id.clone());
            *buffered = staged_edit_from_cli_file_edit(path, diff, edit_id, true);
            return Some(buffered.clone());
        }
        let edit = staged_edit_from_cli_file_edit(path.clone(), diff, tool_id.clone(), true);
        self.buffered.insert(path, edit.clone());
        if let Some(tool_id) = tool_id {
            self.by_tool.insert(tool_id, edit.id.clone());
        }
        Some(edit)
    }

    /// The buffered edits a finished step settled: `vfs_commit` wrote them to
    /// disk and `vfs_rollback` dropped them, so neither waits for you any more.
    fn settle(&mut self, tool: &str, is_error: bool) -> Vec<StagedEdit> {
        let status = match tool {
            "vfs_commit" => StagedEditStatus::Applied,
            "vfs_rollback" => StagedEditStatus::Discarded,
            _ => return Vec::new(),
        };
        if is_error {
            return Vec::new();
        }
        self.buffered
            .drain()
            .map(|(_, edit)| StagedEdit { status, ..edit })
            .collect()
    }
}

/// What an approval card asks. The engine's own names for its edit buffer mean
/// nothing to a person, and saying yes to them skips the per-file review.
fn approval_summary(tool: &str, arguments: &Value) -> String {
    match tool {
        "vfs_commit" => {
            return "Save all waiting file changes to your folder now, without reviewing each one"
                .into()
        }
        "vfs_rollback" => return "Drop all waiting file changes".into(),
        "test_run" => {
            let only = arguments
                .get("filter")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|filter| !filter.is_empty());
            return match only {
                Some(filter) => format!("Run this project's tests: {filter}"),
                None => "Run this project's tests".into(),
            };
        }
        _ => {}
    }
    let detail = arguments
        .get("command")
        .or_else(|| arguments.get("path"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    // Plain words for the everyday tools. Any other tool keeps its real name, so
    // the question never hides what is about to run.
    let action = match tool {
        "shell" | "run_shell" => "Run",
        "edit_file" | "patch_file" | "propose_edit" => "Change",
        "write_file" => "Write",
        "create_file" => "Create",
        "delete_file" => "Delete",
        _ => tool,
    };
    if detail.is_empty() {
        return tool.to_string();
    }
    format!("{action} {detail}")
}

fn turn_summary_tokens(summary: &Value) -> Option<u64> {
    ["estimated_tokens", "tokens", "total_tokens"]
        .iter()
        .find_map(|key| summary.get(*key).and_then(Value::as_u64))
}

fn turn_summary_note(summary: &Value) -> String {
    // Current CLI fields first (`tool_calls`, `modified_files`); older short
    // names stay readable. Tokens are left to the context meter.
    let count = |keys: &[&str]| {
        keys.iter().find_map(|key| match summary.get(*key) {
            Some(Value::Array(items)) => Some(items.len() as u64),
            Some(value) => value.as_u64(),
            None => None,
        })
    };
    let steps = count(&["tool_calls", "tools"]).unwrap_or(0);
    let files = count(&["modified_files", "files", "files_touched"]).unwrap_or(0);
    let mut parts = Vec::new();
    if steps > 0 {
        parts.push(format!("{steps} step{}", if steps == 1 { "" } else { "s" }));
    }
    // The engine lists only changes it has not saved yet, so zero also means
    // "all saved": say nothing rather than "0 files changed".
    if files > 0 {
        parts.push(format!(
            "{files} file{} changed",
            if files == 1 { "" } else { "s" }
        ));
        if let (Some(added), Some(deleted)) = (
            summary.get("lines_added").and_then(Value::as_u64),
            summary.get("lines_deleted").and_then(Value::as_u64),
        ) {
            if added + deleted > 0 {
                parts.push(format!("+{added} −{deleted} lines"));
            }
        }
    }
    if parts.is_empty() {
        "Finished.".into()
    } else {
        format!("Finished: {}.", parts.join(", "))
    }
}

fn parse_keel_event_line(line: &[u8]) -> Result<KeelEvent> {
    serde_json::from_slice(line).context("Invalid event from the Keel CLI")
}

fn keel_capabilities_ready(event: &KeelEvent) -> Result<bool> {
    keel_capabilities_ready_for(event, std::env::consts::OS)
}

fn keel_capabilities_ready_for(event: &KeelEvent, os: &str) -> Result<bool> {
    match event {
        KeelEvent::Capabilities {
            approval_protocol,
            stop_protocol,
            sandbox,
            context_window: _,
        } if approval_protocol == "stdio-line-v1"
            && (os == "windows" || stop_protocol.as_deref() == Some("sigint-shell-v1")) =>
        {
            if os == "macos" && sandbox.as_deref() != Some("seatbelt") {
                bail!("Update Keel CLI. This Mac build requires Seatbelt command confinement before running Code commands.");
            }
            Ok(true)
        }
        KeelEvent::Done {
            error: Some(error), ..
        } => bail!("{error}"),
        _ => bail!(
            "Update Keel CLI or choose the built-in Keel Harness in Settings. This CLI version does not advertise the required approval and cancellation protocols."
        ),
    }
}

fn approval_stdin_line(decision: ApprovalDecision) -> &'static [u8] {
    // Keep CLI approvals per call. Desktop never grants an entire tool class
    // through the stdio-line-v1 protocol (AllowAlways still maps to one allow).
    if decision == ApprovalDecision::Deny {
        b"deny\n"
    } else {
        b"allow\n"
    }
}

/// Run the canonical CLI once against its original session log. Closing stdin
/// denies an outstanding approval. On Unix, SIGINT lets Keel reap an active
/// shell job (`sigint-shell-v1`); on Windows, stop falls through to a grace
/// wait then process kill (no invented OS confinement).
pub async fn run_keel_cli_turn<E, A, F>(
    turn: KeelCliTurn<'_>,
    mut stop: watch::Receiver<bool>,
    emit: E,
    approve: A,
) -> Result<Option<KeelTurnOutcome>>
where
    E: FnMut(AgentEvent),
    A: FnMut(String, String, String, Value) -> F,
    F: std::future::Future<Output = ApprovalDecision>,
{
    let binary = find_on_path("keel")
        .context("Install the current Keel CLI and put it on PATH to use Code")?;
    let root = crate::tools::validate_workspace_root(turn.root)?;
    let mut command = crate::appimage::tokio_command(binary);
    command
        .current_dir(&root)
        .args(["run", "--json", "--safety-mode", "safe", "--root"])
        .arg(&root)
        .arg("--log")
        .arg(turn.log)
        .args(["--base-url", turn.base_url, "--model", turn.model])
        .args(["--steps", &CODE_TURN_MAX_STEPS.to_string()]);
    if let Some(tokens) = turn.max_context_tokens.filter(|&n| n > 0) {
        command.args(["--max-context-tokens", &tokens.to_string()]);
    }
    if turn.shadow {
        command.arg("--shadow");
    }
    command
        .env_remove("KEEL_API_KEY")
        .env_remove("DEEPSEEK_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    match std::fs::metadata(turn.log) {
        Ok(meta) if !meta.is_file() || meta.len() == 0 => {
            bail!("Keel's session log is empty or invalid")
        }
        Ok(_) => {
            command.arg("--resume").arg(turn.log);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("Reading Keel's session log"),
    }
    command.arg("--").arg(turn.prompt);
    let mut child = command.spawn().context("Starting the Keel CLI")?;
    let mut stdin = child
        .stdin
        .take()
        .context("Keel CLI stdin is unavailable")?;
    let stdout = child
        .stdout
        .take()
        .context("Keel CLI stdout is unavailable")?;
    let mut stderr = child
        .stderr
        .take()
        .context("Keel CLI stderr is unavailable")?;
    let drain =
        tokio::spawn(async move { tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await });
    let result = tokio::select! {
        biased;
        _ = stop.wait_for(|stopped| *stopped) => Ok(None),
        response = read_keel_turn_with_shadow(stdout, &mut stdin, IDLE_TIMEOUT, turn.shadow, emit, approve) => response.map(Some),
    };

    reap_keel_cli_after_turn(
        child,
        stdin,
        drain,
        result,
        keel_cli_stop_sends_sigint(),
        EXIT_GRACE,
    )
    .await
}

fn is_broken_pipe(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::BrokenPipe)
    })
}

/// The `keel` on PATH predates `--acp` / `--profile`. The caller can fall back
/// to `keel run --json` ([`run_keel_cli_turn`]) for this turn.
#[derive(Debug)]
pub struct KeelAcpUnsupported(pub String);

impl std::fmt::Display for KeelAcpUnsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "This Keel CLI does not speak ACP yet: {}", self.0)
    }
}

impl std::error::Error for KeelAcpUnsupported {}

/// Code tool sets the CLI can load (`keel --profile`).
pub const KEEL_PROFILES: &[&str] = &["minimal", "standard", "full"];

pub struct KeelAcpTurn<'a> {
    pub root: &'a Path,
    pub log: &'a Path,
    pub prompt: &'a str,
    pub base_url: &'a str,
    pub model: &'a str,
    /// `minimal`, `standard` or `full`; `None` keeps the CLI's own default.
    pub profile: Option<&'a str>,
    /// Optional context window budget (`--max-context-tokens`).
    pub max_context_tokens: Option<usize>,
    /// Stage file edits in Keel CLI's in-memory shadow VFS (`--shadow`) for Diff review.
    pub shadow: bool,
}

/// The CLI's stdout closed before it answered `initialize` (old CLI, bad flag).
#[derive(Debug)]
struct AcpClosedEarly;

impl std::fmt::Display for AcpClosedEarly {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Keel CLI stopped before it was ready")
    }
}

impl std::error::Error for AcpClosedEarly {}

const ACP_SESSION_REQUEST: u64 = 2;
const ACP_PROMPT_REQUEST: u64 = 3;
/// After Stop, how long the CLI gets to finish its cancelled turn.
const ACP_CANCEL_GRACE: Duration = Duration::from_secs(10);

/// Tool steps one Code turn may take before Keel stops and asks to continue.
/// The CLI's own ACP default (16) is used up just reading a real repository:
/// in a stress test Qwen4 spent all 16 on reading and never reached an edit.
/// Stop and the idle timeout still end a run that loops.
pub const CODE_TURN_MAX_STEPS: usize = 50;

/// Run one Code turn through `keel --acp` (JSON-RPC 2.0 over stdio): live text,
/// thoughts, tool calls and diffs as `session/update`, approvals as
/// `session/request_permission`, Stop as `session/cancel`. The thread's journal
/// is passed as `--log`, so a terminal can still `keel run --resume` it.
pub async fn run_keel_acp_turn<E, A, F>(
    turn: KeelAcpTurn<'_>,
    stop: watch::Receiver<bool>,
    emit: E,
    approve: A,
) -> Result<Option<KeelTurnOutcome>>
where
    E: FnMut(AgentEvent),
    A: FnMut(String, String, String, Value) -> F,
    F: std::future::Future<Output = ApprovalDecision>,
{
    if let Some(profile) = turn.profile.filter(|p| !KEEL_PROFILES.contains(p)) {
        bail!("Unknown Code tool set {profile:?}");
    }
    let binary = find_on_path("keel")
        .context("Install the current Keel CLI and put it on PATH to use Code")?;
    let root = crate::tools::validate_workspace_root(turn.root)?;
    let resume = match std::fs::metadata(turn.log) {
        Ok(meta) if !meta.is_file() => bail!("Keel's session log is not a regular file"),
        Ok(meta) => meta.len() > 0,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error).context("Reading Keel's session log"),
    };
    let mut command = crate::appimage::tokio_command(binary);
    command
        .current_dir(&root)
        .args(["--acp", "--safety-mode", "safe", "--root"])
        .arg(&root)
        .arg("--log")
        .arg(turn.log)
        .args(["--base-url", turn.base_url, "--model", turn.model])
        .args(["--steps", &CODE_TURN_MAX_STEPS.to_string()]);
    if let Some(profile) = turn.profile {
        command.args(["--profile", profile]);
    }
    if let Some(tokens) = turn.max_context_tokens.filter(|&n| n > 0) {
        command.args(["--max-context-tokens", &tokens.to_string()]);
    }
    if turn.shadow {
        command.arg("--shadow");
    }
    command
        .env_remove("KEEL_API_KEY")
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("KEEL_PROFILE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().context("Starting the Keel CLI")?;
    let mut stdin = child
        .stdin
        .take()
        .context("Keel CLI stdin is unavailable")?;
    let stdout = child
        .stdout
        .take()
        .context("Keel CLI stdout is unavailable")?;
    let stderr = child.stderr.take();
    let stderr_task = tokio::spawn(read_capped_and_drain(stderr, 8 * 1024));
    let result = drive_acp_turn(
        stdout,
        &mut stdin,
        AcpTurnPlan {
            log: turn.log,
            prompt: turn.prompt,
            resume,
            idle_timeout: IDLE_TIMEOUT,
            os: std::env::consts::OS,
            shadow: turn.shadow,
        },
        stop,
        emit,
        approve,
    )
    .await;
    drop(stdin);
    if tokio::time::timeout(EXIT_GRACE, child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
    }
    let stderr = tokio::time::timeout(EXIT_GRACE, stderr_task)
        .await
        .ok()
        .and_then(Result::ok)
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_string())
        .unwrap_or_default();
    classify_acp_exit(result, &stderr)
}

/// How a finished `keel --acp` process ended, given what it wrote to stderr.
/// An old CLI can exit before Desktop finishes writing `initialize`; the write
/// then fails with a broken pipe instead of a clean close. Read its stderr
/// either way, so "unknown option --acp" still falls back to `keel run --json`.
fn classify_acp_exit<T>(result: Result<Option<T>>, stderr: &str) -> Result<Option<T>> {
    match result {
        Err(error)
            if error.downcast_ref::<AcpClosedEarly>().is_some() || is_broken_pipe(&error) =>
        {
            if stderr.contains("unknown option") {
                Err(KeelAcpUnsupported(stderr.to_string()).into())
            } else if stderr.is_empty() {
                Err(error)
            } else {
                bail!("Keel CLI stopped before it was ready: {stderr}")
            }
        }
        other => other,
    }
}

struct AcpTurnPlan<'a> {
    log: &'a Path,
    prompt: &'a str,
    resume: bool,
    idle_timeout: Duration,
    os: &'a str,
    shadow: bool,
}

async fn send_acp<W: AsyncWrite + Unpin>(stdin: &mut W, message: Value) -> Result<()> {
    let mut line = serde_json::to_vec(&message)?;
    line.push(b'\n');
    stdin.write_all(&line).await?;
    stdin.flush().await?;
    Ok(())
}

fn acp_response_error(message: &Value) -> Option<String> {
    message.get("error").map(|error| {
        error["message"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| error.to_string())
    })
}

/// Project one ACP `session/update` onto Desktop's agent events.
fn project_acp_update(
    update: &Value,
    tools: &mut HashMap<String, String>,
    edits: &mut TurnEdits,
    text: &mut String,
    context_tokens: &mut u64,
    shadow: bool,
    emit: &mut impl FnMut(AgentEvent),
) {
    let chunk = || {
        update["content"]["text"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    match update["sessionUpdate"].as_str().unwrap_or_default() {
        "agent_message_chunk" => {
            let chunk = chunk();
            text.push_str(&chunk);
            emit(AgentEvent::ContentDelta { text: chunk });
        }
        "agent_thought_chunk" => emit(AgentEvent::ThinkingDelta { text: chunk() }),
        "tool_call" => {
            let id = update["toolCallId"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let name = update["title"].as_str().unwrap_or("tool").to_string();
            tools.insert(id, name.clone());
            // Narration after this step is a new paragraph in the final answer too.
            crate::recording::push_paragraph_break(text);
            emit(AgentEvent::ToolCallStart {
                name,
                arguments: update.get("rawInput").cloned().unwrap_or(Value::Null),
            });
        }
        "tool_call_update" => {
            let id = update["toolCallId"].as_str().unwrap_or_default();
            for item in update["content"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                if item["type"] != "diff" {
                    continue;
                }
                let path = item["path"].as_str().unwrap_or_default().trim().to_string();
                let diff = item["diff"].as_str().unwrap_or_default().to_string();
                if !path.is_empty() && !diff.trim().is_empty() {
                    let tool_id = (!id.is_empty()).then(|| id.to_string());
                    if let Some(edit) = edits.stage(path, diff, tool_id, shadow) {
                        emit(AgentEvent::StagedEditAdded { edit });
                    }
                }
            }
            let output = update.get("rawOutput").map(|value| {
                value
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| value.to_string())
            });
            let (result, is_error) = match (update["status"].as_str(), output) {
                (Some("failed"), Some(output)) if output == "denied" => {
                    ("Denied by you. The tool did not run.".to_string(), true)
                }
                (Some("failed"), output) => (output.unwrap_or_else(|| "Tool failed".into()), true),
                // A diff-only update reports the edit; the result comes after.
                (_, Some(output)) => {
                    let failed = is_error_output(&output);
                    (output, failed)
                }
                _ => return,
            };
            if let Some(name) = tools.remove(id) {
                let edit_id = edits.by_tool.remove(id);
                for edit in edits.settle(&name, is_error) {
                    emit(AgentEvent::StagedEditAdded { edit });
                }
                emit(AgentEvent::ToolCallResult {
                    name,
                    result,
                    is_error,
                    edit_id,
                });
            }
        }
        "turn_summary" => {
            if let Some(summary) = update.get("summary") {
                if let Some(tokens) = turn_summary_tokens(summary) {
                    *context_tokens = tokens;
                }
                emit(AgentEvent::Compacted {
                    note: turn_summary_note(summary),
                });
            }
        }
        "subagent_start" => {
            let label = update["label"].as_str().unwrap_or_default().trim();
            let label = if label.is_empty() {
                "Subagent".to_string()
            } else {
                label.to_string()
            };
            emit(AgentEvent::SubagentStart { label });
        }
        "subagent_end" => {
            let label = update["label"].as_str().unwrap_or_default().trim();
            let label = if label.is_empty() {
                "Subagent".to_string()
            } else {
                label.to_string()
            };
            emit(AgentEvent::SubagentEnd { label });
        }
        _ => {}
    }
}

/// The JSON-RPC conversation for one turn, over any pipe pair (a real `keel`
/// process in production, an in-memory fake CLI in tests).
async fn drive_acp_turn<R, W, E, A, F>(
    stdout: R,
    stdin: &mut W,
    plan: AcpTurnPlan<'_>,
    mut stop: watch::Receiver<bool>,
    mut emit: E,
    mut approve: A,
) -> Result<Option<KeelTurnOutcome>>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin,
    E: FnMut(AgentEvent),
    A: FnMut(String, String, String, Value) -> F,
    F: std::future::Future<Output = ApprovalDecision>,
{
    // Lines arrive through a channel so waiting for one can race Stop safely.
    let (line_tx, mut lines) = tokio::sync::mpsc::channel::<Result<Value>>(64);
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        loop {
            line.clear();
            let read = (&mut reader)
                .take(MAX_EVENT_BYTES + 1)
                .read_until(b'\n', &mut line)
                .await;
            let message = match read {
                Ok(0) => break,
                Ok(n) if n as u64 > MAX_EVENT_BYTES => {
                    Err(anyhow::anyhow!("Keel CLI message exceeded the size limit"))
                }
                Ok(_) => match serde_json::from_slice::<Value>(&line) {
                    Ok(value) => Ok(value),
                    // Not JSON-RPC (e.g. a stray log line): ignore it.
                    Err(_) => continue,
                },
                Err(error) => Err(error.into()),
            };
            let failed = message.is_err();
            if line_tx.send(message).await.is_err() || failed {
                break;
            }
        }
    });

    send_acp(
        stdin,
        serde_json::json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}),
    )
    .await?;
    let initialized = loop {
        match tokio::time::timeout(plan.idle_timeout, lines.recv()).await {
            Err(_) => bail!("Keel CLI did not answer initialize"),
            Ok(None) => return Err(AcpClosedEarly.into()),
            Ok(Some(message)) => {
                let message = message?;
                if message["id"] == 1 {
                    break message;
                }
            }
        }
    };
    if let Some(error) = acp_response_error(&initialized) {
        bail!("Keel CLI refused to start: {error}");
    }
    let sandbox = initialized["result"]["_meta"]["keel"]["sandbox"].as_str();
    if plan.os == "macos" && sandbox != Some("seatbelt") {
        bail!("Update Keel CLI. This Mac build requires Seatbelt command confinement before running Code commands.");
    }

    let log = plan.log.to_string_lossy();
    let (method, params) = if plan.resume {
        (
            "session/load",
            serde_json::json!({"sessionId":"keel-desktop","logPath":log,"cwd":"","mcpServers":[]}),
        )
    } else {
        (
            "session/new",
            serde_json::json!({"logPath":log,"cwd":"","mcpServers":[]}),
        )
    };
    send_acp(
        stdin,
        serde_json::json!({"jsonrpc":"2.0","id":ACP_SESSION_REQUEST,"method":method,"params":params}),
    )
    .await?;
    let session_id = loop {
        match tokio::time::timeout(plan.idle_timeout, lines.recv()).await {
            Err(_) => bail!("Keel CLI did not open the session"),
            Ok(None) => bail!("Keel CLI closed before opening the session"),
            Ok(Some(message)) => {
                let message = message?;
                if message["id"] != ACP_SESSION_REQUEST {
                    continue;
                }
                if let Some(error) = acp_response_error(&message) {
                    bail!("Keel CLI could not open this thread's journal: {error}");
                }
                break message["result"]["sessionId"]
                    .as_str()
                    .context("Keel CLI opened a session without an id")?
                    .to_string();
            }
        }
    };

    send_acp(
        stdin,
        serde_json::json!({"jsonrpc":"2.0","id":ACP_PROMPT_REQUEST,"method":"session/prompt","params":{
            "sessionId": session_id,
            "prompt": [{"type":"text","text":plan.prompt}],
        }}),
    )
    .await?;

    let mut tools = HashMap::<String, String>::new();
    let mut edits = TurnEdits::default();
    let mut text = String::new();
    let mut context_tokens = 0u64;
    let mut cancelling = false;
    loop {
        let wait = if cancelling {
            ACP_CANCEL_GRACE
        } else {
            plan.idle_timeout
        };
        let next = tokio::select! {
            biased;
            changed = stop.changed(), if !cancelling => {
                if changed.is_err() || *stop.borrow() {
                    send_acp(stdin, serde_json::json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session_id}})).await?;
                    cancelling = true;
                }
                continue;
            }
            next = tokio::time::timeout(wait, lines.recv()) => next,
        };
        let message = match next {
            Err(_) if cancelling => return Ok(None),
            Err(_) => bail!(
                "Keel Code went quiet for {} minutes, so the run was stopped. Your partial answer and any approved changes have been kept.",
                plan.idle_timeout.as_secs() / 60
            ),
            Ok(None) if cancelling => return Ok(None),
            Ok(None) => bail!("Keel CLI closed its connection without finishing the turn"),
            Ok(Some(message)) => message?,
        };
        match message["method"].as_str() {
            Some("session/update") => {
                project_acp_update(
                    &message["params"]["update"],
                    &mut tools,
                    &mut edits,
                    &mut text,
                    &mut context_tokens,
                    plan.shadow,
                    &mut emit,
                );
            }
            Some("session/request_permission") => {
                let request_id = message["id"].clone();
                let call = &message["params"]["toolCall"];
                let tool = call["toolCallId"]
                    .as_str()
                    .and_then(|call_id| tools.get(call_id))
                    .cloned()
                    .or_else(|| call["title"].as_str().map(str::to_string))
                    .unwrap_or_else(|| "tool".to_string());
                let arguments = call.get("rawInput").cloned().unwrap_or(Value::Null);
                let summary = approval_summary(&tool, &arguments);
                let id = request_id
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| request_id.to_string());
                let decision = if cancelling {
                    ApprovalDecision::Deny
                } else {
                    approve(id, tool, summary, arguments).await
                };
                // An open permission request blocks the CLI, and session/cancel
                // alone does not release it: answer it as cancelled first.
                let stopped = cancelling || *stop.borrow();
                let outcome = if stopped {
                    serde_json::json!({"outcome":"cancelled"})
                } else {
                    let option = match decision {
                        ApprovalDecision::Deny => "reject_once",
                        _ => "allow_once",
                    };
                    serde_json::json!({"outcome":"selected","optionId":option})
                };
                send_acp(
                    stdin,
                    serde_json::json!({"jsonrpc":"2.0","id":request_id,"result":{"outcome":outcome}}),
                )
                .await?;
                if stopped && !cancelling {
                    send_acp(stdin, serde_json::json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":session_id}})).await?;
                    cancelling = true;
                }
            }
            Some(_) => {}
            None if message["id"] == ACP_PROMPT_REQUEST => {
                if let Some(error) = acp_response_error(&message) {
                    if cancelling {
                        return Ok(None);
                    }
                    bail!("{error}");
                }
                return Ok(
                    match (cancelling, message["result"]["stopReason"].as_str()) {
                        (false, Some("end_turn")) | (false, None) => Some(KeelTurnOutcome {
                            answer: text,
                            context_tokens,
                        }),
                        _ => None,
                    },
                );
            }
            None => {}
        }
    }
}

#[cfg(test)]
async fn read_keel_turn<R, W, E, A, F>(
    stdout: R,
    stdin: &mut W,
    idle_timeout: Duration,
    emit: E,
    approve: A,
) -> Result<KeelTurnOutcome>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    E: FnMut(AgentEvent),
    A: FnMut(String, String, String, Value) -> F,
    F: std::future::Future<Output = ApprovalDecision>,
{
    read_keel_turn_with_shadow(stdout, stdin, idle_timeout, false, emit, approve).await
}

/// Drive a Keel-CLI-shaped NDJSON event stream through Desktop's projection
/// (capabilities handshake → text/tool/approval → done). Production wires this
/// to a spawned `keel` process; tests use a fake CLI over duplex pipes.
async fn read_keel_turn_with_shadow<R, W, E, A, F>(
    stdout: R,
    stdin: &mut W,
    idle_timeout: Duration,
    shadow: bool,
    mut emit: E,
    mut approve: A,
) -> Result<KeelTurnOutcome>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    E: FnMut(AgentEvent),
    A: FnMut(String, String, String, Value) -> F,
    F: std::future::Future<Output = ApprovalDecision>,
{
    use std::collections::HashSet;
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    let mut ready = false;
    let mut tools = HashMap::<String, String>::new();
    let mut edits = TurnEdits::default();
    let mut approved_requests = HashSet::new();
    let mut context_tokens = 0u64;
    loop {
        line.clear();
        // The clock only runs while Desktop waits for the CLI, never while the
        // CLI waits for an approval below.
        let size = tokio::time::timeout(
            idle_timeout,
            (&mut reader)
                .take(MAX_EVENT_BYTES + 1)
                .read_until(b'\n', &mut line),
        )
        .await
        .map_err(|_| {
            anyhow::anyhow!(
                "Keel Code went quiet for {} minutes, so the run was stopped. Your partial answer and any approved changes have been kept.",
                idle_timeout.as_secs() / 60
            )
        })??;
        if size == 0 {
            bail!("Keel CLI closed its event stream without finishing the turn");
        }
        if size as u64 > MAX_EVENT_BYTES {
            bail!("Keel CLI event exceeded the size limit");
        }
        let event = parse_keel_event_line(&line)?;
        if !ready {
            if keel_capabilities_ready(&event)? {
                ready = true;
            }
            continue;
        }
        match event {
            KeelEvent::Text { content } => emit(AgentEvent::ContentDelta { text: content }),
            KeelEvent::Reasoning { content } => emit(AgentEvent::ThinkingDelta { text: content }),
            KeelEvent::ToolCall {
                id,
                name,
                arguments,
            } => {
                tools.insert(id, name.clone());
                emit(AgentEvent::ToolCallStart { name, arguments });
            }
            KeelEvent::ToolResult { id, output } => {
                if let Some(name) = tools.remove(&id) {
                    let failed = output.starts_with("error:") || output.starts_with("[Denied");
                    let edit_id = edits.by_tool.remove(&id);
                    for edit in edits.settle(&name, failed) {
                        emit(AgentEvent::StagedEditAdded { edit });
                    }
                    emit(AgentEvent::ToolCallResult {
                        name,
                        result: output,
                        is_error: failed,
                        edit_id,
                    });
                }
            }
            KeelEvent::SentinelVeto { tool_name, reason } => {
                tools.retain(|_, name| name != &tool_name);
                emit(AgentEvent::ToolCallResult {
                    name: tool_name,
                    result: format!("Blocked by Keel security: {reason}"),
                    is_error: true,
                    edit_id: None,
                });
            }
            KeelEvent::TurnSummary { summary } => {
                if let Some(tokens) = turn_summary_tokens(&summary) {
                    context_tokens = tokens;
                }
                emit(AgentEvent::Compacted {
                    note: turn_summary_note(&summary),
                });
            }
            KeelEvent::SubagentStart { label } => {
                let label = label.trim();
                emit(AgentEvent::SubagentStart {
                    label: if label.is_empty() {
                        "Subagent".to_string()
                    } else {
                        label.to_string()
                    },
                });
            }
            KeelEvent::SubagentEnd { label } => {
                let label = label.trim();
                emit(AgentEvent::SubagentEnd {
                    label: if label.is_empty() {
                        "Subagent".to_string()
                    } else {
                        label.to_string()
                    },
                });
            }
            KeelEvent::ApprovalRequest {
                protocol,
                id,
                tool_call_id,
                tool,
                arguments,
            } => {
                if protocol != "stdio-line-v1"
                    || tools.get(&tool_call_id) != Some(&tool)
                    || !approved_requests.insert(id.clone())
                {
                    bail!("Unexpected approval request from the Keel CLI");
                }
                let summary = approval_summary(&tool, &arguments);
                let decision = approve(id, tool, summary, arguments).await;
                stdin.write_all(approval_stdin_line(decision)).await?;
                stdin.flush().await?;
                if decision == ApprovalDecision::Deny {
                    if let Some(name) = tools.remove(&tool_call_id) {
                        emit(AgentEvent::ToolCallResult {
                            name,
                            result: "Denied by you. The tool did not run.".into(),
                            is_error: true,
                            edit_id: None,
                        });
                    }
                }
            }
            KeelEvent::Done {
                status,
                answer,
                error,
            } => {
                if status == "ok" {
                    let answer = answer.context("Keel CLI finished without a result")?;
                    return Ok(KeelTurnOutcome {
                        answer,
                        context_tokens,
                    });
                }
                bail!(
                    "{}",
                    error
                        .as_deref()
                        .unwrap_or("Keel CLI reported a failed turn")
                );
            }
            KeelEvent::FileEdit {
                path,
                diff,
                tool_call_id,
            } => {
                let path = path.trim().to_string();
                if path.is_empty() || diff.trim().is_empty() {
                    continue;
                }
                let tool_id = tool_call_id.filter(|id| !id.trim().is_empty());
                if let Some(edit) = edits.stage(path, diff, tool_id, shadow) {
                    emit(AgentEvent::StagedEditAdded { edit });
                }
            }
            _ => {}
        }
    }
}

async fn read_capped_and_drain<R: tokio::io::AsyncRead + Unpin>(
    mut reader: Option<R>,
    limit: usize,
) -> Vec<u8> {
    let Some(ref mut r) = reader else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match r.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if out.len() < limit {
                    let take = (limit - out.len()).min(n);
                    out.extend_from_slice(&chunk[..take]);
                }
            }
        }
    }
    out
}

/// Runs a single prompt through a supported external CLI harness in `workspace`.
pub async fn run_external_harness(
    harness_id: &str,
    workspace: &Path,
    prompt: &str,
    base_url: Option<&str>,
    model: Option<&str>,
) -> Result<String> {
    let workspace = crate::tools::validate_workspace_root(workspace)?;
    let boundary = code_execution_boundary();
    if !boundary.can_run_commands {
        bail!(
            "{}",
            boundary.notice.unwrap_or_else(|| {
                "External coding harnesses are disabled on this platform without command confinement.".into()
            })
        );
    }
    // Keel CLI must use run_keel_cli_turn (streaming JSON + approvals), never this one-shot path.
    let _ = (base_url, model);
    let mut cmd = match harness_id {
        "opencode" => {
            let bin = find_on_path("opencode").context("`opencode` is not installed on PATH")?;
            let mut c = crate::appimage::tokio_command(bin);
            c.arg("run").arg("--").arg(prompt);
            c
        }
        "keel-cli" => bail!(
            "Use Code with Engine for Code mode set to Keel CLI. The one-shot CLI path was removed."
        ),
        "claude" => {
            let bin = find_on_path("claude").context("`claude` CLI is not installed on PATH")?;
            let mut c = crate::appimage::tokio_command(bin);
            c.arg("-p").arg("--").arg(prompt);
            c
        }
        other => bail!("Unsupported external harness: {other}"),
    };

    cmd.current_dir(&workspace)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn().context("Failed to launch external harness")?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let res = tokio::time::timeout(Duration::from_secs(120), async {
        let (out, err, status) = tokio::join!(
            read_capped_and_drain(stdout, 128 * 1024),
            read_capped_and_drain(stderr, 32 * 1024),
            child.wait()
        );
        let status = status?;
        Ok::<_, anyhow::Error>((status, out, err))
    })
    .await;

    match res {
        Ok(inner) => {
            let (status, out, err) = inner?;
            let out_str = String::from_utf8_lossy(&out).trim().to_string();
            let err_str = String::from_utf8_lossy(&err).trim().to_string();
            if !status.success() && out_str.is_empty() {
                bail!("External harness failed ({status}): {err_str}");
            }
            if out_str.is_empty() {
                Ok(err_str)
            } else {
                Ok(out_str)
            }
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            bail!("External harness timed out after 120s")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, OnceLock};

    /// Serialize tests that mutate process-wide env (`PATH`, `KEEL_HOME`).
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn asking_to_run_tests_uses_plain_words() {
        assert_eq!(
            super::approval_summary("test_run", &serde_json::json!({})),
            "Run this project's tests"
        );
        assert_eq!(
            super::approval_summary("test_run", &serde_json::json!({"filter": " login "})),
            "Run this project's tests: login"
        );
    }

    #[test]
    fn always_includes_builtin_then_keel_cli_option() {
        let list = detect_harnesses();
        assert!(list.len() >= 2);
        assert_eq!(list[0].id, "keel");
        assert!(list[0].available);
        assert_eq!(list[1].id, "keel-cli");
    }

    #[tokio::test]
    async fn keel_cli_one_shot_path_is_removed() {
        let dir = std::env::temp_dir().join(format!("keel_cli_oneshot_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let err = run_external_harness("keel-cli", &dir, "hi", None, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("Keel CLI") || err.contains("one-shot"),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_cli_stays_opt_in_and_platforms_require_their_stop_protocol() {
        assert_eq!(
            crate::sessions::DesktopConfig::default().harness_mode,
            "keel"
        );
        let legacy_unix = parse_keel_event_line(
            br#"{"type":"capabilities","approval_protocol":"stdio-line-v1","context_window":16384}"#,
        ).unwrap();
        assert!(keel_capabilities_ready_for(&legacy_unix, "linux").is_err());
        assert!(keel_capabilities_ready_for(&legacy_unix, "macos").is_err());
        let windows = parse_keel_event_line(
            br#"{"type":"capabilities","approval_protocol":"stdio-line-v1","stop_protocol":null,"sandbox":"none"}"#,
        ).unwrap();
        assert!(keel_capabilities_ready_for(&windows, "windows").unwrap());
    }

    #[test]
    fn macos_without_confined_cli_disables_commands_and_explains_limit() {
        let mac_unverified = code_execution_boundary_for("macos", true, false);
        assert!(!mac_unverified.can_run_commands);
        assert_eq!(mac_unverified.sandbox, "none");
        assert!(mac_unverified
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("inspect files and propose edits")));

        let mac_no_seatbelt = code_execution_boundary_for("macos", false, true);
        assert!(!mac_no_seatbelt.can_run_commands);

        let mac_verified = code_execution_boundary_for("macos", true, true);
        assert!(mac_verified.can_run_commands);
        assert_eq!(mac_verified.sandbox, "seatbelt");
        assert!(mac_verified.notice.is_none());

        let linux_no_cli = code_execution_boundary_for("linux", false, false);
        assert!(linux_no_cli.can_run_commands);
        assert_eq!(linux_no_cli.sandbox, "none");
        assert!(linux_no_cli
            .notice
            .as_deref()
            .is_some_and(|n| n.contains("not OS-sandboxed")));

        let linux_cli = code_execution_boundary_for("linux", false, true);
        assert!(linux_cli.can_run_commands);
        assert_eq!(linux_cli.sandbox, "landlock");
        assert!(linux_cli.notice.is_none());
    }

    #[test]
    fn windows_boundary_is_honest_about_missing_os_sandbox() {
        let without_cli = code_execution_boundary_for("windows", false, false);
        assert!(without_cli.can_run_commands);
        assert_eq!(without_cli.sandbox, "none");
        let notice = without_cli.notice.as_deref().expect("windows notice");
        assert!(
            notice.contains("no landlock or Seatbelt"),
            "notice should state missing OS sandboxes: {notice}"
        );
        assert!(
            notice.contains("Keel CLI"),
            "notice should recommend Keel CLI: {notice}"
        );
        assert!(
            notice.contains("not OS-sandboxed"),
            "notice must not claim a sandbox: {notice}"
        );

        let with_cli = code_execution_boundary_for("windows", false, true);
        assert!(with_cli.can_run_commands);
        assert_eq!(with_cli.sandbox, "none");
        let notice = with_cli.notice.as_deref().expect("windows notice with CLI");
        assert!(
            notice.contains("Prefer Keel CLI"),
            "when CLI is present, prefer it: {notice}"
        );
        assert!(notice.contains("not OS-sandboxed"));
        assert_eq!(with_cli.sandbox, "none");
    }

    #[test]
    fn windows_exe_name_candidates_include_common_suffixes() {
        let names = windows_exe_names("keel");
        assert_eq!(
            names,
            vec![
                "keel.exe".to_string(),
                "keel.cmd".to_string(),
                "keel.bat".to_string(),
                "keel".to_string(),
            ]
        );
    }

    #[test]
    fn windows_path_shim_dirs_cover_scoop_winget_and_keel_installs() {
        let home = PathBuf::from(r"C:\Users\keel");
        let home_dirs = windows_home_shim_dirs(&home);
        let joined: Vec<String> = home_dirs
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();
        assert!(
            joined.iter().any(|p| p.ends_with("scoop/shims")),
            "scoop shims missing: {joined:?}"
        );
        assert!(
            joined.iter().any(|p| p.ends_with(".keel/bin")),
            ".keel/bin missing: {joined:?}"
        );
        assert!(
            joined
                .iter()
                .any(|p| p.contains("WinGet/Links") || p.contains("WinGet\\Links")),
            "WinGet Links missing: {joined:?}"
        );
        assert!(
            joined.iter().any(|p| p.ends_with("Programs/keel")),
            "Programs/keel missing: {joined:?}"
        );

        let local = PathBuf::from(r"C:\Users\keel\AppData\Local");
        let local_dirs = windows_local_appdata_shim_dirs(&local);
        let local_joined: Vec<String> = local_dirs
            .iter()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(local_dirs.len(), 3);
        assert!(
            local_joined
                .iter()
                .any(|p| p.ends_with("Microsoft/WinGet/Links")),
            "LOCALAPPDATA WinGet Links missing: {local_joined:?}"
        );
        assert!(
            local_joined.iter().any(|p| p.ends_with("keel/bin")),
            "LOCALAPPDATA keel/bin missing: {local_joined:?}"
        );
    }

    #[test]
    fn first_existing_in_dir_prefers_exe_then_cmd_then_bat() {
        let dir = std::env::temp_dir().join(format!("keel_path_names_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        // Only .cmd exists — Windows lookup should still find it before bare name.
        let cmd = dir.join("keel.cmd");
        std::fs::write(&cmd, b"@echo off\n").unwrap();
        let names = windows_exe_names("keel");
        let found = first_existing_in_dir(&dir, &names).expect("should find .cmd");
        assert_eq!(found, cmd);

        let exe = dir.join("keel.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let found = first_existing_in_dir(&dir, &names).expect("should prefer .exe");
        assert_eq!(found, exe);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Search only `path`: no home folder, Desktop copy or Windows shims.
    fn only_path(path: std::ffi::OsString) -> SearchPlaces {
        SearchPlaces {
            path: Some(path),
            home: None,
            desktop_cli: None,
            local_appdata: None,
        }
    }

    #[test]
    fn find_on_path_discovers_binary_from_path_env() {
        let dir = std::env::temp_dir().join(format!("keel_path_bin_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin_name = if cfg!(windows) { "keel.exe" } else { "keel" };
        let bin = dir.join(bin_name);
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&bin, perms).unwrap();
        }

        let found = find_in_places("keel", &only_path(dir.clone().into_os_string()))
            .expect("PATH should surface fake keel");
        assert_eq!(found, bin);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_on_path_skips_a_hermes_profile_named_keel() {
        let root = std::env::temp_dir().join(format!("keel_path_hermes_{}", uuid::Uuid::new_v4()));
        let shim_dir = root.join("shim");
        let real_dir = root.join("real");
        std::fs::create_dir_all(&shim_dir).unwrap();
        std::fs::create_dir_all(&real_dir).unwrap();
        let shim_name = if cfg!(windows) { "keel.cmd" } else { "keel" };
        let real_name = if cfg!(windows) { "keel.exe" } else { "keel" };
        std::fs::write(
            shim_dir.join(shim_name),
            b"#!/bin/sh\nexec hermes -p keel \"$@\"\n",
        )
        .unwrap();
        let real = real_dir.join(real_name);
        std::fs::write(&real, b"\x7fELF").unwrap();
        let path = std::env::join_paths([&shim_dir, &real_dir]).unwrap();
        let found = find_in_places("keel", &only_path(path));
        assert_eq!(found.as_deref(), Some(real.as_path()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn desktop_cli_copy_beats_another_keel_on_path() {
        let root = std::env::temp_dir().join(format!("keel_cli_pref_{}", uuid::Uuid::new_v4()));
        let path_dir = root.join("bin");
        let cli_dir = root.join("desktop-cli");
        std::fs::create_dir_all(&path_dir).unwrap();
        std::fs::create_dir_all(&cli_dir).unwrap();
        let name = if cfg!(windows) { "keel.exe" } else { "keel" };
        std::fs::write(path_dir.join(name), b"\x7fELF-old").unwrap();
        let private = cli_dir.join(name);
        std::fs::write(&private, b"\x7fELF-private").unwrap();
        let found = find_in_places(
            "keel",
            &SearchPlaces {
                path: Some(path_dir.into_os_string()),
                home: Some(root.clone()),
                desktop_cli: Some(cli_dir),
                local_appdata: None,
            },
        );
        assert_eq!(found.as_deref(), Some(private.as_path()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn find_on_path_uses_a_desktop_cli_when_path_only_has_hermes() {
        let root = std::env::temp_dir().join(format!("keel_desktop_cli_{}", uuid::Uuid::new_v4()));
        let shim_dir = root.join("shim");
        let data = root.join("data");
        let cli_dir = data.join("keel-desktop").join("cli");
        std::fs::create_dir_all(&shim_dir).unwrap();
        std::fs::create_dir_all(&cli_dir).unwrap();
        let shim_name = if cfg!(windows) { "keel.cmd" } else { "keel" };
        let real_name = if cfg!(windows) { "keel.exe" } else { "keel" };
        std::fs::write(
            shim_dir.join(shim_name),
            b"#!/bin/sh\nexec hermes -p keel \"$@\"\n",
        )
        .unwrap();
        let real = cli_dir.join(real_name);
        std::fs::write(&real, b"\x7fELF").unwrap();
        let found = find_in_places(
            "keel",
            &SearchPlaces {
                path: Some(shim_dir.clone().into_os_string()),
                home: Some(root.clone()),
                desktop_cli: Some(cli_dir.clone()),
                local_appdata: None,
            },
        );
        assert_eq!(found.as_deref(), Some(real.as_path()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parses_streaming_cli_events_and_capabilities() {
        let sandbox = if cfg!(target_os = "macos") {
            "seatbelt"
        } else {
            "landlock"
        };
        let caps_line = format!(
            r#"{{"type":"capabilities","approval_protocol":"stdio-line-v1","stop_protocol":"sigint-shell-v1","sandbox":"{sandbox}"}}"#
        );
        let caps = parse_keel_event_line(caps_line.as_bytes()).unwrap();
        assert!(keel_capabilities_ready(&caps).unwrap());

        let text = parse_keel_event_line(br#"{"type":"text","content":"hi"}"#).unwrap();
        assert_eq!(
            text,
            KeelEvent::Text {
                content: "hi".into()
            }
        );

        let tool = parse_keel_event_line(
            br#"{"type":"tool_call","id":"1","name":"run_shell","arguments":{"command":"ls"}}"#,
        )
        .unwrap();
        assert!(matches!(tool, KeelEvent::ToolCall { name, .. } if name == "run_shell"));

        let done =
            parse_keel_event_line(br#"{"type":"done","status":"ok","answer":"done","error":null}"#)
                .unwrap();
        assert!(matches!(done, KeelEvent::Done { status, .. } if status == "ok"));
    }

    #[test]
    fn rejects_cli_without_interactive_approval_protocol() {
        let bad = parse_keel_event_line(br#"{"type":"text","content":"too soon"}"#).unwrap();
        let err = keel_capabilities_ready(&bad).unwrap_err().to_string();
        assert!(err.contains("Update Keel CLI"));
    }

    #[test]
    fn maps_approval_decisions_to_stdio_lines() {
        assert_eq!(approval_stdin_line(ApprovalDecision::AllowOnce), b"allow\n");
        assert_eq!(
            approval_stdin_line(ApprovalDecision::AllowAlways),
            b"allow\n"
        );
        assert_eq!(approval_stdin_line(ApprovalDecision::Deny), b"deny\n");
    }

    #[test]
    fn read_keel_session_projects_tool_observations_onto_assistant() {
        let dir = std::env::temp_dir().join(format!("keel_journal_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.jsonl");
        std::fs::write(
            &path,
            r#"{"kind":"user","data":{"text":"list files"}}
{"kind":"assistant","data":{"text":"Looking around."}}
{"kind":"tool","data":{"name":"list_files","arguments":{"path":"."},"output":"src\n"}}
{"kind":"assistant","data":{"text":"There is a src folder."}}
"#,
        )
        .unwrap();
        let messages = read_keel_session(&path).unwrap();
        // One turn, one assistant bubble (matches how Desktop records live turns).
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[1].tool_calls.len(), 1);
        assert_eq!(messages[1].tool_calls[0].name, "list_files");
        assert_eq!(messages[1].tool_calls[0].result.as_deref(), Some("src\n"));
        assert_eq!(
            messages[1].content,
            "Looking around.\n\nThere is a src folder."
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Lines copied from a real `keel run` journal (keel 0.0.1, Bonsai 9B).
    const REAL_JOURNAL_TURN: &str = r#"{"data":{"text":"Fix add() in calc.py so it adds."},"kind":"user","ts":1}
{"data":{"role":"assistant","text":"","tool_calls":[{"args":{"path":"calc.py"},"id":"r1","name":"read_file"}]},"kind":"assistant","ts":2}
{"data":{"content":"def add(a, b):\n    return a - b\n","id":"r1"},"kind":"tool","ts":3}
{"data":{"role":"assistant","text":"","tool_calls":[{"args":{"new":"return a + b","old":"return a - b","path":"calc.py"},"id":"e1","name":"edit_file"}]},"kind":"assistant","ts":4}
{"data":{"content":"edited calc.py","id":"e1"},"kind":"tool","ts":5}
{"data":{"role":"assistant","text":"Fixed: add() now returns a + b.","tool_calls":[]},"kind":"assistant","ts":6}
"#;

    fn journal_file(contents: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("keel_sync_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.jsonl");
        std::fs::write(&path, contents).unwrap();
        (dir, path)
    }

    #[test]
    fn real_cli_journal_keeps_every_tool_step_in_one_reply() {
        let (dir, path) = journal_file(REAL_JOURNAL_TURN);
        let messages = read_keel_session(&path).unwrap();
        assert_eq!(messages.len(), 2, "{messages:#?}");
        let reply = &messages[1];
        assert_eq!(reply.content, "Fixed: add() now returns a + b.");
        let steps: Vec<_> = reply
            .tool_calls
            .iter()
            .map(|t| (t.name.as_str(), t.result.as_deref()))
            .collect();
        assert_eq!(
            steps,
            vec![
                ("read_file", Some("def add(a, b):\n    return a - b\n")),
                ("edit_file", Some("edited calc.py")),
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    fn code_session_for(path: &Path) -> crate::sessions::ChatSession {
        crate::sessions::ChatSession {
            id: "t".into(),
            title: "t".into(),
            project_id: None,
            pinned: false,
            app_preset: crate::apps::AppPreset::Code,
            workspace_path: None,
            keel_session_log: Some(path.to_path_buf()),
            code_checkout: None,
            applied_code_patch: None,
            last_code_test: None,
            messages: read_keel_session(path).unwrap(),
            staged_edits: vec![],
            updated_at: 0,
            allowed_tools: Vec::new(),
            allowed_tools_workspace: None,
            accounts: Vec::new(),
            scheduled: false,
        }
    }

    #[test]
    fn sync_adds_turns_the_terminal_appended_and_nothing_else() {
        let (dir, path) = journal_file(REAL_JOURNAL_TURN);
        let mut session = code_session_for(&path);
        assert_eq!(sync_keel_journal(&mut session).unwrap(), 0);
        // `keel run --resume` in a terminal appends a second turn.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        use std::io::Write;
        writeln!(
            file,
            r#"{{"data":{{"text":"Now add a docstring."}},"kind":"user","ts":7}}"#
        )
        .unwrap();
        writeln!(file, r#"{{"data":{{"role":"assistant","text":"Added one.","tool_calls":[]}},"kind":"assistant","ts":8}}"#).unwrap();
        drop(file);
        assert_eq!(sync_keel_journal(&mut session).unwrap(), 2);
        let tail: Vec<_> = session.messages[2..]
            .iter()
            .map(|m| (m.role.as_str(), m.content.as_str()))
            .collect();
        assert_eq!(
            tail,
            vec![
                ("user", "Now add a docstring."),
                ("assistant", "Added one.")
            ]
        );
        // Syncing again finds nothing new.
        assert_eq!(sync_keel_journal(&mut session).unwrap(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sync_uses_the_right_occurrence_of_a_repeated_prompt() {
        let turn = |prompt: &str, answer: &str| {
            format!(
                "{{\"data\":{{\"text\":\"{prompt}\"}},\"kind\":\"user\"}}\n{{\"data\":{{\"text\":\"{answer}\"}},\"kind\":\"assistant\"}}\n"
            )
        };
        let (dir, path) = journal_file(&(turn("continue", "one") + &turn("continue", "two")));
        let mut session = code_session_for(&path);
        session.messages.truncate(2); // Desktop has seen only the first "continue".
        assert_eq!(sync_keel_journal(&mut session).unwrap(), 2);
        assert_eq!(session.messages.last().unwrap().content, "two");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sync_adds_nothing_when_desktops_last_prompt_never_reached_the_journal() {
        let (dir, path) = journal_file(REAL_JOURNAL_TURN);
        let mut session = code_session_for(&path);
        // A Desktop turn that failed before the CLI started.
        let mut failed = journal_message("user");
        failed.content = "never sent".into();
        session.messages.push(failed);
        assert_eq!(sync_keel_journal(&mut session).unwrap(), 0);
        assert_eq!(session.messages.len(), 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn sync_recovers_terminal_turns_after_failed_desktop_turn() {
        let (dir, path) = journal_file(REAL_JOURNAL_TURN);
        let mut session = code_session_for(&path);
        let mut failed = journal_message("user");
        failed.content = "never reached cli".into();
        session.messages.push(failed);

        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        use std::io::Write;
        writeln!(
            file,
            r#"{{"data":{{"text":"Fixed from terminal."}},"kind":"user","ts":9}}"#
        )
        .unwrap();
        writeln!(file, r#"{{"data":{{"role":"assistant","text":"Done in terminal.","tool_calls":[]}},"kind":"assistant","ts":10}}"#).unwrap();
        drop(file);

        assert_eq!(sync_keel_journal(&mut session).unwrap(), 2);
        let tail: Vec<_> = session.messages[3..]
            .iter()
            .map(|m| (m.role.as_str(), m.content.as_str()))
            .collect();
        assert_eq!(
            tail,
            vec![
                ("user", "Fixed from terminal."),
                ("assistant", "Done in terminal.")
            ]
        );
        assert_eq!(sync_keel_journal(&mut session).unwrap(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn desktop_threads_journal_into_the_cli_session_folder() {
        let _guard = env_lock();
        let home = std::env::temp_dir().join(format!("keel_home_{}", uuid::Uuid::new_v4()));
        std::env::set_var("KEEL_HOME", &home);
        let path = desktop_thread_journal("9f1c-ab/../x").unwrap();
        std::env::remove_var("KEEL_HOME");
        assert_eq!(
            path,
            home.join(".keel/sessions/keel-desktop-9f1c-abx.jsonl")
        );
        // Export of a journal that already lives there returns it, not a copy.
        std::fs::write(&path, "{\"kind\":\"user\",\"data\":{\"text\":\"hi\"}}\n").unwrap();
        std::env::set_var("KEEL_HOME", &home);
        let exported = export_keel_session_log(&path, "9f1c", "Title");
        std::env::remove_var("KEEL_HOME");
        assert_eq!(exported.unwrap(), path.canonicalize().unwrap());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn read_keel_session_requires_a_user_turn() {
        let dir = std::env::temp_dir().join(format!("keel_journal_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("empty.jsonl");
        std::fs::write(&path, r#"{"kind":"assistant","data":{"text":"hi"}}"#).unwrap();
        let err = read_keel_session(&path).unwrap_err().to_string();
        assert!(err.contains("no conversation"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn turn_summary_and_sentinel_events_parse() {
        let summary = parse_keel_event_line(
            br#"{"type":"turn_summary","summary":{"tools":2,"files":1,"tokens":40}}"#,
        )
        .unwrap();
        match summary {
            KeelEvent::TurnSummary { summary } => {
                assert_eq!(
                    turn_summary_note(&summary),
                    "Finished: 2 steps, 1 file changed."
                );
            }
            other => panic!("unexpected {other:?}"),
        }
        let veto = parse_keel_event_line(
            br#"{"type":"sentinel_veto","tool_name":"shell","reason":"blocked"}"#,
        )
        .unwrap();
        assert!(matches!(
            veto,
            KeelEvent::SentinelVeto { tool_name, reason }
                if tool_name == "shell" && reason == "blocked"
        ));
    }

    /// The run clock covers CLI silence only: a person taking longer than the
    /// idle limit to approve must not end the turn.
    #[tokio::test(start_paused = true)]
    async fn slow_approval_does_not_count_toward_the_idle_timeout() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, cli_in) = tokio::io::duplex(64 * 1024);
        let sandbox = fake_cli_sandbox();
        let fake = tokio::spawn(async move {
            let mut cli_in = BufReader::new(cli_in);
            write_ndjson_line(&mut cli_out, &format!(r#"{{"type":"capabilities","approval_protocol":"stdio-line-v1","stop_protocol":"sigint-shell-v1","sandbox":"{sandbox}"}}"#)).await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"tool_call","id":"c1","name":"shell","arguments":{"command":"ls"}}"#,
            )
            .await;
            write_ndjson_line(&mut cli_out, r#"{"type":"approval_request","protocol":"stdio-line-v1","id":"a1","tool_call_id":"c1","tool":"shell","arguments":{"command":"ls"}}"#).await;
            let mut decision = String::new();
            cli_in.read_line(&mut decision).await.unwrap();
            assert_eq!(decision, "allow\n");
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"tool_result","id":"c1","output":"ok"}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"done","status":"ok","answer":"listed"}"#,
            )
            .await;
        });
        let answer = read_keel_turn(
            desktop_in,
            &mut desktop_out,
            Duration::from_secs(10),
            |_| {},
            |_, _, _, _| async {
                // Three times the idle limit spent looking at the approval card.
                tokio::time::sleep(Duration::from_secs(30)).await;
                ApprovalDecision::AllowOnce
            },
        )
        .await
        .unwrap();
        assert_eq!(answer.answer, "listed");
        fake.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_cli_ends_the_turn_with_a_plain_reason() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, _cli_in) = tokio::io::duplex(64 * 1024);
        let sandbox = fake_cli_sandbox();
        write_ndjson_line(&mut cli_out, &format!(r#"{{"type":"capabilities","approval_protocol":"stdio-line-v1","stop_protocol":"sigint-shell-v1","sandbox":"{sandbox}"}}"#)).await;
        let error = read_keel_turn(
            desktop_in,
            &mut desktop_out,
            Duration::from_secs(120),
            |_| {},
            |_, _, _, _| async { ApprovalDecision::Deny },
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("went quiet for 2 minutes"), "{error}");
        drop(cli_out);
    }

    #[test]
    fn turn_summary_reads_the_current_cli_fields() {
        // Shape emitted by keel 0.0.1 (`keel run --json`), captured from a real run.
        let summary = serde_json::json!({
            "duration_ms": 31238, "estimated_tokens": 232, "lines_added": 1,
            "lines_deleted": 1, "modified_files": ["calc.py"], "tests_passed": null,
            "tests_regressions": null, "tool_calls": 3
        });
        assert_eq!(
            turn_summary_note(&summary),
            "Finished: 3 steps, 1 file changed, +1 −1 lines."
        );
        // Real run whose edit was already saved: nothing is left in the list.
        let saved = serde_json::json!({
            "estimated_tokens": 601, "modified_files": [], "tool_calls": 8
        });
        assert_eq!(turn_summary_note(&saved), "Finished: 8 steps.");
    }

    #[test]
    fn a_command_that_ran_but_failed_is_an_error() {
        assert!(is_error_output(
            "exit: 1\nstdout:\n\nstderr:\nAssertionError"
        ));
        assert!(is_error_output("exit: -1\nstdout:\n\nstderr:\n"));
        assert!(!is_error_output("exit: 0\nstdout:\nok\n\nstderr:\n"));
        assert!(!is_error_output("exit: 1 means the check failed"));
    }

    #[test]
    fn streaming_protocol_parses_file_edit_and_keeps_unknown_patch_as_other() {
        // CLI protocol (keel#83): dedicated file_edit. Invented "patch" stays Other.
        let edit = parse_keel_event_line(
            br#"{"type":"file_edit","path":"src/main.rs","diff":"--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1 +1 @@\n-old\n+new\n","tool_call_id":"call-1"}"#,
        )
        .unwrap();
        assert!(matches!(
            edit,
            KeelEvent::FileEdit {
                path,
                tool_call_id: Some(id),
                ..
            } if path == "src/main.rs" && id == "call-1"
        ));
        let patch = parse_keel_event_line(br#"{"type":"patch","files":[]}"#).unwrap();
        assert_eq!(patch, KeelEvent::Other);
    }

    fn fake_cli_sandbox() -> &'static str {
        if cfg!(target_os = "macos") {
            "seatbelt"
        } else if cfg!(target_os = "windows") {
            // Honest Windows CLI builds advertise no OS confinement.
            "none"
        } else {
            "landlock"
        }
    }

    async fn write_ndjson_line(w: &mut (impl AsyncWriteExt + Unpin), line: &str) {
        w.write_all(line.as_bytes()).await.unwrap();
        w.write_all(b"\n").await.unwrap();
        w.flush().await.unwrap();
    }

    /// Fake-CLI e2e: duplex NDJSON peer speaks capabilities → text → tool →
    /// approval (allow) → tool_result → done. Proves Desktop drives the stream
    /// and writes stdio-line-v1 decisions without a real `keel` binary.
    #[tokio::test]
    async fn fake_cli_e2e_stream_text_tool_approval_allow_and_done() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, cli_in) = tokio::io::duplex(64 * 1024);
        let sandbox = fake_cli_sandbox();

        let fake = tokio::spawn(async move {
            let mut cli_in = BufReader::new(cli_in);
            write_ndjson_line(
                &mut cli_out,
                &format!(
                    r#"{{"type":"capabilities","approval_protocol":"stdio-line-v1","stop_protocol":"sigint-shell-v1","sandbox":"{sandbox}"}}"#
                ),
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"text","content":"I'll list files."}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"tool_call","id":"tc1","name":"run_shell","arguments":{"command":"ls"}}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"approval_request","protocol":"stdio-line-v1","id":"ap1","tool_call_id":"tc1","tool":"run_shell","arguments":{"command":"ls"}}"#,
            )
            .await;

            let mut decision = Vec::new();
            cli_in.read_until(b'\n', &mut decision).await.unwrap();
            assert_eq!(
                decision, b"allow\n",
                "Desktop must write allow for AllowOnce"
            );

            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"tool_result","id":"tc1","output":"src\n"}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"turn_summary","summary":{"tools":1,"files":0,"tokens":12}}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"done","status":"ok","answer":"Listed the workspace.","error":null}"#,
            )
            .await;
        });

        let mut events = Vec::new();
        let answer = read_keel_turn(
            desktop_in,
            &mut desktop_out,
            IDLE_TIMEOUT,
            |event| events.push(event),
            |_id, tool, summary, args| {
                assert_eq!(tool, "run_shell");
                assert_eq!(summary, "Run ls");
                assert_eq!(args.get("command").and_then(Value::as_str), Some("ls"));
                async { ApprovalDecision::AllowOnce }
            },
        )
        .await
        .expect("fake CLI turn should succeed");

        fake.await.expect("fake CLI task");
        assert_eq!(answer.answer, "Listed the workspace.");
        assert!(
            events.iter().any(
                |e| matches!(e, AgentEvent::ContentDelta { text } if text == "I'll list files.")
            ),
            "expected text delta: {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCallStart { name, .. } if name == "run_shell"
            )),
            "expected tool start: {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCallResult {
                    name,
                    result,
                    is_error: false,
                    edit_id: None,
                } if name == "run_shell" && result == "src\n"
            )),
            "expected tool result: {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::Compacted { note } if note.contains("1 step")
            )),
            "expected turn summary: {events:?}"
        );
        // No file_edit in this stream → still no invented staged edits.
        assert!(
            events
                .iter()
                .all(|e| !matches!(e, AgentEvent::StagedEditAdded { .. })),
            "must not invent staged edits without file_edit: {events:?}"
        );
    }

    /// Fake-CLI e2e deny path: Desktop writes `deny\n` and projects a denied tool result.
    #[tokio::test]
    async fn fake_cli_e2e_approval_deny_projects_error_without_tool_result() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, cli_in) = tokio::io::duplex(64 * 1024);
        let sandbox = fake_cli_sandbox();

        let fake = tokio::spawn(async move {
            let mut cli_in = BufReader::new(cli_in);
            write_ndjson_line(
                &mut cli_out,
                &format!(
                    r#"{{"type":"capabilities","approval_protocol":"stdio-line-v1","stop_protocol":"sigint-shell-v1","sandbox":"{sandbox}"}}"#
                ),
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"tool_call","id":"tc2","name":"run_shell","arguments":{"command":"rm -rf /"}}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"approval_request","protocol":"stdio-line-v1","id":"ap2","tool_call_id":"tc2","tool":"run_shell","arguments":{"command":"rm -rf /"}}"#,
            )
            .await;

            let mut decision = Vec::new();
            cli_in.read_until(b'\n', &mut decision).await.unwrap();
            assert_eq!(decision, b"deny\n");

            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"done","status":"ok","answer":"Stopped.","error":null}"#,
            )
            .await;
        });

        let mut events = Vec::new();
        let answer = read_keel_turn(
            desktop_in,
            &mut desktop_out,
            IDLE_TIMEOUT,
            |event| events.push(event),
            |_id, _tool, _summary, _args| async { ApprovalDecision::Deny },
        )
        .await
        .expect("denied turn should still finish");

        fake.await.expect("fake CLI task");
        assert_eq!(answer.answer, "Stopped.");
        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCallResult {
                    name,
                    is_error: true,
                    result,
                    ..
                } if name == "run_shell" && result.contains("Denied by you")
            )),
            "expected denied tool projection: {events:?}"
        );
    }

    /// Windows-shaped capabilities (`sandbox: "none"`) must still handshake;
    /// Desktop only requires Seatbelt on macOS.
    #[tokio::test]
    async fn fake_cli_e2e_windows_sandbox_none_capabilities_handshake() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, _cli_in) = tokio::io::duplex(64 * 1024);

        let fake = tokio::spawn(async move {
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"capabilities","approval_protocol":"stdio-line-v1","stop_protocol":"sigint-shell-v1","sandbox":"none"}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"done","status":"ok","answer":"windows-shaped ok","error":null}"#,
            )
            .await;
        });

        let answer = read_keel_turn(
            desktop_in,
            &mut desktop_out,
            IDLE_TIMEOUT,
            |_event| {},
            |_id, _tool, _summary, _args| async { ApprovalDecision::Deny },
        )
        .await;

        fake.await.expect("fake CLI task");
        if cfg!(target_os = "macos") {
            let err = answer.expect_err("macOS must reject sandbox none");
            assert!(
                err.to_string().contains("Seatbelt"),
                "unexpected macOS error: {err}"
            );
        } else {
            assert_eq!(
                answer.expect("non-mac accepts sandbox none").answer,
                "windows-shaped ok"
            );
        }
    }

    #[test]
    fn keel_cli_stop_sigint_only_on_unix() {
        assert_eq!(keel_cli_stop_sends_sigint(), cfg!(unix));
    }

    /// Windows stop path (also exercised on Unix CI with `send_sigint = false`):
    /// user stop → [`Ok(None)`] → no SIGINT → short grace wait → `kill` → [`Ok(None)`].
    #[tokio::test]
    async fn fake_cli_windows_stop_grace_wait_then_kill_returns_ok_none() {
        // Process ignores stdin close and outlives a short grace window so kill runs.
        let mut child = crate::appimage::tokio_command("python3")
            .args(["-c", "import time; time.sleep(30)"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn long-lived fake CLI stand-in");
        let stdin = child.stdin.take().expect("stdin");
        let mut stderr = child.stderr.take().expect("stderr");
        let drain =
            tokio::spawn(async move { tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await });

        let stopped: Result<Option<String>> = Ok(None);
        let out = reap_keel_cli_after_turn(
            child,
            stdin,
            drain,
            stopped,
            /* send_sigint */ false,
            Duration::from_millis(80),
        )
        .await
        .expect("Windows stop path must stay Ok");
        assert!(
            out.is_none(),
            "stop without SIGINT must return Ok(None) after grace+kill"
        );
    }

    /// Fake-CLI e2e: reasoning deltas, AllowAlways → `allow\n`, and sentinel veto projection.
    #[tokio::test]
    async fn fake_cli_e2e_reasoning_allow_always_and_sentinel_veto() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, cli_in) = tokio::io::duplex(64 * 1024);
        let sandbox = fake_cli_sandbox();

        let fake = tokio::spawn(async move {
            let mut cli_in = BufReader::new(cli_in);
            write_ndjson_line(
                &mut cli_out,
                &format!(
                    r#"{{"type":"capabilities","approval_protocol":"stdio-line-v1","stop_protocol":"sigint-shell-v1","sandbox":"{sandbox}"}}"#
                ),
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"reasoning","content":"checking safety"}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"tool_call","id":"tc3","name":"run_shell","arguments":{"command":"echo hi"}}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"approval_request","protocol":"stdio-line-v1","id":"ap3","tool_call_id":"tc3","tool":"run_shell","arguments":{"command":"echo hi"}}"#,
            )
            .await;

            let mut decision = Vec::new();
            cli_in.read_until(b'\n', &mut decision).await.unwrap();
            assert_eq!(
                decision, b"allow\n",
                "AllowAlways must still write a single allow line"
            );

            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"tool_result","id":"tc3","output":"hi\n"}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"tool_call","id":"tc4","name":"run_shell","arguments":{"command":"rm -rf /"}}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"sentinel_veto","tool_name":"run_shell","reason":"destructive"}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"done","status":"ok","answer":"vetoed","error":null}"#,
            )
            .await;
        });

        let mut events = Vec::new();
        let answer = read_keel_turn(
            desktop_in,
            &mut desktop_out,
            IDLE_TIMEOUT,
            |event| events.push(event),
            |_id, _tool, _summary, _args| async { ApprovalDecision::AllowAlways },
        )
        .await
        .expect("fake CLI turn should succeed");

        fake.await.expect("fake CLI task");
        assert_eq!(answer.answer, "vetoed");
        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::ThinkingDelta { text } if text == "checking safety"
            )),
            "expected reasoning delta: {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::ToolCallResult {
                    name,
                    is_error: true,
                    result,
                    ..
                } if name == "run_shell" && result.contains("Blocked by Keel security")
            )),
            "expected sentinel veto projection: {events:?}"
        );
        assert!(
            events
                .iter()
                .all(|e| !matches!(e, AgentEvent::StagedEditAdded { .. })),
            "must not invent staged edits: {events:?}"
        );
    }

    /// Failed `done` status must surface the CLI error instead of inventing success.
    #[tokio::test]
    async fn fake_cli_e2e_done_error_status_fails_turn() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, _cli_in) = tokio::io::duplex(64 * 1024);
        let sandbox = fake_cli_sandbox();

        let fake = tokio::spawn(async move {
            write_ndjson_line(
                &mut cli_out,
                &format!(
                    r#"{{"type":"capabilities","approval_protocol":"stdio-line-v1","stop_protocol":"sigint-shell-v1","sandbox":"{sandbox}"}}"#
                ),
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"done","status":"error","answer":null,"error":"model offline"}"#,
            )
            .await;
        });

        let err = read_keel_turn(
            desktop_in,
            &mut desktop_out,
            IDLE_TIMEOUT,
            |_event| {},
            |_id, _tool, _summary, _args| async { ApprovalDecision::Deny },
        )
        .await
        .expect_err("error done must fail the turn");

        fake.await.expect("fake CLI task");
        assert!(
            err.to_string().contains("model offline"),
            "unexpected error: {err}"
        );
    }

    /// Diff/--shadow: CLI `file_edit` (keel#83) projects to StagedEditAdded.
    #[tokio::test]
    async fn fake_cli_file_edit_projects_staged_edit_for_diff_shadow() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, _cli_in) = tokio::io::duplex(64 * 1024);
        let sandbox = fake_cli_sandbox();

        let fake = tokio::spawn(async move {
            write_ndjson_line(
                &mut cli_out,
                &format!(
                    r#"{{"type":"capabilities","approval_protocol":"stdio-line-v1","stop_protocol":"sigint-shell-v1","sandbox":"{sandbox}"}}"#
                ),
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"file_edit","path":"src/main.rs","diff":"--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1 +1 @@\n-fn main() {}\n+fn main() { println!(\"hi\"); }\n","tool_call_id":"call-edit"}"#,
            )
            .await;
            write_ndjson_line(
                &mut cli_out,
                r#"{"type":"done","status":"ok","answer":"edited under shadow","error":null}"#,
            )
            .await;
        });

        let mut events = Vec::new();
        let answer = read_keel_turn(
            desktop_in,
            &mut desktop_out,
            IDLE_TIMEOUT,
            |event| events.push(event),
            |_id, _tool, _summary, _args| async { ApprovalDecision::Deny },
        )
        .await
        .expect("file_edit turn completes");

        fake.await.expect("fake CLI task");
        assert_eq!(answer.answer, "edited under shadow");
        let Some(AgentEvent::StagedEditAdded { edit }) = events
            .iter()
            .find(|e| matches!(e, AgentEvent::StagedEditAdded { .. }))
        else {
            panic!("expected StagedEditAdded from file_edit: {events:?}");
        };
        assert_eq!(edit.path, "src/main.rs");
        assert_eq!(edit.id, "call-edit");
        assert!(edit.diff.contains("println!"), "diff={}", edit.diff);
        // Desktop runs the CLI without --shadow, so the file is already written.
        assert_eq!(edit.status, StagedEditStatus::Applied);
        assert!(edit.added_lines >= 1 && edit.removed_lines >= 1);
    }

    // ---- ACP (`keel --acp`) Code mode -------------------------------------

    fn acp_plan<'a>(log: &'a Path, resume: bool, os: &'a str) -> AcpTurnPlan<'a> {
        AcpTurnPlan {
            log,
            prompt: "Fix calc.py",
            resume,
            idle_timeout: Duration::from_secs(30),
            os,
            shadow: false,
        }
    }

    /// One line from Desktop, parsed.
    async fn acp_read(reader: &mut BufReader<tokio::io::DuplexStream>) -> Value {
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        serde_json::from_str(&line).unwrap_or_else(|_| panic!("not JSON: {line:?}"))
    }

    async fn acp_send(w: &mut tokio::io::DuplexStream, value: Value) {
        write_ndjson_line(w, &value.to_string()).await;
    }

    /// Fake CLI handshake: answer initialize and session/new|load; returns the
    /// session method Desktop used and the prompt request.
    async fn acp_handshake(
        reader: &mut BufReader<tokio::io::DuplexStream>,
        out: &mut tokio::io::DuplexStream,
        sandbox: &str,
    ) -> (Value, Value) {
        let init = acp_read(reader).await;
        assert_eq!(init["method"], "initialize");
        acp_send(out, serde_json::json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1,"agentInfo":{"name":"keel"},"_meta":{"keel":{"sandbox":sandbox}}}})).await;
        let session = acp_read(reader).await;
        acp_send(
            out,
            serde_json::json!({"jsonrpc":"2.0","id":session["id"],"result":{"sessionId":"acp_1"}}),
        )
        .await;
        let prompt = acp_read(reader).await;
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["sessionId"], "acp_1");
        (session, prompt)
    }

    fn acp_update(update: Value) -> Value {
        serde_json::json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"acp_1","update":update}})
    }

    #[tokio::test]
    async fn acp_streams_thoughts_tools_diffs_and_answers_an_approval() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, cli_in) = tokio::io::duplex(64 * 1024);
        let log = std::env::temp_dir().join("never-read.jsonl");
        let fake = tokio::spawn(async move {
            let mut reader = BufReader::new(cli_in);
            let (session, prompt) =
                acp_handshake(&mut reader, &mut cli_out, fake_cli_sandbox()).await;
            assert_eq!(session["method"], "session/new");
            assert_eq!(prompt["params"]["prompt"][0]["text"], "Fix calc.py");
            acp_send(&mut cli_out, acp_update(serde_json::json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"Read it first."}}))).await;
            acp_send(&mut cli_out, acp_update(serde_json::json!({"sessionUpdate":"tool_call","toolCallId":"t1","title":"edit_file","status":"in_progress","rawInput":{"path":"calc.py"}}))).await;
            acp_send(&mut cli_out, serde_json::json!({"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"sessionId":"acp_1","toolCall":{"toolCallId":"t1","title":"edit_file","kind":"edit","rawInput":{"path":"calc.py"}},"options":[]}})).await;
            let answer = acp_read(&mut reader).await;
            assert_eq!(answer["id"], "perm-1");
            assert_eq!(answer["result"]["outcome"]["outcome"], "selected");
            assert_eq!(answer["result"]["outcome"]["optionId"], "allow_once");
            acp_send(&mut cli_out, acp_update(serde_json::json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","content":[{"type":"diff","path":"calc.py","diff":"--- a/calc.py\n+++ b/calc.py\n@@ -1 +1 @@\n-a - b\n+a + b\n"}]}))).await;
            acp_send(&mut cli_out, acp_update(serde_json::json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed","rawOutput":"edited calc.py"}))).await;
            acp_send(&mut cli_out, acp_update(serde_json::json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Fixed "}}))).await;
            acp_send(&mut cli_out, acp_update(serde_json::json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"calc.py."}}))).await;
            acp_send(&mut cli_out, serde_json::json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}})).await;
        });
        let (_stop, stop_rx) = watch::channel(false);
        let mut events = Vec::new();
        let mut asked = Vec::new();
        let answer = drive_acp_turn(
            desktop_in,
            &mut desktop_out,
            acp_plan(&log, false, "linux"),
            stop_rx,
            |event| events.push(event),
            |id, tool, summary, _| {
                asked.push((id, tool, summary));
                async { ApprovalDecision::AllowOnce }
            },
        )
        .await
        .unwrap();
        fake.await.unwrap();
        assert_eq!(
            answer.as_ref().map(|o| o.answer.as_str()),
            Some("Fixed calc.py.")
        );
        assert_eq!(
            asked,
            vec![("perm-1".into(), "edit_file".into(), "Change calc.py".into())]
        );
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| match event {
                AgentEvent::ThinkingDelta { .. } => "thought",
                AgentEvent::ToolCallStart { .. } => "tool",
                AgentEvent::StagedEditAdded { .. } => "diff",
                AgentEvent::ToolCallResult { .. } => "result",
                AgentEvent::ContentDelta { .. } => "text",
                _ => "other",
            })
            .collect();
        assert_eq!(kinds, ["thought", "tool", "diff", "result", "text", "text"]);
        assert!(events.iter().any(|event| matches!(event,
            AgentEvent::StagedEditAdded { edit } if edit.path == "calc.py" && edit.id == "t1" && edit.added_lines == 1)));
        assert!(events.iter().any(|event| matches!(event,
            AgentEvent::ToolCallResult { name, result, is_error: false, .. } if name == "edit_file" && result == "edited calc.py")));
    }

    #[tokio::test]
    async fn acp_deny_rejects_and_shows_the_tool_did_not_run() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, cli_in) = tokio::io::duplex(64 * 1024);
        let log = std::env::temp_dir().join("never-read.jsonl");
        let fake = tokio::spawn(async move {
            let mut reader = BufReader::new(cli_in);
            let (_, prompt) = acp_handshake(&mut reader, &mut cli_out, fake_cli_sandbox()).await;
            acp_send(&mut cli_out, acp_update(serde_json::json!({"sessionUpdate":"tool_call","toolCallId":"s1","title":"shell","rawInput":{"command":"rm -rf build"}}))).await;
            acp_send(&mut cli_out, serde_json::json!({"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"toolCall":{"toolCallId":"s1","title":"shell","rawInput":{"command":"rm -rf build"}}}})).await;
            let answer = acp_read(&mut reader).await;
            assert_eq!(answer["result"]["outcome"]["optionId"], "reject_once");
            acp_send(&mut cli_out, acp_update(serde_json::json!({"sessionUpdate":"tool_call_update","toolCallId":"s1","status":"failed","rawOutput":"denied"}))).await;
            acp_send(&mut cli_out, serde_json::json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}})).await;
        });
        let (_stop, stop_rx) = watch::channel(false);
        let mut events = Vec::new();
        drive_acp_turn(
            desktop_in,
            &mut desktop_out,
            acp_plan(&log, false, "linux"),
            stop_rx,
            |event| events.push(event),
            |_, _, _, _| async { ApprovalDecision::Deny },
        )
        .await
        .unwrap();
        fake.await.unwrap();
        assert!(events.iter().any(|event| matches!(event,
            AgentEvent::ToolCallResult { name, result, is_error: true, .. }
                if name == "shell" && result == "Denied by you. The tool did not run.")));
    }

    #[tokio::test]
    async fn acp_stop_sends_session_cancel_and_ends_the_turn() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, cli_in) = tokio::io::duplex(64 * 1024);
        let log = std::env::temp_dir().join("never-read.jsonl");
        let (stop, stop_rx) = watch::channel(false);
        let fake = tokio::spawn(async move {
            let mut reader = BufReader::new(cli_in);
            let (_, prompt) = acp_handshake(&mut reader, &mut cli_out, fake_cli_sandbox()).await;
            acp_send(&mut cli_out, acp_update(serde_json::json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Working on"}}))).await;
            stop.send(true).unwrap(); // the person presses Stop
            let cancel = acp_read(&mut reader).await;
            assert_eq!(cancel["method"], "session/cancel");
            assert_eq!(cancel["params"]["sessionId"], "acp_1");
            assert!(
                cancel.get("id").is_none(),
                "session/cancel is a notification"
            );
            acp_send(&mut cli_out, serde_json::json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"cancelled"}})).await;
        });
        let mut text = String::new();
        let answer = drive_acp_turn(
            desktop_in,
            &mut desktop_out,
            acp_plan(&log, false, "linux"),
            stop_rx,
            |event| {
                if let AgentEvent::ContentDelta { text: t } = event {
                    text.push_str(&t);
                }
            },
            |_, _, _, _| async { ApprovalDecision::AllowOnce },
        )
        .await
        .unwrap();
        fake.await.unwrap();
        assert_eq!(answer, None, "a stopped turn reports no final answer");
        assert_eq!(text, "Working on", "streamed text before Stop is kept");
    }

    /// The CLI blocks on an open permission request and session/cancel alone
    /// does not free it: Stop must answer the request as cancelled first.
    #[tokio::test]
    async fn acp_stop_during_an_approval_cancels_the_request_then_the_turn() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, cli_in) = tokio::io::duplex(64 * 1024);
        let log = std::env::temp_dir().join("never-read.jsonl");
        let (stop, stop_rx) = watch::channel(false);
        let stop = std::sync::Arc::new(stop);
        let fake = tokio::spawn(async move {
            let mut reader = BufReader::new(cli_in);
            let (_, prompt) = acp_handshake(&mut reader, &mut cli_out, fake_cli_sandbox()).await;
            acp_send(&mut cli_out, serde_json::json!({"jsonrpc":"2.0","id":"perm-7","method":"session/request_permission","params":{"toolCall":{"toolCallId":"s1","title":"shell","rawInput":{"command":"make"}}}})).await;
            let answer = acp_read(&mut reader).await;
            assert_eq!(answer["id"], "perm-7");
            assert_eq!(answer["result"]["outcome"]["outcome"], "cancelled");
            let cancel = acp_read(&mut reader).await;
            assert_eq!(cancel["method"], "session/cancel");
            acp_send(&mut cli_out, serde_json::json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"cancelled"}})).await;
        });
        let stop_for_card = std::sync::Arc::clone(&stop);
        let answer = drive_acp_turn(
            desktop_in,
            &mut desktop_out,
            acp_plan(&log, false, "linux"),
            stop_rx,
            |_| {},
            move |_, _, _, _| {
                // Stop while the card is open: stop_generation flips the stop
                // flag and resolves every pending approval as Deny.
                stop_for_card.send(true).unwrap();
                async { ApprovalDecision::Deny }
            },
        )
        .await
        .unwrap();
        fake.await.unwrap();
        assert_eq!(answer, None);
    }

    #[tokio::test]
    async fn acp_resumes_the_threads_journal_with_session_load() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, cli_in) = tokio::io::duplex(64 * 1024);
        let log = std::env::temp_dir().join("keel-desktop-thread.jsonl");
        let expected = log.to_string_lossy().into_owned();
        let fake = tokio::spawn(async move {
            let mut reader = BufReader::new(cli_in);
            let (session, prompt) =
                acp_handshake(&mut reader, &mut cli_out, fake_cli_sandbox()).await;
            assert_eq!(session["method"], "session/load");
            assert_eq!(session["params"]["logPath"], expected);
            acp_send(&mut cli_out, serde_json::json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":"end_turn"}})).await;
        });
        let (_stop, stop_rx) = watch::channel(false);
        let answer = drive_acp_turn(
            desktop_in,
            &mut desktop_out,
            acp_plan(&log, true, "linux"),
            stop_rx,
            |_| {},
            |_, _, _, _| async { ApprovalDecision::Deny },
        )
        .await
        .unwrap();
        fake.await.unwrap();
        assert_eq!(answer.as_ref().map(|o| o.answer.as_str()), Some(""));
    }

    #[tokio::test]
    async fn acp_on_a_mac_requires_seatbelt_confinement() {
        let (mut cli_out, desktop_in) = tokio::io::duplex(64 * 1024);
        let (mut desktop_out, cli_in) = tokio::io::duplex(64 * 1024);
        let log = std::env::temp_dir().join("never-read.jsonl");
        tokio::spawn(async move {
            let mut reader = BufReader::new(cli_in);
            let init = acp_read(&mut reader).await;
            // No `_meta.keel.sandbox`: an ACP CLI that cannot say how it confines commands.
            acp_send(
                &mut cli_out,
                serde_json::json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1}}),
            )
            .await;
        });
        let (_stop, stop_rx) = watch::channel(false);
        let error = drive_acp_turn(
            desktop_in,
            &mut desktop_out,
            acp_plan(&log, false, "macos"),
            stop_rx,
            |_| {},
            |_, _, _, _| async { ApprovalDecision::Deny },
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(error.contains("Seatbelt"), "{error}");
    }

    #[tokio::test]
    async fn acp_cli_that_exits_before_initialize_is_reported_as_closed_early() {
        let (cli_out, desktop_in) = tokio::io::duplex(1024);
        let (mut desktop_out, _cli_in) = tokio::io::duplex(1024);
        drop(cli_out);
        let log = std::env::temp_dir().join("never-read.jsonl");
        let (_stop, stop_rx) = watch::channel(false);
        let error = drive_acp_turn(
            desktop_in,
            &mut desktop_out,
            acp_plan(&log, false, "linux"),
            stop_rx,
            |_| {},
            |_, _, _, _| async { ApprovalDecision::Deny },
        )
        .await
        .unwrap_err();
        assert!(error.downcast_ref::<AcpClosedEarly>().is_some(), "{error}");
    }

    /// A real child process: a `keel` from before ACP rejects `--acp`, and
    /// Desktop reports that as unsupported (so Code falls back to --json).
    /// The arguments it was started with include the chosen `--profile`.
    #[cfg(unix)]
    #[test]
    fn acp_old_keel_binary_is_detected_as_unsupported() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("keel_old_cli_{}", uuid::Uuid::new_v4()));
        let root = dir.join("ws");
        std::fs::create_dir_all(&root).unwrap();
        let args_file = dir.join("args.txt");
        let bin = dir.join("keel");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\necho \"$@\" > '{}'\necho 'error: unknown option --acp' >&2\nexit 2\n",
                args_file.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (_stop, stop_rx) = watch::channel(false);
        let error = {
            let _guard = env_lock();
            let previous = std::env::var_os("PATH");
            // Put the fake `keel` first but keep the rest of PATH, so tests
            // running at the same time can still start `python3`, `git`, ...
            let mut dirs = vec![dir.clone()];
            dirs.extend(previous.iter().flat_map(std::env::split_paths));
            std::env::set_var("PATH", std::env::join_paths(dirs).unwrap());
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let log = dir.join("journal.jsonl");
            let result = runtime.block_on(run_keel_acp_turn(
                KeelAcpTurn {
                    root: &root,
                    log: &log,
                    prompt: "hi",
                    base_url: "http://127.0.0.1:9/v1",
                    model: "m",
                    profile: Some("minimal"),
                    max_context_tokens: Some(16384),
                    shadow: true,
                },
                stop_rx,
                |_| {},
                |_, _, _, _| async { ApprovalDecision::Deny },
            ));
            match previous {
                Some(value) => std::env::set_var("PATH", value),
                None => std::env::remove_var("PATH"),
            }
            result.unwrap_err()
        };
        assert!(
            error.downcast_ref::<KeelAcpUnsupported>().is_some(),
            "{error:#}"
        );
        let args = std::fs::read_to_string(&args_file).unwrap();
        assert!(
            args.starts_with("--acp --safety-mode safe --root"),
            "{args}"
        );
        assert!(args.contains("--profile minimal"), "{args}");
        assert!(args.contains("--max-context-tokens 16384"), "{args}");
        assert!(args.contains("--shadow"), "{args}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn an_old_cli_that_exits_mid_write_still_falls_back_to_json() {
        // CI flake: the old CLI exited before Desktop's `initialize` write
        // landed, so the turn failed with "Broken pipe" instead of falling back.
        let pipe = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
            .context("Writing to the Keel CLI");
        let error =
            classify_acp_exit::<String>(Err(pipe), "error: unknown option --acp").unwrap_err();
        assert!(
            error.downcast_ref::<KeelAcpUnsupported>().is_some(),
            "{error:#}"
        );

        let quiet = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::BrokenPipe));
        let error = classify_acp_exit::<String>(Err(quiet), "").unwrap_err();
        assert!(error.downcast_ref::<KeelAcpUnsupported>().is_none());

        let other =
            classify_acp_exit::<String>(Err(anyhow::anyhow!("model said no")), "unknown option")
                .unwrap_err();
        assert!(
            other.downcast_ref::<KeelAcpUnsupported>().is_none(),
            "{other:#}"
        );
        assert_eq!(
            classify_acp_exit(Ok(Some(String::from("done"))), "")
                .unwrap()
                .as_deref(),
            Some("done")
        );
    }

    #[tokio::test]
    async fn acp_rejects_an_unknown_profile_before_starting_anything() {
        let (_stop, stop_rx) = watch::channel(false);
        let root = std::env::temp_dir();
        let error = run_keel_acp_turn(
            KeelAcpTurn {
                root: &root,
                log: &root.join("never.jsonl"),
                prompt: "hi",
                base_url: "http://127.0.0.1:9/v1",
                model: "m",
                profile: Some("everything"),
                max_context_tokens: None,
                shadow: false,
            },
            stop_rx,
            |_| {},
            |_, _, _, _| async { ApprovalDecision::Deny },
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("Unknown Code tool set")
                || error.contains("Install the current Keel CLI"),
            "{error}"
        );
    }

    #[test]
    fn acp_projects_turn_summary_context_tokens_and_subagent_updates() {
        let mut tools = HashMap::new();
        let mut edits = TurnEdits::default();
        let mut text = String::new();
        let mut context_tokens = 0u64;
        let mut events = Vec::new();
        let mut emit = |event: AgentEvent| events.push(event);

        project_acp_update(
            &serde_json::json!({
                "sessionUpdate": "subagent_start",
                "label": "researcher: inspect auth"
            }),
            &mut tools,
            &mut edits,
            &mut text,
            &mut context_tokens,
            false,
            &mut emit,
        );
        project_acp_update(
            &serde_json::json!({
                "sessionUpdate": "subagent_end",
                "label": "researcher: inspect auth"
            }),
            &mut tools,
            &mut edits,
            &mut text,
            &mut context_tokens,
            false,
            &mut emit,
        );
        project_acp_update(
            &serde_json::json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call-edit-1",
                "title": "edit_file",
                "rawInput": {"path": "src/lib.rs"}
            }),
            &mut tools,
            &mut edits,
            &mut text,
            &mut context_tokens,
            false,
            &mut emit,
        );
        project_acp_update(
            &serde_json::json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call-edit-1",
                "status": "completed",
                "content": [{
                    "type": "diff",
                    "path": "src/lib.rs",
                    "diff": "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n"
                }]
            }),
            &mut tools,
            &mut edits,
            &mut text,
            &mut context_tokens,
            false,
            &mut emit,
        );
        project_acp_update(
            &serde_json::json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call-edit-1",
                "status": "completed",
                "rawOutput": "edited src/lib.rs"
            }),
            &mut tools,
            &mut edits,
            &mut text,
            &mut context_tokens,
            false,
            &mut emit,
        );
        project_acp_update(
            &serde_json::json!({
                "sessionUpdate": "turn_summary",
                "summary": {
                    "tool_calls": 2,
                    "modified_files": ["src/lib.rs"],
                    "lines_added": 4,
                    "lines_deleted": 1,
                    "estimated_tokens": 1420
                }
            }),
            &mut tools,
            &mut edits,
            &mut text,
            &mut context_tokens,
            false,
            &mut emit,
        );

        assert_eq!(context_tokens, 1420);
        assert!(events.iter().any(
            |e| matches!(e, AgentEvent::SubagentStart { label } if label == "researcher: inspect auth")
        ));
        assert!(events.iter().any(
            |e| matches!(e, AgentEvent::SubagentEnd { label } if label == "researcher: inspect auth")
        ));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::ToolCallResult {
                name,
                edit_id: Some(edit_id),
                ..
            } if name == "edit_file" && edit_id == "call-edit-1"
        )));
        let notes: Vec<String> = events
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::Compacted { note } => Some(note),
                _ => None,
            })
            .collect();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("2 steps"), "{}", notes[0]);
    }

    #[test]
    fn acp_shadow_stages_pending_edit_and_applies_via_unified_diff() {
        let root = std::env::temp_dir().join(format!("keel_shadow_diff_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("calc.py");
        std::fs::write(&file, "def add(a, b):\n    return a - b\n").unwrap();

        let mut tools = HashMap::new();
        let mut edits = TurnEdits::default();
        let mut text = String::new();
        let mut context_tokens = 0u64;
        let mut events = Vec::new();
        let mut emit = |event: AgentEvent| events.push(event);

        project_acp_update(
            &serde_json::json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "shadow-edit-1",
                "status": "completed",
                "content": [{
                    "type": "diff",
                    "path": "calc.py",
                    "diff": "--- a/calc.py\n+++ b/calc.py\n@@ -1,2 +1,2 @@\n def add(a, b):\n-    return a - b\n+    return a + b\n"
                }]
            }),
            &mut tools,
            &mut edits,
            &mut text,
            &mut context_tokens,
            true,
            &mut emit,
        );

        let mut edit = events
            .into_iter()
            .find_map(|e| match e {
                AgentEvent::StagedEditAdded { edit } => Some(edit),
                _ => None,
            })
            .expect("expected StagedEditAdded");
        assert_eq!(edit.id, "shadow-edit-1");
        assert_eq!(edit.status, StagedEditStatus::Pending);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "def add(a, b):\n    return a - b\n"
        );

        crate::tools::apply_staged_edit(&root, &mut edit).expect("apply shadow diff");
        assert_eq!(edit.status, StagedEditStatus::Applied);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "def add(a, b):\n    return a + b\n"
        );

        crate::tools::undo_applied_edit(&root, &mut edit).expect("undo shadow diff");
        assert_eq!(edit.status, StagedEditStatus::Reverted);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "def add(a, b):\n    return a - b\n"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// Seen in a real run: two edits and a read of one file became three pending
    /// edits with overlapping diffs, and approving them all failed.
    #[test]
    fn buffered_edits_to_one_file_stay_one_edit_that_applies() {
        let root = std::env::temp_dir().join(format!("keel_one_edit_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let first = "--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n-one\n+ONE\n two\n three\n";
        let both = "--- a/a.txt\n+++ b/a.txt\n@@ -1,3 +1,3 @@\n-one\n+ONE\n two\n-three\n+THREE\n";

        let mut turn = TurnEdits::default();
        let mut saved = Vec::new();
        for (tool, diff) in [("edit-1", first), ("edit-2", both), ("read-1", both)] {
            if let Some(edit) = turn.stage("a.txt".into(), diff.into(), Some(tool.into()), true) {
                crate::tools::upsert_staged_edit(&mut saved, edit);
            }
        }
        assert_eq!(saved.len(), 1, "{saved:?}");
        assert_eq!(saved[0].id, "edit-1");
        assert_eq!((saved[0].added_lines, saved[0].removed_lines), (2, 2));

        for edit in &mut saved {
            crate::tools::apply_staged_edit(&root, edit).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "ONE\ntwo\nTHREE\n"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn edits_the_engine_saves_or_drops_stop_waiting_for_review() {
        let update = |v: Value, edits: &mut TurnEdits, saved: &mut Vec<StagedEdit>| {
            let mut tools = HashMap::from([("t1".to_string(), v["name"].as_str().unwrap().into())]);
            let (mut text, mut tokens) = (String::new(), 0);
            project_acp_update(
                &v["update"],
                &mut tools,
                edits,
                &mut text,
                &mut tokens,
                true,
                &mut |event| {
                    if let AgentEvent::StagedEditAdded { edit } = event {
                        crate::tools::upsert_staged_edit(saved, edit);
                    }
                },
            );
        };
        let edit = |diff: &str| {
            serde_json::json!({"name":"edit_file","update":{"sessionUpdate":"tool_call_update","toolCallId":"t1",
                "content":[{"type":"diff","path":"a.txt","diff":diff}]}})
        };
        let done = |name: &str, status: &str| {
            serde_json::json!({"name":name,"update":{"sessionUpdate":"tool_call_update","toolCallId":"t1",
                "status":status,"rawOutput":"committed 1 file(s): a.txt"}})
        };
        let statuses = |saved: &[StagedEdit]| saved.iter().map(|e| e.status).collect::<Vec<_>>();
        let (mut edits, mut saved) = (TurnEdits::default(), Vec::new());

        update(edit("@@ -1 +1 @@\n-one\n+ONE\n"), &mut edits, &mut saved);
        update(done("shell", "completed"), &mut edits, &mut saved);
        update(done("vfs_commit", "failed"), &mut edits, &mut saved);
        assert_eq!(statuses(&saved), [StagedEditStatus::Pending]);
        update(done("vfs_commit", "completed"), &mut edits, &mut saved);
        assert_eq!(statuses(&saved), [StagedEditStatus::Applied]);

        // A later change to the same file is a new edit that waits for review.
        edits
            .stage(
                "a.txt".into(),
                "@@ -1 +1 @@\n-ONE\n+two\n".into(),
                Some("t2".into()),
                true,
            )
            .into_iter()
            .for_each(|edit| crate::tools::upsert_staged_edit(&mut saved, edit));
        assert_eq!(
            statuses(&saved),
            [StagedEditStatus::Applied, StagedEditStatus::Pending]
        );
        update(done("vfs_rollback", "completed"), &mut edits, &mut saved);
        assert_eq!(
            statuses(&saved),
            [StagedEditStatus::Applied, StagedEditStatus::Discarded]
        );
    }

    #[test]
    fn install_cli_binary_copies_and_marks_executable() {
        let root = std::env::temp_dir().join(format!("keel_install_cli_{}", uuid::Uuid::new_v4()));
        let src = root.join("picked");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&src, b"#!/bin/sh\necho keel 0.1\n").unwrap();
        let dir = root.join("cli");
        let dest = install_cli_binary_into(&dir, &src).unwrap();
        assert!(dest.starts_with(&dir));
        assert_eq!(std::fs::read(&dest).unwrap(), std::fs::read(&src).unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "installed binary must be executable");
        }
        assert!(
            install_cli_binary_into(&dir, &root).is_err(),
            "a folder is refused"
        );
        let empty = root.join("empty");
        std::fs::write(&empty, b"").unwrap();
        assert!(
            install_cli_binary_into(&dir, &empty).is_err(),
            "an empty file is refused"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn safe_journal_export_name_strips_path_separators() {
        let name = safe_journal_export_name("abc/../evil", "Hello World!!/../x");
        // "!!/../" becomes six '-' chars between world and x.
        assert_eq!(name, "keel-desktop-abcevil-hello-world------x.jsonl");
        assert!(!name.contains('/'));
        assert!(!name.contains('\\'));
    }

    #[test]
    fn export_keel_session_log_copies_into_sessions_dir() {
        let _guard = env_lock();
        let dir = std::env::temp_dir().join(format!("keel_export_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("source.jsonl");
        std::fs::write(
            &source,
            r#"{"kind":"user","data":{"text":"hi"}}
"#,
        )
        .unwrap();
        let validated = validate_keel_session_log(&source).unwrap();
        assert_eq!(validated, source.canonicalize().unwrap());

        // Point Keel home at a temp tree so export does not touch the real ~/.keel.
        // (dirs::home_dir on Windows uses Known Folder APIs; KEEL_HOME is the override.)
        let fake_home = dir.join("home");
        std::fs::create_dir_all(&fake_home).unwrap();
        let prev_keel_home = std::env::var_os("KEEL_HOME");
        std::env::set_var("KEEL_HOME", &fake_home);
        let exported =
            export_keel_session_log(&source, "sess-1", "My Thread").expect("export should succeed");
        match prev_keel_home {
            Some(value) => std::env::set_var("KEEL_HOME", value),
            None => std::env::remove_var("KEEL_HOME"),
        }
        assert!(
            exported.starts_with(fake_home.join(".keel").join("sessions")),
            "exported={exported:?} fake_home={fake_home:?}"
        );
        assert_eq!(
            exported.file_name().and_then(|n| n.to_str()),
            Some("keel-desktop-sess-1-my-thread.jsonl")
        );
        assert_eq!(
            std::fs::read_to_string(&exported).unwrap(),
            std::fs::read_to_string(&source).unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keel_home_and_sessions_dir_honor_keel_home_override() {
        let _guard = env_lock();
        let dir = std::env::temp_dir().join(format!("keel_home_{}", uuid::Uuid::new_v4()));
        let fake_home = dir.join("portable");
        std::fs::create_dir_all(&fake_home).unwrap();
        let prev = std::env::var_os("KEEL_HOME");
        std::env::set_var("KEEL_HOME", &fake_home);

        assert_eq!(keel_home_dir().as_deref(), Some(fake_home.as_path()));
        assert_eq!(
            keel_sessions_dir(),
            Some(fake_home.join(".keel").join("sessions"))
        );
        assert!(
            default_keel_sessions_dir().is_none(),
            "sessions dir must not be advertised before it exists"
        );
        let created = ensure_keel_sessions_dir().expect("create sessions");
        assert_eq!(created, fake_home.join(".keel").join("sessions"));
        assert_eq!(default_keel_sessions_dir(), Some(created));

        match prev {
            Some(value) => std::env::set_var("KEEL_HOME", value),
            None => std::env::remove_var("KEEL_HOME"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_keel_home_falls_through_to_dirs_home() {
        let _guard = env_lock();
        let prev = std::env::var_os("KEEL_HOME");
        std::env::set_var("KEEL_HOME", "");
        let home = keel_home_dir();
        match prev {
            Some(value) => std::env::set_var("KEEL_HOME", value),
            None => std::env::remove_var("KEEL_HOME"),
        }
        // Empty override must not win; dirs::home_dir() may still be Some.
        if let Some(dirs_home) = dirs::home_dir() {
            assert_eq!(home, Some(dirs_home));
        }
    }

    #[test]
    fn validate_keel_session_log_rejects_missing_paths() {
        let missing =
            std::env::temp_dir().join(format!("no-journal-{}.jsonl", uuid::Uuid::new_v4()));
        let err = validate_keel_session_log(&missing).unwrap_err().to_string();
        assert!(err.contains("Cannot find"), "unexpected: {err}");
    }

    #[test]
    fn validate_keel_session_log_rejects_directories() {
        let dir = std::env::temp_dir().join(format!("keel_journal_dir_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let err = validate_keel_session_log(&dir).unwrap_err().to_string();
        assert!(
            err.contains("not a regular file") || err.contains("Cannot find"),
            "unexpected: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_keel_session_accepts_tool_arg_aliases() {
        let dir = std::env::temp_dir().join(format!("keel_journal_alias_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("session.jsonl");
        // CLI journals may use tool/args/result instead of name/arguments/output.
        std::fs::write(
            &path,
            r#"{"kind":"user","data":{"text":"run"}}
{"kind":"assistant","data":{"text":"Working."}}
{"kind":"tool","data":{"tool":"run_shell","args":{"command":"pwd"},"result":"/tmp\n"}}
"#,
        )
        .unwrap();
        let messages = read_keel_session(&path).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1].tool_calls.len(), 1);
        assert_eq!(messages[1].tool_calls[0].name, "run_shell");
        assert_eq!(
            messages[1].tool_calls[0].arguments.get("command"),
            Some(&Value::String("pwd".into()))
        );
        assert_eq!(messages[1].tool_calls[0].result.as_deref(), Some("/tmp\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chat_session_from_keel_journal_sets_code_preset_title_and_log() {
        use crate::apps::AppPreset;

        let dir = std::env::temp_dir().join(format!("keel_import_{}", uuid::Uuid::new_v4()));
        let sessions = dir.join(".keel").join("sessions");
        let workspace = dir.join("workspace");
        std::fs::create_dir_all(&sessions).unwrap();
        std::fs::create_dir_all(&workspace).unwrap();
        let long = "a".repeat(60);
        let journal = sessions.join("imported.jsonl");
        std::fs::write(
            &journal,
            format!(
                r#"{{"kind":"user","data":{{"text":"{long}"}}}}
{{"kind":"assistant","data":{{"text":"ok"}}}}
"#
            ),
        )
        .unwrap();

        let session = chat_session_from_keel_journal(&journal, &workspace)
            .expect("import from ~/.keel/sessions-shaped path");
        assert_eq!(session.app_preset, AppPreset::Code);
        assert_eq!(session.title.len(), 48);
        assert_eq!(session.title, "a".repeat(48));
        assert_eq!(
            session.workspace_path.as_deref(),
            Some(workspace.to_string_lossy().as_ref())
        );
        assert_eq!(
            session.keel_session_log.as_deref(),
            Some(journal.canonicalize().unwrap().as_path())
        );
        assert_eq!(session.messages.len(), 2);
        assert_eq!(session.messages[0].role, "user");
        assert!(session.staged_edits.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn require_code_session_journal_gates_reveal_and_export_handoff() {
        use crate::apps::AppPreset;
        use crate::sessions::ChatSession;

        let dir = std::env::temp_dir().join(format!("keel_handoff_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let journal = dir.join("thread.jsonl");
        std::fs::write(
            &journal,
            r#"{"kind":"user","data":{"text":"hi"}}
"#,
        )
        .unwrap();
        let canonical = journal.canonicalize().unwrap();

        let mut code = ChatSession {
            id: "s1".into(),
            title: "Code".into(),
            project_id: None,
            pinned: false,
            app_preset: AppPreset::Code,
            workspace_path: Some(dir.to_string_lossy().into_owned()),
            keel_session_log: Some(journal.clone()),
            code_checkout: None,
            applied_code_patch: None,
            last_code_test: None,
            messages: Vec::new(),
            staged_edits: Vec::new(),
            updated_at: 1,
            allowed_tools: Vec::new(),
            allowed_tools_workspace: None,
            accounts: Vec::new(),
            scheduled: false,
        };
        assert_eq!(
            require_code_session_journal(&code).expect("code+journal"),
            canonical
        );

        code.keel_session_log = None;
        let missing = require_code_session_journal(&code).unwrap_err().to_string();
        assert!(
            missing.contains("no Keel CLI journal"),
            "unexpected: {missing}"
        );

        code.app_preset = AppPreset::Chat;
        code.keel_session_log = Some(journal);
        let wrong_preset = require_code_session_journal(&code).unwrap_err().to_string();
        assert!(
            wrong_preset.contains("only available for Code"),
            "unexpected: {wrong_preset}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
