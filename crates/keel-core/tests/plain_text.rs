//! Short answers (slide text, video scripts, document checks) from any server.
mod support;

use keel_core::agent::complete_plain_text;
use serde_json::{json, Value};
use std::time::Duration;

fn reply(finish: &str, content: &str, reasoning: &str) -> (String, String, Duration) {
    let body = json!({"choices": [{
        "finish_reason": finish,
        "message": {"content": content, "reasoning_content": reasoning}
    }]});
    ("application/json".into(), body.to_string(), Duration::ZERO)
}

async fn ask(response: (String, String, Duration)) -> (anyhow::Result<String>, Vec<Value>) {
    let (endpoint, server) = support::server(vec![response]).await;
    let answer = complete_plain_text(&endpoint, "test", "Write lines.", "A lake", 300, None).await;
    (answer, server.await.unwrap())
}

#[tokio::test]
async fn asks_every_server_to_answer_without_thinking_first() {
    let (answer, requests) = ask(reply("stop", "1. Calm | Still water.", "")).await;
    assert_eq!(answer.unwrap(), "1. Calm | Still water.");
    assert_eq!(
        requests[0]["chat_template_kwargs"]["enable_thinking"],
        false
    );
}

/// Real reply: the thoughts quoted the example line, and Photo Slides filled
/// every card with "<headline>".
#[tokio::test]
async fn unfinished_thoughts_are_not_an_answer() {
    let thoughts = "Format: `1. <headline> | <one sentence>`";
    let (answer, _) = ask(reply("length", "", thoughts)).await;
    assert!(answer.unwrap_err().to_string().contains("thinking"));

    // Some servers put the whole finished answer in the reasoning field.
    let (answer, _) = ask(reply("stop", "", "1. Calm | Still water.")).await;
    assert_eq!(answer.unwrap(), "1. Calm | Still water.");
}
