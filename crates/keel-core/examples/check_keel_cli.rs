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
use anyhow::{Context, Result};
use keel_core::agent::{AgentEvent, ApprovalDecision};
use keel_core::harnesses::{run_keel_cli_turn, KeelCliTurn};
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
    let started = Instant::now();
    let (_stop, stop_rx) = tokio::sync::watch::channel(false);
    let result = run_keel_cli_turn(
        KeelCliTurn {
            root: &root,
            log: &log,
            prompt: &prompt,
            base_url: &url,
            model: &model,
        },
        stop_rx,
        |event| match event {
            AgentEvent::ContentDelta { .. } | AgentEvent::ThinkingDelta { .. } => {}
            other => eprintln!("{:7.1}s {other:?}", started.elapsed().as_secs_f64()),
        },
        move |_, tool, summary, _| async move {
            eprintln!(
                "{:7.1}s approval asked: {summary} (answering in {approve_after}s)",
                started.elapsed().as_secs_f64()
            );
            tokio::time::sleep(Duration::from_secs(approve_after)).await;
            eprintln!("{:7.1}s approved {tool}", started.elapsed().as_secs_f64());
            ApprovalDecision::AllowOnce
        },
    )
    .await;
    let seconds = started.elapsed().as_secs_f64();
    match result {
        Ok(Some(answer)) => println!(
            "PASS after {seconds:.1}s: {answer}\njournal: {}",
            log.display()
        ),
        Ok(None) => anyhow::bail!("stopped after {seconds:.1}s"),
        Err(error) => anyhow::bail!("FAIL after {seconds:.1}s: {error:#}"),
    }
    Ok(())
}
