//! Opt-in real check of Code mode's Keel CLI path: the same `run_keel_cli_turn`
//! Desktop uses, against the `keel` on PATH and a model server you started.
//!
//! Env:
//! - `KEEL_EVAL_URL` (default `http://127.0.0.1:19181/v1`), `KEEL_EVAL_MODEL` (default `bonsai4b`)
//! - `KEEL_CHECK_APPROVE_AFTER` — seconds to wait before approving each request
//!   (default `0`); set it high to show that approval time never ends a turn
//! - `KEEL_CHECK_ROOT` / `KEEL_CHECK_LOG` — workspace and journal (default: a
//!   fresh temp folder with a broken `calc.py`, journal inside it)
//! - `KEEL_CHECK_PROMPT` — prompt (default: fix and check `calc.py`)
//! - `KEEL_CHECK_PROTOCOL` — `acp` (default, `keel --acp`, what Code mode uses)
//!   or `json` (`keel run --json`, the fallback for CLIs from before ACP)
//! - `KEEL_CHECK_PROFILE` — `minimal` / `standard` / `full` (ACP only)
//! - `KEEL_CHECK_STOP_AFTER` — press Stop this many seconds in (shows session/cancel)
//! - `KEEL_CHECK_UNDO` — after the turn, Undo every edit the CLI applied and
//!   print each file before and after (what the Undo button does)
use anyhow::{Context, Result};
use keel_core::agent::{AgentEvent, ApprovalDecision};
use keel_core::harnesses::{run_keel_acp_turn, run_keel_cli_turn, KeelAcpTurn, KeelCliTurn};
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() -> Result<()> {
    let url = std::env::var("KEEL_EVAL_URL").unwrap_or_else(|_| "http://127.0.0.1:19181/v1".into());
    let model = std::env::var("KEEL_EVAL_MODEL").unwrap_or_else(|_| "bonsai4b".into());
    let approve_after: u64 = std::env::var("KEEL_CHECK_APPROVE_AFTER")
        .ok()
        .map(|v| v.parse())
        .transpose()
        .context("KEEL_CHECK_APPROVE_AFTER must be whole seconds")?
        .unwrap_or(0);
    let root = match std::env::var("KEEL_CHECK_ROOT") {
        Ok(root) => std::path::PathBuf::from(root),
        Err(_) => {
            let root =
                std::env::temp_dir().join(format!("keel_cli_check_{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root)?;
            std::fs::write(root.join("calc.py"), "def add(a, b):\n    return a - b\n")?;
            root
        }
    };
    let log = std::env::var("KEEL_CHECK_LOG")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| root.join("session.jsonl"));
    let prompt = std::env::var("KEEL_CHECK_PROMPT").unwrap_or_else(|_| {
        "Fix add() in calc.py so it adds, then run python3 -c 'import calc; print(calc.add(2,3))' to check.".into()
    });
    let protocol = std::env::var("KEEL_CHECK_PROTOCOL").unwrap_or_else(|_| "acp".into());
    let profile = std::env::var("KEEL_CHECK_PROFILE").ok();
    let stop_after: Option<u64> = std::env::var("KEEL_CHECK_STOP_AFTER")
        .ok()
        .map(|v| v.parse())
        .transpose()
        .context("KEEL_CHECK_STOP_AFTER must be whole seconds")?;
    let started = Instant::now();
    let (stop, stop_rx) = tokio::sync::watch::channel(false);
    if let Some(after) = stop_after {
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(after)).await;
            eprintln!("{:7.1}s Stop pressed", started.elapsed().as_secs_f64());
            let _ = stop.send(true);
            std::mem::forget(stop);
        });
    } else {
        std::mem::forget(stop);
    }
    let staged = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let staged_sink = std::sync::Arc::clone(&staged);
    let emit = move |event: AgentEvent| match event {
        AgentEvent::ContentDelta { text } => eprint!("{text}"),
        AgentEvent::StagedEditAdded { edit } => {
            eprintln!(
                "\n{:7.1}s edit {} recorded as {:?}",
                started.elapsed().as_secs_f64(),
                edit.path,
                edit.status
            );
            staged_sink.lock().unwrap().push(edit);
        }
        AgentEvent::ThinkingDelta { .. } => {}
        other => eprintln!("\n{:7.1}s {other:?}", started.elapsed().as_secs_f64()),
    };
    let approve = move |_, tool: String, summary: String, _| async move {
        eprintln!(
            "{:7.1}s approval asked: {summary} (answering in {approve_after}s)",
            started.elapsed().as_secs_f64()
        );
        tokio::time::sleep(Duration::from_secs(approve_after)).await;
        eprintln!("{:7.1}s approved {tool}", started.elapsed().as_secs_f64());
        ApprovalDecision::AllowOnce
    };
    eprintln!(
        "protocol: {protocol}, profile: {}",
        profile.as_deref().unwrap_or("(CLI default)")
    );
    let result = if protocol == "json" {
        run_keel_cli_turn(
            KeelCliTurn {
                root: &root,
                log: &log,
                prompt: &prompt,
                base_url: &url,
                model: &model,
                max_context_tokens: None,
                shadow: std::env::var_os("KEEL_SHADOW").is_some(),
            },
            stop_rx,
            emit,
            approve,
        )
        .await
    } else {
        run_keel_acp_turn(
            KeelAcpTurn {
                root: &root,
                log: &log,
                prompt: &prompt,
                base_url: &url,
                model: &model,
                profile: profile.as_deref(),
                max_context_tokens: None,
                shadow: std::env::var_os("KEEL_SHADOW").is_some(),
            },
            stop_rx,
            emit,
            approve,
        )
        .await
    };
    let seconds = started.elapsed().as_secs_f64();
    match result {
        Ok(Some(outcome)) => println!(
            "PASS after {seconds:.1}s ({} context tokens): {}\njournal: {}",
            outcome.context_tokens,
            outcome.answer,
            log.display()
        ),
        Ok(None) => println!(
            "STOPPED after {seconds:.1}s (turn cancelled)\njournal: {}",
            log.display()
        ),
        Err(error) => anyhow::bail!("FAIL after {seconds:.1}s: {error:#}"),
    }
    if std::env::var_os("KEEL_CHECK_UNDO").is_some() {
        let mut edits = staged.lock().unwrap().clone();
        for edit in edits.iter_mut().rev() {
            let file = root.join(&edit.path);
            let before = std::fs::read_to_string(&file).unwrap_or_default();
            keel_core::tools::undo_applied_edit(&root, edit)?;
            let after = std::fs::read_to_string(&file).unwrap_or_default();
            println!(
                "undo {} ({:?}):\n--- before undo\n{before}--- after undo\n{after}",
                edit.path, edit.status
            );
        }
    }
    Ok(())
}
