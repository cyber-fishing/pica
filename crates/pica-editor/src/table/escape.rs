//! Escaping of text typed into a table cell.

/// Escapes `text` for storage in a pipe-table cell.
///
/// * `|` becomes `\|`, unless the previous character is already a backslash
///   (the block parser treats any pipe preceded by a backslash as escaped);
/// * line breaks (`\r\n`, `\n`, `\r`) become `<br>`, after a space when the
///   text before ends with an odd number of backslashes (otherwise `\<`
///   would be an escape);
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
                push_break(&mut out, 0);
            }
            '\n' => push_break(&mut out, 0),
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

/// Escapes an insertion without trimming it. `previous` is the source character
/// immediately before the insertion, so a pipe after `\\` stays already escaped
/// and a line break cannot turn that backslash into an HTML escape.
#[must_use]
pub fn escape_cell_insert(text: &str, previous: Option<char>) -> String {
    let mut out = String::with_capacity(text.len());
    let initial_backslashes = usize::from(previous == Some('\\'));
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                push_break(&mut out, initial_backslashes);
            }
            '\n' => push_break(&mut out, initial_backslashes),
            '|' => {
                if !out.ends_with('\\') && !(out.is_empty() && previous == Some('\\')) {
                    out.push('\\');
                }
                out.push('|');
            }
            other => out.push(other),
        }
    }
    out
}

/// Appends `<br>`, separated by a space from an unpaired backslash.
fn push_break(out: &mut String, initial_backslashes: usize) {
    let own = out.chars().rev().take_while(|&c| c == '\\').count();
    let backslashes = if own == 0 && out.is_empty() {
        initial_backslashes
    } else {
        own
    };
    if backslashes % 2 == 1 {
        out.push(' ');
    }
    out.push_str("<br>");
}
