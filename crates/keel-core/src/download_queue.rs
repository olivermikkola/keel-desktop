use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::models::{clear_pending_download, pending_downloads, record_pending_download};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadQueueStatus {
    Queued,
    Downloading,
    Paused,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadQueueItem {
    pub model_id: String,
    pub name: String,
    pub status: DownloadQueueStatus,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub error: Option<String>,
    pub enqueued_at: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadQueueSnapshot {
    pub active_model_id: Option<String>,
    pub paused: bool,
    pub items: Vec<DownloadQueueItem>,
}

/// Pure in-memory state machine for a FIFO background model download queue.
///
/// The queue runs one catalog download at a time while letting users enqueue
/// additional models, pause/resume the queue, prioritize a waiting model, or
/// cancel an active or waiting item. Disk persistence reuses `pending-downloads.json`
/// so interrupted or queued downloads automatically resume on next launch.
#[derive(Debug, Clone, Default)]
pub struct DownloadQueueState {
    paused: bool,
    items: Vec<DownloadQueueItem>,
}

impl DownloadQueueState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn snapshot(&self) -> DownloadQueueSnapshot {
        let active_model_id = self
            .items
            .iter()
            .find(|item| item.status == DownloadQueueStatus::Downloading)
            .map(|item| item.model_id.clone());
        DownloadQueueSnapshot {
            active_model_id,
            paused: self.paused,
            items: self.items.clone(),
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn contains(&self, model_id: &str) -> bool {
        self.items.iter().any(|item| item.model_id == model_id)
    }

    /// Adds a model to the queue. If the model is already queued or downloading,
    /// returns `false` without duplicating it. If it was previously paused or
    /// failed, resets it to `Queued` and clears its error.
    pub fn enqueue(&mut self, model_id: &str, name: &str, total_bytes: Option<u64>) -> bool {
        if let Some(existing) = self.items.iter_mut().find(|item| item.model_id == model_id) {
            match existing.status {
                DownloadQueueStatus::Queued | DownloadQueueStatus::Downloading => return false,
                DownloadQueueStatus::Paused | DownloadQueueStatus::Failed => {
                    existing.status = DownloadQueueStatus::Queued;
                    existing.error = None;
                    if existing.total_bytes.is_none() {
                        existing.total_bytes = total_bytes;
                    }
                    return true;
                }
            }
        }
        self.items.push(DownloadQueueItem {
            model_id: model_id.to_string(),
            name: name.to_string(),
            status: DownloadQueueStatus::Queued,
            downloaded_bytes: 0,
            total_bytes,
            error: None,
            enqueued_at: now_epoch(),
        });
        true
    }

    /// Removes `model_id` from the queue. Returns `(removed, was_active)`.
    pub fn cancel(&mut self, model_id: &str) -> (bool, bool) {
        let Some(idx) = self.items.iter().position(|item| item.model_id == model_id) else {
            return (false, false);
        };
        let was_active = self.items[idx].status == DownloadQueueStatus::Downloading;
        self.items.remove(idx);
        (true, was_active)
    }

    /// Moves a waiting (`Queued`) item to the front of the waiting queue (right
    /// behind any currently downloading item). Returns `true` if the order changed.
    pub fn prioritize(&mut self, model_id: &str) -> bool {
        let Some(idx) = self.items.iter().position(|item| item.model_id == model_id) else {
            return false;
        };
        if self.items[idx].status != DownloadQueueStatus::Queued {
            return false;
        }
        let target = self
            .items
            .iter()
            .position(|item| item.status != DownloadQueueStatus::Downloading)
            .unwrap_or(0);
        if idx <= target {
            return false;
        }
        let item = self.items.remove(idx);
        self.items.insert(target, item);
        true
    }

    /// Pauses the queue. Any currently downloading item is marked `Paused` when
    /// the worker acknowledges the pause signal (or immediately via `mark_paused`).
    /// Returns `true` if a download was actively running.
    pub fn pause(&mut self) -> bool {
        self.paused = true;
        self.items
            .iter()
            .any(|item| item.status == DownloadQueueStatus::Downloading)
    }

    /// Resumes the queue and moves any `Paused` items back to `Queued` in order.
    pub fn resume(&mut self) {
        self.paused = false;
        for item in &mut self.items {
            if item.status == DownloadQueueStatus::Paused {
                item.status = DownloadQueueStatus::Queued;
                item.error = None;
            }
        }
    }

    /// Returns the next `model_id` ready to start, or `None` if paused, if a
    /// download is already running, or if no items are `Queued`.
    pub fn next_queued(&self) -> Option<String> {
        if self.paused {
            return None;
        }
        if self
            .items
            .iter()
            .any(|item| item.status == DownloadQueueStatus::Downloading)
        {
            return None;
        }
        self.items
            .iter()
            .find(|item| item.status == DownloadQueueStatus::Queued)
            .map(|item| item.model_id.clone())
    }

    pub fn mark_downloading(&mut self, model_id: &str) -> bool {
        let Some(item) = self.items.iter_mut().find(|i| i.model_id == model_id) else {
            return false;
        };
        item.status = DownloadQueueStatus::Downloading;
        item.error = None;
        true
    }

    pub fn update_progress(
        &mut self,
        model_id: &str,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    ) {
        if let Some(item) = self.items.iter_mut().find(|i| i.model_id == model_id) {
            item.downloaded_bytes = downloaded_bytes;
            if let Some(total) = total_bytes {
                item.total_bytes = Some(total);
            }
        }
    }

    pub fn mark_paused(&mut self, model_id: &str) {
        if let Some(item) = self.items.iter_mut().find(|i| i.model_id == model_id) {
            item.status = DownloadQueueStatus::Paused;
            item.error = None;
        }
    }

    pub fn requeue(&mut self, model_id: &str) {
        if let Some(item) = self.items.iter_mut().find(|i| i.model_id == model_id) {
            item.status = DownloadQueueStatus::Queued;
            item.error = None;
        }
    }

    pub fn mark_failed(&mut self, model_id: &str, error: String) {
        if let Some(item) = self.items.iter_mut().find(|i| i.model_id == model_id) {
            item.status = DownloadQueueStatus::Failed;
            item.error = Some(error);
        }
    }

    pub fn mark_completed(&mut self, model_id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.model_id != model_id);
        self.items.len() != before
    }
}

/// Loads persisted `pending-downloads.json` entries into `queue`, resolving
/// display names and byte sizes from `resolve_meta`. Entries whose model is
/// unknown or already installed are dropped from disk without touching the network.
pub fn hydrate_queue_from_disk<F>(
    data_dir: &Path,
    queue: &mut DownloadQueueState,
    mut resolve_meta: F,
) -> Vec<String>
where
    F: FnMut(&str) -> Option<(String, Option<u64>, bool)>,
{
    let pending = pending_downloads(data_dir);
    let mut enqueued = Vec::new();
    for entry in pending {
        match resolve_meta(&entry.model_id) {
            Some((name, total_bytes, already_installed)) if !already_installed => {
                if queue.enqueue(&entry.model_id, &name, total_bytes) {
                    enqueued.push(entry.model_id);
                }
            }
            _ => {
                let _ = clear_pending_download(data_dir, &entry.model_id);
            }
        }
    }
    enqueued
}

/// Persists `model_id` into `pending-downloads.json` when enqueued.
pub fn persist_enqueued_download(data_dir: &Path, model_id: &str) -> Result<()> {
    record_pending_download(data_dir, model_id)
}

/// Removes `model_id` from `pending-downloads.json` when finished or cancelled.
pub fn remove_persisted_download(data_dir: &Path, model_id: &str) -> Result<()> {
    clear_pending_download(data_dir, model_id)
}

fn now_epoch() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "keel-dl-queue-{name}-{}-{}",
            std::process::id(),
            now_epoch()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fifo_enqueue_deduplicates_and_requeues_failed_items() {
        let mut q = DownloadQueueState::new();
        assert!(q.enqueue("lfm3-1.7b", "LFM3 1.7B", Some(1000)));
        assert!(q.enqueue("bonsai-4b", "Bonsai 4B", Some(2000)));
        // Duplicate while queued is ignored.
        assert!(!q.enqueue("lfm3-1.7b", "LFM3 1.7B", Some(1000)));

        assert_eq!(q.next_queued().as_deref(), Some("lfm3-1.7b"));
        assert!(q.mark_downloading("lfm3-1.7b"));
        // Cannot start second while first is downloading.
        assert_eq!(q.next_queued(), None);
        // Duplicate while downloading is ignored.
        assert!(!q.enqueue("lfm3-1.7b", "LFM3 1.7B", Some(1000)));

        q.update_progress("lfm3-1.7b", 400, Some(1000));
        q.mark_failed("lfm3-1.7b", "network timeout".into());
        assert_eq!(q.snapshot().items[0].status, DownloadQueueStatus::Failed);
        // Next queued skips failed item and runs bonsai-4b.
        assert_eq!(q.next_queued().as_deref(), Some("bonsai-4b"));

        // Re-enqueueing failed item resets it to Queued and clears error.
        assert!(q.enqueue("lfm3-1.7b", "LFM3 1.7B", Some(1000)));
        assert_eq!(q.snapshot().items[0].status, DownloadQueueStatus::Queued);
        assert_eq!(q.snapshot().items[0].error, None);
    }

    #[test]
    fn cancel_reports_active_vs_waiting_and_prioritize_reorders_waiting() {
        let mut q = DownloadQueueState::new();
        q.enqueue("a", "A", None);
        q.enqueue("b", "B", None);
        q.enqueue("c", "C", None);
        q.mark_downloading("a");

        // Move 'c' ahead of 'b', behind active 'a'.
        assert!(q.prioritize("c"));
        let ids: Vec<_> = q.snapshot().items.into_iter().map(|i| i.model_id).collect();
        assert_eq!(ids, vec!["a", "c", "b"]);

        // Cannot prioritize active item.
        assert!(!q.prioritize("a"));

        // Cancelling waiting item reports was_active = false.
        assert_eq!(q.cancel("b"), (true, false));
        // Cancelling active item reports was_active = true.
        assert_eq!(q.cancel("a"), (true, true));
        // Cancelling missing item reports (false, false).
        assert_eq!(q.cancel("missing"), (false, false));

        assert_eq!(q.next_queued().as_deref(), Some("c"));
    }

    #[test]
    fn pause_and_resume_preserves_queue_order_and_progress() {
        let mut q = DownloadQueueState::new();
        q.enqueue("m1", "Model 1", Some(500));
        q.enqueue("m2", "Model 2", Some(900));
        q.mark_downloading("m1");
        q.update_progress("m1", 250, Some(500));

        assert!(q.pause());
        q.mark_paused("m1");
        assert!(q.is_paused());
        assert_eq!(q.next_queued(), None);

        q.resume();
        assert!(!q.is_paused());
        assert_eq!(q.next_queued().as_deref(), Some("m1"));
        assert_eq!(q.snapshot().items[0].downloaded_bytes, 250);
    }

    #[test]
    fn hydrate_from_disk_loads_unfinished_and_prunes_installed_or_unknown() {
        let dir = temp_dir("hydrate");
        persist_enqueued_download(&dir, "already-installed").unwrap();
        persist_enqueued_download(&dir, "unknown-model").unwrap();
        persist_enqueued_download(&dir, "bonsai-4b").unwrap();

        let mut q = DownloadQueueState::new();
        let added = hydrate_queue_from_disk(&dir, &mut q, |id| match id {
            "already-installed" => Some(("Installed".into(), Some(100), true)),
            "bonsai-4b" => Some(("Bonsai 4B".into(), Some(1200), false)),
            _ => None,
        });
        assert_eq!(added, vec!["bonsai-4b"]);
        assert_eq!(q.snapshot().items.len(), 1);
        assert_eq!(q.snapshot().items[0].model_id, "bonsai-4b");

        // Disk file should have pruned already-installed and unknown-model.
        let remaining = pending_downloads(&dir);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].model_id, "bonsai-4b");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pause_then_immediate_resume_requeues_and_preserves_progress() {
        let mut q = DownloadQueueState::new();
        q.enqueue("m1", "Model 1", Some(1000));
        q.mark_downloading("m1");
        q.update_progress("m1", 320, Some(1000));

        assert!(q.pause());
        // User resumes before the active worker unwinds from DownloadPaused.
        q.resume();
        assert!(!q.is_paused());
        q.requeue("m1");

        assert_eq!(q.next_queued().as_deref(), Some("m1"));
        assert_eq!(q.snapshot().items[0].status, DownloadQueueStatus::Queued);
        assert_eq!(q.snapshot().items[0].downloaded_bytes, 320);
        assert_eq!(q.snapshot().items[0].total_bytes, Some(1000));
    }

    #[test]
    fn update_progress_updates_downloaded_and_total_bytes() {
        let mut q = DownloadQueueState::new();
        q.enqueue("m1", "Model 1", None);
        q.mark_downloading("m1");
        q.update_progress("m1", 128, Some(512));
        q.update_progress("m1", 256, None);

        let item = &q.snapshot().items[0];
        assert_eq!(item.downloaded_bytes, 256);
        assert_eq!(item.total_bytes, Some(512));
    }
}
