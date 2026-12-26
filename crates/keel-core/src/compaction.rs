use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatTurnMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<serde_json::Value>,
    /// Image data URLs for OpenAI-compatible multimodal `image_url` parts.
    /// Skipped in ordinary JSON; `to_api_value` expands them into content parts.
    #[serde(default, skip_serializing)]
    pub image_urls: Vec<String>,
}

impl ChatTurnMessage {
    pub fn text(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            reasoning_content: None,
            tool_call_id: None,
            tool_calls: None,
            image_urls: Vec::new(),
        }
    }

    /// OpenAI chat-completions message object, including multimodal content when present.
    pub fn to_api_value(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("role".into(), Value::String(self.role.clone()));
        if self.image_urls.is_empty() {
            obj.insert("content".into(), Value::String(self.content.clone()));
        } else {
            let mut parts = vec![json!({"type": "text", "text": self.content})];
            for url in &self.image_urls {
                parts.push(json!({
                    "type": "image_url",
                    "image_url": { "url": url }
                }));
            }
            obj.insert("content".into(), Value::Array(parts));
        }
        if let Some(reasoning) = self
            .reasoning_content
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            obj.insert(
                "reasoning_content".into(),
                Value::String(reasoning.to_string()),
            );
        }
        if let Some(id) = &self.tool_call_id {
            obj.insert("tool_call_id".into(), Value::String(id.clone()));
        }
        if let Some(calls) = &self.tool_calls {
            obj.insert("tool_calls".into(), calls.clone());
        }
        Value::Object(obj)
    }

    pub fn strip_images(&mut self) {
        self.image_urls.clear();
    }

    pub fn has_images(&self) -> bool {
        !self.image_urls.is_empty()
    }
}

/// Rough number of tokens in a text. Most text is about four bytes per token,
/// but models read numbers digit by digit, so a table costs far more.
pub fn text_tokens(text: &str) -> usize {
    text.chars().map(quarter_tokens).sum::<usize>() / 4
}

fn quarter_tokens(c: char) -> usize {
    match c {
        '0'..='9' => 4,
        '\n' => 2,
        c if c.is_ascii_punctuation() => 2,
        c => c.len_utf8(),
    }
}

/// The longest start of `text` that has about `tokens` tokens.
fn start_within(text: &str, tokens: usize) -> &str {
    let mut left = tokens * 4;
    for (at, c) in text.char_indices() {
        match left.checked_sub(quarter_tokens(c)) {
            Some(rest) => left = rest,
            None => return &text[..at],
        }
    }
    text
}

/// Rough token estimate for a conversation.
pub fn estimate_tokens(messages: &[ChatTurnMessage]) -> usize {
    messages
        .iter()
        .map(|m| {
            let tc = m
                .tool_calls
                .as_ref()
                .map(|v| text_tokens(&v.to_string()))
                .unwrap_or(0);
            let reasoning = m.reasoning_content.as_deref().map_or(0, text_tokens);
            // Budget roughly for vision tokens when image parts are attached.
            let images = m.image_urls.len() * 768;
            text_tokens(&m.content) + tc + reasoning + 8 + images
        })
        .sum()
}

const FORGOTTEN_STEPS: &str = "\n\n[Steps you already did for this request. Their results were removed to save room; repeat one only if you need its details:";
const MAX_FORGOTTEN_LIST: usize = 1200;

/// Removes the oldest steps after the latest request until `target_tokens` is
/// reached, and lists them in the request. Otherwise the model starts over.
fn forget_oldest_steps(out: &mut Vec<ChatTurnMessage>, target_tokens: usize) -> bool {
    let Some(request) = out.iter().rposition(|m| m.role == "user") else {
        return false;
    };
    let mut forgotten = Vec::new();
    while estimate_tokens(out) > target_tokens {
        let mut steps = (request + 1..out.len()).filter(|&i| out[i].role == "assistant");
        let (Some(oldest), Some(next)) = (steps.next(), steps.next()) else {
            break;
        };
        for message in out.drain(oldest..next) {
            for call in message
                .tool_calls
                .iter()
                .flat_map(|c| c.as_array())
                .flatten()
            {
                let name = call["function"]["name"].as_str().unwrap_or("tool");
                let arguments = call["function"]["arguments"].as_str().unwrap_or_default();
                let arguments: String = arguments.chars().take(80).collect();
                forgotten.push(format!("{name} {arguments}"));
            }
        }
    }
    if forgotten.is_empty() {
        return false;
    }
    let content = &mut out[request].content;
    let listed = match content.rfind(FORGOTTEN_STEPS) {
        Some(at) => {
            let list = content.split_off(at);
            list[FORGOTTEN_STEPS.len()..]
                .trim_end_matches(']')
                .to_string()
        }
        None => String::new(),
    };
    let mut list = listed;
    for step in forgotten {
        list.push_str("\n- ");
        list.push_str(&step);
    }
    // Keep the newest entries when the list itself grows long.
    if list.len() > MAX_FORGOTTEN_LIST {
        let mut start = list.len() - MAX_FORGOTTEN_LIST;
        while !list.is_char_boundary(start) {
            start += 1;
        }
        start += list[start..].find('\n').unwrap_or(0);
        list = list.split_off(start);
    }
    content.push_str(FORGOTTEN_STEPS);
    content.push_str(&list);
    content.push(']');
    true
}

/// Compacts older middle turns into a deterministic summary when approaching `budget_tokens`,
/// always preserving the system prompt (index 0) and the most recent `keep_tail` messages.
pub fn compact_messages(
    messages: Vec<ChatTurnMessage>,
    budget_tokens: usize,
    keep_tail: usize,
) -> (Vec<ChatTurnMessage>, bool) {
    let preserve_from = messages.iter().rposition(|m| m.role == "user").unwrap_or(1);
    compact_messages_preserving_from(messages, budget_tokens, keep_tail, preserve_from)
}

/// Like [`compact_messages`], but protects everything starting at `preserve_from`
/// (the real current-turn user message) so synthetic follow-up `"user"` prompts
/// added during `out_of_steps` synthesis or `job_check` retries never cause the
/// draining loop to erase the current request and its gathered tool results.
pub fn compact_messages_preserving_from(
    messages: Vec<ChatTurnMessage>,
    budget_tokens: usize,
    keep_tail: usize,
    preserve_from: usize,
) -> (Vec<ChatTurnMessage>, bool) {
    if estimate_tokens(&messages) <= budget_tokens {
        return (messages, false);
    }

    let original_len = messages.len();
    let protected = preserve_from.clamp(1, messages.len().saturating_sub(1));
    let mut split_idx = messages
        .len()
        .saturating_sub(keep_tail.max(1))
        .min(protected)
        .max(1);
    while split_idx > 1 && messages[split_idx].role != "user" {
        split_idx -= 1;
    }
    let head = &messages[..1];
    let middle = &messages[1..split_idx];
    let tail = &messages[split_idx..];

    let mut summary_lines = Vec::new();
    for m in middle {
        let snippet: String = m.content.chars().take(160).collect();
        let snippet = snippet.replace('\n', " ");
        if !snippet.trim().is_empty() {
            summary_lines.push(format!("- {}: {}", m.role, snippet.trim()));
        }
    }
    if summary_lines.len() > 16 {
        let omitted = summary_lines.len() - 16;
        summary_lines.truncate(16);
        summary_lines.push(format!("- ... ({omitted} earlier steps compacted)"));
    }

    let mut out = Vec::with_capacity(1 + tail.len());
    out.extend_from_slice(head);
    out.extend_from_slice(tail);
    let mut turn_floor = protected.saturating_sub(split_idx.saturating_sub(1));
    let mut changed = out.len() < original_len;
    // Drop complete older turns before the real current-turn user message when
    // snippets plus the tail still exceed the budget.
    while estimate_tokens(&out) > budget_tokens {
        let floor = turn_floor.min(out.len().saturating_sub(1));
        let latest_user = out[..=floor]
            .iter()
            .rposition(|m| m.role == "user")
            .unwrap_or(1);
        if latest_user <= 1 {
            break;
        }
        let end = out[..=latest_user]
            .iter()
            .enumerate()
            .skip(2)
            .find(|(_, m)| m.role == "user")
            .map(|(i, _)| i)
            .unwrap_or(latest_user);
        out.drain(1..end);
        turn_floor = turn_floor.saturating_sub(end - 1);
        changed = true;
    }
    if estimate_tokens(&out) > budget_tokens {
        // Protect tool outputs from the latest assistant step so the model always sees
        // what it just requested. Compact oldest tool outputs first into a fixed,
        // stable stub so already-compacted prefixes stay KV-cache-friendly.
        const STABLE_STUB_CHARS: usize = 420;
        const STUB_SUFFIX: &str =
            "\n[Earlier tool output compacted to save context. Re-read with a smaller line range if needed.]";
        let last_assistant = out.iter().rposition(|m| m.role == "assistant");
        let newest_tool_start = last_assistant.map(|idx| idx + 1).unwrap_or(out.len());

        // Pass 1: compact older tool results (before the latest assistant step) oldest-first.
        for idx in 0..newest_tool_start {
            if estimate_tokens(&out) <= budget_tokens {
                break;
            }
            if out[idx].role == "tool"
                && !out[idx].content.ends_with(STUB_SUFFIX)
                && out[idx].content.chars().count() > STABLE_STUB_CHARS + STUB_SUFFIX.len()
            {
                let head: String = out[idx].content.chars().take(STABLE_STUB_CHARS).collect();
                out[idx].content = format!("{head}{STUB_SUFFIX}");
                changed = true;
            }
        }

        // Pass 2: if still over budget, drop reasoning_content from older assistant steps
        // (keeping the most recent assistant step's reasoning intact when possible).
        if estimate_tokens(&out) > budget_tokens {
            let keep_reasoning_idx = last_assistant.unwrap_or(out.len());
            for (idx, message) in out.iter_mut().enumerate() {
                if idx == keep_reasoning_idx {
                    continue;
                }
                if message.role == "assistant" && message.reasoning_content.is_some() {
                    message.reasoning_content = None;
                    changed = true;
                }
            }
        }

        // Pass 3: a long job makes many steps after one request. Forget the oldest
        // complete steps, but never the request or the newest step.
        if estimate_tokens(&out) > budget_tokens {
            changed |= forget_oldest_steps(&mut out, budget_tokens * 3 / 4);
        }
        let newest_tool_start = out
            .iter()
            .rposition(|m| m.role == "assistant")
            .map(|idx| idx + 1)
            .unwrap_or(out.len());

        // Pass 4: only if even the latest tool outputs alone blow past the budget,
        // trim them proportionally to fit without dropping the user request.
        if estimate_tokens(&out) > budget_tokens {
            let is_recent_tool = |i: usize| i >= newest_tool_start && out[i].role == "tool";
            let other_cost = estimate_tokens(
                &(0..out.len())
                    .filter(|&i| !is_recent_tool(i))
                    .map(|i| out[i].clone())
                    .collect::<Vec<_>>(),
            );
            let recent_tools: Vec<usize> = (newest_tool_start..out.len())
                .filter(|&i| out[i].role == "tool")
                .collect();
            let tool_count = recent_tools.len().max(1);
            let each = (budget_tokens.saturating_sub(other_cost + tool_count * 40) / tool_count)
                .clamp(64, 3_000);
            for idx in recent_tools {
                let head = start_within(&out[idx].content, each);
                if head.len() < out[idx].content.len() {
                    out[idx].content = format!(
                        "{head}\n[Tool output shortened to fit context. Read a smaller line range or query fewer rows for details.]"
                    );
                    changed = true;
                }
            }
        }
    }
    // Keep history excerpts at user authority. Several local templates accept
    // a single system message and reject one anywhere else in the transcript.
    if !summary_lines.is_empty() {
        let intro = "Quoted excerpts from earlier conversation:\n";
        let separator = "\n\nMessage at this point in the conversation:\n";
        let mut room = budget_tokens
            .saturating_sub(estimate_tokens(&out))
            .saturating_sub(text_tokens(intro) + text_tokens(separator) + 4);
        let excerpts: Vec<_> = summary_lines
            .iter()
            .take_while(|line| {
                let needed = text_tokens(line) + 1;
                if needed > room {
                    return false;
                }
                room -= needed;
                true
            })
            .collect();
        if !excerpts.is_empty() {
            if let Some(user) = out.iter_mut().find(|message| message.role == "user") {
                let excerpts = excerpts
                    .into_iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                user.content = format!("{intro}{excerpts}{separator}{}", user.content);
                changed = true;
            }
        }
    }
    (out, changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compacts_when_exceeding_budget() {
        let mut msgs = vec![ChatTurnMessage::text("system", "You are Keel.")];
        for i in 0..12 {
            msgs.push(ChatTurnMessage::text(
                if i % 2 == 0 { "user" } else { "assistant" },
                "x".repeat(400),
            ));
        }
        let (compacted, did_compact) = compact_messages(msgs, 500, 4);
        assert!(did_compact);
        assert!(estimate_tokens(&compacted) <= 500);
        assert!(compacted.len() >= 5);
        assert_eq!(compacted[0].content, "You are Keel.");
        assert!(compacted[1..]
            .iter()
            .all(|message| message.role != "system"));
        assert_eq!(compacted.last().unwrap().content, "x".repeat(400));
    }

    #[test]
    fn multimodal_api_value_includes_image_parts() {
        let mut message = ChatTurnMessage::text("user", "What is in this picture?");
        message.image_urls = vec!["data:image/png;base64,abc".into()];
        let value = message.to_api_value();
        let parts = value["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "text");
        assert_eq!(parts[1]["type"], "image_url");
        assert_eq!(parts[1]["image_url"]["url"], "data:image/png;base64,abc");
    }

    #[test]
    fn compacts_oldest_tool_outputs_first_and_preserves_newest_and_reasoning() {
        let mut msgs = vec![
            ChatTurnMessage::text("system", "You are Keel."),
            ChatTurnMessage::text("user", "Inspect the project."),
            ChatTurnMessage {
                role: "assistant".into(),
                content: String::new(),
                reasoning_content: Some("First I will list files.".into()),
                tool_call_id: None,
                tool_calls: Some(
                    json!([{"id":"c1","type":"function","function":{"name":"list_files","arguments":"{}"}}]),
                ),
                image_urls: vec![],
            },
            ChatTurnMessage {
                role: "tool".into(),
                content: "A".repeat(4000),
                reasoning_content: None,
                tool_call_id: Some("c1".into()),
                tool_calls: None,
                image_urls: vec![],
            },
            ChatTurnMessage {
                role: "assistant".into(),
                content: String::new(),
                reasoning_content: Some("Now read main.lua.".into()),
                tool_call_id: None,
                tool_calls: Some(
                    json!([{"id":"c2","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"main.lua\"}"}}]),
                ),
                image_urls: vec![],
            },
            ChatTurnMessage {
                role: "tool".into(),
                content: "NEWEST FILE CONTENT ABCDE".repeat(20),
                reasoning_content: None,
                tool_call_id: Some("c2".into()),
                tool_calls: None,
                image_urls: vec![],
            },
        ];
        // Verify reasoning_content serializes into OpenAI API value.
        assert_eq!(
            msgs[2].to_api_value()["reasoning_content"],
            "First I will list files."
        );

        let (compacted, did_compact) = compact_messages(msgs.clone(), 600, 6);
        assert!(did_compact);
        // Oldest tool result compacted to stub, while newest tool result stays 100% intact.
        assert!(compacted[3]
            .content
            .contains("Earlier tool output compacted"));
        assert_eq!(compacted[5].content, msgs[5].content);
        assert_eq!(
            compacted[4].reasoning_content.as_deref(),
            Some("Now read main.lua.")
        );

        // Adding another step keeps the already-compacted oldest tool stub byte-identical (KV stable).
        let stub_before = compacted[3].content.clone();
        msgs = compacted;
        msgs.push(ChatTurnMessage::text("assistant", ""));
        msgs.push(ChatTurnMessage {
            role: "tool".into(),
            content: "NEXT_RESULT".repeat(40),
            reasoning_content: None,
            tool_call_id: Some("c3".into()),
            tool_calls: None,
            image_urls: vec![],
        });
        let (compacted2, _) = compact_messages(msgs, 600, 6);
        assert_eq!(compacted2[3].content, stub_before);
    }

    #[test]
    fn a_table_costs_more_than_prose_of_the_same_length() {
        let prose = "The driver will call you half an hour before the delivery. ".repeat(20);
        let table = "10003,2026-01-23,58,2404.31,721.84\n".repeat(34);
        assert!((prose.len() / 4).abs_diff(text_tokens(&prose)) < 20);
        // Real models need about one token for each of its 1.1 bytes.
        assert!(text_tokens(&table) * 10 > table.len() * 7);

        assert_eq!(start_within("1234", 2), "12");
        assert_eq!(start_within("ääää", 1), "ää");
        assert_eq!(start_within("abc", 9), "abc");
    }

    fn read_step(n: usize, chars: usize) -> [ChatTurnMessage; 2] {
        let id = format!("c{n}");
        let mut call = ChatTurnMessage::text("assistant", "");
        call.tool_calls = Some(json!([{"id": id, "type": "function", "function":
            {"name": "read_file", "arguments": format!("{{\"path\":\"v{n}.md\"}}")}}]));
        let mut result = ChatTurnMessage::text("tool", format!("file {n} ").repeat(chars / 7));
        result.tool_call_id = Some(id);
        [call, result]
    }

    #[test]
    fn a_job_with_many_files_always_fits_and_remembers_what_it_read() {
        // Sixteen files with a small model: this used to end the answer.
        let budget = 1500;
        let mut messages = vec![
            ChatTurnMessage::text("system", "You are Keel."),
            ChatTurnMessage::text("user", "Summarise every file."),
        ];
        for n in 1..=40 {
            messages.extend(read_step(n, 2600));
            messages = compact_messages(messages, budget, 6).0;
            assert!(estimate_tokens(&messages) <= budget, "step {n}");
            let request = &messages[1];
            assert!(request.content.contains("Summarise every file."));
            assert!(messages
                .last()
                .unwrap()
                .content
                .starts_with(&format!("file {n} ")));
            // Every result still follows the call it answers.
            for pair in messages[2..].chunks(2) {
                assert_eq!(
                    pair[0].tool_calls.as_ref().unwrap()[0]["id"].as_str(),
                    pair[1].tool_call_id.as_deref()
                );
            }
        }
        let request = &messages[1].content;
        assert_eq!(request.matches("Steps you already did").count(), 1);
        assert!(request.contains("v30.md"), "{request}");
        assert!(request.len() < 1500, "{}", request.len());
    }

    #[test]
    fn many_files_read_in_one_step_fit_after_earlier_steps() {
        let mut messages = vec![
            ChatTurnMessage::text("system", "You are Keel."),
            ChatTurnMessage::text("user", "Summarise every file."),
        ];
        messages.extend(read_step(1, 1200));
        messages.extend(read_step(2, 1200));
        let mut call = ChatTurnMessage::text("assistant", "");
        call.tool_calls = Some(json!((0..6)
            .map(|n| json!({"id": format!("b{n}"), "function": {"name": "read_file", "arguments": "{}"}}))
            .collect::<Vec<_>>()));
        messages.push(call);
        for n in 0..6 {
            let mut result = ChatTurnMessage::text("tool", "ä".repeat(4000));
            result.tool_call_id = Some(format!("b{n}"));
            messages.push(result);
        }
        let (fitted, _) = compact_messages(messages, 1500, 6);
        let size = estimate_tokens(&fitted);
        assert!(size <= 1500, "{size}");
        assert_eq!(fitted.iter().filter(|m| m.role == "tool").count(), 6);
    }

    #[test]
    fn synthetic_followup_user_message_does_not_wipe_current_turn_tool_results() {
        let mut messages = vec![
            ChatTurnMessage::text("system", "You are Keel."),
            ChatTurnMessage::text("user", "Old unrelated turn"),
            ChatTurnMessage::text("assistant", "Old reply ".repeat(80)),
            ChatTurnMessage::text("user", "Summarize report.md"),
        ];
        messages.extend(read_step(1, 2000));
        messages.push(ChatTurnMessage::text(
            "user",
            "You have reached the tool step limit for this turn. Write your answer now.",
        ));
        let real_user_idx = 3;
        let (fitted, changed) = compact_messages_preserving_from(messages, 900, 6, real_user_idx);
        assert!(changed);
        assert!(!fitted
            .iter()
            .any(|m| m.content.contains("Old unrelated turn")));
        assert!(fitted
            .iter()
            .any(|m| m.content.contains("Summarize report.md")));
        assert!(fitted.iter().any(|m| m.role == "tool"));
        assert!(fitted
            .iter()
            .any(|m| m.content.contains("reached the tool step limit")));
    }
}
