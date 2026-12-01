//! Dense storage for a node whose children are all tokens.

use std::mem::size_of;
use std::sync::OnceLock;

use super::{GreenChild, GreenToken};
use crate::syntax_kind::TokenKind;

const KIND_BITS: u32 = 5;
const KIND_MASK: u16 = (1 << KIND_BITS) - 1;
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
const _: () = assert!(KINDS.len() <= KIND_MASK as usize + 1);

pub(super) struct TokenRun {
    words: Box<[u16]>,
    // Borrowed GreenChild access is a public API. Red traversal reads words
    // directly so it never populates this compatibility slice.
    flat: OnceLock<Box<[GreenChild]>>,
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
            let len = u16::try_from(token.len).unwrap_or(WIDE).min(WIDE);
            words.push((len << KIND_BITS) | token.kind as u16);
            if len == WIDE {
                let [a, b, c, d] = token.len.to_le_bytes();
                words.extend([u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d])]);
            }
        }
        Some(Self {
            words: words.into_boxed_slice(),
            flat: OnceLock::new(),
        })
    }

    pub(super) fn iter(&self) -> Tokens<'_> {
        Tokens(self.words.iter())
    }

    pub(super) fn flat(&self) -> &[GreenChild] {
        self.flat
            .get_or_init(|| self.iter().map(GreenChild::Token).collect())
    }

    pub(super) fn retained_bytes(&self) -> usize {
        let flat_bytes = self.flat.get().map_or(0, |flat| size_of_val(&**flat));
        size_of::<Self>() + size_of_val(&*self.words) + flat_bytes
    }
}

pub(super) struct Tokens<'a>(std::slice::Iter<'a, u16>);

impl Iterator for Tokens<'_> {
    type Item = GreenToken;

    fn next(&mut self) -> Option<Self::Item> {
        let word = *self.0.next()?;
        let kind = KINDS[usize::from(word & KIND_MASK)];
        let len = word >> KIND_BITS;
        let len = if len == WIDE {
            let low = *self.0.next()?;
            let high = *self.0.next()?;
            u32::from(low) | (u32::from(high) << u16::BITS)
        } else {
            u32::from(len)
        };
        Some(GreenToken::new(kind, len))
    }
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
        assert_eq!(run.flat(), children);
    }
}
