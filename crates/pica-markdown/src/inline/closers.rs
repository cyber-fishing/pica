//! Memo for constructs that scan forward for a closing sequence.
//!
//! An unmatched opener such as `<?` makes the scan run to the end of the
//! text. Without a memo, a paragraph of many such openers costs a scan each,
//! which is quadratic. A search that fails proves that the closer occurs
//! nowhere at or after its start, so every later search for the same closer
//! fails at once.

/// The closing sequences that are searched for.
#[derive(Clone, Copy, Debug)]
pub(super) enum Closer {
    /// `>` of an autolink, a declaration.
    AngleBracket,
    /// `?>` of a processing instruction.
    ProcessingInstruction,
    /// `-->` of a comment.
    Comment,
    /// `]]>` of a CDATA section.
    Cdata,
    /// `]` of a footnote reference.
    Bracket,
}

impl Closer {
    const COUNT: usize = 5;

    /// The text that closes the construct.
    fn text(self) -> &'static str {
        match self {
            Self::AngleBracket => ">",
            Self::ProcessingInstruction => "?>",
            Self::Comment => "-->",
            Self::Cdata => "]]>",
            Self::Bracket => "]",
        }
    }

    /// The index of the closer's slot in the memo.
    fn slot(self) -> usize {
        self as usize
    }
}

/// Per closer, the earliest offset from which a search found none.
#[derive(Debug, Default)]
pub(super) struct CloserMemo {
    failed_from: [Option<usize>; Closer::COUNT],
}

impl CloserMemo {
    /// Returns the offset of the first `closer` at or after `from` in
    /// `text`, or `None`. A failed search is remembered, so later searches
    /// that start at or after it return `None` without scanning.
    pub fn find(&mut self, text: &str, from: usize, closer: Closer) -> Option<usize> {
        let slot = self.failed_from.get_mut(closer.slot())?;
        if slot.is_some_and(|failed| from >= failed) {
            return None;
        }
        let found = text
            .get(from..)
            .and_then(|rest| rest.find(closer.text()))
            .map(|relative| from + relative);
        if found.is_none() {
            *slot = Some(slot.map_or(from, |failed| failed.min(from)));
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_and_remembers_failures() {
        let mut memo = CloserMemo::default();
        assert_eq!(memo.find("a>b", 0, Closer::AngleBracket), Some(1));
        assert_eq!(memo.find("a>b", 2, Closer::AngleBracket), None);
        // A later search is answered from the memo, whatever the text says.
        assert_eq!(memo.find("a>b>", 3, Closer::AngleBracket), None);
        // An earlier start is searched, and other closers are independent.
        assert_eq!(memo.find("a>b", 0, Closer::AngleBracket), Some(1));
        assert_eq!(memo.find("a?>", 0, Closer::ProcessingInstruction), Some(1));
        assert_eq!(memo.find("a", 9, Closer::Bracket), None);
    }
}
