# Contributing

## Getting a working checkout

```bash
git clone <repo> && cd guttersnipe
cargo build --release
cargo test --release
```

That is the whole setup. The default build embeds a known-good `libpdfium.so` from
`vendor/`, so there is no system package to install and no network needed after
the clone. See `vendor/README.md` if you'd rather use your own PDFium, and
`src/lib.rs::pdfium_lib_path` for how one is found at run time.

**Always build `--release`.** A bare `cargo build` produces a second ~2.5 GB
`target/debug` tree, and the parser is slow enough unoptimized that the
integration tests get tedious.

For the Python side:

```bash
./scripts/build_wheel.sh
pip install target/wheels/guttersnipe-*.whl
```

## Before opening a pull request

```bash
cargo fmt
cargo clippy --all-targets --all-features -- -D warnings
cargo clippy --all-targets -- -D warnings     # default features: code only the
                                              # `python` feature uses is dead here
cargo test --release --all-targets
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
python3 -m pytest tests/                      # needs the wheel installed
cargo build --release --no-default-features   # the non-embedded path still builds
```

CI runs exactly these. All of it should pass on a fresh clone with no API keys and
no network. The lints themselves live in `Cargo.toml`'s `[lints]` table: clippy's
defaults plus a few pedantic lints that catch real non-idioms. The pedantic group as a
whole is deliberately off; in coordinate code it is mostly cast-precision noise.

### Changes that should not change the output

Most of the parser has no oracle but its own previous output, so a refactor proves
itself by producing the same bytes. `scripts/golden_diff.sh` runs the release binary
over the public corpus with the LLM off, in each code path (`-w 1` in-process, `-w 4`
worker pool, `--plain`), and keeps the Markdown plus a sha256 of every figure crop:

```bash
git stash && scripts/golden_diff.sh /tmp/before && git stash pop
scripts/golden_diff.sh /tmp/after
diff -r /tmp/before /tmp/after        # empty = byte-identical
```

It never exercises the LLM paths (worker threads, OCR fallback, figure summaries).
For those, point `LLM_BASE_URL` at a local stub that answers
`/v1/chat/completions` deterministically, with a fresh `IMG_SUMMARY_CACHE_DIR` per
run; `census_income_report_p60-279.pdf` has a page that takes the OCR fallback.

## Things that will get a PR sent back

**Confidential material.** This parser was tuned against regulatory documents that
are not public, and no identifier from them may enter the repository — no client
or sponsor name, no study code, no product name, no filename. CI greps for the
known ones and fails. When you record a measurement, name the document's *class*
and give the geometry, the way the existing comments do:

```rust
/// Measured on corpus doc A (12pt body, US Letter): body lines sit at 1.0x,
/// paragraph gaps at 1.76x.
```

`docs/DESIGN.md` has the doc A–D key. Public sources may be cited normally by
author and year.

**A PDF added anywhere except `benchmark/public_corpus/`.** `.gitignore` denies
`*.pdf` by default and allow-lists only that directory. If you add a corpus
document, it must be redistributable and it must get an entry in
`benchmark/public_corpus/manifest.json` recording its source URL.

**Deleting a measurement.** The comments recording *what a threshold was measured
against* are the most valuable thing in this codebase. A constant like `1.45` or
`0.85` looks arbitrary and is not; anyone "cleaning up" such a value without
knowing what it was measured against will regress behaviour that no unit test on
synthetic input catches. If you change a threshold, replace the measurement with
your own.

**A test that skips instead of failing.** A fixture that ships in this repository
is always present, so a missing one is a broken checkout and must fail loudly.
`@pytest.mark.skipif(not SAMPLE.is_file())` once made this suite report green on
every machine but one while testing nothing. The single exception is
`PRIVATE_FIXTURE_DIR`, which is an explicit, named, documented opt-in.

## Conventions

- **Files under 500 lines.** Where a module's tests would break that, they live in
  a sibling `*_tests.rs` pulled in with `#[path]` so they still compile as
  `module::tests` and can reach private items — which a test in `tests/` cannot.
- **`src/` is flat, deliberately.** The module graph is an acyclic mesh, not a
  tree; there is nothing to nest. See the pipeline diagram at the top of
  `src/lib.rs`.
- **Diagnostics go to stderr, prefixed** (`[*]`, `[!]`). stdout is reserved: the
  persistent worker protocol uses it for completion lines.
- **Every non-trivial branch leaves a runnable check behind.** Prefer a unit test
  in the module's `*_tests.rs`; reach for `tests/` only when you need the real
  binary end to end.

## Architecture

`docs/DESIGN.md` is a from-scratch reproduction specification — contract, then
algorithm, then the measurements behind each threshold. Read the section for the
module you're touching. `docs/COMPARISON.md` has the benchmark results and an
honest account of where this parser is weaker than the alternatives.
