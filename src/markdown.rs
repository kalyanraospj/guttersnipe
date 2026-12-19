//! Markdown table rendering, ported 1:1 from `table_to_markdown` in
//! `pdf_parser.py`. Padding, `|`-escaping, whitespace translation and the
//! minimum column width of 3 all match the Python exactly so aligned tables are
//! byte-comparable between the two implementations.

/// Convert a nested grid of optional cell strings into a padded, aligned
/// GitHub-flavored Markdown table. Returns an empty string when the grid has no
/// content (matching Python's early returns).
pub fn table_to_markdown(table_data: &[Vec<Option<String>>]) -> String {
    // if not table_data or not any(table_data)
    if table_data.is_empty() || !table_data.iter().any(|row| !row.is_empty()) {
        return String::new();
    }

    let mut clean_table: Vec<Vec<String>> = Vec::new();
    let mut has_content = false;

    for row in table_data {
        if row.is_empty() {
            continue;
        }
        let mut clean_row: Vec<String> = Vec::with_capacity(row.len());
        for cell in row {
            let val = match cell {
                None => String::new(),
                Some(s) => {
                    let translated: String = s
                        .chars()
                        .map(|c| match c {
                            '\r' | '\n' | '\t' => ' ',
                            other => other,
                        })
                        .collect();
                    let escaped = translated.replace('|', "\\|");
                    let trimmed = escaped.trim().to_string();
                    if !trimmed.is_empty() {
                        has_content = true;
                    }
                    trimmed
                }
            };
            clean_row.push(val);
        }
        clean_table.push(clean_row);
    }

    if !has_content || clean_table.is_empty() {
        return String::new();
    }

    let num_cols = clean_table.iter().map(Vec::len).max().unwrap_or(0);

    // Pad ragged rows to the max column count.
    for row in &mut clean_table {
        while row.len() < num_cols {
            row.push(String::new());
        }
    }

    // Column widths: minimum 3 (for the separator syntax), else the widest cell.
    let mut col_widths = vec![3usize; num_cols];
    for row in &clean_table {
        for (i, cell) in row.iter().enumerate() {
            let len = cell.chars().count();
            if len > col_widths[i] {
                col_widths[i] = len;
            }
        }
    }

    let render_row = |row: &[String]| -> String {
        let cells: Vec<String> = row
            .iter()
            .enumerate()
            .map(|(i, cell)| ljust(cell, col_widths[i]))
            .collect();
        format!("| {} |", cells.join(" | "))
    };

    let mut md_lines: Vec<String> = Vec::new();
    md_lines.push(render_row(&clean_table[0]));
    let sep: Vec<String> = (0..num_cols).map(|i| "-".repeat(col_widths[i])).collect();
    md_lines.push(format!("| {} |", sep.join(" | ")));
    for row in &clean_table[1..] {
        md_lines.push(render_row(row));
    }

    let mut out = md_lines.join("\n");
    out.push('\n');
    out
}

/// Remove rows and columns whose cells contain no non-whitespace text, adjusting
/// surviving cells' `row`, `col`, `rowspan`, and `colspan` accordingly.
/// Returns `None` when nothing non-empty remains.
fn compact_spanned_table(
    table: &crate::tables::SpannedTable,
) -> Option<crate::tables::SpannedTable> {
    if table.cells.is_empty() || table.num_rows == 0 || table.num_cols == 0 {
        return None;
    }
    let mut row_has_text = vec![false; table.num_rows];
    let mut col_has_text = vec![false; table.num_cols];
    for c in &table.cells {
        if !c.text.trim().is_empty() && c.row < table.num_rows && c.col < table.num_cols {
            let r_end = (c.row + c.rowspan.max(1)).min(table.num_rows);
            let c_end = (c.col + c.colspan.max(1)).min(table.num_cols);
            for flag in &mut row_has_text[c.row..r_end] {
                *flag = true;
            }
            for flag in &mut col_has_text[c.col..c_end] {
                *flag = true;
            }
        }
    }
    let keep_rows: Vec<usize> = row_has_text
        .iter()
        .enumerate()
        .filter_map(|(i, &k)| k.then_some(i))
        .collect();
    let keep_cols: Vec<usize> = col_has_text
        .iter()
        .enumerate()
        .filter_map(|(i, &k)| k.then_some(i))
        .collect();
    if keep_rows.is_empty() || keep_cols.is_empty() {
        return None;
    }
    if keep_rows.len() == table.num_rows && keep_cols.len() == table.num_cols {
        return Some(table.clone());
    }

    // Prefix sums map an original index range [start, end) to kept indices in O(1).
    let mut row_pref = vec![0usize; table.num_rows + 1];
    for (i, &k) in row_has_text.iter().enumerate() {
        row_pref[i + 1] = row_pref[i] + usize::from(k);
    }
    let mut col_pref = vec![0usize; table.num_cols + 1];
    for (i, &k) in col_has_text.iter().enumerate() {
        col_pref[i + 1] = col_pref[i] + usize::from(k);
    }

    let mut cells = Vec::with_capacity(table.cells.len());
    let mut has_spans = false;
    let mut grid_text: Vec<Vec<Option<String>>> =
        vec![vec![None; keep_cols.len()]; keep_rows.len()];
    for c in &table.cells {
        if c.row >= table.num_rows || c.col >= table.num_cols {
            continue;
        }
        let r_end = (c.row + c.rowspan.max(1)).min(table.num_rows);
        let c_end = (c.col + c.colspan.max(1)).min(table.num_cols);
        let nr = row_pref[c.row];
        let nr_end = row_pref[r_end];
        let nc = col_pref[c.col];
        let nc_end = col_pref[c_end];
        if nr == nr_end || nc == nc_end {
            continue;
        }
        let rowspan = nr_end - nr;
        let colspan = nc_end - nc;
        if rowspan > 1 || colspan > 1 {
            has_spans = true;
        }
        if grid_text[nr][nc].is_none() {
            grid_text[nr][nc] = Some(c.text.clone());
        }
        cells.push(crate::tables::SpannedCell {
            row: nr,
            col: nc,
            rowspan,
            colspan,
            text: c.text.clone(),
        });
    }
    if cells.is_empty() {
        return None;
    }
    Some(crate::tables::SpannedTable {
        num_rows: keep_rows.len(),
        num_cols: keep_cols.len(),
        cells,
        has_spans,
        grid_text,
    })
}

/// Render a [`crate::tables::SpannedTable`] to semantic HTML with `colspan` and `rowspan`.
pub fn table_to_html(table: &crate::tables::SpannedTable) -> String {
    let Some(table) = compact_spanned_table(table) else {
        return String::new();
    };
    let table = &table;

    let mut rows: Vec<Vec<&crate::tables::SpannedCell>> = vec![Vec::new(); table.num_rows];
    for c in &table.cells {
        if c.row < table.num_rows {
            rows[c.row].push(c);
        }
    }
    for r in &mut rows {
        r.sort_by_key(|c| c.col);
    }

    // Grow `header_rows` to a fixpoint so a rowspan starting inside `<thead>`
    // never crosses the `<thead>`/`<tbody>` boundary.
    let mut header_rows = rows
        .first()
        .map_or(1, |r| r.iter().map(|c| c.rowspan).max().unwrap_or(1))
        .min(rows.len());
    let mut ri = 0;
    while ri < header_rows {
        let reach = rows[ri]
            .iter()
            .map(|c| (ri + c.rowspan).min(rows.len()))
            .max()
            .unwrap_or(header_rows);
        if reach > header_rows {
            header_rows = reach;
        }
        ri += 1;
    }

    let esc = |s: &str| -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };

    let mut out = String::from("<table>\n");
    for (ri, r) in rows.iter().enumerate() {
        if ri == 0 {
            out.push_str("  <thead>\n");
        } else if ri == header_rows {
            out.push_str("  </thead>\n  <tbody>\n");
        }
        out.push_str("    <tr>");
        let tag = if ri < header_rows { "th" } else { "td" };
        for cell in r {
            let clean = cell
                .text
                .chars()
                .map(|ch| match ch {
                    '\r' | '\n' | '\t' => ' ',
                    o => o,
                })
                .collect::<String>();
            let trimmed = clean.trim();
            out.push('<');
            out.push_str(tag);
            if cell.colspan > 1 {
                out.push_str(&format!(" colspan=\"{}\"", cell.colspan));
            }
            if cell.rowspan > 1 {
                out.push_str(&format!(" rowspan=\"{}\"", cell.rowspan));
            }
            out.push('>');
            out.push_str(&esc(trimmed));
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        }
        out.push_str("</tr>\n");
    }
    if header_rows >= rows.len() {
        out.push_str("  </thead>\n");
    } else {
        out.push_str("  </tbody>\n");
    }
    out.push_str("</table>\n");
    out
}

/// Emit GFM Markdown when flat (`!has_spans`) or HTML `<table>` when any cell spans rows/columns.
/// Empty spacer rows and columns are stripped first so padding bands never force HTML output.
pub fn table_to_markdown_or_html(table: &crate::tables::SpannedTable) -> String {
    let Some(compacted) = compact_spanned_table(table) else {
        return String::new();
    };
    if compacted.has_spans {
        table_to_html(&compacted)
    } else {
        table_to_markdown(&compacted.grid_text)
    }
}

/// Left-justify `s` to `width` characters (Unicode codepoint count), matching
/// Python's `str.ljust`.
fn ljust(s: &str, width: usize) -> String {
    let len = s.chars().count();
    if len >= width {
        s.to_string()
    } else {
        let mut out = String::with_capacity(s.len() + (width - len));
        out.push_str(s);
        for _ in 0..(width - len) {
            out.push(' ');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    #[test]
    fn test_empty_inputs() {
        assert_eq!(table_to_markdown(&[]), "");
        assert_eq!(table_to_markdown(&[vec![]]), "");
        // All-empty content -> "".
        assert_eq!(table_to_markdown(&[vec![None, None]]), "");
        assert_eq!(table_to_markdown(&[vec![cell("  "), cell("")]]), "");
    }

    #[test]
    fn test_basic_table() {
        let data = vec![vec![cell("A"), cell("B")], vec![cell("1"), cell("2")]];
        // min width 3 => each column padded to 3.
        let expected = "| A   | B   |\n| --- | --- |\n| 1   | 2   |\n";
        assert_eq!(table_to_markdown(&data), expected);
    }

    #[test]
    fn test_pipe_escape_and_whitespace() {
        let data = vec![vec![cell("a|b"), cell("c\nd")], vec![cell("x\ty"), None]];
        let out = table_to_markdown(&data);
        assert!(out.contains("a\\|b"));
        assert!(out.contains("c d")); // newline -> space
        assert!(out.contains("x y")); // tab -> space
    }

    #[test]
    fn test_width_from_widest_cell() {
        let data = vec![
            vec![cell("short"), cell("x")],
            vec![cell("a-much-longer-cell"), cell("y")],
        ];
        let out = table_to_markdown(&data);
        let lines: Vec<&str> = out.lines().collect();
        // Header col 0 padded to width of "a-much-longer-cell" (18).
        assert!(lines[0].starts_with("| short              |"));
        // Separator matches width.
        assert!(lines[1].starts_with("| ------------------ |"));
    }

    #[test]
    fn test_ragged_rows_padded() {
        let data = vec![vec![cell("A"), cell("B"), cell("C")], vec![cell("1")]];
        let out = table_to_markdown(&data);
        let lines: Vec<&str> = out.lines().collect();
        // Second data row padded to 3 columns.
        assert_eq!(lines[2].matches('|').count(), 4);
    }

    #[test]
    fn test_html_table_escapes_special_chars_and_spans() {
        use crate::tables::{SpannedCell, SpannedTable};
        let table = SpannedTable {
            num_rows: 2,
            num_cols: 2,
            grid_text: vec![
                vec![Some("A & <B>".into()), None],
                vec![Some("\"x\"".into()), Some("y".into())],
            ],
            cells: vec![
                SpannedCell {
                    row: 0,
                    col: 0,
                    rowspan: 1,
                    colspan: 2,
                    text: "A & <B>".into(),
                },
                SpannedCell {
                    row: 1,
                    col: 0,
                    rowspan: 1,
                    colspan: 1,
                    text: "\"x\"".into(),
                },
                SpannedCell {
                    row: 1,
                    col: 1,
                    rowspan: 1,
                    colspan: 1,
                    text: "y".into(),
                },
            ],
            has_spans: true,
        };
        let html = table_to_markdown_or_html(&table);
        assert!(html.contains("<table"), "spanned table should emit HTML");
        assert!(html.contains("colspan=\"2\""));
        assert!(html.contains("A &amp; &lt;B&gt;"));
        assert!(html.contains("&quot;x&quot;"));
        assert!(!html.contains("<B>"));
    }

    #[test]
    fn test_html_empty_table() {
        use crate::tables::SpannedTable;
        let empty = SpannedTable {
            num_rows: 0,
            num_cols: 0,
            grid_text: vec![],
            cells: vec![],
            has_spans: false,
        };
        assert_eq!(table_to_html(&empty), "");
    }

    #[test]
    fn test_html_thead_grows_for_nested_rowspan() {
        use crate::tables::{SpannedCell, SpannedTable};
        let table = SpannedTable {
            num_rows: 3,
            num_cols: 2,
            grid_text: vec![
                vec![Some("Top".into()), Some("Right".into())],
                vec![None, Some("Sub".into())],
                vec![None, None],
            ],
            cells: vec![
                SpannedCell {
                    row: 0,
                    col: 0,
                    rowspan: 2,
                    colspan: 1,
                    text: "Top".into(),
                },
                SpannedCell {
                    row: 0,
                    col: 1,
                    rowspan: 1,
                    colspan: 1,
                    text: "Right".into(),
                },
                SpannedCell {
                    row: 1,
                    col: 1,
                    rowspan: 2,
                    colspan: 1,
                    text: "Sub".into(),
                },
            ],
            has_spans: true,
        };
        let html = table_to_html(&table);
        let thead_end = html.find("</thead>").expect("closing thead");
        let sub_pos = html.find("Sub").expect("Sub cell");
        assert!(
            sub_pos < thead_end,
            "row-1 rowspan must stay inside thead:\n{html}"
        );
        assert!(
            !html.contains("<tbody>"),
            "all 3 rows belong to thead:\n{html}"
        );
    }

    #[test]
    fn compact_strips_empty_spacer_rows_and_cols_to_gfm() {
        use crate::tables::{SpannedCell, SpannedTable};
        let table = SpannedTable {
            num_rows: 4,
            num_cols: 3,
            grid_text: vec![vec![None; 3]; 4],
            cells: vec![
                SpannedCell {
                    row: 0,
                    col: 0,
                    rowspan: 1,
                    colspan: 3,
                    text: "".into(),
                },
                SpannedCell {
                    row: 1,
                    col: 0,
                    rowspan: 1,
                    colspan: 1,
                    text: "".into(),
                },
                SpannedCell {
                    row: 1,
                    col: 1,
                    rowspan: 1,
                    colspan: 1,
                    text: "Header".into(),
                },
                SpannedCell {
                    row: 1,
                    col: 2,
                    rowspan: 1,
                    colspan: 1,
                    text: "".into(),
                },
                SpannedCell {
                    row: 2,
                    col: 0,
                    rowspan: 1,
                    colspan: 3,
                    text: " ".into(),
                },
                SpannedCell {
                    row: 3,
                    col: 0,
                    rowspan: 1,
                    colspan: 1,
                    text: "".into(),
                },
                SpannedCell {
                    row: 3,
                    col: 1,
                    rowspan: 1,
                    colspan: 1,
                    text: "Item 1".into(),
                },
                SpannedCell {
                    row: 3,
                    col: 2,
                    rowspan: 1,
                    colspan: 1,
                    text: "".into(),
                },
            ],
            has_spans: true,
        };
        let out = table_to_markdown_or_html(&table);
        assert!(
            !out.contains("<table"),
            "spacer spans should collapse to GFM:\n{out}"
        );
        assert!(out.contains("Header") && out.contains("Item 1"));
    }
}
