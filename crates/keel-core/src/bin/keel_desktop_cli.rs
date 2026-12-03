use anyhow::{bail, Result};
use keel_core::agent::{run_agent_turn, AgentEvent, ApprovalDecision, TurnParams};
use keel_core::apps::AppPreset;
use keel_core::compaction::ChatTurnMessage;
use keel_core::harnesses::detect_harnesses;
use keel_core::mcp::McpConfigFile;
use keel_core::mobile_host::{
    render_qr_terminal, start_mobile_host, EndpointOverride, DEFAULT_MOBILE_HOST_PORT,
};
use keel_core::models::default_catalog;
use keel_core::runtime::{find_llama_server, RuntimeManager};
use keel_core::sessions::{default_config_dir, default_data_dir, load_config};
use std::collections::HashSet;
use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Mutex;

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "keel-desktop-cli {}\n\nUsage:\n  keel-desktop-cli --info\n  keel-desktop-cli host [--bind 0.0.0.0:11488] [--base-url <url>] [--model <name>] [--data-dir <dir>] [--print-qr-once]\n  keel-desktop-cli --base-url <url> --model <name> [--workspace <dir>] [--auto-apply] [--auto-approve] <prompt>",
            keel_core::version()
        );
        return Ok(());
    }

    if args.first().map(String::as_str) == Some("host") {
        let mut bind: SocketAddr = format!("0.0.0.0:{DEFAULT_MOBILE_HOST_PORT}").parse()?;
        let mut base_url: Option<String> = None;
        let mut model: Option<String> = None;
        let mut data_dir = default_data_dir();
        let mut print_qr_once = false;
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--bind" => {
                    i += 1;
                    if let Some(val) = args.get(i) {
                        bind = val.parse()?;
                    }
                }
                "--base-url" => {
                    i += 1;
                    base_url = args.get(i).cloned();
                }
                "--model" => {
                    i += 1;
                    model = args.get(i).cloned();
                }
                "--data-dir" => {
                    i += 1;
                    if let Some(val) = args.get(i) {
                        data_dir = PathBuf::from(val);
                    }
                }
                "--print-qr-once" => print_qr_once = true,
                _ => {}
            }
            i += 1;
        }
        let cfg = load_config(&default_config_dir());
        let endpoint = base_url.map(|url| EndpointOverride {
            base_url: url,
            model_name: model.clone().unwrap_or_else(|| "default".to_string()),
            model_id: model,
            api_key: None,
        });
        let handle = start_mobile_host(
            bind,
            data_dir,
            Arc::new(Mutex::new(cfg)),
            Arc::new(Mutex::new(RuntimeManager::default())),
            endpoint,
            None,
            None,
        )
        .await?;
        let status = handle.status().await;
        println!(
            "Keel Mobile host running on {} (port {})",
            status.host_name, status.port
        );
        for url in &status.urls {
            println!("  Address: {url}");
        }
        println!("  Cert fingerprint: {}", status.fingerprint);
        if let Some(ref uri) = status.pairing_uri {
            if let Ok(qr) = render_qr_terminal(uri) {
                println!("\nScan this QR code in Keel Mobile → Connections → Pair a computer:\n");
                println!("{qr}");
            }
        }
        if print_qr_once {
            handle.stop();
            return Ok(());
        }
        println!("Press Ctrl+C to stop.");
        tokio::signal::ctrl_c().await?;
        handle.stop();
        return Ok(());
    }

    if args.iter().any(|a| a == "--info") {
        println!("Keel Desktop Core v{}", keel_core::version());
        println!(
            "llama-server: {}",
            find_llama_server(None)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "not found".to_string())
        );
        println!("Catalog models: {}", default_catalog().len());
        for h in detect_harnesses() {
            println!("Harness: {} (available={})", h.id, h.available);
        }
        return Ok(());
    }

    let mut base_url = "http://127.0.0.1:8080/v1".to_string();
    let mut model = "default".to_string();
    let mut workspace: Option<PathBuf> = None;
    let mut context_size: usize = 32768;
    let mut max_steps: usize = 20;
    let mut enable_thinking = true;
    let mut auto_apply = false;
    let mut auto_approve = false;
    let mut prompt_parts = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--base-url" => {
                i += 1;
                base_url = args.get(i).cloned().unwrap_or_default();
            }
            "--model" => {
                i += 1;
                model = args.get(i).cloned().unwrap_or_default();
            }
            "--workspace" => {
                i += 1;
                workspace = args.get(i).map(PathBuf::from);
            }
            "--context-size" => {
                i += 1;
                if let Some(val) = args.get(i).and_then(|s| s.parse::<usize>().ok()) {
                    context_size = val.max(2048);
                }
            }
            "--max-steps" => {
                i += 1;
                if let Some(val) = args.get(i).and_then(|s| s.parse::<usize>().ok()) {
                    max_steps = val.max(1);
                }
            }
            "--no-thinking" => enable_thinking = false,
            "--auto-apply" => auto_apply = true,
            "--auto-approve" => auto_approve = true,
            other => prompt_parts.push(other.to_string()),
        }
        i += 1;
    }

    let prompt = prompt_parts.join(" ");
    if prompt.trim().is_empty() {
        bail!("Prompt must not be empty");
    }

    let mut allowed = HashSet::new();
    let outcome = run_agent_turn(
        TurnParams {
            base_url,
            model_name: model,
            context_size,
            app_preset: if workspace.is_some() {
                AppPreset::Code
            } else {
                AppPreset::Chat
            },
            custom_instructions: String::new(),
            workspace_root: workspace,
            auto_apply_edits: auto_apply,
            enable_thinking,
            history: vec![ChatTurnMessage::text("user", prompt)],
            mcp_config: McpConfigFile::default(),
            mcp_tools: Vec::new(),
            max_steps,
            api_key: None,
        },
        &mut allowed,
        |ev| match ev {
            AgentEvent::ContentDelta { text } => {
                print!("{text}");
                let _ = std::io::stdout().flush();
            }
            AgentEvent::ToolCallStart { name, .. } => {
                eprintln!("\n[tool: {name}]");
            }
            AgentEvent::ToolCallResult { name, is_error, .. } => {
                eprintln!("[tool done: {name}, error={is_error}]");
            }
            AgentEvent::StagedEditAdded { edit } => {
                eprintln!(
                    "[staged edit: {} (+{} -{}, {:?})]",
                    edit.path, edit.added_lines, edit.removed_lines, edit.status
                );
            }
            _ => {}
        },
        |_id, tool, summary, _args| async move {
            if auto_approve {
                eprintln!("[auto-approved {tool}: {summary}]");
                ApprovalDecision::AllowOnce
            } else {
                eprintln!("[denied {tool}: {summary}]");
                ApprovalDecision::Deny
            }
        },
    )
    .await?;

    println!("\n---");
    println!(
        "tokens: {} prompt / {} completion ({:.1} tok/s), staged_edits: {}",
        outcome.prompt_tokens,
        outcome.completion_tokens,
        outcome.tokens_per_sec,
        outcome.staged_edits.len()
    );
    Ok(())
}
