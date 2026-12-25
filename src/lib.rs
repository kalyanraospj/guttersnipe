//! Fast, deterministic Rust PDF to Markdown, structured JSON, table extraction,
//! and RAG-chunking parser built on PDFium — zero ML dependencies, zero `unsafe` Rust.
//!
//! `pdf4rag` recovers document structure directly from PDF character coordinates and
//! vector paths: recursive XY-cut multi-column reading order, arbitrary-angle
//! (`0°–360°`) rotated text, ruled/booktabs/zebra/borderless tables with
//! `colspan`/`rowspan`, heading hierarchies, nested lists, 8 built-in RAG chunking
//! strategies, and line-accurate yellow-highlight PDF citation rendering.
//!
//! - **Docs & Benchmarks:** <https://kalyanraospj.github.io/pdf4rag/>
//! - **Rust Guide:** <https://kalyanraospj.github.io/pdf4rag/rust/>
//! - **Python Bindings (`pip install pdf4rag`):** <https://pypi.org/project/pdf4rag/>
//! - **Source Repository:** <https://github.com/kalyanraospj/pdf4rag>
//!
//! # Getting started
//!
//! ```no_run
//! use std::path::Path;
//! use pdf4rag::{parse_pdf, resolve_output_paths, ParseOptions};
//!
//! // Decide where the Markdown and the figure crops go. They move together:
//! // figure links are relative, so they only resolve side by side.
//! let (pdf, _out_dir, assets_dir, md_path) =
//!     resolve_output_paths(Path::new("input.pdf"), None, Some(Path::new("/tmp/out")))?;
//!
//! let opts = ParseOptions { num_workers: 4, image_summary: false, ..Default::default() };
//! let outcome = parse_pdf(&pdf, &md_path, &assets_dir, &opts)?;
//! let chunks = outcome.chunks(384, 0);
//!
//! println!("Parsed {} chunks", chunks.len());
//! # Ok::<(), pdf4rag::Error>(())
//! ```
//!
//! [`parse_pdf`] and [`parse_pdf_bytes`] are the primary entry points, paired with
//! [`chunk_document`] (8 RAG strategies) and [`highlight_chunks`] (yellow-highlight
//! citation PNGs). The modules below are public so individual stages can be driven directly.
//!
//! # How to read this crate
//!
//! The pipeline runs in one direction, and the modules are listed here in that
//! order rather than alphabetically:
//!
//! ```text
//! pdf ──► text ──► layout ──┬─► structure ─► lists ─► inline ──┐
//!                           └─► tables ─────────► markdown ────┴─► page ─► parser
//! ```
//!
//! - [`pdf`]: PDFium-backed page primitives (chars, path classification, rendering),
//!   converted into pdfplumber's top-down coordinate space
//! - [`text`]: pdfplumber's word-based `extract_text`, over those chars
//! - [`layout`]: reading order — a recursive XY-cut over text fragments, tables and figures
//! - [`structure`]: heading / paragraph recovery from line geometry
//! - [`lists`]: bullet / ordered list recovery from marker glyphs and indent
//! - [`inline`]: bold emphasis and the line join that rejoins broken words
//! - [`tables`]: pdfplumber-style lines-strategy table detection
//! - [`markdown`]: aligned Markdown table rendering
//! - [`page`]: per-page assembly from the layout tree, plus figure extraction
//! - [`parser`]: document orchestration (chunk plan, worker subprocesses, stitch)
//!
//! Two modules sit outside the pipeline:
//!
//! - [`geometry`]: pure spatial algorithms (bbox math, tile-merge, dedup, clustering, chunk plan)
//! - [`llm`] / [`summarizer`]: OpenAI-compatible LLM client and its configuration
//!   ([`LlmConfig`]), vision OCR fallback, and figure summaries with a
//!   content-addressed cache
//!
//! # Native library
//!
//! PDFium is bound at run time, never at link time. See [`pdfium_lib_path`] for the
//! resolution order and for what to set when auto-detection cannot find one.

/// The types and functions almost every caller needs.
///
/// Re-exported from [`parser`], which remains public for everything else.
/// [`parser::process_page_range`] is deliberately *not* re-exported: it is the
/// worker-subprocess side of the pipeline, driven by the binary's hidden
/// `--worker` mode rather than by library callers.
pub use crate::chunking::{
    chunk_blocks, chunk_document, ChunkConfig, ChunkStrategy, DocumentChunk, Embedder,
    HighlightSpan, LexicalEmbedder, OpenAiEmbedder, SizeUnit, DEFAULT_MAX_CHUNK_TOKENS,
};
pub use crate::error::Error;
pub use crate::highlight::{
    highlight_chunks, highlight_pdf, parse_highlight_color, save_highlighted_pages,
    HighlightOptions, HighlightedPage, PdfSource, DEFAULT_HIGHLIGHT_DPI,
};
pub use crate::llm::LlmConfig;
pub use crate::page::{DocumentBlock, LineSpan, TableBlockData};
pub use crate::parser::{
    parse_pdf, parse_pdf_bytes, resolve_output_paths, JsonDocumentOutput, Metrics, ParseOptions,
    ParseOutcome,
};

pub mod chunking;
mod error;

pub mod geometry;
pub mod highlight;
pub mod inline;
pub mod layout;
pub mod lists;
pub mod llm;
pub mod markdown;
pub mod page;
pub mod parser;
pub mod pdf;
/// PyO3 glue for the Python wheel. Nothing here is callable from Rust, so it is
/// hidden from the rustdoc index.
#[cfg(feature = "python")]
#[doc(hidden)]
pub mod python;
pub mod structure;
pub mod summarizer;
pub mod tables;
pub mod text;

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Whether the boolean environment switch `name` is on: `1` or `true`, in any
/// case, surrounding whitespace ignored. Unset or anything else is off.
///
/// The CLI's `--plain`, `--no-structure` and `--no-llm` travel this way rather
/// than as arguments, because worker subprocesses inherit the environment.
pub(crate) fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|v| {
        let v = v.trim();
        v == "1" || v.eq_ignore_ascii_case("true")
    })
}

// Generated by build.rs: `EMBEDDED_PDFIUM: Option<&[u8]>` — the vendored
// libpdfium.so bytes when built with the (default) `embed-pdfium` feature on a
// matching target, else None.
include!(concat!(env!("OUT_DIR"), "/embedded_pdfium.rs"));

/// Resolve a path to a **working** native PDFium shared library, auto-detecting
/// one if not explicitly configured. Result is cached for the process.
///
/// Resolution order:
/// 1. `PDFIUM_LIB_PATH` env var — used verbatim (explicit override; may point at
///    any `libpdfium.so`/`.dylib`/`pdfium.dll`).
/// 2. Auto-discovery: every `pypdfium2_raw/libpdfium.so` shipped across the
///    machine's Python environments (active virtualenv/conda prefix, `~/anaconda3`,
///    `~/miniconda3`, `~/.local`, system `site-packages`, …). Each candidate is
///    **test-bound** and the newest one that actually loads is chosen — important
///    because older PDFium builds lack symbols pdfium-render 0.8 requires and
///    fail to bind.
/// 3. Bare platform name (`libpdfium.so`), letting the system loader search
///    `LD_LIBRARY_PATH` / ldconfig.
/// 4. Embedded library — with the default `embed-pdfium` feature, a known-good
///    libpdfium.so is baked into the binary; it is extracted to a cache dir and
///    bound as a last resort so the binary runs with zero external setup.
pub fn pdfium_lib_path() -> String {
    static RESOLVED: OnceLock<String> = OnceLock::new();
    RESOLVED.get_or_init(resolve_pdfium_lib).clone()
}

/// One place a working libpdfium might come from.
enum Source {
    /// A `pypdfium2_raw/libpdfium.so` discovered on this machine.
    Discovered(PathBuf),
    /// The library embedded in this binary, extracted on demand.
    Embedded,
}

fn resolve_pdfium_lib() -> String {
    // 1. Explicit override, trusted verbatim.
    if let Ok(p) = std::env::var("PDFIUM_LIB_PATH") {
        if !p.is_empty() {
            return p;
        }
    }

    // 2. Rank every source by PDFium build number, newest first, and take the
    //    first that binds.
    //
    //    The embedded library is ranked here rather than kept as a last resort.
    //    As a last resort it was shadowed by *any* bindable pypdfium2 on the host:
    //    on the development box that meant build 6899 won over the vendored 7920,
    //    so parse output depended on host state.
    let mut discovered = discover_pdfium_candidates();
    discovered.sort();
    discovered.dedup();
    let mut sources: Vec<(i64, Source)> = discovered
        .into_iter()
        .map(|p| (pdfium_build_number(&p), Source::Discovered(p)))
        .collect();
    if EMBEDDED_PDFIUM.is_some() {
        sources.push((EMBEDDED_PDFIUM_BUILD.unwrap_or(-1), Source::Embedded));
    }
    // Ties go to the embedded copy: it is the one this crate was validated
    // against. `sort_by_key` is stable, so ranking embedded-first before the
    // descending build sort is enough.
    sources.sort_by_key(|(_, s)| !matches!(s, Source::Embedded));
    sources.sort_by_key(|(build, _)| std::cmp::Reverse(*build));

    let mut failures: Vec<String> = Vec::new();
    let mut newest: Option<String> = None;
    for (build, source) in &sources {
        let path = match source {
            Source::Discovered(p) => p.to_string_lossy().into_owned(),
            Source::Embedded => match extract_embedded_pdfium() {
                Some(p) => p.to_string_lossy().into_owned(),
                None => {
                    failures.push("embedded: could not be extracted (see above)".to_string());
                    continue;
                }
            },
        };
        newest.get_or_insert_with(|| path.clone());
        // Keep the actual error. Discarding it made a missing symbol (an old
        // PDFium build) and a `noexec` mount indistinguishable to the user.
        match pdfium_render::prelude::Pdfium::bind_to_library(&path) {
            Ok(_) => return path,
            Err(e) => failures.push(format!("{path} (build {build}): {e:?}")),
        }
    }

    // 3. System loader (an installed library on LD_LIBRARY_PATH / DYLD_LIBRARY_PATH / PATH).
    let sys_name = pdfium_lib_filename();
    match pdfium_render::prelude::Pdfium::bind_to_library(sys_name) {
        Ok(_) => return sys_name.to_string(),
        Err(e) => failures.push(format!("{sys_name} (system loader): {e:?}")),
    }

    // Nothing bound. Report every attempt: the caller is about to fail with a bind
    // error naming a single file that was already proven not to work, and without
    // this the reason for each rejection was thrown away.
    eprintln!("[!] no working libpdfium found. Tried:");
    for f in &failures {
        eprintln!("      - {f}");
    }
    eprintln!("    Set PDFIUM_LIB_PATH to a {sys_name}, or `pip install pypdfium2`.");
    newest.unwrap_or_else(|| sys_name.to_string())
}

/// Write the embedded libpdfium bytes (if any) to a per-user cache path and
/// return it. `None` when nothing is embedded, or when the cache location cannot
/// be trusted.
///
/// # Why this is careful
///
/// Whatever path this returns is `dlopen`ed, i.e. executed. The previous version
/// derived a **fixed, predictable** name under `std::env::temp_dir()` whenever
/// `HOME` and `XDG_CACHE_HOME` were both unset (systemd units, containers),
/// validated an existing file by **length alone**, and wrote through `fs::write`,
/// which follows symlinks. On a shared host that let any other local user
/// pre-create a right-length file at that path — or plant a symlink at the temp
/// name — and have it loaded as code by this process.
///
/// Hence: the directory must be owned by us and writable only by us, an existing
/// file is trusted only when its **sha256** matches the embedded bytes, and the
/// staging file is created with `O_EXCL` so no existing path is ever written
/// through.
fn extract_embedded_pdfium() -> Option<PathBuf> {
    let bytes = EMBEDDED_PDFIUM?;
    let dir = trusted_cache_dir()?;

    // The length still names the file (cheap, and distinguishes builds); sha256
    // is what decides whether to trust it.
    let dest = dir.join(format!(
        "{}.{}.{}",
        pdfium_lib_filename()
            .trim_end_matches(".so")
            .trim_end_matches(".dylib")
            .trim_end_matches(".dll"),
        bytes.len(),
        if cfg!(target_os = "macos") {
            "dylib"
        } else if cfg!(target_os = "windows") {
            "dll"
        } else {
            "so"
        }
    ));
    if file_is_exactly(&dest, bytes) {
        return Some(dest);
    }

    let tmp = dir.join(format!(
        "libpdfium.{}.{}.tmp",
        bytes.len(),
        std::process::id()
    ));
    // Only we can create in `dir` (checked above), so a leftover here is our own
    // from a killed run; removing it is what makes the O_EXCL create retryable.
    std::fs::remove_file(&tmp).ok();
    if let Err(e) = write_new_file(&tmp, bytes) {
        eprintln!(
            "[!] could not stage embedded libpdfium at {}: {e}",
            tmp.display()
        );
        return None;
    }
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        eprintln!(
            "[!] could not publish embedded libpdfium to {}: {e}",
            dest.display()
        );
        std::fs::remove_file(&tmp).ok();
        return None;
    }
    Some(dest)
}

/// A cache directory this process owns and only this process's user can write, or
/// `None` with an explanation on stderr.
///
/// Under `XDG_CACHE_HOME`/`HOME` the directory is private by construction. The
/// fallback to `std::env::temp_dir()` is the shared, dangerous one, so there the
/// name also carries the uid — and in both cases the ownership and permission
/// check below is what actually makes it safe.
fn trusted_cache_dir() -> Option<PathBuf> {
    let (base, shared) = std::env::var("XDG_CACHE_HOME")
        .ok()
        .filter(|p| !p.is_empty())
        .map(|p| (PathBuf::from(p), false))
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|h| !h.is_empty())
                .map(|h| (Path::new(&h).join(".cache"), false))
        })
        .unwrap_or_else(|| (std::env::temp_dir(), true));

    let uid = process_uid();
    if shared && uid.is_none() {
        eprintln!(
            "[!] refusing to extract embedded libpdfium into the shared {} \
             (cannot determine this process's uid to verify ownership). \
             Set HOME, XDG_CACHE_HOME, or PDFIUM_LIB_PATH.",
            base.display()
        );
        return None;
    }
    let dir = match (shared, uid) {
        (true, Some(u)) => base.join(format!("pdf4rag.{u}")),
        _ => base.join("pdf4rag"),
    };

    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!(
            "[!] could not create the libpdfium cache dir {}: {e}. \
             Set PDFIUM_LIB_PATH to a libpdfium.so instead.",
            dir.display()
        );
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        // Tighten first, then verify. A directory we own but that is loosely
        // permissioned (an older version of this code created it 0755) is
        // *repaired*; one owned by somebody else fails the chmod with EPERM and
        // is then caught by the ownership check, which is the case that matters.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok();
        let meta = match std::fs::symlink_metadata(&dir) {
            Ok(m) => m,
            Err(e) => {
                eprintln!(
                    "[!] cannot stat the libpdfium cache dir {}: {e}",
                    dir.display()
                );
                return None;
            }
        };
        if !dir_is_private(meta.file_type().is_dir(), meta.uid(), meta.mode(), uid) {
            eprintln!(
                "[!] refusing to load an embedded libpdfium from {}: \
                 it must be a directory owned by this user and writable only by them \
                 (owner uid {}, mode {:o}). Set PDFIUM_LIB_PATH instead.",
                dir.display(),
                meta.uid(),
                meta.mode() & 0o7777
            );
            return None;
        }
    }
    Some(dir)
}

/// Whether a cache directory can be trusted to hold a library this process will
/// `dlopen`: it must be a directory, owned by us, and writable by nobody else.
///
/// Split out from the `stat` so the policy is testable without needing a
/// second uid or root. `our_uid` is `None` when it could not be determined, in
/// which case ownership cannot be checked and only the mode is enforced —
/// [`trusted_cache_dir`] already refuses the *shared* temp location outright in
/// that case, so this only relaxes the private `HOME`-derived path.
#[cfg(any(unix, test))]
fn dir_is_private(is_dir: bool, owner_uid: u32, mode: u32, our_uid: Option<u32>) -> bool {
    // Group- or other-writable means someone else can swap the library.
    is_dir && mode & 0o022 == 0 && our_uid.is_none_or(|u| owner_uid == u)
}

/// This process's real uid, without pulling in `libc` or `unsafe`.
/// Uses `/proc/self` on Linux and falls back to `id -u` on other Unix targets.
fn process_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::metadata("/proc/self") {
            return Some(meta.uid());
        }
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .and_then(|s| s.trim().parse::<u32>().ok())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

/// Whether `path` already holds exactly `bytes`.
///
/// sha256, not length: length cannot tell a different build — or a file planted
/// by someone else — from the real one, and there is no other invalidation path,
/// so a wrong file here would be `dlopen`ed on every run forever. `symlink_metadata`
/// rather than `metadata`, so a symlink is rejected instead of followed.
fn file_is_exactly(path: &Path, bytes: &[u8]) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.file_type().is_file() || meta.len() as usize != bytes.len() {
        return false;
    }
    let Ok(on_disk) = std::fs::read(path) else {
        return false;
    };
    Sha256::digest(&on_disk) == Sha256::digest(bytes)
}

/// Create `path` fresh (`O_EXCL`, mode 0600) and write `bytes`, syncing before
/// return. Fails if the path exists, so a symlink or a planted file there is
/// never written through.
fn write_new_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(bytes)?;
    // The sha256 check would catch a torn file anyway; syncing means a crash
    // costs a re-extract rather than a confusing bind failure.
    f.sync_all()
}

/// Read the PDFium build number from the `version.json` pypdfium2 ships beside
/// the `.so`; returns -1 when unavailable (sorts such candidates last).
fn pdfium_build_number(so: &Path) -> i64 {
    let vj = so.with_file_name("version.json");
    if let Ok(txt) = std::fs::read_to_string(vj) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
            if let Some(b) = v.get("build").and_then(serde_json::Value::as_i64) {
                return b;
            }
        }
    }
    -1
}

/// Expected native PDFium shared-library filename for the current OS.
const fn pdfium_lib_filename() -> &'static str {
    if cfg!(target_os = "macos") {
        "libpdfium.dylib"
    } else if cfg!(target_os = "windows") {
        "pdfium.dll"
    } else {
        "libpdfium.so"
    }
}

/// Collect existing `pypdfium2_raw` PDFium libraries from Python environments
/// on this machine, without deep filesystem walks or extra crates.
fn discover_pdfium_candidates() -> Vec<PathBuf> {
    let mut prefixes: Vec<PathBuf> = Vec::new();

    // Active virtualenv / conda environment take priority.
    for var in ["VIRTUAL_ENV", "CONDA_PREFIX"] {
        if let Ok(p) = std::env::var(var) {
            if !p.is_empty() {
                prefixes.push(PathBuf::from(p));
            }
        }
    }

    // Common per-user Python install roots (and their `envs/*`).
    let home_dir = std::env::var("HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("USERPROFILE").ok().filter(|s| !s.is_empty()));
    if let Some(home) = home_dir {
        for base in [
            "anaconda3",
            "miniconda3",
            "miniforge3",
            "mambaforge",
            ".local",
        ] {
            let root = Path::new(&home).join(base);
            prefixes.push(root.clone());
            if let Ok(rd) = std::fs::read_dir(root.join("envs")) {
                for e in rd.flatten() {
                    prefixes.push(e.path());
                }
            }
        }
    }

    // System locations.
    for base in ["/usr", "/usr/local", "/opt/homebrew"] {
        prefixes.push(PathBuf::from(base));
    }

    let lib_name = pdfium_lib_filename();
    let mut out: Vec<PathBuf> = Vec::new();
    for prefix in prefixes {
        for sp in python_site_packages(&prefix) {
            let cand = sp.join("pypdfium2_raw").join(lib_name);
            if cand.is_file() {
                out.push(cand);
            }
        }
    }
    out
}

/// Return `<prefix>/lib{,64}/python*/{site,dist}-packages` (and `<prefix>/Lib/site-packages`) directories that exist.
fn python_site_packages(prefix: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for libdir in ["lib", "lib64", "Lib"] {
        let lib = prefix.join(libdir);
        if let Ok(rd) = std::fs::read_dir(&lib) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with("python") {
                    for pkg_dir in ["site-packages", "dist-packages"] {
                        let sp = e.path().join(pkg_dir);
                        if sp.is_dir() {
                            out.push(sp);
                        }
                    }
                }
            }
        }
        // Windows (`Lib/site-packages`) and some layouts put site-packages directly under lib/.
        let direct = lib.join("site-packages");
        if direct.is_dir() {
            out.push(direct);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_flag_accepts_one_and_true_only() {
        // A name no other test touches: tests share the process environment.
        const VAR: &str = "PDF4RAG_TEST_ENV_FLAG";
        for (value, on) in [
            ("1", true),
            ("true", true),
            (" TRUE ", true),
            ("True", true),
            ("0", false),
            ("yes", false),
            ("", false),
        ] {
            std::env::set_var(VAR, value);
            assert_eq!(env_flag(VAR), on, "{value:?}");
        }
        std::env::remove_var(VAR);
        assert!(!env_flag(VAR), "unset is off");
    }

    /// The library this returns is `dlopen`ed, so the ownership and permission
    /// policy is a security boundary, not a nicety.
    #[test]
    fn test_dir_is_private_policy() {
        let us = Some(1000u32);
        assert!(dir_is_private(true, 1000, 0o40700, us), "our own 0700 dir");
        assert!(
            dir_is_private(true, 1000, 0o40755, us),
            "0755 is not writable by others"
        );
        assert!(
            !dir_is_private(true, 1000, 0o40777, us),
            "world-writable: anyone can swap the library"
        );
        assert!(
            !dir_is_private(true, 1000, 0o40770, us),
            "group-writable: the group can swap the library"
        );
        assert!(
            !dir_is_private(true, 0, 0o40700, us),
            "owned by another uid, however tight the mode"
        );
        assert!(!dir_is_private(false, 1000, 0o40700, us), "not a directory");
        // Unknown uid: the mode still has to hold. (The shared temp location is
        // refused outright before reaching here -- see `trusted_cache_dir`.)
        assert!(dir_is_private(true, 0, 0o40755, None));
        assert!(!dir_is_private(true, 0, 0o40777, None));
    }

    /// A wrong file of the right length was the previous validation's blind spot:
    /// length alone could not tell it from the real library, and there was no
    /// invalidation path, so it would have been loaded on every run forever.
    #[test]
    fn test_file_is_exactly_rejects_same_length_impostor() {
        let dir = std::env::temp_dir().join(format!("rpp_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let real = b"the real library bytes";
        let path = dir.join("lib.so");

        assert!(!file_is_exactly(&path, real), "absent file must not match");

        write_new_file(&path, real).expect("write");
        assert!(file_is_exactly(&path, real), "exact bytes must match");

        // Same length, different content.
        std::fs::write(&path, b"AN IMPOSTOR, SAME LEN!").expect("overwrite");
        assert_eq!(
            std::fs::metadata(&path).expect("stat").len() as usize,
            real.len()
        );
        assert!(
            !file_is_exactly(&path, real),
            "same-length impostor must be rejected"
        );

        // O_EXCL: an existing path is never written through.
        assert!(
            write_new_file(&path, real).is_err(),
            "write_new_file must refuse an existing path"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn pdfium_lib_filename_matches_platform() {
        let name = pdfium_lib_filename();
        if cfg!(target_os = "macos") {
            assert_eq!(name, "libpdfium.dylib");
        } else if cfg!(target_os = "windows") {
            assert_eq!(name, "pdfium.dll");
        } else {
            assert_eq!(name, "libpdfium.so");
        }
    }
}
