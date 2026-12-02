//! Block-by-block resolution of a three-way conflict. Every edit that only one
//! side made is kept; each region both sides changed becomes one block, and
//! the user picks a side per block. Nothing is decided for the user, and no
//! conflict markers are written.

use std::ops::Range;

use pica_buffer::BufferOffset;

use crate::merge::{ChangeHunk, change_hunks, conflicts};
use crate::types::MAX_CONTENT_BYTES;

/// Which side a conflict block keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keep {
    /// The note's text.
    Local,
    /// The remote document's text.
    Remote,
}

/// One region both sides changed, in Base coordinates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictBlock {
    /// Replaced Base range.
    pub base: Range<BufferOffset>,
    /// The region as the note has it.
    pub local: String,
    /// The region as the remote has it.
    pub remote: String,
}

/// A region of Base that the result rewrites.
#[derive(Clone, Debug)]
enum Unit {
    /// An edit only one side made, or both made identically.
    Agreed(ChangeHunk),
    /// A conflict block, by index.
    Block(usize),
}

/// The conflict blocks of a three-way merge, and how to rebuild the result.
#[derive(Clone, Debug)]
pub(crate) struct Blocks {
    units: Vec<Unit>,
    /// The blocks the user decides, in document order.
    pub blocks: Vec<ConflictBlock>,
}

/// Splits `local` and `remote` against `base`. `None` when the input exceeds
/// the merge budget.
pub(crate) fn conflict_blocks(base: &str, local: &str, remote: &str) -> Option<Blocks> {
    let local_hunks = change_hunks(base, local)?;
    let remote_hunks = change_hunks(base, remote)?;
    let mut tagged: Vec<(bool, ChangeHunk)> = local_hunks
        .into_iter()
        .map(|hunk| (true, hunk))
        .chain(remote_hunks.into_iter().map(|hunk| (false, hunk)))
        .collect();
    tagged.sort_by_key(|(_, hunk)| (hunk.range.start, hunk.range.end));
    let mut clusters: Vec<Vec<(bool, ChangeHunk)>> = Vec::new();
    for (is_local, hunk) in tagged {
        let joins = clusters.last().is_some_and(|cluster| {
            cluster
                .iter()
                .any(|(side, member)| *side != is_local && conflicts(member, &hunk))
        });
        match clusters.last_mut() {
            Some(cluster) if joins => cluster.push((is_local, hunk)),
            _ => clusters.push(vec![(is_local, hunk)]),
        }
    }
    let mut result = Blocks {
        units: Vec::new(),
        blocks: Vec::new(),
    };
    for cluster in clusters {
        if cluster.len() == 1 {
            let (_, hunk) = cluster.into_iter().next()?;
            result.units.push(Unit::Agreed(hunk));
            continue;
        }
        let block = block(base, &cluster)?;
        if block.local == block.remote {
            result.units.push(Unit::Agreed(ChangeHunk {
                range: block.base,
                replacement: block.local,
            }));
        } else {
            result.units.push(Unit::Block(result.blocks.len()));
            result.blocks.push(block);
        }
    }
    Some(result)
}

fn block(base: &str, cluster: &[(bool, ChangeHunk)]) -> Option<ConflictBlock> {
    let start = cluster.iter().map(|(_, hunk)| hunk.range.start).min()?;
    let end = cluster.iter().map(|(_, hunk)| hunk.range.end).max()?;
    let side = |want: bool| {
        let hunks: Vec<&ChangeHunk> = cluster
            .iter()
            .filter(|(is_local, _)| *is_local == want)
            .map(|(_, hunk)| hunk)
            .collect();
        apply(base, start..end, &hunks)
    };
    Some(ConflictBlock {
        base: start..end,
        local: side(true)?,
        remote: side(false)?,
    })
}

/// `base[span]` with `hunks` (sorted, disjoint, inside `span`) applied.
fn apply(base: &str, span: Range<BufferOffset>, hunks: &[&ChangeHunk]) -> Option<String> {
    let mut out = String::new();
    let mut cursor = span.start;
    for hunk in hunks {
        out.push_str(base.get(cursor.get()..hunk.range.start.get())?);
        out.push_str(&hunk.replacement);
        cursor = hunk.range.end;
    }
    out.push_str(base.get(cursor.get()..span.end.get())?);
    Some(out)
}

impl Blocks {
    /// The merged text with `choices[i]` deciding block `i`. `None` when the
    /// choices do not match the blocks or the result is too large.
    pub(crate) fn resolve(&self, base: &str, choices: &[Keep]) -> Option<String> {
        if choices.len() != self.blocks.len() {
            return None;
        }
        let mut out = String::with_capacity(base.len());
        let mut cursor = 0;
        for unit in &self.units {
            let (range, text) = match unit {
                Unit::Agreed(hunk) => (&hunk.range, hunk.replacement.as_str()),
                Unit::Block(index) => {
                    let block = &self.blocks[*index];
                    let text = match choices[*index] {
                        Keep::Local => &block.local,
                        Keep::Remote => &block.remote,
                    };
                    (&block.base, text.as_str())
                }
            };
            out.push_str(base.get(cursor..range.start.get())?);
            out.push_str(text);
            cursor = range.end.get();
        }
        out.push_str(base.get(cursor..)?);
        (out.len() <= MAX_CONTENT_BYTES).then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "标题\r\n一\n二\n三\n四 🙂\n五\n";

    fn edit(from: &str, to: &str) -> String {
        BASE.replacen(from, to, 1)
    }

    #[test]
    fn each_block_is_decided_and_one_sided_edits_always_survive() {
        let local = edit("一\n", "一 本地\n").replacen("五\n", "五 只在本地\n", 1);
        let remote = edit("一\n", "一 远端\n").replacen("三\n", "三 只在远端\n", 1);
        let blocks = conflict_blocks(BASE, &local, &remote).expect("blocks");
        assert_eq!(blocks.blocks.len(), 1);
        assert_eq!(blocks.blocks[0].local, "一 本地\n");
        assert_eq!(blocks.blocks[0].remote, "一 远端\n");
        let remote_wins = blocks.resolve(BASE, &[Keep::Remote]).expect("resolve");
        assert_eq!(
            remote_wins,
            "标题\r\n一 远端\n二\n三 只在远端\n四 🙂\n五 只在本地\n"
        );
        let local_wins = blocks.resolve(BASE, &[Keep::Local]).expect("resolve");
        assert!(local_wins.contains("一 本地\n") && local_wins.contains("三 只在远端\n"));
        assert!(blocks.resolve(BASE, &[]).is_none(), "one choice per block");
    }

    #[test]
    fn chained_overlaps_form_one_block() {
        let local = edit("二\n三\n", "二三 合并\n");
        let remote = edit("一\n二\n", "一二 远端\n").replacen("三\n四 🙂\n", "三四 远端\n", 1);
        let blocks = conflict_blocks(BASE, &local, &remote).expect("blocks");
        assert_eq!(blocks.blocks.len(), 1, "{:?}", blocks.blocks);
        assert_eq!(blocks.blocks[0].local, "一\n二三 合并\n四 🙂\n");
        assert_eq!(blocks.blocks[0].remote, "一二 远端\n三四 远端\n");
        let merged = blocks.resolve(BASE, &[Keep::Local]).expect("resolve");
        assert_eq!(merged, local);
    }

    #[test]
    fn identical_edits_on_both_sides_are_not_blocks() {
        let both = |text: &str| text.replacen("标题\r\n", "新标题\r\n", 1);
        let local = both(&edit("四 🙂\n", "四 本地\n"));
        let remote = both(&edit("四 🙂\n", "四 远端\n"));
        let blocks = conflict_blocks(BASE, &local, &remote).expect("blocks");
        assert_eq!(blocks.blocks.len(), 1);
        let merged = blocks.resolve(BASE, &[Keep::Remote]).expect("resolve");
        assert_eq!(merged, remote);
        let none = conflict_blocks(BASE, &local, &local).expect("blocks");
        assert!(none.blocks.is_empty());
        assert_eq!(none.resolve(BASE, &[]).expect("resolve"), local);
    }
}
