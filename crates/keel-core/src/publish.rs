//! Guided branch, commit, push, and GitHub pull request flow for Desktop Code.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishStatus {
    pub repo_root: String,
    pub branch: String,
    pub head: String,
    pub dirty_files: Vec<String>,
    pub remote_name: Option<String>,
    pub remote_url: Option<String>,
    pub gh_available: bool,
    pub gh_authenticated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishPlan {
    pub branch_name: String,
    pub commit_message: String,
    pub pr_title: String,
    pub pr_body: String,
    pub push_remote: bool,
    pub open_pr: bool,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishResult {
    pub branch: String,
    pub commit_sha: String,
    pub pushed: bool,
    pub pr_url: Option<String>,
    pub next_command: Option<String>,
}

pub fn inspect_repo(folder: &Path) -> Result<PublishStatus> {
    let folder = crate::tools::validate_workspace_root(folder)?;
    let root = crate::tools::plain_path(
        PathBuf::from(text(&folder, ["rev-parse", "--show-toplevel"])?.trim_end())
            .canonicalize()?,
    );
    let branch = text(&root, ["rev-parse", "--abbrev-ref", "HEAD"])?
        .trim()
        .to_owned();
    let head = text(&root, ["rev-parse", "--short", "HEAD"])?
        .trim()
        .to_owned();
    let porcelain = text(
        &root,
        ["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    let dirty_files = parse_porcelain_z(&porcelain);
    let remote_name = text(&root, ["remote"]).ok().and_then(|out| {
        let names: Vec<_> = out
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if names.contains(&"origin") {
            Some("origin".to_owned())
        } else {
            names.first().map(|s| (*s).to_owned())
        }
    });
    let remote_url = remote_name.as_deref().and_then(|name| {
        text(&root, ["remote", "get-url", name])
            .ok()
            .map(|url| redact_remote_url(url.trim()))
    });
    let gh_available = crate::appimage::std_command("gh")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    let gh_authenticated = gh_available
        && crate::appimage::std_command("gh")
            .args(["auth", "status"])
            .output()
            .is_ok_and(|o| o.status.success());

    Ok(PublishStatus {
        repo_root: root.to_string_lossy().into_owned(),
        branch,
        head,
        dirty_files,
        remote_name,
        remote_url,
        gh_available,
        gh_authenticated,
    })
}

/// Keel Code keeps per-project state (session recordings with the whole
/// conversation, a file tree cache) in `.keel/` at the project root. It is
/// never part of the user's change, so publishing must not commit it.
pub const KEEL_STATE_DIR: &str = ".keel";
pub const KEEL_STATE_EXCLUDE: &str = ":(exclude).keel";

pub fn is_keel_state(path: &str) -> bool {
    let path = path.trim_matches('"');
    path == KEEL_STATE_DIR || path.starts_with(".keel/")
}

fn parse_porcelain_z(porcelain: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = porcelain.split('\0');
    while let Some(entry) = iter.next() {
        if entry.len() <= 3 {
            continue;
        }
        let xy = &entry[..2];
        let path = &entry[3..];
        if xy.contains('R') || xy.contains('C') {
            let _ = iter.next();
        }
        if !is_keel_state(path) {
            out.push(path.to_owned());
        }
    }
    out
}

pub fn publish_changes(
    folder: &Path,
    plan: &PublishPlan,
    test_passed: Option<bool>,
) -> Result<PublishResult> {
    if test_passed == Some(false) {
        bail!("The latest test check failed. Fix the failure and re-run tests before publishing.");
    }
    let status = inspect_repo(folder)?;
    let root = PathBuf::from(&status.repo_root);
    let branch = plan.branch_name.trim();
    if branch.is_empty() {
        bail!("Enter a feature branch name before publishing.");
    }
    if matches!(branch, "main" | "master" | "HEAD") {
        bail!("Choose a feature branch name instead of publishing directly to `{branch}`.");
    }
    run(&root, ["check-ref-format", "--branch", branch])
        .with_context(|| format!("`{branch}` is not a valid Git branch name"))?;

    let message = plan.commit_message.trim();
    if message.is_empty() {
        bail!("Enter a commit message before publishing.");
    }
    if status.dirty_files.is_empty() {
        bail!("There are no uncommitted changes to publish.");
    }

    let scoped: Vec<&str> = plan
        .files
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    let scoped_dirty: Vec<&str> = scoped
        .iter()
        .copied()
        .filter(|p| status.dirty_files.iter().any(|d| d == p))
        .collect();
    if !scoped.is_empty() && scoped_dirty.is_empty() {
        bail!("None of the applied patch files have uncommitted changes to publish.");
    }

    if status.branch != branch {
        let branch_exists = git(&root)
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .status()
            .is_ok_and(|s| s.success());
        if branch_exists {
            bail!("Branch `{branch}` already exists. Choose a fresh branch name.");
        }
        run(&root, ["checkout", "-b", branch])?;
    }

    if scoped_dirty.is_empty() {
        run(&root, ["add", "--all", "--", ".", KEEL_STATE_EXCLUDE])?;
        run(&root, ["commit", "-m", message])?;
    } else {
        let mut add_args: Vec<&OsStr> = vec![
            OsStr::new("--literal-pathspecs"),
            OsStr::new("add"),
            OsStr::new("-A"),
            OsStr::new("--"),
        ];
        for path in &scoped_dirty {
            add_args.push(OsStr::new(path));
        }
        run(&root, add_args)?;
        let staged = text(
            &root,
            [
                "--literal-pathspecs",
                "diff",
                "--cached",
                "--name-only",
                "--",
            ]
            .into_iter()
            .chain(scoped_dirty.iter().copied()),
        )?;
        if staged.trim().is_empty() {
            bail!("None of the applied patch files have uncommitted changes to publish.");
        }
        let mut commit_args: Vec<&OsStr> = vec![
            OsStr::new("--literal-pathspecs"),
            OsStr::new("commit"),
            OsStr::new("-m"),
            OsStr::new(message),
            OsStr::new("--"),
        ];
        for path in &scoped_dirty {
            commit_args.push(OsStr::new(path));
        }
        run(&root, commit_args)?;
    }
    let commit_sha = text(&root, ["rev-parse", "--short", "HEAD"])?
        .trim()
        .to_owned();

    let mut pushed = false;
    let mut pr_url = None;
    let mut next_command = None;

    if plan.push_remote {
        let remote = status
            .remote_name
            .as_deref()
            .context("This repository has no Git remote configured.")?;
        run(&root, ["push", "-u", remote, branch])?;
        pushed = true;

        let title = if plan.pr_title.trim().is_empty() {
            message
        } else {
            plan.pr_title.trim()
        };
        let body = plan.pr_body.trim();
        if plan.open_pr && status.gh_authenticated {
            let output = crate::appimage::std_command("gh")
                .current_dir(&root)
                .env("GH_PROMPT_DISABLED", "1")
                .args([
                    "pr", "create", "--head", branch, "--title", title, "--body", body,
                ])
                .output()
                .context("Could not start GitHub CLI (`gh`)")?;
            if !output.status.success() {
                bail!(
                    "Branch pushed, but `gh pr create` failed: {}",
                    redact_credentials_in_text(String::from_utf8_lossy(&output.stderr).trim())
                );
            }
            let url = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if !url.is_empty() {
                pr_url = Some(url);
            }
        } else {
            next_command = Some(format!(
                "gh pr create --head {} --title {}",
                shell_quote(branch),
                shell_quote(title)
            ));
        }
    }

    Ok(PublishResult {
        branch: branch.to_owned(),
        commit_sha,
        pushed,
        pr_url,
        next_command,
    })
}

fn redact_remote_url(raw: &str) -> String {
    if let Ok(mut parsed) = reqwest::Url::parse(raw.trim()) {
        if !parsed.username().is_empty() || parsed.password().is_some() {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
        }
        return parsed.to_string();
    }
    raw.to_owned()
}

fn redact_credentials_in_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for token in text.split_inclusive(char::is_whitespace) {
        let trimmed = token.trim_end();
        let trailing = &token[trimmed.len()..];
        let clean = trimmed.trim_matches(|c| matches!(c, '\'' | '"' | '`' | '(' | ')'));
        if clean.contains("://") && clean.contains('@') {
            out.push_str(&trimmed.replace(clean, &redact_remote_url(clean)));
        } else {
            out.push_str(trimmed);
        }
        out.push_str(trailing);
    }
    out
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn git(folder: &Path) -> Command {
    let mut command = crate::appimage::std_command("git");
    command
        .arg("-C")
        .arg(folder)
        .args([
            "-c",
            if cfg!(windows) {
                "core.hooksPath=NUL"
            } else {
                "core.hooksPath=/dev/null"
            },
            "-c",
            "core.fsmonitor=false",
        ])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn run<I, S>(folder: &Path, args: I) -> Result<Output>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let output = git(folder)
        .args(args)
        .output()
        .context("Could not start Git")?;
    if !output.status.success() {
        bail!(
            "Git could not complete the operation: {}",
            redact_credentials_in_text(String::from_utf8_lossy(&output.stderr).trim())
        );
    }
    Ok(output)
}

fn text<I, S>(folder: &Path, args: I) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    String::from_utf8(run(folder, args)?.stdout)
        .context("Git returned text that Keel could not display")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guided_publish_enforces_test_gate_blocks_main_and_pushes_feature_branch() {
        let scratch =
            std::env::temp_dir().join(format!("keel-publish-test-{}", uuid::Uuid::new_v4()));
        let remote = scratch.join("remote.git");
        let repo = scratch.join("repo");
        std::fs::create_dir_all(&remote).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        run(&remote, ["init", "--bare", "-q"]).unwrap();
        run(&repo, ["init", "-q"]).unwrap();
        run(&repo, ["config", "user.name", "Keel Test"]).unwrap();
        run(&repo, ["config", "user.email", "test@example.invalid"]).unwrap();
        run(&repo, ["config", "commit.gpgsign", "false"]).unwrap();
        std::fs::write(repo.join("app.txt"), "v1\n").unwrap();
        run(&repo, ["add", "--all"]).unwrap();
        run(&repo, ["commit", "-qm", "Initial"]).unwrap();
        run(
            &repo,
            [
                OsStr::new("remote"),
                OsStr::new("add"),
                OsStr::new("origin"),
                remote.as_os_str(),
            ],
        )
        .unwrap();
        std::fs::write(repo.join("app.txt"), "v2\n").unwrap();

        let status = inspect_repo(&repo).unwrap();
        assert_eq!(status.dirty_files, vec!["app.txt"]);
        assert_eq!(status.remote_name.as_deref(), Some("origin"));

        let plan = PublishPlan {
            branch_name: "fix/v2".into(),
            commit_message: "Update app to v2".into(),
            pr_title: "Update app to v2".into(),
            pr_body: "## Summary\n- Update app".into(),
            push_remote: true,
            open_pr: false,
            files: vec!["app.txt".into()],
        };
        assert!(publish_changes(&repo, &plan, Some(false))
            .unwrap_err()
            .to_string()
            .contains("test check failed"));

        let main_plan = PublishPlan {
            branch_name: "main".into(),
            ..plan.clone()
        };
        assert!(publish_changes(&repo, &main_plan, Some(true))
            .unwrap_err()
            .to_string()
            .contains("feature branch"));

        let published = publish_changes(&repo, &plan, Some(true)).unwrap();
        assert_eq!(published.branch, "fix/v2");
        assert!(published.pushed);
        assert!(published
            .next_command
            .as_deref()
            .is_some_and(|cmd| cmd.contains("gh pr create --head 'fix/v2'")));
        let remote_ref = text(&remote, ["rev-parse", "--short", "refs/heads/fix/v2"]).unwrap();
        assert_eq!(remote_ref.trim(), published.commit_sha);

        assert_eq!(
            redact_remote_url("https://user:secret@github.com/org/repo.git"),
            "https://github.com/org/repo.git"
        );
        assert_eq!(
            redact_remote_url("https://github.com/org/repo@tag.git"),
            "https://github.com/org/repo@tag.git"
        );
        assert!(!redact_credentials_in_text(
            "fatal: unable to access 'https://tok:ghp_secret@github.com/o/r.git/'"
        )
        .contains("ghp_secret"));
        std::fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn publishing_a_keel_cli_run_never_commits_its_session_recordings() {
        // Code mode on the Keel CLI writes files directly, so no applied-patch
        // file list reaches publish and it stages the whole tree. Keel Code also
        // leaves `.keel/recordings/*.keelrec` (the full conversation) in the repo.
        let scratch =
            std::env::temp_dir().join(format!("keel-publish-keel-dir-{}", uuid::Uuid::new_v4()));
        let repo = scratch.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run(&repo, ["init", "-q"]).unwrap();
        run(&repo, ["config", "user.name", "Keel Test"]).unwrap();
        run(&repo, ["config", "user.email", "test@example.invalid"]).unwrap();
        run(&repo, ["config", "commit.gpgsign", "false"]).unwrap();
        std::fs::write(repo.join("app.txt"), "v1\n").unwrap();
        run(&repo, ["add", "--all"]).unwrap();
        run(&repo, ["commit", "-qm", "Initial"]).unwrap();

        std::fs::write(repo.join("app.txt"), "v2\n").unwrap();
        std::fs::create_dir_all(repo.join(".keel/recordings")).unwrap();
        std::fs::write(
            repo.join(".keel/recordings/session-1.keelrec"),
            "{\"role\":\"user\",\"content\":\"private prompt\"}\n",
        )
        .unwrap();
        std::fs::write(repo.join(".keel/tree.json"), "{}").unwrap();

        let status = inspect_repo(&repo).unwrap();
        assert_eq!(status.dirty_files, vec!["app.txt"]);

        let plan = PublishPlan {
            branch_name: "fix/v2".into(),
            commit_message: "Update app to v2".into(),
            pr_title: "Update app to v2".into(),
            pr_body: String::new(),
            push_remote: false,
            open_pr: false,
            files: Vec::new(),
        };
        publish_changes(&repo, &plan, Some(true)).unwrap();
        let committed = text(&repo, ["show", "--name-only", "--format=", "HEAD"]).unwrap();
        assert_eq!(committed.trim(), "app.txt");
        assert!(repo.join(".keel/recordings/session-1.keelrec").exists());

        // Only Keel state changed: nothing to publish.
        std::fs::write(repo.join(".keel/tree.json"), "{\"v\":2}").unwrap();
        assert!(inspect_repo(&repo).unwrap().dirty_files.is_empty());
        std::fs::remove_dir_all(scratch).unwrap();
    }

    fn init_repo(label: &str) -> (PathBuf, PathBuf) {
        let scratch =
            std::env::temp_dir().join(format!("keel-publish-{label}-{}", uuid::Uuid::new_v4()));
        let repo = scratch.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        run(&repo, ["init", "-q"]).unwrap();
        run(&repo, ["config", "user.name", "Keel Test"]).unwrap();
        run(&repo, ["config", "user.email", "test@example.invalid"]).unwrap();
        run(&repo, ["config", "commit.gpgsign", "false"]).unwrap();
        std::fs::write(repo.join("base.txt"), "v1\n").unwrap();
        run(&repo, ["add", "--all"]).unwrap();
        run(&repo, ["commit", "-qm", "Initial"]).unwrap();
        (scratch, repo)
    }

    #[test]
    fn handles_spaces_and_finnish_filenames_in_status_and_scoped_publish() {
        let (scratch, repo) = init_repo("finnish");
        let name = "päivä raportti.txt";
        std::fs::write(repo.join(name), "hyvää\n").unwrap();

        let status = inspect_repo(&repo).unwrap();
        assert_eq!(status.dirty_files, vec![name]);

        let plan = PublishPlan {
            branch_name: "feat/finnish".into(),
            commit_message: "Add Finnish report".into(),
            pr_title: "Add Finnish report".into(),
            pr_body: String::new(),
            push_remote: false,
            open_pr: false,
            files: vec![name.into()],
        };
        publish_changes(&repo, &plan, Some(true)).unwrap();
        let committed = text(
            &repo,
            [
                "-c",
                "core.quotepath=false",
                "show",
                "--name-only",
                "--format=",
                "HEAD",
            ],
        )
        .unwrap();
        assert_eq!(committed.trim(), name);
        std::fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn scoped_publish_does_not_commit_unrelated_prestaged_files() {
        let (scratch, repo) = init_repo("prestaged");
        std::fs::write(repo.join("secret.txt"), "do not commit\n").unwrap();
        run(&repo, ["add", "secret.txt"]).unwrap();
        std::fs::write(repo.join("base.txt"), "v2\n").unwrap();

        let plan = PublishPlan {
            branch_name: "fix/base-only".into(),
            commit_message: "Update base only".into(),
            pr_title: "Update base only".into(),
            pr_body: String::new(),
            push_remote: false,
            open_pr: false,
            files: vec!["base.txt".into()],
        };
        publish_changes(&repo, &plan, Some(true)).unwrap();
        let committed = text(&repo, ["show", "--name-only", "--format=", "HEAD"]).unwrap();
        assert_eq!(committed.trim(), "base.txt");
        let still_staged = text(&repo, ["diff", "--cached", "--name-only"]).unwrap();
        assert_eq!(still_staged.trim(), "secret.txt");
        std::fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn rejects_clean_repo_and_non_matching_scoped_files_before_creating_branch() {
        let (scratch, repo) = init_repo("reject");
        let original_branch = text(&repo, ["rev-parse", "--abbrev-ref", "HEAD"])
            .unwrap()
            .trim()
            .to_owned();

        let clean_plan = PublishPlan {
            branch_name: "feat/empty".into(),
            commit_message: "Nothing here".into(),
            pr_title: "Nothing here".into(),
            pr_body: String::new(),
            push_remote: false,
            open_pr: false,
            files: Vec::new(),
        };
        assert!(publish_changes(&repo, &clean_plan, Some(true))
            .unwrap_err()
            .to_string()
            .contains("no uncommitted changes"));
        assert_eq!(
            text(&repo, ["rev-parse", "--abbrev-ref", "HEAD"])
                .unwrap()
                .trim(),
            original_branch
        );
        assert!(git(&repo)
            .args(["show-ref", "--verify", "--quiet", "refs/heads/feat/empty"])
            .status()
            .is_ok_and(|s| !s.success()));

        std::fs::write(repo.join("other.txt"), "dirty\n").unwrap();
        let mismatch_plan = PublishPlan {
            branch_name: "feat/mismatch".into(),
            files: vec!["base.txt".into()],
            ..clean_plan
        };
        assert!(publish_changes(&repo, &mismatch_plan, Some(true))
            .unwrap_err()
            .to_string()
            .contains("None of the applied patch files"));
        assert_eq!(
            text(&repo, ["rev-parse", "--abbrev-ref", "HEAD"])
                .unwrap()
                .trim(),
            original_branch
        );
        assert!(git(&repo)
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                "refs/heads/feat/mismatch"
            ])
            .status()
            .is_ok_and(|s| !s.success()));
        std::fs::remove_dir_all(scratch).unwrap();
    }

    #[test]
    fn parse_porcelain_z_skips_rename_source_and_preserves_spaces() {
        let raw = "R  new name.txt\0old name.txt\0?? päivä raportti.txt\0M  .keel/tree.json\0";
        assert_eq!(
            parse_porcelain_z(raw),
            vec!["new name.txt", "päivä raportti.txt"]
        );
    }
}
