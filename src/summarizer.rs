//! Image summarizer with a content-addressed disk cache, ported from
//! image_summarizer.py. The cache is keyed by sha256(image bytes) so identical
//! images summarize once; writes are atomic (temp file + rename). The RAG prompt
//! and temperature (0.1) match the Python.

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use crate::llm::LlmConfig;

/// The RAG-optimized prompt, copied verbatim from image_summarizer.py so cache
/// keys and outputs stay comparable with the Python.
const RAG_PROMPT: &str = r#"
        You are an elite multimodal document-retrieval assistant.
Your task is to analyze the provided image and generate a concise, highly search-optimized Markdown summary to be indexed in a text-based RAG system.

Structure your output exactly using the following sections. Do not include any conversational filler (e.g., "Here is the summary").

### 1. Meta-data & Core Insight
- **Format & Topic**: [Visual Format, e.g., Line Chart, Flowchart] illustrating [Primary Topic].
- **Key Takeaway**: A 1-2 sentence summary of the central message, trend, or conclusion.

### 2. Essential Visual & Data Breakdown
- **Variables & Structure**: Briefly define the axes (X/Y), legends, or core workflow steps. Note any critical data points, color semantics, or statistical markers (e.g., HR, p-values).
- **Critical Text (OCR)**: Transcribe only the most important titles, labels, and acronyms necessary for keyword retrieval. (Do not transcribe every word if the image is text-heavy).

### 3. Semantic Keywords
- Provide a comma-separated list of 5-8 highly relevant keywords, synonyms, or search phrases a user might query to find this image.    )
    "#;

/// Cache directory. Resolved and created once per process — this is on the hot
/// path for every figure on every page, from several threads.
///
/// Precedence: `IMG_SUMMARY_CACHE_DIR` → `XDG_CACHE_HOME` → `$HOME/.cache` →
/// the system temp dir.
///
/// The default is deliberately **not** a relative path. It used to be plain
/// `"image_summaries_cache"`, which resolves against the *calling process's*
/// working directory — so importing this crate as a library and parsing a PDF
/// silently created a directory wherever the host application happened to be
/// running, and a second run from a different directory shared no cache. An
/// absolute per-user location is both correct library behaviour and a better
/// cache: content-addressed entries are reused across runs and across documents.
pub fn cache_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::var_os("IMG_SUMMARY_CACHE_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("XDG_CACHE_HOME")
                    .map(|c| PathBuf::from(c).join("guttersnipe/image_summaries"))
            })
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|h| PathBuf::from(h).join(".cache/guttersnipe/image_summaries"))
            })
            .unwrap_or_else(|| std::env::temp_dir().join("guttersnipe-image-summaries"));
        std::fs::create_dir_all(&dir).ok();
        dir
    })
}

/// Guess a mime type from the file extension (png default), matching Python's
/// mimetypes.guess_type usage.
pub(crate) fn guess_mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
    {
        Some(ref e) if e == "jpg" || e == "jpeg" => "image/jpeg",
        Some(ref e) if e == "webp" => "image/webp",
        Some(ref e) if e == "bmp" => "image/bmp",
        Some(ref e) if e == "tiff" || e == "tif" => "image/tiff",
        _ => "image/png",
    }
}

/// Content-addressed cache key: sha256 over the image bytes **and** the model and
/// prompt that will be asked about them.
///
/// Keyed on the bytes alone, changing `-m` or editing `RAG_PROMPT` silently
/// served summaries produced by the old model answering the old question. Hashing
/// the prompt itself rather than a hand-maintained version number means the key
/// cannot drift from the prompt.
pub fn cache_key(image_bytes: &[u8], model: &str) -> String {
    let mut h = Sha256::new();
    h.update(image_bytes);
    // Separators, so (bytes, model) cannot alias a different split of the same
    // concatenation.
    h.update([0u8]);
    h.update(model.as_bytes());
    h.update([0u8]);
    h.update(RAG_PROMPT.as_bytes());
    hex(&h.finalize())
}

/// The pre-model-keying key: sha256 of the image bytes alone.
///
/// Read-only. A cache of already-paid summaries would otherwise be invalidated
/// wholesale by the key change and have to be re-purchased; entries found under
/// this key are re-published under the current one, so the migration happens once
/// and nothing is ever written here again.
fn legacy_cache_key(image_bytes: &[u8]) -> String {
    hex(&Sha256::digest(image_bytes))
}

/// Read an already-cached summary for `key`, if one is on disk. Cheap enough to
/// call on the parsing thread (one stat + one small read).
///
/// A blank file is a **miss**: a truncated write (a full disk mid-run) would
/// otherwise be a permanent, silent, empty summary.
pub fn cached_summary(key: &str) -> Option<String> {
    std::fs::read_to_string(cache_dir().join(format!("{key}.md")))
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// A cached summary for `key`, falling back to the legacy bytes-only key and
/// migrating any hit forward. Use this rather than [`cached_summary`] wherever the
/// image bytes are at hand.
pub fn lookup_cached(key: &str, image_bytes: &[u8]) -> Option<String> {
    if let Some(hit) = cached_summary(key) {
        return Some(hit);
    }
    let legacy = cached_summary(&legacy_cache_key(image_bytes))?;
    publish(key, &legacy);
    Some(legacy)
}

/// Summarize image bytes whose cache key is already known, consulting and
/// populating the disk cache. Returns `(summary, was_cache_hit)`.
///
/// Callers that hash on a producer thread use this directly so worker threads
/// do no file I/O and no second hash.
///
/// # Errors
///
/// When the summary is not cached and the LLM call fails (see
/// [`crate::llm::generate_content`]). A failure to *write* the cache is not an
/// error: the summary has been paid for, so it is returned uncached.
pub fn summarize_bytes_cached(
    key: &str,
    image_bytes: &[u8],
    mime_type: &str,
    llm: &LlmConfig,
) -> Result<(String, bool)> {
    if let Some(cached) = lookup_cached(key, image_bytes) {
        return Ok((cached, true));
    }

    let summary = summarize_image_bytes(image_bytes, mime_type, llm)?;
    publish(key, &summary);
    Ok((summary, false))
}

/// Write `summary` into the cache under `key`, atomically and best-effort.
///
/// Best-effort is the point: by the time this runs the LLM call has been made
/// and billed, so a failure to persist must not turn a good summary into
/// `<!-- Image summarization failed -->` -- which is exactly what propagating the
/// write error used to do, most easily on a full disk.
fn publish(key: &str, summary: &str) {
    // A temp name unique per process AND per call: two threads can summarize
    // identical bytes concurrently.
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = cache_dir();
    let tmp = dir.join(format!(
        "{key}.{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(e) = std::fs::write(&tmp, summary) {
        eprintln!(
            "[!] summary cache write failed ({}): {e} -- keeping the summary, not caching it",
            tmp.display()
        );
        return;
    }
    if let Err(e) = std::fs::rename(&tmp, dir.join(format!("{key}.md"))) {
        eprintln!("[!] summary cache publish failed for {key}: {e}");
        std::fs::remove_file(&tmp).ok();
    }
}

/// Content-addressed summary for an image on disk: reads, hashes, delegates to
/// [`summarize_bytes_cached`]. Returns `(summary, was_cache_hit)`.
///
/// # Errors
///
/// When the image cannot be read, or as [`summarize_bytes_cached`].
pub fn summarize_image_cached(image_path: &Path, llm: &LlmConfig) -> Result<(String, bool)> {
    let data = std::fs::read(image_path)
        .with_context(|| format!("reading image {}", image_path.display()))?;
    let key = cache_key(&data, &llm.model);
    summarize_bytes_cached(&key, &data, guess_mime(image_path), llm)
}

/// Core LLM vision call for a summary, over raw image bytes. Uncached.
///
/// # Errors
///
/// As [`crate::llm::generate_content`].
pub fn summarize_image_bytes(
    image_bytes: &[u8],
    mime_type: &str,
    llm: &LlmConfig,
) -> Result<String> {
    let text = crate::llm::generate_content(
        llm,
        RAG_PROMPT,
        Some((image_bytes, mime_type)),
        /* response_json = */ false,
        /* temperature = */ 0.1,
    )?;
    Ok(text)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(DIGITS[(b >> 4) as usize] as char);
        s.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_legacy_cache_key_is_lowercase_sha256_hex() {
        // sha256("") — pins both the digest and the hex encoding.
        assert_eq!(
            legacy_cache_key(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(legacy_cache_key(b"a").len(), 64);
        assert_ne!(legacy_cache_key(b"a"), legacy_cache_key(b"b"));
    }

    /// The key must move when *anything* that determines the answer moves: the
    /// image, or the model asked about it. Keyed on bytes alone, switching `-m`
    /// silently served the old model's summaries.
    #[test]
    fn test_cache_key_covers_image_and_model() {
        let a = cache_key(b"image-a", "gemini-x");
        assert_eq!(a.len(), 64);
        assert_ne!(a, cache_key(b"image-b", "gemini-x"), "image must matter");
        assert_ne!(a, cache_key(b"image-a", "gemini-y"), "model must matter");
        assert_eq!(a, cache_key(b"image-a", "gemini-x"), "and be deterministic");
        // The prompt is hashed in, so the new key can never equal the old one.
        assert_ne!(a, legacy_cache_key(b"image-a"));
    }

    /// A blank cache file is a truncated write, not an answer. Treated as a hit it
    /// was a permanent silent empty summary.
    #[test]
    fn test_blank_cache_entry_is_a_miss() {
        let dir = std::env::temp_dir().join(format!("rpp_sum_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        std::env::set_var("IMG_SUMMARY_CACHE_DIR", &dir);
        // `cache_dir` memoizes per process, so only assert if we won the race to
        // set it -- other tests in this binary may have resolved it already.
        if cache_dir() == dir {
            std::fs::write(dir.join("blankkey.md"), "   \n").expect("write");
            assert_eq!(cached_summary("blankkey"), None, "blank file must miss");
            std::fs::write(dir.join("realkey.md"), "a summary").expect("write");
            assert_eq!(cached_summary("realkey").as_deref(), Some("a summary"));
            assert_eq!(cached_summary("absentkey"), None);
        }
        std::env::remove_var("IMG_SUMMARY_CACHE_DIR");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn test_guess_mime_from_extension() {
        assert_eq!(guess_mime(Path::new("x/page_1_img_1.png")), "image/png");
        assert_eq!(guess_mime(Path::new("x/a.JPEG")), "image/jpeg");
        assert_eq!(guess_mime(Path::new("x/noext")), "image/png");
    }
}
