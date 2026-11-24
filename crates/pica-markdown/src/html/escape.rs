//! HTML escaping and the output buffer with the reference renderer's
//! line-break rule.

/// Appends `text` to `out` with `&`, `<`, `>` and `"` escaped.
pub(super) fn escape_into(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
}

/// Returns `text` with every line ending normalised to `\n`.
pub(super) fn normalize_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            out.push('\n');
        } else {
            out.push(c);
        }
    }
    out
}

/// The HTML under construction.
#[derive(Debug, Default)]
pub(super) struct Output {
    buffer: String,
    /// While positive, tags are suppressed (inside an image description).
    suppress_tags: usize,
}

impl Output {
    /// Writes raw HTML. Tags are dropped while suppressed.
    pub fn tag(&mut self, html: &str) {
        if self.suppress_tags == 0 {
            self.buffer.push_str(html);
        }
    }

    /// Writes raw text unconditionally.
    pub fn lit(&mut self, text: &str) {
        self.buffer.push_str(text);
    }

    /// Writes escaped text.
    pub fn text(&mut self, text: &str) {
        escape_into(&mut self.buffer, text);
    }

    /// Starts a new line unless the output is empty or already at one.
    pub fn cr(&mut self) {
        if !self.buffer.is_empty() && !self.buffer.ends_with('\n') {
            self.buffer.push('\n');
        }
    }

    /// Returns `true` while tags are suppressed.
    pub fn suppressed(&self) -> bool {
        self.suppress_tags > 0
    }

    /// Suppresses tags until the matching [`Output::leave_plain`].
    pub fn enter_plain(&mut self) {
        self.suppress_tags += 1;
    }

    /// Ends one level of tag suppression.
    pub fn leave_plain(&mut self) {
        self.suppress_tags = self.suppress_tags.saturating_sub(1);
    }

    /// Inserts `html` before the last `suffix` of the output, or appends
    /// `fallback` when the output does not end with it.
    pub fn insert_before_suffix(&mut self, suffix: &str, html: &str, fallback: &str) {
        match self.buffer.strip_suffix(suffix) {
            Some(head) => {
                let head_len = head.len();
                self.buffer.insert_str(head_len, html);
            }
            None => self.buffer.push_str(fallback),
        }
    }

    /// Consumes the buffer.
    pub fn finish(self) -> String {
        self.buffer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_and_newlines() {
        let mut out = String::new();
        escape_into(&mut out, "a<b>&\"c'");
        assert_eq!(out, "a&lt;b&gt;&amp;&quot;c'");
        assert_eq!(normalize_newlines("a\r\nb\rc\n"), "a\nb\nc\n");
    }

    #[test]
    fn cr_adds_one_newline_only_after_text() {
        let mut out = Output::default();
        out.cr();
        out.lit("a");
        out.cr();
        out.cr();
        assert_eq!(out.finish(), "a\n");
    }
}
