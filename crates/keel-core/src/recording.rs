//! A durable draft keeps partial output and staged edits when generation is stopped.
use crate::agent::AgentEvent;
use crate::sessions::{ChatSession, UiMessage};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Separate narration written before and after a tool step: Code runs say
/// "Now I have the full picture." then call a tool, then "Now implementing."
/// and the saved reply read "...picture.Now implementing.".
pub fn push_paragraph_break(content: &mut String) {
    if content.trim().is_empty() || content.ends_with("\n\n") {
        return;
    }
    content.push_str(if content.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    });
}

fn empty_reply() -> UiMessage {
    UiMessage {
        id: uuid::Uuid::new_v4().to_string(),
        role: "assistant".into(),
        content: String::new(),
        thinking: None,
        tool_calls: vec![],
        attachments: vec![],
        status: "streaming".into(),
    }
}

/// Where new text goes in a reply.
#[derive(Default)]
struct ReplyFlow {
    /// A tool step ran since the last text: the next text starts a new
    /// paragraph instead of running into the previous sentence.
    after_tool: bool,
    thought_after_tool: bool,
}

/// A reply that is still being written.
pub struct ReplyDraft {
    message: UiMessage,
    flow: ReplyFlow,
}

impl Default for ReplyDraft {
    fn default() -> Self {
        Self {
            message: empty_reply(),
            flow: ReplyFlow::default(),
        }
    }
}

impl ReplyDraft {
    pub fn record(&mut self, event: &AgentEvent) {
        self.flow.record(&mut self.message, event);
    }

    /// Whether anything happened that is worth keeping.
    pub fn is_empty(&self) -> bool {
        self.message.content.trim().is_empty() && self.message.tool_calls.is_empty()
    }

    /// The unfinished reply with the reason at its end.
    pub fn end(mut self, status: &str, reason: &str) -> UiMessage {
        end_message(&mut self.message, status, reason);
        self.message
    }
}

impl ReplyFlow {
    fn record(&mut self, message: &mut UiMessage, event: &AgentEvent) {
        match event {
            AgentEvent::ContentDelta { text } => {
                if std::mem::take(&mut self.after_tool) {
                    push_paragraph_break(&mut message.content);
                }
                message.content.push_str(text);
            }
            AgentEvent::ThinkingDelta { text } => {
                let thought = message.thinking.get_or_insert_default();
                if std::mem::take(&mut self.thought_after_tool) {
                    push_paragraph_break(thought);
                }
                thought.push_str(text);
            }
            AgentEvent::ToolCallStart { name, arguments } => {
                self.after_tool = true;
                self.thought_after_tool = true;
                message.tool_calls.push(crate::sessions::UiToolLog {
                    name: name.clone(),
                    arguments: arguments.clone(),
                    result: None,
                    is_error: false,
                    edit_id: None,
                });
            }
            AgentEvent::ToolCallResult {
                name,
                result,
                is_error,
                edit_id,
            } => {
                if let Some(tool) = message
                    .tool_calls
                    .iter_mut()
                    .rev()
                    .find(|t| t.name == *name && t.result.is_none())
                {
                    tool.result = Some(result.clone());
                    tool.is_error = *is_error;
                    tool.edit_id = edit_id.clone();
                }
            }
            AgentEvent::TurnFinished {
                content, thinking, ..
            } => {
                message.content = content.clone();
                message.thinking = thinking.clone();
                message.status = "complete".into();
            }
            _ => {}
        }
    }
}

fn end_message(message: &mut UiMessage, status: &str, reason: &str) {
    message.status = status.into();
    if !message.content.is_empty() {
        message.content.push_str("\n\n");
    }
    message.content.push_str(reason);
}

pub struct TurnRecorder {
    data: PathBuf,
    pub session: ChatSession,
    last_save: Instant,
    flow: ReplyFlow,
}
impl TurnRecorder {
    pub fn new(data: &Path, mut session: ChatSession) -> anyhow::Result<Self> {
        session.messages.push(empty_reply());
        crate::sessions::save_session(data, &session)?;
        Ok(Self {
            data: data.to_path_buf(),
            session,
            last_save: Instant::now(),
            flow: ReplyFlow::default(),
        })
    }
    pub fn record(&mut self, event: &AgentEvent) -> anyhow::Result<()> {
        let message = self.session.messages.last_mut().expect("draft message");
        self.flow.record(message, event);
        if let AgentEvent::StagedEditAdded { edit } = event {
            crate::tools::upsert_staged_edit(&mut self.session.staged_edits, edit.clone());
        }
        let durable = matches!(
            event,
            AgentEvent::ToolCallResult { .. }
                | AgentEvent::StagedEditAdded { .. }
                | AgentEvent::TurnFinished { .. }
                | AgentEvent::ApprovalRequired { .. }
        );
        if durable || self.last_save.elapsed() >= Duration::from_millis(250) {
            crate::sessions::save_session(&self.data, &self.session)?;
            self.last_save = Instant::now();
        }
        Ok(())
    }
    pub fn fail(&mut self, reason: &str) -> anyhow::Result<()> {
        if let Some(message) = self.session.messages.last_mut() {
            end_message(message, "failed", reason);
        }
        crate::sessions::save_session(&self.data, &self.session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_after_a_tool_step_starts_a_new_paragraph() {
        let data = std::env::temp_dir().join(format!("keel-rec-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&data).unwrap();
        let session = ChatSession {
            id: "t".into(),
            title: "t".into(),
            app_preset: crate::apps::AppPreset::Code,
            workspace_path: None,
            keel_session_log: None,
            code_checkout: None,
            applied_code_patch: None,
            last_code_test: None,
            project_id: None,
            pinned: false,
            staged_edits: vec![],
            updated_at: 0,
            allowed_tools: Vec::new(),
            allowed_tools_workspace: None,
            accounts: Vec::new(),
            scheduled: false,
            messages: vec![],
        };
        let mut recorder = TurnRecorder::new(&data, session).unwrap();
        let say = |r: &mut TurnRecorder, t: &str| {
            r.record(&AgentEvent::ContentDelta { text: t.into() })
                .unwrap()
        };
        say(&mut recorder, "Now I have the full ");
        say(&mut recorder, "picture.");
        let think = |r: &mut TurnRecorder, t: &str| {
            r.record(&AgentEvent::ThinkingDelta { text: t.into() })
                .unwrap()
        };
        think(&mut recorder, "Read.");

        recorder
            .record(&AgentEvent::ToolCallStart {
                name: "read_file".into(),
                arguments: serde_json::json!({"path": "a.rs"}),
            })
            .unwrap();
        think(&mut recorder, "Check");
        think(&mut recorder, " result.");
        assert_eq!(
            recorder
                .session
                .messages
                .last()
                .unwrap()
                .thinking
                .as_deref(),
            Some("Read.\n\nCheck result.")
        );
        say(&mut recorder, "Now implementing.");
        let content = &recorder.session.messages.last().unwrap().content;
        assert_eq!(content, "Now I have the full picture.\n\nNow implementing.");
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn paragraph_break_is_not_doubled_or_leading() {
        let mut empty = String::new();
        push_paragraph_break(&mut empty);
        assert_eq!(empty, "");
        let mut one = "Done.\n".to_string();
        push_paragraph_break(&mut one);
        assert_eq!(one, "Done.\n\n");
        let mut two = "Done.\n\n".to_string();
        push_paragraph_break(&mut two);
        assert_eq!(two, "Done.\n\n");
    }
}
