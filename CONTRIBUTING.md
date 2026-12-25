# Contributing

Thank you for contributing to `pdf4rag`!

## Getting a Working Checkout

```bash
git clone https://github.com/kalyanraospj/pdf4rag.git
cd pdf4rag
cargo build --release
cargo test --release --lib
```

**Platform note on `libpdfium`:**
- **Linux `x86_64`:** The default `embed-pdfium` build embeds `vendor/libpdfium.so`
  (build 7920), so no system package or network access is needed after cloning.
- **macOS, Windows, and Linux `aarch64`:** Install `pypdfium2` (`pip install pypdfium2`)
  in an active Python/virtual environment for auto-discovery, or set
  `PDFIUM_LIB_PATH=/path/to/libpdfium.dylib` (`.dll` / `.so`). See
  [`vendor/README.md`](vendor/README.md) for details.

**Prefer `--release` for benchmarks and large PDFs.** An unoptimized debug build
is considerably slower on complex layouts and multi-page documents.

For the Python bindings:

```bash
./scripts/build_wheel.sh
pip install target/wheels/pdf4rag-*.whl
```

## Before Opening a Pull Request

```bash
cargo fmt -- --check
cargo clippy --all-targets -- -D warnings
cargo test --release --lib
cargo build --release --no-default-features
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
cargo package --no-verify --allow-dirty
pytest -v tests/test_python_api.py      # requires the wheel + reportlab + pytest
pytest -v benchmark/test_scoring.py     # if touching benchmark/
```

`.github/workflows/ci-wheels.yml` runs these checks plus MSRV `1.88` verification,
`rustsec/audit-check`, `docker build`, and multi-OS `abi3` wheel builds.
All local checks except `rustsec/audit-check` (which fetches the advisory DB)
should pass offline with no API keys. The lints live in `Cargo.toml`'s
`[lints]` table (`unsafe_code = "deny"`, `missing_docs = "warn"`, and targeted
pedantic clippy lints).

## Things That Will Get a PR Sent Back

- **Confidential material or real keys.** Never commit non-public PDFs, client
  identifiers, or API keys. `.gitignore` denies `*.pdf` and local `.env` /
  `/env*.txt` files by default. When recording geometry measurements in code
  comments, describe the document *class* (e.g., "12pt body, US Letter").
- **Deleting empirical measurements.** Comments explaining *why* a threshold was
  chosen (e.g., `1.45` or `0.85`) preserve behavior that synthetic unit tests
  alone do not catch. If you change a threshold, replace the measurement note
  with your own.
- **Tests that silently skip instead of failing.** Every fixture a test relies
  on should be generated dynamically (see `tests/test_python_api.py`) or live in
  the test itself.

## Conventions

- **`src/` is flat, deliberately.** The pipeline flows in one direction — see
  the diagram at the top of `src/lib.rs` and `README.md`.
- **Sibling test files.** Larger unit-test modules live in sibling `*_tests.rs`
  files pulled in with `#[path]` so they remain inside `module::tests` and can
  access private items.
- **Diagnostics go to stderr (`[*]`, `[!]`).** `stdout` is reserved: the
  persistent and batch worker protocols use `stdout` for completion lines.
- **Security & conduct.** Please review [`SECURITY.md`](SECURITY.md) for
  vulnerability reporting and [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) for
  community expectations.

## Licensing of Contributions

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in `pdf4rag` by you, as defined in the Apache-2.0 license, shall be
dual-licensed under `MIT OR Apache-2.0`, without any additional terms or conditions.
