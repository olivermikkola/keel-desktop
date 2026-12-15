//! The session plan: a short checklist the model maintains while it works.
//!
//! Shape and wording follow Keel Code's `todo_write` (`keel-agent/src/plan.rs`)
//! on purpose — Desktop is supposed to move toward driving Keel Code, so the
//! plan a phone renders should not change shape when that happens.
//!
//! The tool is a state edit, not a side effect: it changes nothing on disk and
//! needs no approval, so it stays available in read-only policies.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

/// A phone strip shows five steps; a plan longer than this is not a plan.
pub const MAX_STEPS: usize = 20;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TodoItem {
    pub description: String,
    pub status: TodoStatus,
}

/// The OpenAI tool definition. `allowed_tools` decides which presets see it.
pub fn spec() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "todo_write",
            "description": "Keep a short task checklist for this session. Whole-list replacement: send every step with its status ('pending', 'in_progress', 'completed'). Use it for multi-step work — mark a step in progress before starting it and completed when it is done.",
            "parameters": {
                "type": "object",
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "description": { "type": "string" },
                                "status": {
                                    "type": "string",
                                    "enum": ["pending", "in_progress", "completed"]
                                }
                            },
                            "required": ["description", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }
        }
    })
}

/// Parses and validates a `todo_write` call. Rejections are the model's to fix:
/// empty steps, duplicate steps and a list longer than [`MAX_STEPS`].
pub fn parse(arguments: &Value) -> Result<Vec<TodoItem>> {
    let array = arguments
        .get("todos")
        .and_then(Value::as_array)
        .context("todo_write needs a `todos` array")?;
    if array.len() > MAX_STEPS {
        bail!(
            "todo_write takes at most {MAX_STEPS} steps; merge related ones (got {})",
            array.len()
        );
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut items = Vec::with_capacity(array.len());
    for value in array {
        let description = value
            .get("description")
            .and_then(Value::as_str)
            .context("every todo needs a string `description`")?
            .trim()
            .to_string();
        if description.is_empty() {
            bail!("todo description must not be empty");
        }
        if !seen.insert(description.clone()) {
            bail!("duplicate todo: `{description}`");
        }
        let status = match value
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("pending")
        {
            "in_progress" => TodoStatus::InProgress,
            "completed" => TodoStatus::Completed,
            _ => TodoStatus::Pending,
        };
        items.push(TodoItem {
            description,
            status,
        });
    }
    Ok(items)
}

/// What the model reads back: counts, not the list it just sent.
pub fn summary(items: &[TodoItem]) -> String {
    if items.is_empty() {
        return "Plan cleared.".to_string();
    }
    let done = items
        .iter()
        .filter(|item| item.status == TodoStatus::Completed)
        .count();
    let running = items
        .iter()
        .filter(|item| item.status == TodoStatus::InProgress)
        .count();
    let pending = items.len() - done - running;
    format!(
        "Plan: {done} done, {running} in progress, {pending} pending ({} steps).",
        items.len()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(description: &str, status: &str) -> Value {
        json!({ "description": description, "status": status })
    }

    #[test]
    fn parses_a_plan_in_order() {
        let items = parse(&json!({
            "todos": [
                item("Read the charge path", "completed"),
                item("Thread the key", "in_progress"),
                item("Run the tests", "pending"),
            ]
        }))
        .unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[1].description, "Thread the key");
        assert_eq!(items[1].status, TodoStatus::InProgress);
        assert_eq!(items[2].status, TodoStatus::Pending);
    }

    #[test]
    fn unknown_status_falls_back_to_pending() {
        let items = parse(&json!({ "todos": [item("Step", "somehow")] })).unwrap();
        assert_eq!(items[0].status, TodoStatus::Pending);
    }

    #[test]
    fn rejects_empty_duplicate_and_oversized_plans() {
        assert!(parse(&json!({ "todos": [item("   ", "pending")] })).is_err());
        assert!(parse(&json!({
            "todos": [item("Same", "pending"), item("Same", "completed")]
        }))
        .is_err());
        let many: Vec<Value> = (0..=MAX_STEPS)
            .map(|i| item(&format!("s{i}"), "pending"))
            .collect();
        assert!(parse(&json!({ "todos": many })).is_err());
        assert!(parse(&json!({})).is_err());
    }

    #[test]
    fn description_is_trimmed() {
        let items = parse(&json!({ "todos": [item("  Cut the trees  ", "pending")] })).unwrap();
        assert_eq!(items[0].description, "Cut the trees");
    }

    #[test]
    fn summary_counts_by_status() {
        let items = parse(&json!({
            "todos": [
                item("a", "completed"),
                item("b", "in_progress"),
                item("c", "pending"),
            ]
        }))
        .unwrap();
        assert_eq!(
            summary(&items),
            "Plan: 1 done, 1 in progress, 1 pending (3 steps)."
        );
        assert_eq!(summary(&[]), "Plan cleared.");
    }

    #[test]
    fn spec_is_a_function_named_todo_write() {
        let spec = spec();
        assert_eq!(spec["function"]["name"], "todo_write");
        assert_eq!(
            spec["function"]["parameters"]["properties"]["todos"]["items"]["required"],
            json!(["description", "status"])
        );
    }
}
