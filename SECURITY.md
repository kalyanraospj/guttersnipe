# Security Policy

## Supported Versions

| Version | Supported |
| ------- | --------- |
| `0.1.x` | Yes       |

## Reporting a Vulnerability

Because `guttersnipe` parses untrusted PDF documents (via native PDFium) and can
optionally call external OpenAI-compatible vision endpoints, please **do not**
report security vulnerabilities in public GitHub issues.

Instead, report vulnerabilities privately via **GitHub Private Vulnerability
Reporting** on the repository's **Security** tab (`Security` → `Advisories` →
`Report a vulnerability`).

Please include:
- A concise description of the issue and its impact (crash, traversal, secret exposure, etc.).
- Affected version/commit, OS, architecture, and PDFium build number if relevant.
- Minimal steps or a sanitized synthetic PDF reproducing the issue.

You can expect an initial acknowledgement within **7 days** and a status update
once the issue is triaged.

## Scope & Dependencies

- **Vendored PDFium (`vendor/libpdfium.so`):** Tracks upstream
  [`bblanchon/pdfium-binaries`](https://github.com/bblanchon/pdfium-binaries)
  with SHA-256 verification in `vendor/libpdfium.so.sha256`. Updates are
  checked periodically and prioritized when upstream PDFium publishes security
  advisories.
- **API Keys:** Prefer passing `LLM_API_KEY` / `OPENAI_API_KEY` via environment
  variables rather than CLI `-k` / `--api-key` flags (which appear in process
  listings).
