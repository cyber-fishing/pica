//! Which tags and attributes raw HTML may use.

use super::HtmlIssueKind;
use super::values;

/// The tags raw HTML may use.
const ALLOWED_TAGS: &[&str] = &[
    "details",
    "summary",
    "kbd",
    "u",
    "sup",
    "sub",
    "br",
    "span",
    "img",
    "table",
    "thead",
    "tbody",
    "tfoot",
    "tr",
    "th",
    "td",
    "caption",
    "colgroup",
    "col",
    "a",
    "p",
    "div",
    "b",
    "i",
    "em",
    "strong",
    "s",
    "del",
    "ins",
    "mark",
    "small",
    "code",
    "pre",
    "blockquote",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "figure",
    "figcaption",
    "abbr",
    "cite",
    "q",
    "ruby",
    "rt",
    "rp",
    "wbr",
];

/// Attributes any allowed tag may carry, besides the `aria-` and `data-`
/// families.
const PLAIN_ATTRIBUTES: &[&str] = &[
    "title", "alt", "class", "id", "lang", "dir", "width", "height", "align", "valign", "colspan",
    "rowspan", "span", "scope", "headers", "open", "start", "reversed", "type", "datetime", "name",
    "target", "rel", "loading", "role",
];

/// Returns `true` for a tag raw HTML may use.
pub(super) fn is_allowed_tag(name: &str) -> bool {
    ALLOWED_TAGS.contains(&name)
}

/// Classifies one attribute of an allowed tag; `None` means it may stay.
///
/// The attribute list is an allowlist: a name that is not on it is removed,
/// whatever it does today. URL attributes are allowed on the tags that need
/// them only.
pub(super) fn attribute_issue(tag: &str, name: &str, value: &str) -> Option<HtmlIssueKind> {
    if name.starts_with("on") {
        return Some(HtmlIssueKind::EventHandlerAttribute);
    }
    let url = match (name, tag) {
        ("style", _) => {
            return (!values::is_safe_style(value)).then_some(HtmlIssueKind::UnsafeStyle);
        }
        ("href", "a") | ("cite", "blockquote" | "q" | "del" | "ins") => {
            Some(values::is_safe_url(value, false))
        }
        ("src", "img") => Some(values::is_safe_url(value, true)),
        ("srcset", "img") => Some(values::is_safe_srcset(value)),
        _ => None,
    };
    match url {
        Some(true) => None,
        Some(false) => Some(HtmlIssueKind::UnsafeUrl),
        None if PLAIN_ATTRIBUTES.contains(&name)
            || name.starts_with("aria-")
            || name.starts_with("data-") =>
        {
            None
        }
        None => Some(HtmlIssueKind::ForbiddenAttribute),
    }
}
