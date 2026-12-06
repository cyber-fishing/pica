//! Dense storage for a node whose children are all tokens.

use std::mem::size_of;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use super::{GreenChild, GreenToken};
use crate::syntax_kind::TokenKind;

const KIND_BITS: u32 = 5;
pub(super) const KIND_MASK: u16 = (1 << KIND_BITS) - 1;
const WIDE: u16 = u16::MAX >> KIND_BITS;

const KINDS: [TokenKind; TokenKind::ByteOrderMark as usize + 1] = {
    use TokenKind::*;
    [
        Whitespace,
        LineEnding,
        Text,
        Backslash,
        HashRun,
        AsteriskRun,
        UnderscoreRun,
        BacktickRun,
        TildeRun,
        DollarRun,
        Caret,
        GreaterThan,
        LessThan,
        OpenBracket,
        CloseBracket,
        OpenParen,
        CloseParen,
        Bang,
        Pipe,
        HyphenRun,
        EqualsRun,
        Plus,
        Period,
        Colon,
        Quote,
        Ampersand,
        Semicolon,
        OtherPunct,
        ByteOrderMark,
    ]
};
// The final kind value tags structural records in a packed block.
const _: () = assert!(KINDS.len() <= KIND_MASK as usize);

pub(super) fn write_token(words: &mut Vec<u16>, token: GreenToken) {
    let len = u16::try_from(token.len).unwrap_or(WIDE).min(WIDE);
    words.push((len << KIND_BITS) | token.kind as u16);
    if len == WIDE {
        let [a, b, c, d] = token.len.to_le_bytes();
        words.extend([u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d])]);
    }
}

/// The decoded form of a token run, reachable only through a weak reference so
/// that walking a tree through the compatibility API does not pin it.
#[derive(Debug)]
pub(super) struct TokenFlat {
    /// An `Arc` so the compatibility API can hand out a slice that shares this
    /// decode instead of copying it.
    pub(super) children: Arc<[GreenChild]>,
}

pub(super) struct TokenRun {
    words: Box<[u16]>,
    // Borrowed GreenChild access is a public API. Red traversal reads words
    // directly so it never populates this compatibility slice. The decode is
    // held weakly: an earlier `OnceLock<Box<[GreenChild]>>` pinned it for the
    // run's lifetime, so one full walk grew a document's retained bytes with
    // no way to give them back (issue #405).
    flat: Mutex<Weak<TokenFlat>>,
}

impl TokenRun {
    pub(super) fn pack(children: &[GreenChild]) -> Option<Self> {
        // Leave short arrays inline or boxed as ordinary children. Larger
        // arrays save space even with the extra allocation and wide lengths.
        if children.len() < 8 {
            return None;
        }
        let mut word_count = 0;
        for child in children {
            let token = child.as_token()?;
            word_count += if token.len < u32::from(WIDE) { 1 } else { 3 };
        }
        let mut words = Vec::with_capacity(word_count);
        for token in children.iter().filter_map(GreenChild::as_token) {
            write_token(&mut words, token);
        }
        Some(Self {
            words: words.into_boxed_slice(),
            flat: Mutex::default(),
        })
    }

    pub(super) fn iter(&self) -> Tokens<'_> {
        Tokens(self.words.iter())
    }

    pub(super) fn words(&self) -> &[u16] {
        &self.words
    }

    pub(super) fn from_words(words: &[u16]) -> Self {
        Self {
            words: words.into(),
            flat: Mutex::default(),
        }
    }

    /// Decodes this run, reusing a live decode when one exists.
    pub(super) fn decode(&self) -> Arc<TokenFlat> {
        let mut flat = self.flat.lock().unwrap_or_else(PoisonError::into_inner);
        flat.upgrade().unwrap_or_else(|| {
            let decoded = Arc::new(TokenFlat {
                children: self.iter().map(GreenChild::Token).collect(),
            });
            *flat = Arc::downgrade(&decoded);
            decoded
        })
    }

    pub(super) fn retained_bytes(&self) -> usize {
        let flat_bytes = self
            .flat
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade()
            .map_or(0, |flat| {
                size_of::<TokenFlat>() + 2 * size_of::<usize>() + size_of_val(&*flat.children)
            });
        size_of::<Self>() + size_of_val(&*self.words) + flat_bytes
    }
}

pub(super) struct Tokens<'a>(std::slice::Iter<'a, u16>);

impl Iterator for Tokens<'_> {
    type Item = GreenToken;

    fn next(&mut self) -> Option<Self::Item> {
        read_token(&mut self.0)
    }
}

pub(super) fn read_token(words: &mut std::slice::Iter<'_, u16>) -> Option<GreenToken> {
    let word = *words.next()?;
    let kind = *KINDS.get(usize::from(word & KIND_MASK))?;
    let len = word >> KIND_BITS;
    let len = if len == WIDE {
        let low = *words.next()?;
        let high = *words.next()?;
        u32::from(low) | (u32::from(high) << u16::BITS)
    } else {
        u32::from(len)
    };
    Some(GreenToken::new(kind, len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_kinds_and_full_width_lengths_round_trip() {
        let lengths = [0, 1, u32::from(WIDE) - 1, u32::from(WIDE), 70_000, u32::MAX];
        let children: Vec<_> = KINDS
            .iter()
            .copied()
            .flat_map(|kind| lengths.map(move |len| GreenToken::new(kind, len).into()))
            .collect();
        let run = TokenRun::pack(&children).unwrap();
        assert!(
            run.iter()
                .map(GreenChild::Token)
                .eq(children.iter().cloned())
        );
        assert!(run.retained_bytes() < size_of_val(children.as_slice()));
        assert_eq!(&*run.decode().children, children.as_slice());
    }

    #[test]
    fn a_decode_is_released_when_its_last_handle_drops() {
        let children: Vec<_> = (0..16)
            .map(|len| GreenToken::new(TokenKind::Text, len).into())
            .collect();
        let run = TokenRun::pack(&children).unwrap();
        let packed = run.retained_bytes();
        let decoded = run.decode();
        assert!(run.retained_bytes() > packed, "a live decode is counted");
        drop(decoded);
        assert_eq!(run.retained_bytes(), packed, "the decode was reclaimed");
    }
}
