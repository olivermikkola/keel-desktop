mod support;
use keel_core::agent::{run_agent_turn, AgentEvent, ApprovalDecision, TurnParams};
use keel_core::apps::AppPreset;
use keel_core::compaction::ChatTurnMessage;
use keel_core::mcp::McpConfigFile;
use serde_json::json;
use std::collections::HashSet;
use std::time::Duration;

fn completion(delta: serde_json::Value) -> (String, String, Duration) {
    (
        "text/event-stream".into(),
        format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({"choices":[{"delta":delta}]})
        ),
        Duration::ZERO,
    )
}

#[tokio::test]
async fn chat_cannot_execute_hallucinated_tools_even_with_a_workspace() {
    let root = std::env::temp_dir().join(format!("keel_mode_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let (endpoint, server) = support::server(vec![
        completion(json!({"content":"<tool_call>{\"name\":\"create_file\",\"arguments\":{\"path\":\"surprise.txt\",\"content\":\"no\"}}</tool_call>"})),
        completion(json!({"content":"I can help with writing here. Switch to Work to create a file."})),
    ]).await;
    let outcome = run_agent_turn(
        TurnParams {
            base_url: endpoint,
            model_name: "test".into(),
            context_size: 8192,
            app_preset: AppPreset::Chat,
            custom_instructions: String::new(),
            workspace_root: Some(root.clone()),
            auto_apply_edits: true,
            enable_thinking: false,
            history: vec![ChatTurnMessage::text("user", "Write a file")],
            waiting_edits: vec![],
            mcp_config: McpConfigFile::default(),
            mcp_tools: vec![],
            max_steps: 2,
            api_key: None,
            accounts: Default::default(),
            allow_commands: true,
        },
        &mut HashSet::new(),
        |_| {},
        |_, _, _, _| async {
            panic!("Chat must never ask for tool approval for unavailable tools");
        },
    )
    .await
    .unwrap();
    let requests = server.await.unwrap();
    let tools = requests[0]["tools"]
        .as_array()
        .expect("Chat exposes web_search");
    assert!(tools.iter().any(|t| t["function"]["name"] == "web_search"));
    assert!(!tools.iter().any(|t| t["function"]["name"] == "create_file"));
    assert!(!requests[0]["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains(&root.to_string_lossy().to_string()));
    assert!(!root.join("surprise.txt").exists());
    assert!(outcome.staged_edits.is_empty());
    assert!(outcome.tool_logs[0].is_error);
    assert!(outcome.tool_logs[0]
        .result
        .as_ref()
        .unwrap()
        .contains("not available"));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn chat_web_search_requires_approval_and_work_exposes_it() {
    let (endpoint, server) = support::server(vec![
        completion(json!({"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"web_search","arguments":"{\"query\":\"Helsinki weather\"}"}}]})),
        completion(json!({"content":"Denied search, answering from general knowledge."})),
    ])
    .await;
    let mut approvals = 0u32;
    let mut answer_secs = 0.0;
    let outcome = run_agent_turn(
        TurnParams {
            base_url: endpoint,
            model_name: "test".into(),
            context_size: 8192,
            app_preset: AppPreset::Chat,
            custom_instructions: String::new(),
            workspace_root: None,
            auto_apply_edits: false,
            enable_thinking: false,
            history: vec![ChatTurnMessage::text(
                "user",
                "What is the weather in Helsinki?",
            )],
            waiting_edits: vec![],
            mcp_config: McpConfigFile::default(),
            mcp_tools: vec![],
            max_steps: 2,
            api_key: None,
            accounts: Default::default(),
            allow_commands: true,
        },
        &mut HashSet::new(),
        |event| {
            if let AgentEvent::TurnFinished { elapsed_secs, .. } = event {
                answer_secs = elapsed_secs;
            }
        },
        |_, tool, _, _| {
            approvals += 1;
            assert_eq!(tool, "web_search");
            async {
                // The person takes three seconds to answer.
                tokio::time::sleep(Duration::from_secs(3)).await;
                ApprovalDecision::Deny
            }
        },
    )
    .await
    .unwrap();
    let _ = server.await.unwrap();
    assert_eq!(approvals, 1);
    assert!(
        answer_secs > 0.0 && answer_secs < 2.0,
        "waiting for the person is not answer time: {answer_secs}"
    );
    assert!(outcome.tool_logs[0].is_error);
    assert!(outcome.tool_logs[0]
        .result
        .as_ref()
        .unwrap()
        .contains("denied"));
    assert!(AppPreset::General.allowed_tools().contains(&"web_search"));
}

#[tokio::test]
async fn work_stages_real_edits_without_writing_and_has_no_shell() {
    let root = std::env::temp_dir().join(format!("keel_work_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    let (endpoint, server) = support::server(vec![
        completion(json!({"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"create_file","arguments":"{\"path\":\"brief.md\",\"content\":\"# Brief\",\"summary\":\"Write brief\"}"}}]})),
        completion(json!({"content":"The brief is ready for review."})),
    ]).await;
    let outcome = run_agent_turn(
        TurnParams {
            base_url: endpoint,
            model_name: "test".into(),
            context_size: 8192,
            app_preset: AppPreset::General,
            custom_instructions: String::new(),
            workspace_root: Some(root.clone()),
            auto_apply_edits: false,
            enable_thinking: false,
            history: vec![],
            waiting_edits: vec![],
            mcp_config: McpConfigFile::default(),
            mcp_tools: vec![],
            max_steps: 2,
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
    let requests = server.await.unwrap();
    let tools = requests[0]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["function"]["name"] == "create_file"));
    assert!(tools.iter().any(|t| t["function"]["name"] == "web_search"));
    assert!(!tools.iter().any(|t| t["function"]["name"] == "run_shell"));
    assert_eq!(outcome.staged_edits.len(), 1);
    assert!(!outcome.tool_logs[0].is_error);
    assert!(!root.join("brief.md").exists());
    keel_core::tools::apply_staged_edit(&root, &mut outcome.staged_edits[0].clone()).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("brief.md")).unwrap(),
        "# Brief"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn repeated_sql_reminder_keeps_the_tool_result_and_a_single_initial_system_message() {
    let root = std::env::temp_dir().join(format!("keel_repeat_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("orders.csv"),
        "quantity,price\n3,12\n8,2.50\n2,15\n",
    )
    .unwrap();
    let mut replies: Vec<_> = (0..3).map(|i| {
        completion(json!({"tool_calls":[{"index":0,"id":format!("call_{i}"),"type":"function","function":{"name":"run_sql","arguments":json!({"query":"SELECT SUM(quantity * price) FROM \"orders.csv\""}).to_string()}}]}))
    }).collect();
    replies.push(completion(json!({"content":"€86"})));
    let (endpoint, server) = support::server(replies).await;
    let outcome = run_agent_turn(
        TurnParams {
            base_url: endpoint,
            model_name: "test".into(),
            context_size: 8192,
            app_preset: AppPreset::General,
            custom_instructions: String::new(),
            workspace_root: Some(root.clone()),
            auto_apply_edits: false,
            enable_thinking: false,
            history: vec![ChatTurnMessage::text(
                "user",
                "What is the total of orders.csv?",
            )],
            waiting_edits: vec![],
            mcp_config: McpConfigFile::default(),
            mcp_tools: vec![],
            max_steps: 4,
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
    let requests = server.await.unwrap();
    assert_eq!(outcome.content, "€86");
    let messages = requests[3]["messages"].as_array().unwrap();
    assert_eq!(messages[0]["role"], "system");
    assert!(messages
        .iter()
        .skip(1)
        .all(|message| message["role"] != "system"));
    let last = messages.last().unwrap();
    assert_eq!(last["role"], "tool");
    assert_eq!(last["tool_call_id"], "call_2");
    assert!(last["content"]
        .as_str()
        .unwrap()
        .contains("86\n\n\nKeel tool-loop note:"));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn legacy_general_sessions_still_map_to_work_and_code_has_shell() {
    let preset: AppPreset = serde_json::from_str("\"general\"").unwrap();
    assert_eq!(preset.mode(), "work");
    assert!(AppPreset::Code.allowed_tools().contains(&"run_shell"));
    assert!(!AppPreset::Chat.allowed_tools().contains(&"read_file"));
    assert!(AppPreset::Chat.allowed_tools().contains(&"web_search"));
}

/// Seen in a real run: the model fixed a page with two edits to one file. Each
/// was made from the saved file, so approving both kept only the second.
#[tokio::test]
async fn edits_to_one_file_build_on_the_waiting_draft() {
    let root = std::env::temp_dir().join(format!("keel_drafts_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("page.html"), "one\ntwo\nthree\n").unwrap();
    let call = |name: &str, args: serde_json::Value| {
        completion(
            json!({"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":name,"arguments":args.to_string()}}]}),
        )
    };
    let edit = |target: &str, replacement: &str| {
        call(
            "propose_edit",
            json!({"path":"page.html","target":target,"replacement":replacement}),
        )
    };
    let turn = |endpoint: String, waiting_edits| TurnParams {
        base_url: endpoint,
        model_name: "test".into(),
        context_size: 8192,
        app_preset: AppPreset::General,
        custom_instructions: String::new(),
        workspace_root: Some(root.clone()),
        auto_apply_edits: false,
        enable_thinking: false,
        history: vec![],
        waiting_edits,
        mcp_config: McpConfigFile::default(),
        mcp_tools: vec![],
        max_steps: 5,
        api_key: None,
        accounts: Default::default(),
        allow_commands: true,
    };

    let (endpoint, server) = support::server(vec![
        edit("one", "ONE"),
        edit("three", "THREE"),
        call("read_file", json!({"path":"page.html"})),
        completion(json!({"content":"Done."})),
    ])
    .await;
    let first = run_agent_turn(
        turn(endpoint, vec![]),
        &mut HashSet::new(),
        |_| {},
        |_, _, _, _| async { ApprovalDecision::Deny },
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(first.staged_edits.len(), 1, "one waiting edit per file");
    let read = first.tool_logs[2].result.clone().unwrap();
    assert!(read.contains("ONE") && read.contains("THREE"), "{read}");

    // The next message continues from the same draft.
    let (endpoint, server) = support::server(vec![
        edit("two", "TWO"),
        completion(json!({"content":"Done."})),
    ])
    .await;
    let second = run_agent_turn(
        turn(endpoint, first.staged_edits.clone()),
        &mut HashSet::new(),
        |_| {},
        |_, _, _, _| async { ApprovalDecision::Deny },
    )
    .await
    .unwrap();
    server.await.unwrap();
    assert_eq!(second.staged_edits.len(), 1);
    assert_eq!(second.staged_edits[0].id, first.staged_edits[0].id);

    let saved = || std::fs::read_to_string(root.join("page.html")).unwrap();
    assert_eq!(
        saved(),
        "one\ntwo\nthree\n",
        "nothing is saved before approval"
    );
    keel_core::tools::apply_staged_edit(&root, &mut second.staged_edits[0].clone()).unwrap();
    assert_eq!(saved(), "ONE\nTWO\nTHREE\n");

    // Someone changed the saved file since: do not build on the old draft.
    std::fs::write(root.join("page.html"), "changed\n").unwrap();
    assert!(keel_core::tools::waiting_draft(&root, &second.staged_edits, "page.html").is_none());
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn work_tells_the_model_what_is_in_the_folder_and_sends_made_up_files_back() {
    let root = std::env::temp_dir().join(format!("keel_folder_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("offer.txt"), "Filter change 186,30").unwrap();
    let (endpoint, server) = support::server(vec![
        completion(json!({"content":"The folder only has operations.csv."})),
        completion(json!({"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"offer.txt\"}"}}]})),
        completion(json!({"content":"It costs 186,30 (offer.txt)."})),
    ])
    .await;
    let outcome = run_agent_turn(
        TurnParams {
            base_url: endpoint,
            model_name: "test".into(),
            context_size: 8192,
            app_preset: AppPreset::General,
            custom_instructions: String::new(),
            workspace_root: Some(root.clone()),
            auto_apply_edits: false,
            enable_thinking: false,
            history: vec![ChatTurnMessage::text("user", "What does the filter cost?")],
            waiting_edits: vec![],
            mcp_config: McpConfigFile::default(),
            mcp_tools: vec![],
            max_steps: 5,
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
    let requests = server.await.unwrap();
    let last = |request: &serde_json::Value| {
        let messages = request["messages"].as_array().unwrap();
        messages.last().unwrap()["content"].to_string()
    };
    assert!(last(&requests[0]).contains("In the folder now: offer.txt."));
    assert!(last(&requests[1]).contains("operations.csv is not in the folder"));
    assert_eq!(outcome.content, "It costs 186,30 (offer.txt).");
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn an_answer_about_files_nobody_opened_says_so() {
    let root = std::env::temp_dir().join(format!("keel_folder_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("offer.txt"), "Filter change 186,30").unwrap();
    let (endpoint, server) = support::server(vec![
        completion(json!({"content":"I checked offer.txt: no filter there."})),
        completion(json!({"content":"No, offer.txt has no filter."})),
    ])
    .await;
    let outcome = run_agent_turn(
        TurnParams {
            base_url: endpoint,
            model_name: "test".into(),
            context_size: 8192,
            app_preset: AppPreset::General,
            custom_instructions: String::new(),
            workspace_root: Some(root.clone()),
            auto_apply_edits: false,
            enable_thinking: false,
            history: vec![ChatTurnMessage::text("user", "What does the filter cost?")],
            waiting_edits: vec![],
            mcp_config: McpConfigFile::default(),
            mcp_tools: vec![],
            max_steps: 5,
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
    let requests = server.await.unwrap();
    assert!(requests[1]["messages"]
        .to_string()
        .contains("only know the names"));
    assert!(outcome.content.starts_with("No, offer.txt has no filter."));
    assert!(outcome.content.contains("no file was opened"));
    std::fs::remove_dir_all(root).unwrap();
}
