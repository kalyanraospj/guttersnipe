//! Build script: optionally embed a known-good `libpdfium.so` into the binary
//! so it runs fully self-contained — no `pip install pypdfium2`, no external
//! file, no network. Enabled by the default `embed-pdfium` feature and only when
//! building for the target the vendored library matches (x86_64 Linux).
//!
//! It generates `$OUT_DIR/embedded_pdfium.rs` defining:
//!   pub(crate) static EMBEDDED_PDFIUM: Option<&[u8]> = Some(include_bytes!("…")) | None;
//!   pub(crate) static EMBEDDED_PDFIUM_BUILD: Option<i64> = Some(7920) | None;
//! which `lib.rs` includes. The build number lets `pdfium_lib_path` rank the
//! embedded library against the ones it discovers on the host, instead of always
//! treating it as a last resort.

use std::path::Path;

fn main() {
    let out_dir = std::env::var("OUT_DIR").unwrap();
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dest = Path::new(&out_dir).join("embedded_pdfium.rs");

    let feature_on = std::env::var("CARGO_FEATURE_EMBED_PDFIUM").is_ok();
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    let vendor = Path::new(&manifest_dir).join("vendor");
    let vendored = vendor.join("libpdfium.so");
    let version_json = vendor.join("version.json");
    println!("cargo:rerun-if-changed=vendor/libpdfium.so");
    println!("cargo:rerun-if-changed=vendor/version.json");
    println!("cargo:rerun-if-changed=build.rs");

    // Only embed the vendored .so when the feature is on, the target matches the
    // vendored ELF (x86_64 Linux), and the file is actually present.
    let target_ok = target_os == "linux" && target_arch == "x86_64";
    let embed = feature_on && target_ok && vendored.is_file();

    // Silence was the wrong default here: `setup.sh` creates `vendor/libpdfium.so`
    // as a symlink into a site-packages directory, so deleting that environment
    // turns it into a dangling symlink, `is_file()` goes false, and the build
    // quietly produced a binary that still advertises itself as self-contained and
    // only fails at runtime with an opaque bind error.
    if feature_on && target_ok && !vendored.is_file() {
        println!(
            "cargo::warning=embed-pdfium is enabled but {} is missing or a dangling \
             symlink; building WITHOUT an embedded libpdfium. The binary will need \
             pypdfium2 on the host or PDFIUM_LIB_PATH set.",
            vendored.display()
        );
    }

    let build_number = if embed {
        read_build_number(&version_json)
    } else {
        None
    };

    // `pub(crate)`: these are lib.rs's implementation details, not crate API.
    let library = if embed {
        // include_bytes! path must be absolute/valid from the generated file.
        format!(
            "pub(crate) static EMBEDDED_PDFIUM: Option<&[u8]> = Some(include_bytes!(r\"{}\"));\n",
            vendored.display()
        )
    } else {
        "pub(crate) static EMBEDDED_PDFIUM: Option<&[u8]> = None;\n".to_string()
    };
    let build = match build_number {
        Some(b) => format!("pub(crate) static EMBEDDED_PDFIUM_BUILD: Option<i64> = Some({b});\n"),
        None => "pub(crate) static EMBEDDED_PDFIUM_BUILD: Option<i64> = None;\n".to_string(),
    };
    let body = format!("{library}{build}");

    // Compare before writing. `lib.rs` `include!`s this file, so it is a rustc
    // dep-info input: rewriting it unconditionally gave it a fresh mtime on every
    // build, marking the lib dirty and paying the full `codegen-units = 1` +
    // thin-LTO rebuild (measured at 2m47 in Cargo.toml) for a no-op.
    let unchanged = std::fs::read_to_string(&dest).is_ok_and(|old| old == body);
    if !unchanged {
        std::fs::write(&dest, body).expect("write embedded_pdfium.rs");
    }
}

/// Pull `"build": N` out of pypdfium2's `version.json`, without a build-dependency
/// on a JSON parser for one integer.
fn read_build_number(version_json: &Path) -> Option<i64> {
    let txt = std::fs::read_to_string(version_json).ok()?;
    let after = txt.split("\"build\"").nth(1)?;
    let digits: String = after
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}
