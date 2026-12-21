//! On-demand yellow-highlight PNG rendering for PDF source traceability.
//!
//! Opens the source PDF via PDFium only when a caller requests highlights,
//! renders only the page(s) covered by the requested [`HighlightSpan`]s, and
//! composites translucent multiply-blended yellow rectangles so underlying dark
//! text remains crisp and readable.

use crate::chunking::HighlightSpan;
use crate::error::Error;
use crate::pdf::PDF_POINTS_PER_INCH;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder, RgbaImage};
use pdfium_render::prelude::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Default render resolution for highlighted preview PNGs, in DPI.
pub const DEFAULT_HIGHLIGHT_DPI: u32 = 150;

/// Minimum allowed highlight render DPI.
pub const MIN_HIGHLIGHT_DPI: u32 = 36;

/// Maximum allowed highlight render DPI.
pub const MAX_HIGHLIGHT_DPI: u32 = 600;

/// Default highlight tint color (`#FFE600` at ~38% opacity).
pub const DEFAULT_HIGHLIGHT_COLOR: [u8; 4] = [255, 230, 0, 96];

/// Default padding around each highlighted line box, in PDF points.
pub const DEFAULT_HIGHLIGHT_PADDING_PT: f64 = 1.5;

/// Reference to the source PDF used for on-demand highlight rendering.
#[derive(Debug, Clone)]
pub enum PdfSource {
    /// Path to a PDF file on disk.
    Path(PathBuf),
    /// In-memory PDF bytes (e.g. from [`crate::parse_pdf_bytes`]).
    Bytes(Arc<[u8]>),
}

/// Visual options controlling yellow-highlight PNG rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct HighlightOptions {
    /// Render resolution in DPI (`36..=600`). Defaults to `150`.
    pub dpi: u32,
    /// Highlight fill color `[r, g, b, a]`. Defaults to `[255, 230, 0, 96]` (`#FFE600`).
    pub color: [u8; 4],
    /// Optional perimeter stroke color `[r, g, b, a]` drawn around each highlight box.
    pub border_color: Option<[u8; 4]>,
    /// Expansion added to all four edges of every highlight box, in PDF points.
    pub padding_pt: f64,
    /// When `true`, merge consecutive vertically adjacent boxes into one solid region.
    pub merge_adjacent_lines: bool,
    /// Optional margin in PDF points for cropping around highlighted spans instead of returning the full page.
    pub crop_margin_pt: Option<f64>,
}

impl Default for HighlightOptions {
    fn default() -> Self {
        Self {
            dpi: DEFAULT_HIGHLIGHT_DPI,
            color: DEFAULT_HIGHLIGHT_COLOR,
            border_color: None,
            padding_pt: DEFAULT_HIGHLIGHT_PADDING_PT,
            merge_adjacent_lines: false,
            crop_margin_pt: None,
        }
    }
}

impl HighlightOptions {
    /// Validate highlight rendering parameters.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidOption`] if `dpi`, `padding_pt`, or `crop_margin_pt` is out of range.
    pub fn validate(&self) -> Result<(), Error> {
        if !(MIN_HIGHLIGHT_DPI..=MAX_HIGHLIGHT_DPI).contains(&self.dpi) {
            return Err(Error::InvalidOption(format!(
                "highlight dpi must be between {MIN_HIGHLIGHT_DPI} and {MAX_HIGHLIGHT_DPI}, got {}",
                self.dpi
            )));
        }
        if !self.padding_pt.is_finite() || self.padding_pt < 0.0 || self.padding_pt > 72.0 {
            return Err(Error::InvalidOption(format!(
                "highlight padding_pt must be finite and in 0.0..=72.0, got {}",
                self.padding_pt
            )));
        }
        if let Some(margin) = self.crop_margin_pt {
            if !margin.is_finite() || margin < 0.0 {
                return Err(Error::InvalidOption(format!(
                    "highlight crop_margin_pt must be finite and >= 0.0, got {margin}"
                )));
            }
        }
        Ok(())
    }
}

/// One rendered PDF page with yellow highlight overlays encoded as PNG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightedPage {
    /// 1-based page number.
    pub page: usize,
    /// Rendered PNG width in pixels.
    pub width: u32,
    /// Rendered PNG height in pixels.
    pub height: u32,
    /// Encoded PNG bytes.
    pub png_bytes: Vec<u8>,
}

/// Parse a highlight color from `#RRGGBB`, `#RRGGBBAA`, `R,G,B`, or `R,G,B,A`.
///
/// # Errors
///
/// Returns [`Error::InvalidOption`] if the input cannot be parsed as a valid color.
pub fn parse_highlight_color(input: &str) -> Result<[u8; 4], Error> {
    let s = input.trim();
    if s.is_empty() {
        return Err(Error::InvalidOption(
            "highlight color cannot be empty".to_string(),
        ));
    }
    if let Some(hex) = s.strip_prefix('#') {
        let parse_byte = |idx: usize| -> Result<u8, Error> {
            u8::from_str_radix(&hex[idx..idx + 2], 16).map_err(|_| {
                Error::InvalidOption(format!("invalid hex highlight color: {input:?}"))
            })
        };
        return match hex.len() {
            6 => Ok([
                parse_byte(0)?,
                parse_byte(2)?,
                parse_byte(4)?,
                DEFAULT_HIGHLIGHT_COLOR[3],
            ]),
            8 => Ok([
                parse_byte(0)?,
                parse_byte(2)?,
                parse_byte(4)?,
                parse_byte(6)?,
            ]),
            _ => Err(Error::InvalidOption(format!(
                "hex highlight color must be #RRGGBB or #RRGGBBAA, got {input:?}"
            ))),
        };
    }
    let parts: Vec<&str> = s.split(',').map(str::trim).collect();
    if parts.len() != 3 && parts.len() != 4 {
        return Err(Error::InvalidOption(format!(
            "highlight color must be #RRGGBB, #RRGGBBAA, R,G,B, or R,G,B,A; got {input:?}"
        )));
    }
    let parse_u8 = |p: &str| -> Result<u8, Error> {
        p.parse::<u8>().map_err(|_| {
            Error::InvalidOption(format!("invalid color component {p:?} in {input:?}"))
        })
    };
    let r = parse_u8(parts[0])?;
    let g = parse_u8(parts[1])?;
    let b = parse_u8(parts[2])?;
    let a = if parts.len() == 4 {
        parse_u8(parts[3])?
    } else {
        DEFAULT_HIGHLIGHT_COLOR[3]
    };
    Ok([r, g, b, a])
}

/// Optionally merge consecutive vertically adjacent highlight boxes into taller bands.
fn merge_adjacent_line_rects(spans: &[&HighlightSpan]) -> Vec<[f64; 4]> {
    let mut rects: Vec<[f64; 4]> = spans.iter().map(|s| s.bbox).collect();
    if rects.len() < 2 {
        return rects;
    }
    rects.sort_by(|a, b| a[1].total_cmp(&b[1]).then_with(|| a[0].total_cmp(&b[0])));
    let mut merged: Vec<[f64; 4]> = Vec::with_capacity(rects.len());
    for r in rects {
        if let Some(last) = merged.last_mut() {
            let v_gap = r[1] - last[3];
            let x_overlap = r[2].min(last[2]) - r[0].max(last[0]);
            if v_gap <= 6.0 && v_gap >= -last[3] && x_overlap >= -8.0 {
                last[0] = last[0].min(r[0]);
                last[1] = last[1].min(r[1]);
                last[2] = last[2].max(r[2]);
                last[3] = last[3].max(r[3]);
                continue;
            }
        }
        merged.push(r);
    }
    merged
}

/// Convert a top-down PDF bounding box to clamped pixel coordinates `(x0, y0, x1, y1)`.
fn pdf_rect_to_px(
    bbox: [f64; 4],
    padding_pt: f64,
    scale: f64,
    img_w: u32,
    img_h: u32,
) -> Option<(u32, u32, u32, u32)> {
    if img_w == 0 || img_h == 0 || bbox.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let x0 = ((bbox[0] - padding_pt) * scale)
        .floor()
        .clamp(0.0, img_w as f64) as u32;
    let y0 = ((bbox[1] - padding_pt) * scale)
        .floor()
        .clamp(0.0, img_h as f64) as u32;
    let x1 = ((bbox[2] + padding_pt) * scale)
        .ceil()
        .clamp(0.0, img_w as f64) as u32;
    let y1 = ((bbox[3] + padding_pt) * scale)
        .ceil()
        .clamp(0.0, img_h as f64) as u32;
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1, y1))
}

/// Precompute a 256-entry multiply-blend lookup table for one RGB channel.
fn build_multiply_lut(hl: u8, alpha: f32) -> [u8; 256] {
    let hl_f = hl as f32;
    let inv_alpha = 1.0 - alpha;
    let mut lut = [0u8; 256];
    for (src, slot) in lut.iter_mut().enumerate() {
        let s = src as f32;
        let mul = (s * hl_f) / 255.0;
        *slot = (s * inv_alpha + mul * alpha).round().clamp(0.0, 255.0) as u8;
    }
    lut
}

/// Composite translucent multiply-blended highlights onto `img` in place.
///
/// Tracks already-tinted pixels using a mask sized only to the union bounding
/// box of `rects_px` (typically 10-30x smaller than the full page) and uses
/// precomputed 256-entry LUTs so the pixel loop executes zero float math.
pub fn apply_highlights_to_image(
    img: &mut RgbaImage,
    rects_px: &[(u32, u32, u32, u32)],
    opts: &HighlightOptions,
) {
    let img_w = img.width();
    let img_h = img.height();
    if img_w == 0 || img_h == 0 || rects_px.is_empty() {
        return;
    }
    let Some((ux0, uy0, ux1, uy1)) = rects_px
        .iter()
        .copied()
        .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
    else {
        return;
    };
    let ux0 = ux0.min(img_w);
    let uy0 = uy0.min(img_h);
    let ux1 = ux1.min(img_w);
    let uy1 = uy1.min(img_h);
    if ux1 <= ux0 || uy1 <= uy0 {
        return;
    }
    let mask_w = (ux1 - ux0) as usize;
    let mask_h = (uy1 - uy0) as usize;
    let mut visited = vec![false; mask_w.saturating_mul(mask_h)];

    let alpha = opts.color[3] as f32 / 255.0;
    let lut_r = build_multiply_lut(opts.color[0], alpha);
    let lut_g = build_multiply_lut(opts.color[1], alpha);
    let lut_b = build_multiply_lut(opts.color[2], alpha);

    for &(rx0, ry0, rx1, ry1) in rects_px {
        let x0 = rx0.min(img_w);
        let y0 = ry0.min(img_h);
        let x1 = rx1.min(img_w);
        let y1 = ry1.min(img_h);
        for y in y0..y1 {
            let mask_row = (y - uy0) as usize * mask_w;
            for x in x0..x1 {
                let idx = mask_row + (x - ux0) as usize;
                if visited[idx] {
                    continue;
                }
                visited[idx] = true;
                let px = img.get_pixel_mut(x, y);
                px[0] = lut_r[px[0] as usize];
                px[1] = lut_g[px[1] as usize];
                px[2] = lut_b[px[2] as usize];
                px[3] = 255;
            }
        }
    }

    if let Some(bc) = opts.border_color {
        let b_alpha = bc[3] as f32 / 255.0;
        let stroke = |img: &mut RgbaImage, x: u32, y: u32| {
            if x < img_w && y < img_h {
                let px = img.get_pixel_mut(x, y);
                for c in 0..3 {
                    let out = px[c] as f32 * (1.0 - b_alpha) + bc[c] as f32 * b_alpha;
                    px[c] = out.round().clamp(0.0, 255.0) as u8;
                }
                px[3] = 255;
            }
        };
        for &(rx0, ry0, rx1, ry1) in rects_px {
            let x0 = rx0.min(img_w.saturating_sub(1));
            let y0 = ry0.min(img_h.saturating_sub(1));
            let x1 = rx1.min(img_w).saturating_sub(1).max(x0);
            let y1 = ry1.min(img_h).saturating_sub(1).max(y0);
            for x in x0..=x1 {
                stroke(img, x, y0);
                stroke(img, x, y1);
            }
            for y in y0..=y1 {
                stroke(img, x0, y);
                stroke(img, x1, y);
            }
        }
    }
}

fn open_pdf_for_highlight<'a>(
    pdfium: &'a Pdfium,
    source: &'a PdfSource,
) -> Result<PdfDocument<'a>, Error> {
    if let PdfSource::Path(path) = source {
        if let Err(e) = std::fs::metadata(path) {
            return Err(Error::Input {
                path: path.clone(),
                source: e,
            });
        }
    }
    match source {
        PdfSource::Path(path) => pdfium
            .load_pdf_from_file(path, None)
            .map_err(|e| Error::Pdfium(format!("open pdf: {e:?}"))),
        PdfSource::Bytes(bytes) => pdfium
            .load_pdf_from_byte_slice(bytes, None)
            .map_err(|e| Error::Pdfium(format!("open pdf bytes: {e:?}"))),
    }
}

fn render_page_highlights(
    doc: &PdfDocument<'_>,
    has_form_data: bool,
    page_num: usize,
    page_spans: &[&HighlightSpan],
    opts: &HighlightOptions,
) -> Result<HighlightedPage, Error> {
    let total_pages = doc.pages().len() as usize;
    if page_num == 0 || page_num > total_pages {
        return Err(Error::InvalidOption(format!(
            "highlight page {page_num} exceeds document page count {total_pages}"
        )));
    }
    let scale = opts.dpi as f32 / PDF_POINTS_PER_INCH as f32;
    let scale_f64 = scale as f64;
    let page_index = (page_num - 1) as u16;
    let page = doc
        .pages()
        .get(page_index)
        .map_err(|e| Error::Pdfium(format!("load page {page_num}: {e:?}")))?;
    let page_w_px = (page.width().value as f64 * scale_f64).round().max(1.0) as u32;
    let page_h_px = (page.height().value as f64 * scale_f64).round().max(1.0) as u32;

    let rects_pt: Vec<[f64; 4]> = if opts.merge_adjacent_lines {
        merge_adjacent_line_rects(page_spans)
    } else {
        page_spans.iter().map(|s| s.bbox).collect()
    };
    let rects_px: Vec<(u32, u32, u32, u32)> = rects_pt
        .into_iter()
        .filter_map(|b| pdf_rect_to_px(b, opts.padding_pt, scale_f64, page_w_px, page_h_px))
        .collect();

    let crop_box = opts.crop_margin_pt.and_then(|margin_pt| {
        let union = rects_px
            .iter()
            .copied()
            .reduce(|a, b| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))?;
        let pad = (margin_pt * scale_f64).round().max(0.0) as u32;
        let cx0 = union.0.saturating_sub(pad);
        let cy0 = union.1.saturating_sub(pad);
        let cx1 = union.2.saturating_add(pad).min(page_w_px);
        let cy1 = union.3.saturating_add(pad).min(page_h_px);
        (cx1 > cx0 && cy1 > cy0).then_some((cx0, cy0, cx1, cy1))
    });

    let mut render_cfg = PdfRenderConfig::new().scale_page_by_factor(scale);
    if let (Some((cx0, cy0, cx1, cy1)), false) = (crop_box, has_form_data) {
        render_cfg = render_cfg.clip(
            cx0 as i32,
            cy0 as i32,
            cx1.min(page_w_px) as i32,
            cy1.min(page_h_px) as i32,
        );
    }

    let bitmap = page
        .render_with_config(&render_cfg)
        .map_err(|e| Error::Pdfium(format!("render page {page_num}: {e:?}")))?;
    let mut rgba = bitmap.as_image().to_rgba8();
    drop(bitmap);

    let clamped_rects: Vec<(u32, u32, u32, u32)> = rects_px
        .into_iter()
        .map(|(x0, y0, x1, y1)| {
            (
                x0.min(rgba.width()),
                y0.min(rgba.height()),
                x1.min(rgba.width()),
                y1.min(rgba.height()),
            )
        })
        .collect();
    apply_highlights_to_image(&mut rgba, &clamped_rects, opts);

    let output_img = if let Some((cx0, cy0, cx1, cy1)) = crop_box {
        let x0 = cx0.min(rgba.width().saturating_sub(1));
        let y0 = cy0.min(rgba.height().saturating_sub(1));
        let cw = cx1.min(rgba.width()).saturating_sub(x0).max(1);
        let ch = cy1.min(rgba.height()).saturating_sub(y0).max(1);
        image::imageops::crop_imm(&rgba, x0, y0, cw, ch).to_image()
    } else {
        rgba
    };

    let width = output_img.width();
    let height = output_img.height();
    let mut png_bytes = Vec::new();
    PngEncoder::new_with_quality(&mut png_bytes, CompressionType::Fast, FilterType::Sub)
        .write_image(output_img.as_raw(), width, height, ExtendedColorType::Rgba8)
        .map_err(|e| Error::Pdfium(format!("encode highlight png for page {page_num}: {e}")))?;

    Ok(HighlightedPage {
        page: page_num,
        width,
        height,
        png_bytes,
    })
}

/// Render only the page(s) referenced by `spans` with yellow highlight overlays.
///
/// # Errors
///
/// Returns [`Error::InvalidOption`] for invalid options or out-of-range page numbers,
/// [`Error::Input`] if a file-backed PDF path cannot be opened, or [`Error::Pdfium`]
/// if PDFium fails to bind, open, or render the document.
pub fn highlight_pdf(
    source: &PdfSource,
    spans: &[HighlightSpan],
    opts: &HighlightOptions,
) -> Result<Vec<HighlightedPage>, Error> {
    let batch = highlight_chunks(source, &[spans], opts)?;
    Ok(batch.into_iter().next().unwrap_or_default())
}

/// Render yellow-highlighted page PNGs for multiple chunks from a **single**
/// PDFium bind and document open.
///
/// # Errors
///
/// Same failure modes as [`highlight_pdf`].
pub fn highlight_chunks(
    source: &PdfSource,
    span_groups: &[&[HighlightSpan]],
    opts: &HighlightOptions,
) -> Result<Vec<Vec<HighlightedPage>>, Error> {
    opts.validate()?;
    if span_groups.is_empty() || span_groups.iter().all(|g| g.is_empty()) {
        return Ok(vec![Vec::new(); span_groups.len()]);
    }

    let bindings = Pdfium::bind_to_library(crate::pdfium_lib_path())
        .map_err(|e| Error::Pdfium(format!("bind libpdfium: {e:?}")))?;
    let pdfium = Pdfium::new(bindings);
    let doc = open_pdf_for_highlight(&pdfium, source)?;
    let has_form_data = doc.form().is_some();

    let mut out = Vec::with_capacity(span_groups.len());
    for spans in span_groups {
        if spans.is_empty() {
            out.push(Vec::new());
            continue;
        }
        let mut by_page: BTreeMap<usize, Vec<&HighlightSpan>> = BTreeMap::new();
        for sp in *spans {
            if sp.page == 0 {
                return Err(Error::InvalidOption(
                    "highlight span page numbers are 1-based and must be >= 1".to_string(),
                ));
            }
            by_page.entry(sp.page).or_default().push(sp);
        }
        let mut pages = Vec::with_capacity(by_page.len());
        for (page_num, page_spans) in by_page {
            pages.push(render_page_highlights(
                &doc,
                has_form_data,
                page_num,
                &page_spans,
                opts,
            )?);
        }
        out.push(pages);
    }
    Ok(out)
}

/// Sanitize a file prefix so saved highlight PNGs cannot traverse directories.
pub fn sanitize_prefix(prefix: &str) -> String {
    let cleaned: String = prefix
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if cleaned.is_empty() {
        "highlight".to_string()
    } else {
        cleaned
    }
}

/// Save rendered highlighted page PNGs into `dir` as `{prefix}_page_{page}.png`.
///
/// # Errors
///
/// Returns [`Error::Io`] if the directory cannot be created or a file cannot be written.
pub fn save_highlighted_pages(
    pages: &[HighlightedPage],
    dir: &Path,
    prefix: &str,
) -> Result<Vec<PathBuf>, Error> {
    std::fs::create_dir_all(dir).map_err(Error::io("cannot create highlight directory", dir))?;
    let safe_prefix = sanitize_prefix(prefix);
    let mut paths = Vec::with_capacity(pages.len());
    for page in pages {
        let out_path = dir.join(format!("{safe_prefix}_page_{}.png", page.page));
        std::fs::write(&out_path, &page.png_bytes)
            .map_err(Error::io("cannot write highlight png", &out_path))?;
        paths.push(out_path);
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn parse_highlight_color_accepts_hex_and_rgb() {
        assert_eq!(parse_highlight_color("#FFE600").unwrap(), [255, 230, 0, 96]);
        assert_eq!(
            parse_highlight_color("#ffe60080").unwrap(),
            [255, 230, 0, 128]
        );
        assert_eq!(
            parse_highlight_color("255, 230, 0").unwrap(),
            [255, 230, 0, 96]
        );
        assert_eq!(
            parse_highlight_color("255,200,10,120").unwrap(),
            [255, 200, 10, 120]
        );
        for bad in ["", "#FFF", "#GGGGGG", "1,2", "300,0,0", "red"] {
            assert!(
                parse_highlight_color(bad).is_err(),
                "expected err for {bad:?}"
            );
        }
    }

    #[test]
    fn validate_options_rejects_out_of_range_values() {
        assert!(HighlightOptions::default().validate().is_ok());
        assert!(HighlightOptions {
            dpi: 10,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(HighlightOptions {
            dpi: 900,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(HighlightOptions {
            padding_pt: -1.0,
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(HighlightOptions {
            crop_margin_pt: Some(-5.0),
            ..Default::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn apply_highlights_multiply_blends_without_double_tinting() {
        let mut img = RgbaImage::from_pixel(20, 20, Rgba([255, 255, 255, 255]));
        // Black text pixel inside the highlighted area.
        img.put_pixel(5, 5, Rgba([0, 0, 0, 255]));
        let opts = HighlightOptions::default(); // [255, 230, 0, 96]
                                                // Two overlapping rectangles covering x=2..12, y=2..12 and y=6..14.
        apply_highlights_to_image(&mut img, &[(2, 2, 12, 10), (2, 6, 12, 14)], &opts);

        // White pixel inside single rect and inside overlap region must match identically.
        let single = img.get_pixel(3, 3);
        let overlap = img.get_pixel(3, 8);
        assert_eq!(single, overlap, "overlapping rects must not double-tint");
        // Verify multiply blend tinted white toward yellow: (255, 246, 159, 255).
        assert_eq!(single[0], 255);
        assert_eq!(single[1], 246);
        assert_eq!(single[2], 159);
        assert_eq!(single[3], 255);

        // Black text pixel inside highlight stays pure black.
        assert_eq!(*img.get_pixel(5, 5), Rgba([0, 0, 0, 255]));
        // Pixel outside remains untouched white.
        assert_eq!(*img.get_pixel(18, 18), Rgba([255, 255, 255, 255]));
    }

    #[test]
    fn sanitize_prefix_strips_path_traversal() {
        assert_eq!(sanitize_prefix("../evil/chunk_0"), "evilchunk_0");
        assert_eq!(sanitize_prefix("///"), "highlight");
        assert_eq!(sanitize_prefix("chunk-1_a"), "chunk-1_a");
    }

    #[test]
    fn save_highlighted_pages_writes_sanitized_filename() {
        let dir = std::env::temp_dir().join(format!("pdf4rag_hl_test_{}", std::process::id()));
        let pages = vec![HighlightedPage {
            page: 2,
            width: 1,
            height: 1,
            png_bytes: vec![137, 80, 78, 71],
        }];
        let paths = save_highlighted_pages(&pages, &dir, "../../chunk_7").unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].file_name().unwrap(), "chunk_7_page_2.png");
        assert!(paths[0].exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
