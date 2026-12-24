//! Explicit web search for Chat and Work. Results leave the machine over the network;
//! the agent loop requires user approval before calling this tool.
use anyhow::{bail, Context, Result};
use regex::Regex;
use serde_json::Value;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const MAX_QUERY_CHARS: usize = 300;
const MAX_RESULT_CHARS: usize = 6_000;
const MAX_ORGANIC: usize = 5;
/// Keeps five long results inside `MAX_RESULT_CHARS`.
const MAX_EXCERPT_CHARS: usize = 900;
const MAX_PAGE_BYTES: usize = 512 * 1024;
const USER_AGENT: &str = concat!(
    "KeelDesktop/",
    env!("CARGO_PKG_VERSION"),
    " (local assistant; +https://github.com/olivermikkola/keel-desktop)"
);

/// Exa's free search refuses some IPv6 connections, so this client uses IPv4.
/// It follows no redirects: a Brave key must reach Brave only.
fn search_http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let built = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .local_address(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
        .user_agent(USER_AGENT)
        .build()?;
    Ok(CLIENT.get_or_init(|| built))
}

fn read_url_http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let built = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .dns_resolver(std::sync::Arc::new(PublicOnly))
        .user_agent(USER_AGENT)
        .build()?;
    Ok(CLIENT.get_or_init(|| built))
}

fn is_private_or_local_host(host: &str) -> bool {
    let h = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if let Ok(ip) = h.parse::<IpAddr>() {
        return !is_public_ip(ip);
    }
    // A name without a dot is a device on this network, not a web site.
    !h.contains('.')
        || [
            ".local",
            ".internal",
            ".localhost",
            ".lan",
            ".home",
            ".home.arpa",
            ".ts.net",
        ]
        .iter()
        .any(|end| h.ends_with(end))
}

/// Whether an address belongs to the open internet, not to this computer, its
/// network, or a private network such as Tailscale.
fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_documentation()
                || o[0] == 0
                || o[0] >= 240
                || (o[0] == 100 && (64..=127).contains(&o[1]))
                || (o[0] == 192 && o[1] == 0 && o[2] == 0)
                || (o[0] == 198 && (18..=19).contains(&o[1])))
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            let v4_in = |high: u16, low: u16| {
                let ([a, b], [c, d]) = (high.to_be_bytes(), low.to_be_bytes());
                is_public_ip(IpAddr::V4(Ipv4Addr::new(a, b, c, d)))
            };
            match s {
                // IPv4 inside IPv6: mapped, NAT64, and 6to4.
                [0, 0, 0, 0, 0, 0xffff, high, low] | [0x64, 0xff9b, 0, 0, 0, 0, high, low] => {
                    v4_in(high, low)
                }
                [0x2002, high, low, ..] => v4_in(high, low),
                // Only 2000::/3 is given out for the internet. Teredo and
                // documentation addresses are the exceptions inside it.
                _ => (s[0] & 0xe000) == 0x2000 && !(s[0] == 0x2001 && matches!(s[1], 0 | 0xdb8)),
            }
        }
    }
}

/// Looks up names for `read_url`. A public name can point at a private address,
/// so the address is checked here, and the connection uses exactly this one.
struct PublicOnly;

impl reqwest::dns::Resolve for PublicOnly {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let found = tokio::net::lookup_host((name.as_str(), 0)).await?;
            Ok(only_public(found.collect())?)
        })
    }
}

fn only_public(
    found: Vec<std::net::SocketAddr>,
) -> std::result::Result<reqwest::dns::Addrs, PrivateAddress> {
    if found.iter().any(|address| !is_public_ip(address.ip())) {
        return Err(PrivateAddress);
    }
    Ok(Box::new(found.into_iter()))
}

#[derive(Debug)]
struct PrivateAddress;

impl std::fmt::Display for PrivateAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("that address leads to a private network")
    }
}

impl std::error::Error for PrivateAddress {}

fn is_private_address_error(error: &reqwest::Error) -> bool {
    let mut cause: Option<&dyn std::error::Error> = Some(error);
    while let Some(now) = cause {
        if now.is::<PrivateAddress>() {
            return true;
        }
        cause = now.source();
    }
    false
}

/// Validates that `raw` is a public `http`/`https` URL without credentials or local/private hosts.
pub fn validate_public_url(raw: &str) -> Result<reqwest::Url> {
    let trimmed = raw.trim();
    let parsed = reqwest::Url::parse(trimmed).context("Enter a valid http:// or https:// URL")?;
    if !matches!(parsed.scheme(), "http" | "https") {
        bail!("Only http:// and https:// URLs can be read");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        bail!("URLs with embedded credentials are not allowed");
    }
    let host = parsed.host_str().unwrap_or("");
    if is_private_or_local_host(host) {
        bail!("Private or local network URLs cannot be read by read_url");
    }
    Ok(parsed)
}

/// Converts HTML into bounded readable plain text (stripping scripts, styles, and tags).
pub fn html_to_bounded_text(html: &str, max_chars: usize) -> String {
    let no_scripts =
        Regex::new(r"(?is)<(script|style|noscript)[^>]*>.*?</(script|style|noscript)>")
            .unwrap()
            .replace_all(html, " ");
    let no_tags = Regex::new(r"(?s)<[^>]+>")
        .unwrap()
        .replace_all(&no_scripts, " ");
    let decoded = decode_basic_entities(&no_tags);
    let collapsed = Regex::new(r"[ \t\r\n]+")
        .unwrap()
        .replace_all(&decoded, " ");
    let clean = collapsed.trim();
    if clean.chars().count() <= max_chars {
        clean.to_string()
    } else {
        let mut out: String = clean.chars().take(max_chars).collect();
        out.push_str("\n\n[Page content truncated.]");
        out
    }
}

/// Fetches a public web page (no redirects, 512 KB cap) and returns bounded readable text.
pub async fn read_url(url: &str) -> Result<String> {
    read_url_with_client(read_url_http_client()?, url).await
}

pub async fn read_url_with_client(client: &reqwest::Client, url: &str) -> Result<String> {
    let parsed = validate_public_url(url)?;
    let mut resp = client.get(parsed.clone()).send().await.map_err(|error| {
        if is_private_address_error(&error) {
            anyhow::anyhow!(
                "That page was not read, because its address leads to a private network."
            )
        } else {
            anyhow::Error::new(error).context("Could not reach that web page")
        }
    })?;
    if resp.status().is_redirection() {
        bail!("That URL redirected to another address; ask to read the final public URL directly.");
    }
    if !resp.status().is_success() {
        bail!("Web page returned HTTP {}", resp.status());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .context("Failed while reading web page")?
    {
        let remaining = MAX_PAGE_BYTES.saturating_sub(bytes.len());
        if remaining == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if bytes.len() >= MAX_PAGE_BYTES {
            break;
        }
    }
    let raw_text = String::from_utf8_lossy(&bytes);
    let body = html_to_bounded_text(&raw_text, MAX_RESULT_CHARS);
    if body.is_empty() {
        bail!("That page contained no readable text.");
    }
    Ok(format!("Content from {}:\n\n{}", parsed, body))
}

/// Where searches go. The user sees this before approving one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchService {
    /// Exa, then Tavily, then DuckDuckGo: free, without a key or an account.
    Free,
    /// The others use a key of the user's own, and only that company.
    Exa,
    Tavily,
    Brave,
}

impl SearchService {
    fn name(self) -> &'static str {
        match self {
            Self::Free | Self::Exa => "Exa",
            Self::Tavily => "Tavily",
            Self::Brave => "Brave",
        }
    }

    /// Names every company that may receive the search.
    pub fn destination(self) -> String {
        match self {
            Self::Free => "Exa, or to Tavily or DuckDuckGo if Exa does not answer".into(),
            own => format!("{}, with your key", own.name()),
        }
    }
}

struct Endpoints {
    exa: String,
    tavily: String,
    brave: String,
    duckduckgo: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            exa: "https://mcp.exa.ai/mcp".into(),
            tavily: "https://api.tavily.com/search".into(),
            brave: "https://api.search.brave.com/res/v1/web/search".into(),
            duckduckgo: "https://html.duckduckgo.com/html/".into(),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedKey {
    service: SearchService,
    key: String,
}

fn key_path(data_dir: &Path) -> PathBuf {
    data_dir.join("secrets").join("web_search.json")
}

/// A key that is there but unreadable is an error, so that a search never
/// goes to another company than the one the user chose.
fn saved_key(data_dir: &Path) -> Result<Option<SavedKey>> {
    match std::fs::read(key_path(data_dir)) {
        Ok(raw) => serde_json::from_slice(&raw)
            .ok()
            .context("The saved search key is damaged. Remove it on the Connectors page."),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).context("Could not read the saved search key"),
    }
}

pub fn search_service(data_dir: &Path) -> Result<SearchService> {
    Ok(saved_key(data_dir)?.map_or(SearchService::Free, |saved| saved.service))
}

/// Tries the key with one search before saving it outside the settings file.
pub async fn save_key(data_dir: &Path, service: SearchService, key: &str) -> Result<()> {
    save_key_at(&Endpoints::default(), data_dir, service, key).await
}

async fn save_key_at(
    endpoints: &Endpoints,
    data_dir: &Path,
    service: SearchService,
    key: &str,
) -> Result<()> {
    let key = key.trim().to_string();
    if key.is_empty() || service == SearchService::Free {
        bail!("Paste the key first.");
    }
    let saved = SavedKey { service, key };
    search_with_key(endpoints, &saved, "weather").await?;
    crate::remote::save_secret(&key_path(data_dir), &serde_json::to_vec(&saved)?)
        .context("Could not save the search key")
}

pub fn remove_key(data_dir: &Path) -> Result<()> {
    match std::fs::remove_file(key_path(data_dir)) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result.context("Could not remove the search key"),
    }
}

/// Searches the public web with the service the user approved and returns a
/// bounded text summary for the model.
pub async fn web_search(data_dir: &Path, approved: SearchService, query: &str) -> Result<String> {
    web_search_at(&Endpoints::default(), data_dir, approved, query).await
}

async fn web_search_at(
    endpoints: &Endpoints,
    data_dir: &Path,
    approved: SearchService,
    query: &str,
) -> Result<String> {
    let query = query.trim();
    if query.is_empty() {
        bail!("Search query must not be empty");
    }
    if query.chars().count() > MAX_QUERY_CHARS {
        bail!("Search query is too long (max {MAX_QUERY_CHARS} characters)");
    }
    let (name, hits) = if approved == SearchService::Free {
        search_free(endpoints, query).await?
    } else {
        let saved = saved_key(data_dir)?
            .filter(|saved| saved.service == approved)
            .context("The search did not run: the search key was changed. Try again.")?;
        let hits = search_with_key(endpoints, &saved, query).await?;
        (approved.name(), hits)
    };
    if hits.is_empty() {
        bail!("No search results found for that query.");
    }
    Ok(bounded(
        &format!(
            "Web search results for {query:?} (from {name}). In your answer, link the page that says it, like [page name](address).\n\n{}",
            format_hits(&hits)
        ),
        MAX_RESULT_CHARS,
        "\n\n[Search results truncated.]",
    ))
}

/// Asks the next company only when the one before it did not answer.
async fn search_free(endpoints: &Endpoints, query: &str) -> Result<(&'static str, Vec<Hit>)> {
    let client = search_http_client()?;
    let exa = match search_exa(client, &endpoints.exa, None, query).await {
        Ok(hits) => return Ok(("Exa", hits)),
        Err(error) => error,
    };
    let tavily = match search_tavily(client, &endpoints.tavily, None, query).await {
        Ok(hits) => return Ok(("Tavily", hits)),
        Err(error) => error,
    };
    match search_duckduckgo(client, &endpoints.duckduckgo, query).await {
        Ok(hits) => Ok(("DuckDuckGo", hits)),
        Err(duckduckgo) => bail!("{exa}\n{tavily}\n{duckduckgo}\n{NOT_RUN}"),
    }
}

async fn search_with_key(endpoints: &Endpoints, saved: &SavedKey, query: &str) -> Result<Vec<Hit>> {
    let client = search_http_client()?;
    let key = Some(saved.key.as_str());
    match saved.service {
        SearchService::Free => bail!("no key is needed"),
        SearchService::Exa => search_exa(client, &endpoints.exa, key, query).await,
        SearchService::Tavily => search_tavily(client, &endpoints.tavily, key, query).await,
        SearchService::Brave => search_brave(client, &endpoints.brave, &saved.key, query).await,
    }
    .map_err(|error| anyhow::anyhow!("The search did not run. {error}"))
}

const NOT_RUN: &str = "The search did not run. This says nothing about whether results exist. Searching again right now will most likely fail the same way. If you know a public page that has the answer, read it with read_url. Otherwise tell the user in plain words, without tool names, that web search does not work at the moment.";

fn bounded(text: &str, max_chars: usize, ending: &str) -> String {
    match text.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}{ending}", text[..end].trim_end()),
        None => text.to_string(),
    }
}

async fn bounded_body(mut resp: reqwest::Response) -> Result<String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > MAX_PAGE_BYTES {
            bail!("the answer was too large");
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[derive(Debug, Default)]
struct Hit {
    title: String,
    url: String,
    date: String,
    excerpt: String,
}

fn format_hits(hits: &[Hit]) -> String {
    let mut blocks = Vec::new();
    for (index, hit) in hits.iter().take(MAX_ORGANIC).enumerate() {
        let mut block = format!("{}. {}\n   {}", index + 1, hit.title, hit.url);
        if hit.date.starts_with(|c: char| c.is_ascii_digit()) {
            let day = hit.date.get(..10).unwrap_or(&hit.date);
            block.push_str(&format!("\n   Dated {day}"));
        }
        let excerpt = hit.excerpt.split_whitespace().collect::<Vec<_>>().join(" ");
        if !excerpt.is_empty() {
            block.push_str(&format!(
                "\n   {}",
                bounded(&excerpt, MAX_EXCERPT_CHARS, " …")
            ));
        }
        blocks.push(block);
    }
    blocks.join("\n\n")
}

/// A header value that is left out of debug output. The key itself is never
/// part of an error.
fn secret_header(text: &str) -> Result<reqwest::header::HeaderValue> {
    let mut value = reqwest::header::HeaderValue::from_str(text)
        .ok()
        .context("That is not a search key.")?;
    value.set_sensitive(true);
    Ok(value)
}

/// Sends the request and returns the text of a 200 answer. Only our own words
/// reach the model on a refusal, never the service's sign-up text.
async fn answer(name: &str, request: reqwest::RequestBuilder) -> Result<String> {
    let resp = request
        .send()
        .await
        .ok()
        .with_context(|| format!("{name} could not be reached."))?;
    if resp.status() != reqwest::StatusCode::OK {
        return Err(refusal(name, resp.status().as_u16()));
    }
    bounded_body(resp)
        .await
        .ok()
        .with_context(|| format!("{name}'s answer could not be read."))
}

fn refusal(name: &str, status: u16) -> anyhow::Error {
    match status {
        // Brave answers 422 to a key that it does not know.
        401 | 403 | 422 => anyhow::anyhow!("{name} did not accept the request or the key."),
        // Tavily uses 432 and 433 for a key's own limits.
        402 | 429 | 432 | 433 => anyhow::anyhow!("The searches at {name} are used up for now."),
        202 => anyhow::anyhow!("{name} asked for a robot check, which Keel cannot answer."),
        _ => anyhow::anyhow!("{name} answered with HTTP {status}."),
    }
}

/// Exa's public search for AI programs. Without a key it has a free limit.
async fn search_exa(
    client: &reqwest::Client,
    url: &str,
    key: Option<&str>,
    query: &str,
) -> Result<Vec<Hit>> {
    let mut request = client
        .post(url)
        .header("accept", "application/json, text/event-stream")
        .json(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "web_search_exa",
                "arguments": { "query": query, "numResults": MAX_ORGANIC }
            }
        }));
    if let Some(key) = key {
        request = request.header("x-api-key", secret_header(key)?);
    }
    exa_hits(&exa_reply_text(&answer("Exa", request).await?)?)
}

/// The reply is one JSON-RPC message, alone or as a `data:` line of an event.
fn exa_reply_text(body: &str) -> Result<String> {
    let reply = body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .chain(std::iter::once(body))
        .filter_map(|part| serde_json::from_str::<Value>(part.trim()).ok())
        .find(|value| value.get("result").is_some() || value.get("error").is_some())
        .context("Exa's answer could not be read.")?;
    let text = reply["result"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    if reply["result"]["isError"].as_bool() == Some(true) {
        // Refusals arrive as HTTP 200 with "… error (401): …" in the text.
        for status in [401, 402, 403, 429] {
            if text.contains(&format!("({status})")) {
                return Err(refusal("Exa", status));
            }
        }
        bail!("Exa could not search.");
    }
    Ok(text)
}

fn exa_hits(text: &str) -> Result<Vec<Hit>> {
    // A page can hold its own "---", so a result starts only at a title.
    let starts: Vec<usize> = text
        .match_indices("Title: ")
        .map(|(at, _)| at)
        .filter(|&at| at == 0 || text[..at].ends_with("\n---\n\n"))
        .collect();
    if starts.is_empty() {
        bail!("Exa sent no results.");
    }
    let mut hits = Vec::new();
    for (index, &start) in starts.iter().enumerate() {
        let end = starts.get(index + 1).copied().unwrap_or(text.len());
        let block = text[start..end].trim_end();
        let block = block.strip_suffix("---").unwrap_or(block);
        let (head, excerpt) = block.split_once("\nHighlights:").unwrap_or((block, ""));
        let field = |name: &str| {
            head.lines()
                .find_map(|line| line.strip_prefix(name))
                .map(|value| value.trim().to_string())
                .unwrap_or_default()
        };
        hits.push(Hit {
            title: field("Title:"),
            url: field("URL:"),
            date: field("Published:"),
            excerpt: excerpt.to_string(),
        });
    }
    Ok(hits)
}

/// Tavily's search. Without a key it has a free limit.
async fn search_tavily(
    client: &reqwest::Client,
    url: &str,
    key: Option<&str>,
    query: &str,
) -> Result<Vec<Hit>> {
    let request = client
        .post(url)
        .json(&serde_json::json!({ "query": query, "max_results": MAX_ORGANIC }));
    let request = match key {
        Some(key) => request.header("authorization", secret_header(&format!("Bearer {key}"))?),
        None => request.header("x-tavily-access-mode", "keyless"),
    };
    let body = answer("Tavily", request).await?;
    json_hits(
        "Tavily",
        &body,
        "/results",
        ["title", "url", "published_date", "content"],
    )
}

async fn search_brave(
    client: &reqwest::Client,
    url: &str,
    key: &str,
    query: &str,
) -> Result<Vec<Hit>> {
    let count = MAX_ORGANIC.to_string();
    let request = client
        .get(url)
        .query(&[("q", query), ("count", &count)])
        .header("accept", "application/json")
        .header("x-subscription-token", secret_header(key)?);
    let body = answer("Brave", request).await?;
    // Brave leaves "web" out when it found nothing.
    if serde_json::from_str::<Value>(&body).is_ok_and(|value| value["web"].is_null()) {
        return Ok(Vec::new());
    }
    let fields = ["title", "url", "page_age", "description"];
    let mut hits = json_hits("Brave", &body, "/web/results", fields)?;
    for hit in &mut hits {
        hit.excerpt = html_to_bounded_text(&hit.excerpt, MAX_EXCERPT_CHARS);
    }
    Ok(hits)
}

/// `fields` are the names of the title, address, date and text.
fn json_hits(name: &str, body: &str, list: &str, fields: [&str; 4]) -> Result<Vec<Hit>> {
    let value: Value = serde_json::from_str(body).unwrap_or_default();
    let results = value
        .pointer(list)
        .and_then(Value::as_array)
        .with_context(|| format!("{name} sent no results."))?;
    Ok(results
        .iter()
        .map(|result| {
            let [title, url, date, excerpt] =
                fields.map(|field| result[field].as_str().unwrap_or("").to_string());
            Hit {
                title,
                url,
                date,
                excerpt,
            }
        })
        .collect())
}

/// DuckDuckGo shows a "are you a robot" page instead of results, mostly with
/// status 202. That is not "nothing found": the search never ran.
fn is_robot_check(html: &str) -> bool {
    html.contains("anomaly-modal") && !html.contains("result__a")
}

async fn search_duckduckgo(client: &reqwest::Client, url: &str, query: &str) -> Result<Vec<Hit>> {
    let html = answer("DuckDuckGo", client.get(url).query(&[("q", query)])).await?;
    if is_robot_check(&html) {
        return Err(refusal("DuckDuckGo", 202));
    }
    Ok(organic_hits(&html))
}

/// Extracts a few organic result titles/URLs/snippets from DuckDuckGo HTML.
fn organic_hits(html: &str) -> Vec<Hit> {
    let link_re =
        Regex::new(r#"(?s)class="result__a"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).expect("link re");
    let snippet_re =
        Regex::new(r#"(?s)class="result__snippet"[^>]*>(.*?)</(?:a|td|div)>"#).expect("snippet re");
    let tag_re = Regex::new(r"<[^>]+>").expect("tag strip regex");
    let links: Vec<_> = link_re.captures_iter(html).take(MAX_ORGANIC).collect();
    let snippets: Vec<_> = snippet_re.captures_iter(html).take(MAX_ORGANIC).collect();
    let mut hits = Vec::new();
    for (i, caps) in links.iter().enumerate() {
        let href = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let title = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let snippet = snippets
            .get(i)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str())
            .unwrap_or("");
        let title = decode_basic_entities(tag_re.replace_all(title, "").trim());
        let snippet = decode_basic_entities(tag_re.replace_all(snippet, "").trim());
        let url = unwrap_duckduckgo_redirect(href);
        if title.is_empty() && url.is_empty() {
            continue;
        }
        hits.push(Hit {
            title,
            url,
            excerpt: snippet,
            ..Default::default()
        });
    }
    hits
}

fn unwrap_duckduckgo_redirect(href: &str) -> String {
    let href = html_unescape_attr(href);
    if let Some(idx) = href.find("uddg=") {
        let encoded = &href[idx + 5..];
        let end = encoded.find('&').unwrap_or(encoded.len());
        return urlencoding_decode(&encoded[..end]);
    }
    if href.starts_with("http://") || href.starts_with("https://") {
        href
    } else {
        String::new()
    }
}

fn html_unescape_attr(value: &str) -> String {
    decode_basic_entities(value)
}

fn decode_basic_entities(value: &str) -> String {
    value
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

fn urlencoding_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let h = from_hex(bytes[i + 1]);
                let l = from_hex(bytes[i + 2]);
                if let (Some(h), Some(l)) = (h, l) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let name = format!("keel-search-{}", uuid::Uuid::new_v4());
            Self(std::env::temp_dir().join(name))
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Answers every request with `reply` and returns what it was sent.
    async fn fake_service(
        status: u16,
        reply: impl Into<String>,
    ) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let reply = reply.into();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = vec![0; 8192];
                let size = stream.read(&mut request).await.unwrap();
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&request[..size]).into_owned());
                let answer = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                stream.write_all(answer.as_bytes()).await.unwrap();
            }
        });
        (url, seen)
    }

    fn exa_event(text: &str) -> String {
        let reply = json!({"jsonrpc": "2.0", "id": 1, "result": {"content": [{"type": "text", "text": text}]}});
        format!("event: message\ndata: {reply}\n\n")
    }

    const TAVILY_PAGE: &str =
        r#"{"results":[{"title":"Liiga","url":"https://liiga.fi","content":"KooKoo lost"}]}"#;
    const DUCK_PAGE: &str = r#"<a class="result__a" href="https://example.com/duck">Duck</a>"#;

    #[test]
    fn five_long_exa_results_all_fit() {
        let block = |n: usize| {
            format!(
                "Title: Page {n}\nURL: https://example.com/{n}\nPublished: 2026-11-24T01:02:15.000Z\nAuthor: N/A\nHighlights:\nKärki {n}\n\n---\n\nmore {}",
                "ä".repeat(3000)
            )
        };
        let text = (1..=5).map(block).collect::<Vec<_>>().join("\n\n---\n\n");
        let hits = exa_hits(&exa_reply_text(&exa_event(&text)).unwrap()).unwrap();
        assert_eq!(hits.len(), 5);
        let shown = format_hits(&hits);
        for n in 1..=5 {
            assert!(shown.contains(&format!("{n}. Page {n}\n   https://example.com/{n}")));
            assert!(shown.contains(&format!("Kärki {n} --- more")));
        }
        assert!(shown.contains("Dated 2026-11-24\n"));
        assert!(shown.chars().count() < MAX_RESULT_CHARS);
    }

    #[test]
    fn an_exa_refusal_inside_a_good_reply_is_an_error() {
        // What Exa sent for a wrong key on 2026-12-24, with HTTP 200.
        let refused = r#"{"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"web_search_exa error (401): Invalid API key. Create a key at https://dashboard.exa.ai/api-keys"}],"isError":true}}"#;
        let error = exa_reply_text(refused).unwrap_err().to_string();
        assert!(error.contains("did not accept"), "{error}");
        assert!(!error.contains("dashboard"), "{error}");
        assert!(exa_reply_text("<html>").is_err());
        // Advice to sign up is not a search result.
        assert!(exa_hits("Free limit reached. Create a key.").is_err());
    }

    #[tokio::test]
    async fn free_search_asks_the_next_company_only_when_one_fails() {
        let dir = TestDir::new();
        assert_eq!(search_service(&dir.0).unwrap(), SearchService::Free);
        let page =
            "Title: Liiga\nURL: https://liiga.fi\nPublished: N/A\nAuthor: N/A\nHighlights:\nTappara";
        let (exa, _) = fake_service(200, exa_event(page)).await;
        let (tavily, tavily_seen) = fake_service(200, TAVILY_PAGE).await;
        let (duckduckgo, duck_seen) = fake_service(200, DUCK_PAGE).await;
        let (busy, _) = fake_service(429, "").await;
        // Tavily's docs: at the limit it answers with words for the AI.
        let (advice, _) = fake_service(200, r#"{"message":"Sign up for a key"}"#).await;
        let (robot, _) = fake_service(202, DUCK_PAGE).await;
        let search = |exa: &str, tavily: &str, duckduckgo: &str| {
            let endpoints = Endpoints {
                exa: exa.into(),
                tavily: tavily.into(),
                duckduckgo: duckduckgo.into(),
                ..Default::default()
            };
            let dir = dir.0.clone();
            async move { web_search_at(&endpoints, &dir, SearchService::Free, "liiga").await }
        };

        let found = search(&exa, &tavily, &duckduckgo).await.unwrap();
        assert!(found.contains("(from Exa)") && found.contains("Tappara"));
        assert!(!found.contains("Dated"), "{found}");
        assert!(tavily_seen.lock().unwrap().is_empty());

        let found = search(&busy, &tavily, &duckduckgo).await.unwrap();
        assert!(found.contains("(from Tavily)") && found.contains("KooKoo"));
        assert!(tavily_seen.lock().unwrap()[0].contains("x-tavily-access-mode: keyless"));
        assert!(duck_seen.lock().unwrap().is_empty());

        let found = search(&busy, &advice, &duckduckgo).await.unwrap();
        assert!(found.contains("(from DuckDuckGo)"), "{found}");

        // A 202 is refused even when the page looks like results.
        let error = search(&busy, &advice, &robot).await.unwrap_err();
        let error = error.to_string();
        assert!(error.contains("used up for now"), "{error}");
        assert!(error.contains("robot check"), "{error}");
        assert!(error.contains("did not run"), "{error}");
        assert!(!error.contains("Sign up"), "{error}");
    }

    #[tokio::test]
    async fn a_key_goes_to_its_own_company_only_and_stays_out_of_errors() {
        const KEY: &str = "my-secret-key";
        let brave_page = r#"{"web":{"results":[{"title":"Liiga","url":"https://liiga.fi","description":"<strong>Tappara</strong> won"}]}}"#;
        let exa_page = exa_event("Title: Liiga\nURL: https://liiga.fi\nHighlights:\nTappara won");
        for (service, page, header) in [
            (SearchService::Brave, brave_page, "x-subscription-token: "),
            (SearchService::Tavily, TAVILY_PAGE, "authorization: Bearer "),
            (SearchService::Exa, exa_page.as_str(), "x-api-key: "),
        ] {
            let dir = TestDir::new();
            let (own, own_seen) = fake_service(200, page).await;
            let (refusing, _) = fake_service(401, format!("bad key {KEY}")).await;
            let (other, other_seen) = fake_service(200, DUCK_PAGE).await;
            let to = |own: &str| {
                let pick = |this| if this == service { own } else { &other }.to_string();
                Endpoints {
                    exa: pick(SearchService::Exa),
                    tavily: pick(SearchService::Tavily),
                    brave: pick(SearchService::Brave),
                    duckduckgo: other.clone(),
                }
            };

            let error = save_key_at(&to(&refusing), &dir.0, service, KEY)
                .await
                .unwrap_err();
            assert!(!format!("{error:?}").contains(KEY), "{error:?}");
            assert_eq!(search_service(&dir.0).unwrap(), SearchService::Free);

            save_key_at(&to(&own), &dir.0, service, &format!(" {KEY}\n"))
                .await
                .unwrap();
            assert_eq!(search_service(&dir.0).unwrap(), service);
            let found = web_search_at(&to(&own), &dir.0, service, "liiga")
                .await
                .unwrap();
            assert!(found.contains(&format!("(from {})", service.name())));
            for request in own_seen.lock().unwrap().iter() {
                assert_eq!(request.matches(KEY).count(), 1, "{request}");
                assert!(request.contains(&format!("{header}{KEY}\r\n")), "{request}");
            }

            // A failure with the user's own key never sends the search elsewhere.
            let error = web_search_at(&to(&refusing), &dir.0, service, "liiga")
                .await
                .unwrap_err();
            assert!(!format!("{error:?}").contains(KEY), "{error:?}");
            remove_key(&dir.0).unwrap();
            assert_eq!(search_service(&dir.0).unwrap(), SearchService::Free);
            // An approval for one company does not cover the others.
            let changed = web_search_at(&to(&own), &dir.0, service, "liiga").await;
            assert!(changed.is_err());
            assert!(other_seen.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn a_damaged_key_does_not_fall_back_to_another_company() {
        let dir = TestDir::new();
        crate::remote::save_secret(&key_path(&dir.0), b"{").unwrap();
        assert!(search_service(&dir.0).is_err());
        remove_key(&dir.0).unwrap();
        assert!(search_service(&dir.0).is_ok());
    }

    #[test]
    fn a_robot_check_is_not_an_empty_result() {
        let page =
            r#"<div class="anomaly-modal__title">Unfortunately, bots use DuckDuckGo too.</div>"#;
        assert!(is_robot_check(page));
        assert!(!is_robot_check("<p>No results.</p>"));
        // A result page that only mentions the word is still a result page.
        let found =
            r#"<a class="result__a" href="https://example.com">anomaly-modal explained</a>"#;
        assert!(!is_robot_check(found));
    }

    #[test]
    fn formats_organic_html_results() {
        let html = r#"
            <div class="result">
              <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fone">Example One</a>
              <a class="result__snippet">First snippet about one.</a>
            </div>
            <div class="result">
              <a class="result__a" href="https://example.com/two">Example Two</a>
              <a class="result__snippet">Second snippet.</a>
            </div>
        "#;
        let text = format_hits(&organic_hits(html));
        assert!(text.contains("Example One"));
        assert!(text.contains("https://example.com/one"));
        assert!(text.contains("First snippet about one."));
        assert!(text.contains("Example Two"));
    }

    #[test]
    fn rejects_empty_query() {
        let err =
            futures_executor_block_on(web_search(Path::new("/none"), SearchService::Free, "   "))
                .unwrap_err();
        assert!(err.to_string().contains("empty"));
    }

    #[test]
    fn read_url_blocks_private_hosts_credentials_and_cleans_html() {
        assert!(validate_public_url("https://example.com/docs").is_ok());
        for bad in [
            "file:///etc/passwd",
            "http://127.0.0.1:8080/health",
            "http://localhost/admin",
            "http://10.0.0.1/internal",
            "http://172.16.0.5/secret",
            "http://192.168.1.1/router",
            "http://169.254.169.254/latest/meta-data",
            "http://100.64.0.1/ts",
            "http://[::1]/meta",
            "http://user:pass@example.com/",
            "http://mybox.local/status",
            "http://localhost./admin",
            "http://router/",
            "http://box.example.ts.net/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:192.168.1.1]/",
            "http://[64:ff9b::10.0.0.1]/",
            "http://[fd00::1]/",
            "http://[fe80::1]/",
            "http://198.18.0.1/",
        ] {
            assert!(validate_public_url(bad).is_err(), "expected reject: {bad}");
        }
        for good in ["http://1.1.1.1/", "http://[2606:4700:4700::1111]/"] {
            assert!(validate_public_url(good).is_ok(), "expected allow: {good}");
        }
        let clean = html_to_bounded_text(
            "<html><head><style>body{color:red}</style><script>alert(1)</script></head><body><h1>Hello &amp; Welcome</h1><p>Local AI</p></body></html>",
            200,
        );
        assert!(clean.contains("Hello & Welcome"));
        assert!(clean.contains("Local AI"));
        assert!(!clean.contains("alert(1)"));
        assert!(!clean.contains("color:red"));
    }

    #[tokio::test]
    async fn a_name_that_leads_to_a_private_address_is_not_opened() {
        // "localhost" stands in for a public name whose owner points it here.
        let error = read_url_http_client()
            .unwrap()
            .get("http://localhost:9/")
            .send()
            .await
            .unwrap_err();
        assert!(is_private_address_error(&error), "{error:?}");

        let at = |ip: &str| std::net::SocketAddr::new(ip.parse().unwrap(), 0);
        assert!(only_public(vec![at("1.1.1.1")]).is_ok());
        assert!(only_public(vec![at("1.1.1.1"), at("192.168.1.1")]).is_err());
    }

    #[tokio::test]
    #[ignore = "searches the real web; run with --ignored when online"]
    async fn live_free_search_works_without_a_key() {
        let dir = TestDir::new();
        let no_exa = Endpoints {
            exa: "http://127.0.0.1:9/".into(),
            ..Default::default()
        };
        // Tavily allows only a few free searches in ten minutes: ask it once.
        for (endpoints, name, query) in [
            (&Endpoints::default(), "Exa", "Liiga 2026 mestari"),
            (&Endpoints::default(), "Exa", "sää Turku huomenna"),
            (&no_exa, "Tavily", "Liiga 2026 mestari"),
        ] {
            let out = web_search_at(endpoints, &dir.0, SearchService::Free, query)
                .await
                .unwrap();
            println!("{out}\n\n=====\n");
            assert!(out.contains(&format!("(from {name})")), "{out}");
            assert!(out.contains("5. "), "{out}");
            assert!(out.chars().count() <= MAX_RESULT_CHARS + 40);
        }
    }

    #[tokio::test]
    #[ignore = "asks the real services with a wrong key; run with --ignored when online"]
    async fn live_wrong_keys_are_refused() {
        let dir = TestDir::new();
        for service in [
            SearchService::Exa,
            SearchService::Tavily,
            SearchService::Brave,
        ] {
            let error = save_key(&dir.0, service, "not-a-key").await.unwrap_err();
            println!("{service:?}: {error}");
            assert!(error.to_string().contains("did not accept"), "{error}");
        }
    }

    fn futures_executor_block_on<F: std::future::Future>(fut: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(fut)
    }
}
