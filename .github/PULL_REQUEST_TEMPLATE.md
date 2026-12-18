## Summary

Describe what changed and why.

## Verification Checklist

- [ ] `cargo fmt -- --check`
- [ ] `cargo clippy --all-targets -- -D warnings`
- [ ] `cargo test --release --lib`
- [ ] `cargo build --release --no-default-features`
- [ ] `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`
- [ ] `pytest tests/test_python_api.py` (if Python bindings or parsing behavior changed)
- [ ] `pytest benchmark/test_scoring.py` (if `benchmark/` changed)
- [ ] No confidential documents, client identifiers, or API keys added
