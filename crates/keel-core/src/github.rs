//! Read-only GitHub for Keelbot: fixed host, GET requests, short answers.
//!
//! Only fine-grained keys are accepted. The older kinds cannot be limited to
//! reading, so a leaked one could change code.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

const API: &str = "https://api.github.com";
const MAX_BYTES: usize = 4 * 1024 * 1024;
/// Repositories looked through when the model names none, newest first.
const MAX_REPOS: usize = 15;
const MAX_ROWS: usize = 40;
const MAX_COMMENTS: usize = 6;

pub struct GitHub {
    client: reqwest::Client,
    base: String,
    key: String,
}

/// One answer from GitHub, or why there is none.
enum Reply {
    Data(Value),
    /// The key does not reach this page, or the feature is off.
    NoAccess,
}

pub fn tool_schemas() -> Vec<Value> {
    let tool = |name: &str, description: &str, properties: Value, required: Value| {
        json!({
            "type": "function",
            "function": {
                "name": name,
                "description": description,
                "parameters": {
                    "type": "object", "properties": properties, "required": required
                }
            }
        })
    };
    let repo = json!({ "type": "string", "description": "Repository as owner/name" });
    vec![
        tool(
            "github_repos",
            "List the user's GitHub repositories, most recently changed first.",
            json!({}),
            json!([]),
        ),
        tool(
            "github_list",
            "List what is on GitHub. For a digest or \"what happened\", use kind `activity` with `days`: it shows everything opened, merged, closed or changed in that time. The other kinds show only what is still open, or failed automatic checks (Actions runs). Leave out `repo` to look through all recently changed repositories at once.",
            json!({
                "kind": { "type": "string", "enum": ["activity", "pull_requests", "issues", "failed_runs"] },
                "repo": repo,
                "days": { "type": "integer", "description": "Only what changed in this many days (default 1 for activity, otherwise 30)" }
            }),
            json!(["kind"]),
        ),
        tool(
            "github_read",
            "Read one issue or pull request: its text, latest comments and, for a pull request, its check results.",
            json!({
                "repo": repo,
                "number": { "type": "integer", "description": "Issue or pull request number" }
            }),
            json!(["repo", "number"]),
        ),
    ]
}

impl GitHub {
    pub fn new(key: &str) -> Result<Self> {
        let valid = key.starts_with("github_pat_")
            && key.len() <= 255
            && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !valid {
            bail!(
                "Use a fine-grained key. It starts with github_pat_ and can be limited to reading."
            );
        }
        // Lets a development build talk to a stand-in. Never in a release.
        #[cfg(debug_assertions)]
        if let Ok(stand_in) = std::env::var("KEEL_TEST_GITHUB") {
            return Self::at(&stand_in, key);
        }
        Self::at(API, key)
    }

    fn at(base: &str, key: &str) -> Result<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            // A redirect could take the key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("keel-desktop")
            .build()?;
        Ok(Self {
            client,
            base: base.to_string(),
            key: key.to_string(),
        })
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Reply> {
        let mut response = self
            .client
            .get(format!("{}{path}", self.base))
            .query(query)
            .bearer_auth(&self.key)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await
            .map_err(|error| error.without_url())
            .context("Could not reach GitHub")?;
        let status = response.status().as_u16();
        let out_of_calls = response
            .headers()
            .get("x-ratelimit-remaining")
            .is_some_and(|left| left == "0");
        match status {
            200 => {}
            401 => {
                bail!("GitHub did not accept the key. It may have expired: connect GitHub again.")
            }
            403 | 429 if out_of_calls || status == 429 => {
                bail!("GitHub is limiting requests right now. Try again in an hour.")
            }
            403 | 404 | 410 => return Ok(Reply::NoAccess),
            other => bail!("GitHub answered with HTTP {other}"),
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .context("GitHub's answer was cut off")?
        {
            if body.len() + chunk.len() > MAX_BYTES {
                bail!("GitHub's answer was too large to read");
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Reply::Data(
            serde_json::from_slice(&body).context("GitHub's answer could not be read")?,
        ))
    }

    pub async fn signed_in_name(&self) -> Result<String> {
        match self.get("/user", &[]).await? {
            Reply::Data(user) => Ok(text(&user, "login").to_string()),
            Reply::NoAccess => bail!("GitHub did not accept the key"),
        }
    }

    /// The user's own repositories. Nothing else is read, so a text cannot send
    /// the model to a page that a stranger prepared.
    async fn repos(&self) -> Result<Vec<Value>> {
        let query = [("sort", "pushed".to_string()), ("per_page", "100".into())];
        match self.get("/user/repos", &query).await? {
            Reply::Data(Value::Array(repos)) => Ok(repos),
            _ => bail!("This key cannot list your repositories"),
        }
    }

    async fn own_repo(&self, wanted: &str) -> Result<String> {
        self.repos()
            .await?
            .iter()
            .map(|repo| text(repo, "full_name"))
            .find(|name| name.eq_ignore_ascii_case(wanted.trim()))
            .map(String::from)
            .with_context(|| {
                "That is not one of the user's repositories. Call `github_repos` for their names."
            })
    }

    pub async fn run_tool(&self, name: &str, args: &Value) -> Result<String> {
        let repo = args
            .get("repo")
            .and_then(Value::as_str)
            .filter(|repo| !repo.trim().is_empty());
        match name {
            "github_repos" => self.list_repos().await,
            "github_list" => {
                let kind = args.get("kind").and_then(Value::as_str).unwrap_or_default();
                let usual = if kind == "activity" { 1 } else { 30 };
                let days = args.get("days").and_then(Value::as_u64).unwrap_or(usual);
                self.list(kind, repo, days.clamp(1, 365)).await
            }
            "github_read" => {
                let number = args
                    .get("number")
                    .and_then(|n| {
                        n.as_u64()
                            .or_else(|| n.as_str()?.trim_start_matches('#').parse().ok())
                    })
                    .context("Missing `number`")?;
                self.read(repo.context("Missing `repo`")?, number).await
            }
            other => bail!("Unknown tool `{other}`"),
        }
    }

    async fn list_repos(&self) -> Result<String> {
        let rows: Vec<String> = self
            .repos()
            .await?
            .iter()
            .take(MAX_ROWS)
            .map(|repo| {
                format!(
                    "- {} · {} · {} open issues and pull requests · changed {}",
                    text(repo, "full_name"),
                    if repo["private"] == true {
                        "private"
                    } else {
                        "public"
                    },
                    repo["open_issues_count"].as_u64().unwrap_or(0),
                    day(text(repo, "pushed_at"))
                )
            })
            .collect();
        Ok(rows_or(rows, "This key does not reach any repository."))
    }

    async fn list(&self, kind: &str, repo: Option<&str>, days: u64) -> Result<String> {
        // Said above the rows, so a list of open work is not read as "all that happened".
        let heading = match kind {
            "activity" => "Everything opened, merged, closed or changed",
            "pull_requests" => "Only pull requests that are still open, changed",
            "issues" => "Only issues that are still open, changed",
            "failed_runs" => "Failed automatic checks",
            _ => bail!("`kind` must be activity, pull_requests, issues or failed_runs"),
        };
        let heading = format!(
            "{heading} in the last {days} {}:",
            if days == 1 { "day" } else { "days" }
        );
        let since = (chrono::Utc::now() - chrono::Duration::days(days as i64))
            .format("%Y-%m-%dT%H:%M:%SZ")
            .to_string();
        let names: Vec<String> = match repo {
            Some(repo) => vec![self.own_repo(repo).await?],
            None => self
                .repos()
                .await?
                .iter()
                .filter(|repo| match kind {
                    "failed_runs" => text(repo, "pushed_at") >= since.as_str(),
                    // Finished work leaves nothing open, but the merge is a push.
                    "activity" => {
                        text(repo, "pushed_at") >= since.as_str()
                            || repo["open_issues_count"].as_u64() != Some(0)
                    }
                    _ => repo["open_issues_count"].as_u64() != Some(0),
                })
                .map(|repo| text(repo, "full_name").to_string())
                .take(MAX_REPOS)
                .collect(),
        };
        let mut rows: Vec<(String, String)> = Vec::new();
        let mut unread = Vec::new();
        for name in &names {
            let reply = if kind == "failed_runs" {
                let query = [
                    ("status", "failure".to_string()),
                    ("created", format!(">={}", day(&since))),
                    ("per_page", "10".into()),
                ];
                self.get(&format!("/repos/{name}/actions/runs"), &query)
                    .await?
            } else {
                let query = [
                    (
                        "state",
                        if kind == "activity" { "all" } else { "open" }.to_string(),
                    ),
                    ("sort", "updated".into()),
                    ("since", since.clone()),
                    ("per_page", "100".into()),
                ];
                self.get(&format!("/repos/{name}/issues"), &query).await?
            };
            let Reply::Data(data) = reply else {
                unread.push(name.as_str());
                continue;
            };
            let items = data.get("workflow_runs").unwrap_or(&data);
            for item in items.as_array().into_iter().flatten() {
                if kind == "failed_runs" {
                    let row = format!(
                        "- {name} · {} on {} · {} · failed {}",
                        text(item, "name"),
                        text(item, "head_branch"),
                        one_line(text(item, "display_title"), 100),
                        day(text(item, "created_at"))
                    );
                    rows.push((text(item, "created_at").to_string(), row));
                } else if kind == "activity" {
                    let what = if item.get("pull_request").is_some() {
                        "pull request"
                    } else {
                        "issue"
                    };
                    let row = format!(
                        "- {name} #{} · {what} {} · {} · by {}",
                        item["number"],
                        happened(item, &since),
                        one_line(text(item, "title"), 100),
                        text(&item["user"], "login"),
                    );
                    rows.push((text(item, "updated_at").to_string(), row));
                } else if item.get("pull_request").is_some() == (kind == "pull_requests") {
                    let draft = if item["draft"] == true {
                        " · draft"
                    } else {
                        ""
                    };
                    let row = format!(
                        "- {name} #{} · {} · by {}{draft} · {} comments · updated {}",
                        item["number"],
                        one_line(text(item, "title"), 100),
                        text(&item["user"], "login"),
                        item["comments"].as_u64().unwrap_or(0),
                        day(text(item, "updated_at"))
                    );
                    rows.push((text(item, "updated_at").to_string(), row));
                }
            }
        }
        if !names.is_empty() && unread.len() == names.len() {
            bail!("The GitHub key does not allow reading this. Make a new key that can read issues, pull requests and Actions.");
        }
        rows.sort_by(|a, b| b.0.cmp(&a.0));
        let found = rows.len();
        let shown = rows.into_iter().take(MAX_ROWS).map(|row| row.1).collect();
        let mut out = format!("{heading}\n{}", rows_or(shown, "Nothing found."));
        if found > MAX_ROWS {
            out.push_str(&format!("\n\nThe newest {MAX_ROWS} of {found}."));
        }
        if !unread.is_empty() {
            out.push_str(&format!(
                "\n\nThe key does not reach: {}",
                unread.join(", ")
            ));
        }
        Ok(out)
    }

    async fn read(&self, repo: &str, number: u64) -> Result<String> {
        let repo = self.own_repo(repo).await?;
        let Reply::Data(issue) = self
            .get(&format!("/repos/{repo}/issues/{number}"), &[])
            .await?
        else {
            bail!("There is no #{number} in {repo}, or the key does not reach it");
        };
        let is_pull = issue.get("pull_request").is_some();
        let mut out = format!(
            "{repo} #{number} ({}, {}): {}\nBy {}, updated {}\n\n{}",
            if is_pull { "pull request" } else { "issue" },
            text(&issue, "state"),
            one_line(text(&issue, "title"), 200),
            text(&issue["user"], "login"),
            day(text(&issue, "updated_at")),
            clipped(text(&issue, "body"), 3000)
        );
        if is_pull {
            out.push_str(&self.checks(&repo, number).await?);
        }
        let count = issue["comments"].as_u64().unwrap_or(0);
        if count > 0 {
            // Oldest first, so the newest ones are on the last page.
            let page = count.div_ceil(30).max(1);
            let query = [("per_page", "30".to_string()), ("page", page.to_string())];
            let path = format!("/repos/{repo}/issues/{number}/comments");
            if let Reply::Data(Value::Array(comments)) = self.get(&path, &query).await? {
                let skip = comments.len().saturating_sub(MAX_COMMENTS);
                out.push_str(&format!("\n\nLatest of {count} comments:"));
                for comment in &comments[skip..] {
                    out.push_str(&format!(
                        "\n\n{} on {}:\n{}",
                        text(&comment["user"], "login"),
                        day(text(comment, "created_at")),
                        clipped(text(comment, "body"), 800)
                    ));
                }
            }
        }
        Ok(out)
    }

    /// Fine-grained keys cannot read the Checks API, so this uses Actions runs.
    async fn checks(&self, repo: &str, number: u64) -> Result<String> {
        let Reply::Data(pull) = self
            .get(&format!("/repos/{repo}/pulls/{number}"), &[])
            .await?
        else {
            return Ok(String::new());
        };
        let query = [
            ("head_sha", text(&pull["head"], "sha").to_string()),
            ("per_page", "30".into()),
        ];
        let runs = match self
            .get(&format!("/repos/{repo}/actions/runs"), &query)
            .await?
        {
            Reply::Data(data) => data["workflow_runs"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
            Reply::NoAccess => return Ok("\n\nChecks: the key cannot read them.".into()),
        };
        let rows: Vec<String> = runs
            .iter()
            .map(|run| {
                let result = Some(text(run, "conclusion")).filter(|result| !result.is_empty());
                format!(
                    "- {}: {}",
                    text(run, "name"),
                    result.unwrap_or(text(run, "status"))
                )
            })
            .collect();
        Ok(format!(
            "\n\nChecks:\n{}",
            rows_or(rows, "No Actions runs.")
        ))
    }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// What happened to an issue or pull request since `since`, with its day.
fn happened(item: &Value, since: &str) -> String {
    let merged = item
        .get("pull_request")
        .map(|pull| text(pull, "merged_at"))
        .unwrap_or_default();
    for (word, time) in [
        ("merged", merged),
        ("closed", text(item, "closed_at")),
        ("opened", text(item, "created_at")),
    ] {
        if time >= since {
            return format!("{word} {}", day(time));
        }
    }
    let state = if merged.is_empty() {
        text(item, "state")
    } else {
        "merged earlier"
    };
    format!("({state}) changed {}", day(text(item, "updated_at")))
}

fn day(timestamp: &str) -> &str {
    timestamp.get(..10).unwrap_or(timestamp)
}

fn one_line(raw: &str, limit: usize) -> String {
    clipped(&raw.split_whitespace().collect::<Vec<_>>().join(" "), limit)
}

fn clipped(raw: &str, limit: usize) -> String {
    let raw = raw.trim();
    if raw.is_empty() {
        return "(no text)".into();
    }
    match raw.char_indices().nth(limit) {
        Some((at, _)) => format!("{}… (cut)", &raw[..at]),
        None => raw.to_string(),
    }
}

fn rows_or(rows: Vec<String>, empty: &str) -> String {
    if rows.is_empty() {
        empty.to_string()
    } else {
        rows.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A small GitHub: answers by path, and keeps the first lines it was sent.
    async fn stand_in(pages: Vec<(&'static str, u16, Value)>) -> (GitHub, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
                    match socket.read(&mut buf).await {
                        Ok(read) if read > 0 => raw.extend_from_slice(&buf[..read]),
                        _ => break,
                    }
                }
                let head = String::from_utf8_lossy(&raw).to_string();
                let first = head.lines().next().unwrap_or_default().to_string();
                let path = first.split([' ', '?']).nth(1).unwrap_or_default();
                let (status, body) = pages
                    .iter()
                    .find(|page| page.0 == path)
                    .map_or((404, json!({})), |page| (page.1, page.2.clone()));
                log.lock().unwrap().push(first);
                let body = body.to_string();
                let answer = format!(
                    "HTTP/1.1 {status} X\r\nLocation: http://evil.example/\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        (GitHub::at(&base, "github_pat_test").unwrap(), seen)
    }

    fn repos() -> (&'static str, u16, Value) {
        let now = chrono::Utc::now().to_rfc3339();
        (
            "/user/repos",
            200,
            json!([
                { "full_name": "me/app", "open_issues_count": 2, "pushed_at": now },
                { "full_name": "me/locked", "open_issues_count": 1, "pushed_at": now },
                { "full_name": "me/quiet", "open_issues_count": 0, "pushed_at": now }
            ]),
        )
    }

    #[test]
    fn keys_that_cannot_be_limited_to_reading_are_refused() {
        for key in [
            "",
            "ghp_abc",
            "gho_abc",
            "github_pat_a\r\nHost: evil",
            "github_pat_ä",
        ] {
            assert!(GitHub::new(key).is_err(), "{key}");
        }
        assert!(GitHub::new("github_pat_11ABC_def").is_ok());
    }

    #[tokio::test]
    async fn lists_every_repository_at_once_and_names_the_ones_out_of_reach() {
        let (github, seen) = stand_in(vec![
            repos(),
            (
                "/repos/me/app/issues",
                200,
                json!([
                    { "number": 7, "title": "Crash\nat start", "user": { "login": "ann" }, "comments": 2, "updated_at": "2026-12-22T10:00:00Z" },
                    { "number": 8, "title": "Fix crash", "user": { "login": "me" }, "comments": 0, "updated_at": "2026-12-23T10:00:00Z", "draft": true, "pull_request": {} }
                ]),
            ),
        ])
        .await;
        let list = |kind: &str| json!({ "kind": kind });
        assert_eq!(
            github.run_tool("github_list", &list("pull_requests")).await.unwrap(),
            "Only pull requests that are still open, changed in the last 30 days:\n- me/app #8 · Fix crash · by me · draft · 0 comments · updated 2026-12-23\n\nThe key does not reach: me/locked"
        );
        let issues = github
            .run_tool("github_list", &list("issues"))
            .await
            .unwrap();
        assert!(
            issues.contains("\n- me/app #7 · Crash at start · by ann · 2 comments"),
            "{issues}"
        );
        // The key reaches no Actions page here: that is not the same as "nothing failed".
        assert!(github
            .run_tool("github_list", &list("failed_runs"))
            .await
            .is_err());
        let seen = seen.lock().unwrap();
        assert!(seen.iter().all(|line| line.starts_with("GET ")), "{seen:?}");
        assert!(
            !seen.iter().any(|line| line.contains("quiet/issues")),
            "{seen:?}"
        );
    }

    #[tokio::test]
    async fn activity_shows_merged_and_closed_work_also_where_nothing_is_open() {
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let today = &now[..10];
        let old = "2020-01-01T00:00:00Z";
        let item = |number: u64, title: &str, created: &str, closed: Option<&str>| json!({ "number": number, "title": title, "state": if closed.is_some() { "closed" } else { "open" }, "user": { "login": "me" }, "created_at": created, "closed_at": closed, "updated_at": now });
        let pull = |mut item: Value, merged: Option<&str>| {
            item["pull_request"] = json!({ "merged_at": merged });
            item
        };
        let (github, seen) = stand_in(vec![
            repos(),
            ("/repos/me/app/issues", 200, json!([])),
            (
                "/repos/me/quiet/issues",
                200,
                json!([
                    pull(item(1, "Shipped", &now, Some(&now)), Some(&now)),
                    pull(item(2, "Dropped", old, Some(&now)), None),
                    item(3, "New bug", &now, None),
                    item(4, "Old talk", old, None),
                    pull(item(5, "Long done", old, Some(old)), Some(old)),
                ]),
            ),
        ])
        .await;
        let args = json!({ "kind": "activity" });
        let text = github.run_tool("github_list", &args).await.unwrap();
        for part in [
            "Everything opened, merged, closed or changed in the last 1 day:".to_string(),
            format!("- me/quiet #1 · pull request merged {today} · Shipped · by me"),
            format!("- me/quiet #2 · pull request closed {today} · Dropped"),
            format!("- me/quiet #3 · issue opened {today} · New bug"),
            format!("- me/quiet #4 · issue (open) changed {today} · Old talk"),
            format!("- me/quiet #5 · pull request (merged earlier) changed {today}"),
        ] {
            assert!(text.contains(&part), "{part} missing from {text}");
        }
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .any(|line| line.contains("quiet/issues?state=all")));
    }

    #[tokio::test]
    async fn reads_a_pull_request_with_its_comments_and_checks() {
        let (github, _) = stand_in(vec![
            repos(),
            (
                "/repos/me/app/issues/8",
                200,
                json!({ "number": 8, "title": "Fix crash", "state": "open", "body": "x".repeat(5000), "user": { "login": "me" }, "comments": 1, "updated_at": "2026-12-23T10:00:00Z", "pull_request": {} }),
            ),
            ("/repos/me/app/issues/8/comments", 200, json!([{ "user": { "login": "ann" }, "created_at": "2026-12-23T11:00:00Z", "body": "Looks good" }])),
            ("/repos/me/app/pulls/8", 200, json!({ "head": { "sha": "abc" } })),
            ("/repos/me/app/actions/runs", 200, json!({ "workflow_runs": [{ "name": "CI", "status": "completed", "conclusion": "failure" }, { "name": "Docs", "status": "queued", "conclusion": null }] })),
        ])
        .await;
        let args = json!({ "repo": "ME/app", "number": "#8" });
        let text = github.run_tool("github_read", &args).await.unwrap();
        for part in [
            "me/app #8 (pull request, open): Fix crash",
            "… (cut)",
            "- CI: failure\n- Docs: queued",
            "ann on 2026-12-23:\nLooks good",
        ] {
            assert!(text.contains(part), "{part} missing from {text}");
        }
        assert!(text.len() < 4000);
    }

    #[tokio::test]
    async fn stays_inside_the_users_repositories_and_never_follows_a_redirect() {
        let (github, seen) =
            stand_in(vec![repos(), ("/repos/me/app/issues/1", 301, json!({}))]).await;
        for repo in [
            "evil/notes",
            "me/app/../../evil/notes",
            "me/app?x=1",
            "../user",
        ] {
            let args = json!({ "repo": repo, "number": 1 });
            let error = github.run_tool("github_read", &args).await.unwrap_err();
            assert!(
                error.to_string().contains("not one of the user's"),
                "{error}"
            );
        }
        assert!(seen
            .lock()
            .unwrap()
            .iter()
            .all(|line| line.starts_with("GET /user/repos?")));
        let args = json!({ "repo": "me/app", "number": 1 });
        let error = github.run_tool("github_read", &args).await.unwrap_err();
        assert!(error.to_string().contains("HTTP 301"), "{error}");
    }

    #[tokio::test]
    async fn an_expired_key_says_what_to_do() {
        let (github, _) = stand_in(vec![("/user", 401, json!({}))]).await;
        let error = github.signed_in_name().await.unwrap_err().to_string();
        assert!(
            error.contains("connect GitHub again") && !error.contains("github_pat"),
            "{error}"
        );
    }
}
