//! Configurable multi-strategy RAG chunking engine with line-accurate PDF
//! source traceability.
//!
//! Supports eight strategies via a single entry point [`chunk_document`]:
//! - [`ChunkStrategy::Structure`] *(default)*: heading/block-aware packing that
//!   keeps tables/figures atomic and optionally sub-splits oversized prose.
//! - [`ChunkStrategy::Fixed`]: sliding fixed-size window over a block-anchored stream.
//! - [`ChunkStrategy::Recursive`]: hierarchical separator-based splitting.
//! - [`ChunkStrategy::Sentence`]: deterministic rule-based sentence grouping.
//! - [`ChunkStrategy::Page`]: page-window grouping with optional page overlap.
//! - [`ChunkStrategy::Layout`]: geometry-aware splitting on column jumps,
//!   vertical gaps, headings, and table/figure captions.
//! - [`ChunkStrategy::ParentChild`]: two-pass hierarchical retrieval chunks linking
//!   larger `parent` sections to smaller `child` chunks.
//! - [`ChunkStrategy::Semantic`]: embedding similarity-break chunking using a
//!   caller-supplied [`Embedder`], an OpenAI-compatible `/v1/embeddings` API, or a
//!   deterministic pure-Rust TF-IDF lexical fallback.

use crate::error::Error;
use crate::geometry::normalize_bbox;
use crate::page::DocumentBlock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::str::FromStr;

/// Default approximate token budget per chunk (`~4 chars/token`).
pub const DEFAULT_MAX_CHUNK_TOKENS: usize = 384;

/// Default vertical gap (in PDF points) that triggers a layout chunk boundary.
pub const DEFAULT_SPATIAL_GAP_PT: f64 = 24.0;

/// Default horizontal jump (in PDF points) indicating a column transition.
pub const DEFAULT_COLUMN_JUMP_PT: f64 = 80.0;

/// Default similarity threshold for [`ChunkStrategy::Semantic`].
pub const DEFAULT_SIMILARITY_THRESHOLD: f64 = 0.75;

/// Default parent chunk size for [`ChunkStrategy::ParentChild`].
pub const DEFAULT_PARENT_SIZE: usize = 1024;

/// Default parent chunk overlap for [`ChunkStrategy::ParentChild`].
pub const DEFAULT_PARENT_OVERLAP: usize = 128;

/// Default child chunk size for [`ChunkStrategy::ParentChild`].
pub const DEFAULT_CHILD_SIZE: usize = 256;

/// Default child chunk overlap for [`ChunkStrategy::ParentChild`].
pub const DEFAULT_CHILD_OVERLAP: usize = 32;

/// Default recursive separators tried from coarsest to finest.
pub fn default_separators() -> Vec<String> {
    vec![
        "\n## ".to_string(),
        "\n### ".to_string(),
        "\n\n".to_string(),
        "\n".to_string(),
        ". ".to_string(),
        " ".to_string(),
    ]
}

/// Chunking strategy selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChunkStrategy {
    /// Heading/block-aware greedy packing (default, preserves tables/figures).
    #[default]
    Structure,
    /// Fixed-size sliding window across the anchored text stream.
    Fixed,
    /// Hierarchical splitting using configurable separators.
    Recursive,
    /// Deterministic rule-based sentence grouping.
    Sentence,
    /// Page-level grouping with configurable pages per chunk and overlap.
    Page,
    /// PDF geometry-aware chunking (columns, vertical gaps, captions).
    Layout,
    /// Hierarchical parent-child chunks for small-to-big retrieval.
    #[serde(alias = "parent-child")]
    ParentChild,
    /// Embedding cosine-similarity boundary detection.
    Semantic,
}

impl ChunkStrategy {
    /// Canonical snake_case identifier for this strategy.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Structure => "structure",
            Self::Fixed => "fixed",
            Self::Recursive => "recursive",
            Self::Sentence => "sentence",
            Self::Page => "page",
            Self::Layout => "layout",
            Self::ParentChild => "parent_child",
            Self::Semantic => "semantic",
        }
    }
}

impl fmt::Display for ChunkStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ChunkStrategy {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "structure" => Ok(Self::Structure),
            "fixed" => Ok(Self::Fixed),
            "recursive" => Ok(Self::Recursive),
            "sentence" => Ok(Self::Sentence),
            "page" => Ok(Self::Page),
            "layout" => Ok(Self::Layout),
            "parent_child" => Ok(Self::ParentChild),
            "semantic" => Ok(Self::Semantic),
            other => Err(Error::InvalidOption(format!(
                "unknown chunk strategy {other:?}; expected one of: \
                 structure, fixed, recursive, sentence, page, layout, parent_child, semantic"
            ))),
        }
    }
}

/// Measurement unit used for `chunk_size`, `chunk_overlap`, and `min_chunk_size`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeUnit {
    /// Approximate tokens (`~4 chars/token`, zero-dependency heuristic).
    #[default]
    Tokens,
    /// Unicode scalar characters.
    Chars,
    /// Whitespace-delimited words.
    Words,
    /// Rule-segmented sentences.
    Sentences,
    /// Document pages.
    Pages,
}

impl SizeUnit {
    /// Canonical snake_case identifier for this unit.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tokens => "tokens",
            Self::Chars => "chars",
            Self::Words => "words",
            Self::Sentences => "sentences",
            Self::Pages => "pages",
        }
    }
}

impl fmt::Display for SizeUnit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SizeUnit {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "tokens" | "token" => Ok(Self::Tokens),
            "chars" | "char" | "characters" => Ok(Self::Chars),
            "words" | "word" => Ok(Self::Words),
            "sentences" | "sentence" => Ok(Self::Sentences),
            "pages" | "page" => Ok(Self::Pages),
            other => Err(Error::InvalidOption(format!(
                "unknown size_unit {other:?}; expected one of: tokens, chars, words, sentences, pages"
            ))),
        }
    }
}

/// One traceable highlight region inside the source PDF corresponding to a chunk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HighlightSpan {
    /// 1-based page number.
    pub page: usize,
    /// Bounding box in top-down PDF points `[x0, top, x1, bottom]`.
    pub bbox: [f64; 4],
    /// Normalized bounding box clamped to `[0.0, 1.0]` relative to page dimensions.
    pub bbox_norm: [f64; 4],
    /// Index into the document's `blocks` vector.
    pub block_index: usize,
    /// Source block role (e.g. `"paragraph"`, `"heading"`, `"table"`, `"figure"`, `"ocr"`).
    pub kind: String,
}

/// A RAG-ready chunk assembled from reading-order [`DocumentBlock`]s with full
/// line-accurate PDF source traceability.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentChunk {
    /// 0-based sequential chunk index.
    pub index: usize,
    /// Stable chunk identifier (e.g. `"chunk_0"`, `"parent_0"`, `"child_0_2"`).
    #[serde(default)]
    pub id: String,
    /// Strategy identifier that produced this chunk.
    #[serde(default)]
    pub strategy: String,
    /// Hierarchy role for `parent_child` chunks (`"parent"` or `"child"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Parent chunk id for `"child"` chunks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// Linked child chunk ids for `"parent"` chunks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub child_ids: Vec<String>,
    /// Inclusive 1-based page range `(start_page, end_page)` covered by this chunk.
    pub pages: (usize, usize),
    /// Active heading hierarchy leading into this chunk.
    pub heading_path: Vec<String>,
    /// Plain searchable text joined from constituent slices.
    pub text: String,
    /// Markdown rendering joined from constituent slices.
    pub markdown: String,
    /// Approximate token count (`markdown.chars().count().div_ceil(4)`).
    pub approx_tokens: usize,
    /// Constituent [`DocumentBlock`]s belonging to this chunk.
    pub blocks: Vec<DocumentBlock>,
    /// Exact line-accurate highlight spans tracing this chunk back to the PDF.
    #[serde(default)]
    pub highlights: Vec<HighlightSpan>,
}

/// Full configuration for [`chunk_document`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChunkConfig {
    /// Chunking strategy to apply.
    pub strategy: ChunkStrategy,
    /// Target maximum chunk size measured in [`Self::size_unit`].
    pub chunk_size: usize,
    /// Unit for `chunk_size`, `chunk_overlap`, and `min_chunk_size`.
    pub size_unit: SizeUnit,
    /// Overlap carried between consecutive chunks in [`Self::size_unit`].
    pub chunk_overlap: usize,
    /// Optional minimum chunk size; undersized trailing chunks merge into neighbors.
    pub min_chunk_size: usize,
    /// Keep table blocks atomic (never split across chunks).
    pub keep_tables_atomic: bool,
    /// Keep figure blocks atomic (never split across chunks).
    pub keep_figures_atomic: bool,
    /// Populate `heading_path` metadata from the active heading stack.
    pub include_heading_path: bool,
    /// Prepend active heading breadcrumb to chunk `text` and `markdown`.
    pub prepend_heading_path: bool,
    /// Legacy trailing-block overlap count used by [`chunk_blocks`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlap_blocks: Option<usize>,
    /// Hierarchical separator list for [`ChunkStrategy::Recursive`].
    pub separators: Vec<String>,
    /// Number of pages per chunk for [`ChunkStrategy::Page`].
    pub pages_per_chunk: usize,
    /// Overlapping pages between consecutive chunks for [`ChunkStrategy::Page`].
    pub page_overlap: usize,
    /// Vertical gap in PDF points triggering a split in [`ChunkStrategy::Layout`].
    pub spatial_gap_pt: f64,
    /// Horizontal jump in PDF points triggering a column split in [`ChunkStrategy::Layout`].
    pub column_jump_pt: f64,
    /// Parent chunk size for [`ChunkStrategy::ParentChild`].
    pub parent_size: usize,
    /// Parent chunk overlap for [`ChunkStrategy::ParentChild`].
    pub parent_overlap: usize,
    /// Child chunk size for [`ChunkStrategy::ParentChild`].
    pub child_size: usize,
    /// Child chunk overlap for [`ChunkStrategy::ParentChild`].
    pub child_overlap: usize,
    /// Explicit cosine-similarity break threshold `(0.0, 1.0]` for [`ChunkStrategy::Semantic`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similarity_threshold: Option<f64>,
    /// Optional percentile cutoff `(0.0, 100.0)` for [`ChunkStrategy::Semantic`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similarity_percentile: Option<f64>,
    /// Context window radius (units on each side) when embedding for [`ChunkStrategy::Semantic`].
    pub buffer_size: usize,
    /// Allow falling back to pure-Rust TF-IDF cosine embeddings when no external embedder succeeds/is configured.
    pub lexical_fallback: bool,
    /// OpenAI-compatible embeddings API base URL (e.g. `https://api.openai.com/v1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_base_url: Option<String>,
    /// API key for the OpenAI-compatible embeddings endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_api_key: Option<String>,
    /// Embedding model id (e.g. `text-embedding-3-small`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_model: Option<String>,
}

impl Default for ChunkConfig {
    fn default() -> Self {
        Self {
            strategy: ChunkStrategy::Structure,
            chunk_size: DEFAULT_MAX_CHUNK_TOKENS,
            size_unit: SizeUnit::Tokens,
            chunk_overlap: 0,
            min_chunk_size: 0,
            keep_tables_atomic: true,
            keep_figures_atomic: true,
            include_heading_path: true,
            prepend_heading_path: false,
            overlap_blocks: None,
            separators: default_separators(),
            pages_per_chunk: 1,
            page_overlap: 0,
            spatial_gap_pt: DEFAULT_SPATIAL_GAP_PT,
            column_jump_pt: DEFAULT_COLUMN_JUMP_PT,
            parent_size: DEFAULT_PARENT_SIZE,
            parent_overlap: DEFAULT_PARENT_OVERLAP,
            child_size: DEFAULT_CHILD_SIZE,
            child_overlap: DEFAULT_CHILD_OVERLAP,
            similarity_threshold: None,
            similarity_percentile: None,
            buffer_size: 1,
            lexical_fallback: false,
            embedding_base_url: None,
            embedding_api_key: None,
            embedding_model: None,
        }
    }
}

impl ChunkConfig {
    /// Validate configuration invariants before running the chunker.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidOption`] when any field is out of range or inconsistent.
    pub fn validate(&self) -> Result<(), Error> {
        if self.chunk_size == 0 {
            return Err(Error::InvalidOption(
                "chunk_size must be at least 1".to_string(),
            ));
        }
        if !matches!(
            self.strategy,
            ChunkStrategy::Page | ChunkStrategy::ParentChild
        ) && self.overlap_blocks.is_none()
            && self.chunk_overlap >= self.chunk_size
        {
            return Err(Error::InvalidOption(format!(
                "chunk_overlap ({}) must be strictly less than chunk_size ({})",
                self.chunk_overlap, self.chunk_size
            )));
        }
        if !self.spatial_gap_pt.is_finite() || self.spatial_gap_pt < 0.0 {
            return Err(Error::InvalidOption(format!(
                "spatial_gap_pt must be finite and >= 0.0, got {}",
                self.spatial_gap_pt
            )));
        }
        if !self.column_jump_pt.is_finite() || self.column_jump_pt < 0.0 {
            return Err(Error::InvalidOption(format!(
                "column_jump_pt must be finite and >= 0.0, got {}",
                self.column_jump_pt
            )));
        }
        if self.strategy == ChunkStrategy::Page {
            if self.pages_per_chunk == 0 {
                return Err(Error::InvalidOption(
                    "pages_per_chunk must be at least 1".to_string(),
                ));
            }
            if self.page_overlap >= self.pages_per_chunk {
                return Err(Error::InvalidOption(format!(
                    "page_overlap ({}) must be strictly less than pages_per_chunk ({})",
                    self.page_overlap, self.pages_per_chunk
                )));
            }
        }
        if self.strategy == ChunkStrategy::ParentChild {
            if self.child_size == 0 {
                return Err(Error::InvalidOption(
                    "child_size must be at least 1".to_string(),
                ));
            }
            if self.parent_size <= self.child_size {
                return Err(Error::InvalidOption(format!(
                    "parent_size ({}) must be greater than child_size ({})",
                    self.parent_size, self.child_size
                )));
            }
            if self.parent_overlap >= self.parent_size {
                return Err(Error::InvalidOption(format!(
                    "parent_overlap ({}) must be strictly less than parent_size ({})",
                    self.parent_overlap, self.parent_size
                )));
            }
            if self.child_overlap >= self.child_size {
                return Err(Error::InvalidOption(format!(
                    "child_overlap ({}) must be strictly less than child_size ({})",
                    self.child_overlap, self.child_size
                )));
            }
        }
        if self.strategy == ChunkStrategy::Semantic {
            if let Some(t) = self.similarity_threshold {
                if !t.is_finite() || t <= 0.0 || t > 1.0 {
                    return Err(Error::InvalidOption(format!(
                        "similarity_threshold must be in (0.0, 1.0], got {t}"
                    )));
                }
            }
            if let Some(p) = self.similarity_percentile {
                if !p.is_finite() || p <= 0.0 || p >= 100.0 {
                    return Err(Error::InvalidOption(format!(
                        "similarity_percentile must be in (0.0, 100.0), got {p}"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Embedding provider used by [`ChunkStrategy::Semantic`].
pub trait Embedder {
    /// Embed a batch of texts, returning one equal-length vector per input string.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Embedding`] on transport failure, API error, or malformed vectors.
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, Error>;
}

/// OpenAI-compatible `POST {base_url}/embeddings` client.
#[derive(Clone)]
pub struct OpenAiEmbedder {
    /// Base URL without trailing `/embeddings`, e.g. `https://api.openai.com/v1`.
    pub base_url: String,
    /// Bearer API key (redacted in `Debug` output).
    pub api_key: String,
    /// Embedding model identifier, e.g. `text-embedding-3-small`.
    pub model: String,
}

impl fmt::Debug for OpenAiEmbedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiEmbedder")
            .field("base_url", &self.base_url)
            .field("api_key", &"<redacted>")
            .field("model", &self.model)
            .finish()
    }
}

impl Embedder for OpenAiEmbedder {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, Error> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let client = crate::llm::client()
            .map_err(|e| Error::Embedding(format!("build HTTP client: {e}")))?;
        let url = format!("{}/embeddings", self.base_url.trim_end_matches('/'));
        let mut all_vectors: Vec<Vec<f32>> = Vec::with_capacity(texts.len());

        for batch in texts.chunks(64) {
            let body = json!({
                "model": self.model,
                "input": batch,
            });
            let mut attempt = 0u32;
            let text_body = loop {
                attempt += 1;
                let resp = match client
                    .post(&url)
                    .bearer_auth(&self.api_key)
                    .json(&body)
                    .send()
                {
                    Ok(r) => r,
                    Err(e) => {
                        if let Some(delay) = crate::llm::backoff_for(None, attempt, None) {
                            std::thread::sleep(delay + crate::llm::jitter());
                            continue;
                        }
                        return Err(Error::Embedding(format!(
                            "embeddings request failed: {}",
                            crate::llm::redact(&e.to_string())
                        )));
                    }
                };
                let status = resp.status();
                let retry_after = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<u64>().ok());
                let body_str = resp
                    .text()
                    .map_err(|e| Error::Embedding(format!("read embeddings response: {e}")))?;
                if status.is_success() {
                    break body_str;
                }
                if let Some(delay) =
                    crate::llm::backoff_for(Some(status.as_u16()), attempt, retry_after)
                {
                    std::thread::sleep(delay + crate::llm::jitter());
                    continue;
                }
                return Err(Error::Embedding(format!(
                    "embeddings endpoint returned HTTP {status}: {}",
                    crate::llm::redact(&body_str)
                )));
            };
            let parsed: Value = serde_json::from_str(&text_body)
                .map_err(|e| Error::Embedding(format!("parse embeddings JSON: {e}")))?;
            let data = parsed
                .get("data")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    Error::Embedding("embeddings response missing 'data' array".to_string())
                })?;
            let mut items: Vec<(usize, Vec<f32>)> = Vec::with_capacity(data.len());
            for (pos, item) in data.iter().enumerate() {
                let idx = item
                    .get("index")
                    .and_then(Value::as_u64)
                    .map_or(pos, |v| v as usize);
                let arr = item
                    .get("embedding")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        Error::Embedding("embedding entry missing 'embedding' array".to_string())
                    })?;
                let mut vec = Vec::with_capacity(arr.len());
                for v in arr {
                    let f = v.as_f64().ok_or_else(|| {
                        Error::Embedding("embedding vector contains non-numeric entry".to_string())
                    })?;
                    vec.push(f as f32);
                }
                items.push((idx, vec));
            }
            items.sort_by_key(|(idx, _)| *idx);
            let mut batch_vecs: Vec<Vec<f32>> = items.into_iter().map(|(_, v)| v).collect();
            validate_embeddings(&batch_vecs, batch.len())?;
            all_vectors.append(&mut batch_vecs);
        }

        validate_embeddings(&all_vectors, texts.len())?;
        Ok(all_vectors)
    }
}

/// Deterministic, offline pure-Rust TF-IDF cosine vectorizer used when no
/// external embedding provider is configured.
#[derive(Debug, Default, Clone, Copy)]
pub struct LexicalEmbedder;

impl Embedder for LexicalEmbedder {
    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, Error> {
        const STOPWORDS: &[&str] = &[
            "a", "an", "and", "are", "as", "at", "be", "but", "by", "for", "from", "had", "has",
            "have", "in", "into", "is", "it", "its", "of", "on", "or", "that", "the", "their",
            "there", "these", "this", "those", "to", "was", "were", "will", "with",
        ];
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let tokenize = |s: &str| -> Vec<String> {
            let mut out = Vec::new();
            let mut cur = String::new();
            let push_tok = |out: &mut Vec<String>, cur: &mut String| {
                if cur.chars().count() >= 2 && !STOPWORDS.contains(&cur.as_str()) {
                    out.push(std::mem::take(cur));
                } else {
                    cur.clear();
                }
            };
            for ch in s.chars() {
                if ch.is_alphanumeric() {
                    for lc in ch.to_lowercase() {
                        cur.push(lc);
                    }
                } else if !cur.is_empty() {
                    push_tok(&mut out, &mut cur);
                }
            }
            if !cur.is_empty() {
                push_tok(&mut out, &mut cur);
            }
            out
        };

        let docs: Vec<Vec<String>> = texts.iter().map(|t| tokenize(t)).collect();
        let mut vocab: HashMap<String, usize> = HashMap::new();
        let mut df: Vec<usize> = Vec::new();
        for doc in &docs {
            let mut seen = HashSet::new();
            for tok in doc {
                let id = *vocab.entry(tok.clone()).or_insert_with(|| {
                    df.push(0);
                    df.len() - 1
                });
                if seen.insert(id) {
                    df[id] += 1;
                }
            }
        }
        let dim = df.len().max(1);
        let n_docs = docs.len() as f32;
        let idf: Vec<f32> = df
            .iter()
            .map(|&count| ((n_docs + 1.0) / (count as f32 + 1.0)).ln() + 1.0)
            .collect();

        let mut out = Vec::with_capacity(docs.len());
        for doc in &docs {
            let mut vec = vec![0.0f32; dim];
            if !doc.is_empty() {
                for tok in doc {
                    if let Some(&id) = vocab.get(tok) {
                        vec[id] += 1.0;
                    }
                }
                let mut norm_sq = 0.0f32;
                for (i, v) in vec.iter_mut().enumerate() {
                    if *v > 0.0 {
                        if let Some(&idf_w) = idf.get(i) {
                            // Sublinear TF weighting keeps long docs sharp against topic shifts.
                            *v = (1.0 + v.ln()) * idf_w;
                        }
                        norm_sq += *v * *v;
                    }
                }
                if norm_sq > 0.0 {
                    let inv_norm = 1.0 / norm_sq.sqrt();
                    for v in &mut vec {
                        *v *= inv_norm;
                    }
                }
            }
            out.push(vec);
        }
        Ok(out)
    }
}

/// Validate embedding batch count and uniform non-zero dimension.
pub fn validate_embeddings(vectors: &[Vec<f32>], expected: usize) -> Result<(), Error> {
    if vectors.len() != expected {
        return Err(Error::Embedding(format!(
            "expected {expected} embedding vector(s), got {}",
            vectors.len()
        )));
    }
    if expected == 0 {
        return Ok(());
    }
    let dim = vectors[0].len();
    if dim == 0 {
        return Err(Error::Embedding(
            "embedding vectors must have non-zero dimension".to_string(),
        ));
    }
    for (idx, v) in vectors.iter().enumerate() {
        if v.len() != dim {
            return Err(Error::Embedding(format!(
                "embedding vector {idx} has dimension {}, expected {dim}",
                v.len()
            )));
        }
    }
    Ok(())
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f64 {
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = x as f64;
        let yf = y as f64;
        dot += xf * yf;
        na += xf * xf;
        nb += yf * yf;
    }
    let denom = na.sqrt() * nb.sqrt();
    if denom <= 0.0 {
        0.0
    } else {
        (dot / denom).clamp(-1.0, 1.0)
    }
}

/// Internal anchored slice referencing a character range inside `blocks[block_index].text`.
#[derive(Debug, Clone)]
struct BlockSlice {
    block_index: usize,
    char_start: usize,
    char_end: usize,
    text: String,
    markdown: String,
    atomic: bool,
}

impl BlockSlice {
    fn from_full_block(idx: usize, b: &DocumentBlock, cfg: &ChunkConfig) -> Self {
        let char_end = b.text.chars().count();
        let atomic = is_atomic_block(b, cfg);
        Self {
            block_index: idx,
            char_start: 0,
            char_end,
            text: b.text.clone(),
            markdown: b.markdown.clone(),
            atomic,
        }
    }

    fn sub(idx: usize, b: &DocumentBlock, start: usize, end: usize) -> Option<Self> {
        let total = b.text.chars().count();
        let s = start.min(total);
        let e = end.min(total);
        if e <= s {
            return None;
        }
        let raw = slice_chars(&b.text, s, e);
        let trimmed_lead = raw.chars().take_while(|c| c.is_whitespace()).count();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let adj_start = s + trimmed_lead;
        let adj_end = adj_start + trimmed.chars().count();
        Some(Self {
            block_index: idx,
            char_start: adj_start,
            char_end: adj_end,
            text: trimmed.to_string(),
            markdown: trimmed.to_string(),
            atomic: false,
        })
    }

    fn size(&self, unit: SizeUnit) -> usize {
        let basis = if !self.markdown.is_empty() {
            self.markdown.as_str()
        } else {
            self.text.as_str()
        };
        measure_size(basis, unit)
    }
}

fn is_atomic_block(b: &DocumentBlock, cfg: &ChunkConfig) -> bool {
    (b.kind == "table" && cfg.keep_tables_atomic) || (b.kind == "figure" && cfg.keep_figures_atomic)
}

fn slice_chars(s: &str, start: usize, end: usize) -> String {
    s.chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect()
}

/// Measure text size in the requested [`SizeUnit`].
pub fn measure_size(text: &str, unit: SizeUnit) -> usize {
    match unit {
        SizeUnit::Tokens => text.chars().count().div_ceil(4),
        SizeUnit::Chars => text.chars().count(),
        SizeUnit::Words => text.split_whitespace().count(),
        SizeUnit::Sentences => split_sentences_ranges(text).len(),
        SizeUnit::Pages => 1,
    }
}

/// Precompute the active heading path for every block in reading order.
fn compute_heading_paths(blocks: &[DocumentBlock]) -> Vec<Vec<String>> {
    let mut stack: Vec<(usize, String)> = Vec::new();
    let mut out = Vec::with_capacity(blocks.len());
    for b in blocks {
        if b.kind == "heading" {
            let lvl = b.level.unwrap_or(1);
            while stack.last().is_some_and(|(l, _)| *l >= lvl) {
                stack.pop();
            }
            stack.push((lvl, b.text.clone()));
        }
        out.push(stack.iter().map(|(_, t)| t.clone()).collect());
    }
    out
}

/// Map anchored [`BlockSlice`]s back to line-accurate [`HighlightSpan`]s.
fn resolve_highlights(
    slices: &[BlockSlice],
    blocks: &[DocumentBlock],
    page_sizes: &[(f64, f64)],
) -> Vec<HighlightSpan> {
    let mut out: Vec<HighlightSpan> = Vec::new();
    let push_unique = |out: &mut Vec<HighlightSpan>, span: HighlightSpan| {
        if let Some(last) = out.last() {
            if last.page == span.page
                && last.block_index == span.block_index
                && last.bbox == span.bbox
            {
                return;
            }
        }
        out.push(span);
    };

    for slice in slices {
        let Some(blk) = blocks.get(slice.block_index) else {
            continue;
        };
        let (pw, ph) = if blk.page > 0 {
            page_sizes.get(blk.page - 1).copied().unwrap_or((0.0, 0.0))
        } else {
            (0.0, 0.0)
        };
        if blk.lines.is_empty() {
            let bbox = if blk.bbox == [0.0; 4] && pw > 0.0 && ph > 0.0 {
                [0.0, 0.0, pw, ph]
            } else {
                blk.bbox
            };
            push_unique(
                &mut out,
                HighlightSpan {
                    page: blk.page,
                    bbox,
                    bbox_norm: normalize_bbox(bbox, pw, ph),
                    block_index: slice.block_index,
                    kind: blk.kind.clone(),
                },
            );
            continue;
        }
        let mut matched = false;
        for ls in &blk.lines {
            if ls.char_end > slice.char_start && ls.char_start < slice.char_end {
                matched = true;
                push_unique(
                    &mut out,
                    HighlightSpan {
                        page: blk.page,
                        bbox: ls.bbox,
                        bbox_norm: normalize_bbox(ls.bbox, pw, ph),
                        block_index: slice.block_index,
                        kind: blk.kind.clone(),
                    },
                );
            }
        }
        if !matched {
            push_unique(
                &mut out,
                HighlightSpan {
                    page: blk.page,
                    bbox: blk.bbox,
                    bbox_norm: normalize_bbox(blk.bbox, pw, ph),
                    block_index: slice.block_index,
                    kind: blk.kind.clone(),
                },
            );
        }
    }
    out
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal chunk builder passing explicit metadata fields"
)]
fn build_chunk(
    index: usize,
    id: String,
    strategy: ChunkStrategy,
    slices: &[BlockSlice],
    blocks: &[DocumentBlock],
    page_sizes: &[(f64, f64)],
    heading_paths: &[Vec<String>],
    cfg: &ChunkConfig,
    role: Option<String>,
    parent_id: Option<String>,
) -> Option<DocumentChunk> {
    if slices.is_empty() {
        return None;
    }
    let mut seen_blocks = HashSet::new();
    let mut chunk_blocks = Vec::new();
    let mut min_page = usize::MAX;
    let mut max_page = 0usize;
    let mut md_parts = Vec::new();
    let mut txt_parts = Vec::new();

    for s in slices {
        if let Some(blk) = blocks.get(s.block_index) {
            min_page = min_page.min(blk.page);
            max_page = max_page.max(blk.page);
            if seen_blocks.insert(s.block_index) {
                chunk_blocks.push(blk.clone());
            }
        }
        if !s.markdown.is_empty() {
            md_parts.push(s.markdown.as_str());
        }
        if !s.text.is_empty() {
            txt_parts.push(s.text.as_str());
        }
    }
    if min_page == usize::MAX {
        min_page = 1;
        max_page = 1;
    }
    let heading_path = if cfg.include_heading_path {
        slices
            .first()
            .and_then(|s| heading_paths.get(s.block_index))
            .cloned()
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut markdown = md_parts.join("\n\n");
    let mut text = txt_parts.join("\n\n");
    if cfg.prepend_heading_path && !heading_path.is_empty() {
        let prefix = heading_path.join(" > ");
        markdown = if markdown.is_empty() {
            prefix.clone()
        } else {
            format!("{prefix}\n\n{markdown}")
        };
        text = if text.is_empty() {
            prefix
        } else {
            format!("{prefix}\n\n{text}")
        };
    }
    let approx_tokens = markdown.chars().count().div_ceil(4);
    let highlights = resolve_highlights(slices, blocks, page_sizes);

    Some(DocumentChunk {
        index,
        id,
        strategy: strategy.as_str().to_string(),
        role,
        parent_id,
        child_ids: Vec::new(),
        pages: (min_page, max_page),
        heading_path,
        text,
        markdown,
        approx_tokens,
        blocks: chunk_blocks,
        highlights,
    })
}

/// Deterministic rule-based sentence splitter returning `(char_start, char_end)`
/// offsets into `text` (Unicode scalar counts).
pub fn split_sentences_ranges(text: &str) -> Vec<(usize, usize)> {
    const ABBREVS: &[&str] = &[
        "dr.", "mr.", "mrs.", "ms.", "prof.", "fig.", "eq.", "no.", "vs.", "e.g.", "i.e.", "al.",
        "st.", "inc.", "ltd.", "sr.", "jr.", "etc.", "cf.", "pp.", "vol.", "sec.", "ref.",
        "approx.", "dept.", "univ.",
    ];
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        let is_term = ch == '.' || ch == '!' || ch == '?';
        if is_term {
            // Skip decimals like `3.14` and ellipses.
            let prev_digit = i > 0 && chars[i - 1].is_ascii_digit();
            let next_digit = i + 1 < chars.len() && chars[i + 1].is_ascii_digit();
            if ch == '.' && prev_digit && next_digit {
                i += 1;
                continue;
            }
            let mut end = i + 1;
            while end < chars.len() && matches!(chars[end], '.' | '!' | '?' | '"' | '\'' | ')') {
                end += 1;
            }
            let at_end = end >= chars.len();
            let next_ws = end < chars.len() && chars[end].is_whitespace();
            if at_end || next_ws {
                // Check abbreviation immediately before the terminator.
                let mut is_abbrev = false;
                if ch == '.' {
                    let mut wstart = i;
                    while wstart > start && !chars[wstart - 1].is_whitespace() {
                        wstart -= 1;
                    }
                    let word: String = chars[wstart..=i].iter().collect();
                    let trimmed = word.trim_start_matches(['(', '[', '"', '\'']);
                    let lower = trimmed.to_ascii_lowercase();
                    let is_single_initial = trimmed.len() == 2
                        && trimmed.as_bytes()[0].is_ascii_uppercase()
                        && trimmed.as_bytes()[1] == b'.';
                    let is_dotted_acronym =
                        trimmed.matches('.').count() >= 2 && !trimmed.ends_with("..");
                    if ABBREVS.contains(&lower.as_str()) || is_single_initial || is_dotted_acronym {
                        is_abbrev = true;
                    }
                }
                if !is_abbrev {
                    // Trim leading/trailing whitespace within [start..end].
                    let mut s = start;
                    while s < end && chars[s].is_whitespace() {
                        s += 1;
                    }
                    let mut e = end;
                    while e > s && chars[e - 1].is_whitespace() {
                        e -= 1;
                    }
                    if e > s {
                        out.push((s, e));
                    }
                    start = end;
                    while start < chars.len() && chars[start].is_whitespace() {
                        start += 1;
                    }
                    i = start;
                    continue;
                }
            }
        }
        i += 1;
    }
    if start < chars.len() {
        let mut s = start;
        while s < chars.len() && chars[s].is_whitespace() {
            s += 1;
        }
        let mut e = chars.len();
        while e > s && chars[e - 1].is_whitespace() {
            e -= 1;
        }
        if e > s {
            out.push((s, e));
        }
    }
    out
}

/// Recursively split `text` (spanning `base_offset..` inside block `block_idx`)
/// using `separators`, returning anchored [`BlockSlice`]s.
fn recursive_split_text(
    block_idx: usize,
    b: &DocumentBlock,
    text: &str,
    base_offset: usize,
    separators: &[String],
    max_size: usize,
    unit: SizeUnit,
) -> Vec<BlockSlice> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if measure_size(trimmed, unit) <= max_size {
        let len = text.chars().count();
        return BlockSlice::sub(block_idx, b, base_offset, base_offset + len)
            .into_iter()
            .collect();
    }

    let chars: Vec<char> = text.chars().collect();
    for (sep_idx, sep) in separators.iter().enumerate() {
        if sep.is_empty() {
            continue;
        }
        let sep_chars: Vec<char> = sep.chars().collect();
        let mut parts: Vec<(usize, usize)> = Vec::new();
        let mut start = 0usize;
        let mut i = 0usize;
        while i + sep_chars.len() <= chars.len() {
            if chars[i..i + sep_chars.len()] == sep_chars[..] {
                let end = i + sep_chars.len();
                if end > start {
                    parts.push((start, end));
                }
                start = end;
                i = end;
            } else {
                i += 1;
            }
        }
        if parts.is_empty() {
            continue;
        }
        if start < chars.len() {
            parts.push((start, chars.len()));
        }
        let mut out = Vec::new();
        let rest_seps = &separators[sep_idx + 1..];
        for (ps, pe) in parts {
            let piece: String = chars[ps..pe].iter().collect();
            out.extend(recursive_split_text(
                block_idx,
                b,
                &piece,
                base_offset + ps,
                rest_seps,
                max_size,
                unit,
            ));
        }
        return out;
    }

    // Hard character fallback when no separator splits further.
    let step_chars = match unit {
        SizeUnit::Tokens => max_size.max(1).saturating_mul(4),
        SizeUnit::Chars => max_size.max(1),
        _ => (max_size.max(1)).saturating_mul(4),
    };
    let mut out = Vec::new();
    let total = chars.len();
    let mut start = 0usize;
    while start < total {
        let end = (start + step_chars).min(total);
        if let Some(s) = BlockSlice::sub(block_idx, b, base_offset + start, base_offset + end) {
            out.push(s);
        }
        start = end;
    }
    out
}

/// Split an oversized table markdown block into row-preserving slices.
fn split_table_block(
    block_idx: usize,
    b: &DocumentBlock,
    max_size: usize,
    unit: SizeUnit,
) -> Vec<BlockSlice> {
    let lines: Vec<&str> = b.markdown.lines().collect();
    if lines.len() <= 2 {
        return vec![BlockSlice {
            block_index: block_idx,
            char_start: 0,
            char_end: b.text.chars().count(),
            text: b.text.clone(),
            markdown: b.markdown.clone(),
            atomic: false,
        }];
    }
    let header_len =
        if lines.len() >= 2 && lines[1].trim_start().starts_with('|') && lines[1].contains('-') {
            2
        } else {
            1
        };
    let header = lines[..header_len].join("\n");
    let mut out = Vec::new();
    let mut cur_rows: Vec<&str> = Vec::new();
    for row in &lines[header_len..] {
        let candidate = if cur_rows.is_empty() {
            format!("{header}\n{row}")
        } else {
            format!("{header}\n{}\n{row}", cur_rows.join("\n"))
        };
        if !cur_rows.is_empty() && measure_size(&candidate, unit) > max_size {
            let md = format!("{header}\n{}", cur_rows.join("\n"));
            out.push(BlockSlice {
                block_index: block_idx,
                char_start: 0,
                char_end: b.text.chars().count(),
                text: md.clone(),
                markdown: md,
                atomic: false,
            });
            cur_rows.clear();
        }
        cur_rows.push(row);
    }
    if !cur_rows.is_empty() {
        let md = format!("{header}\n{}", cur_rows.join("\n"));
        out.push(BlockSlice {
            block_index: block_idx,
            char_start: 0,
            char_end: b.text.chars().count(),
            text: md.clone(),
            markdown: md,
            atomic: false,
        });
    }
    out
}

/// Convert a block into one or more prose/table/figure slices respecting size limits.
fn block_to_slices(
    block_idx: usize,
    b: &DocumentBlock,
    cfg: &ChunkConfig,
    max_size: usize,
    prefer_sentences: bool,
) -> Vec<BlockSlice> {
    if is_atomic_block(b, cfg) {
        return vec![BlockSlice::from_full_block(block_idx, b, cfg)];
    }
    if b.kind == "table"
        && !cfg.keep_tables_atomic
        && measure_size(&b.markdown, cfg.size_unit) > max_size
    {
        return split_table_block(block_idx, b, max_size, cfg.size_unit);
    }
    if b.kind == "heading" || b.kind == "figure" {
        return vec![BlockSlice::from_full_block(block_idx, b, cfg)];
    }
    let full = BlockSlice::from_full_block(block_idx, b, cfg);
    if full.size(cfg.size_unit) <= max_size {
        return vec![full];
    }
    if prefer_sentences {
        let ranges = split_sentences_ranges(&b.text);
        if ranges.len() > 1 {
            let mut out = Vec::new();
            for (s, e) in ranges {
                let piece = slice_chars(&b.text, s, e);
                if measure_size(&piece, cfg.size_unit) > max_size {
                    out.extend(recursive_split_text(
                        block_idx,
                        b,
                        &piece,
                        s,
                        &cfg.separators,
                        max_size,
                        cfg.size_unit,
                    ));
                } else if let Some(sl) = BlockSlice::sub(block_idx, b, s, e) {
                    out.push(sl);
                }
            }
            if !out.is_empty() {
                return out;
            }
        }
    }
    recursive_split_text(
        block_idx,
        b,
        &b.text,
        0,
        &cfg.separators,
        max_size,
        cfg.size_unit,
    )
}

/// Pack anchored slices greedily up to `max_size` with `overlap` carry-over.
fn pack_slices(
    slices: Vec<BlockSlice>,
    max_size: usize,
    overlap: usize,
    unit: SizeUnit,
) -> Vec<Vec<BlockSlice>> {
    if slices.is_empty() {
        return Vec::new();
    }
    let mut groups: Vec<Vec<BlockSlice>> = Vec::new();
    let mut cur: Vec<BlockSlice> = Vec::new();
    let mut cur_size = 0usize;

    for s in slices {
        let s_size = s.size(unit).max(1);
        if !cur.is_empty() && cur_size + s_size > max_size {
            let mut carry: Vec<BlockSlice> = Vec::new();
            if overlap > 0 {
                let mut ov = 0usize;
                for prev in cur.iter().rev() {
                    if prev.atomic {
                        break;
                    }
                    let ps = prev.size(unit).max(1);
                    if !carry.is_empty() && ov + ps > overlap {
                        break;
                    }
                    if ov + ps > overlap && !carry.is_empty() {
                        break;
                    }
                    ov += ps;
                    carry.push(prev.clone());
                    if ov >= overlap {
                        break;
                    }
                }
                carry.reverse();
            }
            groups.push(std::mem::take(&mut cur));
            cur_size = carry.iter().map(|x| x.size(unit).max(1)).sum();
            cur = carry;
        }
        cur_size += s_size;
        cur.push(s);
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    groups
}

/// Strategy 1: Structure-aware chunking (heading boundaries + atomic tables/figures).
fn chunk_structure_groups(
    blocks: &[DocumentBlock],
    cfg: &ChunkConfig,
    max_size: usize,
    overlap: usize,
) -> Vec<Vec<BlockSlice>> {
    if blocks.is_empty() {
        return Vec::new();
    }
    // Preserve exact legacy block-overlap semantics when `overlap_blocks` is supplied.
    if let Some(overlap_blocks) = cfg.overlap_blocks {
        let max_chars = max_size.max(16).saturating_mul(4);
        let mut groups: Vec<Vec<BlockSlice>> = Vec::new();
        let mut cur: Vec<BlockSlice> = Vec::new();
        let mut cur_chars = 0usize;

        for (idx, b) in blocks.iter().enumerate() {
            let b_chars = b.markdown.chars().count().max(b.text.chars().count());
            let slice = BlockSlice::from_full_block(idx, b, cfg);
            if b.kind == "heading" {
                if cur.iter().any(|x| blocks[x.block_index].kind != "heading") {
                    groups.push(std::mem::take(&mut cur));
                    cur_chars = 0;
                }
                cur_chars += b_chars + 2;
                cur.push(slice);
                continue;
            }
            let has_body = cur.iter().any(|x| blocks[x.block_index].kind != "heading");
            if !cur.is_empty() && has_body && cur_chars + b_chars > max_chars {
                let mut ov: Vec<BlockSlice> = Vec::new();
                if overlap_blocks > 0 {
                    let mut ov_chars = 0usize;
                    for prev in cur.iter().rev() {
                        if ov.len() >= overlap_blocks {
                            break;
                        }
                        let pk = blocks[prev.block_index].kind.as_str();
                        if pk == "table" || pk == "heading" {
                            break;
                        }
                        let pc = prev.markdown.chars().count().max(prev.text.chars().count());
                        if ov_chars + pc > max_chars / 2 {
                            break;
                        }
                        ov_chars += pc + 2;
                        ov.push(prev.clone());
                    }
                    ov.reverse();
                }
                groups.push(std::mem::take(&mut cur));
                cur_chars = ov
                    .iter()
                    .map(|x| x.markdown.chars().count().max(x.text.chars().count()) + 2)
                    .sum();
                cur = ov;
            }
            cur_chars += b_chars + 2;
            cur.push(slice);
        }
        if !cur.is_empty() {
            groups.push(cur);
        }
        return groups;
    }

    let mut groups: Vec<Vec<BlockSlice>> = Vec::new();
    let mut cur: Vec<BlockSlice> = Vec::new();
    let mut cur_size = 0usize;

    for (idx, b) in blocks.iter().enumerate() {
        if b.kind == "heading" {
            if cur.iter().any(|x| blocks[x.block_index].kind != "heading") {
                groups.push(std::mem::take(&mut cur));
                cur_size = 0;
            }
            let sl = BlockSlice::from_full_block(idx, b, cfg);
            cur_size += sl.size(cfg.size_unit);
            cur.push(sl);
            continue;
        }
        let slices = block_to_slices(idx, b, cfg, max_size, true);
        for s in slices {
            let s_size = s.size(cfg.size_unit).max(1);
            let has_body = cur.iter().any(|x| blocks[x.block_index].kind != "heading");
            if !cur.is_empty() && has_body && cur_size + s_size > max_size {
                let mut carry: Vec<BlockSlice> = Vec::new();
                if overlap > 0 {
                    let mut ov = 0usize;
                    for prev in cur.iter().rev() {
                        let pk = blocks[prev.block_index].kind.as_str();
                        if prev.atomic || pk == "heading" {
                            break;
                        }
                        let ps = prev.size(cfg.size_unit).max(1);
                        if !carry.is_empty() && ov + ps > overlap {
                            break;
                        }
                        ov += ps;
                        carry.push(prev.clone());
                        if ov >= overlap {
                            break;
                        }
                    }
                    carry.reverse();
                }
                groups.push(std::mem::take(&mut cur));
                cur_size = carry.iter().map(|x| x.size(cfg.size_unit).max(1)).sum();
                cur = carry;
            }
            cur_size += s_size;
            cur.push(s);
        }
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    groups
}

/// Strategy 2: Fixed-size sliding window over a linear block-anchored text stream.
fn chunk_fixed_groups(blocks: &[DocumentBlock], cfg: &ChunkConfig) -> Vec<Vec<BlockSlice>> {
    if blocks.is_empty() {
        return Vec::new();
    }
    let unit = cfg.size_unit;
    let size = cfg.chunk_size.max(1);
    let step = size.saturating_sub(cfg.chunk_overlap).max(1);

    // For page unit, reuse page grouping.
    if unit == SizeUnit::Pages {
        return chunk_page_groups(blocks, size, cfg.chunk_overlap);
    }

    let mut groups: Vec<Vec<BlockSlice>> = Vec::new();
    // Flush buffer of non-atomic text segments between atomic blocks.
    let mut prose_run: Vec<(usize, &DocumentBlock)> = Vec::new();

    let flush_prose = |run: &mut Vec<(usize, &DocumentBlock)>, out: &mut Vec<Vec<BlockSlice>>| {
        if run.is_empty() {
            return;
        }
        if unit == SizeUnit::Sentences {
            let mut sents = Vec::new();
            for (idx, blk) in run.drain(..) {
                let ranges = split_sentences_ranges(&blk.text);
                if ranges.is_empty() {
                    if let Some(sl) = BlockSlice::sub(idx, blk, 0, blk.text.chars().count()) {
                        sents.push(sl);
                    }
                } else {
                    for (s, e) in ranges {
                        if let Some(sl) = BlockSlice::sub(idx, blk, s, e) {
                            sents.push(sl);
                        }
                    }
                }
            }
            let mut pos = 0usize;
            while pos < sents.len() {
                let end = (pos + size).min(sents.len());
                out.push(sents[pos..end].to_vec());
                if end == sents.len() {
                    break;
                }
                pos += step;
            }
            return;
        }

        if unit == SizeUnit::Words {
            // Collect (block_index, word_char_start, word_char_end)
            let mut words: Vec<(usize, usize, usize)> = Vec::new();
            for &(idx, blk) in run.iter() {
                let chars: Vec<char> = blk.text.chars().collect();
                let mut i = 0usize;
                while i < chars.len() {
                    while i < chars.len() && chars[i].is_whitespace() {
                        i += 1;
                    }
                    let ws = i;
                    while i < chars.len() && !chars[i].is_whitespace() {
                        i += 1;
                    }
                    if i > ws {
                        words.push((idx, ws, i));
                    }
                }
            }
            let mut pos = 0usize;
            while pos < words.len() {
                let end = (pos + size).min(words.len());
                let mut by_block: Vec<(usize, usize, usize)> = Vec::new();
                for &(bi, ws, we) in &words[pos..end] {
                    if let Some(last) = by_block.last_mut() {
                        if last.0 == bi {
                            last.2 = we;
                            continue;
                        }
                    }
                    by_block.push((bi, ws, we));
                }
                let mut group = Vec::new();
                for (bi, s, e) in by_block {
                    if let Some(sl) = BlockSlice::sub(bi, &blocks[bi], s, e) {
                        group.push(sl);
                    }
                }
                if !group.is_empty() {
                    out.push(group);
                }
                if end == words.len() {
                    break;
                }
                pos += step;
            }
            run.clear();
            return;
        }

        // Tokens (~4 chars/token) or Chars: exact character-offset sliding window.
        let win_chars = if unit == SizeUnit::Tokens {
            size.saturating_mul(4)
        } else {
            size
        };
        let step_chars = if unit == SizeUnit::Tokens {
            step.saturating_mul(4).max(1)
        } else {
            step
        };
        // Linear map: (stream_start, stream_end, block_idx)
        let mut segments: Vec<(usize, usize, usize)> = Vec::new();
        let mut cursor = 0usize;
        for &(idx, blk) in run.iter() {
            let len = blk.text.chars().count();
            if len == 0 {
                continue;
            }
            if !segments.is_empty() {
                cursor += 2; // virtual "\n\n" separator between blocks
            }
            segments.push((cursor, cursor + len, idx));
            cursor += len;
        }
        let total = cursor;
        let mut pos = 0usize;
        while pos < total {
            let end = (pos + win_chars).min(total);
            let mut group = Vec::new();
            for &(ss, se, bi) in &segments {
                if se <= pos || ss >= end {
                    continue;
                }
                let local_s = pos.saturating_sub(ss);
                let local_e = (end - ss).min(se - ss);
                if let Some(sl) = BlockSlice::sub(bi, &blocks[bi], local_s, local_e) {
                    group.push(sl);
                }
            }
            if !group.is_empty() {
                out.push(group);
            }
            if end == total {
                break;
            }
            pos += step_chars;
        }
        run.clear();
    };

    for (idx, b) in blocks.iter().enumerate() {
        if is_atomic_block(b, cfg) {
            flush_prose(&mut prose_run, &mut groups);
            groups.push(vec![BlockSlice::from_full_block(idx, b, cfg)]);
        } else {
            prose_run.push((idx, b));
        }
    }
    flush_prose(&mut prose_run, &mut groups);
    groups
}

/// Strategy 3: Recursive separator-based splitting with anchored provenance.
fn chunk_recursive_groups(blocks: &[DocumentBlock], cfg: &ChunkConfig) -> Vec<Vec<BlockSlice>> {
    let mut leaves: Vec<BlockSlice> = Vec::new();
    for (idx, b) in blocks.iter().enumerate() {
        if is_atomic_block(b, cfg) {
            leaves.push(BlockSlice::from_full_block(idx, b, cfg));
        } else {
            leaves.extend(recursive_split_text(
                idx,
                b,
                &b.text,
                0,
                &cfg.separators,
                cfg.chunk_size,
                cfg.size_unit,
            ));
        }
    }
    pack_slices(leaves, cfg.chunk_size, cfg.chunk_overlap, cfg.size_unit)
}

/// Strategy 4: Deterministic sentence-based chunking.
fn chunk_sentence_groups(
    blocks: &[DocumentBlock],
    cfg: &ChunkConfig,
    max_size: usize,
    overlap: usize,
) -> Vec<Vec<BlockSlice>> {
    let mut leaves: Vec<BlockSlice> = Vec::new();
    for (idx, b) in blocks.iter().enumerate() {
        leaves.extend(block_to_slices(idx, b, cfg, max_size, true));
    }
    pack_slices(leaves, max_size, overlap, cfg.size_unit)
}

/// Strategy 5: Page-window chunking.
fn chunk_page_groups(
    blocks: &[DocumentBlock],
    pages_per_chunk: usize,
    page_overlap: usize,
) -> Vec<Vec<BlockSlice>> {
    if blocks.is_empty() {
        return Vec::new();
    }
    let mut ordered_pages: Vec<usize> = blocks.iter().map(|b| b.page).collect();
    ordered_pages.sort_unstable();
    ordered_pages.dedup();
    let step = pages_per_chunk.saturating_sub(page_overlap).max(1);
    let mut groups = Vec::new();
    let mut pos = 0usize;
    while pos < ordered_pages.len() {
        let end = (pos + pages_per_chunk).min(ordered_pages.len());
        let page_set: HashSet<usize> = ordered_pages[pos..end].iter().copied().collect();
        let group: Vec<BlockSlice> = blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| page_set.contains(&b.page))
            .map(|(idx, b)| BlockSlice {
                block_index: idx,
                char_start: 0,
                char_end: b.text.chars().count(),
                text: b.text.clone(),
                markdown: b.markdown.clone(),
                atomic: false,
            })
            .collect();
        if !group.is_empty() {
            groups.push(group);
        }
        if end == ordered_pages.len() {
            break;
        }
        pos += step;
    }
    groups
}

/// Strategy 6: PDF geometry/layout-aware chunking (columns, vertical gaps, captions).
fn chunk_layout_groups(blocks: &[DocumentBlock], cfg: &ChunkConfig) -> Vec<Vec<BlockSlice>> {
    if blocks.is_empty() {
        return Vec::new();
    }
    let mut groups: Vec<Vec<BlockSlice>> = Vec::new();
    let mut cur: Vec<BlockSlice> = Vec::new();
    let mut cur_size = 0usize;
    let mut prev_blk: Option<&DocumentBlock> = None;

    for (idx, b) in blocks.iter().enumerate() {
        let is_caption_below = prev_blk.is_some_and(|p| {
            (p.kind == "figure" || p.kind == "table")
                && p.page == b.page
                && b.kind == "paragraph"
                && (b.bbox[1] - p.bbox[3]).abs() <= 40.0
                && b.text.chars().count() <= 300
        });
        let is_caption_above_table = prev_blk.is_some_and(|p| {
            p.kind == "paragraph"
                && b.kind == "table"
                && p.page == b.page
                && b.bbox[1] - p.bbox[3] >= -4.0
                && b.bbox[1] - p.bbox[3] <= 24.0
                && p.text.chars().count() <= 240
        });
        let force_break = if let Some(p) = prev_blk {
            if is_caption_below || is_caption_above_table {
                false
            } else if b.page != p.page {
                cur_size >= cfg.min_chunk_size || b.kind == "heading"
            } else if b.kind == "heading"
                && cur.iter().any(|x| blocks[x.block_index].kind != "heading")
            {
                true
            } else {
                // True horizontal gutter separation (non-overlapping x-ranges) plus vertical rollback.
                let x_disjoint = b.bbox[0] >= p.bbox[2] - 4.0 || p.bbox[0] >= b.bbox[2] - 4.0;
                let col_jump = (x_disjoint || (b.bbox[0] - p.bbox[0]).abs() >= cfg.column_jump_pt)
                    && b.bbox[1] < p.bbox[3] - 10.0;
                let v_gap = b.bbox[1] - p.bbox[3] >= cfg.spatial_gap_pt;
                col_jump || v_gap
            }
        } else {
            false
        };

        if force_break && !cur.is_empty() {
            groups.push(std::mem::take(&mut cur));
            cur_size = 0;
        }
        for s in block_to_slices(idx, b, cfg, cfg.chunk_size, true) {
            let s_size = s.size(cfg.size_unit).max(1);
            if !cur.is_empty() && cur_size + s_size > cfg.chunk_size {
                groups.push(std::mem::take(&mut cur));
                cur_size = 0;
            }
            cur_size += s_size;
            cur.push(s);
        }
        prev_blk = Some(b);
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    groups
}

/// Strategy 7: Two-pass hierarchical parent-child chunking.
fn chunk_parent_child(
    blocks: &[DocumentBlock],
    page_sizes: &[(f64, f64)],
    heading_paths: &[Vec<String>],
    cfg: &ChunkConfig,
) -> Vec<DocumentChunk> {
    let parent_groups = chunk_structure_groups(blocks, cfg, cfg.parent_size, cfg.parent_overlap);
    let mut out = Vec::new();

    for (p_idx, p_slices) in parent_groups.into_iter().enumerate() {
        let parent_id = format!("parent_{p_idx}");
        // Build child slices strictly inside this parent's slices.
        let mut child_leaves: Vec<BlockSlice> = Vec::new();
        for ps in &p_slices {
            let Some(blk) = blocks.get(ps.block_index) else {
                continue;
            };
            if ps.atomic || blk.kind == "table" || blk.kind == "figure" || blk.kind == "heading" {
                child_leaves.push(ps.clone());
                continue;
            }
            let ranges = split_sentences_ranges(&ps.text);
            if ranges.len() > 1 {
                for (s, e) in ranges {
                    let piece = slice_chars(&ps.text, s, e);
                    if measure_size(&piece, cfg.size_unit) > cfg.child_size {
                        child_leaves.extend(recursive_split_text(
                            ps.block_index,
                            blk,
                            &piece,
                            ps.char_start + s,
                            &cfg.separators,
                            cfg.child_size,
                            cfg.size_unit,
                        ));
                    } else if let Some(sub) =
                        BlockSlice::sub(ps.block_index, blk, ps.char_start + s, ps.char_start + e)
                    {
                        child_leaves.push(sub);
                    }
                }
            } else {
                child_leaves.extend(recursive_split_text(
                    ps.block_index,
                    blk,
                    &ps.text,
                    ps.char_start,
                    &cfg.separators,
                    cfg.child_size,
                    cfg.size_unit,
                ));
            }
        }
        let child_groups = pack_slices(
            child_leaves,
            cfg.child_size,
            cfg.child_overlap,
            cfg.size_unit,
        );
        let mut child_ids = Vec::with_capacity(child_groups.len());
        let mut children = Vec::with_capacity(child_groups.len());
        for (c_idx, c_slices) in child_groups.into_iter().enumerate() {
            let cid = format!("child_{p_idx}_{c_idx}");
            if let Some(child) = build_chunk(
                0,
                cid.clone(),
                ChunkStrategy::ParentChild,
                &c_slices,
                blocks,
                page_sizes,
                heading_paths,
                cfg,
                Some("child".to_string()),
                Some(parent_id.clone()),
            ) {
                child_ids.push(cid);
                children.push(child);
            }
        }

        if let Some(mut parent) = build_chunk(
            out.len(),
            parent_id,
            ChunkStrategy::ParentChild,
            &p_slices,
            blocks,
            page_sizes,
            heading_paths,
            cfg,
            Some("parent".to_string()),
            None,
        ) {
            parent.child_ids = child_ids;
            out.push(parent);
            for mut child in children {
                child.index = out.len();
                out.push(child);
            }
        }
    }

    out
}

/// Strategy 8: Semantic similarity-break chunking.
fn chunk_semantic_groups(
    blocks: &[DocumentBlock],
    cfg: &ChunkConfig,
    embedder: &dyn Embedder,
) -> Result<Vec<Vec<BlockSlice>>, Error> {
    let mut units: Vec<BlockSlice> = Vec::new();
    for (idx, b) in blocks.iter().enumerate() {
        if is_atomic_block(b, cfg) || b.kind == "heading" || b.kind == "figure" || b.kind == "table"
        {
            units.extend(block_to_slices(idx, b, cfg, cfg.chunk_size, true));
            continue;
        }
        let ranges = split_sentences_ranges(&b.text);
        if ranges.len() > 1 {
            for (s, e) in ranges {
                let piece = slice_chars(&b.text, s, e);
                if measure_size(&piece, cfg.size_unit) > cfg.chunk_size {
                    units.extend(recursive_split_text(
                        idx,
                        b,
                        &piece,
                        s,
                        &cfg.separators,
                        cfg.chunk_size,
                        cfg.size_unit,
                    ));
                } else if let Some(sl) = BlockSlice::sub(idx, b, s, e) {
                    units.push(sl);
                }
            }
        } else {
            units.extend(block_to_slices(idx, b, cfg, cfg.chunk_size, true));
        }
    }
    if units.len() <= 1 {
        return Ok(if units.is_empty() {
            Vec::new()
        } else {
            vec![units]
        });
    }

    // Build sliding context windows around each unit.
    let buf = cfg.buffer_size;
    let windows: Vec<String> = (0..units.len())
        .map(|i| {
            let lo = i.saturating_sub(buf);
            let hi = (i + buf + 1).min(units.len());
            units[lo..hi]
                .iter()
                .map(|u| u.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();

    let embeddings = embedder.embed(&windows)?;
    validate_embeddings(&embeddings, windows.len())?;

    let mut sims: Vec<f64> = Vec::with_capacity(units.len() - 1);
    for i in 0..(units.len() - 1) {
        sims.push(cosine_similarity(&embeddings[i], &embeddings[i + 1]));
    }

    let cutoff = if let Some(pct) = cfg.similarity_percentile {
        let mut sorted = sims.clone();
        sorted.sort_by(f64::total_cmp);
        let idx = ((pct / 100.0) * (sorted.len() - 1) as f64).round() as usize;
        sorted[idx.min(sorted.len() - 1)]
    } else {
        cfg.similarity_threshold
            .unwrap_or(DEFAULT_SIMILARITY_THRESHOLD)
    };

    let mut groups: Vec<Vec<BlockSlice>> = Vec::new();
    let mut cur: Vec<BlockSlice> = Vec::new();
    let mut cur_size = 0usize;

    for (i, u) in units.into_iter().enumerate() {
        let u_size = u.size(cfg.size_unit).max(1);
        let u_is_heading = blocks
            .get(u.block_index)
            .is_some_and(|b| b.kind == "heading");
        let cur_has_body = cur.iter().any(|s| {
            blocks
                .get(s.block_index)
                .is_some_and(|b| b.kind != "heading")
        });
        let cur_only_headings = !cur.is_empty() && !cur_has_body;

        let should_break_size = !cur.is_empty() && cur_size + u_size > cfg.chunk_size;
        let should_break_heading = u_is_heading && cur_has_body;
        let should_break_sem = i > 0
            && !cur.is_empty()
            && !cur_only_headings
            && cur_size >= cfg.min_chunk_size
            && sims[i - 1] < cutoff;
        if should_break_size || should_break_heading || should_break_sem {
            groups.push(std::mem::take(&mut cur));
            cur_size = 0;
        }
        cur_size += u_size;
        cur.push(u);
    }
    if !cur.is_empty() {
        groups.push(cur);
    }
    Ok(groups)
}

/// Resolve the active embedding provider for [`ChunkStrategy::Semantic`].
fn resolve_embedder<'a>(
    cfg: &ChunkConfig,
    explicit: Option<&'a dyn Embedder>,
) -> Result<EmbedderChoice<'a>, Error> {
    if let Some(e) = explicit {
        return Ok(EmbedderChoice::Borrowed(e));
    }
    let has_any_cfg = cfg
        .embedding_base_url
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || cfg
            .embedding_api_key
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        || cfg
            .embedding_model
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());

    if has_any_cfg && !crate::llm::llm_disabled() {
        let pick = |val: Option<&str>, vars: &[&str]| -> Option<String> {
            val.filter(|s| !s.trim().is_empty())
                .map(str::to_string)
                .or_else(|| {
                    vars.iter()
                        .find_map(|v| std::env::var(v).ok().filter(|s| !s.trim().is_empty()))
                })
        };
        let base_url = pick(
            cfg.embedding_base_url.as_deref(),
            &["LLM_BASE_URL", "OPENAI_BASE_URL"],
        );
        let api_key = pick(
            cfg.embedding_api_key.as_deref(),
            &["LLM_API_KEY", "OPENAI_API_KEY"],
        );
        let model = pick(cfg.embedding_model.as_deref(), &["EMBEDDING_MODEL"]);
        match (base_url, api_key, model) {
            (Some(base_url), Some(api_key), Some(model)) => {
                return Ok(EmbedderChoice::Owned(Box::new(OpenAiEmbedder {
                    base_url,
                    api_key,
                    model,
                })));
            }
            _ if cfg.lexical_fallback => {
                return Ok(EmbedderChoice::Owned(Box::new(LexicalEmbedder)));
            }
            (b, k, m) => {
                let mut missing = Vec::new();
                if b.is_none() {
                    missing.push("embedding_base_url / LLM_BASE_URL / OPENAI_BASE_URL");
                }
                if k.is_none() {
                    missing.push("embedding_api_key / LLM_API_KEY / OPENAI_API_KEY");
                }
                if m.is_none() {
                    missing.push("embedding_model / EMBEDDING_MODEL");
                }
                return Err(Error::InvalidOption(format!(
                    "semantic embedding config incomplete (missing {}); pass all three or enable lexical_fallback",
                    missing.join(", ")
                )));
            }
        }
    }

    Ok(EmbedderChoice::Owned(Box::new(LexicalEmbedder)))
}

enum EmbedderChoice<'a> {
    Borrowed(&'a dyn Embedder),
    Owned(Box<dyn Embedder>),
}

impl EmbedderChoice<'_> {
    fn as_ref(&self) -> &dyn Embedder {
        match self {
            Self::Borrowed(e) => *e,
            Self::Owned(e) => e.as_ref(),
        }
    }
}

/// Merge undersized slice groups (interior or trailing) into a compatible neighbor.
///
/// For `ChunkStrategy::Semantic`, also absorbs tiny orphan fragments (`< 5` tokens
/// when `min_chunk_size == 0`) so stray short labels don't stand alone as chunks.
fn merge_undersized(
    groups: &mut Vec<Vec<BlockSlice>>,
    blocks: &[DocumentBlock],
    cfg: &ChunkConfig,
) {
    let min_target = if cfg.min_chunk_size > 0 {
        cfg.min_chunk_size
    } else if cfg.strategy == ChunkStrategy::Semantic && cfg.size_unit == SizeUnit::Tokens {
        5
    } else {
        return;
    };
    if groups.len() < 2 {
        return;
    }
    let max_merged = cfg.chunk_size.saturating_mul(2);
    let group_size = |g: &[BlockSlice]| -> usize { g.iter().map(|s| s.size(cfg.size_unit)).sum() };
    let is_protected = |g: &[BlockSlice]| -> bool {
        g.iter().any(|s| {
            s.atomic
                || blocks
                    .get(s.block_index)
                    .is_some_and(|b| b.kind == "heading" || b.kind == "table" || b.kind == "figure")
        })
    };

    let mut i = 0usize;
    while i < groups.len() && groups.len() > 1 {
        let cur_sz = group_size(&groups[i]);
        if cur_sz >= min_target || is_protected(&groups[i]) {
            i += 1;
            continue;
        }
        // Prefer merging into predecessor on the same page, else successor.
        let cur_page = groups[i]
            .first()
            .and_then(|s| blocks.get(s.block_index))
            .map(|b| b.page);
        let can_prev = i > 0
            && group_size(&groups[i - 1]) + cur_sz <= max_merged
            && groups[i - 1]
                .last()
                .and_then(|s| blocks.get(s.block_index))
                .map(|b| b.page)
                == cur_page;
        let can_next = i + 1 < groups.len()
            && group_size(&groups[i + 1]) + cur_sz <= max_merged
            && groups[i + 1]
                .first()
                .and_then(|s| blocks.get(s.block_index))
                .map(|b| b.page)
                == cur_page;
        if can_prev {
            let tail = groups.remove(i);
            groups[i - 1].extend(tail);
        } else if can_next {
            let head = groups.remove(i);
            let mut next = std::mem::take(&mut groups[i]);
            let mut combined = head;
            combined.append(&mut next);
            groups[i] = combined;
        } else {
            i += 1;
        }
    }
}

/// Chunk reading-order [`DocumentBlock`]s using any strategy and configuration.
///
/// # Errors
///
/// Returns [`Error::InvalidOption`] for invalid [`ChunkConfig`] values or
/// [`Error::Embedding`] if an explicit semantic embedder fails.
pub fn chunk_document(
    blocks: &[DocumentBlock],
    page_sizes: &[(f64, f64)],
    config: &ChunkConfig,
    embedder: Option<&dyn Embedder>,
) -> Result<Vec<DocumentChunk>, Error> {
    config.validate()?;
    if blocks.is_empty() {
        return Ok(Vec::new());
    }
    let heading_paths = compute_heading_paths(blocks);

    if config.strategy == ChunkStrategy::ParentChild {
        return Ok(chunk_parent_child(
            blocks,
            page_sizes,
            &heading_paths,
            config,
        ));
    }

    let mut groups = match config.strategy {
        ChunkStrategy::Structure => {
            chunk_structure_groups(blocks, config, config.chunk_size, config.chunk_overlap)
        }
        ChunkStrategy::Fixed => chunk_fixed_groups(blocks, config),
        ChunkStrategy::Recursive => chunk_recursive_groups(blocks, config),
        ChunkStrategy::Sentence => {
            chunk_sentence_groups(blocks, config, config.chunk_size, config.chunk_overlap)
        }
        ChunkStrategy::Page => {
            chunk_page_groups(blocks, config.pages_per_chunk, config.page_overlap)
        }
        ChunkStrategy::Layout => chunk_layout_groups(blocks, config),
        ChunkStrategy::ParentChild => unreachable!("handled above"),
        ChunkStrategy::Semantic => {
            let chosen = resolve_embedder(config, embedder)?;
            match chunk_semantic_groups(blocks, config, chosen.as_ref()) {
                Ok(g) => g,
                Err(err) => {
                    if embedder.is_none() && config.lexical_fallback {
                        chunk_semantic_groups(blocks, config, &LexicalEmbedder)?
                    } else {
                        return Err(err);
                    }
                }
            }
        }
    };

    if config.strategy != ChunkStrategy::Page {
        merge_undersized(&mut groups, blocks, config);
    }

    let mut out = Vec::with_capacity(groups.len());
    for g in &groups {
        let idx = out.len();
        if let Some(chunk) = build_chunk(
            idx,
            format!("chunk_{idx}"),
            config.strategy,
            g,
            blocks,
            page_sizes,
            &heading_paths,
            config,
            None,
            None,
        ) {
            out.push(chunk);
        }
    }
    Ok(out)
}

/// Legacy convenience wrapper preserving the original `chunk_blocks(blocks, max_tokens, overlap_blocks)` API.
pub fn chunk_blocks(
    blocks: &[DocumentBlock],
    max_tokens: usize,
    overlap_blocks: usize,
) -> Vec<DocumentChunk> {
    chunk_blocks_with_page_sizes(blocks, &[], max_tokens, overlap_blocks)
}

/// Legacy structure-aware chunker attaching normalized highlights when `page_sizes` is provided.
pub fn chunk_blocks_with_page_sizes(
    blocks: &[DocumentBlock],
    page_sizes: &[(f64, f64)],
    max_tokens: usize,
    overlap_blocks: usize,
) -> Vec<DocumentChunk> {
    let cfg = ChunkConfig {
        strategy: ChunkStrategy::Structure,
        chunk_size: max_tokens.max(16),
        size_unit: SizeUnit::Tokens,
        overlap_blocks: Some(overlap_blocks),
        ..Default::default()
    };
    chunk_document(blocks, page_sizes, &cfg, None).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::LineSpan;
    use crate::page::TableBlockData;

    fn mk_block(
        page: usize,
        kind: &str,
        text: &str,
        bbox: [f64; 4],
        level: Option<usize>,
    ) -> DocumentBlock {
        DocumentBlock {
            page,
            kind: kind.to_string(),
            bbox,
            text: text.to_string(),
            markdown: match (kind, level) {
                ("heading", Some(l)) => format!("{} {text}", "#".repeat(l)),
                _ => text.to_string(),
            },
            level,
            ordered: None,
            table: (kind == "table").then(|| TableBlockData {
                num_rows: 2,
                num_cols: 2,
                rows: vec![
                    vec![Some("A".into()), Some("B".into())],
                    vec![Some("1".into()), Some("2".into())],
                ],
                cells: Vec::new(),
                has_spans: false,
                html: "<table></table>".to_string(),
            }),
            image_path: None,
            lines: Vec::new(),
        }
    }

    fn mk_multiline_para(page: usize, lines: &[(&str, [f64; 4])]) -> DocumentBlock {
        let mut text = String::new();
        let mut spans = Vec::new();
        let mut cursor = 0usize;
        for (i, &(line_txt, bbox)) in lines.iter().enumerate() {
            if i > 0 {
                text.push('\n');
                cursor += 1;
            }
            let len = line_txt.chars().count();
            text.push_str(line_txt);
            spans.push(LineSpan {
                bbox,
                char_start: cursor,
                char_end: cursor + len,
            });
            cursor += len;
        }
        let mut b = mk_block(page, "paragraph", &text, [72.0, 100.0, 500.0, 160.0], None);
        b.lines = spans;
        b
    }

    #[test]
    fn config_validation_catches_invalid_options() {
        assert!(ChunkConfig::default().validate().is_ok());
        assert!(ChunkConfig {
            chunk_size: 0,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(ChunkConfig {
            chunk_size: 100,
            chunk_overlap: 100,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(ChunkConfig {
            strategy: ChunkStrategy::Page,
            pages_per_chunk: 0,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(ChunkConfig {
            strategy: ChunkStrategy::ParentChild,
            parent_size: 200,
            child_size: 200,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(ChunkConfig {
            strategy: ChunkStrategy::Semantic,
            similarity_threshold: Some(1.5),
            ..Default::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn sub_block_sentence_split_tracks_exact_line_highlights() {
        let para = mk_multiline_para(
            1,
            &[
                ("First sentence ends here.", [72.0, 100.0, 400.0, 112.0]),
                ("Second sentence ends here.", [72.0, 116.0, 400.0, 128.0]),
                ("Third sentence ends here.", [72.0, 132.0, 400.0, 144.0]),
                ("Fourth sentence ends here.", [72.0, 148.0, 400.0, 160.0]),
            ],
        );
        let page_sizes = [(612.0, 792.0)];
        let cfg = ChunkConfig {
            strategy: ChunkStrategy::Sentence,
            chunk_size: 2,
            size_unit: SizeUnit::Sentences,
            ..Default::default()
        };
        let chunks = chunk_document(&[para], &page_sizes, &cfg, None).unwrap();
        assert_eq!(chunks.len(), 2);
        // Chunk 0 highlights ONLY lines 0 and 1, not lines 2 and 3.
        assert_eq!(chunks[0].highlights.len(), 2);
        assert_eq!(chunks[0].highlights[0].bbox, [72.0, 100.0, 400.0, 112.0]);
        assert_eq!(chunks[0].highlights[1].bbox, [72.0, 116.0, 400.0, 128.0]);
        // Chunk 1 highlights ONLY lines 2 and 3.
        assert_eq!(chunks[1].highlights.len(), 2);
        assert_eq!(chunks[1].highlights[0].bbox, [72.0, 132.0, 400.0, 144.0]);
        assert_eq!(chunks[1].highlights[1].bbox, [72.0, 148.0, 400.0, 160.0]);
        // Normalized coords are clamped in [0, 1].
        for c in &chunks {
            for h in &c.highlights {
                assert!(h.bbox_norm.iter().all(|v| (0.0..=1.0).contains(v)));
            }
        }
    }

    #[test]
    fn sentence_splitter_respects_abbreviations_and_decimals() {
        let s = "Dr. Smith saw Fig. 2 show 3.14 units. Next sentence starts here!";
        let ranges = split_sentences_ranges(s);
        assert_eq!(ranges.len(), 2);
        assert_eq!(
            slice_chars(s, ranges[0].0, ranges[0].1),
            "Dr. Smith saw Fig. 2 show 3.14 units."
        );
        assert_eq!(
            slice_chars(s, ranges[1].0, ranges[1].1),
            "Next sentence starts here!"
        );
    }

    #[test]
    fn fixed_recursive_page_layout_strategies_work() {
        let blocks = vec![
            mk_block(1, "heading", "Intro", [72.0, 60.0, 300.0, 80.0], Some(1)),
            mk_block(
                1,
                "paragraph",
                "Alpha beta gamma delta epsilon zeta eta theta.",
                [72.0, 90.0, 300.0, 110.0],
                None,
            ),
            // Large vertical gap triggers layout split.
            mk_block(
                1,
                "paragraph",
                "Iota kappa lambda mu nu xi omicron pi.",
                [72.0, 200.0, 300.0, 220.0],
                None,
            ),
            mk_block(
                2,
                "paragraph",
                "Page two text content lives here.",
                [72.0, 90.0, 300.0, 110.0],
                None,
            ),
        ];
        let ps = [(612.0, 792.0), (612.0, 792.0)];

        let fixed = chunk_document(
            &blocks,
            &ps,
            &ChunkConfig {
                strategy: ChunkStrategy::Fixed,
                chunk_size: 6,
                chunk_overlap: 2,
                size_unit: SizeUnit::Words,
                ..Default::default()
            },
            None,
        )
        .unwrap();
        assert!(fixed.len() >= 3);

        let rec = chunk_document(
            &blocks,
            &ps,
            &ChunkConfig {
                strategy: ChunkStrategy::Recursive,
                chunk_size: 25,
                size_unit: SizeUnit::Chars,
                ..Default::default()
            },
            None,
        )
        .unwrap();
        assert!(rec.len() >= 4);

        let paged = chunk_document(
            &blocks,
            &ps,
            &ChunkConfig {
                strategy: ChunkStrategy::Page,
                pages_per_chunk: 1,
                ..Default::default()
            },
            None,
        )
        .unwrap();
        assert_eq!(paged.len(), 2);
        assert_eq!(paged[0].pages, (1, 1));
        assert_eq!(paged[1].pages, (2, 2));

        let layout = chunk_document(
            &blocks,
            &ps,
            &ChunkConfig {
                strategy: ChunkStrategy::Layout,
                chunk_size: 512,
                spatial_gap_pt: 24.0,
                ..Default::default()
            },
            None,
        )
        .unwrap();
        assert!(layout.len() >= 3);
    }

    #[test]
    fn parent_child_links_parents_and_children() {
        let long_a =
            "Sentence one about cats. Sentence two about dogs. Sentence three about birds.";
        let blocks = vec![
            mk_block(1, "heading", "Animals", [72.0, 60.0, 300.0, 80.0], Some(1)),
            mk_block(1, "paragraph", long_a, [72.0, 90.0, 400.0, 140.0], None),
        ];
        let ps = [(612.0, 792.0)];
        let cfg = ChunkConfig {
            strategy: ChunkStrategy::ParentChild,
            parent_size: 200,
            parent_overlap: 0,
            child_size: 8,
            child_overlap: 0,
            size_unit: SizeUnit::Words,
            ..Default::default()
        };
        let chunks = chunk_document(&blocks, &ps, &cfg, None).unwrap();
        let parents: Vec<_> = chunks
            .iter()
            .filter(|c| c.role.as_deref() == Some("parent"))
            .collect();
        let children: Vec<_> = chunks
            .iter()
            .filter(|c| c.role.as_deref() == Some("child"))
            .collect();
        assert_eq!(parents.len(), 1);
        assert!(children.len() >= 2);
        assert_eq!(parents[0].child_ids.len(), children.len());
        for c in &children {
            assert_eq!(c.parent_id.as_deref(), Some(parents[0].id.as_str()));
            assert!(!c.highlights.is_empty());
        }
    }

    #[test]
    fn semantic_chunking_with_mock_and_error_propagation() {
        struct MockEmbedder(Vec<Vec<f32>>);
        impl Embedder for MockEmbedder {
            fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, Error> {
                assert_eq!(texts.len(), self.0.len());
                Ok(self.0.clone())
            }
        }
        struct FailingEmbedder;
        impl Embedder for FailingEmbedder {
            fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>, Error> {
                Err(Error::Embedding("boom".to_string()))
            }
        }

        let blocks = vec![mk_block(
            1,
            "paragraph",
            "Dogs bark loudly. Cats purr softly. Quantum fields oscillate.",
            [72.0, 90.0, 400.0, 120.0],
            None,
        )];
        let ps = [(612.0, 792.0)];
        let mock = MockEmbedder(vec![vec![1.0, 0.0], vec![0.99, 0.14], vec![0.0, 1.0]]);
        let cfg = ChunkConfig {
            strategy: ChunkStrategy::Semantic,
            chunk_size: 200,
            buffer_size: 0,
            similarity_threshold: Some(0.5),
            ..Default::default()
        };
        let chunks = chunk_document(&blocks, &ps, &cfg, Some(&mock)).unwrap();
        assert_eq!(chunks.len(), 2);
        assert!(chunks[0].text.contains("Dogs"));
        assert!(chunks[0].text.contains("Cats"));
        assert!(chunks[1].text.contains("Quantum"));

        // Explicit embedder error must propagate, never silently fall back.
        let err = chunk_document(&blocks, &ps, &cfg, Some(&FailingEmbedder)).unwrap_err();
        assert!(matches!(err, Error::Embedding(_)));

        // Pure-Rust lexical fallback succeeds offline.
        let lex = chunk_document(&blocks, &ps, &cfg, None).unwrap();
        assert!(!lex.is_empty());
    }

    #[test]
    fn table_split_when_not_atomic_and_prepend_heading() {
        let mut tbl = mk_block(
            1,
            "table",
            "header\nrow1\nrow2",
            [72.0, 100.0, 400.0, 200.0],
            None,
        );
        tbl.markdown =
            "| H1 | H2 |\n| --- | --- |\n| r1a | r1b |\n| r2a | r2b |\n| r3a | r3b |".into();
        let blocks = vec![
            mk_block(1, "heading", "Metrics", [72.0, 60.0, 300.0, 80.0], Some(1)),
            tbl,
        ];
        let ps = [(612.0, 792.0)];
        let cfg = ChunkConfig {
            strategy: ChunkStrategy::Structure,
            chunk_size: 40,
            size_unit: SizeUnit::Chars,
            keep_tables_atomic: false,
            prepend_heading_path: true,
            ..Default::default()
        };
        let chunks = chunk_document(&blocks, &ps, &cfg, None).unwrap();
        assert!(chunks.len() >= 3);
        assert!(chunks[1].markdown.starts_with("Metrics\n\n| H1 | H2 |"));
    }

    #[test]
    fn sentence_splitter_keeps_author_initials_and_dotted_acronyms_intact() {
        let authors = "M. Alvarez, R. Deshmukh, K. Takahashi — Applied Document Intelligence Lab";
        assert_eq!(split_sentences_ranges(authors).len(), 1);

        let mixed =
            "Dr. J. R. R. Tolkien visited the U.S. in 1955. He gave a talk on Ph.D. research!";
        let ranges = split_sentences_ranges(mixed);
        assert_eq!(ranges.len(), 2);
        assert_eq!(
            slice_chars(mixed, ranges[0].0, ranges[0].1),
            "Dr. J. R. R. Tolkien visited the U.S. in 1955."
        );
        assert_eq!(
            slice_chars(mixed, ranges[1].0, ranges[1].1),
            "He gave a talk on Ph.D. research!"
        );

        let abbrev_line =
            "See Sec. 3, Vol. 2, pp. 10-12, etc., for details. This is the next sentence.";
        let r2 = split_sentences_ranges(abbrev_line);
        assert_eq!(r2.len(), 2);
        assert_eq!(
            slice_chars(abbrev_line, r2[0].0, r2[0].1),
            "See Sec. 3, Vol. 2, pp. 10-12, etc., for details."
        );
    }

    #[test]
    fn semantic_keeps_headings_with_their_own_body_and_splits_new_sections() {
        struct OrthogonalEmbedder;
        impl Embedder for OrthogonalEmbedder {
            fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, Error> {
                // Every unit is mutually orthogonal so similarity is always 0.0.
                Ok((0..texts.len())
                    .map(|i| {
                        let mut v = vec![0.0f32; texts.len()];
                        v[i] = 1.0;
                        v
                    })
                    .collect())
            }
        }
        let blocks = vec![
            mk_block(1, "heading", "1. Intro", [72.0, 60.0, 300.0, 80.0], Some(1)),
            mk_block(
                1,
                "paragraph",
                "First body sentence. Second body sentence.",
                [72.0, 90.0, 400.0, 120.0],
                None,
            ),
            mk_block(
                1,
                "heading",
                "2. Methods",
                [72.0, 140.0, 300.0, 160.0],
                Some(1),
            ),
            mk_block(
                1,
                "paragraph",
                "Third body sentence.",
                [72.0, 170.0, 400.0, 190.0],
                None,
            ),
        ];
        let ps = [(612.0, 792.0)];
        let cfg = ChunkConfig {
            strategy: ChunkStrategy::Semantic,
            chunk_size: 200,
            buffer_size: 0,
            similarity_threshold: Some(0.5),
            ..Default::default()
        };
        let chunks = chunk_document(&blocks, &ps, &cfg, Some(&OrthogonalEmbedder)).unwrap();
        // Expect: [1. Intro + First body], [Second body], [2. Methods + Third body]
        assert_eq!(
            chunks.len(),
            3,
            "got: {:#?}",
            chunks.iter().map(|c| &c.text).collect::<Vec<_>>()
        );
        assert!(chunks[0].text.contains("1. Intro") && chunks[0].text.contains("First body"));
        assert_eq!(chunks[1].text, "Second body sentence.");
        assert!(chunks[2].text.contains("2. Methods") && chunks[2].text.contains("Third body"));
    }

    #[test]
    fn layout_pairs_caption_above_table_and_merges_interior_tiny_semantic_chunk() {
        // Table caption sitting 12pt above table stays in the same layout chunk.
        let cap = mk_block(
            1,
            "paragraph",
            "Table 1: Quarterly Revenue",
            [72.0, 100.0, 300.0, 112.0],
            None,
        );
        let tbl = mk_block(
            1,
            "table",
            "Q1 10M\nQ2 12M",
            [72.0, 124.0, 400.0, 200.0],
            None,
        );
        let ps = [(612.0, 792.0)];
        let lay_cfg = ChunkConfig {
            strategy: ChunkStrategy::Layout,
            chunk_size: 200,
            spatial_gap_pt: 24.0,
            ..Default::default()
        };
        let lay = chunk_document(&[cap, tbl], &ps, &lay_cfg, None).unwrap();
        assert_eq!(lay.len(), 1);
        assert!(lay[0].text.contains("Table 1"));
        assert!(lay[0].blocks.iter().any(|b| b.kind == "table"));

        // Stopwords alone yield an all-zero vector in LexicalEmbedder, whereas content words do not.
        let vecs = LexicalEmbedder
            .embed(&[
                "the and of to".to_string(),
                "quantum entanglement photon".to_string(),
            ])
            .unwrap();
        assert!(vecs[0].iter().all(|&v| v == 0.0));
        assert!(vecs[1].iter().any(|&v| v > 0.0));

        // Interior tiny (<5 token) chunk merges into its same-page neighbor.
        let mut g1 = vec![BlockSlice::from_full_block(
            0,
            &mk_block(
                1,
                "paragraph",
                "Alpha beta gamma delta epsilon zeta eta theta.",
                [72.0, 60.0, 400.0, 80.0],
                None,
            ),
            &ChunkConfig::default(),
        )];
        let tiny = mk_block(1, "paragraph", "Ok.", [72.0, 90.0, 100.0, 102.0], None);
        let p2 = mk_block(
            1,
            "paragraph",
            "Another complete sentence about neural networks.",
            [72.0, 110.0, 400.0, 130.0],
            None,
        );
        let all_blocks = vec![
            mk_block(
                1,
                "paragraph",
                "Alpha beta gamma delta epsilon zeta eta theta.",
                [72.0, 60.0, 400.0, 80.0],
                None,
            ),
            tiny.clone(),
            p2.clone(),
        ];
        let g2 = vec![BlockSlice::from_full_block(
            1,
            &tiny,
            &ChunkConfig::default(),
        )];
        let g3 = vec![BlockSlice::from_full_block(2, &p2, &ChunkConfig::default())];
        g1[0].block_index = 0;
        let mut groups = vec![g1, g2, g3];
        let sem_cfg = ChunkConfig {
            strategy: ChunkStrategy::Semantic,
            chunk_size: 200,
            ..Default::default()
        };
        merge_undersized(&mut groups, &all_blocks, &sem_cfg);
        assert_eq!(groups.len(), 2, "interior tiny chunk should have merged");
    }
}
