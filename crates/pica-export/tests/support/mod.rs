//! Shared helpers for the AST tests: conversion and expected-value builders.

// Not every test file uses every helper.
#![allow(dead_code)]

use pica_export::{AstOptions, RawHtmlPolicy, to_pandoc};
use pica_markdown::{DialectFlags, SyntaxTree};
use serde_json::{Value, json};

/// Converts Markdown with the default options.
pub fn convert(markdown: &str) -> Value {
    convert_with(markdown, RawHtmlPolicy::Sanitize)
}

/// Converts Markdown with a raw HTML policy.
pub fn convert_with(markdown: &str, raw_html: RawHtmlPolicy) -> Value {
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    to_pandoc(
        &tree,
        markdown,
        &AstOptions {
            raw_html,
            ..AstOptions::default()
        },
    )
    .as_value()
    .clone()
}

/// Converts Markdown with complete AST options.
pub fn convert_options(markdown: &str, options: AstOptions) -> Value {
    let tree = SyntaxTree::parse(markdown, DialectFlags::pica());
    to_pandoc(&tree, markdown, &options).as_value().clone()
}

/// The `blocks` array of a converted document.
pub fn blocks(markdown: &str) -> Value {
    convert(markdown)["blocks"].clone()
}

pub fn s(text: &str) -> Value {
    json!({"t": "Str", "c": text})
}

pub fn sp() -> Value {
    json!({"t": "Space"})
}

pub fn soft() -> Value {
    json!({"t": "SoftBreak"})
}

pub fn para(inlines: Vec<Value>) -> Value {
    json!({"t": "Para", "c": inlines})
}

pub fn plain(inlines: Vec<Value>) -> Value {
    json!({"t": "Plain", "c": inlines})
}

pub fn attr0() -> Value {
    json!(["", [], []])
}

pub fn code_block(classes: &[&str], text: &str) -> Value {
    json!({"t": "CodeBlock", "c": [["", classes, []], text]})
}

/// A one-word-per-`Str` paragraph is common; this builds `Str` for one word.
pub fn word_para(text: &str) -> Value {
    para(vec![s(text)])
}

pub fn note(blocks: Vec<Value>) -> Value {
    json!({"t": "Note", "c": blocks})
}
