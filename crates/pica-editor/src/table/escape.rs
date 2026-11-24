//! Escaping of text typed into a table cell.

/// Escapes `text` for storage in a pipe-table cell.
///
/// * `|` becomes `\|`, unless the previous character is already a backslash
///   (the block parser treats any pipe preceded by a backslash as escaped);
/// * line breaks (`\r\n`, `\n`, `\r`) become `<br>`;
/// * leading and trailing whitespace is trimmed.
#[must_use]
pub fn escape_cell_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("<br>");
            }
            '\n' => out.push_str("<br>"),
            '|' => {
                if !out.ends_with('\\') {
                    out.push('\\');
                }
                out.push('|');
            }
            other => out.push(other),
        }
    }
    out
}
