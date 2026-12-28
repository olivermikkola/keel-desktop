use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

fn shared_http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let built = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(std::time::Duration::from_secs(180))
        .build()?;
    Ok(CLIENT.get_or_init(|| built))
}

/// For a model server on this computer. It answers one request at a time and
/// says nothing to the ones that wait, so silence alone is no failure:
/// [`while_engine_lives`] decides that instead of a time limit.
fn local_http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let built = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .build()?;
    Ok(CLIENT.get_or_init(|| built))
}

fn http_client_for(endpoint: &str) -> Result<&'static reqwest::Client> {
    if crate::runtime::is_loopback_url(endpoint) {
        local_http_client()
    } else {
        shared_http_client()
    }
}

/// How a silent local model server is watched.
#[derive(Clone, Copy)]
struct Patience {
    look_every: Duration,
    /// An engine that hangs may still answer the health check.
    give_up_after: Duration,
}

const PATIENCE: Patience = Patience {
    look_every: Duration::from_secs(20),
    give_up_after: Duration::from_secs(30 * 60),
};

/// Waits for `reply` as long as the local model server is alive. A chat can
/// wait minutes for a Keelbot job, and the other way round. Taking that for a
/// crash would restart the engine and kill the work it is doing.
async fn while_engine_lives<T>(
    endpoint: &str,
    patience: Patience,
    reply: impl std::future::Future<Output = T>,
) -> std::result::Result<T, EndpointUnreachable> {
    if !crate::runtime::is_loopback_url(endpoint) {
        return Ok(reply.await);
    }
    let dead = EndpointUnreachable { is_loopback: true };
    let health = reqwest::Url::parse(endpoint)
        .and_then(|url| url.join("/health"))
        .map_err(|_| dead)?;
    let started = Instant::now();
    let mut no_answer = 0;
    tokio::pin!(reply);
    loop {
        tokio::select! {
            reply = &mut reply => return Ok(reply),
            () = tokio::time::sleep(patience.look_every) => {}
        }
        let alive = async {
            // Any answer will do: other servers do not know this address.
            let ask = local_http_client().ok()?.get(health.clone());
            ask.timeout(Duration::from_secs(10)).send().await.ok()
        };
        tokio::select! {
            reply = &mut reply => return Ok(reply),
            alive = alive => no_answer = if alive.is_some() { 0 } else { no_answer + 1 },
        }
        if no_answer >= 3 || started.elapsed() >= patience.give_up_after {
            return Err(dead);
        }
    }
}

#[derive(Debug)]
pub struct CompletionContextExceeded;

impl std::fmt::Display for CompletionContextExceeded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This request is too large for the model’s context window. Try shortening it or increasing the context size in Models.")
    }
}

impl std::error::Error for CompletionContextExceeded {}

/// The model said that the conversation does not fit, and maybe how long it is.
#[derive(Debug)]
struct PromptTooLong {
    tokens: Option<u64>,
}

impl std::fmt::Display for PromptTooLong {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("This conversation exceeded the model’s context limit. Start a new thread or increase the context window in Settings.")
    }
}

impl std::error::Error for PromptTooLong {}

/// Corrects Keel's guess of a prompt's length with what the model reports.
struct PromptLength {
    context_size: usize,
    tool_tokens: usize,
    /// Real tokens per guessed token. Never below 1, to stay on the safe side.
    ratio: f64,
}

impl PromptLength {
    /// Guessed tokens that the messages may have.
    fn budget(&self) -> usize {
        let room = (self.context_size * 4 / 5) as f64 / self.ratio;
        (room as usize).saturating_sub(self.tool_tokens).max(1024)
    }

    /// Room for the answer after messages of this guessed length.
    fn answer_room(&self, guessed: usize) -> usize {
        let prompt = (guessed + self.tool_tokens) as f64 * self.ratio;
        self.context_size
            .saturating_sub(prompt as usize)
            .clamp(512, 4096)
    }

    fn learn(&mut self, guessed: usize, real: u64) {
        let ratio = real as f64 / (guessed + self.tool_tokens).max(1) as f64;
        self.ratio = ratio.clamp(1.0, 8.0);
    }

    fn was_too_long(&mut self, guessed: usize, real: Option<u64>) {
        let at_least = self.ratio * 1.3;
        if let Some(real) = real {
            self.learn(guessed, real);
        }
        self.ratio = self.ratio.max(at_least).min(8.0);
    }
}

/// Times a prompt that the model refused as too long is shortened and sent again.
const MAX_SHORTER_TRIES: usize = 3;

/// Sends a single non-streaming chat completion request to the active local (or
/// explicitly configured) OpenAI-compatible server and returns the plain text
/// reply with any `<think>...</think>` reasoning block stripped.
pub async fn complete_plain_text(
    base_url: &str,
    model: &str,
    system: &str,
    user: &str,
    max_tokens: usize,
    api_key: Option<&str>,
) -> Result<String> {
    let endpoint = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let client = http_client_for(&endpoint)?;
    let mut payload = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user }
        ],
        "max_tokens": max_tokens.clamp(64, 4096),
        "temperature": 0.6,
        "stream": false,
        // These answers are short. A model that thinks first uses up all of
        // `max_tokens` before it writes a word.
        "chat_template_kwargs": {"enable_thinking": false},
        "reasoning_effort": "none"
    });
    let request = |payload: &Value| {
        let req = client.post(&endpoint).json(payload);
        let req = match api_key.map(str::trim).filter(|key| !key.is_empty()) {
            Some(key) => req.bearer_auth(key),
            None => req,
        };
        while_engine_lives(&endpoint, PATIENCE, req.send())
    };
    let mut resp = request(&payload).await?.map_err(|err| {
        if err.is_connect() {
            anyhow::Error::new(EndpointUnreachable {
                is_loopback: crate::runtime::is_loopback_url(base_url),
            })
        } else {
            anyhow::anyhow!(
                "Could not reach your AI model right now. Check that a model is running in Models."
            )
        }
    })?;
    if matches!(resp.status().as_u16(), 400 | 422) {
        // Strict servers refuse fields they do not know: ask once more without.
        if let Some(fields) = payload.as_object_mut() {
            fields.remove("chat_template_kwargs");
            fields.remove("reasoning_effort");
        }
        if let Ok(Ok(retry)) = request(&payload).await {
            resp = retry;
        }
    }
    if !resp.status().is_success() {
        let status = resp.status();
        if status == reqwest::StatusCode::BAD_REQUEST {
            let error: Value = resp.json().await.unwrap_or(Value::Null);
            if error.pointer("/error/type").and_then(Value::as_str)
                == Some("exceed_context_size_error")
                || error.pointer("/error/code").and_then(Value::as_str)
                    == Some("context_length_exceeded")
            {
                return Err(CompletionContextExceeded.into());
            }
        }
        bail!("Your AI model returned an error (HTTP {status}). Try again or pick another model.");
    }
    let body: Value = resp
        .json()
        .await
        .context("Your AI model returned an unreadable reply.")?;
    let content = body
        .pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let reasoning = body
        .pointer("/choices/0/message/reasoning_content")
        .or_else(|| body.pointer("/choices/0/message/reasoning"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let cut_off = body
        .pointer("/choices/0/finish_reason")
        .and_then(Value::as_str)
        == Some("length");
    if content.trim().is_empty() && cut_off && !reasoning.trim().is_empty() {
        // Unfinished thoughts often repeat the instructions; they are no answer.
        bail!("Your AI model spent all its space thinking and wrote no answer. Try again, or pick another model.");
    }
    let raw = if content.trim().is_empty() {
        reasoning
    } else {
        content
    };
    let stripped = visible_model_reply(raw);
    if stripped.is_empty() {
        bail!("Your AI model returned an empty reply. Try again.");
    }
    Ok(stripped)
}

/// Keeps the answer a small local model actually wrote.
///
/// Some models close a thinking tag after the answer and leave nothing after
/// it. The numbered lines or the three check lines are still the reply.
pub fn visible_model_reply(raw: &str) -> String {
    let raw = raw.trim();
    let text = if let Some((before, after)) = raw.rsplit_once("</think>") {
        let after = after.trim();
        if after.is_empty() {
            before.trim()
        } else {
            after
        }
    } else {
        raw
    };
    text.trim().trim_start_matches("<think>").trim().to_string()
}
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::accounts::{without_risky_links, AccountAccess};
use crate::apps::AppPreset;
use crate::compaction::ChatTurnMessage;
use crate::guard::{
    is_destructive_command, parse_tool_calls_from_text, split_thinking, CircuitBreaker,
    RepeatToolGuard,
};
use crate::mcp::{invoke_mcp_tool, mcp_tools_to_openai_schemas, McpConfigFile, McpToolInfo};
use crate::tools::{
    apply_staged_edit, build_staged_edit, build_staged_edit_on, build_workbook_edit,
    execute_sql_tool, list_workspace_files_for_agent, openai_tool_schemas,
    read_workspace_file_or_draft, run_shell_command, search_workspace_files_in,
    validate_workspace_root, waiting_draft, StagedEdit, StagedEditKind,
};
use crate::web_search::{read_url, search_service, validate_public_url, web_search};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointUnreachable {
    pub is_loopback: bool,
}

/// For a server the user connected. It can run on this computer too, so its
/// address alone does not tell it apart from Keel's own engine.
pub const CONNECTED_AI_UNREACHABLE: &str = "Couldn't reach your connected AI app. Make sure it is running, or switch back to Keel's built-in AI in Models.";

impl std::fmt::Display for EndpointUnreachable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_loopback {
            f.write_str("Your local AI engine stopped responding. Try sending your message again, or pick another model.")
        } else {
            f.write_str("Couldn't reach your connected AI server. Check that it is running, or switch back to Keel's built-in AI in Models.")
        }
    }
}

impl std::error::Error for EndpointUnreachable {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalDecision {
    AllowOnce,
    AllowAlways,
    Deny,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    ThinkingDelta {
        text: String,
    },
    ContentDelta {
        text: String,
    },
    ToolCallStart {
        name: String,
        arguments: Value,
    },
    ToolCallResult {
        name: String,
        result: String,
        is_error: bool,
        #[serde(default)]
        edit_id: Option<String>,
    },
    StagedEditAdded {
        edit: StagedEdit,
    },
    ApprovalRequired {
        id: String,
        tool: String,
        summary: String,
        arguments: Value,
    },
    /// The model replaced its session checklist (`todo_write`). The host keeps
    /// the newest list per thread and forwards it to connected phones.
    PlanUpdated {
        steps: Vec<crate::plan::TodoItem>,
    },
    Compacted {
        note: String,
    },
    SubagentStart {
        label: String,
    },
    SubagentEnd {
        label: String,
    },
    TurnFinished {
        content: String,
        thinking: Option<String>,
        prompt_tokens: u64,
        completion_tokens: u64,
        #[serde(default)]
        context_tokens: u64,
        tokens_per_sec: f64,
        #[serde(default)]
        elapsed_secs: f64,
    },
}

pub struct TurnParams {
    pub base_url: String,
    pub model_name: String,
    pub context_size: usize,
    pub app_preset: AppPreset,
    pub custom_instructions: String,
    pub workspace_root: Option<PathBuf>,
    pub auto_apply_edits: bool,
    pub enable_thinking: bool,
    pub history: Vec<ChatTurnMessage>,
    /// Edits from earlier turns that still wait for review.
    pub waiting_edits: Vec<StagedEdit>,
    pub mcp_config: McpConfigFile,
    pub mcp_tools: Vec<McpToolInfo>,
    pub max_steps: usize,
    /// Optional Bearer token for an explicitly connected remote text provider.
    pub api_key: Option<String>,
    /// Accounts this turn may read. Any account seals the turn: see
    /// [`crate::accounts`].
    pub accounts: AccountAccess,
    /// False when nobody at this computer sent the request: a paired phone.
    pub allow_commands: bool,
}

/// Built-in `run_shell` invokes an unconfined OS shell, so never enable it on
/// macOS where command execution is reserved for the Seatbelt-confined Keel CLI.
pub fn commands_available() -> bool {
    cfg!(not(target_os = "macos")) && crate::harnesses::code_execution_boundary().can_run_commands
}

pub struct TurnOutcome {
    pub content: String,
    pub thinking: Option<String>,
    pub staged_edits: Vec<StagedEdit>,
    pub tool_logs: Vec<crate::sessions::UiToolLog>,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub tokens_per_sec: f64,
    /// Why the turn ended before the model was done, if it did.
    pub unfinished: Option<Unfinished>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unfinished {
    pub reason: String,
    /// Starting over could go better, for example once the network is back.
    pub retry_helps: bool,
}

/// Runs a multi-step local tool-calling agent turn over an OpenAI-compatible SSE endpoint.
///
/// A turn that may read an account gets that account's read tools and nothing
/// else, and its answer is checked for links before anyone sees it.
pub async fn run_agent_turn<E, A, AFut>(
    mut params: TurnParams,
    always_allowed_tools: &mut HashSet<String>,
    mut emit: E,
    ask_approval: A,
) -> Result<TurnOutcome>
where
    E: FnMut(AgentEvent),
    A: FnMut(String, String, String, Value) -> AFut,
    AFut: std::future::Future<Output = ApprovalDecision>,
{
    if params.accounts.is_empty() {
        return run_turn(params, always_allowed_tools, emit, ask_approval).await;
    }
    params.app_preset = AppPreset::Chat;
    params.workspace_root = None;
    params.waiting_edits.clear();
    params.mcp_config = McpConfigFile::default();
    params.mcp_tools.clear();
    let mut outcome = run_turn(
        params,
        &mut HashSet::new(),
        |event| {
            for event in crate::accounts::sealed_events(event) {
                emit(event);
            }
        },
        |_, _, _, _| std::future::ready(ApprovalDecision::Deny),
    )
    .await?;
    outcome.content = without_risky_links(&outcome.content);
    outcome.thinking = outcome.thinking.as_deref().map(without_risky_links);
    if let Some(end) = &mut outcome.unfinished {
        end.reason = without_risky_links(&end.reason);
    }
    Ok(outcome)
}

/// Adds up how long a turn waited for the person to answer a question, because
/// that is not time the AI worked.
#[derive(Clone, Default)]
pub struct WaitClock(Arc<Mutex<Duration>>);

impl WaitClock {
    pub async fn time<T>(self, answer: impl std::future::Future<Output = T>) -> T {
        let asked = Instant::now();
        let result = answer.await;
        let mut total = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *total = total.saturating_add(asked.elapsed());
        result
    }

    pub fn worked_since(&self, start: Instant) -> Duration {
        let waited = *self.0.lock().unwrap_or_else(|e| e.into_inner());
        start.elapsed().saturating_sub(waited)
    }
}

async fn run_turn<E, A, AFut>(
    params: TurnParams,
    always_allowed_tools: &mut HashSet<String>,
    mut emit: E,
    mut ask_approval: A,
) -> Result<TurnOutcome>
where
    E: FnMut(AgentEvent),
    A: FnMut(String, String, String, Value) -> AFut,
    AFut: std::future::Future<Output = ApprovalDecision>,
{
    let validated_ws = match &params.workspace_root {
        _ if params.app_preset == AppPreset::Chat => None,
        Some(p) => Some(validate_workspace_root(p)?),
        None => None,
    };

    let mut messages = Vec::new();
    let system_prompt = build_system_prompt(
        params.app_preset,
        &params.custom_instructions,
        validated_ws.as_deref(),
        params.auto_apply_edits,
        params.enable_thinking,
        &params.accounts,
    );
    messages.push(ChatTurnMessage::text("system", system_prompt));
    let latest_request = params
        .history
        .iter()
        .rev()
        .find(|m| m.role == "user")
        .map(|m| m.content.clone())
        .unwrap_or_default();
    // Code has its own tests to prove a job; elsewhere Keel compares the result
    // with the request.
    let checked_folder = (params.app_preset != AppPreset::Code)
        .then(|| validated_ws.clone())
        .flatten();
    let earlier: String = params
        .history
        .iter()
        .rev()
        .skip(1)
        .map(|m| format!("{}\n", m.content))
        .collect();
    messages.extend(params.history);
    // Local models often answer "there are no files", or make some up, without
    // looking. The names go last, so the prompt before them stays the same.
    if let (Some(root), Some(last)) = (&checked_folder, messages.last_mut()) {
        if last.role == "user" {
            last.content.push_str(&crate::job_check::folder_note(root));
        }
    }

    let mcp_schemas = if params.app_preset == AppPreset::Chat {
        Vec::new()
    } else {
        mcp_tools_to_openai_schemas(&params.mcp_tools)
    };
    let allow_shell = params.allow_commands && commands_available();
    let has_workspace = validated_ws.is_some();
    let base_allowed: Vec<&str> = if params.app_preset == AppPreset::Chat {
        params.app_preset.allowed_tools().to_vec()
    } else if has_workspace {
        params
            .app_preset
            .tools_for_request(&latest_request, &params.model_name)
            .to_vec()
    } else {
        // Without a folder, only tools that do not need workspace paths remain.
        params
            .app_preset
            .allowed_tools()
            .iter()
            .copied()
            .filter(|name| matches!(*name, "run_sql" | "web_search" | "read_url"))
            .collect()
    };
    let filtered: Vec<&str> = base_allowed
        .into_iter()
        .filter(|name| match *name {
            "run_shell" => has_workspace && allow_shell,
            "list_files" | "read_file" | "search_files" | "propose_edit" | "create_file"
            | "edit_workbook" | "delete_file" | "rename_file" => has_workspace,
            "run_sql" | "web_search" | "read_url" => true,
            _ => has_workspace,
        })
        .collect();
    let tool_schemas = if !params.accounts.is_empty() {
        params.accounts.tool_schemas()
    } else if filtered.is_empty() && mcp_schemas.is_empty() {
        Vec::new()
    } else {
        openai_tool_schemas(&filtered, &mcp_schemas)
    };

    let exposed_tools: HashSet<String> = tool_schemas
        .iter()
        .filter_map(|s| s.get("function")?.get("name")?.as_str().map(String::from))
        .collect();

    let mcp_lookup: HashMap<String, McpToolInfo> = params
        .mcp_tools
        .iter()
        .map(|t| (t.full_name.clone(), t.clone()))
        .collect();

    let endpoint = format!("{}/chat/completions", params.base_url.trim_end_matches('/'));
    let client = http_client_for(&endpoint)?;

    let mut repeat_guard = RepeatToolGuard::default();
    let mut breaker = CircuitBreaker::default();
    let mut staged_edits = Vec::new();
    let mut waiting_edits = params.waiting_edits;
    let mut tool_logs = Vec::new();
    let mut total_prompt_tokens = 0u64;
    let mut total_completion_tokens = 0u64;
    let mut writing = WritingTime::default();
    let mut last_step_context_tokens = 0u64;
    let mut total_thinking = String::new();
    let mut final_content = String::new();
    let turn_start = Instant::now();
    let waits = WaitClock::default();
    let mut ask_approval = |id: String, tool: String, summary: String, args: Value| {
        waits.clone().time(ask_approval(id, tool, summary, args))
    };
    let worked_secs = || waits.worked_since(turn_start).as_secs_f64().max(0.01);

    let tool_schema_tokens = if tool_schemas.is_empty() {
        0
    } else {
        serde_json::to_string(&tool_schemas)
            .map(|s| crate::compaction::text_tokens(&s) + 32)
            .unwrap_or(0)
    };
    let mut length = PromptLength {
        context_size: params.context_size,
        tool_tokens: tool_schema_tokens,
        ratio: 1.0,
    };
    let steps = params.max_steps.max(1);
    let mut out_of_steps = true;
    let mut unfinished = None;
    let mut asked_to_fix = false;
    let mut synthetic_users: usize = 0;

    for step in 0..steps {
        let mut shorter_tries = 0;
        let resp = loop {
            let budget = length.budget();
            let preserve_from = current_turn_user_index(&messages, synthetic_users);
            let (compacted, did_compact) = crate::compaction::compact_messages_preserving_from(
                messages,
                budget,
                6,
                preserve_from,
            );
            messages = compacted;
            if did_compact {
                emit(AgentEvent::Compacted {
                    note: "Compacted earlier messages to stay inside context budget.".to_string(),
                });
            }

            let est_prompt = crate::compaction::estimate_tokens(&messages);
            if est_prompt > budget {
                bail!("This request is larger than the selected model’s context. Shorten the message or project instructions, or attach a document so Keel can select excerpts.");
            }

            let reply = stream_completion(
                client,
                &endpoint,
                &params.model_name,
                &messages,
                &tool_schemas,
                true,
                params.enable_thinking,
                length.answer_room(est_prompt),
                params.api_key.as_deref(),
                &mut emit,
            )
            .await;
            match reply {
                Ok(resp) => {
                    if resp.prompt_tokens > 0 {
                        length.learn(est_prompt, resp.prompt_tokens);
                    }
                    break resp;
                }
                Err(error) => match error.downcast_ref::<PromptTooLong>() {
                    Some(refused) if shorter_tries < MAX_SHORTER_TRIES => {
                        shorter_tries += 1;
                        length.was_too_long(est_prompt, refused.tokens);
                    }
                    _ => return Err(error),
                },
            }
        };

        total_prompt_tokens += resp.prompt_tokens;
        total_completion_tokens += resp.completion_tokens;
        writing.add(resp.writing);
        if resp.prompt_tokens > 0 || resp.completion_tokens > 0 {
            last_step_context_tokens = resp.prompt_tokens + resp.completion_tokens;
        }

        let (inline_think, clean_content) = split_thinking(&resp.content);
        let step_thinking = combine_thinking(&resp.reasoning_content, &inline_think);
        if !step_thinking.is_empty() {
            crate::recording::push_paragraph_break(&mut total_thinking);
            total_thinking.push_str(&step_thinking);
        }

        let (tool_calls, visible_text) = if !resp.tool_calls.is_empty() {
            (resp.tool_calls, clean_content)
        } else {
            parse_tool_calls_from_text(&clean_content)
        };

        if tool_calls.is_empty() {
            // Empty after tool use: the closing pass below still writes an answer.
            final_content = if visible_text.trim().is_empty() && !tool_logs.is_empty() {
                visible_text
            } else {
                mark_if_cut(visible_text, resp.cut_off)
            };
            // Only a job that did something is compared: a plain answer, or a
            // question back, is not a job.
            let problems = match &checked_folder {
                Some(root) if !tool_logs.is_empty() && !resp.cut_off => crate::job_check::problems(
                    &latest_request,
                    &earlier,
                    root,
                    &tool_logs,
                    &staged_edits,
                ),
                _ => Vec::new(),
            };
            let unseen = match &checked_folder {
                Some(root) if tool_logs.is_empty() => {
                    crate::job_check::not_looked(&final_content, &latest_request, &earlier, root)
                }
                _ => None,
            };
            if let Some(note) = unseen {
                if !asked_to_fix && step + 1 < steps {
                    asked_to_fix = true;
                    synthetic_users += 1;
                    messages.push(ChatTurnMessage::text("assistant", final_content.clone()));
                    messages.push(ChatTurnMessage::text("user", note));
                    continue;
                }
                final_content = format!(
                    "{}\n\n*Keel: no file was opened for this answer, so what it says about them may be wrong.*",
                    close_code_block(&final_content)
                );
            }
            if !problems.is_empty() && !asked_to_fix && step + 1 < steps {
                asked_to_fix = true;
                synthetic_users += 1;
                messages.push(ChatTurnMessage::text("assistant", final_content.clone()));
                messages.push(ChatTurnMessage::text(
                    "user",
                    format!(
                        "Keel compared the work with the request. {} If that is a mistake, fix it now. Then write the whole answer again. If it is right as it is, repeat the answer and say why in one sentence.",
                        problems.join(" ")
                    ),
                ));
                continue;
            }
            if !problems.is_empty() && !final_content.trim().is_empty() {
                final_content = format!(
                    "{}\n\n*Keel compared this with your request. {}*",
                    close_code_block(&final_content),
                    problems.join(" ")
                );
            }
            out_of_steps = false;
            break;
        }

        let openai_tool_calls: Vec<Value> = tool_calls
            .iter()
            .map(|tc| {
                json!({
                    "id": tc.id,
                    "type": "function",
                    "function": {
                        "name": tc.name,
                        "arguments": tc.arguments.to_string()
                    }
                })
            })
            .collect();

        messages.push(ChatTurnMessage {
            role: "assistant".to_string(),
            content: visible_text,
            reasoning_content: (!step_thinking.is_empty()).then_some(step_thinking),
            tool_call_id: None,
            tool_calls: Some(Value::Array(openai_tool_calls)),
            image_urls: Vec::new(),
        });

        for tc in tool_calls {
            emit(AgentEvent::ToolCallStart {
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
            });

            let repeated_nudge = repeat_guard.record(&tc.name, &tc.arguments);

            let exec = if tc.parse_error.is_some() && resp.cut_off {
                Err(anyhow::anyhow!(
                    "The model ran out of room in the middle of the `{}` step, so nothing was done. It has to be done in smaller parts, for example a shorter file first and the rest added after it.",
                    tc.name
                ))
            } else if let Some(ref parse_err) = tc.parse_error {
                Err(anyhow::anyhow!(
                    "Invalid JSON arguments for tool `{}` ({parse_err}). Retry with a valid JSON object.",
                    tc.name
                ))
            } else if !exposed_tools.contains(&tc.name) {
                Err(anyhow::anyhow!(
                    "Tool `{}` is not available in this mode",
                    tc.name
                ))
            } else if !params.accounts.is_empty() {
                let read = params.accounts.run_tool(&tc.name, &tc.arguments).await;
                read.map(|text| (text, None))
            } else if tc.name == "todo_write" {
                // A plan edit, not a side effect: nothing on disk changes and
                // nothing needs approval. The host keeps the newest list.
                match crate::plan::parse(&tc.arguments) {
                    Ok(steps) => {
                        let text = crate::plan::summary(&steps);
                        emit(AgentEvent::PlanUpdated {
                            steps: steps.clone(),
                        });
                        Ok((text, None))
                    }
                    Err(err) => Err(err),
                }
            } else {
                execute_tool_call(
                    &tc.name,
                    &tc.arguments,
                    validated_ws.as_deref(),
                    &waiting_edits,
                    params.auto_apply_edits,
                    &params.mcp_config,
                    &mcp_lookup,
                    always_allowed_tools,
                    &mut emit,
                    &mut ask_approval,
                )
                .await
            };

            let (result_text, is_error, staged) = match exec {
                Ok((txt, maybe_edit)) => {
                    breaker.record_success();
                    // The tool worked, but the command it ran may have failed.
                    let command_failed = txt
                        .strip_prefix("exit code: ")
                        .is_some_and(|rest| !rest.starts_with("0\n"));
                    (txt, command_failed, maybe_edit)
                }
                Err(e) => {
                    let tripped = breaker.record_failure();
                    let msg = if tripped {
                        format!("Error: {e}\nCircuit breaker tripped after repeated errors; stopping tool loop.")
                    } else {
                        format!("Error: {e}")
                    };
                    (msg, true, None)
                }
            };

            let staged_id = staged.as_ref().map(|e| e.id.clone());
            if let Some(edit) = staged {
                emit(AgentEvent::StagedEditAdded { edit: edit.clone() });
                crate::tools::upsert_staged_edit(&mut waiting_edits, edit.clone());
                crate::tools::upsert_staged_edit(&mut staged_edits, edit);
            }

            emit(AgentEvent::ToolCallResult {
                name: tc.name.clone(),
                result: result_text.clone(),
                is_error,
                edit_id: staged_id.clone(),
            });

            tool_logs.push(crate::sessions::UiToolLog {
                name: tc.name.clone(),
                arguments: tc.arguments.clone(),
                result: Some(result_text.clone()),
                is_error,
                edit_id: staged_id,
            });

            let content = match repeated_nudge {
                Some(nudge) => format!("{result_text}\n\nKeel tool-loop note: {nudge}"),
                None => result_text,
            };
            messages.push(ChatTurnMessage {
                role: "tool".to_string(),
                content,
                reasoning_content: None,
                tool_call_id: Some(tc.id),
                tool_calls: None,
                image_urls: Vec::new(),
            });

            if breaker.is_tripped() {
                let last_problem = tool_logs
                    .last()
                    .and_then(|log| log.result.as_deref())
                    .and_then(|result| result.lines().next())
                    .unwrap_or_default()
                    .trim_start_matches("Error: ")
                    .to_string();
                final_content =
                    "Stopped after repeated tool failures. Check the tool output above."
                        .to_string();
                let secs = worked_secs();
                let tps = writing.tokens_per_sec();
                let thinking = (!total_thinking.is_empty()).then_some(total_thinking);
                emit(AgentEvent::TurnFinished {
                    content: final_content.clone(),
                    thinking: thinking.clone(),
                    prompt_tokens: total_prompt_tokens,
                    completion_tokens: total_completion_tokens,
                    context_tokens: last_step_context_tokens,
                    tokens_per_sec: tps,
                    elapsed_secs: secs,
                });
                return Ok(TurnOutcome {
                    content: final_content,
                    thinking,
                    staged_edits,
                    tool_logs,
                    prompt_tokens: total_prompt_tokens,
                    completion_tokens: total_completion_tokens,
                    tokens_per_sec: tps,
                    unfinished: Some(Unfinished {
                        reason: format!(
                            "It stopped because several steps in a row did not work. The last problem: {last_problem}"
                        ),
                        retry_helps: true,
                    }),
                });
            }
        }
    }
    if out_of_steps {
        unfinished = Some(Unfinished {
            reason: format!("It used all its {steps} steps, so the work may be unfinished."),
            retry_helps: false,
        });
    }

    // If the model exhausted its tool steps without writing a final answer, run one
    // final no-tools synthesis pass so all gathered context produces an actual reply.
    if final_content.trim().is_empty() && !tool_logs.is_empty() {
        synthetic_users += 1;
        messages.push(ChatTurnMessage::text(
            "user",
            if out_of_steps {
                "You have reached the tool step limit for this turn, so you cannot call any more tools. Write your answer now from the information you already gathered above. If part of the task is not done, say plainly what is done and what is still missing."
            } else {
                "Using the information you already gathered above, write your complete, well-structured answer now without calling any more tools."
            },
        ));
        let budget = length.budget();
        let preserve_from = current_turn_user_index(&messages, synthetic_users);
        let (compacted, did_compact) =
            crate::compaction::compact_messages_preserving_from(messages, budget, 6, preserve_from);
        messages = compacted;
        if did_compact {
            emit(AgentEvent::Compacted {
                note: "Compacted earlier messages to prepare the final summary.".to_string(),
            });
        }
        let est_prompt = crate::compaction::estimate_tokens(&messages);
        if est_prompt <= budget {
            let closing = stream_completion(
                client,
                &endpoint,
                &params.model_name,
                &messages,
                &tool_schemas,
                false,
                params.enable_thinking,
                length.answer_room(est_prompt),
                params.api_key.as_deref(),
                &mut emit,
            )
            .await;
            if let Err(error) = &closing {
                unfinished = Some(Unfinished {
                    reason: format!("The final answer could not be written. {error}"),
                    retry_helps: true,
                });
            }
            if let Ok(resp) = closing {
                total_prompt_tokens += resp.prompt_tokens;
                total_completion_tokens += resp.completion_tokens;
                writing.add(resp.writing);
                if resp.prompt_tokens > 0 || resp.completion_tokens > 0 {
                    last_step_context_tokens = resp.prompt_tokens + resp.completion_tokens;
                }
                let (inline_think, clean_content) = split_thinking(&resp.content);
                let step_thinking = combine_thinking(&resp.reasoning_content, &inline_think);
                if !step_thinking.is_empty() {
                    crate::recording::push_paragraph_break(&mut total_thinking);
                    total_thinking.push_str(&step_thinking);
                }
                if !clean_content.trim().is_empty() {
                    final_content = mark_if_cut(clean_content, resp.cut_off);
                }
            }
        }
    }

    if final_content.trim().is_empty() {
        final_content = match &unfinished {
            Some(end) => format!("There is no answer. {} The steps and any proposed edits above are kept. Write \u{201c}continue\u{201d} to go on.", end.reason),
            None => "The model did not write an answer. The steps and any proposed edits above are kept. Write \u{201c}continue\u{201d} to go on.".into(),
        };
    } else if out_of_steps {
        final_content = format!(
            "{}\n\n*Keel stopped after {steps} steps, so this may be unfinished. Write \u{201c}continue\u{201d} to go on.*",
            close_code_block(&final_content)
        );
    }
    let secs = worked_secs();
    let tps = writing.tokens_per_sec();
    let thinking = (!total_thinking.is_empty()).then_some(total_thinking);

    emit(AgentEvent::TurnFinished {
        content: final_content.clone(),
        thinking: thinking.clone(),
        prompt_tokens: total_prompt_tokens,
        completion_tokens: total_completion_tokens,
        context_tokens: last_step_context_tokens,
        tokens_per_sec: tps,
        elapsed_secs: secs,
    });

    Ok(TurnOutcome {
        content: final_content,
        thinking,
        staged_edits,
        tool_logs,
        prompt_tokens: total_prompt_tokens,
        completion_tokens: total_completion_tokens,
        tokens_per_sec: tps,
        unfinished,
    })
}

#[allow(clippy::too_many_arguments)]
async fn execute_tool_call<E, A, AFut>(
    name: &str,
    args: &Value,
    workspace: Option<&std::path::Path>,
    waiting: &[StagedEdit],
    auto_apply: bool,
    mcp_config: &McpConfigFile,
    mcp_lookup: &HashMap<String, McpToolInfo>,
    always_allowed: &mut HashSet<String>,
    emit: &mut E,
    ask_approval: &mut A,
) -> Result<(String, Option<StagedEdit>)>
where
    E: FnMut(AgentEvent),
    A: FnMut(String, String, String, Value) -> AFut,
    AFut: std::future::Future<Output = ApprovalDecision>,
{
    match name {
        "list_files" => {
            let root = workspace.context("No workspace folder is selected")?;
            let sub = args.get("path").and_then(|v| v.as_str());
            let max_depth = args
                .get("max_depth")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            Ok((list_workspace_files_for_agent(root, sub, max_depth)?, None))
        }
        "read_file" => {
            let root = workspace.context("No workspace folder is selected")?;
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .context("Missing `path` argument")?;
            let start = args
                .get("start_line")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            let end = args
                .get("end_line")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            let draft = waiting_draft(root, waiting, path);
            Ok((
                read_workspace_file_or_draft(root, path, draft, start, end)?,
                None,
            ))
        }
        "search_files" => {
            let root = workspace.context("No workspace folder is selected")?;
            let pattern = args
                .get("pattern")
                .and_then(|v| v.as_str())
                .context("Missing `pattern` argument")?;
            let sub = args.get("path").and_then(|v| v.as_str());
            Ok((search_workspace_files_in(root, pattern, sub)?, None))
        }
        "propose_edit" => {
            let root = workspace.context("No workspace folder is selected")?;
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .context("Missing `path`")?;
            let target = args.get("target").and_then(|v| v.as_str());
            let replacement = args.get("replacement").and_then(|v| v.as_str());
            let mut edit = build_staged_edit_on(
                root,
                waiting_draft(root, waiting, path),
                StagedEditKind::Edit,
                path,
                target,
                replacement,
                None,
            )?;
            if auto_apply {
                apply_staged_edit(root, &mut edit)?;
                Ok((format!("Applied edit to {path}."), Some(edit)))
            } else {
                Ok((
                    format!("Staged edit for {path} (awaiting user review)."),
                    Some(edit),
                ))
            }
        }
        "create_file" => {
            let root = workspace.context("No workspace folder is selected")?;
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .context("Missing `path`")?;
            let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let mut edit = build_staged_edit_on(
                root,
                waiting_draft(root, waiting, path),
                StagedEditKind::Create,
                path,
                None,
                Some(content),
                None,
            )?;
            if auto_apply {
                apply_staged_edit(root, &mut edit)?;
                Ok((format!("Created/updated {path}."), Some(edit)))
            } else {
                Ok((
                    format!("Staged new file {path} (awaiting user review)."),
                    Some(edit),
                ))
            }
        }
        "edit_workbook" => {
            let root = workspace.context("No workspace folder is selected")?;
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .context("Missing `path`")?;
            let (mut edit, note) =
                build_workbook_edit(root, waiting_draft(root, waiting, path), path, args)?;
            if auto_apply {
                apply_staged_edit(root, &mut edit)?;
                Ok((format!("Changed {path}. {note}"), Some(edit)))
            } else {
                Ok((
                    format!("Staged changes to {path} (awaiting user review). {note}"),
                    Some(edit),
                ))
            }
        }
        "delete_file" => {
            let root = workspace.context("No workspace folder is selected")?;
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .context("Missing `path`")?;
            let mut edit = build_staged_edit(root, StagedEditKind::Delete, path, None, None, None)?;
            if auto_apply {
                apply_staged_edit(root, &mut edit)?;
                Ok((format!("Deleted {path}."), Some(edit)))
            } else {
                Ok((
                    format!("Staged deletion of {path} (awaiting user review)."),
                    Some(edit),
                ))
            }
        }
        "rename_file" => {
            let root = workspace.context("No workspace folder is selected")?;
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .context("Missing `path`")?;
            let new_path = args
                .get("new_path")
                .and_then(|v| v.as_str())
                .context("Missing `new_path`")?;
            let mut edit = build_staged_edit(
                root,
                StagedEditKind::Rename,
                path,
                None,
                None,
                Some(new_path),
            )?;
            if auto_apply {
                apply_staged_edit(root, &mut edit)?;
                Ok((format!("Renamed {path} -> {new_path}."), Some(edit)))
            } else {
                Ok((
                    format!("Staged rename {path} -> {new_path} (awaiting user review)."),
                    Some(edit),
                ))
            }
        }
        "run_sql" => {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .context("Missing `query`")?;
            Ok((execute_sql_tool(workspace, query)?, None))
        }
        "run_shell" => {
            let root = workspace.context("No workspace folder is selected")?;
            let command = args
                .get("command")
                .and_then(|v| v.as_str())
                .context("Missing `command`")?;

            if let Some(reason) = is_destructive_command(command) {
                bail!("Blocked destructive shell command `{command}`: {reason}");
            }

            if !always_allowed.contains("run_shell") {
                let req_id = uuid::Uuid::new_v4().to_string();
                let summary = format!("Run shell command: `{command}`");
                emit(AgentEvent::ApprovalRequired {
                    id: req_id.clone(),
                    tool: "run_shell".to_string(),
                    summary: summary.clone(),
                    arguments: args.clone(),
                });
                match ask_approval(req_id, "run_shell".to_string(), summary, args.clone()).await {
                    ApprovalDecision::AllowOnce => {}
                    ApprovalDecision::AllowAlways => {
                        always_allowed.insert("run_shell".to_string());
                    }
                    ApprovalDecision::Deny => {
                        bail!("User denied shell command `{command}`");
                    }
                }
            }
            Ok((run_shell_command(root, command).await?, None))
        }
        "web_search" => {
            let query = args
                .get("query")
                .and_then(|v| v.as_str())
                .context("Missing `query`")?;
            let data_dir = crate::sessions::default_data_dir();
            let service = search_service(&data_dir)?;
            if !always_allowed.contains("web_search") {
                let req_id = uuid::Uuid::new_v4().to_string();
                let summary = format!(
                    "Search the web for: `{query}`. The search goes to {}.",
                    service.destination()
                );
                emit(AgentEvent::ApprovalRequired {
                    id: req_id.clone(),
                    tool: "web_search".to_string(),
                    summary: summary.clone(),
                    arguments: args.clone(),
                });
                match ask_approval(req_id, "web_search".to_string(), summary, args.clone()).await {
                    ApprovalDecision::AllowOnce => {}
                    ApprovalDecision::AllowAlways => {
                        always_allowed.insert("web_search".to_string());
                    }
                    ApprovalDecision::Deny => {
                        bail!("User denied web search for `{query}`");
                    }
                }
            }
            Ok((web_search(&data_dir, service, query).await?, None))
        }
        "read_url" => {
            let raw_url = args
                .get("url")
                .and_then(|v| v.as_str())
                .context("Missing `url`")?;
            let validated = validate_public_url(raw_url)?;
            let url_str = validated.to_string();
            if !always_allowed.contains("read_url") {
                let req_id = uuid::Uuid::new_v4().to_string();
                let summary = format!("Read web page: `{url_str}`");
                emit(AgentEvent::ApprovalRequired {
                    id: req_id.clone(),
                    tool: "read_url".to_string(),
                    summary: summary.clone(),
                    arguments: args.clone(),
                });
                match ask_approval(req_id, "read_url".to_string(), summary, args.clone()).await {
                    ApprovalDecision::AllowOnce => {}
                    ApprovalDecision::AllowAlways => {
                        always_allowed.insert("read_url".to_string());
                    }
                    ApprovalDecision::Deny => {
                        bail!("User denied reading `{url_str}`");
                    }
                }
            }
            Ok((read_url(&url_str).await?, None))
        }
        "create_short_video" => {
            let root = workspace.context("No workspace folder is selected")?;
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .context("Missing `path`")?;
            crate::tools::ensure_not_mcp_config(root, path)?;
            if let Some(stem) = path
                .trim()
                .strip_suffix(".mp4")
                .or_else(|| path.trim().strip_suffix(".MP4"))
            {
                crate::tools::ensure_not_mcp_config(root, &format!("{stem}.json"))?;
                crate::tools::ensure_not_mcp_config(root, &format!("{stem}.storyboard.md"))?;
            }
            let scenes = args
                .get("scenes")
                .and_then(|v| v.as_str())
                .context("Missing `scenes`")?;
            if !always_allowed.contains("create_short_video") {
                let req_id = uuid::Uuid::new_v4().to_string();
                let summary = format!("Render short video to `{path}`");
                emit(AgentEvent::ApprovalRequired {
                    id: req_id.clone(),
                    tool: "create_short_video".to_string(),
                    summary: summary.clone(),
                    arguments: args.clone(),
                });
                match ask_approval(
                    req_id,
                    "create_short_video".to_string(),
                    summary,
                    args.clone(),
                )
                .await
                {
                    ApprovalDecision::AllowOnce => {}
                    ApprovalDecision::AllowAlways => {
                        always_allowed.insert("create_short_video".to_string());
                    }
                    ApprovalDecision::Deny => {
                        bail!("User denied rendering short video `{path}`");
                    }
                }
            }
            let req = crate::video::VideoRequest {
                path: path.to_string(),
                scenes: scenes.to_string(),
                aspect_ratio: args
                    .get("aspect_ratio")
                    .and_then(|v| v.as_str())
                    .map(String::from),
                title: args.get("title").and_then(|v| v.as_str()).map(String::from),
                voice: args.get("voice").and_then(|v| v.as_str()).map(String::from),
                use_tts: true,
                allow_silent_fallback: true,
                music_path: args
                    .get("music_path")
                    .and_then(|v| v.as_str())
                    .map(String::from),
            };
            let data_dir = crate::sessions::default_data_dir();
            let rendered = crate::video::render_short_video(root, &data_dir, &req).await?;
            let audio_label = if rendered.used_tts {
                "local neural TTS"
            } else {
                "timed silent preview (configure audio.cpp or Piper in Settings for voiceover)"
            };
            Ok((
                format!(
                    "Saved {} ({}×{}, {} scenes, ~{:.1}s, {}). Storyboard: {}",
                    rendered.artifact_path,
                    rendered.plan.width,
                    rendered.plan.height,
                    rendered.plan.clips.len(),
                    rendered.plan.total_seconds,
                    audio_label,
                    rendered.storyboard_path
                ),
                None,
            ))
        }
        other => {
            let info = mcp_lookup
                .get(other)
                .with_context(|| format!("Unknown tool `{other}`"))?;
            // A connector calling its own tool harmless is not proof, so ask anyway.
            if !always_allowed.contains(other) {
                let req_id = uuid::Uuid::new_v4().to_string();
                let summary = format!("Use {} from the {} connector", info.name, info.server);
                emit(AgentEvent::ApprovalRequired {
                    id: req_id.clone(),
                    tool: other.to_string(),
                    summary: summary.clone(),
                    arguments: args.clone(),
                });
                match ask_approval(req_id, other.to_string(), summary, args.clone()).await {
                    ApprovalDecision::AllowOnce => {}
                    ApprovalDecision::AllowAlways => {
                        always_allowed.insert(other.to_string());
                    }
                    ApprovalDecision::Deny => {
                        bail!("User denied MCP tool `{other}`");
                    }
                }
            }
            let out = invoke_mcp_tool(
                mcp_config,
                workspace,
                &info.server,
                &info.name,
                args.clone(),
            )
            .await?;
            Ok((out, None))
        }
    }
}

/// How long the model itself wrote, as its server reports it. Reading the prompt,
/// tools, and waiting for an answer from the user are not part of it.
#[derive(Default, Clone, Copy)]
struct WritingTime {
    tokens: u64,
    millis: f64,
}

impl WritingTime {
    /// llama.cpp sends `timings`, FastFlowLM a speed in `usage`; many servers send neither.
    fn reported(event: &Value) -> Option<Self> {
        let number = |path: &str| event.pointer(path).and_then(Value::as_f64);
        let (tokens, millis) = match (
            number("/timings/predicted_n"),
            number("/timings/predicted_ms"),
        ) {
            (Some(tokens), Some(millis)) => (tokens, millis),
            _ => {
                let tokens = number("/usage/completion_tokens")?;
                (
                    tokens,
                    tokens * 1000.0 / number("/usage/decoding_speed_tps")?,
                )
            }
        };
        // The first token comes with reading the prompt, so one token alone has no speed.
        (tokens >= 2.0 && millis.is_finite() && millis > 0.0).then_some(Self {
            tokens: tokens as u64,
            millis,
        })
    }

    fn add(&mut self, more: Self) {
        self.tokens += more.tokens;
        self.millis += more.millis;
    }

    /// 0 when no server reported a time.
    fn tokens_per_sec(&self) -> f64 {
        if self.millis > 0.0 {
            self.tokens as f64 * 1000.0 / self.millis
        } else {
            0.0
        }
    }
}

struct StreamedCompletion {
    content: String,
    reasoning_content: String,
    tool_calls: Vec<crate::guard::ParsedToolCall>,
    prompt_tokens: u64,
    completion_tokens: u64,
    writing: WritingTime,
    /// The reply hit the length limit instead of ending by itself.
    cut_off: bool,
}

#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

fn api_messages(messages: &[ChatTurnMessage], include_images: bool) -> Vec<Value> {
    messages
        .iter()
        .map(|message| {
            if include_images {
                message.to_api_value()
            } else {
                let mut stripped = message.clone();
                stripped.strip_images();
                stripped.to_api_value()
            }
        })
        .collect()
}

fn current_turn_user_index(messages: &[ChatTurnMessage], synthetic_users: usize) -> usize {
    let target = synthetic_users + 1;
    let mut seen = 0usize;
    for (idx, message) in messages.iter().enumerate().rev() {
        if message.role == "user" {
            seen += 1;
            if seen == target {
                return idx.max(1);
            }
        }
    }
    1
}

fn context_overflow_error(err_body: &str) -> Option<PromptTooLong> {
    let lower = err_body.to_ascii_lowercase();
    if lower.contains("exceed") && (lower.contains("context") || lower.contains("token"))
        || lower.contains("n_ctx")
    {
        let tokens = serde_json::from_str::<Value>(err_body)
            .ok()
            .and_then(|body| body.pointer("/error/n_prompt_tokens")?.as_u64());
        return Some(PromptTooLong { tokens });
    }
    None
}

fn strip_vendor_kwargs(body: &mut Value) {
    if let Some(obj) = body.as_object_mut() {
        obj.remove("chat_template_kwargs");
        obj.remove("stream_options");
        obj.remove("reasoning_effort");
        obj.remove("thinking_budget_tokens");
        obj.remove("reasoning_budget_message");
    }
}

fn is_unsupported_image_error(err_body: &str) -> bool {
    let lower = err_body.to_ascii_lowercase();
    lower.contains("image input is not supported") || lower.contains("mmproj")
}

#[allow(clippy::too_many_arguments)]
async fn stream_completion<E>(
    client: &reqwest::Client,
    endpoint: &str,
    model: &str,
    messages: &[ChatTurnMessage],
    tools: &[Value],
    allow_tool_use: bool,
    enable_thinking: bool,
    max_tokens: usize,
    api_key: Option<&str>,
    emit: &mut E,
) -> Result<StreamedCompletion>
where
    E: FnMut(AgentEvent),
{
    let had_images = messages.iter().any(ChatTurnMessage::has_images);
    let mut body = json!({
        "model": model,
        "messages": api_messages(messages, true),
        "stream": true,
        "stream_options": { "include_usage": true },
        "chat_template_kwargs": { "enable_thinking": enable_thinking },
        "temperature": 0.5,
        "max_tokens": max_tokens
    });
    if !enable_thinking {
        body["reasoning_effort"] = json!("none");
    } else if crate::runtime::is_loopback_url(endpoint) {
        // Local models can think for many minutes before they act or answer.
        // llama.cpp closes the thought at this many tokens and the model goes
        // on; cloud APIs may reject the unknown field, so local only.
        body["thinking_budget_tokens"] = json!(THINKING_BUDGET_TOKENS);
        body["reasoning_budget_message"] = json!("\n\nI have thought enough. Now I act on it.\n");
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools.to_vec());
        body["tool_choice"] = json!(if allow_tool_use { "auto" } else { "none" });
    }

    let auth = crate::remote::bearer_authorization(api_key);
    let authenticated = |request: reqwest::RequestBuilder| -> reqwest::RequestBuilder {
        match &auth {
            Some(header) => request.header(reqwest::header::AUTHORIZATION, header),
            None => request,
        }
    };

    let unreachable = || {
        anyhow::Error::new(EndpointUnreachable {
            is_loopback: crate::runtime::is_loopback_url(endpoint),
        })
    };
    let send = authenticated(client.post(endpoint).json(&body)).send();
    let resp = while_engine_lives(endpoint, PATIENCE, send)
        .await?
        .map_err(|_| unreachable())?;
    let mut status = resp.status();
    let (mut ok_resp, mut err_body) = if status.is_success() {
        (Some(resp), String::new())
    } else {
        (None, resp.text().await.unwrap_or_default())
    };

    if ok_resp.is_none() {
        if let Some(overflow) = context_overflow_error(&err_body) {
            return Err(overflow.into());
        }
    }

    if matches!(status.as_u16(), 400 | 422) {
        // Retry once without vendor-specific kwargs for strict OpenAI-compatible servers.
        let mut compat_body = body.clone();
        strip_vendor_kwargs(&mut compat_body);
        let send = authenticated(client.post(endpoint).json(&compat_body)).send();
        if let Ok(Ok(retry_resp)) = while_engine_lives(endpoint, PATIENCE, send).await {
            status = retry_resp.status();
            if status.is_success() {
                ok_resp = Some(retry_resp);
                err_body.clear();
            } else {
                err_body = retry_resp.text().await.unwrap_or_default();
                if let Some(overflow) = context_overflow_error(&err_body) {
                    return Err(overflow.into());
                }
            }
        }
    }

    // Text-only local models may reject multimodal content (400/422, or HTTP 500
    // on llama-server without --mmproj); fall back to extracted text alone.
    let retry_text_only = ok_resp.is_none()
        && had_images
        && (matches!(status.as_u16(), 400 | 422)
            || (status.as_u16() == 500
                && crate::runtime::is_loopback_url(endpoint)
                && is_unsupported_image_error(&err_body)));
    if retry_text_only {
        let mut text_only = body.clone();
        if let Some(obj) = text_only.as_object_mut() {
            obj.insert(
                "messages".into(),
                Value::Array(api_messages(messages, false)),
            );
        }
        strip_vendor_kwargs(&mut text_only);
        let send = authenticated(client.post(endpoint).json(&text_only)).send();
        if let Ok(Ok(retry_resp)) = while_engine_lives(endpoint, PATIENCE, send).await {
            status = retry_resp.status();
            if status.is_success() {
                ok_resp = Some(retry_resp);
                err_body.clear();
            } else {
                err_body = retry_resp.text().await.unwrap_or_default();
            }
        }
    }

    let resp = match ok_resp {
        Some(resp) => resp,
        None => {
            if let Some(overflow) = context_overflow_error(&err_body) {
                return Err(overflow.into());
            }
            if let Ok(parsed) = serde_json::from_str::<Value>(&err_body) {
                if let Some(msg) = parsed
                    .get("error")
                    .and_then(|e| e.get("message").or(Some(e)))
                    .and_then(|m| m.as_str())
                    .filter(|m| !m.trim().is_empty())
                {
                    let snippet: String = msg.trim().chars().take(240).collect();
                    bail!("Your AI returned an error ({status}): {snippet}");
                }
            }
            bail!(
                "Your AI ran into an error ({status}) while replying. Try again, or switch to a different model."
            );
        }
    };

    let mut content = String::new();
    let mut reasoning_content = String::new();
    let mut partial_calls: HashMap<usize, PartialToolCall> = HashMap::new();
    let mut prompt_tokens = 0u64;
    let mut completion_tokens = 0u64;
    let mut writing = WritingTime::default();

    let mut decoder = crate::streaming::SseLines::default();
    let mut router = crate::streaming::TextRouter::default();
    let mut stream = resp.bytes_stream();
    let mut received = false;
    let mut finished = false;
    let mut cut_off = false;

    loop {
        let next = while_engine_lives(endpoint, PATIENCE, stream.next()).await?;
        let data_lines = match next {
            Some(chunk) => decoder.push(&chunk.map_err(|_| unreachable())?)?,
            None => {
                finished = true;
                decoder.finish()?
            }
        };
        for data in data_lines {
            if data == "[DONE]" {
                finished = true;
                continue;
            }
            let val: Value = serde_json::from_str(&data)
                .context("Received an unexpected reply from your AI. Try again.")?;
            if let Some(error) = val.get("error") {
                let message = error
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("Something went wrong while replying.");
                bail!("Your AI reported an error: {message}");
            }
            received = true;

            if let Some(usage) = val.get("usage") {
                if let Some(p) = usage.get("prompt_tokens").and_then(|v| v.as_u64()) {
                    prompt_tokens = p;
                }
                if let Some(c) = usage.get("completion_tokens").and_then(|v| v.as_u64()) {
                    completion_tokens = c;
                }
            }
            if let Some(reported) = WritingTime::reported(&val) {
                writing = reported;
            }

            let Some(choice) = val
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|a| a.first())
            else {
                continue;
            };
            cut_off |= choice.get("finish_reason").and_then(Value::as_str) == Some("length");
            let Some(delta) = choice.get("delta") else {
                continue;
            };

            if let Some(r) = delta.get("reasoning_content").and_then(|v| v.as_str()) {
                reasoning_content.push_str(r);
                emit(AgentEvent::ThinkingDelta {
                    text: r.to_string(),
                });
            }

            if let Some(c) = delta.get("content").and_then(|v| v.as_str()) {
                content.push_str(c);
                for (thinking, text) in router.push(c) {
                    if thinking {
                        emit(AgentEvent::ThinkingDelta { text });
                    } else {
                        emit(AgentEvent::ContentDelta { text });
                    }
                }
            }

            if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                for tc in tcs {
                    let idx = tc.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    let entry = partial_calls.entry(idx).or_default();
                    if let Some(id) = tc.get("id").and_then(|v| v.as_str()) {
                        entry.id = id.to_string();
                    }
                    if let Some(func) = tc.get("function") {
                        if let Some(n) = func.get("name").and_then(|v| v.as_str()) {
                            entry.name.push_str(n);
                        }
                        if let Some(a) = func.get("arguments").and_then(|v| v.as_str()) {
                            entry.arguments.push_str(a);
                        }
                    }
                }
            }
        }
        if finished {
            break;
        }
    }
    for (thinking, text) in router.finish() {
        if thinking {
            emit(AgentEvent::ThinkingDelta { text });
        } else {
            emit(AgentEvent::ContentDelta { text });
        }
    }
    if !received {
        bail!("Your AI didn't return a reply. Try sending your message again.");
    }

    let mut ordered_indices: Vec<usize> = partial_calls.keys().copied().collect();
    ordered_indices.sort_unstable();
    let tool_calls = ordered_indices
        .into_iter()
        .filter_map(|idx| {
            let pc = partial_calls.remove(&idx)?;
            if pc.name.trim().is_empty() {
                return None;
            }
            let trimmed_args = pc.arguments.trim();
            let (args, parse_error) = if trimmed_args.is_empty() && cut_off {
                (json!({}), Some("cut off".to_string()))
            } else if trimmed_args.is_empty() {
                (json!({}), None)
            } else {
                match serde_json::from_str::<Value>(trimmed_args) {
                    Ok(v) => (v, None),
                    Err(e) => (json!({}), Some(e.to_string())),
                }
            };
            Some(crate::guard::ParsedToolCall {
                id: if pc.id.is_empty() {
                    format!("call-{idx}")
                } else {
                    pc.id
                },
                name: pc.name,
                arguments: args,
                parse_error,
            })
        })
        .collect();

    if completion_tokens == 0 {
        completion_tokens = ((content.len() + reasoning_content.len()) / 4).max(1) as u64;
    }

    Ok(StreamedCompletion {
        content,
        reasoning_content,
        tool_calls,
        prompt_tokens,
        completion_tokens,
        writing,
        cut_off,
    })
}

/// Closes an open code block, or a note after the text would end up inside it.
fn close_code_block(text: &str) -> String {
    let text = text.trim_end();
    let fences = text
        .lines()
        .filter(|l| l.trim_start().starts_with("```"))
        .count();
    format!("{text}{}", if fences % 2 == 1 { "\n```" } else { "" })
}

/// Tells the person that a reply is incomplete; without this it just stops mid-sentence.
fn mark_if_cut(text: String, cut_off: bool) -> String {
    if !cut_off {
        text
    } else if text.trim().is_empty() {
        "The model used all its space thinking and wrote no answer. Ask for a smaller step, or turn Thinking off.".into()
    } else {
        let text = close_code_block(&text);
        format!("{text}\n\n*This reply hit the length limit and stops here. Write \u{201c}continue\u{201d} to get the rest.*")
    }
}

fn combine_thinking(reasoning_field: &str, inline_think: &str) -> String {
    match (reasoning_field.trim(), inline_think.trim()) {
        ("", "") => String::new(),
        (a, "") => a.to_string(),
        ("", b) => b.to_string(),
        (a, b) => format!("{a}\n{b}"),
    }
}

/// Cap on hidden reasoning per reply when thinking is on (local models only).
/// Measured 2026-12-11 with Keel Code + Bonsai 2.5 27B on Keel Arena: unlimited
/// thinking spent 12+ minutes before acting on hard tasks and timed out.
const THINKING_BUDGET_TOKENS: u32 = 1024;

fn build_system_prompt(
    preset: AppPreset,
    custom_instructions: &str,
    workspace: Option<&std::path::Path>,
    auto_apply: bool,
    enable_thinking: bool,
    accounts: &AccountAccess,
) -> String {
    let mut parts = vec![preset.instructions().to_string()];

    if !accounts.is_empty() {
        parts.push(accounts.prompt_note());
    } else if preset == AppPreset::Chat {
        parts.push(
            "Chat tools: `web_search` and `read_url` only (user must approve). No workspace file or shell tools."
                .to_string(),
        );
    } else if let Some(ws) = workspace {
        let mode_note = if auto_apply {
            "File edits you make apply immediately to the workspace."
        } else {
            "File edits (`propose_edit`, `create_file`, `delete_file`, `rename_file`) are staged for user diff review."
        };
        parts.push(format!("Workspace root: `{}`. All tool paths must be relative to this folder; never pass absolute paths. {mode_note}", ws.display()));
    } else {
        parts.push(
            "This chat has no folder, so there are no files to read or change. Answer directly \
             (you can still run SQL via `run_sql`). Don't list your capabilities or ask the user \
             to set anything up; if the request really needs files, say in one short sentence \
             that this chat has no folder."
                .to_string(),
        );
    }

    if !enable_thinking {
        parts.push(
            "Keep reasoning concise and answer directly without long chain-of-thought.".to_string(),
        );
    }

    if !custom_instructions.trim().is_empty() {
        parts.push(format!(
            "User standing instructions:\n{}",
            custom_instructions.trim()
        ));
    }

    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_reply_keeps_an_answer_closed_by_a_think_tag() {
        let buried = "<think>\n1. Harbor morning | Boats wait for the tide.\n</think>";
        assert_eq!(
            visible_model_reply(buried),
            "1. Harbor morning | Boats wait for the tide."
        );
        let after = "draft</think>\nANSWER: Yes\nCONFIDENCE: 100%\nEVIDENCE: Amount due: $42.00";
        assert!(visible_model_reply(after).starts_with("ANSWER: Yes"));
        assert!(visible_model_reply("   ").is_empty());
    }

    #[tokio::test]
    async fn a_connector_that_calls_itself_harmless_still_asks() {
        let info = McpToolInfo {
            server: "notes".into(),
            name: "find".into(),
            full_name: "mcp__notes__find".into(),
            description: String::new(),
            input_schema: json!({}),
            read_only: true,
        };
        let lookup = HashMap::from([(info.full_name.clone(), info)]);
        let mut asked = Vec::new();
        let result = execute_tool_call(
            "mcp__notes__find",
            &json!({}),
            None,
            &[],
            false,
            &McpConfigFile::default(),
            &lookup,
            &mut HashSet::new(),
            &mut |_| {},
            &mut |_, tool, _, _| {
                asked.push(tool);
                async { ApprovalDecision::Deny }
            },
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("denied"));
        assert_eq!(asked, ["mcp__notes__find"]);
    }

    #[tokio::test]
    async fn unreachable_loopback_error_never_leaks_http_endpoint_details() {
        // Taken but not listening. A freed port could go to another test's server.
        let closed = tokio::net::TcpSocket::new_v4().unwrap();
        closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let port = closed.local_addr().unwrap().port();
        let params = TurnParams {
            base_url: format!("http://127.0.0.1:{port}/v1"),
            model_name: "bonsai-4b".into(),
            context_size: 4096,
            app_preset: AppPreset::Chat,
            custom_instructions: String::new(),
            workspace_root: None,
            auto_apply_edits: false,
            enable_thinking: false,
            history: vec![ChatTurnMessage::text("user", "Hello")],
            waiting_edits: vec![],
            mcp_config: McpConfigFile::default(),
            mcp_tools: vec![],
            max_steps: 1,
            api_key: None,
            accounts: Default::default(),
            allow_commands: true,
        };
        let mut allowed = HashSet::new();
        let err = run_agent_turn(
            params,
            &mut allowed,
            |_| {},
            |_, _, _, _| async { ApprovalDecision::Deny },
        )
        .await
        .err()
        .expect("unreachable port should fail");

        let typed = err
            .downcast_ref::<EndpointUnreachable>()
            .expect("error should be typed as EndpointUnreachable");
        assert!(typed.is_loopback);

        let message = err.to_string();
        for forbidden in ["http://", "127.0.0.1", "/v1/chat/completions", "endpoint"] {
            assert!(
                !message.to_lowercase().contains(forbidden),
                "unexpected technical detail `{forbidden}` in: {message}"
            );
        }
    }

    #[tokio::test]
    async fn a_busy_engine_is_waited_for_and_a_dead_one_is_not() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let health = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = [0u8; 512];
                let read = socket.read(&mut request).await.unwrap_or(0);
                assert!(request[..read].starts_with(b"GET /health "));
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 503 Busy\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                    .await;
            }
        });
        let patience = Patience {
            look_every: Duration::from_millis(20),
            give_up_after: Duration::from_secs(20),
        };
        // Far longer than three missed looks.
        let slow = async {
            tokio::time::sleep(Duration::from_millis(400)).await;
            "answer"
        };
        let answer = while_engine_lives(&endpoint, patience, slow).await;
        assert_eq!(answer, Ok("answer"));

        let hung = Patience {
            give_up_after: Duration::from_millis(200),
            ..patience
        };
        let never = std::future::pending::<()>;
        assert!(while_engine_lives(&endpoint, hung, never()).await.is_err());

        health.abort();
        let _ = health.await;
        let started = Instant::now();
        let dead = while_engine_lives(&endpoint, patience, never()).await;
        assert_eq!(dead, Err(EndpointUnreachable { is_loopback: true }));
        assert!(started.elapsed() < patience.give_up_after);
    }

    /// Serves one streamed chat reply and hands back the request it got.
    async fn answer_once(reply: &'static str) -> (u16, tokio::task::JoinHandle<Value>) {
        let (port, server) = answer_each(vec![reply.to_string()]).await;
        (
            port,
            tokio::spawn(async move { server.await.unwrap().remove(0) }),
        )
    }

    /// Serves these streamed replies in turn and hands back the requests it got.
    async fn answer_each(replies: Vec<String>) -> (u16, tokio::task::JoinHandle<Vec<Value>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for reply in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 8192];
                let body = loop {
                    let read = socket.read(&mut chunk).await.unwrap();
                    assert!(read > 0, "the request ended early");
                    request.extend_from_slice(&chunk[..read]);
                    let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                        continue;
                    };
                    if let Ok(body) = serde_json::from_slice::<Value>(&request[end + 4..]) {
                        break body;
                    }
                };
                requests.push(body);
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    reply.len()
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
            requests
        });
        (port, server)
    }

    #[tokio::test]
    async fn a_job_that_missed_a_file_gets_one_chance_and_then_says_so() {
        fn read(path: &str) -> String {
            format!("data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"1\",\"function\":{{\"name\":\"read_file\",\"arguments\":\"{{\\\"path\\\":\\\"{path}\\\"}}\"}}}}]}},\"finish_reason\":\"tool_calls\"}}]}}\n\ndata: [DONE]\n\n")
        }
        fn say(text: &str) -> String {
            format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{text}\"}},\"finish_reason\":\"stop\"}}]}}\n\ndata: [DONE]\n\n")
        }
        let folder = std::env::temp_dir().join(format!("keel_missed_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("a.txt"), "5").unwrap();
        std::fs::write(folder.join("b.txt"), "7").unwrap();
        for (replies, expected) in [
            // It opens the missing file when told.
            (
                vec![
                    read("a.txt"),
                    say("It is 5."),
                    read("b.txt"),
                    say("It is 12."),
                ],
                "It is 12.",
            ),
            // It does not, so the person is told. It is asked only once.
            (
                vec![read("a.txt"), say("It is 5."), say("It is 5.")],
                "It is 5.\n\n*Keel compared this with your request. Not opened: b.txt.*",
            ),
        ] {
            let (port, server) = answer_each(replies).await;
            let outcome = run_agent_turn(
                TurnParams {
                    base_url: format!("http://127.0.0.1:{port}/v1"),
                    model_name: "small".into(),
                    context_size: 32768,
                    app_preset: AppPreset::General,
                    custom_instructions: String::new(),
                    workspace_root: Some(folder.clone()),
                    auto_apply_edits: false,
                    enable_thinking: false,
                    history: vec![ChatTurnMessage::text("user", "Add up a.txt and b.txt")],
                    waiting_edits: vec![],
                    mcp_config: McpConfigFile::default(),
                    mcp_tools: vec![],
                    max_steps: 8,
                    api_key: None,
                    accounts: Default::default(),
                    allow_commands: false,
                },
                &mut HashSet::new(),
                |_| {},
                |_, _, _, _| async { ApprovalDecision::Deny },
            )
            .await
            .unwrap();
            assert_eq!(outcome.content, expected);
            let requests = server.await.unwrap();
            let asked = requests[2]["messages"].as_array().unwrap().last().unwrap();
            assert!(asked.to_string().contains("Not opened: b.txt."), "{asked}");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn a_reply_that_hits_the_length_limit_says_so() {
        for (reply, expected) in [
            (
                "data: {\"choices\":[{\"delta\":{\"content\":\"First point. Sec\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n",
                "First point. Sec\n\n*This reply hit the length limit",
            ),
            (
                "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Hmm\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n",
                "The model used all its space thinking",
            ),
            (
                "data: {\"choices\":[{\"delta\":{\"content\":\"Done.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                "Done.",
            ),
        ] {
            let (port, server) = answer_once(reply).await;
            let outcome = run_agent_turn(
                TurnParams {
                    base_url: format!("http://127.0.0.1:{port}/v1"),
                    model_name: "qwen4-35b".into(),
                    context_size: 32768,
                    app_preset: AppPreset::Chat,
                    custom_instructions: String::new(),
                    workspace_root: None,
                    auto_apply_edits: false,
                    enable_thinking: true,
                    history: vec![ChatTurnMessage::text("user", "Tell me everything")],
                    waiting_edits: vec![],
                    mcp_config: McpConfigFile::default(),
                    mcp_tools: vec![],
                    max_steps: 1,
                    api_key: None,
                    accounts: Default::default(),
                    allow_commands: true,
                },
                &mut HashSet::new(),
                |_| {},
                |_, _, _, _| async { ApprovalDecision::Deny },
            )
            .await
            .unwrap();
            server.await.unwrap();
            assert!(outcome.content.starts_with(expected), "{}", outcome.content);
            assert_eq!(outcome.content == "Done.", expected == "Done.");
        }
    }

    #[tokio::test]
    async fn a_step_that_was_cut_off_says_so_and_does_nothing() {
        for arguments in ["", r#"{\"path\":\"a.md\",\"content\":\"Dear"#] {
            let reply = format!("data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":0,\"id\":\"1\",\"function\":{{\"name\":\"create_file\",\"arguments\":\"{arguments}\"}}}}]}},\"finish_reason\":\"length\"}}]}}\n\ndata: [DONE]\n\n");
            let (port, server) = answer_once(Box::leak(reply.into_boxed_str())).await;
            let folder = std::env::temp_dir().join(format!("keel_cut_{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&folder).unwrap();
            let mut results = Vec::new();
            // The only answer the server has is spent, so the next step fails.
            let _ = run_agent_turn(
                TurnParams {
                    base_url: format!("http://127.0.0.1:{port}/v1"),
                    model_name: "small".into(),
                    context_size: 32768,
                    app_preset: AppPreset::General,
                    custom_instructions: String::new(),
                    workspace_root: Some(folder.clone()),
                    auto_apply_edits: true,
                    enable_thinking: false,
                    history: vec![ChatTurnMessage::text("user", "Write a long letter")],
                    waiting_edits: vec![],
                    mcp_config: McpConfigFile::default(),
                    mcp_tools: vec![],
                    max_steps: 1,
                    api_key: None,
                    accounts: Default::default(),
                    allow_commands: false,
                },
                &mut HashSet::new(),
                |event| {
                    if let AgentEvent::ToolCallResult { result, .. } = event {
                        results.push(result);
                    }
                },
                |_, _, _, _| async { ApprovalDecision::Deny },
            )
            .await;
            server.await.unwrap();
            assert_eq!(results.len(), 1);
            assert!(results[0].contains("ran out of room"), "{}", results[0]);
            assert!(!results[0].contains("JSON"), "{}", results[0]);
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
            std::fs::remove_dir_all(folder).unwrap();
        }
    }

    #[test]
    fn the_guess_of_a_prompt_follows_what_the_model_reports() {
        let mut length = PromptLength {
            context_size: 8_000,
            tool_tokens: 400,
            ratio: 1.0,
        };
        assert_eq!(length.budget(), 6_000);
        // Finnish: 1.5 real tokens for each guessed one.
        length.learn(3_600, 6_000);
        assert_eq!(length.budget(), 3_866);
        assert_eq!(length.answer_room(3_600), 2_000);
        // English costs less than the guess, but the guess stays careful.
        length.learn(3_600, 3_000);
        assert_eq!(length.budget(), 6_000);

        length.was_too_long(5_600, Some(12_000));
        assert_eq!(length.budget(), 2_800);
        // A server that gives no number, or a number that helps nothing.
        length.was_too_long(2_000, None);
        assert!(length.budget() < 2_100);
        length.was_too_long(2_000, Some(10));
        assert!(length.budget() < 1_600);
    }

    #[tokio::test]
    async fn a_prompt_that_is_too_long_is_shortened_and_sent_again() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const REFUSED: &str = r#"{"error":{"code":400,"message":"request (9000 tokens) exceeds the available context size (4096 tokens)","type":"exceed_context_size_error","n_prompt_tokens":9000,"n_ctx":4096}}"#;
        const ANSWER: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Done.\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut sizes = Vec::new();
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0u8; 8192];
                loop {
                    let read = socket.read(&mut chunk).await.unwrap();
                    request.extend_from_slice(&chunk[..read]);
                    let body = request.windows(4).position(|part| part == b"\r\n\r\n");
                    let whole = body.is_some_and(|at| {
                        serde_json::from_slice::<Value>(&request[at + 4..]).is_ok()
                    });
                    if whole || read == 0 {
                        break;
                    }
                }
                sizes.push(request.len());
                let fits = request.len() < 10_000;
                let (status, reply) = if fits {
                    ("200 OK", ANSWER)
                } else {
                    ("400 Bad Request", REFUSED)
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    reply.len()
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(reply.as_bytes()).await.unwrap();
                if fits {
                    return sizes;
                }
            }
        });
        let mut history = Vec::new();
        for n in 0..6 {
            history.push(ChatTurnMessage::text("user", format!("Question {n}")));
            history.push(ChatTurnMessage::text(
                "assistant",
                "A long answer. ".repeat(140),
            ));
        }
        history.push(ChatTurnMessage::text("user", "And now?"));
        let outcome = run_agent_turn(
            TurnParams {
                base_url: format!("http://127.0.0.1:{port}/v1"),
                model_name: "small".into(),
                context_size: 8192,
                app_preset: AppPreset::Chat,
                custom_instructions: String::new(),
                workspace_root: None,
                auto_apply_edits: false,
                enable_thinking: false,
                history,
                waiting_edits: vec![],
                mcp_config: McpConfigFile::default(),
                mcp_tools: vec![],
                max_steps: 1,
                api_key: None,
                accounts: Default::default(),
                allow_commands: true,
            },
            &mut HashSet::new(),
            |_| {},
            |_, _, _, _| async { ApprovalDecision::Deny },
        )
        .await
        .unwrap();
        assert_eq!(outcome.content, "Done.");
        let sizes = server.await.unwrap();
        assert!(sizes[0] > 10_000, "{sizes:?}");
    }

    #[tokio::test]
    async fn the_speed_of_an_answer_is_what_the_server_measured() {
        const WORDS: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"Helsinki\"}}]}\n\n";
        for (last, expected) in [
            (
                r#"{"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":8},"timings":{"predicted_n":8,"predicted_ms":400.0}}"#,
                20.0,
            ),
            (
                r#"{"choices":[],"usage":{"completion_tokens":27,"decoding_speed_tps":9.0}}"#,
                9.0,
            ),
            (r#"{"choices":[],"usage":{"completion_tokens":8}}"#, 0.0),
            (
                r#"{"choices":[],"usage":{"completion_tokens":1},"timings":{"predicted_n":1,"predicted_ms":0.001}}"#,
                0.0,
            ),
        ] {
            let reply = format!("{WORDS}data: {last}\n\ndata: [DONE]\n\n");
            let (port, server) = answer_once(reply.leak()).await;
            let outcome = run_agent_turn(
                TurnParams {
                    base_url: format!("http://127.0.0.1:{port}/v1"),
                    model_name: "lfm3-1.7b".into(),
                    context_size: 8192,
                    app_preset: AppPreset::Chat,
                    custom_instructions: String::new(),
                    workspace_root: None,
                    auto_apply_edits: false,
                    enable_thinking: false,
                    history: vec![ChatTurnMessage::text("user", "Where?")],
                    waiting_edits: vec![],
                    mcp_config: McpConfigFile::default(),
                    mcp_tools: vec![],
                    max_steps: 1,
                    api_key: None,
                    accounts: Default::default(),
                    allow_commands: true,
                },
                &mut HashSet::new(),
                |_| {},
                |_, _, _, _| async { ApprovalDecision::Deny },
            )
            .await
            .unwrap();
            server.await.unwrap();
            let speed = outcome.tokens_per_sec;
            assert!((speed - expected).abs() < 0.001, "{speed} for {last}");
        }
    }

    /// A request that names a CSV used to lose the file tools unless it also
    /// held an English word such as "save".
    #[tokio::test]
    async fn a_csv_request_in_finnish_is_offered_the_file_tools() {
        let (port, server) = answer_once(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Valmis\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
        )
        .await;
        let workspace =
            std::env::temp_dir().join(format!("keel_csv_tools_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&workspace).unwrap();
        run_agent_turn(
            TurnParams {
                base_url: format!("http://127.0.0.1:{port}/v1"),
                model_name: "lfm3-1.7b".into(),
                context_size: 32768,
                app_preset: AppPreset::General,
                custom_instructions: String::new(),
                workspace_root: Some(workspace.clone()),
                auto_apply_edits: false,
                enable_thinking: false,
                history: vec![ChatTurnMessage::text(
                    "user",
                    "Siivoa asiakkaat.csv ja tallenna tulos tiedostoon postituslista.csv",
                )],
                waiting_edits: vec![],
                mcp_config: McpConfigFile::default(),
                mcp_tools: vec![],
                max_steps: 1,
                api_key: None,
                accounts: Default::default(),
                allow_commands: true,
            },
            &mut HashSet::new(),
            |_| {},
            |_, _, _, _| async { ApprovalDecision::Deny },
        )
        .await
        .unwrap();

        let _ = std::fs::remove_dir_all(&workspace);
        let body = server.await.unwrap();
        let offered: Vec<&str> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|tool| tool["function"]["name"].as_str())
            .collect();
        for tool in ["read_file", "run_sql", "propose_edit", "create_file"] {
            assert!(offered.contains(&tool), "{tool} missing from {offered:?}");
        }
    }

    #[tokio::test]
    async fn create_short_video_blocks_mcp_sidecar_and_requires_approval() {
        let dir = std::env::temp_dir().join(format!("keel_vid_gate_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut allowed = HashSet::new();
        let mut asked = false;
        let mcp_err = execute_tool_call(
            "create_short_video",
            &json!({ "path": ".keel/mcp.mp4", "scenes": "image: a.png\nsay: hi" }),
            Some(&dir),
            &[],
            false,
            &McpConfigFile::default(),
            &HashMap::new(),
            &mut allowed,
            &mut |_| {},
            &mut |_, _, _, _| {
                asked = true;
                async { ApprovalDecision::AllowOnce }
            },
        )
        .await
        .unwrap_err();
        assert!(mcp_err.to_string().contains(".keel/mcp.json"), "{mcp_err}");
        assert!(!asked, "must reject .keel/mcp.json before asking approval");

        let denied = execute_tool_call(
            "create_short_video",
            &json!({ "path": "demo.mp4", "scenes": "image: a.png\nsay: hi" }),
            Some(&dir),
            &[],
            false,
            &McpConfigFile::default(),
            &HashMap::new(),
            &mut allowed,
            &mut |_| {},
            &mut |_, tool, _, _| {
                assert_eq!(tool, "create_short_video");
                asked = true;
                async { ApprovalDecision::Deny }
            },
        )
        .await
        .unwrap_err();
        assert!(asked);
        assert!(denied.to_string().contains("User denied"), "{denied}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn current_turn_user_index_skips_synthetic_followups() {
        let msgs = vec![
            ChatTurnMessage::text("system", "sys"),
            ChatTurnMessage::text("user", "old"),
            ChatTurnMessage::text("assistant", "old reply"),
            ChatTurnMessage::text("user", "real task"),
            ChatTurnMessage::text("assistant", "draft"),
            ChatTurnMessage::text("user", "synthetic retry"),
            ChatTurnMessage::text("user", "synthetic final"),
        ];
        assert_eq!(current_turn_user_index(&msgs, 0), 6);
        assert_eq!(current_turn_user_index(&msgs, 1), 5);
        assert_eq!(current_turn_user_index(&msgs, 2), 3);
    }

    #[tokio::test]
    async fn loopback_500_mmproj_falls_back_to_text_and_overflow_fails_fast() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for reply in [
                ("500 Internal Server Error", "application/json", r#"{"error":{"message":"image input is not supported - hint: provide --mmproj"}}"#),
                ("200 OK", "text/event-stream", "data: {\"choices\":[{\"delta\":{\"content\":\"Text fallback ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"),
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = socket.read(&mut buf).await.unwrap();
                requests.push(String::from_utf8_lossy(&buf[..n]).to_string());
                let resp = format!(
                    "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    reply.0, reply.1, reply.2.len(), reply.2
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
            requests
        });
        let mut msg = ChatTurnMessage::text("user", "OCR: Total 42");
        msg.image_urls = vec!["data:image/png;base64,AA==".into()];
        let client = reqwest::Client::new();
        let streamed = stream_completion(
            &client,
            &format!("http://{addr}/v1/chat/completions"),
            "local",
            &[msg],
            &[],
            false,
            true,
            256,
            None,
            &mut |_| {},
        )
        .await
        .unwrap();
        assert_eq!(streamed.content, "Text fallback ok");
        let reqs = server.await.unwrap();
        assert_eq!(reqs.len(), 2);
        assert!(reqs[0].contains("image_url"));
        assert!(!reqs[1].contains("image_url"));
        assert!(!reqs[1].contains("thinking_budget_tokens"));

        // Overflow on 400 returns PromptTooLong immediately without a second request.
        let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter_bg = std::sync::Arc::clone(&counter);
        let server2 = tokio::spawn(async move {
            let (mut socket, _) = listener2.accept().await.unwrap();
            counter_bg.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"error":{"message":"request exceeds the available context size","n_prompt_tokens":9000}}"#;
            let resp = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
        });
        let err = stream_completion(
            &client,
            &format!("http://{addr2}/v1/chat/completions"),
            "local",
            &[ChatTurnMessage::text("user", "big")],
            &[],
            false,
            false,
            256,
            None,
            &mut |_| {},
        )
        .await
        .err()
        .expect("expected overflow error");
        server2.await.unwrap();
        assert_eq!(counter.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            err.downcast_ref::<PromptTooLong>().unwrap().tokens,
            Some(9000)
        );
    }
}
