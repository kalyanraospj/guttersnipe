# `vendor/libpdfium.so`

A prebuilt PDFium shared library, committed deliberately.

|          |                                                                    |
|----------|--------------------------------------------------------------------|
| Build    | **7920** (`version.json`)                                          |
| Target   | `x86_64-unknown-linux-gnu`                                         |
| Size     | 7,649,168 bytes                                                    |
| sha256   | `687dce861f959c7097d47c5864509d51a926a71b38322596a8ee3e7a99c6b96e` |
| Upstream | <https://github.com/bblanchon/pdfium-binaries>                     |
| PDFium   | <https://pdfium.googlesource.com/pdfium/>                          |
| License  | 3-Clause BSD — reproduced in full in `../NOTICE`                   |

Verify at any time:

```bash
cd vendor && sha256sum -c libpdfium.so.sha256
```

## Why a binary is in the tree

`build.rs` embeds these bytes into the compiled artifact via `include_bytes!`
under the default `embed-pdfium` feature, and `lib.rs::extract_embedded_pdfium`
writes them to `~/.cache/` on first use and `dlopen`s them. That is what makes a
`cargo build --release` produce a binary needing no `pip`, no system package and
no network.

The alternative — having `build.rs` download the library at build time — is
worse, not better. It would put a network fetch inside a build script that then
embeds the result as executable code: the exact shape of a supply-chain attack,
and unverifiable at review time. It would also break offline builds, sandboxed
and air-gapped CI, and `cargo vendor`.

So the bytes are in the tree where they can be reviewed, hashed and pinned, and
the network fetch lives in a script you run deliberately (below).

Don't want it? `cargo build --release --no-default-features` omits it and relies
on a discovered or system `libpdfium.so` instead. `lib.rs::pdfium_lib_path`
documents the full resolution order, and `PDFIUM_LIB_PATH` overrides everything.

## Updating

1. Download a matching `x86_64-unknown-linux-gnu` archive from
   <https://github.com/bblanchon/pdfium-binaries/releases>.
2. Replace `vendor/libpdfium.so` and update `vendor/version.json` with the new
   build number.
3. Recompute the checksum (`sha256sum libpdfium.so > libpdfium.so.sha256`) and
   update the sha256/build references in `../NOTICE` and this file.
4. Rebuild and run `cargo test --release --lib` and `pytest -v tests/test_python_api.py`.
   PDFium's rasterizer output is not bit-stable across builds, so review any
   visual/text diffs carefully.

## Minimum build number

`pdfium-render` 0.8 calls `FPDF_StructElement_Attr_GetValue`, which older PDFium
builds do not export — binding to one fails at run time with `undefined symbol`.
Build 6462 is too old; 6899 and 7920 are fine. This is why
`discover_pdfium_candidates` test-binds every candidate it finds and picks the
newest that actually loads, rather than trusting the first path on disk.
