# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and
this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Structured document extraction (`--format json`, `DocumentBlock`, `TableBlockData`,
  `ParseOutcome.blocks`, and Python `result.blocks` / `result.to_json()`), preserving
  `[x0, top, x1, bottom]` bounding boxes, reading order, and figure asset paths.
- Semantic RAG chunking (`chunk_blocks`, `DocumentChunk`, `--max-chunk-tokens`,
  `--chunk-overlap`, Python `result.chunks()`) keeping tables atomic and propagating
  section `heading_path`.
- In-memory byte buffer API (`parse_pdf_bytes` and Python `guttersnipe.parse_bytes(...)`)
  and batch parsing (`parse_pdfs_batch` / Python `guttersnipe.parse_batch(...)`).
- Borderless table detection (`find_borderless_tables`) with multi-line cell continuation
  merging and `colspan`/`rowspan` HTML + JSON table output (`extract_spanned_table`,
  `table_to_html`).
- Arbitrary-angle rotated text recovery via canonical upright-frame projection.
- Cross-platform PDFium discovery (`pypdfium2_raw` fallback for macOS, Windows, and Linux
  ARM64) and `.github/workflows/ci-wheels.yml` for multi-OS `abi3` PyPI releases.
- `guttersnipe::Error`, and `ParseOptions::validate()`.
- `scripts/golden_diff.sh`: captures the LLM-off output over the public corpus in all
  three code paths (`-w 1`, `-w 4`, `--plain`) so a change can be shown
  behaviour-preserving with `diff -r`. See CONTRIBUTING.md.
- `Debug` for `ParseOptions`, `ParseOutcome`, `Metrics` and `LlmConfig` (which prints
  its key as `<redacted>`); `Clone` for `ParseOptions`.
- A `[lints]` table in `Cargo.toml`: `unsafe_code = "deny"`, `missing_docs`, and a
  handful of pedantic clippy lints. Every public item is now documented.
- `Default` for `ParseOptions`, so `ParseOptions { resolution: 150,
  ..Default::default() }` works and adding a field is no longer a breaking change
  for library callers. The CLI, the Python binding and this impl previously each
  spelled the defaults out separately.
- A crate-level facade: `parse_pdf`, `resolve_output_paths`, `ParseOptions`,
  `ParseOutcome` and `Metrics` are re-exported at the crate root. All modules stay
  public, so nothing that worked before stops working.
- `py.typed` and `_guttersnipe.pyi` in the wheel, so type checkers can see the
  API (PEP 561 requires the marker or the package is ignored entirely), plus
  `guttersnipe.__version__`.
- `--base-url` (CLI) and `base_url=` (Python, appended last so positional calls
  keep working), plus `LlmConfig` re-exported at the crate root.
- `PRIVATE_FIXTURE_DIR`, an opt-in for the one integration test whose fixture
  cannot be redistributed.
- `LICENSE` (MIT), `NOTICE`, `CONTRIBUTING.md`, this changelog,
  `rust-toolchain.toml`, `vendor/README.md`, `vendor/libpdfium.so.sha256`, and
  `scripts/update_vendored_pdfium.sh`.
- CI: fmt, clippy, rustdoc, tests, the non-embedded build variant, the
  Python wheel, and a scan that fails on confidential identifiers.

### Changed

- `parser::process_page_range` takes `&ParseOptions` instead of eight loose arguments,
  and `llm::call_vision_fallback` returns `Result<FallbackResult, String>` instead of
  reporting failure as Markdown (breaking for callers of those modules directly; the
  crate-root API is unaffected).
- `Metrics` and `ParseOutcome` are `#[non_exhaustive]`, so adding a field later is not a
  breaking change. They were only ever constructed by the crate.
- `PDF_NO_LLM` accepts `True` and surrounding whitespace, like `PDF_PLAIN` and
  `PDF_NO_STRUCTURE` already did; the three switches share one parser.
- The document is stitched into one pre-sized buffer. The previous per-page `format!`
  plus `Vec::join` made two extra copies of the whole document. Output is
  byte-identical.
- **Progress lines and the end-of-run summary go to stderr, not stdout.** They are
  diagnostics, and CONTRIBUTING already said so: the library printed them to stdout,
  which inside a Python host lands on the application's own output. The CLI now
  writes nothing to stdout. Scripts that scraped the summary (the benchmark runners
  did) should read stderr.
- **`parse_pdf` and `resolve_output_paths` return `guttersnipe::Error` (breaking).**
  A `#[non_exhaustive]` enum a caller can match on — `Input`, `NotAFile`,
  `InvalidOption`, `Pdfium`, `EmptyDocument`, `Worker`, `Io` — instead of an
  `anyhow::Error`. `?` into `anyhow` still works. The cause is kept as the error's
  `source()`: an unreadable input used to be reported as "does not exist".
- **Python: `parse` raises `FileNotFoundError` for a missing input and
  `ValueError` for a non-file input or an out-of-range option**, instead of
  `RuntimeError` for everything. Other failures are still `RuntimeError`.
- `ParseOptions::validate()`, called by `parse_pdf`: `resolution=0` and
  `llm_concurrency=0` are now rejected on every entry point. The Python binding
  used to pass `resolution=0` through to the renderer and silently clamp
  `llm_concurrency=0` to 1.
- `parse_pdf` fails if its assets directory cannot be created, instead of
  ignoring the error and failing every figure crop separately.

- **The LLM client is now provider-neutral (breaking).** It spoke Gemini's native
  `generateContent` API; it now speaks the OpenAI Chat Completions API
  (`POST {base_url}/chat/completions`, bearer auth), so OpenAI, Gemini's
  OpenAI-compat endpoint, vLLM, Ollama, LiteLLM and the like all work.
  Configuration is base URL + key + model, each from the explicit flag/kwarg, then
  `LLM_BASE_URL` / `LLM_API_KEY` / `LLM_MODEL`, then `OPENAI_BASE_URL` /
  `OPENAI_API_KEY`. There is **no default endpoint and no default model**
  (`gemini-3.7-flash` is gone): the LLM runs only when all three resolve, and a
  half-set configuration prints a warning naming what is missing.
  `GEMINI_API_KEY`, `GOOGLE_API_KEY` and `GEMINI_API_BASE` are no longer read.
  Gemini's `thinkingBudget: 0` has no OpenAI-spec equivalent and is no longer
  sent, so thinking models now think by default.
- `ParseOptions { model, api_key }` is now `ParseOptions { llm: Option<LlmConfig> }`;
  the `summarizer` and `llm` functions take `&LlmConfig` instead of `(api_key, model)`.
- Markdown comments and messages say `LLM` instead of `Gemini`
  (`<!-- LLM Fallback Exception: ... -->`, `skipped: no LLM configured`). OCR
  asset filenames (`page_N_gemini_img_K.png`) are unchanged.
- **Figure-summary cache moved out of the working directory.** The default was the
  relative `image_summaries_cache`, which resolved against the *calling process's*
  CWD — so using this crate as a library created a directory wherever the host
  application happened to be running, and runs from different directories shared
  no cache. It is now `IMG_SUMMARY_CACHE_DIR` → `XDG_CACHE_HOME` → `~/.cache` →
  the temp dir. Existing cached summaries are not found at the new location; they
  are regenerable, at the cost of one round of LLM calls.
- Integration tests now run against `benchmark/public_corpus/`, resolved from
  `CARGO_MANIFEST_DIR`, and fail rather than skip when a fixture is missing.
- `setup.sh`'s smoke test picks the smallest PDF in `benchmark/public_corpus/`
  instead of reaching for a sibling repository.
- `src/lib.rs` documentation rewritten around the actual pipeline order.
- `requirements.txt` replaced by `requirements-dev.txt`, dropping five
  dependencies that stopped being used when the Python reference parser left the
  repository.

### Removed

- `EMBEDDED_PDFIUM` and `EMBEDDED_PDFIUM_BUILD`, generated by `build.rs`, are no longer
  public; they were implementation details of `pdfium_lib_path` exported by accident.
- `tables::cluster_indices`, a second copy of `text::cluster_by`'s algorithm.
- **AWS Secrets Manager key lookup**, the `secrets` module and its AWS SDK, Smithy
  and tokio-runtime dependencies (727 → 426 entries in `cargo tree -e normal`; the
  Python extension module shrinks from 29 MB to 18.7 MB). Pass the key by flag,
  kwarg or environment variable instead.
- `benchmark/run_benchmark.py`, which required both a non-redistributable corpus
  and the Python reference parser that lives in another repository. The remaining
  harnesses — `run_public_benchmark.py`, `run_parser_comparison.py` and
  `run_opendataloader_comparison.py` — need no private data.

### Fixed

- **A page mixing `-0.0` and `+0.0` coordinates panicked** in `cluster_by`, taking its
  whole page range down with it: keys were deduplicated by value (`-0.0 == 0.0`) but
  looked up by bit pattern.
- **A parse could hang forever if every LLM worker thread died**: the job queue's
  receiver outlived them, so the page producer blocked on a full queue, and the parent
  process waits on it with no timeout. The receiver now belongs to the workers alone.
  The realistic trigger, a panic in the HTTP client's construction, is also gone: it
  returns an error now, and is retried on the next call.
- A worker that acknowledged a chunk it never wrote was reported as `exited 0`; it is
  `reported done` now. Failure warnings print the message instead of `Some("…")`.
- **Security: worker results were written to predictable names in the shared temp
  directory**, through `fs::write`, which follows symlinks — another local user could
  plant a link to have a worker overwrite a file, or plant the JSON read back as page
  content. Each parse now uses a fresh mode-0700 directory, removed afterwards.
- **A page where both the local parse and the LLM OCR recovery failed was reported
  as parsed**, with the LLM's failure comment as its entire content. It is now a
  failed page (`Local engine exception: … LLM recovery exception: …`), counted in
  `failures`, as it already was when the page could not be rendered for OCR — so a
  run where nothing parsed exits 1 as intended.
- The comment left when OCR failed on a locally parsed page nested one HTML comment
  inside another (`<!-- … failed: <!-- LLM Fallback Exception: … --> -->`); the
  inner `-->` closed it early and left a stray ` -->` in the rendered page. It is a
  single comment now.
- An OCR answer with no `full_page_markdown` replaced the page's local text with
  nothing. It is now treated as a failed recovery and the local text is kept; an
  explicit `""` is still accepted as a blank page.

- `.gitignore` excluded `vendor/libpdfium.so` via `*.so` while a comment three
  lines below asserted the file was committed. The default `embed-pdfium` build
  depends on it, so a clone would have failed to produce a self-contained binary.
- `scripts/build_python_wheel.sh` was not executable, so the `./scripts/...`
  invocation the README gives failed with "Permission denied".
- `scripts/build_python_wheel.sh` hardcoded `./target`, so it died with "Build
  finished but the binary is missing" whenever `CARGO_TARGET_DIR` was set — which
  CI and shared build caches routinely do. It now honours the variable.
- Five rustdoc links pointed at private items, so
  `RUSTDOCFLAGS="-D warnings" cargo doc` failed. A sixth pointed at a `columns`
  module deleted when `layout.rs` replaced it.
- Integration tests wrote figure crops next to their input, leaving side-effect
  directories inside `benchmark/public_corpus/`. They now use `--output-dir`.
