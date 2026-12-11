//! Which folder a chat started from Keel Mobile works in.
//!
//! A phone can't browse the computer's disk, so a Work or Code chat started
//! from the phone must not open with "no folder selected". It gets the folder
//! the Desktop window is on (the first recent folder that still exists, the
//! same rule `ui/app.js` uses), or a `~/Keel` folder when there is none yet.
//!
//! The phone may switch a chat to another folder, but only to one of these
//! known folders, never to an arbitrary path.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::apps::AppPreset;
use crate::tools::validate_workspace_root;

/// Name of the folder Keel creates in the home folder when nothing else is known.
pub const FALLBACK_FOLDER_NAME: &str = "Keel";

/// Plain Chat has no file tools; every other preset works in a folder.
pub fn needs_folder(preset: AppPreset) -> bool {
    preset != AppPreset::Chat
}

pub fn fallback_folder(home: &Path) -> PathBuf {
    home.join(FALLBACK_FOLDER_NAME)
}

/// Folders a phone may pick, best first: the Desktop's recent folders that
/// still exist (no duplicates), then the fallback folder.
pub fn choosable_folders(recents: &[String], fallback: Option<&Path>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for raw in recents {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        // Same rule the agent applies when a turn starts: a folder that is
        // missing, `/`, or the home folder itself would fail every turn.
        if validate_workspace_root(&path).is_err() {
            continue;
        }
        let key = canonical_or_same(&path);
        if out.iter().any(|p| canonical_or_same(p) == key) {
            continue;
        }
        out.push(path);
    }
    if let Some(fb) = fallback {
        let key = canonical_or_same(fb);
        if !out.iter().any(|p| canonical_or_same(p) == key) {
            out.push(fb.to_path_buf());
        }
    }
    out
}

/// The folder a new phone chat opens in. Does not touch the disk beyond
/// checking which recent folders exist; call [`ensure_folder`] before use.
pub fn default_folder(recents: &[String], fallback: Option<&Path>) -> Option<PathBuf> {
    choosable_folders(recents, fallback).into_iter().next()
}

/// True when `candidate` is one of the folders the phone may pick.
/// Paths are compared after resolving `..` and symlinks, so
/// `/home/me/Projects/app/..` can't sneak in as a different folder.
pub fn is_choosable(candidate: &Path, recents: &[String], fallback: Option<&Path>) -> bool {
    let key = canonical_or_same(candidate);
    choosable_folders(recents, fallback)
        .iter()
        .any(|p| canonical_or_same(p) == key)
}

/// True when `candidate` exists and is one of the choosable folders or lies
/// inside one (used for folders a schedule watches for changes).
pub fn is_inside_choosable(candidate: &Path, recents: &[String], fallback: Option<&Path>) -> bool {
    let Ok(real) = std::fs::canonicalize(candidate) else {
        return false;
    };
    choosable_folders(recents, fallback)
        .iter()
        .any(|p| real.starts_with(canonical_or_same(p)))
}

/// Create the folder if it's missing (only ever needed for the fallback).
pub fn ensure_folder(path: &Path) -> Result<()> {
    if !path.is_dir() {
        std::fs::create_dir_all(path)
            .with_context(|| format!("Could not create folder {}", path.display()))?;
    }
    Ok(())
}

/// Last path component for display ("keel-desktop"), or the whole path.
pub fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn canonical_or_same(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("keel_tf_{label}_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn s(p: &Path) -> String {
        p.display().to_string()
    }

    #[test]
    fn only_chat_works_without_a_folder() {
        assert!(!needs_folder(AppPreset::Chat));
        assert!(needs_folder(AppPreset::General));
        assert!(needs_folder(AppPreset::Code));
        assert!(needs_folder(AppPreset::Sheets));
    }

    #[test]
    fn default_is_first_recent_folder_that_still_exists() {
        let root = temp_dir("default");
        let gone = root.join("deleted-project");
        let live = root.join("live-project");
        std::fs::create_dir_all(&live).unwrap();
        let fb = root.join("Keel");

        let recents = vec![s(&gone), s(&live)];
        assert_eq!(default_folder(&recents, Some(&fb)), Some(live.clone()));

        // Nothing usable in recents: the fallback, even though it doesn't exist yet.
        assert_eq!(default_folder(&[s(&gone)], Some(&fb)), Some(fb.clone()));
        assert_eq!(default_folder(&[], None), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn choosable_list_drops_duplicates_and_blank_entries() {
        let root = temp_dir("dupes");
        let a = root.join("a");
        std::fs::create_dir_all(&a).unwrap();
        let a_again = a.join("..").join("a");
        let fb = root.join("Keel");
        let recents = vec![s(&a), "  ".into(), s(&a_again)];
        assert_eq!(choosable_folders(&recents, Some(&fb)), vec![a, fb]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn phone_can_only_pick_known_folders() {
        let root = temp_dir("pick");
        let project = root.join("project");
        let secret = root.join("secret");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&secret).unwrap();
        let fb = root.join("Keel");
        let recents = vec![s(&project)];

        assert!(is_choosable(&project, &recents, Some(&fb)));
        assert!(is_choosable(&fb, &recents, Some(&fb)));
        // Same folder written another way is still that folder.
        assert!(is_choosable(
            &project.join("..").join("project"),
            &recents,
            Some(&fb)
        ));
        // Anything else is refused, including a parent and a `..` escape.
        assert!(!is_choosable(&secret, &recents, Some(&fb)));
        assert!(!is_choosable(&root, &recents, Some(&fb)));
        assert!(!is_choosable(
            &project.join("..").join("secret"),
            &recents,
            Some(&fb)
        ));
        assert!(!is_choosable(Path::new("/"), &recents, Some(&fb)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn folders_the_agent_would_refuse_are_never_offered() {
        let root = temp_dir("refused");
        let project = root.join("project");
        std::fs::create_dir_all(&project).unwrap();
        let fb = root.join("Keel");
        let mut recents = vec!["/".to_string()];
        if let Some(home) = dirs::home_dir() {
            recents.push(s(&home));
        }
        recents.push(s(&project));
        assert_eq!(default_folder(&recents, Some(&fb)), Some(project.clone()));
        assert_eq!(choosable_folders(&recents, Some(&fb)), vec![project, fb]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn watched_folder_must_be_inside_a_known_folder() {
        let root = temp_dir("inside");
        let project = root.join("project");
        let notes = project.join("notes");
        let secret = root.join("secret");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::create_dir_all(&secret).unwrap();
        let recents = vec![s(&project)];
        assert!(is_inside_choosable(&project, &recents, None));
        assert!(is_inside_choosable(&notes, &recents, None));
        assert!(!is_inside_choosable(&secret, &recents, None));
        assert!(!is_inside_choosable(
            &notes.join("..").join("..").join("secret"),
            &recents,
            None
        ));
        assert!(!is_inside_choosable(
            &project.join("missing"),
            &recents,
            None
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ensure_folder_creates_the_fallback_once() {
        let root = temp_dir("ensure");
        let fb = fallback_folder(&root);
        assert!(!fb.exists());
        ensure_folder(&fb).unwrap();
        assert!(fb.is_dir());
        ensure_folder(&fb).unwrap();
        assert_eq!(display_name(&fb), "Keel");
        let _ = std::fs::remove_dir_all(&root);
    }
}
