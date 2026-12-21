//! OpenAI-compatible Chat Completions client + page-level vision OCR fallback,
//! ported from llm_helper.py. Speaks `POST {base_url}/chat/completions` directly
//! via reqwest (blocking), so any server implementing that spec works: OpenAI,
//! Gemini's OpenAI-compat endpoint, vLLM, Ollama, LiteLLM, and so on.
//!
//! Configuration is [`LlmConfig`]: base URL, API key and model, each taken from
//! an explicit value (CLI flag / Python kwarg), then `LLM_*`, then `OPENAI_*`.

use anyhow::{anyhow, Result};
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Per-attempt request timeout.
const TIMEOUT_SECS: u64 = 90;
/// Total attempts per call (1 initial + 3 retries).
const MAX_ATTEMPTS: u32 = 4;
/// Wall-clock ceiling for one call including retries, so a stuck job cannot
/// hold a concurrency slot for `MAX_ATTEMPTS * TIMEOUT_SECS`.
const JOB_DEADLINE_SECS: u64 = 180;
/// First retry delay; doubles per attempt (0.8 / 1.6 / 3.2 s).
const BASE_BACKOFF_MS: u64 = 800;
/// A server-sent `Retry-After` longer than this is clamped.
const MAX_RETRY_AFTER_SECS: u64 = 30;

/// Endpoint, credential and model for every LLM call.
///
/// `Debug` is written by hand to print `api_key` as `<redacted>`: a derived one
/// would publish the key through any `{:?}` of this or of a struct holding it.
#[derive(Clone)]
pub struct LlmConfig {
    /// Everything before `/chat/completions`, e.g. `https://api.openai.com/v1`.
    pub base_url: String,
    /// Sent as a bearer token. A keyless local server takes any dummy value.
    pub api_key: String,
    /// Model id, e.g. `gpt-4o-mini`. Must accept image input.
    pub model: String,
}

impl std::fmt::Debug for LlmConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &REDACTED)
            .field("model", &self.model)
            .finish()
    }
}

impl LlmConfig {
    /// Resolve each field independently: the explicit value (CLI `--base-url` /
    /// `-k` / `-m`, Python `base_url=` / `api_key=` / `model=`) first, then
    /// `LLM_BASE_URL` / `LLM_API_KEY` / `LLM_MODEL`, then `OPENAI_BASE_URL` /
    /// `OPENAI_API_KEY`.
    ///
    /// `None` — LLM off, local parse only — when `PDF_NO_LLM` is set or any field
    /// is missing. There is no default endpoint or model: guessing a provider on
    /// the user's behalf sends their documents somewhere they did not choose. A
    /// keyless local server takes a dummy key (`LLM_API_KEY=none`).
    ///
    /// `PDF_NO_LLM=1` (CLI `--no-llm`) beats even explicit values: a fully-local
    /// run must never make the parse depend on a network response. This is what
    /// makes benchmark runs deterministic.
    pub fn resolve(
        base_url: Option<String>,
        api_key: Option<String>,
        model: Option<String>,
    ) -> Option<Self> {
        if llm_disabled() {
            return None;
        }
        let pick = |explicit: Option<String>, vars: &[&str]| {
            explicit.and_then(nonempty).or_else(|| {
                vars.iter()
                    .find_map(|v| std::env::var(v).ok().and_then(nonempty))
            })
        };
        let base_url = pick(base_url, &["LLM_BASE_URL", "OPENAI_BASE_URL"]);
        let api_key = pick(api_key, &["LLM_API_KEY", "OPENAI_API_KEY"]);
        let model = pick(model, &["LLM_MODEL"]);
        match (base_url, api_key, model) {
            (Some(base_url), Some(api_key), Some(model)) => Some(Self {
                base_url: base_url.trim().trim_end_matches('/').to_string(),
                api_key,
                model,
            }),
            (None, None, None) => None,
            // Half-configured is almost certainly a mistake; say which half.
            (b, k, m) => {
                let missing: Vec<&str> = [
                    (
                        b.is_none(),
                        "base URL (--base-url / LLM_BASE_URL / OPENAI_BASE_URL)",
                    ),
                    (k.is_none(), "API key (-k / LLM_API_KEY / OPENAI_API_KEY)"),
                    (m.is_none(), "model (-m / LLM_MODEL)"),
                ]
                .into_iter()
                .filter_map(|(gone, what)| gone.then_some(what))
                .collect();
                eprintln!(
                    "[!] LLM disabled, missing: {}. Parsing locally only.",
                    missing.join(", ")
                );
                None
            }
        }
    }
}

/// An empty or whitespace-only value is *absent*, not a value.
///
/// Load-bearing. Without it `LLM_API_KEY=""` resolved to a key, which opens every
/// `llm.is_some()` gate in `parser.rs`, so each scanned page and each uncached
/// figure issued a request that could not succeed.
fn nonempty(k: String) -> Option<String> {
    (!k.trim().is_empty()).then_some(k)
}

/// Whether every LLM call is switched off for this process. Read from the
/// environment rather than passed as an argument so it reaches the worker
/// subprocesses by inheritance, exactly like `PDF_NO_STRUCTURE`.
pub fn llm_disabled() -> bool {
    crate::env_flag("PDF_NO_LLM")
}

/// Process-wide HTTP client. `Client` is `Send + Sync` and internally `Arc`, so
/// one instance serves every thread and its connection pool survives across
/// calls — building a fresh client per request costs a full TLS handshake.
///
/// Fallible rather than `expect`: the blocking client spawns a runtime thread,
/// which can fail under resource pressure, and a panic here took down each LLM
/// worker thread in turn (`OnceLock` re-runs a panicking init). A failure is not
/// cached, so the next call tries again; two threads racing to build is harmless,
/// the loser's client is simply dropped.
pub(crate) fn client() -> Result<&'static reqwest::blocking::Client, reqwest::Error> {
    static CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let built = reqwest::blocking::Client::builder()
        .redirect(safe_redirect_policy())
        .timeout(Duration::from_secs(TIMEOUT_SECS))
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(Duration::from_secs(120))
        .tcp_keepalive(Duration::from_secs(60))
        .build()?;
    Ok(CLIENT.get_or_init(|| built))
}

/// Retry policy, kept pure so it is testable without a network.
///
/// `status`: the HTTP status the server answered with, or `None` for a
/// transport-level error. `attempt` is 1-based and names the attempt that just
/// failed. Returns the deterministic delay before the next attempt; the caller
/// adds jitter. `None` means give up.
///
/// Retries `429` and `5xx` (transient server-side) plus transport errors.
/// Never retries `4xx` other than 429 — a malformed request or a rejected key
/// fails the same way every time, and retrying burns quota.
pub(crate) fn backoff_for(
    status: Option<u16>,
    attempt: u32,
    retry_after_secs: Option<u64>,
) -> Option<Duration> {
    if attempt >= MAX_ATTEMPTS {
        return None;
    }
    let retryable = match status {
        None => true,
        Some(429) => true,
        Some(s) => (500..=599).contains(&s),
    };
    if !retryable {
        return None;
    }
    Some(match retry_after_secs {
        Some(secs) => Duration::from_secs(secs.min(MAX_RETRY_AFTER_SECS)),
        None => Duration::from_millis(BASE_BACKOFF_MS << (attempt - 1)),
    })
}

/// Sub-millisecond clock noise as a jitter source, avoiding a `rand` dependency.
/// Spreads a wave of retrying threads over 250 ms.
pub(crate) fn jitter() -> Duration {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::from(d.subsec_nanos()));
    Duration::from_millis(nanos % 250)
}

/// Keep error bodies short — they end up inside a Markdown comment.
fn truncate(s: &str) -> &str {
    const MAX: usize = 300;
    if s.len() <= MAX {
        return s;
    }
    let end = (0..=MAX)
        .rev()
        .find(|&i| s.is_char_boundary(i))
        .unwrap_or(0);
    &s[..end]
}

/// Placeholder left where a key was.
const REDACTED: &str = "<redacted>";

/// Strip anything that looks like an API key out of a string on its way into the
/// Markdown output or the log.
///
/// Load-bearing, not defence in depth. Every failure message here is written
/// verbatim into the page Markdown (see `call_vision_fallback`), so any key that
/// reaches one is published in the parsed document. The configured key itself is
/// scrubbed by [`scrub_key`]; these two patterns cover keys it cannot know about:
///
/// - **`key=…`** — a query parameter. This crate sends the key as a header, but a
///   caller-supplied base URL can still carry one, and reqwest's error `Display`
///   prints the whole URL.
/// - **A bare `AIza…` key** — Google's error bodies (reached via its OpenAI-compat
///   endpoint) sometimes echo the credential back, and those bodies are reported.
///
/// Apply this *before* [`truncate`]: truncating first can leave a key that
/// started inside the first 300 bytes fully intact.
pub(crate) fn redact(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if let Some(len) = key_param_at(bytes, i) {
            out.push_str("key=");
            out.push_str(REDACTED);
            i += len;
            continue;
        }
        if let Some(len) = bare_key_at(bytes, i) {
            out.push_str(REDACTED);
            i += len;
            continue;
        }
        if let Some(len) = bearer_token_at(bytes, i) {
            out.push_str("Bearer ");
            out.push_str(REDACTED);
            i += len;
            continue;
        }
        if let Some(len) = sk_key_at(bytes, i) {
            out.push_str(REDACTED);
            i += len;
            continue;
        }
        // Not a match: copy this whole character, so multi-byte UTF-8 survives.
        let start = i;
        i += 1;
        while i < bytes.len() && !s.is_char_boundary(i) {
            i += 1;
        }
        out.push_str(&s[start..i]);
    }
    out
}

/// Length of a `key=<value>` run starting at `i`, or `None`. Case-insensitive on
/// the name, and the value ends at the first delimiter a URL or a log line would
/// use.
fn key_param_at(b: &[u8], i: usize) -> Option<usize> {
    let name = b.get(i..i + 4)?;
    if !name.eq_ignore_ascii_case(b"key=") {
        return None;
    }
    // A longer name ending in "key" (`monkey=`) is not the API key parameter.
    if i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'-') {
        return None;
    }
    let mut j = i + 4;
    while j < b.len()
        && !matches!(b[j], b'&' | b'#' | b')' | b'"' | b'\'' | b',' | b';')
        && !b[j].is_ascii_whitespace()
    {
        j += 1;
    }
    // `key=` with nothing after it has nothing to hide.
    (j > i + 4).then_some(j - i)
}

/// Length of a bare `AIza…` Google key starting at `i`, or `None`. Google keys
/// are 39 chars; the 20-char floor keeps this from firing on a truncated tail
/// while still catching one.
fn bare_key_at(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i..i + 4)? != b"AIza" {
        return None;
    }
    let mut j = i + 4;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'-') {
        j += 1;
    }
    (j - i >= 20).then_some(j - i)
}

fn bearer_token_at(b: &[u8], i: usize) -> Option<usize> {
    let prefix = b.get(i..i + 7)?;
    if !prefix.eq_ignore_ascii_case(b"Bearer ") {
        return None;
    }
    let mut j = i + 7;
    while j < b.len() && !b[j].is_ascii_whitespace() && !matches!(b[j], b'"' | b'\'' | b',' | b';')
    {
        j += 1;
    }
    (j - (i + 7) >= 8).then_some(j - i)
}

fn sk_key_at(b: &[u8], i: usize) -> Option<usize> {
    if b.get(i..i + 3)? != b"sk-" {
        return None;
    }
    if i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'-') {
        return None;
    }
    let mut j = i + 3;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] == b'-') {
        j += 1;
    }
    (j - i >= 16).then_some(j - i)
}

/// Limit redirects to 3 hops and stop before crossing origins (scheme, host,
/// or port) so bearer tokens cannot be leaked via redirect chains.
fn safe_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 3 {
            return attempt.stop();
        }
        if let Some(prev) = attempt.previous().first() {
            if prev.scheme() != attempt.url().scheme()
                || prev.host_str() != attempt.url().host_str()
                || prev.port_or_known_default() != attempt.url().port_or_known_default()
            {
                return attempt.stop();
            }
        }
        attempt.follow()
    })
}

/// [`redact`] then [`truncate`], for a body or error that goes into a comment.
fn safe(s: &str) -> String {
    truncate(&redact(s)).to_string()
}

/// Replace every occurrence of the configured key in `msg`. Keys shorter than 8
/// chars are left alone: a dummy key like `none` for a keyless local server is
/// not a secret, and scrubbing it would mangle ordinary words in the message.
pub(crate) fn scrub_key(msg: &str, api_key: &str) -> String {
    if api_key.len() < 8 {
        return msg.to_string();
    }
    msg.replace(api_key, REDACTED)
}

/// One attempt's failure: the message to report plus how to classify it.
struct Failure {
    /// HTTP status when the server answered; `None` = transport-level error.
    status: Option<u16>,
    retry_after: Option<u64>,
    msg: String,
    /// Set when retrying cannot possibly help (bad JSON, safety block).
    fatal: bool,
}

/// Chat Completions request body: one user message holding the prompt plus an
/// optional inline image as a `data:` URI. Pure, so the wire shape is testable.
///
/// `response_json` sets `response_format: {"type": "json_object"}`, which OpenAI
/// only accepts when the prompt mentions JSON — the OCR prompt does.
fn build_body(
    model: &str,
    prompt: &str,
    image: Option<(&[u8], &str)>,
    response_json: bool,
    temperature: f64,
) -> Value {
    let mut content: Vec<Value> = vec![json!({ "type": "text", "text": prompt })];
    if let Some((bytes, mime)) = image {
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        content.push(json!({
            "type": "image_url",
            "image_url": { "url": format!("data:{mime};base64,{b64}") }
        }));
    }
    let mut body = json!({
        "model": model,
        "temperature": temperature,
        "messages": [ { "role": "user", "content": content } ]
    });
    if response_json {
        body["response_format"] = json!({ "type": "json_object" });
    }
    body
}

/// Low-level Chat Completions call. Sends the prompt plus an optional inline
/// image, and returns the text of the first choice.
///
/// Retries 429, 5xx and transport errors with exponential backoff, within a
/// per-call deadline; see `backoff_for`.
///
/// # Errors
///
/// When the request fails for good: a non-retryable status (any other 4xx),
/// attempts or the deadline exhausted, an unparseable body, or a reply with no
/// text (a refusal or safety block). The message never contains the API key.
pub(crate) fn generate_content(
    cfg: &LlmConfig,
    prompt: &str,
    image: Option<(&[u8], &str)>,
    response_json: bool,
    temperature: f64,
) -> Result<String> {
    let body = build_body(&cfg.model, prompt, image, response_json, temperature);
    let url = format!("{}/chat/completions", cfg.base_url);
    let started = Instant::now();
    let mut attempt = 1u32;
    loop {
        let fail = match attempt_once(&url, &cfg.api_key, &body) {
            Ok(text) => return Ok(text),
            Err(f) => f,
        };
        let give_up = |msg: String| Err(anyhow!(scrub_key(&msg, &cfg.api_key)));
        if fail.fatal {
            return give_up(fail.msg);
        }
        let Some(delay) = backoff_for(fail.status, attempt, fail.retry_after) else {
            return give_up(fail.msg);
        };
        let delay = delay + jitter();
        if started.elapsed() + delay >= Duration::from_secs(JOB_DEADLINE_SECS) {
            return give_up(format!(
                "{} (gave up after {:.1}s)",
                fail.msg,
                started.elapsed().as_secs_f64()
            ));
        }
        std::thread::sleep(delay);
        attempt += 1;
    }
}

/// A single HTTP round-trip. Every failure carries its retry classification.
///
/// The key goes in the `Authorization` header, never the URL: reqwest's
/// transport-error `Display` prints the request URL, and that message ends up
/// inside the page Markdown. Messages are additionally passed through [`redact`]
/// here and [`scrub_key`] in the caller, which cover a key carried in the base URL
/// or echoed back in a response body.
fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") || host == "[::1]" {
        return true;
    }
    host.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|ip| ip.is_loopback())
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::Ipv6Addr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn client_for(url: &str) -> Result<&'static reqwest::blocking::Client, reqwest::Error> {
    if is_loopback_url(url) {
        static LOOPBACK_CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
        if let Some(c) = LOOPBACK_CLIENT.get() {
            return Ok(c);
        }
        let built = reqwest::blocking::Client::builder()
            .no_proxy()
            .redirect(safe_redirect_policy())
            .timeout(Duration::from_secs(TIMEOUT_SECS))
            .pool_max_idle_per_host(16)
            .pool_idle_timeout(Duration::from_secs(120))
            .tcp_keepalive(Duration::from_secs(60))
            .build()?;
        return Ok(LOOPBACK_CLIENT.get_or_init(|| built));
    }
    client()
}

fn attempt_once(url: &str, api_key: &str, body: &Value) -> Result<String, Failure> {
    let client = client_for(url).map_err(|e| Failure {
        status: None,
        retry_after: None,
        msg: format!("building the LLM HTTP client: {}", redact(&e.to_string())),
        fatal: true,
    })?;
    let resp = match client.post(url).bearer_auth(api_key).json(body).send() {
        Ok(r) => r,
        Err(e) => {
            let fatal = !(e.is_timeout() || e.is_connect() || e.is_request());
            return Err(Failure {
                status: None,
                retry_after: None,
                msg: format!("LLM request failed: {}", redact(&e.to_string())),
                fatal,
            });
        }
    };

    let status = resp.status();
    let retry_after = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());

    // Body read failures surface here, not from send(): a pooled connection the
    // server closed between requests fails mid-body and is worth retrying.
    let text = match resp.text() {
        Ok(t) => t,
        Err(e) => {
            return Err(Failure {
                status: None,
                retry_after,
                msg: format!("reading LLM response body: {}", redact(&e.to_string())),
                fatal: false,
            })
        }
    };

    if !status.is_success() {
        return Err(Failure {
            status: Some(status.as_u16()),
            retry_after,
            msg: format!("LLM API error {}: {}", status, safe(&text)),
            fatal: false,
        });
    }

    let parsed: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            return Err(Failure {
                status: Some(status.as_u16()),
                retry_after: None,
                msg: format!("parsing LLM JSON response: {}", redact(&e.to_string())),
                fatal: true,
            })
        }
    };

    // 2xx with no content is a refusal or safety block, not a transient failure.
    extract_text(&parsed).ok_or_else(|| Failure {
        status: Some(status.as_u16()),
        retry_after: None,
        msg: format!("LLM response had no text: {}", safe(&text)),
        fatal: true,
    })
}

/// The first choice's message content, if non-empty.
fn extract_text(resp: &Value) -> Option<String> {
    resp.get("choices")?
        .get(0)?
        .get("message")?
        .get("content")?
        .as_str()
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

/// A figure the LLM located during the page OCR fallback.
#[derive(Debug, Deserialize)]
struct Figure {
    #[serde(default = "default_counter")]
    counter: u32,
    #[serde(default)]
    top: f64,
    #[serde(default)]
    left: f64,
    #[serde(default)]
    bottom: f64,
    #[serde(default)]
    right: f64,
}

fn default_counter() -> u32 {
    1
}

/// The vision OCR prompt, ported from `call_gemini_vision_fallback`.
fn build_fallback_prompt(page_num: usize, page_width: f64, page_height: f64) -> String {
    format!(
        "You are a highly sophisticated PDF parser and layout restoration assistant.\n\
Here is a high-resolution image of PDF page number {page_num}. The physical page dimensions are {page_width}x{page_height}.\n\
Perform layout-aware content extraction (OCR), restoring all paragraphs, structural flow, headings, tables, and images.\n\n\
1. TEXT & TABLES:\n   - Reconstruct all page text in sequential flow.\n   - Convert any lists and tables into clean Markdown elements. All tables must be formatted as Markdown tables.\n\n\
2. IMAGES & FIGURES:\n   - Identify any diagrams, charts, graphs, figures, or visual illustrations in the image.\n   - Decide their bounding coordinates in normalized coordinates (0.0 to 1.0 relative to page bounds).\n   - For each graphic, place an inline Markdown image link precisely where it belongs in the flow, formatted exactly as:\n     `![Extracted Asset from Page {page_num}](extracted_assets/page_{page_num}_gemini_img_COUNTER.png)` where COUNTER starts at 1.\n\n\
Your output MUST be a valid JSON object matching this schema:\n\
{{\n  \"full_page_markdown\": \"Extracted sequential Markdown page text containing formatted tables and inline image placeholders.\",\n  \"figures\": [\n     {{\n       \"counter\": 1,\n       \"description\": \"Description of the visual graphic\",\n       \"top\": 0.23,\n       \"left\": 0.12,\n       \"bottom\": 0.56,\n       \"right\": 0.78\n     }}\n  ]\n}}\n\
Respond with JSON format strictly conforming to this schema."
    )
}

/// Result of a page-level LLM OCR fallback.
pub struct FallbackResult {
    /// The page as the model transcribed it, with figure summaries spliced in.
    pub markdown: String,
    /// Figures summarized successfully.
    pub summaries_count: usize,
}

/// Run the LLM OCR fallback over a rendered page. `page_png` is the
/// already-rendered page image bytes. Crops each returned figure from the page
/// image and summarizes it. Port of `call_gemini_vision_fallback`.
///
/// `crop_and_save`: callback that crops a normalized figure rect from the page
/// and writes it, returning the saved path (keeps this module engine-agnostic).
///
/// # Errors
///
/// The model could not be asked, or its answer was unusable (not JSON, or no
/// `full_page_markdown`). The message is plain text, redacted of the API key, for
/// the caller to report next to the page's local parse. Per-figure crop and
/// summary failures are not errors: they become comments inside the Markdown.
#[expect(
    clippy::too_many_arguments,
    reason = "page geometry, destination and LLM config are all required, and a struct used once would only rename them"
)]
pub(crate) fn call_vision_fallback<F>(
    page_png: &[u8],
    page_num: usize,
    assets_dir: &Path,
    llm: &LlmConfig,
    page_width: f64,
    page_height: f64,
    image_summary: bool,
    mut crop_and_save: F,
) -> Result<FallbackResult, String>
where
    F: FnMut(BBoxNorm, &Path) -> Result<()>,
{
    let mut summaries_count = 0usize;
    let prompt = build_fallback_prompt(page_num, page_width, page_height);

    let raw = generate_content(llm, &prompt, Some((page_png, "image/png")), true, 0.1)
        .map_err(|e| format!("LLM Fallback Exception: {e}"))?;
    let (mut markdown, figures) = parse_fallback_response(&raw)?;

    // Deduplicate model-supplied figure counters sequentially so duplicate IDs
    // cannot overwrite PNGs on disk or multiply placeholder replacements.
    let mut seen_counters = std::collections::HashSet::new();
    let mut next_free = 1u32;
    for fig in figures {
        let safe_counter = if seen_counters.insert(fig.counter) {
            fig.counter
        } else {
            while !seen_counters.insert(next_free) {
                next_free += 1;
            }
            next_free
        };
        let fig_filename = format!("page_{page_num}_gemini_img_{safe_counter}.png");
        let fig_path = assets_dir.join(&fig_filename);
        let norm = BBoxNorm {
            left: fig.left,
            top: fig.top,
            right: fig.right,
            bottom: fig.bottom,
        };
        if let Err(e) = crop_and_save(norm, &fig_path) {
            markdown.push_str(&format!(
                "\n\n<!-- Failed to crop LLM layout-determined visual asset: {e} -->"
            ));
            continue;
        }

        let fig_summary = if !image_summary {
            "<!-- Image summarization disabled -->".to_string()
        } else {
            match crate::summarizer::summarize_image_cached(&fig_path, llm) {
                Ok((s, _hit)) => {
                    summaries_count += 1;
                    s
                }
                Err(e) => format!("<!-- Image summarization failed: {e} -->"),
            }
        };

        // Insert the summary after the matching placeholder (once), using
        // `safe_counter` so deduplicated PNGs are always referenced cleanly.
        let orig_placeholder = format!(
            "![Extracted Asset from Page {}](extracted_assets/page_{}_gemini_img_{}.png)",
            page_num, page_num, fig.counter
        );
        let final_placeholder =
            format!("![Extracted Asset from Page {page_num}](extracted_assets/{fig_filename})");
        if safe_counter == fig.counter && markdown.contains(&orig_placeholder) {
            markdown = markdown.replacen(
                &orig_placeholder,
                &format!("{final_placeholder}\n\n{fig_summary}"),
                1,
            );
        } else {
            markdown.push_str(&format!("\n\n{final_placeholder}\n\n{fig_summary}"));
        }
    }

    Ok(FallbackResult {
        markdown,
        summaries_count,
    })
}

/// The page Markdown and figures out of the model's raw answer, tolerating the
/// ```json fences some models wrap it in, as the Python does.
///
/// A missing or non-string `full_page_markdown` is an error, not an empty page:
/// read as `""` it replaced the page's local text with nothing. An explicit `""`
/// is the model's answer for a blank page and stands. Malformed `figures` lose
/// only the figures.
fn parse_fallback_response(raw: &str) -> Result<(String, Vec<Figure>), String> {
    let parsed =
        parse_lenient_json(raw).map_err(|e| format!("LLM Fallback JSON parse error: {e}"))?;
    let markdown = parsed
        .get("full_page_markdown")
        .and_then(Value::as_str)
        .ok_or_else(|| "LLM Fallback response has no full_page_markdown string".to_string())?
        .to_string();
    let figures = parsed
        .get("figures")
        .and_then(|v| Vec::<Figure>::deserialize(v).ok())
        .unwrap_or_default();
    Ok((markdown, figures))
}

/// Normalized (0..1) figure rect returned by the LLM.
#[derive(Debug, Clone, Copy)]
pub struct BBoxNorm {
    /// Left edge; 0 is the page's left.
    pub left: f64,
    /// Top edge; 0 is the page's top.
    pub top: f64,
    /// Right edge; 1 is the page's right.
    pub right: f64,
    /// Bottom edge; 1 is the page's bottom.
    pub bottom: f64,
}

fn parse_lenient_json(text: &str) -> Result<Value> {
    let trimmed = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    // Strip ```json ... ``` fences.
    let inner = if let Some(idx) = trimmed.find("```json") {
        let after = &trimmed[idx + 7..];
        after.split("```").next().unwrap_or(after)
    } else if trimmed.contains("```") {
        let after = trimmed.split_once("```").map_or(trimmed, |x| x.1);
        after.split("```").next().unwrap_or(after)
    } else {
        trimmed
    };
    serde_json::from_str(inner.trim()).map_err(|e| anyhow!("lenient JSON parse: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_backoff_retries_transient_statuses() {
        assert!(backoff_for(Some(429), 1, None).is_some());
        assert!(backoff_for(Some(500), 1, None).is_some());
        assert!(backoff_for(Some(503), 1, None).is_some());
        // Transport error.
        assert!(backoff_for(None, 1, None).is_some());
    }

    #[test]
    fn test_backoff_gives_up_on_client_errors() {
        for status in [400u16, 401, 403, 404, 422] {
            assert!(
                backoff_for(Some(status), 1, None).is_none(),
                "status {status} must not be retried"
            );
        }
    }

    #[test]
    fn test_backoff_exhausts_attempts() {
        assert!(backoff_for(Some(429), MAX_ATTEMPTS - 1, None).is_some());
        assert!(backoff_for(Some(429), MAX_ATTEMPTS, None).is_none());
    }

    #[test]
    fn test_backoff_delays_increase() {
        let delays: Vec<Duration> = (1..MAX_ATTEMPTS)
            .map(|a| backoff_for(Some(503), a, None).expect("retryable"))
            .collect();
        assert_eq!(delays[0], Duration::from_millis(BASE_BACKOFF_MS));
        for pair in delays.windows(2) {
            assert!(pair[1] > pair[0], "delays must grow: {delays:?}");
        }
    }

    #[test]
    fn test_backoff_honours_and_clamps_retry_after() {
        assert_eq!(
            backoff_for(Some(429), 1, Some(5)),
            Some(Duration::from_secs(5))
        );
        assert_eq!(
            backoff_for(Some(429), 1, Some(600)),
            Some(Duration::from_secs(MAX_RETRY_AFTER_SECS))
        );
        // A Retry-After on a non-retryable status is still not retried.
        assert!(backoff_for(Some(400), 1, Some(5)).is_none());
    }

    #[test]
    fn test_truncate_is_char_boundary_safe() {
        let s = "é".repeat(400); // 800 bytes, 2 per char
        let t = truncate(&s);
        assert!(t.len() <= 300);
        assert!(s.starts_with(t));
        assert_eq!(truncate("short"), "short");
    }

    /// The exact shape that leaked into a committed output Markdown file: a
    /// reqwest transport error whose `Display` carried the whole request URL.
    /// The key here is fabricated -- pinning the real one would put it back.
    #[test]
    fn test_redact_strips_the_leaked_error_shape() {
        let leaked = "Gemini request failed: error sending request for url \
             (https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash\
             :generateContent?key=AIzaSyF4k3K3yF0rT3st1ngOnly0000000000000) (gave up after 180.9s)";
        let clean = redact(leaked);
        assert!(!clean.contains("AIza"), "key survived redaction: {clean}");
        assert!(clean.contains("key=<redacted>"), "{clean}");
        // Everything diagnostic must survive.
        assert!(clean.contains("gemini-2.5-flash"));
        assert!(clean.contains("gave up after 180.9s"));
        assert!(clean.contains("generativelanguage.googleapis.com"));
    }

    #[test]
    fn test_redact_catches_a_bare_key_in_a_response_body() {
        let body = r#"{"error":{"message":"API key not valid: AIzaSyA1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r"}}"#;
        let clean = redact(body);
        assert!(!clean.contains("AIza"), "{clean}");
        assert!(clean.contains("API key not valid"), "{clean}");
    }

    #[test]
    fn test_redact_leaves_ordinary_text_alone() {
        for s in [
            "Gemini API error 503: service unavailable",
            "monkey=business",          // a longer name ending in "key"
            "key=",                     // nothing to hide
            "AIzaShort",                // too short to be a key
            "réponse: échec du réseau", // multi-byte must survive byte-wise copying
        ] {
            assert_eq!(redact(s), s, "redact must not rewrite {s:?}");
        }
    }

    #[test]
    fn test_redact_stops_at_the_query_delimiter() {
        let clean = redact("?key=AIzaSyA1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r&alt=json");
        assert_eq!(clean, "?key=<redacted>&alt=json");
    }

    #[test]
    fn test_scrub_key_removes_the_configured_key() {
        let key = "sk-proj-abcdef0123456789";
        let msg = format!("LLM API error 401: Incorrect API key provided: {key}.");
        let clean = scrub_key(&msg, key);
        assert!(!clean.contains(key), "{clean}");
        assert!(
            clean.contains("Incorrect API key provided: <redacted>"),
            "{clean}"
        );
        // A dummy key for a keyless server is not a secret; leave the text alone.
        assert_eq!(scrub_key("no connection", "none"), "no connection");
    }

    #[test]
    fn test_build_body_is_chat_completions_shape() {
        let body = build_body("m", "describe", Some((b"\x89PNG", "image/png")), false, 0.1);
        assert_eq!(body["model"], "m");
        assert_eq!(body["temperature"], 0.1);
        let msg = &body["messages"][0];
        assert_eq!(msg["role"], "user");
        assert_eq!(
            msg["content"][0],
            json!({ "type": "text", "text": "describe" })
        );
        assert_eq!(msg["content"][1]["type"], "image_url");
        let url = msg["content"][1]["image_url"]["url"].as_str().expect("url");
        assert_eq!(url, "data:image/png;base64,iVBORw==");
        assert!(body.get("response_format").is_none());

        let body = build_body("m", "json please", None, true, 0.1);
        assert_eq!(
            body["messages"][0]["content"].as_array().map(Vec::len),
            Some(1)
        );
        assert_eq!(body["response_format"], json!({ "type": "json_object" }));
    }

    #[test]
    fn test_extract_text_reads_first_choice() {
        let ok = json!({ "choices": [ { "message": { "role": "assistant", "content": "hi" } } ] });
        assert_eq!(extract_text(&ok).as_deref(), Some("hi"));
        for empty in [
            json!({ "choices": [] }),
            json!({ "choices": [ { "message": { "content": null, "refusal": "no" } } ] }),
            json!({ "choices": [ { "message": { "content": "" } } ] }),
            json!({}),
        ] {
            assert_eq!(extract_text(&empty), None, "{empty}");
        }
    }

    /// One test, not several: these mutate process-wide environment, and cargo
    /// runs tests in threads.
    #[test]
    fn test_resolve_precedence_and_gating() {
        const VARS: [&str; 6] = [
            "LLM_BASE_URL",
            "LLM_API_KEY",
            "LLM_MODEL",
            "OPENAI_BASE_URL",
            "OPENAI_API_KEY",
            "PDF_NO_LLM",
        ];
        let clear = || VARS.iter().for_each(|v| std::env::remove_var(v));
        let resolved = |b: Option<&str>, k: Option<&str>, m: Option<&str>| {
            LlmConfig::resolve(b.map(Into::into), k.map(Into::into), m.map(Into::into))
                .map(|c| (c.base_url, c.api_key, c.model))
        };
        let triple = |b: &str, k: &str, m: &str| Some((b.into(), k.into(), m.into()));
        clear();

        // Nothing configured: off.
        assert_eq!(resolved(None, None, None), None);

        // OPENAI_* alone is enough for URL + key; the model has no OPENAI_ name.
        std::env::set_var("OPENAI_BASE_URL", "http://openai/v1/");
        std::env::set_var("OPENAI_API_KEY", "openai-key");
        assert_eq!(resolved(None, None, None), None, "model missing");
        std::env::set_var("LLM_MODEL", "env-model");
        assert_eq!(
            resolved(None, None, None),
            triple("http://openai/v1", "openai-key", "env-model"),
            "trailing slash trimmed"
        );

        // LLM_* beats OPENAI_*, explicit beats both -- per field.
        std::env::set_var("LLM_BASE_URL", "http://llm/v1");
        std::env::set_var("LLM_API_KEY", "llm-key");
        assert_eq!(
            resolved(None, None, None),
            triple("http://llm/v1", "llm-key", "env-model")
        );
        assert_eq!(
            resolved(None, Some("explicit-key"), Some("explicit-model")),
            triple("http://llm/v1", "explicit-key", "explicit-model")
        );

        // Blank is absent, at every level.
        std::env::set_var("LLM_API_KEY", "   ");
        assert_eq!(
            resolved(None, Some(""), None),
            triple("http://llm/v1", "openai-key", "env-model")
        );

        // PDF_NO_LLM beats even explicit values.
        std::env::set_var("PDF_NO_LLM", "1");
        assert!(llm_disabled());
        assert_eq!(resolved(Some("http://x"), Some("k"), Some("m")), None);
        std::env::set_var("PDF_NO_LLM", "0");
        assert!(!llm_disabled(), "only 1/true disable the LLM");

        clear();
    }

    #[test]
    fn fallback_response_reads_page_and_figures() {
        let raw = r#"{"full_page_markdown": "Page text", "figures": [{"counter": 2, "top": 0.1, "left": 0.2, "bottom": 0.3, "right": 0.4}]}"#;
        let (md, figs) = parse_fallback_response(raw).expect("valid");
        assert_eq!(md, "Page text");
        assert_eq!(figs.len(), 1);
        assert_eq!((figs[0].counter, figs[0].left), (2, 0.2));
    }

    #[test]
    fn fallback_response_tolerates_a_json_fence() {
        let raw = "Here you go:\n```json\n{\"full_page_markdown\": \"x\"}\n```";
        assert_eq!(parse_fallback_response(raw).expect("fenced").0, "x");
    }

    #[test]
    fn fallback_response_without_page_markdown_is_an_error() {
        for raw in [r#"{"figures": []}"#, r#"{"full_page_markdown": 3}"#] {
            let err = parse_fallback_response(raw).expect_err(raw);
            assert!(err.contains("no full_page_markdown"), "{err}");
        }
    }

    #[test]
    fn fallback_response_keeps_an_explicitly_blank_page() {
        let (md, figs) = parse_fallback_response(r#"{"full_page_markdown": ""}"#).expect("blank");
        assert_eq!(md, "");
        assert!(figs.is_empty());
    }

    #[test]
    fn fallback_response_drops_only_malformed_figures() {
        let raw = r#"{"full_page_markdown": "t", "figures": "not a list"}"#;
        let (md, figs) = parse_fallback_response(raw).expect("page survives");
        assert_eq!(md, "t");
        assert!(figs.is_empty());
    }

    #[test]
    fn fallback_response_rejects_non_json() {
        let err = parse_fallback_response("I cannot help with that.").expect_err("prose");
        assert!(err.starts_with("LLM Fallback JSON parse error"), "{err}");
    }

    #[test]
    fn debug_never_prints_the_key() {
        let cfg = LlmConfig {
            base_url: "https://api.example/v1".into(),
            api_key: "sk-secret-0123456789".into(),
            model: "m".into(),
        };
        let shown = format!("{cfg:?}");
        assert!(!shown.contains("sk-secret"), "{shown}");
        assert!(
            shown.contains("<redacted>") && shown.contains("api.example"),
            "{shown}"
        );
    }

    #[test]
    fn nonempty_treats_blank_as_absent() {
        assert_eq!(nonempty("k".into()).as_deref(), Some("k"));
        assert_eq!(nonempty(" padded ".into()).as_deref(), Some(" padded "));
        assert_eq!(nonempty(String::new()), None);
        assert_eq!(nonempty("   ".into()), None);
        assert_eq!(nonempty("\t\n".into()), None);
    }

    #[test]
    fn redact_scrubs_bearer_and_sk_tokens() {
        let s = "Authorization: Bearer abcdefgh12345678, key=sk-proj_0123456789abcdef";
        let clean = redact(s);
        assert!(!clean.contains("abcdefgh12345678"), "{clean}");
        assert!(!clean.contains("sk-proj_0123456789abcdef"), "{clean}");
        assert!(clean.contains("Bearer <redacted>"), "{clean}");
    }

    #[test]
    fn is_loopback_url_matches_only_local_hosts() {
        assert!(is_loopback_url(
            "http://127.0.0.1:11434/v1/chat/completions"
        ));
        assert!(is_loopback_url("HTTP://localhost:8000/v1"));
        assert!(is_loopback_url("http://[::1]:8080/v1"));
        assert!(!is_loopback_url("https://api.openai.com/v1"));
        assert!(!is_loopback_url("http://127.0.0.1.evil.com/v1"));
        assert!(!is_loopback_url("http://localhost.example.com/v1"));
        assert!(!is_loopback_url("http://127.0.0.1:80@evil.com/v1"));
        assert!(!is_loopback_url("http://localhost:80@evil.com/v1"));
    }

    #[test]
    #[ignore = "requires loopback TCP access (disallowed in offline sandboxes)"]
    fn generate_content_round_trips_local_http_stub() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).expect("read");
            let req = String::from_utf8_lossy(&buf[..n]);
            assert!(req.contains("POST /v1/chat/completions"));
            assert!(req
                .to_ascii_lowercase()
                .contains("authorization: bearer test-token-1234"));
            let body = r#"{"choices":[{"message":{"content":"hello from stub"}}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).expect("write");
        });

        let cfg = LlmConfig {
            base_url: format!("http://{addr}/v1"),
            api_key: "test-token-1234".into(),
            model: "mock-model".into(),
        };
        let out = generate_content(&cfg, "hi", None, false, 0.0).expect("stub reply");
        assert_eq!(out, "hello from stub");
        server.join().expect("server thread");
    }
}
