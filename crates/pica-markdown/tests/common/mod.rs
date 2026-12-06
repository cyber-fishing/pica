//! Helpers shared by the integration tests.

// Each test binary uses a different subset of these helpers.
#![allow(dead_code)]

use pica_buffer::{BufferOffset, TextSource};
use pica_markdown::{
    DialectFlags, GreenChild, GreenNode, RedNode, SyntaxKind, SyntaxTree, TokenKind,
    token_text_matches,
};

/// One example of the CommonMark spec corpus.
pub struct SpecExample {
    pub number: u64,
    pub section: String,
    pub markdown: String,
    pub html: String,
}

/// Loads the 652 CommonMark 0.31.2 examples.
pub fn spec_examples() -> Vec<SpecExample> {
    let json = include_str!("../spec/spec.json");
    let value: serde_json::Value = serde_json::from_str(json).expect("spec.json parses");
    value
        .as_array()
        .expect("spec.json is an array")
        .iter()
        .map(|example| SpecExample {
            number: example["example"].as_u64().expect("example number"),
            section: example["section"].as_str().expect("section").to_owned(),
            markdown: example["markdown"].as_str().expect("markdown").to_owned(),
            html: example["html"].as_str().expect("html").to_owned(),
        })
        .collect()
}

/// A text source split into small chunks, so that nothing may assume the
/// text is contiguous.
pub struct Chunked {
    chunks: Vec<String>,
    starts: Vec<usize>,
    len: usize,
}

impl Chunked {
    /// Splits `text` into chunks of roughly `size` bytes at char boundaries,
    /// deliberately also between `\r` and `\n`.
    pub fn new(text: &str, size: usize) -> Self {
        let mut chunks = Vec::new();
        let mut current = String::new();
        for c in text.chars() {
            if current.len() >= size.max(1) {
                chunks.push(std::mem::take(&mut current));
            }
            current.push(c);
        }
        if !current.is_empty() {
            chunks.push(current);
        }
        let mut starts = Vec::new();
        let mut len = 0;
        for chunk in &chunks {
            starts.push(len);
            len += chunk.len();
        }
        Self {
            chunks,
            starts,
            len,
        }
    }
}

impl TextSource for Chunked {
    fn len(&self) -> usize {
        self.len
    }

    fn chunk_at(&self, offset: BufferOffset) -> &str {
        let offset = offset.get();
        if offset >= self.len {
            return "";
        }
        let index = self.starts.partition_point(|&start| start <= offset) - 1;
        &self.chunks[index][offset - self.starts[index]..]
    }
}

/// Asserts that the leaves of `tree` reproduce `text` exactly, that every
/// token is non-empty, lies on char boundaries and matches its kind.
pub fn assert_lossless(tree: &SyntaxTree, text: &str) {
    let root = tree.root();
    assert_eq!(root.kind(), SyntaxKind::Document);
    assert_eq!(
        tree.green().text_len() as usize,
        text.len(),
        "length of {text:?}"
    );
    let mut rebuilt = String::with_capacity(text.len());
    let mut expected_start = 0;
    for token in root.descendant_tokens() {
        let range = token.range();
        assert_eq!(
            range.start.get(),
            expected_start,
            "gap before {token:?} in {text:?}"
        );
        assert!(range.end > range.start, "empty token {token:?} in {text:?}");
        let piece = text
            .get(range.start.get()..range.end.get())
            .unwrap_or_else(|| panic!("{token:?} splits a char in {text:?}"));
        assert!(
            token_text_matches(token.kind(), piece),
            "{token:?} = {piece:?} does not match its kind in {text:?}"
        );
        if token.kind() == TokenKind::ByteOrderMark {
            assert_eq!(range.start.get(), 0);
        }
        rebuilt.push_str(piece);
        expected_start = range.end.get();
    }
    assert_eq!(rebuilt, text);
    for child in tree.green().children().iter() {
        assert!(child.as_node().is_some(), "document children are nodes");
    }
}

/// Renders the node structure of a tree (no tokens) as an S-expression:
/// `Kind`, `Kind[FLAGS]` or `(Kind child ...)`.
pub fn shape(tree: &SyntaxTree) -> String {
    node_shape(tree.green())
}

fn node_shape(node: &GreenNode) -> String {
    let mut name = format!("{:?}", node.kind());
    let flags: Vec<&str> = node.flags().iter_names().map(|(name, _)| name).collect();
    if !flags.is_empty() {
        name.push_str(&format!("[{}]", flags.join("|")));
    }
    let children: Vec<String> = node
        .children()
        .iter()
        .filter_map(GreenChild::as_node)
        .map(|child| node_shape(child))
        .collect();
    if children.is_empty() {
        name
    } else {
        format!("({name} {})", children.join(" "))
    }
}

/// Parses with the Pica dialect and returns the node shape.
pub fn pica_shape(text: &str) -> String {
    shape(&SyntaxTree::parse(text, DialectFlags::pica()))
}

/// Parses with strict CommonMark and returns the node shape.
pub fn commonmark_shape(text: &str) -> String {
    shape(&SyntaxTree::parse(text, DialectFlags::commonmark()))
}

/// Returns the source text of a red node.
pub fn text_of<'a>(node: &RedNode, text: &'a str) -> &'a str {
    let range = node.range();
    &text[range.start.get()..range.end.get()]
}

/// Finds the first descendant (in pre-order) of `kind`.
pub fn find(node: &RedNode, kind: SyntaxKind) -> Option<RedNode> {
    if node.kind() == kind {
        return Some(node.clone());
    }
    node.child_nodes().find_map(|child| find(&child, kind))
}

/// Collects every descendant (in pre-order) of `kind`.
pub fn find_all(node: &RedNode, kind: SyntaxKind) -> Vec<RedNode> {
    let mut found = Vec::new();
    if node.kind() == kind {
        found.push(node.clone());
    }
    for child in node.child_nodes() {
        found.extend(find_all(&child, kind));
    }
    found
}

/// Describes the first top-level block where two trees of `text` differ.
pub fn first_difference(actual: &SyntaxTree, expected: &SyntaxTree, text: &str) -> String {
    let count = actual.top_level_count().max(expected.top_level_count());
    for index in 0..count {
        let left = actual.top_level_block(index);
        let right = expected.top_level_block(index);
        let same = match (&left, &right) {
            (Some(left), Some(right)) => {
                left.green() == right.green() && left.range() == right.range()
            }
            _ => false,
        };
        if !same {
            let dump = |node: &Option<RedNode>| {
                node.as_ref().map_or_else(
                    || "<none>".to_owned(),
                    |node| pica_markdown::debug_tree(node, text),
                )
            };
            return format!(
                "top-level block {index} differs\n--- actual ---\n{}--- expected ---\n{}",
                dump(&left),
                dump(&right)
            );
        }
    }
    "no difference".to_owned()
}
