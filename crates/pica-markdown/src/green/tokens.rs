//! Dense varint-byte storage for a node whose children are all tokens.

use std::mem::size_of;
use std::sync::OnceLock;

use super::{GreenChild, GreenToken};
use crate::syntax_kind::TokenKind;

pub(super) const NODE_BIT: u8 = 0x80;
const KIND_BITS: u32 = 5;
const KIND_MASK: u8 = (1 << KIND_BITS) - 1;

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

pub(super) fn write_varint(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let mut byte = (value & 0x7F) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
            out.push(byte);
        } else {
            out.push(byte);
            break;
        }
    }
}

pub(super) fn read_varint(bytes: &mut std::slice::Iter<'_, u8>) -> Option<u32> {
    let mut value = 0_u32;
    let mut shift = 0_u32;
    loop {
        let byte = *bytes.next()?;
        if shift >= 32 {
            return None;
        }
        value |= u32::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
    }
}

pub(super) fn write_token(out: &mut Vec<u8>, token: GreenToken) {
    let kind = token.kind as u8;
    if (1..=3).contains(&token.len) {
        out.push(((token.len as u8) << KIND_BITS) | kind);
    } else {
        out.push(kind);
        write_varint(out, token.len);
    }
}

pub(super) fn read_token(bytes: &mut std::slice::Iter<'_, u8>) -> Option<GreenToken> {
    let head = *bytes.next()?;
    let kind = *KINDS.get(usize::from(head & KIND_MASK))?;
    let len_code = (head >> KIND_BITS) & 0x03;
    let len = if len_code == 0 {
        read_varint(bytes)?
    } else {
        u32::from(len_code)
    };
    Some(GreenToken::new(kind, len))
}

#[inline]
fn encoded_token_bytes(len: u32) -> usize {
    if (1..=3).contains(&len) {
        1
    } else if len < (1 << 7) {
        2
    } else if len < (1 << 14) {
        3
    } else if len < (1 << 21) {
        4
    } else if len < (1 << 28) {
        5
    } else {
        6
    }
}

pub(super) struct TokenRun {
    bytes: Box<[u8]>,
    // Borrowed GreenChild access is a public API. Red traversal reads bytes
    // directly so it never populates this compatibility slice. Boxing the
    // slice pointer keeps `OnceLock` at 16 bytes (down from 24 bytes).
    flat: OnceLock<Box<Box<[GreenChild]>>>,
}

impl Clone for TokenRun {
    fn clone(&self) -> Self {
        Self {
            bytes: self.bytes.clone(),
            flat: OnceLock::new(),
        }
    }
}

impl TokenRun {
    pub(super) fn pack(children: &[GreenChild]) -> Option<Self> {
        // Leave very short arrays (1..=3) inline or boxed as ordinary children.
        // At 4+ tokens, a boxed TokenRun (32 B + ~1.3 B/token) is much smaller
        // than Box<[GreenChild]> (16 B/token).
        if children.len() < 4 {
            return None;
        }
        let mut byte_count = 0;
        for child in children {
            let token = child.as_token()?;
            byte_count += encoded_token_bytes(token.len);
        }
        let mut bytes = Vec::with_capacity(byte_count);
        for token in children.iter().filter_map(GreenChild::as_token) {
            write_token(&mut bytes, token);
        }
        Some(Self {
            bytes: bytes.into_boxed_slice(),
            flat: OnceLock::new(),
        })
    }

    pub(super) fn iter(&self) -> Tokens<'_> {
        Tokens(self.bytes.iter())
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(super) fn from_bytes(bytes: &[u8]) -> Self {
        Self {
            bytes: bytes.into(),
            flat: OnceLock::new(),
        }
    }

    pub(super) fn flat(&self) -> &[GreenChild] {
        self.flat
            .get_or_init(|| Box::new(self.iter().map(GreenChild::Token).collect()))
    }

    pub(super) fn retained_bytes(&self) -> usize {
        let flat_bytes = self.flat.get().map_or(0, |flat| {
            size_of::<Box<[GreenChild]>>() + size_of_val(&***flat)
        });
        size_of::<Self>() + size_of_val(&*self.bytes) + flat_bytes
    }
}

pub(super) struct Tokens<'a>(std::slice::Iter<'a, u8>);

impl Iterator for Tokens<'_> {
    type Item = GreenToken;

    fn next(&mut self) -> Option<Self::Item> {
        read_token(&mut self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_kinds_and_full_width_lengths_round_trip() {
        let lengths = [0, 1, 2, 3, 4, 127, 128, 16_384, 70_000, u32::MAX];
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
