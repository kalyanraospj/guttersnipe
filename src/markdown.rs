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

/// Render a [`crate::tables::SpannedTable`] to semantic HTML with `colspan` and `rowspan`.
pub fn table_to_html(table: &crate::tables::SpannedTable) -> String {
    if table.cells.is_empty() || table.num_rows == 0 || table.num_cols == 0 {
        return String::new();
    }
    let has_text = table.cells.iter().any(|c| !c.text.trim().is_empty());
    if !has_text {
        return String::new();
    }

    let mut rows: Vec<Vec<&crate::tables::SpannedCell>> = vec![Vec::new(); table.num_rows];
    for c in &table.cells {
        if c.row < table.num_rows {
            rows[c.row].push(c);
        }
    }
    for r in &mut rows {
        r.sort_by_key(|c| c.col);
    }

    let header_rows = rows
        .first()
        .map_or(1, |r| r.iter().map(|c| c.rowspan).max().unwrap_or(1));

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
pub fn table_to_markdown_or_html(table: &crate::tables::SpannedTable) -> String {
    if table.has_spans {
        table_to_html(table)
    } else {
        table_to_markdown(&table.grid_text)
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
}
