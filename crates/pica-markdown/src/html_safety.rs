//! The raw HTML safety policy (docs §7.3).
//!
//! Raw HTML in Markdown is rendered only through an allowlist: known tags
//! with no event handlers, no script-capable URLs and a restricted `style`.
//! [`scan_html`] reports every violation with its position, and
//! [`sanitize_html`] returns a fragment with every violation neutralised.
//! Diagnostics (`VMD204`), export and the UI share this one definition.
//!
//! This is an HTML *tag* scanner, not a Markdown parser: it works on a raw
//! HTML fragment and accepts any input.
//!
//! # Guiding principle
//!
//! Fragments are sanitised one at a time, but a browser tokenises the whole
//! page as one stream. Therefore [`sanitize_html`] guarantees that its output
//! (1) fed to an HTML5 tokenizer in the data state produces only allowlisted
//! start and end tags with allowlisted, policy-conforming attributes, plus
//! text and complete comments, and (2) leaves the tokenizer in the data state
//! again: no open comment, tag, attribute value, raw-text or RCDATA element,
//! not even a trailing `<` or `</`. Nothing in one fragment can change how
//! the next one is read. The raw-text and RCDATA elements (`script`, `style`,
//! `textarea`, `title`, `xmp`, `plaintext`, `noscript`, `noembed`,
//! `noframes`, `iframe`) are not on the tag allowlist, so their start tags are
//! always escaped.
//!
//! Attribute values are never trusted through a partial decoder: a `style`
//! containing `&` is unsafe outright, and a URL whose scheme could hide
//! behind a named character reference this module does not carry is unsafe
//! (the full HTML5 entity table is not carried here; refusing is the safe
//! choice).
//!
//! `tests/html_safety_oracle.rs` checks the principle against html5ever's
//! tokenizer.

mod images;
mod markup;
mod media;
mod policy;
mod values;

use std::borrow::Cow;
use std::ops::Range;

use pica_buffer::BufferOffset;
use serde::Serialize;

pub use images::rewrite_html_images;
use markup::{Markup, Memo, Tag, find_end_tag, is_html_whitespace, parse_markup};
pub use media::{
    HtmlImageTag, HtmlMediaAttr, scan_html_img_tags, scan_html_link_attrs, scan_html_media_attrs,
    scan_html_media_references,
};
use policy::{attribute_issue, is_allowed_tag};
pub use values::is_safe_url;

/// The kind of a violation of the HTML policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HtmlIssueKind {
    /// A tag outside the allowlist, or markup of a kind that is never
    /// allowed (processing instructions, declarations, CDATA), or markup
    /// the text ends in the middle of: a tag, an unterminated comment, a
    /// trailing `<`.
    ForbiddenTag,
    /// An attribute whose name starts with `on`.
    EventHandlerAttribute,
    /// An attribute that is not on the attribute allowlist, or a URL
    /// attribute on a tag that may not carry it.
    ForbiddenAttribute,
    /// A URL attribute whose scheme is not `http`, `https`, `mailto` or
    /// `tel` (or an unlisted `data:` URL).
    UnsafeUrl,
    /// A `style` attribute that sets other properties than the allowed ones,
    /// contains `url(`, `expression(`, `\`, `/*` or `@import`, or contains
    /// `&` at all (character references are never decoded for CSS).
    UnsafeStyle,
}

impl HtmlIssueKind {
    /// The stable `snake_case` name of the kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ForbiddenTag => "forbidden_tag",
            Self::EventHandlerAttribute => "event_handler_attribute",
            Self::ForbiddenAttribute => "forbidden_attribute",
            Self::UnsafeUrl => "unsafe_url",
            Self::UnsafeStyle => "unsafe_style",
        }
    }
}

/// One violation of the HTML policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HtmlIssue {
    /// What is wrong.
    pub kind: HtmlIssueKind,
    /// The offending tag, or the offending attribute (name and value).
    pub range: Range<BufferOffset>,
    /// The lower-cased tag or attribute name. Markup that is not a tag is
    /// named by its introducer: `?`, `/`, `!doctype`, `![cdata[`.
    pub name: String,
}

/// How a finding is neutralised.
enum Fix {
    /// Show the bytes as text: `<` becomes `&lt;` and `>` becomes `&gt;`.
    Escape(Range<usize>),
    /// Delete the bytes.
    Remove(Range<usize>),
}

struct Finding {
    kind: HtmlIssueKind,
    range: Range<usize>,
    name: String,
    fix: Fix,
}

/// Scans a raw HTML fragment whose first byte is at `base`.
///
/// Complete comments pass; everything else the policy forbids is reported once per
/// offending tag or attribute, in source order.
#[must_use]
pub fn scan_html(fragment: &str, base: BufferOffset) -> Vec<HtmlIssue> {
    analyse(fragment)
        .into_iter()
        .map(|finding| HtmlIssue {
            kind: finding.kind,
            range: base + finding.range.start..base + finding.range.end,
            name: finding.name,
        })
        .collect()
}

/// Returns the fragment with every issue neutralised, borrowed when it is
/// already safe.
///
/// A forbidden tag is escaped so that it shows as text (`script` and `style`
/// together with everything up to their end tag); offending attributes are
/// removed. The result scans clean and sanitising it again changes nothing.
#[must_use]
pub fn sanitize_html(fragment: &str) -> Cow<'_, str> {
    let findings = analyse(fragment);
    if findings.is_empty() {
        return Cow::Borrowed(fragment);
    }
    let out = apply_fixes(fragment, &findings);
    if analyse(&out).is_empty() {
        Cow::Owned(out)
    } else {
        // Defence in depth for a security boundary. The unit tests prove
        // that `apply_fixes` always scans clean, so this is unreachable in
        // practice; if it ever were reached, show the fragment as text.
        let mut text = String::with_capacity(fragment.len() + 16);
        escape_into(fragment, &mut text);
        Cow::Owned(text)
    }
}

/// Applies the fix of every finding.
fn apply_fixes(fragment: &str, findings: &[Finding]) -> String {
    let mut fixes: Vec<&Fix> = findings.iter().map(|finding| &finding.fix).collect();
    fixes.sort_by_key(|fix| match fix {
        Fix::Escape(range) | Fix::Remove(range) => range.start,
    });
    let mut out = String::with_capacity(fragment.len() + 16);
    let mut cursor = 0;
    for fix in fixes {
        let (Fix::Escape(range) | Fix::Remove(range)) = fix;
        if range.start < cursor {
            continue;
        }
        out.push_str(fragment.get(cursor..range.start).unwrap_or_default());
        if let Fix::Escape(range) = fix {
            escape_into(fragment.get(range.clone()).unwrap_or_default(), &mut out);
        } else if fragment
            .as_bytes()
            .get(range.end)
            .is_some_and(|&next| !is_html_whitespace(next) && !matches!(next, b'>' | b'/'))
            && !out.ends_with([' ', '/'])
        {
            // A quoted value can be followed immediately by the next attribute.
            // Removing its leading whitespace too must not join two HTML tokens.
            out.push(' ');
        }
        cursor = range.end;
    }
    out.push_str(fragment.get(cursor..).unwrap_or_default());
    out
}

fn escape_into(text: &str, out: &mut String) {
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
}

fn analyse(fragment: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut memo = Memo::default();
    let mut at = 0;
    while let Some(lt) = fragment
        .get(at..)
        .and_then(|rest| rest.find('<'))
        .map(|offset| at + offset)
    {
        match parse_markup(fragment, lt, &mut memo) {
            None => at = lt + 1,
            Some(Markup::Comment { end }) => at = end,
            Some(Markup::UnterminatedComment) => {
                // Only the `<` is escaped; the rest is read as markup again.
                findings.push(forbidden(lt..lt + 4, "!--".to_owned(), lt..lt + 1));
                at = lt + 1;
            }
            Some(Markup::Other { end, name }) => {
                findings.push(forbidden(lt..end, name, lt..end));
                at = end;
            }
            Some(Markup::Tag(tag)) => at = analyse_tag(fragment, tag, &mut findings),
        }
    }
    findings
}

fn forbidden(range: Range<usize>, name: String, escape: Range<usize>) -> Finding {
    Finding {
        kind: HtmlIssueKind::ForbiddenTag,
        range,
        name,
        fix: Fix::Escape(escape),
    }
}

/// Checks one tag, appends its findings and returns where scanning resumes.
fn analyse_tag(fragment: &str, tag: Tag, findings: &mut Vec<Finding>) -> usize {
    let end = tag.range.end;
    if !tag.terminated {
        let range = tag.range.start..fragment.len();
        findings.push(forbidden(range.clone(), tag.name, range));
        return fragment.len();
    }
    if !is_allowed_tag(&tag.name) {
        let raw_text = !tag.closing && matches!(tag.name.as_str(), "script" | "style");
        let (escape_end, resume) = if raw_text {
            let close = find_end_tag(fragment, end, &tag.name).unwrap_or(fragment.len());
            (close, close)
        } else {
            (end, end)
        };
        findings.push(forbidden(
            tag.range.clone(),
            tag.name,
            tag.range.start..escape_end,
        ));
        return resume;
    }
    // End tags are tokenised with their attributes too, so they get the
    // same policy.
    let mut floor = tag.range.start + 1 + usize::from(tag.closing) + tag.name.len();
    for attribute in &tag.attributes {
        let value = attribute
            .value
            .clone()
            .and_then(|range| fragment.get(range))
            .unwrap_or_default();
        if let Some(kind) = attribute_issue(&tag.name, &attribute.name, value) {
            let mut start = attribute.range.start;
            while start > floor
                && fragment
                    .as_bytes()
                    .get(start - 1)
                    .copied()
                    .is_some_and(is_html_whitespace)
            {
                start -= 1;
            }
            findings.push(Finding {
                kind,
                range: attribute.range.clone(),
                name: attribute.name.clone(),
                fix: Fix::Remove(start..attribute.range.end),
            });
        }
        floor = attribute.range.end;
    }
    end
}

#[cfg(test)]
mod tests;
