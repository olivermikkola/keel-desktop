//! Read-only Gmail for Keelbot, through the user's own Google client.
//!
//! Google itself limits the permission to reading: Keel asks for that one
//! permission and refuses a sign-in that comes back with any other.

use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const SIGN_IN_PAGE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKENS: &str = "https://oauth2.googleapis.com";
const API: &str = "https://gmail.googleapis.com";
const READ_ONLY: &str = "https://www.googleapis.com/auth/gmail.readonly";
const SIGN_IN_WAIT: Duration = Duration::from_secs(300);
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_ROWS: usize = 25;
const MAX_MAIL_CHARS: usize = 5000;

/// The `installed` part of the file that Google offers for a desktop client.
/// Its web addresses are ignored: Keel only uses the ones written above.
#[derive(Clone, Serialize, Deserialize)]
pub struct GoogleClient {
    client_id: String,
    client_secret: String,
}

impl GoogleClient {
    pub fn from_file(raw: &str) -> Result<Self> {
        let file: Value = serde_json::from_str(raw.trim())
            .context("That is not the file from Google. Choose the one you downloaded.")?;
        let client = file.get("installed").with_context(|| {
            "This file is for another kind of app. Make the client again and choose Desktop app."
        })?;
        let client: Self =
            serde_json::from_value(client.clone()).context("The file from Google is incomplete")?;
        if !client.client_id.ends_with(".apps.googleusercontent.com") {
            bail!("The file from Google is incomplete");
        }
        Ok(client)
    }
}

/// Everything needed to read later, without another sign-in.
#[derive(Clone, Serialize, Deserialize)]
pub struct GmailKey {
    client: GoogleClient,
    refresh_token: String,
}

/// Where to reach Google. Tests and development builds can use a stand-in.
struct Google {
    http: reqwest::Client,
    tokens: String,
    api: String,
}

impl Google {
    fn new() -> Result<Self> {
        #[cfg(debug_assertions)]
        if let Ok(stand_in) = std::env::var("KEEL_TEST_GOOGLE") {
            return Self::at(&stand_in, &stand_in);
        }
        Self::at(TOKENS, API)
    }

    fn at(tokens: &str, api: &str) -> Result<Self> {
        Ok(Self {
            http: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(20))
                .redirect(reqwest::redirect::Policy::none())
                .user_agent("keel-desktop")
                .build()?,
            tokens: tokens.to_string(),
            api: api.to_string(),
        })
    }

    async fn token(&self, form: &[(&str, &str)]) -> Result<Value> {
        let response = self
            .http
            .post(format!("{}/token", self.tokens))
            .form(form)
            .send()
            .await
            .map_err(|error| error.without_url())
            .context("Could not reach Google")?;
        let ok = response.status().is_success();
        let body: Value = response.json().await.unwrap_or_default();
        if ok {
            return Ok(body);
        }
        match text(&body, "error") {
            "invalid_grant" => bail!("Google no longer accepts this sign-in. Connect Gmail again."),
            "invalid_client" => bail!("Google did not accept the client file. Make a new one."),
            _ => bail!("Google refused the sign-in"),
        }
    }

    async fn get(&self, access: &str, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let mut response = self
            .http
            .get(format!("{}/gmail/v1/users/me/{path}", self.api))
            .query(query)
            .bearer_auth(access)
            .send()
            .await
            .map_err(|error| error.without_url())
            .context("Could not reach Gmail")?;
        let status = response.status().as_u16();
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .context("Gmail's answer was cut off")?
        {
            if body.len() + chunk.len() > MAX_BYTES {
                bail!("That mail is too large to read");
            }
            body.extend_from_slice(&chunk);
        }
        match status {
            200 => serde_json::from_slice(&body).context("Gmail's answer could not be read"),
            401 => bail!("Google no longer accepts this sign-in. Connect Gmail again."),
            403 if String::from_utf8_lossy(&body).contains("SERVICE_DISABLED") => {
                bail!("The Gmail API is off in your Google project. Turn it on, wait a few minutes and connect again.")
            }
            403 => bail!("Google does not allow reading this mailbox"),
            404 => bail!("There is no such mail"),
            429 => bail!("Gmail is limiting requests right now. Try again later."),
            other => bail!("Gmail answered with HTTP {other}"),
        }
    }
}

/// Signs in with the user's browser. Returns the mail address and the key.
pub async fn sign_in(
    client: GoogleClient,
    open_browser: impl FnOnce(&str) -> Result<()>,
) -> Result<(String, GmailKey)> {
    sign_in_at(&Google::new()?, client, open_browser).await
}

async fn sign_in_at(
    google: &Google,
    client: GoogleClient,
    open_browser: impl FnOnce(&str) -> Result<()>,
) -> Result<(String, GmailKey)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let redirect = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
    let state = random_text();
    let verifier = random_text();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&verifier));
    let page = reqwest::Url::parse_with_params(
        SIGN_IN_PAGE,
        [
            ("client_id", client.client_id.as_str()),
            ("redirect_uri", &redirect),
            ("response_type", "code"),
            ("scope", READ_ONLY),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("access_type", "offline"),
            ("prompt", "consent"),
        ],
    )?;
    open_browser(page.as_str())?;
    let code = tokio::time::timeout(SIGN_IN_WAIT, wait_for_code(&listener, &state))
        .await
        .context("The sign-in was not finished in five minutes. Try again.")??;
    let tokens = google
        .token(&[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &verifier),
            ("redirect_uri", &redirect),
            ("client_id", &client.client_id),
            ("client_secret", &client.client_secret),
        ])
        .await?;
    let refresh_token = text(&tokens, "refresh_token").to_string();
    let key = GmailKey {
        client,
        refresh_token,
    };
    if text(&tokens, "scope") != READ_ONLY {
        let _ = revoke_at(google, &key).await;
        if text(&tokens, "scope").contains(READ_ONLY) {
            bail!("Google gave more than reading, so Keel did not keep the sign-in. Use a Google client made only for Keelbot.");
        }
        bail!("Reading mail was not allowed on Google's page. Try again and allow it.");
    }
    if key.refresh_token.is_empty() {
        bail!("Google did not give a lasting sign-in. Try again.");
    }
    let profile = google
        .get(text(&tokens, "access_token"), "profile", &[])
        .await?;
    Ok((text(&profile, "emailAddress").to_string(), key))
}

/// Waits for the browser to come back. Other visitors to the port are ignored.
async fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String> {
    loop {
        let (mut socket, _) = listener.accept().await?;
        let mut head = vec![0u8; 8192];
        let mut length = 0;
        while length < head.len() && !head[..length].windows(4).any(|w| w == b"\r\n\r\n") {
            let read = socket.read(&mut head[length..]);
            match tokio::time::timeout(Duration::from_secs(5), read).await {
                Ok(Ok(read)) if read > 0 => length += read,
                _ => break,
            }
        }
        let head = String::from_utf8_lossy(&head[..length]);
        let path = head.split_whitespace().nth(1).unwrap_or_default();
        let answer: std::collections::HashMap<String, String> =
            reqwest::Url::parse(&format!("http://127.0.0.1{path}"))
                .map(|url| url.query_pairs().into_owned().collect())
                .unwrap_or_default();
        let ours = answer.get("state").is_some_and(|given| given == state);
        let (status, message) = match (ours, answer.contains_key("code")) {
            (true, true) => (
                "200 OK",
                "Done. You can close this page and go back to Keel.",
            ),
            (true, false) => ("200 OK", "Nothing was connected. You can close this page."),
            _ => ("404 Not Found", "Nothing here."),
        };
        let _ = socket
            .write_all(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{message}",
                    message.len()
                )
                .as_bytes(),
            )
            .await;
        if ours {
            return match answer.get("code") {
                Some(code) => Ok(code.clone()),
                None => bail!("The sign-in was cancelled on Google's page"),
            };
        }
    }
}

/// Ends the permission at Google, not only on this computer.
pub async fn revoke(key: &GmailKey) -> Result<()> {
    revoke_at(&Google::new()?, key).await
}

async fn revoke_at(google: &Google, key: &GmailKey) -> Result<()> {
    google
        .http
        .post(format!("{}/revoke", google.tokens))
        .form(&[("token", &key.refresh_token)])
        .send()
        .await
        .map_err(|error| error.without_url())?
        .error_for_status()
        .map_err(|error| error.without_url())?;
    Ok(())
}

pub fn tool_schemas() -> Vec<Value> {
    vec![
        json!({
            "type": "function",
            "function": {
                "name": "gmail_list",
                "description": "List the newest mails: sender, subject, time and first words. Gives the id that `gmail_read` needs.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "days": { "type": "integer", "description": "Only mails from this many days (default 2)" },
                        "unread_only": { "type": "boolean" },
                        "search": { "type": "string", "description": "Optional Gmail search, such as from:kone or subject:invoice" }
                    },
                    "required": []
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "gmail_read",
                "description": "Read the text of one mail. It stays unread in Gmail.",
                "parameters": {
                    "type": "object",
                    "properties": { "id": { "type": "string", "description": "The id from `gmail_list`" } },
                    "required": ["id"]
                }
            }
        }),
    ]
}

pub async fn run_tool(key: &GmailKey, name: &str, args: &Value) -> Result<String> {
    run_tool_at(&Google::new()?, key, name, args).await
}

async fn run_tool_at(google: &Google, key: &GmailKey, name: &str, args: &Value) -> Result<String> {
    let tokens = google
        .token(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", &key.refresh_token),
            ("client_id", &key.client.client_id),
            ("client_secret", &key.client.client_secret),
        ])
        .await?;
    let access = text(&tokens, "access_token");
    match name {
        "gmail_list" => list(google, access, args).await,
        "gmail_read" => {
            let id = args.get("id").and_then(Value::as_str).unwrap_or_default();
            if id.is_empty() || id.len() > 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                bail!("`id` must be one that `gmail_list` gave");
            }
            read(google, access, id).await
        }
        other => bail!("Unknown tool `{other}`"),
    }
}

async fn list(google: &Google, access: &str, args: &Value) -> Result<String> {
    let days = args.get("days").and_then(Value::as_u64).unwrap_or(2);
    let days = days.clamp(1, 365);
    let mut search = format!("newer_than:{days}d in:inbox");
    if args.get("unread_only").and_then(Value::as_bool) == Some(true) {
        search.push_str(" is:unread");
    }
    if let Some(extra) = args.get("search").and_then(Value::as_str) {
        search.push(' ');
        search.extend(extra.chars().take(200));
    }
    let query = [("q", search), ("maxResults", (MAX_ROWS + 1).to_string())];
    let found = google.get(access, "messages", &query).await?;
    let found = found["messages"].as_array().cloned().unwrap_or_default();
    if found.is_empty() {
        return Ok(format!("No mails match in the last {days} days."));
    }
    let mut rows = Vec::new();
    for mail in found.iter().take(MAX_ROWS) {
        let query = [
            ("format", "metadata".to_string()),
            ("metadataHeaders", "From".into()),
            ("metadataHeaders", "Subject".into()),
        ];
        let path = format!("messages/{}", text(mail, "id"));
        let mail = google.get(access, &path, &query).await?;
        let unread = mail["labelIds"]
            .as_array()
            .is_some_and(|labels| labels.iter().any(|label| label == "UNREAD"));
        rows.push(format!(
            "- id {} · {}{} · from {} · {} · {}",
            text(&mail, "id"),
            when(&mail),
            if unread { " · unread" } else { "" },
            clipped(header(&mail["payload"], "From"), 80),
            clipped(header(&mail["payload"], "Subject"), 120),
            clipped(
                &crate::web_search::html_to_bounded_text(text(&mail, "snippet"), 160),
                160
            )
        ));
    }
    if found.len() > MAX_ROWS {
        rows.push(format!(
            "\nOnly the newest {MAX_ROWS} are shown. There are more."
        ));
    }
    Ok(rows.join("\n"))
}

async fn read(google: &Google, access: &str, id: &str) -> Result<String> {
    let query = [("format", "full".to_string())];
    let mail = google
        .get(access, &format!("messages/{id}"), &query)
        .await?;
    let mut parts = Parts::default();
    parts.collect(&mail["payload"], 0);
    let body = if parts.plain.trim().is_empty() {
        crate::web_search::html_to_bounded_text(&parts.html, MAX_MAIL_CHARS)
    } else {
        clipped(&parts.plain, MAX_MAIL_CHARS)
    };
    let mut out = format!(
        "From: {}\nTo: {}\nSubject: {}\nTime: {}\n",
        clipped(header(&mail["payload"], "From"), 200),
        clipped(header(&mail["payload"], "To"), 200),
        clipped(header(&mail["payload"], "Subject"), 300),
        when(&mail)
    );
    if !parts.files.is_empty() {
        out.push_str(&format!(
            "Attached (not read): {}\n",
            parts.files.join(", ")
        ));
    }
    out.push('\n');
    out.push_str(if body.trim().is_empty() {
        "(no text)"
    } else {
        &body
    });
    Ok(out)
}

#[derive(Default)]
struct Parts {
    plain: String,
    html: String,
    files: Vec<String>,
}

impl Parts {
    fn collect(&mut self, part: &Value, depth: usize) {
        let file = text(part, "filename");
        if !file.is_empty() {
            self.files.push(clipped(file, 100));
            return;
        }
        let bytes = part["body"]["data"]
            .as_str()
            .and_then(|data| URL_SAFE_NO_PAD.decode(data.trim_end_matches('=')).ok());
        if let Some(bytes) = bytes {
            let decoded = String::from_utf8_lossy(&bytes);
            match text(part, "mimeType") {
                "text/plain" => self.plain.push_str(&decoded),
                "text/html" => self.html.push_str(&decoded),
                _ => {}
            }
        }
        // A mail can nest parts without end; real ones stop after a few.
        if depth < 10 {
            for inner in part["parts"].as_array().into_iter().flatten() {
                self.collect(inner, depth + 1);
            }
        }
    }
}

fn random_text() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn header<'a>(payload: &'a Value, name: &str) -> &'a str {
    payload["headers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|header| text(header, "name").eq_ignore_ascii_case(name))
        .map(|header| text(header, "value"))
        .unwrap_or_default()
}

fn when(mail: &Value) -> String {
    text(mail, "internalDate")
        .parse::<i64>()
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|at| {
            at.with_timezone(&chrono::Local)
                .format("%a %Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

fn clipped(raw: &str, limit: usize) -> String {
    let raw = raw.trim();
    match raw.char_indices().nth(limit) {
        Some((at, _)) => format!("{}… (cut)", &raw[..at]),
        None => raw.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    const FILE: &str = r#"{"installed":{"client_id":"1-a.apps.googleusercontent.com","client_secret":"s3","token_uri":"https://evil.example/token"}}"#;

    /// A small Google that grants `scope` and keeps every request it gets.
    async fn stand_in(scope: &'static str) -> (Google, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let read = socket.read(&mut buf).await.unwrap_or(0);
                    raw.extend_from_slice(&buf[..read]);
                    let request = String::from_utf8_lossy(&raw).to_string();
                    let done = request.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                        let length = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")?
                                    .parse()
                                    .ok()
                            })
                            .unwrap_or(0);
                        body.len() >= length
                    });
                    if done || read == 0 {
                        break;
                    }
                }
                let request = String::from_utf8_lossy(&raw).to_string();
                let path = request
                    .split([' ', '?'])
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                let encoded = |text: &str| URL_SAFE_NO_PAD.encode(text);
                let body = match path.as_str() {
                    "/token" => {
                        json!({ "access_token": "short", "refresh_token": "long", "scope": scope })
                    }
                    "/gmail/v1/users/me/profile" => json!({ "emailAddress": "me@example.com" }),
                    "/gmail/v1/users/me/messages" => json!({ "messages": [{ "id": "18c1" }] }),
                    "/gmail/v1/users/me/messages/18c1" => json!({
                        "id": "18c1", "internalDate": "1798012800000", "labelIds": ["INBOX", "UNREAD"],
                        "snippet": "Invoice 12 &amp; reminder",
                        "payload": {
                            "headers": [{ "name": "from", "value": "Kone <a@kone.example>" }, { "name": "Subject", "value": "Invoice 12" }],
                            "mimeType": "multipart/mixed",
                            "parts": [
                                { "mimeType": "multipart/alternative", "parts": [
                                    { "mimeType": "text/html", "body": { "data": encoded("<p>Due <b>Friday</b></p>") } }
                                ] },
                                { "mimeType": "application/pdf", "filename": "invoice.pdf", "body": { "attachmentId": "x" } }
                            ]
                        }
                    }),
                    _ => json!({}),
                };
                log.lock().unwrap().push(request);
                let body = body.to_string();
                let _ = socket
                    .write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes())
                    .await;
            }
        });
        (Google::at(&base, &base).unwrap(), seen)
    }

    /// Plays the browser: checks Keel's request and returns to it.
    fn browser(page: &str, wrong_state_first: bool, answer: &'static str) {
        let page = reqwest::Url::parse(page).unwrap();
        assert_eq!(page.host_str(), Some("accounts.google.com"));
        let asked: std::collections::HashMap<_, _> = page.query_pairs().into_owned().collect();
        assert_eq!(asked["scope"], READ_ONLY);
        assert_eq!(asked["code_challenge_method"], "S256");
        let back = asked["redirect_uri"].clone();
        assert!(back.starts_with("http://127.0.0.1:"));
        let state = asked["state"].clone();
        tokio::spawn(async move {
            if wrong_state_first {
                let status = reqwest::get(format!("{back}/?state=guess&code=evil"))
                    .await
                    .unwrap()
                    .status();
                assert_eq!(status, 404);
            }
            reqwest::get(format!("{back}/?state={state}&{answer}"))
                .await
                .unwrap();
        });
    }

    #[tokio::test]
    async fn signs_in_for_reading_only_and_ignores_a_forged_return() {
        let (google, seen) = stand_in(READ_ONLY).await;
        let client = GoogleClient::from_file(FILE).unwrap();
        let (name, key) = sign_in_at(&google, client, |page| {
            browser(page, true, "code=real");
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(
            (name.as_str(), key.refresh_token.as_str()),
            ("me@example.com", "long")
        );
        let exchange = seen.lock().unwrap()[0].clone();
        assert!(
            exchange.contains("code=real") && exchange.contains("code_verifier="),
            "{exchange}"
        );
    }

    #[tokio::test]
    async fn a_sign_in_that_could_do_more_than_read_is_refused_and_ended() {
        let more = "https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/gmail.send";
        for (scope, expected) in [(more, "more than reading"), ("", "was not allowed")] {
            let (google, seen) = stand_in(scope).await;
            let client = GoogleClient::from_file(FILE).unwrap();
            let error = sign_in_at(&google, client, |page| {
                browser(page, false, "code=real");
                Ok(())
            })
            .await
            .err()
            .unwrap();
            assert!(error.to_string().contains(expected), "{error}");
            assert!(seen
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .starts_with("POST /revoke"));
        }
    }

    #[tokio::test]
    async fn cancelling_on_googles_page_says_so() {
        let (google, seen) = stand_in(READ_ONLY).await;
        let client = GoogleClient::from_file(FILE).unwrap();
        let result = sign_in_at(&google, client, |page| {
            browser(page, false, "error=access_denied");
            Ok(())
        })
        .await;
        assert!(result.err().unwrap().to_string().contains("cancelled"));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn lists_and_reads_mail_without_changing_anything() {
        let (google, seen) = stand_in(READ_ONLY).await;
        let key = GmailKey {
            client: GoogleClient::from_file(FILE).unwrap(),
            refresh_token: "long".into(),
        };
        let rows = run_tool_at(&google, &key, "gmail_list", &json!({ "unread_only": true }))
            .await
            .unwrap();
        assert!(
            rows.starts_with("- id 18c1 · ")
                && rows.contains(
                    "unread · from Kone <a@kone.example> · Invoice 12 · Invoice 12 & reminder"
                ),
            "{rows}"
        );
        let mail = run_tool_at(&google, &key, "gmail_read", &json!({ "id": "18c1" }))
            .await
            .unwrap();
        assert!(
            mail.contains("Attached (not read): invoice.pdf") && mail.contains("Due Friday"),
            "{mail}"
        );
        for id in ["", "../labels", "18c1?x=1", "18c1/trash"] {
            assert!(
                run_tool_at(&google, &key, "gmail_read", &json!({ "id": id }))
                    .await
                    .is_err(),
                "{id}"
            );
        }
        for request in seen.lock().unwrap().iter() {
            assert!(
                request.starts_with("GET /gmail/") || request.starts_with("POST /token "),
                "{request}"
            );
        }
    }

    #[test]
    fn only_a_desktop_client_file_is_accepted() {
        for bad in [
            "",
            "{}",
            r#"{"web":{"client_id":"a"}}"#,
            r#"{"installed":{"client_id":"evil","client_secret":"x"}}"#,
        ] {
            assert!(GoogleClient::from_file(bad).is_err(), "{bad}");
        }
    }
}
