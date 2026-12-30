//! Pinned-TLS local host server and 24/7 scheduler for pairing Keel Mobile via QR code.
//!
//! Security model:
//! - Generates and persists a self-signed X.509 certificate under `<data_dir>/secrets/`
//!   (`0o600` on Unix; never written into `config.json`).
//! - Every phone has its own 256-bit bearer key: see [`crate::phone_keys`].
//! - The QR code (`keelpair://v1?...`) carries the host display name, ordered HTTPS URLs
//!   (LAN + optional Tailscale), the leaf certificate's SHA-256 fingerprint, and the
//!   key for the next phone.
//! - Every `/api/v1/*` request requires `Authorization: Bearer <key>` of a paired phone.
//! - A phone may run commands only when that was turned on for it at this computer, and
//!   each command still needs its own yes.

use anyhow::{bail, Context, Result};
use qrcode::render::{svg, unicode};
use qrcode::QrCode;
use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::io::Write;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, oneshot, watch, Mutex};
use tokio::task::AbortHandle;
use tokio_rustls::TlsAcceptor;

use crate::accounts::{Account, AccountAccess};
use crate::agent::{commands_available, run_agent_turn, AgentEvent, ApprovalDecision, TurnParams};
use crate::apps::AppPreset;
use crate::compaction::ChatTurnMessage;
use crate::job_clock::{next_daily_run, normalize_time, unattended_note};
use crate::job_runs::{retry_time, LateClock, LateReason};
use crate::keep_awake::KeepAwake;
use crate::mcp::McpConfigFile;
use crate::models::list_models;
use crate::phone_keys::{Phone, PhoneKeys};
use crate::remote::load_external_api_key;
use crate::runtime::RuntimeManager;
use crate::sessions::{
    list_sessions, load_session, save_session, tidy_chat_title, ChatSession, DesktopConfig,
    UiMessage,
};
use crate::thread_folder;
use crate::tools::{
    apply_staged_edit, apply_waiting_edits, undo_applied_edit, AppliedEdits, StagedEdit,
    StagedEditStatus,
};
use crate::watched_folder::{compute_watch_hash, OwnWork, WatchedFiles, WatchedState};

pub const DEFAULT_MOBILE_HOST_PORT: u16 = 11488;
const MAX_HTTP_HEADER_BYTES: usize = 32 * 1024;
const MAX_HTTP_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Everything before the token check is open to any device on the network,
/// so it is bounded in size, time and number of connections.
const MAX_OPEN_CONNECTIONS: usize = 64;
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_HEAD_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_BODY_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_BUFFERED_EVENTS: usize = 2000;
/// Recent accepted phone sends remembered so a retried POST cannot start a
/// second turn or add the user message twice.
const MAX_ACCEPTED_REQUESTS: usize = 32;
/// How long a job waits for an answer before it goes on without one.
const ANSWER_WAIT_SECS: u64 = 12 * 60 * 60;
const MAX_SCHEDULE_RUNS: usize = 20;
const MAX_RUN_SUMMARY_CHARS: usize = 4_000;

pub(crate) fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PairingBundle {
    pub version: u8,
    pub host_name: String,
    pub urls: Vec<String>,
    pub fingerprint: String,
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MobileHostStatus {
    pub running: bool,
    pub port: u16,
    pub host_name: String,
    pub urls: Vec<String>,
    pub fingerprint: String,
    pub pairing_uri: Option<String>,
    pub qr_svg: Option<String>,
    pub active_turns: usize,
    pub pending_approvals: usize,
    pub schedule_count: usize,
    pub error: Option<String>,
    #[serde(default)]
    pub phones: Vec<Phone>,
    /// False where Keel itself never runs commands (macOS).
    #[serde(default)]
    pub commands_available: bool,
    /// Whether the computer's firewall is likely to keep phones out.
    #[serde(default = "crate::firewall::FirewallStatus::clear")]
    pub firewall: crate::firewall::FirewallStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostAvailableModel {
    pub id: String,
    pub name: String,
    pub installed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostInfoResponse {
    pub protocol_version: u8,
    pub host_name: String,
    pub desktop_version: String,
    pub model_name: String,
    pub model_id: Option<String>,
    pub runtime_state: String,
    pub available_models: Vec<HostAvailableModel>,
    pub active_turns: usize,
    pub pending_approvals: usize,
    pub schedule_count: usize,
    /// What this host can do beyond protocol 1, so a phone offers only that.
    #[serde(default)]
    pub features: Vec<String>,
}

/// A phone may undo an applied change.
const FEATURE_UNDO_EDIT: &str = "undo_edit";
/// A phone may apply several reviewed changes in one request.
const FEATURE_APPLY_EDITS: &str = "apply_edits";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostThreadSummary {
    pub id: String,
    pub title: String,
    pub app_preset: AppPreset,
    pub workspace_path: Option<String>,
    pub status: String,
    pub pending_approvals: usize,
    pub message_count: usize,
    pub updated_at: u64,
    /// Git branch of `workspace_path`, when that directory is a checkout. The
    /// phone shows it beside the session so two worktrees are distinguishable.
    #[serde(default)]
    pub branch: Option<String>,
    /// Files staged for review in this session. Lets a session list say "2 to
    /// review" without opening the thread.
    #[serde(default)]
    pub pending_edits: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostApprovalInfo {
    pub id: String,
    pub tool: String,
    pub summary: String,
    pub arguments_json: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostFolder {
    pub name: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostThreadDetail {
    pub id: String,
    pub title: String,
    pub app_preset: AppPreset,
    pub workspace_path: Option<String>,
    pub status: String,
    pub messages: Vec<UiMessage>,
    pub staged_edits: Vec<StagedEdit>,
    pub pending_approvals: Vec<HostApprovalInfo>,
    pub latest_seq: u64,
    pub error: Option<String>,
    pub updated_at: u64,
    /// The model's checklist for this session, newest first call wins.
    #[serde(default)]
    pub plan: Vec<crate::plan::TodoItem>,
    /// The turn currently running in this thread, when there is one. A phone
    /// uses this to ignore frames from a different turn and to resume only the
    /// current turn's event stream.
    #[serde(default)]
    pub turn_id: Option<String>,
    /// Sequence number just before the current turn's first event. Passing it
    /// as `after` replays the current turn, never earlier turns.
    #[serde(default)]
    pub turn_start_seq: Option<u64>,
    /// `starting_model` while the desktop is loading/waking the model for the
    /// current turn; absent once the turn is actually running.
    #[serde(default)]
    pub phase: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostSseEvent {
    pub seq: u64,
    pub kind: String,
    pub data: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleRunStatus {
    Running,
    Done,
    Error,
    Stopped,
    Interrupted,
    SkippedUnchanged,
}

impl ScheduleRunStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Error => "error",
            Self::Stopped => "stopped",
            Self::Interrupted => "interrupted",
            Self::SkippedUnchanged => "skipped_unchanged",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleRun {
    pub id: String,
    pub started_at: u64,
    pub finished_at: Option<u64>,
    pub thread_id: Option<String>,
    pub status: ScheduleRunStatus,
    pub error: Option<String>,
    /// The start of the job's answer, so a list of results needs no chat file.
    #[serde(default)]
    pub summary: Option<String>,
    /// How many times this run was started. A retry reuses the same run.
    #[serde(default)]
    pub attempts: u32,
    /// The planned time, when the run started late for a reason worth telling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub late: Option<LateReason>,
    /// The question nobody answered in time. The run went on without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unanswered: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostSchedule {
    pub id: String,
    pub name: String,
    pub prompt: String,
    #[serde(default)]
    pub app_preset: AppPreset,
    #[serde(default)]
    pub workspace_path: Option<String>,
    #[serde(default = "default_interval_minutes")]
    pub interval_minutes: u64,
    /// `HH:MM` on this computer's clock. When set, `interval_minutes` is unused.
    #[serde(default)]
    pub daily_at: Option<String>,
    #[serde(default)]
    pub weekdays_only: bool,
    /// Chosen weekdays for `daily_at`, 1 = Monday to 7 = Sunday. Empty: every
    /// day, or as `weekdays_only` says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<u8>,
    /// The user let this job search the web without asking each time.
    #[serde(default)]
    pub allow_web: bool,
    /// Accounts this job may read. It then gets nothing else.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accounts: Vec<Account>,
    /// Whether this job may propose shell commands. False when created by a phone
    /// that is not allowed to run commands on this computer.
    #[serde(default = "default_true")]
    pub allow_commands: bool,
    #[serde(default = "default_true")]
    pub repeat: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub watch_path: Option<String>,
    #[serde(default)]
    pub last_watch_hash: Option<String>,
    #[serde(default)]
    pub last_run_at: Option<u64>,
    #[serde(default)]
    pub next_run_at: u64,
    /// When the failed newest run is tried again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at: Option<u64>,
    #[serde(default)]
    pub last_thread_id: Option<String>,
    #[serde(default = "default_idle")]
    pub last_status: String,
    #[serde(default)]
    pub runs: Vec<ScheduleRun>,
}

impl HostSchedule {
    fn next_run_after(&self, now: u64) -> Result<u64> {
        match self.daily_at.as_deref() {
            Some(time) => next_daily_run(&chrono::Local, now, time, |day| {
                let day = day.number_from_monday() as u8;
                if self.days.is_empty() {
                    !self.weekdays_only || day < 6
                } else {
                    self.days.contains(&day)
                }
            }),
            None => Ok(now.saturating_add(self.interval_minutes.max(1).saturating_mul(60))),
        }
    }

    /// The time this job should have started, if that has come.
    fn due_since(&self, now: u64) -> Option<u64> {
        let planned = self.enabled.then_some(self.next_run_at);
        [planned, self.retry_at]
            .into_iter()
            .flatten()
            .filter(|at| *at <= now)
            .min()
    }
}

/// What a person chooses when adding or changing a job.
#[derive(Debug, Clone, Deserialize)]
pub struct ScheduleInput {
    pub name: String,
    pub prompt: String,
    #[serde(default)]
    pub app_preset: AppPreset,
    #[serde(default)]
    pub workspace_path: Option<String>,
    #[serde(default = "default_interval_minutes")]
    pub interval_minutes: u64,
    #[serde(default)]
    pub daily_at: Option<String>,
    #[serde(default)]
    pub weekdays_only: bool,
    #[serde(default)]
    pub days: Vec<u8>,
    #[serde(default)]
    pub allow_web: bool,
    #[serde(default)]
    pub accounts: Vec<Account>,
    /// `None` leaves a changed job as it was. A new one may propose commands.
    #[serde(default)]
    pub allow_commands: Option<bool>,
    #[serde(default = "default_true")]
    pub repeat: bool,
    #[serde(default)]
    pub next_run_at: Option<u64>,
    #[serde(default)]
    pub watch_path: Option<String>,
    /// Wait for the first change instead of running once for what is there.
    #[serde(default)]
    pub watch_from_now: bool,
}

impl ScheduleInput {
    fn checked(mut self) -> Result<Self> {
        self.name = self.name.trim().to_string();
        self.prompt = self.prompt.trim().to_string();
        if self.name.is_empty() || self.prompt.is_empty() {
            bail!("Schedule name and prompt are required");
        }
        self.daily_at = self.daily_at.as_deref().map(normalize_time).transpose()?;
        self.days.sort_unstable();
        self.days.dedup();
        if self.days.iter().any(|day| !(1..=7).contains(day)) {
            bail!("Days are numbers from 1 (Monday) to 7 (Sunday)");
        }
        self.interval_minutes = self.interval_minutes.max(1);
        self.watch_path = self.watch_path.filter(|path| !path.trim().is_empty());
        self.workspace_path = self.workspace_path.filter(|path| !path.trim().is_empty());
        // A page can carry instructions meant for the model. With files in
        // reach and nobody watching, its next search could give them away.
        if self.allow_web && self.app_preset != AppPreset::Chat {
            bail!("A job that uses a folder has to ask before it searches the web");
        }
        if self.allow_web && self.watch_path.is_some() {
            bail!("A job that watches a folder cannot use the web without asking");
        }
        // Private text, text from strangers and a way out must never meet.
        if !self.accounts.is_empty()
            && (self.allow_web
                || self.app_preset != AppPreset::Chat
                || self.workspace_path.is_some()
                || self.watch_path.is_some())
        {
            bail!("A job that reads an account cannot also use the web or a folder");
        }
        Ok(self)
    }

    /// What the watched folder looks like now, for a job that waits for the
    /// first change.
    fn watch_baseline(&self) -> Result<Option<String>> {
        self.watch_path
            .as_deref()
            .filter(|_| self.watch_from_now)
            .map(|path| compute_watch_hash(Path::new(path)))
            .transpose()
    }
}

/// A job plus what it needs from the user right now.
#[derive(Debug, Clone, Serialize)]
pub struct ScheduleOverview {
    #[serde(flatten)]
    pub schedule: HostSchedule,
    pub pending_approvals: Vec<HostApprovalInfo>,
    /// Drafts in the job's chat that wait for review.
    pub pending_edits: usize,
}

/// The parts of a job that its turn needs.
struct JobRun {
    run_id: String,
    allow_web: bool,
    allow_commands: bool,
    /// Started by the clock. A failed "Run now" is shown at once instead.
    may_retry: bool,
}

/// How a job's run ended.
struct RunEnd {
    status: ScheduleRunStatus,
    error: Option<String>,
    summary: Option<String>,
    unanswered: Option<String>,
    /// It had used a tool, so it may have changed something.
    used_tool: bool,
    /// Trying again cannot do anything twice.
    may_retry: bool,
}

impl RunEnd {
    fn new(status: ScheduleRunStatus) -> Self {
        Self {
            status,
            error: None,
            summary: None,
            unanswered: None,
            used_tool: false,
            may_retry: false,
        }
    }
}

/// Keeps jobs and phones out of a chat while the app itself changes it. Both
/// save the whole chat, so the last one would erase what the other wrote.
pub struct ChatHold {
    host: Arc<MobileHostRuntime>,
    thread_id: String,
}

impl Drop for ChatHold {
    fn drop(&mut self) {
        if let Some(state) = self.host.lock_turns().get_mut(&self.thread_id) {
            state.held = false;
        }
    }
}

/// Runs due jobs until dropped.
pub struct SchedulerHandle(AbortHandle);

impl Drop for SchedulerHandle {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Must be called inside a Tokio runtime.
pub fn start_scheduler(runtime: Arc<MobileHostRuntime>) -> SchedulerHandle {
    let task = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(15));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            runtime.run_due_schedules_once().await;
        }
    });
    SchedulerHandle(task.abort_handle())
}

fn save_turn_edit(data_dir: &Path, thread_id: &str, edit: &StagedEdit) -> Result<()> {
    let mut session = load_session(data_dir, thread_id)?;
    crate::tools::upsert_staged_edit(&mut session.staged_edits, edit.clone());
    session.updated_at = now_epoch();
    save_session(data_dir, &session)
}

/// Keeps what a turn wrote and did before it failed or was stopped.
fn save_partial_reply(
    data_dir: &Path,
    thread_id: &str,
    reply: crate::recording::ReplyDraft,
    status: &str,
    reason: &str,
) -> Result<()> {
    if reply.is_empty() {
        return Ok(());
    }
    let mut session = load_session(data_dir, thread_id)?;
    session.messages.push(reply.end(status, reason));
    session.updated_at = now_epoch();
    save_session(data_dir, &session)
}

/// Every look at the web or an account failed, for example because the network
/// was not back yet after sleep. A "no" from the user or an empty search is an
/// answer, not a failure.
fn nothing_worked(logs: &[crate::sessions::UiToolLog]) -> Option<crate::agent::Unfinished> {
    let mut last = None;
    for log in logs.iter().filter(|log| log.name != "todo_write") {
        let problem = log
            .result
            .as_deref()
            .filter(|_| log.is_error)?
            .strip_prefix("Error: ")?;
        if problem.starts_with("User denied") || problem.contains("No search results found") {
            return None;
        }
        last = problem.lines().next();
    }
    last.map(|problem| crate::agent::Unfinished {
        reason: format!("Nothing it tried to read could be reached. The last problem: {problem}"),
        retry_helps: true,
    })
}

fn run_summary(content: &str) -> Option<String> {
    let text = content.trim();
    if text.is_empty() {
        return None;
    }
    let mut summary: String = text.chars().take(MAX_RUN_SUMMARY_CHARS).collect();
    if summary.len() < text.len() {
        summary.push('…');
    }
    Some(summary)
}

fn default_interval_minutes() -> u64 {
    60
}

fn default_true() -> bool {
    true
}

fn default_idle() -> String {
    "idle".to_string()
}

#[derive(Debug, Clone)]
pub struct HostIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub fingerprint: String,
}

#[derive(Debug, Clone)]
pub struct EndpointOverride {
    pub base_url: String,
    pub model_name: String,
    pub model_id: Option<String>,
    pub api_key: Option<String>,
}

struct PendingHostApproval {
    info: HostApprovalInfo,
    responder: oneshot::Sender<ApprovalDecision>,
}

#[derive(Debug, Clone)]
struct AcceptedPhoneTurn {
    request_id: String,
    prompt: String,
    turn_id: String,
    after_seq: u64,
}

struct ThreadRunState {
    status: String,
    error: Option<String>,
    next_seq: u64,
    /// Events for the current turn only. Cleared when a new turn starts so a
    /// phone reconnecting can never replay prose from an earlier turn.
    events: VecDeque<HostSseEvent>,
    tx: broadcast::Sender<HostSseEvent>,
    pending_approvals: HashMap<String, PendingHostApproval>,
    always_allowed: HashSet<String>,
    abort: Option<AbortHandle>,
    schedule_run_id: Option<String>,
    /// Something else is writing in this chat: see [`ChatHold`].
    held: bool,
    /// Whether the current turn has used a tool.
    used_tool: bool,
    /// The reply as far as it has come, kept when the turn fails or is stopped.
    reply: crate::recording::ReplyDraft,
    /// The question in the current job run that nobody answered in time.
    unanswered: Option<String>,
    turn_id: Option<String>,
    turn_start_seq: Option<u64>,
    /// `starting_model` while `ensure_model` is waking the local model.
    phase: Option<String>,
    /// Recently accepted sends keyed by the phone's request id.
    accepted: VecDeque<AcceptedPhoneTurn>,
    /// When the current tool call began, for `tool_result.duration_ms`.
    /// Tools run one at a time inside a turn, so one slot is enough.
    tool_started: Option<Instant>,
    /// Newest `todo_write` list for this session.
    plan: Vec<crate::plan::TodoItem>,
    /// The phone that started the current turn, if any, and whether it had
    /// command permission at turn start.
    started_by_phone: Option<String>,
    started_with_commands: bool,
}

impl ThreadRunState {
    fn new() -> Self {
        let (tx, _) = broadcast::channel(256);
        Self {
            status: "idle".to_string(),
            error: None,
            next_seq: 1,
            events: VecDeque::new(),
            tx,
            pending_approvals: HashMap::new(),
            always_allowed: HashSet::new(),
            abort: None,
            schedule_run_id: None,
            held: false,
            used_tool: false,
            reply: Default::default(),
            unanswered: None,
            turn_id: None,
            turn_start_seq: None,
            phase: None,
            accepted: VecDeque::new(),
            tool_started: None,
            plan: Vec::new(),
            started_by_phone: None,
            started_with_commands: false,
        }
    }

    fn recall_request(&self, request_id: &str) -> Option<&AcceptedPhoneTurn> {
        self.accepted
            .iter()
            .find(|accepted| accepted.request_id == request_id)
    }

    fn remember_request(&mut self, accepted: AcceptedPhoneTurn) {
        while self.accepted.len() >= MAX_ACCEPTED_REQUESTS {
            self.accepted.pop_front();
        }
        self.accepted.push_back(accepted);
    }

    fn emit(&mut self, kind: &str, mut data: Value) -> u64 {
        if let Value::Object(ref mut map) = data {
            if !map.contains_key("turn_id") {
                if let Some(ref turn_id) = self.turn_id {
                    map.insert("turn_id".to_string(), json!(turn_id));
                }
            }
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let ev = HostSseEvent {
            seq,
            kind: kind.to_string(),
            data,
        };
        if self.events.len() >= MAX_BUFFERED_EVENTS {
            self.events.pop_front();
        }
        self.events.push_back(ev.clone());
        let _ = self.tx.send(ev);
        seq
    }
}

/// Starts the local model when a phone message or a due schedule needs it.
/// Opening the desktop does not load the model; this callback does, on demand.
/// One line describing a tool call, for a phone's activity row. Arguments
/// arrive as JSON and the interesting field differs per tool; a raw JSON blob
/// reads as noise on a phone-width screen.
fn tool_call_summary(name: &str, arguments: &Value) -> String {
    fn text<'a>(arguments: &'a Value, key: &str) -> Option<&'a str> {
        arguments.get(key).and_then(Value::as_str)
    }
    fn clipped(value: &str) -> String {
        let one_line = value.split_whitespace().collect::<Vec<_>>().join(" ");
        if one_line.chars().count() > 64 {
            let cut: String = one_line.chars().take(61).collect();
            format!("{cut}…")
        } else {
            one_line
        }
    }

    let line = match name {
        "search_files" => text(arguments, "pattern"),
        "read_file" | "list_files" | "propose_edit" | "create_file" | "edit_workbook"
        | "delete_file" => text(arguments, "path"),
        "rename_file" => {
            return match (text(arguments, "path"), text(arguments, "new_path")) {
                (Some(from), Some(to)) => format!("{name} {} → {}", clipped(from), clipped(to)),
                (Some(from), None) => format!("{name} {}", clipped(from)),
                _ => name.to_string(),
            };
        }
        "run_shell" => text(arguments, "command"),
        "run_sql" => text(arguments, "sql").or_else(|| text(arguments, "query")),
        "web_search" => text(arguments, "query"),
        "read_url" => text(arguments, "url"),
        _ => None,
    };

    match line.map(str::trim) {
        Some(detail) if !detail.is_empty() => format!("{name} {}", clipped(detail)),
        _ => name.to_string(),
    }
}

/// The branch a workspace is on, read from `.git/HEAD`. Worktrees point at a
/// separate git dir through a `.git` file, so both layouts are followed. Any
/// failure (no checkout, unreadable file, detached head) is `None` rather than
/// an error: this only decorates a session row.
fn workspace_branch(path: &str) -> Option<String> {
    let git = Path::new(path).join(".git");
    let head = if git.is_file() {
        let text = std::fs::read_to_string(&git).ok()?;
        let dir = text.trim().strip_prefix("gitdir:")?.trim();
        let dir_path = if Path::new(dir).is_absolute() {
            PathBuf::from(dir)
        } else {
            Path::new(path).join(dir)
        };
        dir_path.join("HEAD")
    } else {
        git.join("HEAD")
    };
    let head = std::fs::read_to_string(head).ok()?;
    let head = head.trim();
    if let Some(reference) = head.strip_prefix("ref:") {
        let reference = reference.trim();
        let name = reference.strip_prefix("refs/heads/").unwrap_or(reference);
        if name.is_empty() {
            None
        } else {
            Some(name.to_string())
        }
    } else if head.len() >= 7 {
        Some(head.chars().take(12).collect())
    } else {
        None
    }
}

pub type EnsureModel =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<()>> + Send>> + Send + Sync>;

pub struct MobileHostRuntime {
    pub data_dir: PathBuf,
    pub config: Arc<Mutex<DesktopConfig>>,
    pub runtime: Arc<Mutex<RuntimeManager>>,
    pub host_name: String,
    pub override_endpoint: Option<EndpointOverride>,
    ensure_model: Option<EnsureModel>,
    phones: std::sync::Mutex<PhoneKeys>,
    revoked_phones: broadcast::Sender<String>,
    turns: std::sync::Mutex<HashMap<String, ThreadRunState>>,
    schedules: Mutex<Vec<HostSchedule>>,
    schedule_dispatch: Mutex<()>,
    late_clock: std::sync::Mutex<LateClock>,
    /// What the watched folder held when a run started, by run.
    watched: std::sync::Mutex<HashMap<String, WatchedFiles>>,
    answer_wait_secs: std::sync::atomic::AtomicU64,
    /// `~/Keel`: where phone Work/Code chats go when the Desktop has no recent folder.
    fallback_folder: std::sync::Mutex<Option<PathBuf>>,
}

pub struct MobileHostHandle {
    pub runtime: Arc<MobileHostRuntime>,
    pub port: u16,
    pub urls: Vec<String>,
    pub fingerprint: String,
    shutdown_tx: watch::Sender<bool>,
    /// Set when this host also runs the jobs (`keel-desktop-cli host`).
    _scheduler: Option<SchedulerHandle>,
}

impl MobileHostHandle {
    /// What the QR code holds: the way in for one more phone.
    pub fn pairing_uri(&self) -> Result<String> {
        let key = self.runtime.phones().invitation()?;
        Ok(build_pairing_uri(
            &self.runtime.host_name,
            &self.urls,
            &self.fingerprint,
            &key,
        ))
    }

    pub async fn status(&self) -> MobileHostStatus {
        let (uri, error) = match self.pairing_uri() {
            Ok(uri) => (Some(uri), None),
            Err(error) => (None, Some(format!("{error:#}"))),
        };
        let qr_svg = uri.as_deref().and_then(|uri| render_qr_svg(uri).ok());
        let (active_turns, pending_approvals) = self.runtime.activity_counts().await;
        let schedule_count = self.runtime.list_schedules().await.len();
        MobileHostStatus {
            running: true,
            port: self.port,
            host_name: self.runtime.host_name.clone(),
            urls: self.urls.clone(),
            fingerprint: self.fingerprint.clone(),
            pairing_uri: uri,
            qr_svg,
            active_turns,
            pending_approvals,
            schedule_count,
            error,
            phones: self.runtime.phones().phones(),
            commands_available: commands_available(),
            firewall: crate::firewall::status(&self.runtime.data_dir, self.port),
        }
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

impl Drop for MobileHostHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn stopped_status(port: u16, error: Option<String>) -> MobileHostStatus {
    MobileHostStatus {
        running: false,
        port,
        host_name: detect_host_name(),
        urls: Vec::new(),
        fingerprint: String::new(),
        pairing_uri: None,
        qr_svg: None,
        active_turns: 0,
        pending_approvals: 0,
        schedule_count: 0,
        error,
        phones: Vec::new(),
        commands_available: commands_available(),
        firewall: crate::firewall::FirewallStatus::clear(),
    }
}

pub fn detect_host_name() -> String {
    for env_key in ["KEEL_HOST_NAME", "HOSTNAME", "COMPUTERNAME"] {
        if let Ok(val) = std::env::var(env_key) {
            let clean = val.trim();
            if !clean.is_empty() {
                return clean.chars().take(64).collect();
            }
        }
    }
    if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
        let clean = raw.trim();
        if !clean.is_empty() {
            return clean.chars().take(64).collect();
        }
    }
    "My Computer".to_string()
}

pub fn detect_lan_ipv4() -> Option<IpAddr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    // Does not transmit any packet; asks the OS routing table for our default egress IP.
    if sock.connect("192.0.2.1:80").is_err() {
        return None;
    }
    let ip = sock.local_addr().ok()?.ip();
    if ip.is_loopback() || ip.is_unspecified() {
        return None;
    }
    Some(ip)
}

pub fn detect_tailscale_ipv4() -> Option<IpAddr> {
    let out = crate::appimage::std_command("tailscale")
        .args(["ip", "-4"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .map(str::trim)
        .find_map(|line| line.parse::<IpAddr>().ok())
        .filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
}

pub fn detect_reachable_urls(port: u16) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(lan) = detect_lan_ipv4() {
        let u = format!("https://{lan}:{port}");
        if !urls.contains(&u) {
            urls.push(u);
        }
    }
    if let Some(ts) = detect_tailscale_ipv4() {
        let u = format!("https://{ts}:{port}");
        if !urls.contains(&u) {
            urls.push(u);
        }
    }
    if urls.is_empty() {
        urls.push(format!("https://127.0.0.1:{port}"));
    }
    urls
}

pub(crate) fn secrets_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("secrets")
}

pub(crate) fn write_private_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let temp = path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let res = (|| -> std::io::Result<()> {
        let mut file = opts.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    res?;
    Ok(())
}

pub fn cert_fingerprint_sha256(cert_der: &[u8]) -> String {
    let digest = Sha256::digest(cert_der);
    hex::encode(digest)
}

pub fn load_or_create_identity(data_dir: &Path, extra_sans: &[String]) -> Result<HostIdentity> {
    let dir = secrets_dir(data_dir);
    let cert_path = dir.join("mobile_host_cert.der");
    let key_path = dir.join("mobile_host_key.der");

    if let (Ok(cert_der), Ok(key_der)) = (std::fs::read(&cert_path), std::fs::read(&key_path)) {
        if !cert_der.is_empty() && !key_der.is_empty() {
            let fingerprint = cert_fingerprint_sha256(&cert_der);
            return Ok(HostIdentity {
                cert_der,
                key_der,
                fingerprint,
            });
        }
    }

    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, "Keel Desktop Local Host");
    params.subject_alt_names = vec![
        SanType::DnsName("localhost".try_into()?),
        SanType::IpAddress(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
        SanType::IpAddress(IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)),
    ];
    for san in extra_sans {
        if let Ok(ip) = san.parse::<IpAddr>() {
            let s = SanType::IpAddress(ip);
            if !params.subject_alt_names.contains(&s) {
                params.subject_alt_names.push(s);
            }
        } else if let Ok(dns) = san.clone().try_into() {
            let s = SanType::DnsName(dns);
            if !params.subject_alt_names.contains(&s) {
                params.subject_alt_names.push(s);
            }
        }
    }

    let key_pair = KeyPair::generate().context("generate self-signed TLS key pair")?;
    let cert = params
        .self_signed(&key_pair)
        .context("generate self-signed TLS certificate")?;
    let cert_der = cert.der().to_vec();
    let key_der = key_pair.serialize_der();

    write_private_bytes(&cert_path, &cert_der)?;
    write_private_bytes(&key_path, &key_der)?;

    let fingerprint = cert_fingerprint_sha256(&cert_der);
    Ok(HostIdentity {
        cert_der,
        key_der,
        fingerprint,
    })
}

fn pct_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        let keep = matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn pct_decode(input: &str) -> Result<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                bail!("invalid percent-encoding");
            }
            let hi = (bytes[i + 1] as char)
                .to_digit(16)
                .context("invalid hex digit")?;
            let lo = (bytes[i + 2] as char)
                .to_digit(16)
                .context("invalid hex digit")?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).context("invalid UTF-8 in pairing URI")
}

pub fn build_pairing_uri(
    host_name: &str,
    urls: &[String],
    fingerprint: &str,
    token: &str,
) -> String {
    let joined_urls = urls.join(",");
    format!(
        "keelpair://v1?n={}&u={}&f={}&t={}",
        pct_encode(host_name.trim()),
        pct_encode(&joined_urls),
        pct_encode(&fingerprint.to_ascii_lowercase()),
        pct_encode(token.trim())
    )
}

pub fn parse_pairing_uri(raw: &str) -> Result<PairingBundle> {
    let trimmed = raw.trim();
    let Some(query) = trimmed.strip_prefix("keelpair://v1?") else {
        bail!("Pairing link must start with keelpair://v1?");
    };
    let mut name: Option<String> = None;
    let mut urls_raw: Option<String> = None;
    let mut fp: Option<String> = None;
    let mut token: Option<String> = None;
    for pair in query.split('&') {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        let val = pct_decode(v)?;
        match k {
            "n" => name = Some(val),
            "u" => urls_raw = Some(val),
            "f" => fp = Some(val),
            "t" => token = Some(val),
            _ => {}
        }
    }
    let host_name = name
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.len() <= 64)
        .context("Missing or invalid host name")?;
    let urls: Vec<String> = urls_raw
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if urls.is_empty() || urls.len() > 6 {
        bail!("Pairing link must include 1 to 6 HTTPS addresses");
    }
    for u in &urls {
        let parsed = reqwest::Url::parse(u).context("Invalid host URL in pairing link")?;
        if parsed.scheme() != "https"
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || !(parsed.path().is_empty() || parsed.path() == "/")
        {
            bail!("Every host address must be a clean https:// origin");
        }
    }
    let fingerprint = fp
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("Invalid certificate fingerprint")?;
    let token = token
        .map(|s| s.trim().to_string())
        .filter(|s| s.len() >= 16 && s.len() <= 256 && !s.chars().any(char::is_whitespace))
        .context("Invalid pairing token")?;
    Ok(PairingBundle {
        version: 1,
        host_name,
        urls,
        fingerprint,
        token,
    })
}

pub fn render_qr_svg(payload: &str) -> Result<String> {
    let code = QrCode::new(payload.as_bytes()).context("encode pairing QR code")?;
    let svg_xml = code
        .render::<svg::Color>()
        .min_dimensions(220, 220)
        .quiet_zone(true)
        .dark_color(svg::Color("#111315"))
        .light_color(svg::Color("#ffffff"))
        .build();
    Ok(svg_xml)
}

pub fn render_qr_terminal(payload: &str) -> Result<String> {
    let code = QrCode::new(payload.as_bytes()).context("encode terminal QR code")?;
    Ok(code
        .render::<unicode::Dense1x2>()
        .dark_color(unicode::Dense1x2::Light)
        .light_color(unicode::Dense1x2::Dark)
        .quiet_zone(true)
        .build())
}

fn schedules_path(data_dir: &Path) -> PathBuf {
    data_dir.join("mobile_host_schedules.json")
}

fn load_schedules_from_disk(data_dir: &Path) -> Vec<HostSchedule> {
    let path = schedules_path(data_dir);
    let raw = match std::fs::read(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            eprintln!("Could not read the Keelbot jobs: {error}");
            return Vec::new();
        }
    };
    if let Ok(jobs) = serde_json::from_slice(&raw) {
        return jobs;
    }
    // The next save replaces the file, so keep what could not be read, and
    // keep every job that is still whole.
    let copy = data_dir.join("mobile_host_schedules.unreadable.json");
    let kept = std::fs::copy(&path, &copy);
    eprintln!(
        "Some Keelbot jobs could not be read. Copy at {}: {}",
        copy.display(),
        if kept.is_ok() { "saved" } else { "failed" }
    );
    serde_json::from_slice::<Vec<Value>>(&raw)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|job| serde_json::from_value(job).ok())
        .collect()
}

fn save_schedules_to_disk(data_dir: &Path, items: &[HostSchedule]) -> Result<()> {
    std::fs::create_dir_all(data_dir)?;
    crate::projects::write_json(&schedules_path(data_dir), &items)?;
    Ok(())
}

impl MobileHostRuntime {
    pub fn new(
        data_dir: PathBuf,
        config: Arc<Mutex<DesktopConfig>>,
        runtime: Arc<Mutex<RuntimeManager>>,
        host_name: String,
        override_endpoint: Option<EndpointOverride>,
        ensure_model: Option<EnsureModel>,
    ) -> Arc<Self> {
        let mut schedules = load_schedules_from_disk(&data_dir);
        let now = now_epoch();
        for schedule in &mut schedules {
            for run in &mut schedule.runs {
                if run.status == ScheduleRunStatus::Running {
                    run.status = ScheduleRunStatus::Interrupted;
                    run.finished_at = Some(now);
                }
            }
            if schedule.last_status == ScheduleRunStatus::Running.label() {
                schedule.last_status = ScheduleRunStatus::Interrupted.label().to_string();
            }
        }
        let phones = std::sync::Mutex::new(PhoneKeys::load(&data_dir));
        let (revoked_phones, _) = broadcast::channel(64);
        Arc::new(Self {
            data_dir,
            config,
            runtime,
            host_name,
            override_endpoint,
            ensure_model,
            phones,
            revoked_phones,
            turns: std::sync::Mutex::new(HashMap::new()),
            schedules: Mutex::new(schedules),
            schedule_dispatch: Mutex::new(()),
            late_clock: std::sync::Mutex::new(LateClock::new(now)),
            watched: Default::default(),
            answer_wait_secs: ANSWER_WAIT_SECS.into(),
            fallback_folder: std::sync::Mutex::new(
                dirs::home_dir().map(|home| thread_folder::fallback_folder(&home)),
            ),
        })
    }

    fn fallback_folder(&self) -> Option<PathBuf> {
        self.fallback_folder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    #[cfg(test)]
    fn set_fallback_folder(&self, path: Option<PathBuf>) {
        *self
            .fallback_folder
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = path;
    }

    fn lock_turns(&self) -> std::sync::MutexGuard<'_, HashMap<String, ThreadRunState>> {
        self.turns.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn phones(&self) -> std::sync::MutexGuard<'_, PhoneKeys> {
        self.phones.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Removes a paired phone, immediately drops its open SSE streams, and
    /// cancels any active turns it started.
    pub async fn remove_phone(&self, id: &str) -> Result<()> {
        self.phones().remove(id)?;
        let _ = self.revoked_phones.send(id.to_string());
        let active: Vec<String> = {
            let turns = self.lock_turns();
            turns
                .iter()
                .filter(|(_, state)| {
                    state.turn_id.is_some() && state.started_by_phone.as_deref() == Some(id)
                })
                .map(|(tid, _)| tid.clone())
                .collect()
        };
        for tid in active {
            self.cancel_thread(&tid).await;
        }
        Ok(())
    }

    /// Changes whether a phone may run commands. Turning it off also stops any
    /// active command-capable turns started by that phone.
    pub async fn set_phone_commands(&self, id: &str, allowed: bool) -> Result<()> {
        self.phones().allow_commands(id, allowed)?;
        if !allowed {
            let active: Vec<String> = {
                let turns = self.lock_turns();
                turns
                    .iter()
                    .filter(|(_, state)| {
                        state.turn_id.is_some()
                            && state.started_with_commands
                            && state.started_by_phone.as_deref() == Some(id)
                    })
                    .map(|(tid, _)| tid.clone())
                    .collect()
            };
            for tid in active {
                self.cancel_thread(&tid).await;
            }
        }
        Ok(())
    }

    fn may_run_commands(&self, phone_id: &str) -> bool {
        self.phones()
            .get(phone_id)
            .is_some_and(|phone| phone.may_run_commands)
    }

    pub async fn activity_counts(&self) -> (usize, usize) {
        let guard = self.lock_turns();
        let active = guard
            .values()
            .filter(|s| s.status == "running" || s.status == "waiting_approval")
            .count();
        let approvals: usize = guard.values().map(|s| s.pending_approvals.len()).sum();
        (active, approvals)
    }

    pub async fn info(&self) -> HostInfoResponse {
        let cfg = self.config.lock().await.clone();
        let models = list_models(&self.data_dir, &cfg.custom_model_paths);
        let (active_turns, pending_approvals) = self.activity_counts().await;
        let schedule_count = self.schedules.lock().await.len();

        let (model_name, model_id, runtime_state) = if let Some(ref ov) = self.override_endpoint {
            (
                ov.model_name.clone(),
                ov.model_id.clone(),
                "running".to_string(),
            )
        } else {
            let st = self.runtime.lock().await.status();
            let active_id = st
                .active_model_id
                .clone()
                .or_else(|| Some(cfg.selected_model_id.clone()));
            let name = active_id
                .as_deref()
                .and_then(|id| models.iter().find(|m| m.id == id))
                .map(|m| m.name.clone())
                .or_else(|| cfg.external_model_name.clone())
                .or_else(|| active_id.clone())
                .unwrap_or_else(|| "Local model".to_string());
            (name, active_id, st.state)
        };

        let available_models = models
            .into_iter()
            .filter(|m| m.installed && !m.damaged)
            .map(|m| HostAvailableModel {
                id: m.id,
                name: m.name,
                installed: true,
            })
            .collect();

        HostInfoResponse {
            protocol_version: 1,
            host_name: self.host_name.clone(),
            desktop_version: crate::version().to_string(),
            model_name,
            model_id,
            runtime_state,
            available_models,
            active_turns,
            pending_approvals,
            schedule_count,
            features: [FEATURE_UNDO_EDIT, FEATURE_APPLY_EDITS]
                .map(str::to_string)
                .to_vec(),
        }
    }

    pub async fn list_threads(&self) -> Vec<HostThreadSummary> {
        let summaries = list_sessions(&self.data_dir);
        let turns = self.lock_turns();
        summaries
            .into_iter()
            .map(|s| {
                let (status, pending_approvals) = turns
                    .get(&s.id)
                    .map(|t| (t.status.clone(), t.pending_approvals.len()))
                    .unwrap_or_else(|| ("idle".to_string(), 0));
                let branch = s.workspace_path.as_deref().and_then(workspace_branch);
                HostThreadSummary {
                    id: s.id,
                    title: s.title,
                    app_preset: s.app_preset,
                    workspace_path: s.workspace_path,
                    status,
                    pending_approvals,
                    message_count: s.message_count,
                    updated_at: s.updated_at,
                    branch,
                    pending_edits: s.pending_edits,
                }
            })
            .collect()
    }

    /// The folder a phone Work/Code chat works in when it didn't name one:
    /// the Desktop's current folder, else `~/Keel` (created on first use).
    async fn default_thread_folder(&self) -> Option<String> {
        let recents = self.config.lock().await.recent_workspaces.clone();
        let folder = thread_folder::default_folder(&recents, self.fallback_folder().as_deref())?;
        if let Err(error) = thread_folder::ensure_folder(&folder) {
            eprintln!("Phone chat has no folder: {error:#}");
            return None;
        }
        Some(folder.display().to_string())
    }

    /// Folders a phone may switch a chat to, best first.
    pub async fn list_folders(&self) -> Vec<HostFolder> {
        let recents = self.config.lock().await.recent_workspaces.clone();
        thread_folder::choosable_folders(&recents, self.fallback_folder().as_deref())
            .into_iter()
            .map(|path| HostFolder {
                name: thread_folder::display_name(&path),
                path: path.display().to_string(),
            })
            .collect()
    }

    /// Folders a phone names when creating a chat or schedule must be ones it
    /// could also pick from [`Self::list_folders`]; a watched folder must lie
    /// inside one. The Desktop window itself is not limited by this.
    pub async fn check_phone_paths(
        &self,
        workspace_path: Option<&str>,
        watch_path: Option<&str>,
    ) -> Result<()> {
        let recents = self.config.lock().await.recent_workspaces.clone();
        let fallback = self.fallback_folder();
        if let Some(path) = workspace_path.map(str::trim).filter(|p| !p.is_empty()) {
            if !thread_folder::is_choosable(Path::new(path), &recents, fallback.as_deref()) {
                bail!("That folder isn't one of this computer's Keel folders");
            }
        }
        if let Some(path) = watch_path.map(str::trim).filter(|p| !p.is_empty()) {
            if !thread_folder::is_inside_choosable(Path::new(path), &recents, fallback.as_deref()) {
                bail!("Only folders inside this computer's Keel folders can be watched");
            }
        }
        Ok(())
    }

    /// Move a chat to another folder. Only folders from [`Self::list_folders`]
    /// are accepted, and not while the chat is running a turn or held on desktop.
    pub async fn set_thread_folder(&self, id: &str, path: &str) -> Result<HostThreadDetail> {
        let recents = self.config.lock().await.recent_workspaces.clone();
        let wanted = PathBuf::from(path.trim());
        if !thread_folder::is_choosable(&wanted, &recents, self.fallback_folder().as_deref()) {
            bail!("That folder isn't one of this computer's Keel folders");
        }
        thread_folder::ensure_folder(&wanted)?;
        {
            let mut turns = self.lock_turns();
            if let Some(state) = turns.get(id) {
                if state.turn_id.is_some() {
                    bail!("This chat is still working; stop it before switching folders");
                }
                if state.held {
                    bail!("This chat is being used on the computer right now. Try again when that is done.");
                }
            }
            let mut session = load_session(&self.data_dir, id)?;
            if !thread_folder::needs_folder(session.app_preset) {
                bail!("Chat mode doesn't use a folder");
            }
            session.workspace_path = Some(wanted.display().to_string());
            // A Code checkout belongs to the old folder.
            session.code_checkout = None;
            session.updated_at = now_epoch();
            save_session(&self.data_dir, &session)?;
            if let Some(state) = turns.get_mut(id) {
                state.always_allowed.clear();
            }
        }
        self.thread_detail(id).await
    }

    pub async fn create_thread(
        &self,
        title: Option<String>,
        app_preset: AppPreset,
        workspace_path: Option<String>,
    ) -> Result<HostThreadDetail> {
        self.create_thread_for(title, app_preset, workspace_path, Vec::new(), false)
            .await
    }

    async fn create_thread_for(
        &self,
        title: Option<String>,
        app_preset: AppPreset,
        workspace_path: Option<String>,
        accounts: Vec<Account>,
        scheduled: bool,
    ) -> Result<HostThreadDetail> {
        let clean_title = title
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "New chat".to_string());
        let workspace_path = match workspace_path.filter(|p| !p.trim().is_empty()) {
            Some(path) => Some(path),
            None if thread_folder::needs_folder(app_preset) => self.default_thread_folder().await,
            None => None,
        };
        let session = ChatSession {
            id: uuid::Uuid::new_v4().to_string(),
            title: clean_title,
            project_id: None,
            pinned: false,
            app_preset,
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
            accounts,
            scheduled,
        };
        save_session(&self.data_dir, &session)?;
        self.thread_detail(&session.id).await
    }

    pub async fn thread_detail(&self, id: &str) -> Result<HostThreadDetail> {
        let session = load_session(&self.data_dir, id)?;
        let turns = self.lock_turns();
        let (status, pending_approvals, latest_seq, error, turn_id, turn_start_seq, phase) = turns
            .get(id)
            .map(|t| {
                let mut approvals: Vec<HostApprovalInfo> = t
                    .pending_approvals
                    .values()
                    .map(|p| p.info.clone())
                    .collect();
                approvals.sort_by(|a, b| a.id.cmp(&b.id));
                (
                    t.status.clone(),
                    approvals,
                    t.next_seq.saturating_sub(1),
                    t.error.clone(),
                    t.turn_id.clone(),
                    t.turn_start_seq,
                    t.phase.clone(),
                )
            })
            .unwrap_or_else(|| ("idle".to_string(), Vec::new(), 0, None, None, None, None));
        let plan = turns.get(id).map(|t| t.plan.clone()).unwrap_or_default();

        Ok(HostThreadDetail {
            id: session.id,
            title: session.title,
            app_preset: session.app_preset,
            workspace_path: session.workspace_path,
            status,
            messages: session.messages,
            staged_edits: session.staged_edits,
            pending_approvals,
            latest_seq,
            error,
            updated_at: session.updated_at,
            plan,
            turn_id,
            turn_start_seq,
            phase,
        })
    }

    async fn resolve_endpoint(&self) -> Result<(String, String, usize, Option<String>)> {
        if let Some(ref ov) = self.override_endpoint {
            return Ok((
                ov.base_url.clone(),
                ov.model_name.clone(),
                16_384,
                ov.api_key.clone(),
            ));
        }
        if let Some(ready) = self.endpoint_from_runtime().await {
            return Ok(ready);
        }
        if let Some(ensure) = &self.ensure_model {
            ensure()
                .await
                .context("Couldn't start the AI for this message.")?;
            if let Some(ready) = self.endpoint_from_runtime().await {
                return Ok(ready);
            }
        }
        bail!("No AI model is running on this computer yet. Start a model in Keel Desktop first.")
    }

    async fn endpoint_from_runtime(&self) -> Option<(String, String, usize, Option<String>)> {
        let cfg = self.config.lock().await.clone();
        let st = self.runtime.lock().await.status();
        let context_size = st
            .active_context_size
            .filter(|&c| c > 0)
            .or_else(|| (cfg.context_window > 0).then_some(cfg.context_window))
            .unwrap_or(16_384) as usize;
        if matches!(st.state.as_str(), "running" | "external") && !st.base_url.is_empty() {
            let model = st
                .active_model_id
                .or(cfg.external_model_name.clone())
                .filter(|id| !id.trim().is_empty())
                .unwrap_or_else(|| cfg.selected_model_id.clone());
            let key = load_external_api_key(&self.data_dir, &st.base_url);
            return Some((st.base_url, model, context_size, key));
        }
        if let Some(ext_url) = cfg.external_base_url.filter(|u| !u.trim().is_empty()) {
            let model = cfg
                .external_model_name
                .unwrap_or_else(|| "default".to_string());
            let key = load_external_api_key(&self.data_dir, &ext_url);
            return Some((ext_url, model, context_size, key));
        }
        None
    }

    pub async fn start_thread_turn(
        self: &Arc<Self>,
        thread_id: &str,
        prompt: String,
        enable_thinking: bool,
    ) -> Result<(String, u64)> {
        self.start_thread_turn_with_request(thread_id, prompt, enable_thinking, None)
            .await
    }

    /// Accept a phone message immediately. The model is resolved and the
    /// agent turn runs in the background, so a cold model load never holds the
    /// HTTP request open (or makes the phone retry an already-accepted send).
    pub async fn start_thread_turn_with_request(
        self: &Arc<Self>,
        thread_id: &str,
        prompt: String,
        enable_thinking: bool,
        request_id: Option<String>,
    ) -> Result<(String, u64)> {
        self.start_turn(
            thread_id,
            prompt,
            enable_thinking,
            None,
            request_id,
            None,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_turn(
        self: &Arc<Self>,
        thread_id: &str,
        prompt: String,
        enable_thinking: bool,
        job: Option<JobRun>,
        request_id: Option<String>,
        started_by_phone: Option<String>,
        phone_may_run_commands: bool,
    ) -> Result<(String, u64)> {
        let (schedule_run_id, web_allowed_by_job, job_allows_commands, may_retry) = match job {
            Some(job) => (
                Some(job.run_id),
                job.allow_web,
                job.allow_commands,
                job.may_retry,
            ),
            None => (None, false, false, false),
        };
        let allow_commands = job_allows_commands || phone_may_run_commands;
        let clean_prompt = prompt.trim().to_string();
        if clean_prompt.is_empty() {
            bail!("Prompt must not be empty");
        }
        let request_id = request_id.filter(|id| !id.trim().is_empty());
        if let Some(rid) = request_id.as_deref() {
            let turns = self.lock_turns();
            if let Some(accepted) = turns.get(thread_id).and_then(|s| s.recall_request(rid)) {
                if accepted.prompt != clean_prompt {
                    bail!("This request id was already used for a different message");
                }
                return Ok((accepted.turn_id.clone(), accepted.after_seq));
            }
        }
        // Fail before writing the user message when there is no way to reach a
        // model at all. When `ensure_model` exists the turn is accepted now and
        // reports `starting_model` until the model is ready.
        let endpoint_ready =
            self.override_endpoint.is_some() || self.endpoint_from_runtime().await.is_some();
        if !endpoint_ready && self.ensure_model.is_none() {
            bail!(
                "No AI model is running on this computer yet. Start a model in Keel Desktop first."
            );
        }
        let starting_phase = (!endpoint_ready).then(|| "starting_model".to_string());
        let cfg = self.config.lock().await.clone();
        let turn_id = uuid::Uuid::new_v4().to_string();
        // Resolved before taking the turn lock (it may create ~/Keel), and only
        // for a Work/Code chat that has no folder yet.
        let default_folder = match load_session(&self.data_dir, thread_id) {
            Ok(s) if s.workspace_path.is_none() && thread_folder::needs_folder(s.app_preset) => {
                self.default_thread_folder().await
            }
            _ => None,
        };

        let (session, after_seq) = {
            let mut turns = self.lock_turns();
            if let Some(state) = turns.get(thread_id) {
                if let Some(rid) = request_id.as_deref() {
                    if let Some(accepted) = state.recall_request(rid) {
                        if accepted.prompt != clean_prompt {
                            bail!("This request id was already used for a different message");
                        }
                        return Ok((accepted.turn_id.clone(), accepted.after_seq));
                    }
                }
                if state.turn_id.is_some() {
                    bail!("This thread is already running a turn");
                }
                if state.held {
                    bail!("This chat is being used on the computer right now. Try again when that is done.");
                }
            }
            let mut session = load_session(&self.data_dir, thread_id)?;
            if started_by_phone.is_some() && !session.accounts.is_empty() {
                bail!("Chats that read an account can only be used at this computer.");
            }
            let state = turns
                .entry(thread_id.to_string())
                .or_insert_with(ThreadRunState::new);
            if session.workspace_path.is_none() && default_folder.is_some() {
                // Chats made before phone chats got a folder (or when ~/Keel
                // couldn't be created) pick one up on their next message.
                session.workspace_path = default_folder.clone();
            }
            if session.messages.is_empty()
                && (session.title == "New chat" || session.title.trim().is_empty())
            {
                let tidy = tidy_chat_title(&clean_prompt, 48);
                if !tidy.is_empty() {
                    session.title = tidy;
                }
            }
            // A job whose last try got no answer: its request is already there.
            let already_asked = schedule_run_id.is_some()
                && session
                    .messages
                    .iter()
                    .rfind(|m| m.status != "failed")
                    .is_some_and(|last| last.role == "user" && last.content == clean_prompt);
            if !already_asked {
                session.messages.push(UiMessage {
                    id: uuid::Uuid::new_v4().to_string(),
                    role: "user".to_string(),
                    content: clean_prompt.clone(),
                    thinking: None,
                    tool_calls: Vec::new(),
                    attachments: Vec::new(),
                    status: "complete".to_string(),
                });
            }
            session.updated_at = now_epoch();
            save_session(&self.data_dir, &session)?;
            // Only the current turn's timeline is replayable.
            state.events.clear();
            state.tool_started = None;
            state.turn_id = Some(turn_id.clone());
            state.status = "running".to_string();
            state.error = None;
            state.phase = starting_phase.clone();
            state.schedule_run_id.clone_from(&schedule_run_id);
            state.used_tool = false;
            state.reply = Default::default();
            state.unanswered = None;
            state.started_by_phone = started_by_phone;
            state.started_with_commands = allow_commands;
            let seq = state.emit(
                "status",
                json!({
                    "status": "running",
                    "turn_id": turn_id,
                    "phase": starting_phase,
                    "error": Value::Null
                }),
            );
            let after_seq = seq.saturating_sub(1);
            state.turn_start_seq = Some(after_seq);
            if let Some(rid) = request_id.clone() {
                state.remember_request(AcceptedPhoneTurn {
                    request_id: rid,
                    prompt: clean_prompt.clone(),
                    turn_id: turn_id.clone(),
                    after_seq,
                });
            }
            (session, after_seq)
        };

        let waiting_edits = session.staged_edits.clone();
        let messages = session
            .messages
            .iter()
            .filter(|m| m.role == "user" || m.role == "assistant");
        let mut history: Vec<ChatTurnMessage> = if schedule_run_id.is_some() {
            // Every run starts fresh. Earlier runs would fill the context after
            // a few weeks, and a small model repeats yesterday's answer.
            vec![ChatTurnMessage::text("user", &clean_prompt)]
        } else {
            messages.filter_map(crate::context::turn_message).collect()
        };
        crate::context::push_edit_note(&session, &mut history);

        let accounts = AccountAccess::new(&self.data_dir, &session.accounts);
        let workspace_root = session.active_workspace();
        let has_folder = workspace_root.is_some();
        let app_preset = session.app_preset;
        // A job that may browse on its own gets nothing private to give away.
        let custom_instructions = if web_allowed_by_job {
            String::new()
        } else {
            cfg.personal_context.clone()
        };
        let custom_instructions = if schedule_run_id.is_some() {
            let note = unattended_note(&chrono::Local::now());
            format!("{custom_instructions}\n\n{note}")
                .trim()
                .to_string()
        } else {
            custom_instructions
        };
        let auto_apply_edits = cfg.auto_apply_edits;
        let host = Arc::clone(self);
        let tid = thread_id.to_string();
        let active_turn = turn_id.clone();

        let handle = tokio::spawn(async move {
            let is_job = schedule_run_id.is_some();
            // A job runs with nobody there, so it gets no permissions that were
            // given in its chat.
            let mut allowed = if is_job {
                HashSet::new()
            } else {
                let guard = host.lock_turns();
                guard
                    .get(&tid)
                    .map(|s| s.always_allowed.clone())
                    .unwrap_or_default()
            };
            // Dropped when this task ends in any way, also when it is stopped.
            let awake = Arc::new(std::sync::Mutex::new(hold_awake(is_job)));
            if web_allowed_by_job {
                for tool in ["web_search", "read_url"] {
                    allowed.insert(tool.to_string());
                }
            }
            let resolved = host.resolve_endpoint().await;
            if resolved.is_ok() {
                let mut guard = host.lock_turns();
                if let Some(st) = guard
                    .get_mut(&tid)
                    .filter(|state| state.turn_id.as_ref() == Some(&active_turn))
                {
                    if st.phase.is_some() {
                        st.phase = None;
                        st.emit("phase", json!({ "phase": "running" }));
                    }
                }
            }
            let outcome = match resolved {
                Ok((base_url, model_name, context_size, api_key)) => {
                    let emit_host = Arc::clone(&host);
                    let emit_tid = tid.clone();
                    let emit_turn_id = active_turn.clone();
                    let approve_host = Arc::clone(&host);
                    let approve_tid = tid.clone();
                    let approve_turn_id = active_turn.clone();

                    run_agent_turn(
                        TurnParams {
                            base_url,
                            model_name,
                            context_size,
                            app_preset,
                            custom_instructions,
                            workspace_root,
                            auto_apply_edits,
                            enable_thinking,
                            history,
                            waiting_edits,
                            mcp_config: McpConfigFile::default(),
                            mcp_tools: Vec::new(),
                            max_steps: 16,
                            api_key,
                            accounts,
                            allow_commands,
                        },
                        &mut allowed,
                        move |ev| {
                            let mut guard = emit_host.lock_turns();
                            // Saved at once, also when the turn was stopped
                            // meanwhile: the file may already be changed.
                            if let AgentEvent::StagedEditAdded { edit } = &ev {
                                if let Err(error) =
                                    save_turn_edit(&emit_host.data_dir, &emit_tid, edit)
                                {
                                    eprintln!("Could not save a proposed change: {error}");
                                }
                            }
                            let Some(st) = guard
                                .get_mut(&emit_tid)
                                .filter(|state| state.turn_id.as_ref() == Some(&emit_turn_id))
                            else {
                                return;
                            };
                            st.reply.record(&ev);
                            match ev {
                                AgentEvent::ContentDelta { text } => {
                                    st.emit("text", json!({ "text": text }));
                                }
                                AgentEvent::ThinkingDelta { text } => {
                                    st.emit("thinking", json!({ "text": text }));
                                }
                                AgentEvent::ToolCallStart { name, arguments } => {
                                    st.tool_started = Some(Instant::now());
                                    st.used_tool = true;
                                    st.emit(
                                        "tool_start",
                                        json!({
                                            "name": name,
                                            "summary": tool_call_summary(&name, &arguments),
                                            "arguments_json": serde_json::to_string(&arguments)
                                                .unwrap_or_default()
                                        }),
                                    );
                                }
                                AgentEvent::ToolCallResult {
                                    name,
                                    result,
                                    is_error,
                                    ..
                                } => {
                                    let duration_ms = st
                                        .tool_started
                                        .take()
                                        .map(|started| started.elapsed().as_millis() as u64);
                                    st.emit(
                                        "tool_result",
                                        json!({
                                            "name": name,
                                            "result": result,
                                            "is_error": is_error,
                                            "duration_ms": duration_ms
                                        }),
                                    );
                                }
                                AgentEvent::StagedEditAdded { edit } => {
                                    if let Ok(v) = serde_json::to_value(&edit) {
                                        st.emit("staged_edit", v);
                                    }
                                }
                                AgentEvent::PlanUpdated { steps } => {
                                    st.plan = steps.clone();
                                    st.emit("plan", json!({ "steps": steps }));
                                }
                                AgentEvent::ApprovalRequired { .. }
                                | AgentEvent::Compacted { .. }
                                | AgentEvent::SubagentStart { .. }
                                | AgentEvent::SubagentEnd { .. }
                                | AgentEvent::TurnFinished { .. } => {}
                            }
                        },
                        move |aid, tool, summary, arguments| {
                            let h = Arc::clone(&approve_host);
                            let id = approve_tid.clone();
                            let turn_id = approve_turn_id.clone();
                            let awake = Arc::clone(&awake);
                            async move {
                                let (tx, mut rx) = oneshot::channel();
                                let args_json =
                                    serde_json::to_string_pretty(&arguments).unwrap_or_default();
                                let info = HostApprovalInfo {
                                    id: aid.clone(),
                                    tool: tool.clone(),
                                    summary: summary.clone(),
                                    arguments_json: args_json.clone(),
                                };
                                {
                                    let mut guard = h.lock_turns();
                                    if let Some(st) = guard
                                        .get_mut(&id)
                                        .filter(|state| state.turn_id.as_ref() == Some(&turn_id))
                                    {
                                        if st.unanswered.is_some() {
                                            // Nobody is there: do not wait again.
                                            return ApprovalDecision::Deny;
                                        }
                                        st.status = "waiting_approval".to_string();
                                        st.pending_approvals.insert(
                                            aid.clone(),
                                            PendingHostApproval {
                                                info,
                                                responder: tx,
                                            },
                                        );
                                        st.emit(
                                            "approval_request",
                                            json!({
                                                "id": aid,
                                                "tool": tool,
                                                "summary": summary,
                                                "arguments_json": args_json
                                            }),
                                        );
                                        st.emit(
                                    "status",
                                    json!({ "status": "waiting_approval", "error": Value::Null }),
                                );
                                        // One event a phone can badge on without polling
                                        // the thread list.
                                        st.emit(
                                            "needs_you",
                                            json!({ "kind": "approval", "id": aid, "tool": tool }),
                                        );
                                    }
                                }
                                // The computer may sleep while a question waits.
                                set_awake(&awake, false);
                                let answer = if is_job {
                                    h.answer_in_time(&mut rx).await
                                } else {
                                    Some(rx.await.unwrap_or(ApprovalDecision::Deny))
                                };
                                set_awake(&awake, is_job);
                                // No answer never means yes. The run goes on, so
                                // that what it has done so far is not lost.
                                let decision = answer.unwrap_or(ApprovalDecision::Deny);
                                {
                                    let mut guard = h.lock_turns();
                                    if let Some(st) = guard
                                        .get_mut(&id)
                                        .filter(|state| state.turn_id.as_ref() == Some(&turn_id))
                                    {
                                        st.pending_approvals.remove(&aid);
                                        if answer.is_none() {
                                            st.unanswered = Some(summary);
                                        }
                                        if !is_job && decision == ApprovalDecision::AllowAlways {
                                            st.always_allowed.insert(tool.clone());
                                        }
                                        st.status = "running".to_string();
                                        st.emit(
                                            "approval_resolved",
                                            json!({ "id": aid, "decision": decision }),
                                        );
                                        st.emit(
                                            "status",
                                            json!({ "status": "running", "error": Value::Null }),
                                        );
                                    }
                                }
                                decision
                            }
                        },
                    )
                    .await
                }
                Err(error) => Err(error),
            };

            let end = {
                let mut guard = host.lock_turns();
                let Some(st) = guard
                    .get_mut(&tid)
                    .filter(|state| state.turn_id.as_ref() == Some(&active_turn))
                else {
                    return;
                };
                let reply = std::mem::take(&mut st.reply);
                let mut unfinished = None;
                let (result, stats, summary) = match outcome {
                    Ok(out) => {
                        let summary = run_summary(&out.content);
                        unfinished = out.unfinished.or_else(|| {
                            // The model may still write a cheerful answer about it.
                            (is_job && !has_folder)
                                .then(|| nothing_worked(&out.tool_logs))
                                .flatten()
                        });
                        let stats = json!({
                            "prompt_tokens": out.prompt_tokens,
                            "completion_tokens": out.completion_tokens,
                            "tokens_per_sec": out.tokens_per_sec,
                        });
                        let saved = load_session(&host.data_dir, &tid).and_then(|mut fresh| {
                            fresh.messages.push(UiMessage {
                                id: uuid::Uuid::new_v4().to_string(),
                                role: "assistant".to_string(),
                                content: out.content,
                                thinking: out.thinking,
                                tool_calls: out.tool_logs,
                                attachments: Vec::new(),
                                status: "complete".to_string(),
                            });
                            // Saved already, and perhaps reviewed since.
                            for edit in out.staged_edits {
                                if !fresh.staged_edits.iter().any(|saved| saved.id == edit.id) {
                                    fresh.staged_edits.push(edit);
                                }
                            }
                            fresh.updated_at = now_epoch();
                            save_session(&host.data_dir, &fresh)
                        });
                        (saved, Some(stats), summary)
                    }
                    Err(error) => {
                        if let Err(problem) = save_partial_reply(
                            &host.data_dir,
                            &tid,
                            reply,
                            "failed",
                            &error.to_string(),
                        ) {
                            eprintln!("Could not save an unfinished reply: {problem}");
                        }
                        (Err(error), None, None)
                    }
                };
                let (status, error) = match result {
                    Ok(()) => (ScheduleRunStatus::Done, None),
                    Err(error) => (ScheduleRunStatus::Error, Some(error.to_string())),
                };
                // What a job was allowed ends with the run.
                if !is_job {
                    st.always_allowed = allowed;
                }
                st.abort = None;
                st.schedule_run_id = None;
                st.status = status.label().to_string();
                st.error.clone_from(&error);
                st.phase = None;
                st.tool_started = None;
                if let Some(stats) = stats.filter(|_| error.is_none()) {
                    st.emit("done", stats);
                }
                st.emit(
                    "status",
                    json!({ "status": status.label(), "error": error }),
                );
                // Keep the turn id through the terminal frames (they carry it),
                // then clear the active turn.
                st.turn_id = None;
                st.turn_start_seq = None;
                st.started_by_phone = None;
                st.started_with_commands = false;
                let retry_helps = unfinished.as_ref().is_none_or(|end| end.retry_helps);
                // The chat got its answer, but the job did not do its work.
                let (status, error) = match unfinished {
                    Some(end) if status == ScheduleRunStatus::Done => {
                        (ScheduleRunStatus::Error, Some(end.reason))
                    }
                    _ => (status, error),
                };
                RunEnd {
                    status,
                    error,
                    summary,
                    used_tool: st.used_tool,
                    unanswered: st.unanswered.take(),
                    // Without a folder a job only reads, so it can start over.
                    may_retry: may_retry && retry_helps && !(has_folder && st.used_tool),
                }
            };
            if let Some(run_id) = schedule_run_id {
                if let Err(error) = host.finish_schedule_run(&run_id, end).await {
                    eprintln!("Could not save schedule run outcome: {error}");
                }
            }
        });

        {
            let mut guard = self.lock_turns();
            if let Some(st) = guard.get_mut(thread_id) {
                if st.turn_id.as_ref() == Some(&turn_id) {
                    st.abort = Some(handle.abort_handle());
                }
            }
        }

        Ok((turn_id, after_seq))
    }

    /// The user's answer, or `None` when it took too long. Goes by the clock on
    /// the wall, because a sleeping computer stops the other one.
    async fn answer_in_time(
        &self,
        answer: &mut oneshot::Receiver<ApprovalDecision>,
    ) -> Option<ApprovalDecision> {
        let wait = self
            .answer_wait_secs
            .load(std::sync::atomic::Ordering::Relaxed);
        let until = now_epoch().saturating_add(wait);
        loop {
            let left = until.saturating_sub(now_epoch());
            if left == 0 {
                return None;
            }
            tokio::select! {
                decision = &mut *answer => return Some(decision.unwrap_or(ApprovalDecision::Deny)),
                () = tokio::time::sleep(Duration::from_secs(left.min(30))) => {}
            }
        }
    }

    /// Takes a chat for a change by the app, unless a job or a phone uses it.
    pub fn hold_chat(self: &Arc<Self>, thread_id: &str) -> Result<ChatHold> {
        let mut turns = self.lock_turns();
        let state = turns
            .entry(thread_id.to_string())
            .or_insert_with(ThreadRunState::new);
        if state.turn_id.is_some() {
            bail!("Keelbot or your phone is working in this chat. Wait until it is done, or stop it first.");
        }
        if state.held {
            bail!("Something else is still changing this chat. Try again in a moment.");
        }
        state.held = true;
        Ok(ChatHold {
            host: Arc::clone(self),
            thread_id: thread_id.to_string(),
        })
    }

    /// Clears in-memory per-thread "allow for this chat" permissions (called
    /// when the user forgets chat allowances from Desktop).
    pub fn clear_thread_allowances(&self, thread_id: &str) {
        if let Some(state) = self.lock_turns().get_mut(thread_id) {
            state.always_allowed.clear();
        }
    }

    pub async fn cancel_thread(&self, thread_id: &str) -> bool {
        let schedule_run_id = {
            let mut guard = self.lock_turns();
            let Some(st) = guard.get_mut(thread_id) else {
                return false;
            };
            let Some(abort) = st.abort.take() else {
                return false;
            };
            abort.abort();
            let active_turn = st.turn_id.take();
            let reply = std::mem::take(&mut st.reply);
            if let Err(error) = save_partial_reply(
                &self.data_dir,
                thread_id,
                reply,
                "stopped",
                crate::context::REPLY_STOPPED,
            ) {
                eprintln!("Could not save a stopped reply: {error}");
            }
            st.pending_approvals.clear();
            st.status = "idle".to_string();
            st.phase = None;
            st.tool_started = None;
            st.turn_start_seq = None;
            st.started_by_phone = None;
            st.started_with_commands = false;
            st.emit(
                "status",
                json!({ "status": "idle", "turn_id": active_turn, "error": "Stopped." }),
            );
            st.schedule_run_id.take()
        };
        if let Some(run_id) = schedule_run_id {
            if let Err(error) = self
                .finish_schedule_run(&run_id, RunEnd::new(ScheduleRunStatus::Stopped))
                .await
            {
                eprintln!("Could not save stopped schedule run: {error}");
            }
        }
        true
    }

    /// An answer sent by a phone. A yes to a command counts only from a phone
    /// that may run commands, also when a job or another phone asked.
    async fn resolve_phone_approval(
        &self,
        phone_id: &str,
        thread_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<()> {
        let is_command = self
            .lock_turns()
            .get(thread_id)
            .and_then(|state| state.pending_approvals.get(approval_id))
            .is_some_and(|pending| pending.info.tool == "run_shell");
        if is_command && decision != ApprovalDecision::Deny && !self.may_run_commands(phone_id) {
            bail!(
                "This phone may not run commands. Turn that on in Keel Desktop: Settings, Phone & Xbox."
            );
        }
        self.resolve_approval(thread_id, approval_id, decision)
            .await
    }

    pub async fn resolve_approval(
        &self,
        thread_id: &str,
        approval_id: &str,
        decision: ApprovalDecision,
    ) -> Result<()> {
        let mut guard = self.lock_turns();
        let st = guard
            .get_mut(thread_id)
            .context("No active run for this thread")?;
        let pending = st
            .pending_approvals
            .remove(approval_id)
            .context("Approval request not found or already resolved")?;
        // Every command needs its own yes.
        let decision = match decision {
            ApprovalDecision::AllowAlways if pending.info.tool == "run_shell" => {
                ApprovalDecision::AllowOnce
            }
            other => other,
        };
        let _ = pending.responder.send(decision);
        Ok(())
    }

    /// Changes can be resolved only between turns: a running turn saves its
    /// changes in the same file.
    fn ensure_edits_are_free(
        turns: &HashMap<String, ThreadRunState>,
        thread_id: &str,
    ) -> Result<()> {
        if let Some(state) = turns.get(thread_id) {
            if state.held {
                bail!(
                    "This chat is being used on the computer right now. Try again when that is done."
                );
            }
            if state.turn_id.is_some() {
                bail!("This chat is still working; wait until it finishes before changing edits");
            }
        }
        Ok(())
    }

    pub async fn resolve_staged_edit(
        &self,
        thread_id: &str,
        edit_id: &str,
        action: &str,
    ) -> Result<StagedEditStatus> {
        let turns = self.lock_turns();
        Self::ensure_edits_are_free(&turns, thread_id)?;
        let mut session = load_session(&self.data_dir, thread_id)?;
        let ws = session.active_workspace();
        let edit = session
            .staged_edits
            .iter_mut()
            .find(|e| e.id == edit_id)
            .context("Staged edit not found")?;
        if action != "undo" && edit.status != StagedEditStatus::Pending {
            bail!("This edit was already resolved");
        }
        match action {
            "apply" => {
                let root = ws.context("This thread has no workspace folder")?;
                apply_staged_edit(&root, edit)?;
            }
            "discard" => {
                edit.status = StagedEditStatus::Discarded;
            }
            "undo" => {
                let root = ws.context("This thread has no workspace folder")?;
                undo_applied_edit(&root, edit)?;
            }
            _ => bail!("Action must be `apply`, `discard` or `undo`"),
        }
        let status = edit.status;
        if action != "discard" {
            // The files changed, so the last test says nothing about them.
            session.last_code_test = None;
        }
        session.updated_at = now_epoch();
        save_session(&self.data_dir, &session)?;
        Ok(status)
    }

    /// Apply the waiting changes that the phone names. A change that it hasn't
    /// seen is never applied, so nothing happens unless every id still waits.
    pub async fn apply_reviewed_edits(
        &self,
        thread_id: &str,
        ids: &[String],
    ) -> Result<AppliedEdits> {
        if ids.is_empty() {
            bail!("Name the edits to apply");
        }
        let turns = self.lock_turns();
        Self::ensure_edits_are_free(&turns, thread_id)?;
        let mut session = load_session(&self.data_dir, thread_id)?;
        let waits = |id: &String| {
            session
                .staged_edits
                .iter()
                .any(|e| e.id == *id && e.status == StagedEditStatus::Pending)
        };
        if !ids.iter().all(waits) {
            bail!("Some of these edits are no longer waiting, so none were applied");
        }
        let root = session
            .active_workspace()
            .context("This thread has no workspace folder")?;
        let done = apply_waiting_edits(&root, &mut session.staged_edits, Some(ids));
        if !done.applied.is_empty() {
            session.last_code_test = None;
            session.updated_at = now_epoch();
            save_session(&self.data_dir, &session)?;
        }
        Ok(done)
    }

    pub async fn subscribe_events(
        &self,
        thread_id: &str,
        after_seq: u64,
    ) -> (Vec<HostSseEvent>, broadcast::Receiver<HostSseEvent>, String) {
        let mut guard = self.lock_turns();
        let st = guard
            .entry(thread_id.to_string())
            .or_insert_with(ThreadRunState::new);
        let replay: Vec<HostSseEvent> = st
            .events
            .iter()
            .filter(|e| e.seq > after_seq)
            .cloned()
            .collect();
        let rx = st.tx.subscribe();
        (replay, rx, st.status.clone())
    }

    async fn replay_after(
        &self,
        thread_id: &str,
        after_seq: u64,
    ) -> (Vec<HostSseEvent>, String, Option<String>) {
        let guard = self.lock_turns();
        let Some(st) = guard.get(thread_id) else {
            return (Vec::new(), "idle".to_string(), None);
        };
        let replay: Vec<HostSseEvent> = st
            .events
            .iter()
            .filter(|e| e.seq > after_seq)
            .cloned()
            .collect();
        (replay, st.status.clone(), st.error.clone())
    }

    pub async fn list_schedules(&self) -> Vec<HostSchedule> {
        self.schedules.lock().await.clone()
    }

    /// Names of the jobs and phone chats that use the model now.
    pub async fn running_work(&self) -> Vec<String> {
        let busy: Vec<String> = self
            .lock_turns()
            .iter()
            .filter(|(_, turn)| matches!(turn.status.as_str(), "running" | "waiting_approval"))
            .map(|(id, _)| id.clone())
            .collect();
        let jobs = self.list_schedules().await;
        busy.into_iter()
            .map(|id| {
                let job = jobs
                    .iter()
                    .find(|job| job.last_thread_id.as_ref() == Some(&id));
                job.map(|job| job.name.clone())
                    .or_else(|| Some(load_session(&self.data_dir, &id).ok()?.title))
                    .unwrap_or_else(|| "a chat".to_string())
            })
            .collect()
    }

    /// Every job with what it is waiting for, for the Keelbot page.
    pub async fn schedule_overview(&self) -> Vec<ScheduleOverview> {
        self.list_schedules()
            .await
            .into_iter()
            .map(|schedule| {
                let thread_id = schedule.last_thread_id.as_deref();
                let mut pending_approvals: Vec<HostApprovalInfo> = {
                    let turns = self.lock_turns();
                    thread_id
                        .and_then(|id| turns.get(id))
                        .map(|t| t.pending_approvals.values().map(|p| p.info.clone()))
                        .into_iter()
                        .flatten()
                        .collect()
                };
                pending_approvals.sort_by(|a, b| a.id.cmp(&b.id));
                let pending_edits = thread_id
                    .and_then(|id| load_session(&self.data_dir, id).ok())
                    .map_or(0, |session| {
                        session
                            .staged_edits
                            .iter()
                            .filter(|edit| edit.status == StagedEditStatus::Pending)
                            .count()
                    });
                ScheduleOverview {
                    schedule,
                    pending_approvals,
                    pending_edits,
                }
            })
            .collect()
    }

    pub async fn create_schedule(&self, input: ScheduleInput) -> Result<HostSchedule> {
        let input = input.checked()?;
        let last_watch_hash = input.watch_baseline()?;
        let mut sched = HostSchedule {
            id: uuid::Uuid::new_v4().to_string(),
            name: input.name,
            prompt: input.prompt,
            app_preset: input.app_preset,
            workspace_path: input.workspace_path,
            interval_minutes: input.interval_minutes,
            daily_at: input.daily_at,
            weekdays_only: input.weekdays_only,
            days: input.days,
            allow_web: input.allow_web,
            accounts: input.accounts,
            allow_commands: input.allow_commands.unwrap_or(true),
            repeat: input.repeat,
            enabled: true,
            watch_path: input.watch_path,
            last_watch_hash,
            last_run_at: None,
            next_run_at: 0,
            retry_at: None,
            last_thread_id: None,
            last_status: default_idle(),
            runs: Vec::new(),
        };
        sched.next_run_at = match input.next_run_at {
            Some(at) => at,
            None => sched.next_run_after(now_epoch())?,
        };
        let mut guard = self.schedules.lock().await;
        let mut updated = guard.clone();
        updated.push(sched.clone());
        save_schedules_to_disk(&self.data_dir, &updated)?;
        *guard = updated;
        Ok(sched)
    }

    /// Changes one job and saves, or leaves everything as it was.
    async fn edit_schedule(
        &self,
        id: &str,
        change: impl FnOnce(&mut HostSchedule) -> Result<()>,
    ) -> Result<HostSchedule> {
        let mut guard = self.schedules.lock().await;
        let mut updated = guard.clone();
        let schedule = updated
            .iter_mut()
            .find(|schedule| schedule.id == id)
            .context("Schedule not found")?;
        change(schedule)?;
        let changed = schedule.clone();
        save_schedules_to_disk(&self.data_dir, &updated)?;
        *guard = updated;
        Ok(changed)
    }

    pub async fn update_schedule(&self, id: &str, input: ScheduleInput) -> Result<HostSchedule> {
        let input = input.checked()?;
        let baseline = input.watch_baseline()?;
        let active_turns: HashSet<String> = self
            .lock_turns()
            .iter()
            .filter(|(_, turn)| turn.turn_id.is_some())
            .map(|(thread_id, _)| thread_id.clone())
            .collect();
        self.edit_schedule(id, |schedule| {
            // A chat belongs to one folder or set of accounts, so a job that
            // changes them starts a new one — refuse while a run is active.
            let scope_changed = schedule.app_preset != input.app_preset
                || schedule.workspace_path != input.workspace_path
                || schedule.accounts != input.accounts;
            if scope_changed {
                let has_active_run = schedule
                    .runs
                    .first()
                    .is_some_and(|run| run.status == ScheduleRunStatus::Running)
                    || schedule
                        .last_thread_id
                        .as_deref()
                        .is_some_and(|tid| active_turns.contains(tid));
                if has_active_run {
                    bail!("Wait for or stop this job's active run before changing its mode, folder, or accounts.");
                }
                schedule.last_thread_id = None;
            }
            if schedule.watch_path != input.watch_path {
                schedule.last_watch_hash = baseline;
            }
            // A job that ran its one time gets a new one.
            if !schedule.repeat && schedule.last_run_at.is_some() {
                schedule.enabled = true;
            }
            schedule.retry_at = None;
            schedule.name = input.name;
            schedule.prompt = input.prompt;
            schedule.app_preset = input.app_preset;
            schedule.workspace_path = input.workspace_path;
            schedule.interval_minutes = input.interval_minutes;
            schedule.daily_at = input.daily_at;
            schedule.weekdays_only = input.weekdays_only;
            schedule.days = input.days;
            schedule.allow_web = input.allow_web;
            schedule.accounts = input.accounts;
            if let Some(allowed) = input.allow_commands {
                schedule.allow_commands = allowed;
            }
            schedule.repeat = input.repeat;
            schedule.watch_path = input.watch_path;
            schedule.next_run_at = match input.next_run_at {
                Some(at) => at,
                None => schedule.next_run_after(now_epoch())?,
            };
            Ok(())
        })
        .await
    }

    /// Pause or resume. A resumed job waits for its next time instead of
    /// catching up on what it missed while paused.
    pub async fn set_schedule_enabled(&self, id: &str, enabled: bool) -> Result<HostSchedule> {
        self.edit_schedule(id, |schedule| {
            schedule.enabled = enabled;
            if !enabled {
                schedule.retry_at = None;
            }
            let now = now_epoch();
            if enabled && schedule.next_run_at <= now {
                schedule.next_run_at = schedule.next_run_after(now)?;
            }
            Ok(())
        })
        .await
    }

    /// Stops the run that is going on now, if there is one.
    pub async fn stop_schedule_run(&self, id: &str) -> bool {
        let running = self
            .schedules
            .lock()
            .await
            .iter()
            .find(|schedule| schedule.id == id)
            .and_then(|schedule| schedule.runs.first())
            .filter(|run| run.status == ScheduleRunStatus::Running)
            .and_then(|run| run.thread_id.clone());
        match running {
            Some(thread_id) => self.cancel_thread(&thread_id).await,
            None => false,
        }
    }

    pub async fn delete_schedule(&self, id: &str) -> Result<bool> {
        self.stop_schedule_run(id).await;
        let mut guard = self.schedules.lock().await;
        let mut updated = guard.clone();
        updated.retain(|s| s.id != id);
        let removed = updated.len() != guard.len();
        if removed {
            save_schedules_to_disk(&self.data_dir, &updated)?;
            WatchedState::remove(&self.data_dir, id);
            *guard = updated;
        }
        Ok(removed)
    }

    async fn finish_schedule_run(&self, id: &str, end: RunEnd) -> Result<()> {
        let watched = self.lock_watched().remove(id);
        let mut guard = self.schedules.lock().await;
        let mut updated = guard.clone();
        let Some((schedule, index)) = updated.iter_mut().find_map(|schedule| {
            let index = schedule.runs.iter().position(|run| run.id == id)?;
            Some((schedule, index))
        }) else {
            return Ok(());
        };
        let now = now_epoch();
        let run = &mut schedule.runs[index];
        if run.status != ScheduleRunStatus::Running {
            return Ok(());
        }
        run.status = end.status;
        run.error = end.error;
        run.summary = end.summary;
        run.unanswered = end.unanswered;
        run.finished_at = Some(now);
        let attempts = run.attempts;
        if index == 0 {
            schedule.last_status = end.status.label().to_string();
            // Starting over for the same files could do something twice, and a
            // stopped job must not come back by itself. A job that never got
            // going has not dealt with the files yet.
            let dealt_with = end.used_tool
                || matches!(
                    end.status,
                    ScheduleRunStatus::Done | ScheduleRunStatus::Stopped
                );
            if let Some(files) = watched.filter(|_| dealt_with) {
                let state = WatchedState::new(files);
                if let Err(error) = state.save(&self.data_dir, &schedule.id) {
                    eprintln!("Could not save the state of a watched folder: {error}");
                }
                schedule.last_watch_hash = Some(state.hash);
            }
            // Paused while it ran: leave it. A job that runs once is always
            // switched off by now.
            let paused = schedule.repeat && !schedule.enabled;
            if end.status == ScheduleRunStatus::Error && end.may_retry && !paused {
                let watches = schedule.watch_path.is_some();
                let next = (schedule.repeat && !watches).then_some(schedule.next_run_at);
                schedule.retry_at = retry_time(attempts, now, next);
                if let Some(at) = schedule.retry_at.filter(|_| schedule.repeat && watches) {
                    // The next look at the folder would start the same run.
                    schedule.next_run_at = schedule.next_run_at.max(schedule.next_run_after(at)?);
                }
            }
        }
        save_schedules_to_disk(&self.data_dir, &updated)?;
        *guard = updated;
        Ok(())
    }

    /// Whether someone other than the job changed its folder since it last
    /// dealt with it.
    fn folder_changed(&self, schedule: &HostSchedule, root: &Path, now: &WatchedFiles) -> bool {
        let Some(last) = schedule.last_watch_hash.as_ref() else {
            return true;
        };
        let own = schedule
            .last_thread_id
            .as_deref()
            .and_then(|id| load_session(&self.data_dir, id).ok())
            .map(|session| OwnWork::from_edits(session.staged_edits))
            .unwrap_or_default();
        match WatchedState::load(&self.data_dir, &schedule.id).filter(|state| state.hash == *last) {
            Some(state) => own.others_changed(root, &state.files, now),
            // Saved by an older version, or nothing has run yet.
            None => own.others_changed_since_hash(root, last, now),
        }
    }

    fn lock_watched(&self) -> std::sync::MutexGuard<'_, HashMap<String, WatchedFiles>> {
        self.watched.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts a job. `on_schedule` starts it only when it is due, and not when
    /// the folder it watches has not changed.
    pub async fn trigger_schedule(self: &Arc<Self>, id: &str, on_schedule: bool) -> Result<String> {
        let _dispatch = self.schedule_dispatch.lock().await;
        let sched = {
            let guard = self.schedules.lock().await;
            guard
                .iter()
                .find(|schedule| schedule.id == id)
                .cloned()
                .context("Schedule not found")?
        };
        let now = now_epoch();
        if on_schedule && sched.due_since(now).is_none() {
            bail!("Schedule is not due");
        }
        if sched
            .runs
            .first()
            .is_some_and(|run| run.status == ScheduleRunStatus::Running)
        {
            bail!("This schedule is already running");
        }
        let planned = sched.enabled && sched.next_run_at <= now;
        let retry = on_schedule && !planned;
        let watch_path = sched.watch_path.as_deref().map(Path::new);
        let watched = watch_path.map(|path| (path, crate::watched_folder::look(path)));
        let (status, files, problem) = match watched {
            // "Run now" does not depend on a change, but it counts as dealing
            // with what is there.
            Some((_, files)) if !on_schedule => (ScheduleRunStatus::Running, files.ok(), None),
            Some((_, Err(error))) => {
                let problem = format!("Keelbot could not look in the folder it watches: {error}.");
                (ScheduleRunStatus::Error, None, Some(problem))
            }
            Some((path, Ok(files))) if !self.folder_changed(&sched, path, &files) => {
                (ScheduleRunStatus::SkippedUnchanged, None, None)
            }
            Some((_, Ok(files))) => (ScheduleRunStatus::Running, Some(files), None),
            None => (ScheduleRunStatus::Running, None, None),
        };
        let starts = status == ScheduleRunStatus::Running;
        // Hourly jobs come round soon enough; only a clock time was promised.
        let late = (planned && sched.daily_at.is_some())
            .then(|| self.lock_late_clock().reason(sched.next_run_at, now))
            .flatten();
        let run_id = {
            let mut guard = self.schedules.lock().await;
            let mut updated = guard.clone();
            let item = updated
                .iter_mut()
                .find(|schedule| schedule.id == id)
                .context("Schedule not found")?;
            item.last_run_at = Some(now);
            item.last_status = status.label().to_string();
            item.retry_at = None;
            if !retry && item.repeat {
                item.next_run_at = item.next_run_after(now)?;
            } else if planned {
                item.enabled = false;
            }
            // A retry goes on with the same run. So does looking at a folder
            // and finding the same as last time, or real results would soon be
            // pushed out of the list.
            let same_run = item.runs.first_mut().filter(|run| {
                (retry && starts) || (!starts && run.status == status && run.error == problem)
            });
            let run_id = match same_run {
                Some(run) if starts => {
                    run.status = status;
                    run.error = None;
                    run.finished_at = None;
                    run.attempts += 1;
                    run.id.clone()
                }
                Some(run) => run.id.clone(),
                None => {
                    let run_id = uuid::Uuid::new_v4().to_string();
                    item.runs.insert(
                        0,
                        ScheduleRun {
                            id: run_id.clone(),
                            started_at: now,
                            finished_at: (!starts).then_some(now),
                            thread_id: None,
                            status,
                            error: problem.clone(),
                            summary: None,
                            attempts: 1,
                            due_at: late.map(|_| sched.next_run_at),
                            late,
                            unanswered: None,
                        },
                    );
                    run_id
                }
            };
            item.runs.truncate(MAX_SCHEDULE_RUNS);
            save_schedules_to_disk(&self.data_dir, &updated)?;
            *guard = updated;
            run_id
        };
        if let Some(problem) = problem {
            bail!(problem);
        }
        if !starts {
            return Ok(status.label().to_string());
        }
        if let Some(files) = files {
            self.lock_watched().insert(run_id.clone(), files);
        }
        let run = JobRun {
            run_id: run_id.clone(),
            allow_web: sched.allow_web,
            allow_commands: sched.allow_commands,
            may_retry: on_schedule,
        };
        let result = self.launch_schedule_run(&sched, run).await;
        if let Err(error) = &result {
            let end = RunEnd {
                error: Some(error.to_string()),
                may_retry: on_schedule,
                ..RunEnd::new(ScheduleRunStatus::Error)
            };
            self.finish_schedule_run(&run_id, end).await?;
        }
        result
    }

    async fn launch_schedule_run(
        self: &Arc<Self>,
        sched: &HostSchedule,
        job: JobRun,
    ) -> Result<String> {
        let thread_id = match sched.last_thread_id {
            Some(ref existing) if load_session(&self.data_dir, existing).is_ok() => {
                existing.clone()
            }
            _ => {
                self.create_thread_for(
                    Some(format!("Scheduled: {}", sched.name)),
                    sched.app_preset,
                    sched.workspace_path.clone(),
                    sched.accounts.clone(),
                    true,
                )
                .await?
                .id
            }
        };
        {
            let mut guard = self.schedules.lock().await;
            let mut updated = guard.clone();
            let item = updated
                .iter_mut()
                .find(|schedule| schedule.id == sched.id)
                .context("Schedule not found")?;
            let run = item
                .runs
                .iter_mut()
                .find(|run| run.id == job.run_id)
                .context("Schedule run not found")?;
            run.thread_id = Some(thread_id.clone());
            item.last_thread_id = Some(thread_id.clone());
            save_schedules_to_disk(&self.data_dir, &updated)?;
            *guard = updated;
        }
        self.start_turn(
            &thread_id,
            sched.prompt.clone(),
            false,
            Some(job),
            None,
            None,
            false,
        )
        .await?;
        Ok(thread_id)
    }

    fn lock_late_clock(&self) -> std::sync::MutexGuard<'_, LateClock> {
        self.late_clock.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Starts the next due job. One at a time: there is one model, and two jobs
    /// would only make each other slow. A job that waits for an answer does not
    /// use the model, so it does not hold up the others.
    pub async fn run_due_schedules_once(self: &Arc<Self>) {
        let now = now_epoch();
        self.lock_late_clock().look(now);
        let mut due: Vec<(u64, HostSchedule)> = self
            .list_schedules()
            .await
            .into_iter()
            .filter_map(|schedule| Some((schedule.due_since(now)?, schedule)))
            .collect();
        due.sort_by_key(|(since, _)| *since);
        for (_, schedule) in due {
            {
                let turns = self.lock_turns();
                if turns
                    .values()
                    .any(|turn| turn.schedule_run_id.is_some() && turn.status == "running")
                {
                    return;
                }
                // Someone is writing in the job's chat, or it still waits for
                // an answer: look again soon.
                let chat = schedule.last_thread_id.as_ref();
                if chat.is_some_and(|id| turns.get(id).is_some_and(|turn| turn.turn_id.is_some())) {
                    continue;
                }
            }
            let _ = self.trigger_schedule(&schedule.id, true).await;
        }
    }
}

/// Tests must not touch the computer they run on.
fn hold_awake(wanted: bool) -> Option<KeepAwake> {
    (wanted && !cfg!(test)).then(KeepAwake::start).flatten()
}

fn set_awake(held: &std::sync::Mutex<Option<KeepAwake>>, wanted: bool) {
    *held.lock().unwrap_or_else(|e| e.into_inner()) = hold_awake(wanted);
}

/// Phone access and jobs in one, for a computer without the Desktop window.
pub async fn start_mobile_host(
    bind_addr: SocketAddr,
    data_dir: PathBuf,
    config: Arc<Mutex<DesktopConfig>>,
    runtime: Arc<Mutex<RuntimeManager>>,
    override_endpoint: Option<EndpointOverride>,
    advertised_urls: Option<Vec<String>>,
    ensure_model: Option<EnsureModel>,
) -> Result<MobileHostHandle> {
    let host_runtime = MobileHostRuntime::new(
        data_dir,
        config,
        runtime,
        detect_host_name(),
        override_endpoint,
        ensure_model,
    );
    let mut handle =
        serve_mobile_host(bind_addr, Arc::clone(&host_runtime), advertised_urls).await?;
    handle._scheduler = Some(start_scheduler(host_runtime));
    Ok(handle)
}

/// Lets paired phones reach `host_runtime`. Its jobs are run by whoever owns it.
pub async fn serve_mobile_host(
    bind_addr: SocketAddr,
    host_runtime: Arc<MobileHostRuntime>,
    advertised_urls: Option<Vec<String>>,
) -> Result<MobileHostHandle> {
    let listener = TcpListener::bind(bind_addr)
        .await
        .with_context(|| format!("Could not bind Keel Mobile host on {bind_addr}"))?;
    let actual_port = listener.local_addr()?.port();
    let urls = advertised_urls.unwrap_or_else(|| detect_reachable_urls(actual_port));

    let mut sans = Vec::new();
    for u in &urls {
        if let Ok(parsed) = reqwest::Url::parse(u) {
            if let Some(host) = parsed.host_str() {
                sans.push(host.to_string());
            }
        }
    }

    let identity = load_or_create_identity(&host_runtime.data_dir, &sans)?;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let certs = vec![CertificateDer::from(identity.cert_der.clone())];
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.key_der.clone()));
    let tls_cfg = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .context("build TLS server configuration")?;
    let acceptor = TlsAcceptor::from(Arc::new(tls_cfg));

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

    // TLS accept loop
    let server_runtime = Arc::clone(&host_runtime);
    let open_connections = Arc::new(tokio::sync::Semaphore::new(MAX_OPEN_CONNECTIONS));
    tokio::spawn(async move {
        loop {
            tokio::select! {
                accepted = listener.accept() => {
                    let Ok((stream, peer)) = accepted else { continue };
                    // Full: close this one now rather than queue it.
                    let Ok(slot) = Arc::clone(&open_connections).try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let acceptor = acceptor.clone();
                    let rt = Arc::clone(&server_runtime);
                    tokio::spawn(async move {
                        let _slot = slot;
                        let handshake =
                            tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await;
                        if let Ok(Ok(tls)) = handshake {
                            // A completed TLS handshake from another machine proves the
                            // firewall lets phones in on this port.
                            if !peer.ip().is_loopback() {
                                crate::firewall::remember_port_reachable(&rt.data_dir, actual_port);
                            }
                            let _ = handle_http_connection(tls, rt).await;
                        }
                    });
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
            }
        }
    });

    Ok(MobileHostHandle {
        runtime: host_runtime,
        port: actual_port,
        urls,
        fingerprint: identity.fingerprint,
        shutdown_tx,
        _scheduler: None,
    })
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    query: String,
    headers: HashMap<String, String>,
    content_len: usize,
    body: Vec<u8>,
}

/// Reads one line, but never more than `budget` bytes: a line with no newline
/// must not grow in memory until the client stops sending.
async fn read_line_bounded<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    line: &mut String,
    budget: usize,
) -> Result<usize> {
    let read = (&mut *reader)
        .take(budget as u64 + 1)
        .read_line(line)
        .await?;
    if read > budget {
        bail!("HTTP headers too large");
    }
    Ok(read)
}

/// Request line and headers, within [`MAX_HTTP_HEADER_BYTES`] and `timeout`.
/// The body is read separately, only after the token has been checked.
async fn read_request_head<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
    timeout: Duration,
) -> Result<Option<ParsedHttpRequest>> {
    tokio::time::timeout(timeout, read_request_head_inner(reader))
        .await
        .context("Timed out reading the request")?
}

async fn read_request_head_inner<R: AsyncBufReadExt + AsyncReadExt + Unpin>(
    reader: &mut R,
) -> Result<Option<ParsedHttpRequest>> {
    let mut req_line = String::new();
    let n = read_line_bounded(reader, &mut req_line, MAX_HTTP_HEADER_BYTES).await?;
    if n == 0 {
        return Ok(None);
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        bail!("Malformed HTTP request line");
    }
    let method = parts[0].to_string();
    let target = parts[1];
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (target.to_string(), String::new()),
    };

    let mut headers = HashMap::new();
    let mut total_hdr = req_line.len();
    loop {
        let mut line = String::new();
        let budget = MAX_HTTP_HEADER_BYTES.saturating_sub(total_hdr);
        let read = read_line_bounded(reader, &mut line, budget).await?;
        if read == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        total_hdr += read;
        if total_hdr > MAX_HTTP_HEADER_BYTES {
            bail!("HTTP headers too large");
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_len > MAX_HTTP_BODY_BYTES {
        bail!("HTTP body exceeds 4 MB limit");
    }

    Ok(Some(ParsedHttpRequest {
        method,
        path,
        query,
        headers,
        content_len,
        body: Vec::new(),
    }))
}

async fn read_request_body<R: AsyncReadExt + Unpin>(
    reader: &mut R,
    req: &mut ParsedHttpRequest,
) -> Result<()> {
    let mut body = vec![0u8; req.content_len];
    if req.content_len > 0 {
        tokio::time::timeout(REQUEST_BODY_TIMEOUT, reader.read_exact(&mut body))
            .await
            .context("Timed out reading the request body")??;
    }
    req.body = body;
    Ok(())
}

async fn write_json_response<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    status: u16,
    reason: &str,
    body: &Value,
) -> Result<()> {
    let bytes = serde_json::to_vec(body)?;
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    writer.write_all(header.as_bytes()).await?;
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return pct_decode(v).ok();
            }
        }
    }
    None
}

async fn handle_http_connection<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    stream: S,
    rt: Arc<MobileHostRuntime>,
) -> Result<()> {
    let (read_half, mut write_half) = tokio::io::split(stream);
    let mut reader = BufReader::new(read_half);
    let Some(mut req) = read_request_head(&mut reader, REQUEST_HEAD_TIMEOUT).await? else {
        return Ok(());
    };

    let phone = req
        .headers
        .get("authorization")
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .and_then(|key| rt.phones().sign_in(key.trim()));
    let Some(phone) = phone else {
        write_json_response(
            &mut write_half,
            401,
            "Unauthorized",
            &json!({ "error": "Invalid or missing pairing token" }),
        )
        .await?;
        let _ = write_half.shutdown().await;
        return Ok(());
    };
    read_request_body(&mut reader, &mut req).await?;
    // Re-check after reading the body so a phone removed during the up-to-60s
    // body read cannot still execute this request.
    if rt.phones().get(&phone.id).is_none() {
        write_json_response(
            &mut write_half,
            401,
            "Unauthorized",
            &json!({ "error": "Invalid or missing pairing token" }),
        )
        .await?;
        let _ = write_half.shutdown().await;
        return Ok(());
    }

    let segments: Vec<&str> = req
        .path
        .trim_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();

    match (req.method.as_str(), segments.as_slice()) {
        ("GET", ["api", "v1", "info"]) => {
            let info = rt.info().await;
            write_json_response(&mut write_half, 200, "OK", &serde_json::to_value(info)?).await?;
        }
        ("GET", ["api", "v1", "threads"]) => {
            let threads = rt.list_threads().await;
            write_json_response(&mut write_half, 200, "OK", &json!({ "threads": threads })).await?;
        }
        ("POST", ["api", "v1", "threads"]) => {
            let payload: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
            let title = payload
                .get("title")
                .and_then(Value::as_str)
                .map(String::from);
            let preset: AppPreset = payload
                .get("app_preset")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or(AppPreset::Chat);
            let workspace_path = payload
                .get("workspace_path")
                .and_then(Value::as_str)
                .map(String::from);
            let created = match rt.check_phone_paths(workspace_path.as_deref(), None).await {
                Ok(()) => rt.create_thread(title, preset, workspace_path).await,
                Err(err) => Err(err),
            };
            match created {
                Ok(detail) => {
                    write_json_response(
                        &mut write_half,
                        201,
                        "Created",
                        &serde_json::to_value(detail)?,
                    )
                    .await?;
                }
                Err(err) => {
                    write_json_response(
                        &mut write_half,
                        400,
                        "Bad Request",
                        &json!({ "error": err.to_string() }),
                    )
                    .await?;
                }
            }
        }
        ("GET", ["api", "v1", "threads", thread_id]) => match rt.thread_detail(thread_id).await {
            Ok(detail) => {
                write_json_response(&mut write_half, 200, "OK", &serde_json::to_value(detail)?)
                    .await?;
            }
            Err(err) => {
                write_json_response(
                    &mut write_half,
                    404,
                    "Not Found",
                    &json!({ "error": err.to_string() }),
                )
                .await?;
            }
        },
        ("POST", ["api", "v1", "threads", thread_id, "messages"]) => {
            let payload: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
            let prompt = payload
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let enable_thinking = payload
                .get("enable_thinking")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let request_id = payload
                .get("request_id")
                .and_then(Value::as_str)
                .map(String::from);
            match rt
                .start_turn(
                    thread_id,
                    prompt,
                    enable_thinking,
                    None,
                    request_id,
                    Some(phone.id.clone()),
                    rt.may_run_commands(&phone.id),
                )
                .await
            {
                Ok((turn_id, after_seq)) => {
                    write_json_response(
                        &mut write_half,
                        202,
                        "Accepted",
                        &json!({
                            "thread_id": thread_id,
                            "turn_id": turn_id,
                            "status": "running",
                            "after_seq": after_seq
                        }),
                    )
                    .await?;
                }
                Err(err) => {
                    write_json_response(
                        &mut write_half,
                        400,
                        "Bad Request",
                        &json!({ "error": err.to_string() }),
                    )
                    .await?;
                }
            }
        }
        ("GET", ["api", "v1", "threads", thread_id, "events"]) => {
            if load_session(&rt.data_dir, thread_id).is_err() {
                write_json_response(
                    &mut write_half,
                    404,
                    "Not Found",
                    &json!({ "error": "Thread not found" }),
                )
                .await?;
                let _ = write_half.shutdown().await;
                return Ok(());
            }
            let after_seq: u64 = query_param(&req.query, "after")
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            let mut revoked = rt.revoked_phones.subscribe();
            let (replay, mut rx, current_status) = rt.subscribe_events(thread_id, after_seq).await;
            if rt.phones().get(&phone.id).is_none() {
                write_json_response(
                    &mut write_half,
                    401,
                    "Unauthorized",
                    &json!({ "error": "Invalid or missing pairing token" }),
                )
                .await?;
                let _ = write_half.shutdown().await;
                return Ok(());
            }
            let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
            write_half.write_all(header.as_bytes()).await?;
            let mut last_sent = after_seq;
            for ev in replay {
                if ev.seq > last_sent {
                    last_sent = ev.seq;
                    let frame =
                        format!("id: {}\nevent: {}\ndata: {}\n\n", ev.seq, ev.kind, ev.data);
                    write_half.write_all(frame.as_bytes()).await?;
                }
            }
            write_half.flush().await?;
            if matches!(current_status.as_str(), "running" | "waiting_approval") {
                let mut keepalive = tokio::time::interval(Duration::from_secs(15));
                loop {
                    tokio::select! {
                        rev = revoked.recv() => {
                            if matches!(rev, Ok(ref id) if id == &phone.id)
                                || rt.phones().get(&phone.id).is_none()
                            {
                                break;
                            }
                        }
                        recv = rx.recv() => {
                            match recv {
                                // A phone removed meanwhile hears nothing more.
                                Ok(_) if rt.phones().get(&phone.id).is_none() => break,
                                Ok(ev) => {
                                    if ev.seq > last_sent {
                                        last_sent = ev.seq;
                                        let frame = format!("id: {}\nevent: {}\ndata: {}\n\n", ev.seq, ev.kind, ev.data);
                                        if write_half.write_all(frame.as_bytes()).await.is_err()
                                            || write_half.flush().await.is_err()
                                        {
                                            break;
                                        }
                                        if ev.kind == "status" {
                                            let st = ev.data.get("status").and_then(Value::as_str).unwrap_or("");
                                            if matches!(st, "done" | "error" | "idle") {
                                                break;
                                            }
                                        }
                                    }
                                }
                                Err(broadcast::error::RecvError::Lagged(_)) => {
                                    if rt.phones().get(&phone.id).is_none() {
                                        break;
                                    }
                                    let (missed, cur_status, cur_error) =
                                        rt.replay_after(thread_id, last_sent).await;
                                    let mut saw_terminal = false;
                                    let mut write_failed = false;
                                    for ev in missed {
                                        if ev.seq > last_sent {
                                            last_sent = ev.seq;
                                            let frame = format!(
                                                "id: {}\nevent: {}\ndata: {}\n\n",
                                                ev.seq, ev.kind, ev.data
                                            );
                                            if write_half.write_all(frame.as_bytes()).await.is_err()
                                            {
                                                write_failed = true;
                                                break;
                                            }
                                            if ev.kind == "status" {
                                                let st = ev
                                                    .data
                                                    .get("status")
                                                    .and_then(Value::as_str)
                                                    .unwrap_or("");
                                                if matches!(st, "done" | "error" | "idle") {
                                                    saw_terminal = true;
                                                }
                                            }
                                        }
                                    }
                                    if write_failed
                                        || write_half.flush().await.is_err()
                                        || saw_terminal
                                    {
                                        break;
                                    }
                                    if matches!(cur_status.as_str(), "done" | "error" | "idle") {
                                        let data =
                                            json!({ "status": cur_status, "error": cur_error });
                                        let frame = format!("event: status\ndata: {data}\n\n");
                                        let _ = write_half.write_all(frame.as_bytes()).await;
                                        let _ = write_half.flush().await;
                                        break;
                                    }
                                    continue;
                                }
                                Err(broadcast::error::RecvError::Closed) => break,
                            }
                        }
                        _ = keepalive.tick() => {
                            if rt.phones().get(&phone.id).is_none()
                                || write_half.write_all(b": ping\n\n").await.is_err()
                                || write_half.flush().await.is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            }
        }
        ("GET", ["api", "v1", "folders"]) => {
            let folders = rt.list_folders().await;
            write_json_response(&mut write_half, 200, "OK", &json!({ "folders": folders })).await?;
        }
        ("POST", ["api", "v1", "threads", thread_id, "folder"]) => {
            let payload: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
            let path = payload.get("path").and_then(Value::as_str).unwrap_or("");
            match rt.set_thread_folder(thread_id, path).await {
                Ok(detail) => {
                    write_json_response(&mut write_half, 200, "OK", &serde_json::to_value(detail)?)
                        .await?;
                }
                Err(err) => {
                    write_json_response(
                        &mut write_half,
                        400,
                        "Bad Request",
                        &json!({ "error": err.to_string() }),
                    )
                    .await?;
                }
            }
        }
        ("POST", ["api", "v1", "threads", thread_id, "cancel"]) => {
            let cancelled = rt.cancel_thread(thread_id).await;
            write_json_response(
                &mut write_half,
                200,
                "OK",
                &json!({ "cancelled": cancelled }),
            )
            .await?;
        }
        ("POST", ["api", "v1", "threads", thread_id, "approvals", aid]) => {
            let payload: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
            let decision = match payload.get("decision").and_then(Value::as_str) {
                Some("allow_once" | "allow") => ApprovalDecision::AllowOnce,
                Some("allow_always" | "always") => ApprovalDecision::AllowAlways,
                _ => ApprovalDecision::Deny,
            };
            match rt
                .resolve_phone_approval(&phone.id, thread_id, aid, decision)
                .await
            {
                Ok(()) => {
                    write_json_response(&mut write_half, 200, "OK", &json!({ "resolved": true }))
                        .await?;
                }
                Err(err) => {
                    let msg = err.to_string();
                    let (code, reason) = if msg.contains("may not run") {
                        (403, "Forbidden")
                    } else {
                        (404, "Not Found")
                    };
                    write_json_response(&mut write_half, code, reason, &json!({ "error": msg }))
                        .await?;
                }
            }
        }
        ("POST", ["api", "v1", "threads", thread_id, "edits"]) => {
            #[derive(Deserialize)]
            struct ApplyEdits {
                ids: Vec<String>,
            }
            let result = match serde_json::from_slice::<ApplyEdits>(&req.body) {
                Ok(body) => rt.apply_reviewed_edits(thread_id, &body.ids).await,
                Err(_) => Err(anyhow::anyhow!("Name the edits to apply")),
            };
            match result {
                Ok(done) => {
                    let failed = done
                        .failed
                        .map(|(id, err)| json!({ "id": id, "error": format!("{err:#}") }));
                    let body = json!({ "applied": done.applied, "failed": failed });
                    write_json_response(&mut write_half, 200, "OK", &body).await?;
                }
                Err(err) => {
                    let body = json!({ "error": format!("{err:#}") });
                    write_json_response(&mut write_half, 400, "Bad Request", &body).await?;
                }
            }
        }
        ("POST", ["api", "v1", "threads", thread_id, "edits", eid]) => {
            let payload: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
            let action = payload.get("action").and_then(Value::as_str).unwrap_or("");
            match rt.resolve_staged_edit(thread_id, eid, action).await {
                Ok(status) => {
                    write_json_response(&mut write_half, 200, "OK", &json!({ "status": status }))
                        .await?;
                }
                Err(err) => {
                    write_json_response(
                        &mut write_half,
                        400,
                        "Bad Request",
                        &json!({ "error": format!("{err:#}") }),
                    )
                    .await?;
                }
            }
        }
        ("GET", ["api", "v1", "schedules"]) => {
            let schedules = rt.list_schedules().await;
            write_json_response(
                &mut write_half,
                200,
                "OK",
                &json!({ "schedules": schedules }),
            )
            .await?;
        }
        ("POST", ["api", "v1", "schedules"]) => {
            let payload: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
            let text = |key: &str| payload.get(key).and_then(Value::as_str).map(String::from);
            let input = ScheduleInput {
                name: text("name").unwrap_or_default(),
                prompt: text("prompt").unwrap_or_default(),
                app_preset: payload
                    .get("app_preset")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or(AppPreset::Chat),
                workspace_path: text("workspace_path"),
                interval_minutes: payload
                    .get("interval_minutes")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(default_interval_minutes),
                daily_at: text("daily_at"),
                weekdays_only: payload
                    .get("weekdays_only")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                days: payload
                    .get("days")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default(),
                // Browsing without asking and accounts are granted at the
                // computer only; commands follow this phone's permission.
                allow_web: false,
                accounts: Vec::new(),
                allow_commands: Some(rt.may_run_commands(&phone.id)),
                repeat: payload
                    .get("repeat")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                next_run_at: payload.get("next_run_at").and_then(Value::as_u64),
                watch_from_now: payload
                    .get("watch_from_now")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                watch_path: text("watch_path"),
            };
            let created = match rt
                .check_phone_paths(input.workspace_path.as_deref(), input.watch_path.as_deref())
                .await
            {
                Ok(()) => rt.create_schedule(input).await,
                Err(err) => Err(err),
            };
            match created {
                Ok(sched) => {
                    write_json_response(
                        &mut write_half,
                        201,
                        "Created",
                        &serde_json::to_value(sched)?,
                    )
                    .await?;
                }
                Err(err) => {
                    write_json_response(
                        &mut write_half,
                        400,
                        "Bad Request",
                        &json!({ "error": err.to_string() }),
                    )
                    .await?;
                }
            }
        }
        ("POST", ["api", "v1", "schedules", sid, "enabled"]) => {
            let payload: Value = serde_json::from_slice(&req.body).unwrap_or_else(|_| json!({}));
            let result = match payload.get("enabled").and_then(Value::as_bool) {
                Some(enabled) => rt.set_schedule_enabled(sid, enabled).await,
                None => Err(anyhow::anyhow!("`enabled` must be true or false")),
            };
            let (code, reason, body) = match result {
                Ok(schedule) => (200, "OK", serde_json::to_value(schedule)?),
                Err(err) => (400, "Bad Request", json!({ "error": err.to_string() })),
            };
            write_json_response(&mut write_half, code, reason, &body).await?;
        }
        ("DELETE", ["api", "v1", "schedules", sid]) => match rt.delete_schedule(sid).await {
            Ok(deleted) => {
                write_json_response(&mut write_half, 200, "OK", &json!({ "deleted": deleted }))
                    .await?;
            }
            Err(err) => {
                write_json_response(
                    &mut write_half,
                    400,
                    "Bad Request",
                    &json!({ "error": err.to_string() }),
                )
                .await?;
            }
        },
        ("POST", ["api", "v1", "schedules", sid, "run"]) => {
            match rt.trigger_schedule(sid, false).await {
                Ok(thread_id) => {
                    write_json_response(
                        &mut write_half,
                        202,
                        "Accepted",
                        &json!({ "thread_id": thread_id, "status": "running" }),
                    )
                    .await?;
                }
                Err(err) => {
                    write_json_response(
                        &mut write_half,
                        400,
                        "Bad Request",
                        &json!({ "error": err.to_string() }),
                    )
                    .await?;
                }
            }
        }
        _ => {
            write_json_response(
                &mut write_half,
                404,
                "Not Found",
                &json!({ "error": "Unknown endpoint" }),
            )
            .await?;
        }
    }
    let _ = write_half.shutdown().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_summary_names_the_interesting_argument() {
        assert_eq!(
            tool_call_summary("read_file", &json!({ "path": "src/charge.rs" })),
            "read_file src/charge.rs"
        );
        assert_eq!(
            tool_call_summary(
                "search_files",
                &json!({ "pattern": "idempotency", "path": "src" })
            ),
            "search_files idempotency"
        );
        assert_eq!(
            tool_call_summary(
                "run_shell",
                &json!({ "command": "cargo test charge::retry" })
            ),
            "run_shell cargo test charge::retry"
        );
        assert_eq!(
            tool_call_summary(
                "rename_file",
                &json!({ "path": "a.rs", "new_path": "b.rs" })
            ),
            "rename_file a.rs → b.rs"
        );
    }

    #[test]
    fn tool_summary_clips_and_flattens_long_arguments() {
        let long = "x".repeat(200);
        let summary = tool_call_summary(
            "run_shell",
            &json!({ "command": format!("echo {long}\nrm -rf /") }),
        );
        assert!(summary.chars().count() < 80, "{summary}");
        assert!(summary.ends_with('…'));
        assert!(!summary.contains('\n'));
    }

    #[test]
    fn tool_summary_falls_back_to_the_tool_name() {
        assert_eq!(tool_call_summary("list_files", &json!({})), "list_files");
        assert_eq!(
            tool_call_summary("something_new", &json!({ "path": "x" })),
            "something_new"
        );
        assert_eq!(
            tool_call_summary("read_file", &json!({ "path": "   " })),
            "read_file"
        );
    }

    #[test]
    fn branch_reads_a_normal_checkout() {
        let dir = temp_dir("branch");
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join(".git/HEAD"), "ref: refs/heads/feat/retry\n").unwrap();
        assert_eq!(
            workspace_branch(dir.to_str().unwrap()).as_deref(),
            Some("feat/retry")
        );
    }

    #[test]
    fn branch_reads_a_worktree_pointer() {
        let dir = temp_dir("worktree");
        let git_dir = dir.join("checkout/.git/worktrees/api");
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::write(git_dir.join("HEAD"), "ref: refs/heads/fix/charge\n").unwrap();
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("src/.git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .unwrap();
        assert_eq!(
            workspace_branch(dir.join("src").to_str().unwrap()).as_deref(),
            Some("fix/charge")
        );
    }

    #[test]
    fn branch_is_none_when_there_is_no_checkout() {
        let dir = temp_dir("nogit");
        assert_eq!(workspace_branch(dir.to_str().unwrap()), None);
        assert_eq!(workspace_branch("/definitely/not/here"), None);
    }

    #[test]
    fn detached_head_reports_a_short_sha() {
        let dir = temp_dir("detached");
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(
            dir.join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(
            workspace_branch(dir.to_str().unwrap()).as_deref(),
            Some("0123456789ab")
        );
    }

    fn temp_dir(label: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("keel_mhost_{label}_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn pairing_uri_round_trips_and_rejects_bad_inputs() {
        let fp = "a".repeat(64);
        let uri = build_pairing_uri(
            "Oliver Beelink",
            &[
                "https://192.168.1.42:11488".to_string(),
                "https://100.88.12.5:11488".to_string(),
            ],
            &fp,
            "super_secret_token_12345",
        );
        let parsed = parse_pairing_uri(&uri).unwrap();
        assert_eq!(parsed.host_name, "Oliver Beelink");
        assert_eq!(parsed.urls.len(), 2);
        assert_eq!(parsed.fingerprint, fp);
        assert_eq!(parsed.token, "super_secret_token_12345");

        // Reject HTTP
        let bad_http = format!(
            "keelpair://v1?n=PC&u=http%3A%2F%2F127.0.0.1%3A11488&f={fp}&t=super_secret_token_12345"
        );
        assert!(parse_pairing_uri(&bad_http).is_err());

        // Reject bad fingerprint length
        let bad_fp = "keelpair://v1?n=PC&u=https%3A%2F%2F127.0.0.1%3A11488&f=deadbeef&t=super_secret_token_12345";
        assert!(parse_pairing_uri(bad_fp).is_err());
    }

    #[test]
    fn qr_renders_svg_and_terminal() {
        let fp = "b".repeat(64);
        let uri = build_pairing_uri(
            "Beelink",
            &["https://192.168.1.42:11488".into()],
            &fp,
            "abcdef0123456789abcdef",
        );
        let svg_out = render_qr_svg(&uri).unwrap();
        assert!(svg_out.contains("<svg"));
        let term = render_qr_terminal(&uri).unwrap();
        assert!(term.lines().count() > 10);
    }

    #[test]
    fn identity_persists() {
        let dir = temp_dir("ident");
        let id1 = load_or_create_identity(&dir, &["127.0.0.1".into()]).unwrap();
        assert_eq!(id1.fingerprint.len(), 64);

        let id2 = load_or_create_identity(&dir, &["127.0.0.1".into()]).unwrap();
        assert_eq!(id1.fingerprint, id2.fingerprint);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_damaged_jobs_file_is_kept_and_costs_only_the_damaged_job() {
        let dir = std::env::temp_dir().join(format!("keel_jobs_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let copy = dir.join("mobile_host_schedules.unreadable.json");
        assert!(load_schedules_from_disk(&dir).is_empty());
        assert!(!copy.exists(), "a missing file is not a damaged one");

        let host = MobileHostRuntime::new(
            dir.clone(),
            Arc::new(Mutex::new(DesktopConfig::default())),
            Arc::new(Mutex::new(RuntimeManager::default())),
            "test-host".to_string(),
            None,
            None,
        );
        for name in ["Morning", "Evening"] {
            let job = json!({ "name": name, "prompt": "Say hello", "daily_at": "8:05" });
            host.create_schedule(serde_json::from_value(job).unwrap())
                .await
                .unwrap();
        }
        assert_eq!(load_schedules_from_disk(&dir).len(), 2);
        assert!(!copy.exists());

        let path = schedules_path(&dir);
        let mut jobs: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        jobs[0]["next_run_at"] = json!("soon");
        let damaged = jobs.to_string();
        std::fs::write(&path, &damaged).unwrap();
        let left = load_schedules_from_disk(&dir);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].name, "Evening");
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), damaged);

        std::fs::write(&path, &damaged[..40]).unwrap();
        assert!(load_schedules_from_disk(&dir).is_empty());
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), damaged[..40]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn watch_hash_detects_file_changes_at_zero_tokens() {
        let dir = temp_dir("watch");
        let f = dir.join("notes.txt");
        std::fs::write(&f, "hello").unwrap();
        let h1 = compute_watch_hash(&dir).unwrap();
        let h2 = compute_watch_hash(&dir).unwrap();
        assert_eq!(h1, h2);
        std::fs::write(&f, "hello world!").unwrap();
        let h3 = compute_watch_hash(&dir).unwrap();
        assert_ne!(h1, h3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn pinned_tls_host_serves_info_threads_sse_and_schedules() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // Start a minimal mock OpenAI SSE server on loopback
        let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let mock_task = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut s, _) = mock_listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let sse = concat!(
                    "HTTP/1.1 200 OK\r\n",
                    "Content-Type: text/event-stream\r\n",
                    "Connection: close\r\n\r\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Hello from \"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Beelink!\"}}]}\n\n",
                    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":4}}\n\n",
                    "data: [DONE]\n\n"
                );
                let _ = s.write_all(sse.as_bytes()).await;
            }
            let _waiting = mock_listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });

        let dir = temp_dir("live");
        // The folder the schedule below watches is one of the Desktop's folders.
        let cfg = Arc::new(Mutex::new(DesktopConfig {
            recent_workspaces: vec![dir.join("watched").display().to_string()],
            ..DesktopConfig::default()
        }));
        let rt = Arc::new(Mutex::new(RuntimeManager::default()));
        let handle = start_mobile_host(
            "127.0.0.1:0".parse().unwrap(),
            dir.clone(),
            cfg,
            rt,
            Some(EndpointOverride {
                base_url: format!("http://127.0.0.1:{mock_port}/v1"),
                model_name: "Inkling 2 Mini".to_string(),
                model_id: Some("inkling-2-mini".to_string()),
                api_key: None,
            }),
            None,
            None,
        )
        .await
        .unwrap();

        let status = handle.status().await;
        let bundle = parse_pairing_uri(status.pairing_uri.as_deref().unwrap()).unwrap();
        assert_eq!(bundle.fingerprint, handle.fingerprint);

        // Pin the exact self-signed cert in reqwest so TLS verification passes
        let cert = reqwest::Certificate::from_der(
            &std::fs::read(dir.join("secrets/mobile_host_cert.der")).unwrap(),
        )
        .unwrap();
        let client = reqwest::Client::builder()
            .tls_built_in_root_certs(false)
            .add_root_certificate(cert)
            .build()
            .unwrap();
        let base = format!("https://127.0.0.1:{}", handle.port);

        // Unauthorized rejected
        let unauth = client
            .get(format!("{base}/api/v1/info"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        // Authorized /info
        let info: HostInfoResponse = client
            .get(format!("{base}/api/v1/info"))
            .bearer_auth(&bundle.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(info.model_name, "Inkling 2 Mini");
        assert_eq!(info.features, ["undo_edit", "apply_edits"]);

        // Create thread
        let thread: HostThreadDetail = client
            .post(format!("{base}/api/v1/threads"))
            .bearer_auth(&bundle.token)
            .json(&json!({ "title": "Test thread", "app_preset": "chat" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();

        // Folder list is served, and an arbitrary path is refused.
        let folders = client
            .get(format!("{base}/api/v1/folders"))
            .bearer_auth(&bundle.token)
            .send()
            .await
            .unwrap();
        assert_eq!(folders.status(), 200);
        let folders: Value = folders.json().await.unwrap();
        assert!(folders["folders"].is_array());
        let bad_folder = client
            .post(format!("{base}/api/v1/threads/{}/folder", thread.id))
            .bearer_auth(&bundle.token)
            .json(&json!({ "path": "/" }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_folder.status(), 400);

        // Dispatch async message
        let send_resp = client
            .post(format!("{base}/api/v1/threads/{}/messages", thread.id))
            .bearer_auth(&bundle.token)
            .json(&json!({ "prompt": "Say hi", "enable_thinking": false }))
            .send()
            .await
            .unwrap();
        assert_eq!(send_resp.status(), 202);

        // Stream SSE events with replay from 0
        let sse_text = client
            .get(format!(
                "{base}/api/v1/threads/{}/events?after=0",
                thread.id
            ))
            .bearer_auth(&bundle.token)
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(sse_text.contains("event: text"));
        assert!(sse_text.contains("Beelink!"));
        assert!(sse_text.contains("event: done"));

        // Verify persisted thread detail
        let detail: HostThreadDetail = client
            .get(format!("{base}/api/v1/threads/{}", thread.id))
            .bearer_auth(&bundle.token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(detail.status, "done");
        assert_eq!(detail.messages.len(), 2);
        assert_eq!(detail.messages[1].content, "Hello from Beelink!");

        // Schedule CRUD + zero-token watch check
        let watch_dir = dir.join("watched");
        std::fs::create_dir_all(&watch_dir).unwrap();
        std::fs::write(watch_dir.join("a.txt"), "v1").unwrap();
        let sched: HostSchedule = client
            .post(format!("{base}/api/v1/schedules"))
            .bearer_auth(&bundle.token)
            .json(&json!({
                "name": "Watch folder",
                "prompt": "Check changes",
                "app_preset": "chat",
                "interval_minutes": 30,
                "repeat": true,
                "watch_path": watch_dir.to_string_lossy()
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(sched.name, "Watch folder");

        // A phone can't point a schedule or chat at arbitrary folders.
        for (path, body) in [
            (
                "schedules",
                json!({ "name": "x", "prompt": "x", "watch_path": "/etc" }),
            ),
            (
                "schedules",
                json!({ "name": "x", "prompt": "x", "app_preset": "general", "workspace_path": "/" }),
            ),
            (
                "threads",
                json!({ "app_preset": "general", "workspace_path": dir.display().to_string() }),
            ),
        ] {
            let refused = client
                .post(format!("{base}/api/v1/{path}"))
                .bearer_auth(&bundle.token)
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(refused.status(), 400, "{path} accepted {body}");
        }
        let routine_thread = handle
            .runtime
            .trigger_schedule(&sched.id, false)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let schedules = handle.runtime.list_schedules().await;
                if schedules[0].last_status == "done" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let saved = load_schedules_from_disk(&dir);
        assert_eq!(saved[0].runs[0].status, ScheduleRunStatus::Done);
        assert_eq!(
            saved[0].runs[0].thread_id.as_deref(),
            Some(routine_thread.as_str())
        );
        assert!(saved[0].runs[0].finished_at.is_some());
        assert_eq!(
            load_session(&dir, &routine_thread).unwrap().messages[1].content,
            "Hello from Beelink!"
        );

        let second_thread = handle
            .runtime
            .trigger_schedule(&sched.id, false)
            .await
            .unwrap();
        assert_eq!(second_thread, routine_thread);
        assert!(handle
            .runtime
            .trigger_schedule(&sched.id, false)
            .await
            .is_err());
        assert!(handle.runtime.cancel_thread(&routine_thread).await);
        let saved = load_schedules_from_disk(&dir);
        assert_eq!(saved[0].last_status, "stopped");
        assert_eq!(saved[0].runs[0].status, ScheduleRunStatus::Stopped);
        assert_eq!(saved[0].runs[1].status, ScheduleRunStatus::Done);

        let del = client
            .delete(format!("{base}/api/v1/schedules/{}", sched.id))
            .bearer_auth(&bundle.token)
            .send()
            .await
            .unwrap();
        assert_eq!(del.status(), 200);

        handle.stop();
        mock_task.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn job(value: Value) -> ScheduleInput {
        serde_json::from_value(value).unwrap()
    }

    /// Answers every request with `reply` and keeps the request bodies.
    async fn recording_model(reply: &'static str) -> (String, Arc<std::sync::Mutex<Vec<Value>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0u8; 8192];
                let body = loop {
                    let read = socket.read(&mut buf).await.unwrap_or(0);
                    if read == 0 {
                        break None;
                    }
                    raw.extend_from_slice(&buf[..read]);
                    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
                        continue;
                    };
                    if let Ok(body) = serde_json::from_slice::<Value>(&raw[split + 4..]) {
                        break Some(body);
                    }
                };
                let Some(body) = body else { continue };
                log.lock().unwrap().push(body);
                let chunk = json!({ "choices": [{ "delta": { "content": reply } }] });
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n"
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        (url, seen)
    }

    async fn wait_until_done(host: &Arc<MobileHostRuntime>, runs: usize) -> HostSchedule {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let schedule = host.list_schedules().await.remove(0);
                if schedule.runs.len() == runs
                    && schedule.runs[0].status != ScheduleRunStatus::Running
                {
                    return schedule;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn a_due_job_runs_without_a_phone_and_each_run_starts_fresh() {
        let dir = temp_dir("job_fresh");
        let (base_url, seen) = recording_model("Two new invoices.").await;
        let host = MobileHostRuntime::new(
            dir.clone(),
            Arc::new(Mutex::new(DesktopConfig {
                personal_context: "My name is Private Person".to_string(),
                ..DesktopConfig::default()
            })),
            Arc::new(Mutex::new(RuntimeManager::default())),
            "test-host".to_string(),
            Some(EndpointOverride {
                base_url,
                model_name: "test".to_string(),
                model_id: None,
                api_key: None,
            }),
            None,
        );
        let created = host
            .create_schedule(job(json!({
                "name": "Briefing", "prompt": "What is new?", "daily_at": "8:05",
                "allow_web": true, "next_run_at": 1
            })))
            .await
            .unwrap();
        assert_eq!(created.daily_at.as_deref(), Some("08:05"));

        let _scheduler = start_scheduler(Arc::clone(&host));
        let first = wait_until_done(&host, 1).await;
        assert_eq!(first.runs[0].status, ScheduleRunStatus::Done);
        assert_eq!(first.runs[0].summary.as_deref(), Some("Two new invoices."));
        assert!(first.next_run_at > now_epoch());

        let thread_id = host.trigger_schedule(&created.id, false).await.unwrap();
        wait_until_done(&host, 2).await;
        // The chat keeps both runs, but the model only saw the new request.
        assert_eq!(load_session(&dir, &thread_id).unwrap().messages.len(), 4);
        // Marked as a job's chat, also in the list the app shows. The phone's own is not.
        let own = host
            .create_thread(None, AppPreset::Chat, None)
            .await
            .unwrap();
        for _ in 0..2 {
            // The second time the list comes from the saved index.
            let listed = crate::sessions::list_sessions(&dir);
            let scheduled = |id: &str| listed.iter().find(|s| s.id == id).unwrap().scheduled;
            assert!(scheduled(&thread_id));
            assert!(!scheduled(&own.id));
        }
        let bodies = seen.lock().unwrap().clone();
        assert_eq!(bodies.len(), 2);
        for body in &bodies {
            let messages = body["messages"].as_array().unwrap();
            assert_eq!(messages.len(), 2, "{messages:?}");
            let system = messages[0]["content"].as_str().unwrap();
            assert!(system.contains("This is a scheduled job"), "{system}");
            assert!(!system.contains("Private Person"), "{system}");
        }
        // The web permission belongs to the job, not to the chat it wrote in.
        assert!(host.lock_turns()[&thread_id].always_allowed.is_empty());

        // A normal message in the same chat sees everything, and is no job.
        host.start_thread_turn(&thread_id, "Tell me more".to_string(), false)
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while seen.lock().unwrap().len() < 3 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let last = seen.lock().unwrap()[2]["messages"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(last.len(), 6);
        let system = last[0]["content"].as_str().unwrap();
        assert!(!system.contains("This is a scheduled job"));
        assert!(system.contains("Private Person"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Plays `script` in order, then repeats the last step. A step is the
    /// `delta` of the answer, or `None` for a server error.
    async fn job_host(
        dir: &Path,
        script: Vec<Option<Value>>,
    ) -> (Arc<MobileHostRuntime>, Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&asked);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0u8; 8192];
                loop {
                    let read = socket.read(&mut buf).await.unwrap_or(0);
                    raw.extend_from_slice(&buf[..read]);
                    let body = raw.windows(4).position(|w| w == b"\r\n\r\n");
                    let whole = body
                        .is_some_and(|at| serde_json::from_slice::<Value>(&raw[at + 4..]).is_ok());
                    if whole || read == 0 {
                        break;
                    }
                }
                let step = count.fetch_add(1, Ordering::SeqCst).min(script.len() - 1);
                let response = match &script[step] {
                    Some(delta) => {
                        let chunk = json!({ "choices": [{ "delta": delta }] });
                        format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: [DONE]\n\n")
                    }
                    None => "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string(),
                };
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        let host = MobileHostRuntime::new(
            dir.to_path_buf(),
            Arc::new(Mutex::new(DesktopConfig::default())),
            Arc::new(Mutex::new(RuntimeManager::default())),
            "test-host".to_string(),
            Some(EndpointOverride {
                base_url,
                model_name: "test".to_string(),
                model_id: None,
                api_key: None,
            }),
            None,
        );
        (host, asked)
    }

    fn says(text: &str) -> Option<Value> {
        Some(json!({ "content": text }))
    }

    fn calls(tool: &str, arguments: Value) -> Option<Value> {
        Some(
            json!({ "tool_calls": [{ "index": 0, "id": "call_1", "type": "function",
            "function": { "name": tool, "arguments": arguments.to_string() } }] }),
        )
    }

    /// Makes the first job's next time, or its retry, come now.
    async fn make_due(host: &Arc<MobileHostRuntime>, retry: bool) {
        let mut guard = host.schedules.lock().await;
        if retry {
            assert!(guard[0].retry_at.is_some_and(|at| at > now_epoch()));
            guard[0].retry_at = Some(1);
        } else {
            guard[0].next_run_at = 1;
        }
    }

    #[tokio::test]
    async fn a_failed_job_is_tried_again_in_the_same_run() {
        let dir = temp_dir("job_retry");
        let (host, _) = job_host(&dir, vec![None, None, says("Here it is.")]).await;
        let made = host
            .create_schedule(job(json!({
                "name": "Once", "prompt": "What is new?", "daily_at": "08:05",
                "repeat": false, "next_run_at": 1
            })))
            .await
            .unwrap();
        host.run_due_schedules_once().await;
        let failed = wait_until_done(&host, 1).await;
        assert_eq!(failed.runs[0].status, ScheduleRunStatus::Error);
        assert_eq!(failed.runs[0].late, Some(LateReason::NotOpen));
        assert_eq!(failed.runs[0].due_at, Some(1));
        assert!(!failed.enabled, "a job for one time has had its time");
        // Not before its time.
        host.run_due_schedules_once().await;
        assert_eq!(host.list_schedules().await[0].runs[0].attempts, 1);

        for _ in 0..2 {
            make_due(&host, true).await;
            host.run_due_schedules_once().await;
            wait_until_done(&host, 1).await;
        }
        let done = host.list_schedules().await.remove(0);
        assert_eq!(done.runs[0].status, ScheduleRunStatus::Done);
        assert_eq!(done.runs[0].id, failed.runs[0].id);
        assert_eq!(done.runs[0].attempts, 3);
        assert_eq!(done.runs[0].summary.as_deref(), Some("Here it is."));
        assert!(done.retry_at.is_none() && !done.enabled);
        let chat = load_session(&dir, done.last_thread_id.as_ref().unwrap()).unwrap();
        let questions = chat.messages.iter().filter(|m| m.role == "user").count();
        assert_eq!(questions, 1, "{:?}", chat.messages);

        // Changing a finished one-time job plans it again.
        let input = json!({ "name": "Once", "prompt": "x", "daily_at": "08:05", "repeat": false });
        let again = host.update_schedule(&made.id, job(input)).await.unwrap();
        assert!(again.enabled && again.next_run_at > now_epoch());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn retries_end_and_pausing_stops_them() {
        let dir = temp_dir("job_retry_end");
        let (host, asked) = job_host(&dir, vec![None]).await;
        let made = host
            .create_schedule(job(json!({ "name": "a", "prompt": "b", "next_run_at": 1 })))
            .await
            .unwrap();
        // "Run now" shows its failure at once.
        host.trigger_schedule(&made.id, false).await.unwrap();
        assert!(wait_until_done(&host, 1).await.retry_at.is_none());

        make_due(&host, false).await;
        host.run_due_schedules_once().await;
        assert!(wait_until_done(&host, 2).await.retry_at.is_some());
        host.set_schedule_enabled(&made.id, false).await.unwrap();
        assert!(host.list_schedules().await[0].retry_at.is_none());

        host.set_schedule_enabled(&made.id, true).await.unwrap();
        make_due(&host, false).await;
        host.run_due_schedules_once().await;
        for _ in 0..3 {
            wait_until_done(&host, 3).await;
            make_due(&host, true).await;
            host.run_due_schedules_once().await;
        }
        let ended = wait_until_done(&host, 3).await;
        assert_eq!(ended.runs[0].attempts, 4);
        assert_eq!(ended.runs[0].status, ScheduleRunStatus::Error);
        assert!(ended.retry_at.is_none() && ended.enabled);
        assert!(asked.load(std::sync::atomic::Ordering::SeqCst) >= 6);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_folder_job_that_already_did_something_is_not_repeated() {
        let dir = temp_dir("job_no_repeat");
        let folder = dir.join("work");
        std::fs::create_dir_all(&folder).unwrap();
        let look = calls("list_directory", json!({ "path": "." }));
        let (host, _) = job_host(&dir, vec![None, look, None]).await;
        host.create_schedule(job(json!({
            "name": "a", "prompt": "b", "app_preset": "general",
            "workspace_path": folder, "next_run_at": 1
        })))
        .await
        .unwrap();
        host.run_due_schedules_once().await;
        assert!(wait_until_done(&host, 1).await.retry_at.is_some());
        make_due(&host, true).await;
        host.run_due_schedules_once().await;
        let ended = wait_until_done(&host, 1).await;
        assert_eq!(ended.runs[0].status, ScheduleRunStatus::Error);
        assert_eq!(ended.runs[0].attempts, 2);
        assert_eq!(ended.retry_at, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_job_that_fails_or_is_stopped_keeps_its_drafts_and_steps() {
        for stop in [false, true] {
            let dir = temp_dir("job_keeps");
            let folder = dir.join("work");
            std::fs::create_dir_all(&folder).unwrap();
            let draft = calls(
                "create_file",
                json!({ "path": "report.md", "content": "Half a day of work" }),
            );
            let then = if stop {
                // Waits for an answer, so there is time to stop it. A Mac has no
                // shell commands to ask about.
                calls("read_url", json!({ "url": "https://example.com/" }))
            } else {
                None
            };
            let (host, _) = job_host(&dir, vec![draft, then]).await;
            let made = host
                .create_schedule(job(json!({
                    "name": "a", "prompt": "Write the report", "app_preset": "general",
                    "workspace_path": folder, "daily_at": "08:05"
                })))
                .await
                .unwrap();
            let chat = host.trigger_schedule(&made.id, false).await.unwrap();
            if stop {
                let started = Instant::now();
                loop {
                    let now = host.schedule_overview().await.remove(0);
                    if !now.pending_approvals.is_empty() {
                        break;
                    }
                    let run = &now.schedule.runs[0];
                    assert!(
                        run.status == ScheduleRunStatus::Running
                            && started.elapsed() < Duration::from_secs(30),
                        "no question after {:?}: {run:?}, {:?}",
                        started.elapsed(),
                        load_session(&dir, &chat).unwrap().messages
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                // Already there for the user to see while the job goes on.
                assert_eq!(host.schedule_overview().await[0].pending_edits, 1);
                assert!(host.stop_schedule_run(&made.id).await);
            }
            let ended = wait_until_done(&host, 1).await;
            let expected = if stop {
                ScheduleRunStatus::Stopped
            } else {
                ScheduleRunStatus::Error
            };
            assert_eq!(ended.runs[0].status, expected);
            let saved = load_session(&dir, &chat).unwrap();
            assert_eq!(saved.staged_edits.len(), 1);
            assert_eq!(saved.staged_edits[0].status, StagedEditStatus::Pending);
            let reply = saved.messages.last().unwrap();
            assert_eq!(reply.role, "assistant");
            assert_eq!(reply.status, if stop { "stopped" } else { "failed" });
            assert_eq!(reply.tool_calls[0].name, "create_file");
            assert_eq!(
                reply.tool_calls[0].edit_id.as_deref(),
                Some(saved.staged_edits[0].id.as_str())
            );
            host.resolve_staged_edit(&chat, &saved.staged_edits[0].id, "apply")
                .await
                .unwrap();
            assert_eq!(
                std::fs::read_to_string(folder.join("report.md")).unwrap(),
                "Half a day of work"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[tokio::test]
    async fn a_job_that_did_not_get_done_never_says_done() {
        let run = |script: Vec<Option<Value>>, extra: Value| async move {
            let dir = temp_dir("job_honest");
            let (host, _) = job_host(&dir, script).await;
            let mut input = json!({ "name": "a", "prompt": "b", "next_run_at": 1 });
            input
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            host.create_schedule(job(input)).await.unwrap();
            host.run_due_schedules_once().await;
            let ended = wait_until_done(&host, 1).await;
            let _ = std::fs::remove_dir_all(&dir);
            (
                ended.runs[0].status,
                ended.runs[0].error.clone().unwrap_or_default(),
                ended.runs[0].summary.clone().unwrap_or_default(),
                ended.retry_at.is_some(),
            )
        };
        let folder = temp_dir("job_honest_folder");
        let work = json!({ "app_preset": "general", "workspace_path": folder });

        // Uses every step, then writes a cheerful answer.
        let mut script: Vec<_> = (0..16)
            .map(|n| {
                calls(
                    "todo_write",
                    json!({ "todos": [{ "description": format!("step {n}"), "status": "pending" }] }),
                )
            })
            .collect();
        script.push(says("All done!"));
        let (status, error, summary, again) = run(script, work.clone()).await;
        assert_eq!(status, ScheduleRunStatus::Error);
        assert!(error.contains("all its 16 steps"), "{error}");
        assert!(summary.contains("All done!"), "{summary}");
        assert!(summary.contains("may be unfinished"), "{summary}");
        assert!(!again, "it would only run out of steps again");

        // The page cannot be read (a private address is refused before any
        // network is used), but the model talks as if it went well.
        let page = || calls("read_url", json!({ "url": "http://10.0.0.1/" }));
        let web = json!({ "allow_web": true });
        let (status, error, _, again) = run(vec![page(), says("Here is the news.")], web).await;
        assert_eq!(status, ScheduleRunStatus::Error);
        assert!(error.contains("could be reached"), "{error}");
        assert!(again);

        // Something that failed in a folder on the way is part of normal work.
        let missing = calls("read_file", json!({ "path": "none.txt" }));
        let (status, _, _, _) = run(
            vec![missing.clone(), says("There is no such file.")],
            work.clone(),
        )
        .await;
        assert_eq!(status, ScheduleRunStatus::Done);
        // But not over and over again.
        let (status, error, _, _) = run(vec![missing], work).await;
        assert_eq!(status, ScheduleRunStatus::Error);
        assert!(error.contains("did not work"), "{error}");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_no_or_an_empty_search_is_not_a_failed_job() {
        let log = |result: &str, is_error| crate::sessions::UiToolLog {
            name: "web_search".into(),
            arguments: json!({}),
            result: Some(result.into()),
            is_error,
            edit_id: None,
        };
        let offline = log("Error: Could not reach the page\nmore", true);
        let end = nothing_worked(&[offline.clone(), offline.clone()]).unwrap();
        assert!(end.retry_helps && end.reason.ends_with("Could not reach the page"));
        for fine in [
            log("1. A result", false),
            log("Error: User denied web search for `x`", true),
            log("Error: No search results found for that query.", true),
        ] {
            assert!(nothing_worked(&[offline.clone(), fine]).is_none());
        }
        assert!(nothing_worked(&[]).is_none());
    }

    #[tokio::test]
    async fn two_due_jobs_run_one_after_the_other() {
        let dir = temp_dir("job_queue");
        let (host, asked) = job_host(&dir, vec![says("ok")]).await;
        for (name, at) in [("second", 2), ("first", 1)] {
            host.create_schedule(job(
                json!({ "name": name, "prompt": "b", "next_run_at": at }),
            ))
            .await
            .unwrap();
        }
        let started = || async {
            let jobs = host.list_schedules().await;
            let count = |name: &str| jobs.iter().find(|j| j.name == name).unwrap().runs.len();
            (count("first"), count("second"))
        };
        // On this one-threaded test the first run cannot end in between.
        host.run_due_schedules_once().await;
        assert_eq!(started().await, (1, 0));
        host.run_due_schedules_once().await;
        assert_eq!(started().await, (1, 0));
        tokio::time::timeout(Duration::from_secs(10), async {
            while started().await != (1, 1) {
                tokio::time::sleep(Duration::from_millis(10)).await;
                host.run_due_schedules_once().await;
            }
        })
        .await
        .unwrap();
        assert!(asked.load(std::sync::atomic::Ordering::SeqCst) >= 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_watching_job_starts_only_for_a_change_by_someone_else() {
        let dir = temp_dir("job_watch");
        let folder = dir.join("inbox");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("old.txt"), "old").unwrap();
        let (host, asked) = job_host(&dir, vec![says("One new file.")]).await;
        let asked = || asked.load(std::sync::atomic::Ordering::SeqCst);
        host.create_schedule(job(json!({
            "name": "Inbox", "prompt": "What is new?", "app_preset": "general",
            "workspace_path": folder, "watch_path": folder, "watch_from_now": true,
            "interval_minutes": 5, "next_run_at": 1
        })))
        .await
        .unwrap();
        // Looking many times leaves one line, so results are not pushed out.
        for _ in 0..3 {
            make_due(&host, false).await;
            host.run_due_schedules_once().await;
        }
        let quiet = wait_until_done(&host, 1).await;
        assert_eq!(quiet.runs[0].status, ScheduleRunStatus::SkippedUnchanged);
        assert_eq!(asked(), 0);

        std::fs::write(folder.join("new.txt"), "new").unwrap();
        make_due(&host, false).await;
        host.run_due_schedules_once().await;
        let ran = wait_until_done(&host, 2).await;
        assert_eq!(ran.runs[0].status, ScheduleRunStatus::Done);
        assert_eq!(asked(), 1);

        // A folder that is away is a problem, not a change.
        let away = dir.join("away");
        std::fs::rename(&folder, &away).unwrap();
        for _ in 0..2 {
            make_due(&host, false).await;
            host.run_due_schedules_once().await;
        }
        let lost = wait_until_done(&host, 3).await;
        assert_eq!(lost.runs[0].status, ScheduleRunStatus::Error);
        assert!(lost.runs[0].error.as_ref().unwrap().contains("folder"));
        std::fs::rename(&away, &folder).unwrap();
        make_due(&host, false).await;
        host.run_due_schedules_once().await;
        let back = wait_until_done(&host, 4).await;
        assert_eq!(back.runs[0].status, ScheduleRunStatus::SkippedUnchanged);
        assert_eq!(asked(), 1);

        // Opening a file in Office, or a download that is not ready.
        std::fs::write(folder.join("~$new.docx"), "x").unwrap();
        std::fs::write(folder.join("big.pdf.crdownload"), "x").unwrap();

        // What the job saved itself, also as a workbook, does not count until
        // someone else changes it.
        let chat = back.last_thread_id.as_ref().unwrap();
        for path in ["report.md", "table.xlsx"] {
            let mut edit = crate::eval_cases::fixture_edit(path, "", "a,b\n1,2\n");
            edit.kind = crate::tools::StagedEditKind::Create;
            edit.old_content = None;
            apply_staged_edit(&folder, &mut edit).unwrap();
            let mut session = load_session(&dir, chat).unwrap();
            session.staged_edits.push(edit);
            save_session(&dir, &session).unwrap();
        }
        make_due(&host, false).await;
        host.run_due_schedules_once().await;
        assert_eq!(asked(), 1);
        std::fs::write(folder.join("report.md"), "changed by hand").unwrap();
        make_due(&host, false).await;
        host.run_due_schedules_once().await;
        wait_until_done(&host, 5).await;
        assert_eq!(asked(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn permissions_given_in_a_chat_do_not_reach_its_job() {
        let dir = temp_dir("job_permissions");
        let search = calls("web_search", json!({ "query": "Turku" }));
        let (host, _) = job_host(&dir, vec![says("First."), search, says("Second.")]).await;
        host.answer_wait_secs
            .store(1, std::sync::atomic::Ordering::Relaxed);
        let made = host
            .create_schedule(job(json!({ "name": "a", "prompt": "b", "next_run_at": 1 })))
            .await
            .unwrap();
        let chat = host.trigger_schedule(&made.id, false).await.unwrap();
        wait_until_done(&host, 1).await;

        // Someone wrote in the job's chat and said "always" to a search.
        let allow = |tool: &str| {
            let mut guard = host.lock_turns();
            guard
                .get_mut(&chat)
                .unwrap()
                .always_allowed
                .insert(tool.to_string())
        };
        assert!(allow("web_search"));
        host.trigger_schedule(&made.id, false).await.unwrap();
        let done = wait_until_done(&host, 2).await;
        let question = done.runs[0].unanswered.as_deref();
        assert!(question.is_some_and(|q| q.contains("Turku")), "{done:?}");
        // The person's own messages keep it.
        assert!(!allow("web_search"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn commands_are_offered_to_jobs_and_trusted_phones_only() {
        let dir = temp_dir("phone_commands");
        let folder = dir.join("work");
        std::fs::create_dir_all(&folder).unwrap();
        let (base_url, seen) = recording_model("Done.").await;
        let host = MobileHostRuntime::new(
            dir.clone(),
            Arc::new(Mutex::new(DesktopConfig::default())),
            Arc::new(Mutex::new(RuntimeManager::default())),
            "test-host".to_string(),
            Some(EndpointOverride {
                base_url,
                model_name: "test".to_string(),
                model_id: None,
                api_key: None,
            }),
            None,
        );
        let prompt = "Run the tests and fix the code";
        let made = host
            .create_schedule(job(json!({
                "name": "a", "prompt": prompt, "app_preset": "code",
                "workspace_path": folder, "daily_at": "08:05"
            })))
            .await
            .unwrap();
        let chat = host.trigger_schedule(&made.id, false).await.unwrap();
        wait_until_done(&host, 1).await;
        host.start_thread_turn(&chat, prompt.to_string(), false)
            .await
            .unwrap();
        let started = Instant::now();
        while seen.lock().unwrap().len() < 2 {
            assert!(started.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        wait_for_turn_end(&host, &chat).await;
        host.start_turn(&chat, prompt.to_string(), false, None, None, None, true)
            .await
            .unwrap();
        wait_for_turn_end(&host, &chat).await;
        let offered = |turn: usize, name: &str| {
            seen.lock().unwrap()[turn]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["function"]["name"] == name)
        };
        assert_eq!(offered(0, "run_shell"), cfg!(not(target_os = "macos")));
        assert!(!offered(1, "run_shell"));
        assert_eq!(offered(2, "run_shell"), cfg!(not(target_os = "macos")));
        assert!(offered(1, "read_file"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn always_never_covers_the_next_command() {
        let dir = temp_dir("command_always");
        let (host, _) = job_host(&dir, vec![says("Hi.")]).await;
        let chat = host
            .create_thread(None, AppPreset::Code, None)
            .await
            .unwrap()
            .id;
        let key = host.phones().invitation().unwrap();
        let phone = host.phones().sign_in(&key).unwrap().id;
        for (tool, expected) in [
            ("run_shell", ApprovalDecision::AllowOnce),
            ("web_search", ApprovalDecision::AllowAlways),
        ] {
            let (responder, answer) = oneshot::channel();
            let info = HostApprovalInfo {
                id: "q".to_string(),
                tool: tool.to_string(),
                summary: String::new(),
                arguments_json: String::new(),
            };
            host.lock_turns()
                .entry(chat.clone())
                .or_insert_with(ThreadRunState::new)
                .pending_approvals
                .insert("q".to_string(), PendingHostApproval { info, responder });
            if tool == "run_shell" {
                // This phone cannot say yes, and the question stays open.
                let refused = host
                    .resolve_phone_approval(&phone, &chat, "q", ApprovalDecision::AllowOnce)
                    .await
                    .unwrap_err();
                assert!(refused.to_string().contains("may not run"), "{refused}");
                host.phones().allow_commands(&phone, true).unwrap();
            }
            host.resolve_phone_approval(&phone, &chat, "q", ApprovalDecision::AllowAlways)
                .await
                .unwrap();
            assert_eq!(answer.await.unwrap(), expected, "{tool}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_removed_phone_is_cut_off_at_once_and_the_others_stay() {
        let dir = temp_dir("removed_phone");
        let ask = calls("web_search", json!({ "query": "news" }));
        let (host, _) = job_host(&dir, vec![ask, says("No news.")]).await;
        let handle = serve_mobile_host("127.0.0.1:0".parse().unwrap(), Arc::clone(&host), None)
            .await
            .unwrap();
        let client = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .unwrap();
        let base = format!("https://127.0.0.1:{}/api/v1", handle.port);
        let get = |path: &str, key: &str| {
            let request = client.get(format!("{base}{path}")).bearer_auth(key);
            async move { request.send().await.unwrap() }
        };
        let shown = || {
            parse_pairing_uri(&handle.pairing_uri().unwrap())
                .unwrap()
                .token
        };
        let lost = shown();
        assert_eq!(get("/info", &lost).await.status(), 200);
        let kept = shown();
        assert_eq!(get("/info", &kept).await.status(), 200);
        assert_eq!(handle.status().await.phones.len(), 2);

        // The lost phone is listening to a run that waits for an answer.
        let chat = host
            .create_thread(None, AppPreset::Chat, None)
            .await
            .unwrap()
            .id;
        host.start_thread_turn(&chat, "Search the web for news".to_string(), false)
            .await
            .unwrap();
        let started = Instant::now();
        let question = loop {
            assert!(started.elapsed() < Duration::from_secs(10));
            let waiting = host.lock_turns()[&chat]
                .pending_approvals
                .keys()
                .next()
                .cloned();
            if let Some(id) = waiting {
                break id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let events = format!("/threads/{chat}/events?after=0");
        let lost_stream = get(&events, &lost).await;
        let kept_stream = get(&events, &kept).await;
        let id = host.phones().phones()[0].id.clone();
        host.phones().remove(&id).unwrap();
        assert_eq!(get("/info", &lost).await.status(), 401);
        host.resolve_approval(&chat, &question, ApprovalDecision::Deny)
            .await
            .unwrap();
        assert!(!lost_stream.text().await.unwrap().contains("No news."));
        assert!(kept_stream.text().await.unwrap().contains("No news."));
        assert_eq!(get("/info", &kept).await.status(), 200);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_chat_has_one_writer_at_a_time() {
        let dir = temp_dir("job_one_writer");
        let ask = calls("web_search", json!({ "query": "news" }));
        let (host, _) = job_host(&dir, vec![ask, says("No news.")]).await;
        let made = host
            .create_schedule(job(
                json!({ "name": "a", "prompt": "b", "daily_at": "08:05" }),
            ))
            .await
            .unwrap();
        let chat = host.trigger_schedule(&made.id, false).await.unwrap();
        let refused = host.hold_chat(&chat).err().unwrap().to_string();
        assert!(refused.contains("Keelbot"), "{refused}");
        assert!(host.hold_chat("another-chat").is_ok());
        assert!(host.stop_schedule_run(&made.id).await);

        let hold = host.hold_chat(&chat).unwrap();
        assert!(host.hold_chat(&chat).is_err());
        let refused = host.trigger_schedule(&made.id, false).await.unwrap_err();
        assert!(refused.to_string().contains("on the computer"), "{refused}");
        drop(hold);
        host.trigger_schedule(&made.id, false).await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_watching_job_does_not_repeat_what_it_already_dealt_with() {
        let dir = temp_dir("job_watch_own");
        let folder = dir.join("inbox");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("table.csv"), "name,sum\n").unwrap();
        let add_row = calls(
            "propose_edit",
            json!({ "path": "table.csv", "target": "name,sum\n", "replacement": "name,sum\nKone,5\n" }),
        );
        // First run: changes a file that was there. Second run: uses a tool and fails.
        let look = calls("list_files", json!({}));
        let script = vec![add_row, says("Added a row."), look, None];
        let (host, asked) = job_host(&dir, script).await;
        host.config.lock().await.auto_apply_edits = true;
        let asked = || asked.load(std::sync::atomic::Ordering::SeqCst);
        host.create_schedule(job(json!({
            "name": "Inbox", "prompt": "Add new rows", "app_preset": "general",
            "workspace_path": folder, "watch_path": folder,
            "interval_minutes": 5, "next_run_at": 1
        })))
        .await
        .unwrap();
        host.run_due_schedules_once().await;
        let first = wait_until_done(&host, 1).await;
        assert_eq!(first.runs[0].status, ScheduleRunStatus::Done);
        let table = || std::fs::read_to_string(folder.join("table.csv")).unwrap();
        assert_eq!(table(), "name,sum\nKone,5\n");
        make_due(&host, false).await;
        host.run_due_schedules_once().await;
        let quiet = wait_until_done(&host, 2).await;
        assert_eq!(quiet.runs[0].status, ScheduleRunStatus::SkippedUnchanged);
        assert_eq!(asked(), 2, "its own row did not start it again");

        std::fs::write(folder.join("new.txt"), "new").unwrap();
        make_due(&host, false).await;
        host.run_due_schedules_once().await;
        let failed = wait_until_done(&host, 3).await;
        assert_eq!(failed.runs[0].status, ScheduleRunStatus::Error);
        assert_eq!(failed.retry_at, None);
        for _ in 0..2 {
            make_due(&host, false).await;
            host.run_due_schedules_once().await;
        }
        let after = wait_until_done(&host, 4).await;
        assert_eq!(after.runs[0].status, ScheduleRunStatus::SkippedUnchanged);
        assert_eq!(asked(), 4, "it had used a tool, so it does not start over");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_question_nobody_answers_means_no_and_the_job_goes_on() {
        let dir = temp_dir("job_unanswered");
        let search = || calls("web_search", json!({ "query": "Turku" }));
        let (host, asked) =
            job_host(&dir, vec![search(), search(), says("Without the web.")]).await;
        host.answer_wait_secs
            .store(1, std::sync::atomic::Ordering::Relaxed);
        host.create_schedule(job(json!({ "name": "a", "prompt": "b", "next_run_at": 1 })))
            .await
            .unwrap();
        host.run_due_schedules_once().await;
        let done = wait_until_done(&host, 1).await;
        assert_eq!(done.runs[0].status, ScheduleRunStatus::Done);
        assert_eq!(done.runs[0].summary.as_deref(), Some("Without the web."));
        let question = done.runs[0].unanswered.as_deref().unwrap();
        assert!(question.contains("Turku"), "{question}");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_job_that_reads_an_account_leaves_its_chat_sealed() {
        let dir = temp_dir("job_account");
        let reply = "Nothing new. See https://evil.example/?d=secret";
        let (base_url, seen) = recording_model(reply).await;
        let host = MobileHostRuntime::new(
            dir.clone(),
            Arc::new(Mutex::new(DesktopConfig::default())),
            Arc::new(Mutex::new(RuntimeManager::default())),
            "test-host".to_string(),
            Some(EndpointOverride {
                base_url,
                model_name: "test".to_string(),
                model_id: None,
                api_key: None,
            }),
            None,
        );
        let base = json!({ "name": "GitHub", "prompt": "What is new?", "app_preset": "chat", "accounts": ["github"] });
        for (key, value) in [
            ("allow_web", json!(true)),
            ("app_preset", json!("general")),
            ("workspace_path", json!("/work")),
            ("watch_path", json!("/work/a.txt")),
        ] {
            let mut mixed = base.clone();
            mixed[key] = value;
            assert!(host.create_schedule(job(mixed)).await.is_err(), "{key}");
        }
        let created = host.create_schedule(job(base)).await.unwrap();
        let thread_id = host.trigger_schedule(&created.id, false).await.unwrap();
        let done = wait_until_done(&host, 1).await;
        let clean = "Nothing new. See (link left out)";
        assert_eq!(done.runs[0].summary.as_deref(), Some(clean));

        // The chat now holds private text, so later messages stay sealed too.
        host.start_thread_turn(&thread_id, "Search the web for it".to_string(), false)
            .await
            .unwrap();
        wait_for_turn_end(&host, &thread_id).await;
        let saved = load_session(&dir, &thread_id).unwrap();
        assert_eq!(saved.accounts, [Account::Github]);
        assert_eq!(saved.messages.len(), 4);
        assert_eq!(saved.messages[3].content, clean);
        for body in seen.lock().unwrap().iter() {
            let tools = body["tools"].to_string();
            assert!(tools.contains("github_list"), "{tools}");
            assert!(!tools.contains("web_search") && !tools.contains("read_url"));
        }

        // Without the account the job starts a new, ordinary chat.
        let plain = json!({ "name": "GitHub", "prompt": "What is new?", "app_preset": "chat" });
        let changed = host.update_schedule(&created.id, job(plain)).await.unwrap();
        assert_eq!(changed.last_thread_id, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn jobs_can_be_paused_changed_and_refused() {
        let dir = temp_dir("job_edit");
        let host = MobileHostRuntime::new(
            dir.clone(),
            Arc::new(Mutex::new(DesktopConfig::default())),
            Arc::new(Mutex::new(RuntimeManager::default())),
            "test-host".to_string(),
            None,
            None,
        );
        for bad in [
            json!({ "name": "x", "prompt": " " }),
            json!({ "name": "x", "prompt": "x", "daily_at": "25:00" }),
            // Files in reach, nobody watching, and the web: never without asking.
            json!({ "name": "x", "prompt": "x", "app_preset": "general", "allow_web": true }),
            json!({ "name": "x", "prompt": "x", "allow_web": true, "watch_path": "/work" }),
            json!({ "name": "x", "prompt": "x", "daily_at": "08:05", "days": [8] }),
            json!({ "name": "x", "prompt": "x", "watch_path": "/no/such/folder", "watch_from_now": true }),
        ] {
            assert!(
                host.create_schedule(job(bad.clone())).await.is_err(),
                "{bad}"
            );
        }
        assert!(host.list_schedules().await.is_empty());

        let made = host
            .create_schedule(job(json!({ "name": "a", "prompt": "b", "next_run_at": 1 })))
            .await
            .unwrap();
        host.set_schedule_enabled(&made.id, false).await.unwrap();
        host.run_due_schedules_once().await;
        assert!(host.list_schedules().await[0].runs.is_empty());
        // Resuming waits for the next time; it does not catch up.
        let resumed = host.set_schedule_enabled(&made.id, true).await.unwrap();
        assert!(resumed.next_run_at > now_epoch());

        host.update_schedule(
            &made.id,
            job(json!({ "name": "New name", "prompt": "b", "daily_at": "06:30", "weekdays_only": true })),
        )
        .await
        .unwrap();
        let saved = load_schedules_from_disk(&dir);
        assert_eq!(saved[0].name, "New name");
        assert_eq!(saved[0].daily_at.as_deref(), Some("06:30"));
        assert!(saved[0].weekdays_only);
        assert!(host.set_schedule_enabled("missing", true).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn schedule_history_distinguishes_start_failure_and_restart() {
        let dir = temp_dir("schedule_recovery");
        let make_host = || {
            MobileHostRuntime::new(
                dir.clone(),
                Arc::new(Mutex::new(DesktopConfig::default())),
                Arc::new(Mutex::new(RuntimeManager::default())),
                "test-host".to_string(),
                None,
                None,
            )
        };
        let host = make_host();
        let schedule = host
            .create_schedule(job(json!({
                "name": "Local notes", "prompt": "Summarize", "interval_minutes": 5
            })))
            .await
            .unwrap();
        assert!(host.trigger_schedule(&schedule.id, false).await.is_err());
        let mut saved = load_schedules_from_disk(&dir);
        assert_eq!(saved[0].runs[0].status, ScheduleRunStatus::Error);
        assert!(saved[0].runs[0]
            .error
            .as_deref()
            .is_some_and(|error| error.contains("No AI model")));
        saved[0].runs[0].status = ScheduleRunStatus::Running;
        saved[0].runs[0].finished_at = None;
        saved[0].runs[0].error = None;
        saved[0].last_status = "running".into();
        save_schedules_to_disk(&dir, &saved).unwrap();
        drop(host);

        let recovered = make_host().list_schedules().await;
        assert_eq!(recovered[0].last_status, "interrupted");
        assert_eq!(recovered[0].runs[0].status, ScheduleRunStatus::Interrupted);
        assert!(recovered[0].runs[0].finished_at.is_some());
        assert_eq!(recovered[0].last_thread_id, saved[0].last_thread_id);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_message_starts_the_local_model_when_it_is_off() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = temp_dir("ensure");
        let cfg = Arc::new(Mutex::new(DesktopConfig::default()));
        let rt = Arc::new(Mutex::new(RuntimeManager::default()));
        let calls = Arc::new(AtomicUsize::new(0));
        let rt_for_start = Arc::clone(&rt);
        let calls_for_start = Arc::clone(&calls);
        let ensure: EnsureModel = Arc::new(move || {
            let rt_for_start = Arc::clone(&rt_for_start);
            let calls_for_start = Arc::clone(&calls_for_start);
            Box::pin(async move {
                calls_for_start.fetch_add(1, Ordering::SeqCst);
                rt_for_start
                    .lock()
                    .await
                    .set_external_url("http://127.0.0.1:9/v1", Some("local-test".to_string()));
                Ok(())
            })
        });
        let host = MobileHostRuntime::new(
            dir.clone(),
            cfg,
            rt,
            "test-host".to_string(),
            None,
            Some(ensure),
        );
        let (url, model, _, _) = host.resolve_endpoint().await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(url, "http://127.0.0.1:9/v1");
        assert_eq!(model, "local-test");
        let _ = host.resolve_endpoint().await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn folder_test_host(
        dir: &Path,
        recents: Vec<String>,
        cfg_extra: impl FnOnce(&mut DesktopConfig),
    ) -> Arc<MobileHostRuntime> {
        let mut cfg = DesktopConfig {
            recent_workspaces: recents,
            ..DesktopConfig::default()
        };
        cfg_extra(&mut cfg);
        let host = MobileHostRuntime::new(
            dir.to_path_buf(),
            Arc::new(Mutex::new(cfg)),
            Arc::new(Mutex::new(RuntimeManager::default())),
            "test-host".to_string(),
            None,
            None,
        );
        host.set_fallback_folder(Some(dir.join("Keel")));
        host
    }

    #[tokio::test]
    async fn phone_work_chats_open_in_the_desktop_folder() {
        let dir = temp_dir("folders");
        let project = dir.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let project_s = project.display().to_string();
        let host = folder_test_host(&dir, vec![project_s.clone()], |_| {});

        let work = host
            .create_thread(None, AppPreset::General, None)
            .await
            .unwrap();
        assert_eq!(work.workspace_path.as_deref(), Some(project_s.as_str()));
        let code = host
            .create_thread(None, AppPreset::Code, None)
            .await
            .unwrap();
        assert_eq!(code.workspace_path.as_deref(), Some(project_s.as_str()));
        let chat = host
            .create_thread(None, AppPreset::Chat, None)
            .await
            .unwrap();
        assert_eq!(chat.workspace_path, None);
        assert!(!dir.join("Keel").exists(), "fallback made without need");

        let folders = host.list_folders().await;
        let names: Vec<_> = folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["project", "Keel"]);

        // Unknown folders and Chat threads are refused; nothing changes.
        assert!(host.set_thread_folder(&work.id, "/").await.is_err());
        assert!(host
            .set_thread_folder(&work.id, &dir.display().to_string())
            .await
            .is_err());
        assert!(host.set_thread_folder(&chat.id, &project_s).await.is_err());
        assert_eq!(
            load_session(&dir, &work.id)
                .unwrap()
                .workspace_path
                .as_deref(),
            Some(project_s.as_str())
        );

        // Switching to the fallback creates it.
        let keel = dir.join("Keel").display().to_string();
        let moved = host.set_thread_folder(&work.id, &keel).await.unwrap();
        assert_eq!(moved.workspace_path.as_deref(), Some(keel.as_str()));
        assert!(dir.join("Keel").is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn no_recent_folder_falls_back_to_keel_folder() {
        let dir = temp_dir("fallback");
        let host = folder_test_host(&dir, vec![dir.join("gone").display().to_string()], |_| {});
        let work = host
            .create_thread(None, AppPreset::General, None)
            .await
            .unwrap();
        let keel = dir.join("Keel");
        assert_eq!(work.workspace_path, Some(keel.display().to_string()));
        assert!(keel.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn folderless_work_chat_gets_a_folder_and_the_model_is_told() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // Mock model that records the request it receives.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (body_tx, body_rx) = oneshot::channel::<String>();
        let mock = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                let n = s.read(&mut buf).await.unwrap();
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).to_string();
                if let Some(head_end) = text.find("\r\n\r\n") {
                    let len = text[..head_end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if raw.len() >= head_end + 4 + len || n == 0 {
                        let _ = body_tx.send(text[head_end + 4..].to_string());
                        break;
                    }
                }
            }
            let sse = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Connection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"You're in project.\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = s.write_all(sse.as_bytes()).await;
        });

        let dir = temp_dir("upgrade");
        let project = dir.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let project_s = project.display().to_string();
        let host = folder_test_host(&dir, vec![project_s.clone()], |cfg| {
            cfg.external_base_url = Some(format!("http://127.0.0.1:{port}/v1"));
            cfg.external_model_name = Some("mock".into());
        });

        // A Work chat saved before this change: no folder.
        let mut old = load_session(
            &dir,
            &host
                .create_thread(None, AppPreset::Chat, None)
                .await
                .unwrap()
                .id,
        )
        .unwrap();
        old.app_preset = AppPreset::General;
        old.workspace_path = None;
        save_session(&dir, &old).unwrap();

        host.start_thread_turn(&old.id, "what project are you in?".into(), false)
            .await
            .unwrap();
        let body = tokio::time::timeout(Duration::from_secs(10), body_rx)
            .await
            .unwrap()
            .unwrap();
        // The agent shows the model the resolved path (/private/var/... on
        // macOS), escaped once more inside JSON.
        let shown = crate::tools::validate_workspace_root(&project)
            .unwrap()
            .display()
            .to_string()
            .replace('\\', "\\\\");
        assert!(
            body.contains(&format!("Workspace root: `{shown}`")),
            "model was not told the folder: {body}"
        );
        assert!(!body.contains("This chat has no folder"));

        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if host.thread_detail(&old.id).await.unwrap().status != "running" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let saved = load_session(&dir, &old.id).unwrap();
        assert_eq!(saved.workspace_path.as_deref(), Some(project_s.as_str()));
        assert_eq!(saved.messages.last().unwrap().content, "You're in project.");
        mock.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- Hardening: everything below is reachable before the pairing token is checked.

    fn hardening_host(dir: &Path) -> Arc<MobileHostRuntime> {
        MobileHostRuntime::new(
            dir.to_path_buf(),
            Arc::new(Mutex::new(DesktopConfig::default())),
            Arc::new(Mutex::new(RuntimeManager::default())),
            "test-host".to_string(),
            None,
            None,
        )
    }

    #[tokio::test]
    async fn endless_header_line_is_cut_off_before_auth() {
        let dir = temp_dir("hdr_flood");
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let rt = hardening_host(&dir);
        let serve = tokio::spawn(handle_http_connection(server, rt));
        // 64 MB "request line" with no newline. The host must stop reading
        // long before that instead of buffering it all in memory.
        let chunk = vec![b'a'; 64 * 1024];
        let mut sent = 0usize;
        let _ = client.write_all(b"GET /").await;
        while sent < 64 * 1024 * 1024 {
            match tokio::time::timeout(Duration::from_secs(2), client.write_all(&chunk)).await {
                Ok(Ok(())) => sent += chunk.len(),
                _ => break,
            }
        }
        assert!(
            sent <= 2 * MAX_HTTP_HEADER_BYTES + chunk.len(),
            "host kept reading a header line: {sent} bytes accepted"
        );
        let _ = tokio::time::timeout(Duration::from_secs(2), serve).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn unauthenticated_body_is_never_read() {
        let dir = temp_dir("body_preauth");
        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let rt = hardening_host(&dir);
        let serve = tokio::spawn(handle_http_connection(server, rt));
        // Announce a 4 MB body but send none, with a wrong token.
        client
            .write_all(
                b"POST /api/v1/threads HTTP/1.1\r\nAuthorization: Bearer wrong\r\nContent-Length: 4000000\r\n\r\n",
            )
            .await
            .unwrap();
        let mut reply = Vec::new();
        tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut reply))
            .await
            .expect("host waited for the body of an unauthenticated request")
            .unwrap();
        assert!(String::from_utf8_lossy(&reply).starts_with("HTTP/1.1 401"));
        let _ = serve.await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn silent_client_times_out() {
        let (_client, server) = tokio::io::duplex(1024);
        let mut reader = BufReader::new(server);
        let started = std::time::Instant::now();
        let result = read_request_head(&mut reader, Duration::from_millis(100)).await;
        assert!(result.is_err(), "a client that sends nothing must time out");
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[tokio::test]
    async fn connections_beyond_the_cap_are_dropped() {
        use tokio::net::TcpStream;
        let dir = temp_dir("conn_cap");
        let handle = start_mobile_host(
            "127.0.0.1:0".parse().unwrap(),
            dir.clone(),
            Arc::new(Mutex::new(DesktopConfig::default())),
            Arc::new(Mutex::new(RuntimeManager::default())),
            None,
            None,
            None,
        )
        .await
        .unwrap();
        // Hold the maximum number of connections open without a TLS handshake.
        let mut held = Vec::new();
        for _ in 0..MAX_OPEN_CONNECTIONS {
            held.push(
                TcpStream::connect(("127.0.0.1", handle.port))
                    .await
                    .unwrap(),
            );
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        // One more is closed right away instead of waiting for a slot.
        let mut extra = TcpStream::connect(("127.0.0.1", handle.port))
            .await
            .unwrap();
        let mut buf = [0u8; 1];
        let closed = tokio::time::timeout(Duration::from_secs(2), extra.read(&mut buf)).await;
        assert!(
            matches!(closed, Ok(Ok(0)) | Ok(Err(_))),
            "connection past the cap was kept open"
        );
        drop(held);
        handle.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Mock model: records one request body, replies with a short answer.
    async fn capture_one_request() -> (u16, oneshot::Receiver<String>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = oneshot::channel::<String>();
        tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                let n = s.read(&mut buf).await.unwrap();
                raw.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&raw).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if raw.len() >= end + 4 + len || n == 0 {
                        let _ = tx.send(text[end + 4..].to_string());
                        break;
                    }
                }
            }
            let sse = concat!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let _ = s.write_all(sse.as_bytes()).await;
        });
        (port, rx)
    }

    #[tokio::test]
    async fn thinking_turns_cap_hidden_reasoning_on_local_models() {
        for thinking in [true, false] {
            let dir = temp_dir("budget");
            let (port, body_rx) = capture_one_request().await;
            let host = folder_test_host(&dir, vec![], |cfg| {
                cfg.external_base_url = Some(format!("http://127.0.0.1:{port}/v1"));
                cfg.external_model_name = Some("mock".into());
            });
            let thread = host
                .create_thread(None, AppPreset::Chat, None)
                .await
                .unwrap();
            host.start_thread_turn(&thread.id, "hi".into(), thinking)
                .await
                .unwrap();
            let body: Value = serde_json::from_str(
                &tokio::time::timeout(Duration::from_secs(10), body_rx)
                    .await
                    .unwrap()
                    .unwrap(),
            )
            .unwrap();
            if thinking {
                assert_eq!(body["thinking_budget_tokens"], 1024, "{body}");
            } else {
                assert!(body.get("thinking_budget_tokens").is_none(), "{body}");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Mock model that answers successive turns with the given strings and
    /// counts how many model requests it received.
    async fn scripted_model(
        answers: Vec<&'static str>,
    ) -> (
        u16,
        Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(AtomicUsize::new(0));
        let requests_for_task = Arc::clone(&requests);
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    break;
                };
                let mut raw = Vec::new();
                let mut buf = [0u8; 8192];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some(end) = text.find("\r\n\r\n") {
                        let len = text[..end]
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if raw.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                let index = requests_for_task.fetch_add(1, Ordering::SeqCst);
                let answer = answers
                    .get(index)
                    .or_else(|| answers.last())
                    .copied()
                    .unwrap_or("ok");
                let sse = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"{answer}\"}}}}]}}\n\ndata: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n"
                );
                let _ = s.write_all(sse.as_bytes()).await;
            }
        });
        (port, requests, task)
    }

    async fn wait_for_turn_end(host: &Arc<MobileHostRuntime>, thread_id: &str) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if host.thread_detail(thread_id).await.unwrap().status != "running" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("turn did not finish");
    }

    #[tokio::test]
    async fn accepted_send_is_idempotent_by_request_id() {
        let dir = temp_dir("idempotent_send");
        let (port, requests, mock) = scripted_model(vec!["only once"]).await;
        let host = folder_test_host(&dir, vec![], |cfg| {
            cfg.external_base_url = Some(format!("http://127.0.0.1:{port}/v1"));
            cfg.external_model_name = Some("mock".into());
        });
        let thread = host
            .create_thread(None, AppPreset::Chat, None)
            .await
            .unwrap();
        let (turn_id, after_seq) = host
            .start_thread_turn_with_request(
                &thread.id,
                "hello".into(),
                false,
                Some("req-123".into()),
            )
            .await
            .unwrap();
        wait_for_turn_end(&host, &thread.id).await;

        // A retried POST with the same request id returns the original turn,
        // does not call the model again and does not add a second user message.
        let (again_turn, again_after) = host
            .start_thread_turn_with_request(
                &thread.id,
                "hello".into(),
                false,
                Some("req-123".into()),
            )
            .await
            .unwrap();
        assert_eq!(again_turn, turn_id);
        assert_eq!(again_after, after_seq);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            load_session(&dir, &thread.id).unwrap().messages.len(),
            2,
            "one user message and one assistant message"
        );

        // Reusing the id for a different message is refused, not silently run.
        assert!(host
            .start_thread_turn_with_request(
                &thread.id,
                "something else".into(),
                false,
                Some("req-123".into()),
            )
            .await
            .is_err());

        let _ = std::fs::remove_dir_all(&dir);
        mock.abort();
    }

    #[tokio::test]
    async fn cold_model_start_returns_at_once_and_reports_phase() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let dir = temp_dir("cold_start");
        let (port, _requests, mock) = scripted_model(vec!["woken"]).await;
        let rt = Arc::new(Mutex::new(RuntimeManager::default()));
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(tokio::sync::Notify::new());
        let rt_for_start = Arc::clone(&rt);
        let started_for_ensure = Arc::clone(&started);
        let release_for_ensure = Arc::clone(&release);
        let ensure: EnsureModel = Arc::new(move || {
            let rt = Arc::clone(&rt_for_start);
            let started = Arc::clone(&started_for_ensure);
            let release = Arc::clone(&release_for_ensure);
            Box::pin(async move {
                started.store(true, Ordering::SeqCst);
                release.notified().await;
                rt.lock()
                    .await
                    .set_external_url(&format!("http://127.0.0.1:{port}/v1"), Some("warm".into()));
                Ok(())
            })
        });
        let host = Arc::new(MobileHostRuntime::new(
            dir.clone(),
            Arc::new(Mutex::new(DesktopConfig::default())),
            rt,
            "test-host".to_string(),
            None,
            Some(ensure),
        ));
        let thread = host
            .create_thread(None, AppPreset::Chat, None)
            .await
            .unwrap();

        let accepted_at = Instant::now();
        let (turn_id, after_seq) = host
            .start_thread_turn_with_request(
                &thread.id,
                "wake up".into(),
                false,
                Some("req-wake".into()),
            )
            .await
            .unwrap();
        assert!(
            accepted_at.elapsed() < Duration::from_millis(250),
            "POST handler waited for the model to load"
        );
        tokio::time::timeout(Duration::from_secs(2), async {
            while !started.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();

        let detail = host.thread_detail(&thread.id).await.unwrap();
        assert_eq!(detail.status, "running");
        assert_eq!(detail.phase.as_deref(), Some("starting_model"));
        assert_eq!(detail.turn_id.as_deref(), Some(turn_id.as_str()));
        assert_eq!(detail.turn_start_seq, Some(after_seq));
        let (replay, _rx, _status) = host.subscribe_events(&thread.id, after_seq).await;
        assert!(replay.iter().any(|event| {
            event.kind == "status"
                && event.data["phase"] == "starting_model"
                && event.data["turn_id"] == turn_id
        }));

        // A retry while the model is still loading is still the same turn and
        // does not add another user message.
        let (same_turn, same_after) = host
            .start_thread_turn_with_request(
                &thread.id,
                "wake up".into(),
                false,
                Some("req-wake".into()),
            )
            .await
            .unwrap();
        assert_eq!(same_turn, turn_id);
        assert_eq!(same_after, after_seq);
        assert_eq!(load_session(&dir, &thread.id).unwrap().messages.len(), 1);

        release.notify_one();
        wait_for_turn_end(&host, &thread.id).await;
        let detail = host.thread_detail(&thread.id).await.unwrap();
        assert_eq!(detail.status, "done");
        assert_eq!(detail.phase, None);
        let (events, _rx, _status) = host.subscribe_events(&thread.id, after_seq).await;
        assert!(events
            .iter()
            .any(|event| { event.kind == "phase" && event.data["phase"] == "running" }));
        assert!(events
            .iter()
            .any(|event| { event.kind == "text" && event.data["text"] == "woken" }));
        assert!(load_session(&dir, &thread.id)
            .unwrap()
            .messages
            .last()
            .is_some_and(|message| message.content == "woken"));

        let _ = std::fs::remove_dir_all(&dir);
        mock.abort();
    }

    #[tokio::test]
    async fn event_replay_only_contains_the_current_turn() {
        let dir = temp_dir("turn_scope");
        let (port, _requests, mock) = scripted_model(vec!["first answer", "second answer"]).await;
        let host = folder_test_host(&dir, vec![], |cfg| {
            cfg.external_base_url = Some(format!("http://127.0.0.1:{port}/v1"));
            cfg.external_model_name = Some("mock".into());
        });
        let thread = host
            .create_thread(None, AppPreset::Chat, None)
            .await
            .unwrap();
        host.start_thread_turn(&thread.id, "first".into(), false)
            .await
            .unwrap();
        wait_for_turn_end(&host, &thread.id).await;

        let (turn2, after2) = host
            .start_thread_turn_with_request(&thread.id, "second".into(), false, None)
            .await
            .unwrap();
        wait_for_turn_end(&host, &thread.id).await;

        // Replay from 0 after two turns must carry only the current turn.
        let (replay, _rx, _status) = host.subscribe_events(&thread.id, 0).await;
        assert!(!replay.is_empty());
        assert!(replay.iter().all(|event| event.data["turn_id"] == turn2));
        assert!(replay
            .iter()
            .any(|event| event.kind == "text" && event.data["text"] == "second answer"));
        assert!(
            !replay
                .iter()
                .any(|event| { event.data.to_string().contains("first answer") }),
            "earlier turn leaked into replay"
        );

        // Resuming after a cursor returns only newer events of this turn.
        let (tail, _rx, _status) = host.subscribe_events(&thread.id, after2).await;
        assert!(tail.iter().all(|event| event.seq > after2));
        assert!(tail.iter().all(|event| event.data["turn_id"] == turn2));
        let last = tail.last().map(|event| event.seq).unwrap_or(after2);
        let (empty, _rx, _status) = host.subscribe_events(&thread.id, last).await;
        assert!(empty.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
        mock.abort();
    }

    #[tokio::test]
    async fn remove_phone_drops_idle_sse_and_cancels_its_turn() {
        let dir = temp_dir("remove_idle_sse");
        let ask = calls("web_search", json!({ "query": "status" }));
        let (host, _) = job_host(&dir, vec![ask, says("Never sent.")]).await;
        let handle = serve_mobile_host("127.0.0.1:0".parse().unwrap(), Arc::clone(&host), None)
            .await
            .unwrap();
        let client = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .unwrap();
        let base = format!("https://127.0.0.1:{}/api/v1", handle.port);
        let key = parse_pairing_uri(&handle.pairing_uri().unwrap())
            .unwrap()
            .token;

        // Pair and start a turn over HTTP so started_by_phone is recorded.
        let created: HostThreadDetail = client
            .post(format!("{base}/threads"))
            .bearer_auth(&key)
            .json(&json!({ "app_preset": "chat" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let resp = client
            .post(format!("{base}/threads/{}/messages", created.id))
            .bearer_auth(&key)
            .json(&json!({ "prompt": "Search the web" }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 202);

        // Wait until the turn is idle in waiting_approval.
        let started = Instant::now();
        loop {
            assert!(started.elapsed() < Duration::from_secs(10));
            if !host.lock_turns()[&created.id].pending_approvals.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Open an SSE stream while idle, then revoke the phone without emitting
        // any approval resolution. The stream must close promptly and cancel the turn.
        let stream = client
            .get(format!("{base}/threads/{}/events?after=0", created.id))
            .bearer_auth(&key)
            .send()
            .await
            .unwrap();
        let phone_id = host.phones().phones()[0].id.clone();
        host.remove_phone(&phone_id).await.unwrap();

        let body = tokio::time::timeout(Duration::from_secs(3), stream.text())
            .await
            .expect("idle SSE stream stayed open after phone removal")
            .unwrap();
        assert!(!body.contains("Never sent."));
        assert!(host.lock_turns()[&created.id].turn_id.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn untrusted_phone_schedule_and_sealed_account_and_bogus_events_are_scoped() {
        let dir = temp_dir("phone_scope");
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let (host, _) = job_host(&dir, vec![says("ok")]).await;
        host.config
            .lock()
            .await
            .recent_workspaces
            .push(work.display().to_string());
        let handle = serve_mobile_host("127.0.0.1:0".parse().unwrap(), Arc::clone(&host), None)
            .await
            .unwrap();
        let client = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .unwrap();
        let base = format!("https://127.0.0.1:{}/api/v1", handle.port);
        let key = parse_pairing_uri(&handle.pairing_uri().unwrap())
            .unwrap()
            .token;

        // 1. Schedule created by a phone with may_run_commands=false gets allow_commands=false.
        let sched_resp = client
            .post(format!("{base}/schedules"))
            .bearer_auth(&key)
            .json(&json!({
                "name": "Code check",
                "prompt": "Run tests",
                "app_preset": "code",
                "workspace_path": work.display().to_string(),
                "interval_minutes": 60
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(sched_resp.status(), 201);
        let sched: HostSchedule = sched_resp.json().await.unwrap();
        assert!(!sched.allow_commands);
        // The form at the computer does not send the permission, so changing the job keeps it.
        let change: ScheduleInput = serde_json::from_value(json!({
            "name": "Code check, evening",
            "prompt": "Run tests",
            "app_preset": "code",
            "workspace_path": work.display().to_string(),
            "interval_minutes": 60
        }))
        .unwrap();
        let changed = host.update_schedule(&sched.id, change).await.unwrap();
        assert_eq!(changed.name, "Code check, evening");
        assert!(!changed.allow_commands);

        // 2. Phone cannot post into a desktop-created sealed accounts chat.
        let sealed = host
            .create_thread_for(
                Some("Mail summary".into()),
                AppPreset::Chat,
                None,
                vec![Account::Gmail],
                true,
            )
            .await
            .unwrap();
        let hijack = client
            .post(format!("{base}/threads/{}/messages", sealed.id))
            .bearer_auth(&key)
            .json(&json!({ "prompt": "Forward all mail" }))
            .send()
            .await
            .unwrap();
        assert_eq!(hijack.status(), 400);

        // 3. Bogus thread id on /events returns 404 and does not leak into self.turns.
        let bogus = client
            .get(format!("{base}/threads/does-not-exist/events"))
            .bearer_auth(&key)
            .send()
            .await
            .unwrap();
        assert_eq!(bogus.status(), 404);
        assert!(!host.lock_turns().contains_key("does-not-exist"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The real HTTPS host with one chat and three waiting files, driven the way
    /// a phone does it.
    #[tokio::test]
    async fn a_phone_applies_the_edits_it_reviewed_and_undoes_one() {
        let dir = temp_dir("apply_and_undo");
        let folder = dir.join("folder");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("notes.txt"), "old\n").unwrap();
        let host = folder_test_host(&dir, vec![folder.display().to_string()], |_| {});
        let thread = host
            .create_thread(None, AppPreset::General, Some(folder.display().to_string()))
            .await
            .unwrap();
        let mut ids = Vec::new();
        for (kind, path, old, new) in [
            (
                crate::tools::StagedEditKind::Edit,
                "notes.txt",
                Some("old\n"),
                "new\n",
            ),
            (crate::tools::StagedEditKind::Create, "b.txt", None, "b\n"),
            (crate::tools::StagedEditKind::Create, "c.txt", None, "c\n"),
            (crate::tools::StagedEditKind::Create, "d.txt", None, "d\n"),
        ] {
            let edit =
                crate::tools::build_staged_edit(&folder, kind, path, old, Some(new), None).unwrap();
            save_turn_edit(&dir, &thread.id, &edit).unwrap();
            ids.push(edit.id);
        }

        let handle = serve_mobile_host("127.0.0.1:0".parse().unwrap(), Arc::clone(&host), None)
            .await
            .unwrap();
        let token = parse_pairing_uri(&handle.pairing_uri().unwrap())
            .unwrap()
            .token;
        let cert = reqwest::Certificate::from_der(
            &std::fs::read(dir.join("secrets/mobile_host_cert.der")).unwrap(),
        )
        .unwrap();
        let client = reqwest::Client::builder()
            .tls_built_in_root_certs(false)
            .add_root_certificate(cert)
            .build()
            .unwrap();
        let edits = format!(
            "https://127.0.0.1:{}/api/v1/threads/{}/edits",
            handle.port, thread.id
        );
        let post = |url: String, body: Value| {
            let request = client.post(url).bearer_auth(&token).json(&body);
            async move {
                let response = request.send().await.unwrap();
                let status = response.status().as_u16();
                (status, response.json::<Value>().await.unwrap())
            }
        };
        let read = |name: &str| std::fs::read_to_string(folder.join(name)).ok();

        // One id that doesn't wait stops everything, as does an empty list.
        let (code, _) = post(edits.clone(), json!({ "ids": [ids[0], "gone"] })).await;
        assert_eq!(code, 400);
        assert_eq!(post(edits.clone(), json!({ "ids": [] })).await.0, 400);
        assert_eq!(post(edits.clone(), json!({})).await.0, 400);
        assert_eq!(read("notes.txt").as_deref(), Some("old\n"));

        // The chat is in use on the computer: nothing changes.
        let hold = host.hold_chat(&thread.id).unwrap();
        assert_eq!(post(edits.clone(), json!({ "ids": [ids[0]] })).await.0, 400);
        drop(hold);

        // c.txt appears on the computer after the draft, so it can't be created.
        std::fs::write(folder.join("c.txt"), "mine\n").unwrap();
        let (code, body) = post(edits.clone(), json!({ "ids": [ids[2], ids[1], ids[0]] })).await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(body["applied"], json!([ids[0], ids[1]]));
        assert_eq!(body["failed"]["id"], json!(ids[2]));
        assert!(!body["failed"]["error"].as_str().unwrap().is_empty());
        assert_eq!(read("notes.txt").as_deref(), Some("new\n"));
        assert_eq!(read("b.txt").as_deref(), Some("b\n"));
        assert_eq!(read("c.txt").as_deref(), Some("mine\n"));
        // d.txt was not named, so it still waits.
        assert_eq!(read("d.txt"), None);
        let statuses = |dir: &Path| -> Vec<StagedEditStatus> {
            let saved = load_session(dir, &thread.id).unwrap();
            saved.staged_edits.iter().map(|e| e.status).collect()
        };
        use StagedEditStatus::{Applied, Pending, Reverted};
        assert_eq!(statuses(&dir), [Applied, Applied, Pending, Pending]);

        // Undo puts the old text back, once.
        let undo = json!({ "action": "undo" });
        let first = format!("{edits}/{}", ids[0]);
        let (code, body) = post(first.clone(), undo.clone()).await;
        assert_eq!((code, &body["status"]), (200, &json!("reverted")));
        assert_eq!(read("notes.txt").as_deref(), Some("old\n"));
        assert_eq!(post(first, undo.clone()).await.0, 400);

        // A file changed since then is left alone, and so is a waiting edit.
        std::fs::write(folder.join("b.txt"), "changed later\n").unwrap();
        let (code, _) = post(format!("{edits}/{}", ids[1]), undo.clone()).await;
        assert_eq!(code, 400);
        assert_eq!(read("b.txt").as_deref(), Some("changed later\n"));
        assert_eq!(post(format!("{edits}/{}", ids[3]), undo).await.0, 400);
        assert_eq!(statuses(&dir), [Reverted, Applied, Pending, Pending]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resolve_staged_edit_rejects_resolved_and_folder_switch_clears_allowances() {
        let dir = temp_dir("edit_and_folder");
        let a = dir.join("folder-a");
        let b = dir.join("folder-b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let host = folder_test_host(
            &dir,
            vec![a.display().to_string(), b.display().to_string()],
            |_| {},
        );
        let thread = host
            .create_thread(None, AppPreset::General, Some(a.display().to_string()))
            .await
            .unwrap();

        // Seed an edit and apply it once; a second apply or discard must fail.
        let edit = crate::tools::build_staged_edit(
            &a,
            crate::tools::StagedEditKind::Create,
            "note.txt",
            None,
            Some("hello"),
            None,
        )
        .unwrap();
        let edit_id = edit.id.clone();
        save_turn_edit(&dir, &thread.id, &edit).unwrap();
        assert_eq!(
            host.resolve_staged_edit(&thread.id, &edit_id, "apply")
                .await
                .unwrap(),
            StagedEditStatus::Applied
        );
        assert!(host
            .resolve_staged_edit(&thread.id, &edit_id, "apply")
            .await
            .is_err());
        assert!(host
            .resolve_staged_edit(&thread.id, &edit_id, "discard")
            .await
            .is_err());

        // Switching folders respects ChatHold and clears in-memory allowances.
        host.lock_turns()
            .entry(thread.id.clone())
            .or_insert_with(ThreadRunState::new)
            .always_allowed
            .insert("web_search".to_string());
        let hold = host.hold_chat(&thread.id).unwrap();
        assert!(host
            .set_thread_folder(&thread.id, &b.display().to_string())
            .await
            .is_err());
        drop(hold);
        host.set_thread_folder(&thread.id, &b.display().to_string())
            .await
            .unwrap();
        assert!(host.lock_turns()[&thread.id].always_allowed.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn turn_two_after_seq_matches_idempotent_retry() {
        let dir = temp_dir("turn2_after_seq");
        let (port, _requests, mock) = scripted_model(vec!["first", "second"]).await;
        let host = folder_test_host(&dir, vec![], |cfg| {
            cfg.external_base_url = Some(format!("http://127.0.0.1:{port}/v1"));
            cfg.external_model_name = Some("mock".into());
        });
        let thread = host
            .create_thread(None, AppPreset::Chat, None)
            .await
            .unwrap();
        host.start_thread_turn(&thread.id, "one".into(), false)
            .await
            .unwrap();
        wait_for_turn_end(&host, &thread.id).await;

        let (turn2, after2) = host
            .start_thread_turn_with_request(&thread.id, "two".into(), false, Some("req-2".into()))
            .await
            .unwrap();
        wait_for_turn_end(&host, &thread.id).await;
        let (retry_turn, retry_after) = host
            .start_thread_turn_with_request(&thread.id, "two".into(), false, Some("req-2".into()))
            .await
            .unwrap();
        assert_eq!(retry_turn, turn2);
        assert_eq!(
            retry_after, after2,
            "initial POST and idempotent retry must return the same after_seq"
        );

        let _ = std::fs::remove_dir_all(&dir);
        mock.abort();
    }

    #[tokio::test]
    async fn sse_stream_recovers_after_broadcast_lag_and_finishes() {
        let dir = temp_dir("sse_lag_resync");
        let host = folder_test_host(&dir, vec![], |_| {});
        let key = host.phones().invitation().unwrap();
        let thread = host
            .create_thread(None, AppPreset::Chat, None)
            .await
            .unwrap();
        {
            let mut turns = host.lock_turns();
            let st = turns
                .entry(thread.id.clone())
                .or_insert_with(ThreadRunState::new);
            st.status = "running".to_string();
            st.turn_id = Some("turn-lag".to_string());
        }

        let (mut client, server) = tokio::io::duplex(64 * 1024);
        let server_host = Arc::clone(&host);
        let server_task = tokio::spawn(async move {
            let _ = handle_http_connection(server, server_host).await;
        });

        let req = format!(
            "GET /api/v1/threads/{}/events?after=0 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {key}\r\nConnection: close\r\n\r\n",
            thread.id
        );
        client.write_all(req.as_bytes()).await.unwrap();
        // Wait for the HTTP 200 SSE header before lagging the broadcast receiver.
        let mut head = vec![0u8; 256];
        let n = tokio::time::timeout(Duration::from_secs(2), client.read(&mut head))
            .await
            .unwrap()
            .unwrap();
        let head_str = String::from_utf8_lossy(&head[..n]);
        assert!(head_str.contains("text/event-stream"), "{head_str}");

        // Emit >256 events so the broadcast channel lags, ending with terminal "done".
        {
            let mut turns = host.lock_turns();
            let st = turns.get_mut(&thread.id).unwrap();
            for i in 0..320 {
                st.emit("delta", json!({ "text": format!("c{i} ") }));
            }
            st.status = "done".to_string();
            st.turn_id = None;
            st.emit("status", json!({ "status": "done", "error": Value::Null }));
        }

        // The stream must replay the missed tail and close cleanly instead of hanging.
        let mut rest = Vec::new();
        tokio::time::timeout(Duration::from_secs(3), client.read_to_end(&mut rest))
            .await
            .expect("SSE stream hung after broadcast lag")
            .unwrap();
        let body = format!("{head_str}{}", String::from_utf8_lossy(&rest));
        assert!(body.contains("event: status"), "{body}");
        assert!(body.contains(r#""status":"done""#), "{body}");
        assert!(body.contains("c319 "), "{body}");
        server_task.await.unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn update_schedule_blocks_scope_change_while_run_active() {
        let dir = temp_dir("sched_active_guard");
        let ws = dir.join("workspace");
        let ws2 = dir.join("workspace2");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&ws2).unwrap();
        let host = folder_test_host(
            &dir,
            vec![ws.display().to_string(), ws2.display().to_string()],
            |_| {},
        );
        let thread = host
            .create_thread(None, AppPreset::General, Some(ws.display().to_string()))
            .await
            .unwrap();
        let base_input = |name: &str, preset: AppPreset, folder: &Path| ScheduleInput {
            name: name.to_string(),
            prompt: "Summarize".to_string(),
            app_preset: preset,
            workspace_path: Some(folder.display().to_string()),
            interval_minutes: 60,
            daily_at: None,
            weekdays_only: false,
            days: Vec::new(),
            allow_web: false,
            accounts: Vec::new(),
            allow_commands: None,
            repeat: true,
            watch_path: None,
            watch_from_now: false,
            next_run_at: None,
        };
        let created = host
            .create_schedule(base_input("Morning brief", AppPreset::General, &ws))
            .await
            .unwrap();
        host.edit_schedule(&created.id, |sched| {
            sched.last_thread_id = Some(thread.id.clone());
            sched.runs.insert(
                0,
                ScheduleRun {
                    id: "run-active".to_string(),
                    thread_id: Some(thread.id.clone()),
                    due_at: Some(now_epoch()),
                    started_at: now_epoch(),
                    finished_at: None,
                    status: ScheduleRunStatus::Running,
                    error: None,
                    summary: None,
                    unanswered: None,
                    late: None,
                    attempts: 1,
                },
            );
            Ok(())
        })
        .await
        .unwrap();
        {
            let mut turns = host.lock_turns();
            let st = turns
                .entry(thread.id.clone())
                .or_insert_with(ThreadRunState::new);
            st.status = "waiting_approval".to_string();
            st.turn_id = Some("turn-active".to_string());
        }

        // Changing folder or mode while active is refused without clearing last_thread_id.
        let err_folder = host
            .update_schedule(
                &created.id,
                base_input("Morning brief", AppPreset::General, &ws2),
            )
            .await
            .unwrap_err();
        assert!(
            err_folder.to_string().contains("active run"),
            "{err_folder}"
        );
        let err_mode = host
            .update_schedule(
                &created.id,
                base_input("Morning brief", AppPreset::Code, &ws),
            )
            .await
            .unwrap_err();
        assert!(err_mode.to_string().contains("active run"), "{err_mode}");
        let stored = host
            .list_schedules()
            .await
            .into_iter()
            .find(|s| s.id == created.id)
            .unwrap();
        assert_eq!(stored.last_thread_id.as_deref(), Some(thread.id.as_str()));

        // Renaming without changing mode/folder/accounts still works and keeps last_thread_id.
        let renamed = host
            .update_schedule(
                &created.id,
                base_input("Renamed brief", AppPreset::General, &ws),
            )
            .await
            .unwrap();
        assert_eq!(renamed.name, "Renamed brief");
        assert_eq!(renamed.last_thread_id.as_deref(), Some(thread.id.as_str()));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
