//! Notices when someone else changed a folder that a Keelbot job watches.
//! Looking costs no AI time, and the job's own work does not count.
use crate::tools::{StagedEdit, StagedEditKind, StagedEditStatus};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const MAX_WATCH_ENTRIES: usize = 20_000;

/// Zero-token change detector: hashes relative file paths, sizes, and mtimes under `path`.
/// If the hash matches the previous run, a scheduled 24/7 job skips waking the local LLM.
pub fn compute_watch_hash(path: &Path) -> Result<String> {
    Ok(watch_hash(look(path)?.iter()))
}

/// Size and time of every watched file, by path.
pub type WatchedFiles = BTreeMap<String, (u64, u64)>;

/// The folder as a job last dealt with it. `hash` ties it to
/// `HostSchedule::last_watch_hash`, which is all that older versions saved.
#[derive(Serialize, Deserialize)]
pub struct WatchedState {
    pub hash: String,
    pub files: WatchedFiles,
}

fn watched_state_path(data_dir: &Path, schedule_id: &str) -> PathBuf {
    data_dir
        .join("watched_folders")
        .join(format!("{schedule_id}.json"))
}

impl WatchedState {
    pub fn new(files: WatchedFiles) -> Self {
        Self {
            hash: watch_hash(files.iter()),
            files,
        }
    }

    pub fn load(data_dir: &Path, schedule_id: &str) -> Option<Self> {
        crate::projects::valid_id(schedule_id).ok()?;
        let raw = std::fs::read(watched_state_path(data_dir, schedule_id)).ok()?;
        serde_json::from_slice(&raw).ok()
    }

    pub fn save(&self, data_dir: &Path, schedule_id: &str) -> Result<()> {
        crate::projects::valid_id(schedule_id)?;
        crate::projects::write_json(&watched_state_path(data_dir, schedule_id), self)
    }

    pub fn remove(data_dir: &Path, schedule_id: &str) {
        if crate::projects::valid_id(schedule_id).is_err() {
            return;
        }
        let _ = std::fs::remove_file(watched_state_path(data_dir, schedule_id));
    }
}

fn slashed(path: &str) -> String {
    path.replace('\\', "/")
}

/// What a job did in its folder. Without this its own work would start it again.
#[derive(Default)]
pub struct OwnWork {
    /// SHA-256 of the files it saved, by path.
    saved: HashMap<String, String>,
    /// Files it deleted or renamed.
    gone: HashSet<String>,
    /// New name to the name before.
    renamed: HashMap<String, String>,
}

impl OwnWork {
    pub fn from_edits(edits: Vec<StagedEdit>) -> Self {
        let mut own = Self::default();
        for edit in edits {
            let path = slashed(&edit.path);
            match (edit.status, edit.kind) {
                (StagedEditStatus::Applied, StagedEditKind::Delete) => {
                    own.saved.remove(&path);
                    own.renamed.remove(&path);
                    own.gone.insert(path);
                }
                (StagedEditStatus::Applied, StagedEditKind::Rename) => {
                    let Some(to) = edit.new_path.as_deref().map(slashed) else {
                        continue;
                    };
                    if let Some(sha) = own.saved.remove(&path) {
                        own.saved.insert(to.clone(), sha);
                    }
                    let first = own.renamed.remove(&path).unwrap_or_else(|| path.clone());
                    own.gone.remove(&to);
                    own.gone.insert(path);
                    own.renamed.insert(to, first);
                }
                (StagedEditStatus::Applied, _) => {
                    if let Some(sha) = edit.saved_sha256 {
                        own.gone.remove(&path);
                        own.saved.insert(path, sha);
                    }
                }
                // Undo puts the old text back, but with a new time.
                (StagedEditStatus::Reverted, _) => {
                    if let Some(old) = edit.old_content {
                        own.saved
                            .insert(path, crate::tools::file_sha256(old.as_bytes()));
                    }
                }
                _ => {}
            }
        }
        own
    }

    fn saved_as_is(&self, root: &Path, rel: &str) -> bool {
        self.saved.get(&slashed(rel)).is_some_and(|saved| {
            std::fs::read(root.join(rel)).is_ok_and(|now| crate::tools::file_sha256(&now) == *saved)
        })
    }

    /// As [`Self::others_changed`], when only a hash is known of the time before.
    pub fn others_changed_since_hash(&self, root: &Path, before: &str, now: &WatchedFiles) -> bool {
        let others = now.iter().filter(|(rel, _)| !self.saved_as_is(root, rel));
        watch_hash(now.iter()) != before && watch_hash(others) != before
    }

    /// Whether someone else changed the folder between `before` and `now`.
    pub fn others_changed(&self, root: &Path, before: &WatchedFiles, now: &WatchedFiles) -> bool {
        let by_name: HashMap<String, &(u64, u64)> = before
            .iter()
            .map(|(rel, file)| (slashed(rel), file))
            .collect();
        now.iter().any(|(rel, file)| {
            let renamed = || {
                let first = self.renamed.get(&slashed(rel));
                first.and_then(|first| by_name.get(first)) == Some(&file)
            };
            before.get(rel) != Some(file) && !renamed() && !self.saved_as_is(root, rel)
        }) || before
            .keys()
            .any(|rel| !now.contains_key(rel) && !self.gone.contains(&slashed(rel)))
    }
}

pub fn look(path: &Path) -> Result<WatchedFiles> {
    let meta = std::fs::metadata(path).context("watch path does not exist")?;
    let mut entries = WatchedFiles::new();
    if meta.is_file() {
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        entries.insert(".".to_string(), (meta.len(), mtime));
    } else {
        fn walk(root: &Path, dir: &Path, depth: usize, out: &mut WatchedFiles) -> Result<()> {
            if depth > 4 {
                return Ok(());
            }
            let Ok(read) = std::fs::read_dir(dir) else {
                return Ok(());
            };
            for item in read.flatten() {
                // Watching only a part would miss new files without a word.
                if out.len() >= MAX_WATCH_ENTRIES {
                    bail!(
                        "the folder has more than {MAX_WATCH_ENTRIES} files; choose a smaller one"
                    );
                }
                let p = item.path();
                let name = item.file_name().to_string_lossy().into_owned();
                if matches!(
                    name.as_str(),
                    ".git" | "target" | "node_modules" | ".build" | ".DS_Store"
                ) {
                    continue;
                }
                // Office programs leave these while a file is open, and
                // browsers while one is still coming.
                if name.starts_with("~$")
                    || name.starts_with(".~lock.")
                    || name.ends_with(".crdownload")
                    || name.ends_with(".part")
                {
                    continue;
                }
                let Ok(m) = item.metadata() else { continue };
                if m.is_dir() {
                    walk(root, &p, depth + 1, out)?;
                } else if m.is_file() {
                    let rel = p
                        .strip_prefix(root)
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .into_owned();
                    let mtime = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    out.insert(rel, (m.len(), mtime));
                }
            }
            Ok(())
        }
        walk(path, path, 0, &mut entries)?;
    }
    Ok(entries)
}

fn watch_hash<'a>(files: impl Iterator<Item = (&'a String, &'a (u64, u64))>) -> String {
    let mut hasher = Sha256::new();
    for (rel, (len, mtime)) in files {
        hasher.update(rel.as_bytes());
        hasher.update(b":");
        hasher.update(len.to_le_bytes());
        hasher.update(mtime.to_le_bytes());
        hasher.update(b"\n");
    }
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{apply_staged_edit, build_staged_edit, undo_applied_edit};
    use StagedEditKind::*;

    #[test]
    fn only_changes_by_others_count() {
        let dir = std::env::temp_dir().join(format!("keel_watch_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("in")).unwrap();
        for name in ["table.csv", "scan.txt", "old.txt", "in/note.txt"] {
            std::fs::write(dir.join(name), format!("{name}\n")).unwrap();
        }
        let before = look(&dir).unwrap();
        let did = |kind, path: &str, text: Option<&str>, new_path: Option<&str>| {
            let mut edit = build_staged_edit(&dir, kind, path, None, text, new_path).unwrap();
            apply_staged_edit(&dir, &mut edit).unwrap();
            edit
        };
        let mut edits = vec![
            did(Edit, "table.csv", Some("a longer table\n"), None),
            did(Create, "in/report.md", Some("report"), None),
            did(Rename, "scan.txt", None, Some("invoice.txt")),
            did(Rename, "invoice.txt", None, Some("in/invoice 1.txt")),
            did(Rename, "in/report.md", None, Some("in/final.md")),
            did(Delete, "old.txt", None, None),
        ];
        let changed = |edits: &[StagedEdit]| {
            let now = look(&dir).unwrap();
            OwnWork::from_edits(edits.to_vec()).others_changed(&dir, &before, &now)
        };
        assert!(!changed(&edits));
        for left_out in 0..edits.len() {
            let mut fewer = edits.clone();
            fewer.remove(left_out);
            assert!(changed(&fewer), "edit {left_out} must be known");
        }
        undo_applied_edit(&dir, &mut edits[0]).unwrap();
        assert!(!changed(&edits), "undoing is not a change either");

        for (path, text) in [
            ("in/invoice 1.txt", "changed by hand"),
            ("in/final.md", "changed by hand"),
            ("in/note.txt", "changed by hand"),
            ("new.txt", "new"),
        ] {
            let was = std::fs::read(dir.join(path)).ok();
            let time = std::fs::metadata(dir.join(path)).and_then(|m| m.modified());
            std::fs::write(dir.join(path), text).unwrap();
            assert!(changed(&edits), "{path}");
            match was {
                Some(was) => {
                    std::fs::write(dir.join(path), was).unwrap();
                    let file = std::fs::File::options()
                        .write(true)
                        .open(dir.join(path))
                        .unwrap();
                    file.set_modified(time.unwrap()).unwrap();
                }
                None => std::fs::remove_file(dir.join(path)).unwrap(),
            }
            assert!(!changed(&edits), "{path} is as before");
        }
        std::fs::remove_file(dir.join("in/note.txt")).unwrap();
        assert!(changed(&edits), "someone else deleted a file");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn watched_state_rejects_path_traversal_schedule_ids() {
        let dir = std::env::temp_dir().join(format!("keel_watch_id_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("escape.json");
        std::fs::write(&victim, "keep-me").unwrap();

        let state = WatchedState::new(BTreeMap::new());
        assert!(state.save(&dir, "../escape").is_err());
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep-me");
        assert!(WatchedState::load(&dir, "../escape").is_none());

        WatchedState::remove(&dir, "../escape");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep-me");

        std::fs::remove_dir_all(dir).unwrap();
    }
}
