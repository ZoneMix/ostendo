//! Pipe table rows: cell splitting and column alignment.

use crate::presentation::TableAlign;

/// A table under construction. Rows only count once the `| --- |` separator has been seen;
/// without it the line is text.
pub(crate) struct TableParseState {
    /// The header line as written.
    pub source: String,
    pub headers: Vec<String>,
    pub alignments: Vec<TableAlign>,
    pub rows: Vec<Vec<String>>,
    pub has_separator: bool,
}

/// Trimmed cells between the outer pipes. Empty cells are kept so later columns stay aligned.
/// As on GitHub, `\|` is a pipe within a cell, in code spans too.
pub(crate) fn parse_table_cells(row: &str) -> Vec<String> {
    let row = row.trim();
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut chars = row.strip_prefix('|').unwrap_or(row).chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if chars.next_if_eq(&'|').is_some() => cell.push('|'),
            '|' => cells.push(std::mem::take(&mut cell)),
            _ => cell.push(ch),
        }
    }
    // The closing pipe is optional.
    if cells.is_empty() || !cell.is_empty() {
        cells.push(cell);
    }
    cells.iter().map(|cell| cell.trim().to_string()).collect()
}

/// `:---` or `---` is left, `:---:` center, `---:` right.
pub(crate) fn parse_table_alignments(separator: &str) -> Vec<TableAlign> {
    parse_table_cells(separator)
        .iter()
        .map(|spec| match (spec.starts_with(':'), spec.ends_with(':')) {
            (true, true) => TableAlign::Center,
            (false, true) => TableAlign::Right,
            _ => TableAlign::Left,
        })
        .collect()
}
