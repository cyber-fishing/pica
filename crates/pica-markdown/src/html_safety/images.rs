//! Re-pointing the images of a raw HTML fragment.
//!
//! Sanitised raw HTML may still carry `<img src>` with a remote URL or a path
//! outside the workspace. A converter that embeds resources would fetch or
//! inline it, so export passes every fragment through [`rewrite_html_images`]
//! and decides per URL what the image becomes.

use super::markup::{Markup, Memo, parse_markup};
use super::{escape_into, is_html_whitespace};

/// Returns `fragment` with each `<img>` re-pointed through `resolve`.
///
/// `resolve` receives a `src` value exactly as written and returns the URL the
/// image must use instead, or `None` to replace the whole tag with its `alt`
/// text. `srcset` is always removed: its candidates cannot be resolved one
/// by one, and browsers fall back to `src`. Everything else is copied
/// unchanged, so a fragment that was sanitised stays sanitised.
pub fn rewrite_html_images(
    fragment: &str,
    mut resolve: impl FnMut(&str) -> Option<String>,
) -> String {
    let mut out = String::with_capacity(fragment.len());
    let mut memo = Memo::default();
    let mut cursor = 0;
    let mut at = 0;
    while let Some(lt) = fragment
        .get(at..)
        .and_then(|rest| rest.find('<'))
        .map(|offset| at + offset)
    {
        match parse_markup(fragment, lt, &mut memo) {
            None => at = lt + 1,
            Some(Markup::Comment { end } | Markup::Other { end, .. }) => at = end,
            Some(Markup::UnterminatedComment) => at = lt + 1,
            Some(Markup::Tag(tag)) => {
                at = tag.range.end.max(lt + 1);
                if tag.closing || tag.name != "img" || !tag.terminated {
                    continue;
                }
                out.push_str(fragment.get(cursor..tag.range.start).unwrap_or_default());
                out.push_str(&rewrite_tag(fragment, &tag, &mut resolve));
                cursor = tag.range.end;
            }
        }
    }
    out.push_str(fragment.get(cursor..).unwrap_or_default());
    out
}

fn rewrite_tag(
    fragment: &str,
    tag: &super::markup::Tag,
    resolve: &mut impl FnMut(&str) -> Option<String>,
) -> String {
    let value_of = |range: &Option<std::ops::Range<usize>>| {
        range
            .clone()
            .and_then(|range| fragment.get(range))
            .unwrap_or_default()
    };
    let mut rewritten = String::new();
    let mut cursor = tag.range.start;
    for attribute in &tag.attributes {
        let value = value_of(&attribute.value);
        let replacement = match attribute.name.as_str() {
            "src" => match resolve(value) {
                Some(url) => {
                    let mut attr = String::from("src=\"");
                    escape_attribute(&url, &mut attr);
                    attr.push('"');
                    attr
                }
                None => return alt_text(fragment, tag),
            },
            "srcset" => String::new(),
            _ => continue,
        };
        let mut start = attribute.range.start;
        if replacement.is_empty() {
            while start > cursor
                && fragment
                    .as_bytes()
                    .get(start - 1)
                    .copied()
                    .is_some_and(is_html_whitespace)
            {
                start -= 1;
            }
        }
        rewritten.push_str(fragment.get(cursor..start).unwrap_or_default());
        rewritten.push_str(&replacement);
        cursor = attribute.range.end;
    }
    rewritten.push_str(fragment.get(cursor..tag.range.end).unwrap_or_default());
    rewritten
}

/// The `alt` of an `<img>` as text safe to put between tags.
fn alt_text(fragment: &str, tag: &super::markup::Tag) -> String {
    let mut text = String::new();
    if let Some(alt) = tag.attributes.iter().find(|a| a.name == "alt") {
        let value = alt
            .value
            .clone()
            .and_then(|range| fragment.get(range))
            .unwrap_or_default();
        escape_into(value, &mut text);
    }
    text
}

fn escape_attribute(url: &str, out: &mut String) {
    for c in url.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::rewrite_html_images;

    #[test]
    fn src_is_resolved_srcset_removed_and_unresolved_images_become_alt_text() {
        let keep = |url: &str| (url == "a.png").then(|| "x/封面 🙂.png".to_owned());
        assert_eq!(
            rewrite_html_images(
                "<p><img src=\"a.png\" srcset=\"b.png 2x\" alt=\"A\"></p>",
                keep
            ),
            "<p><img src=\"x/封面 🙂.png\" alt=\"A\"></p>"
        );
        assert_eq!(
            rewrite_html_images(
                "<IMG alt='a <b>' SRC=/etc/passwd>t<!-- <img src=a.png> -->",
                keep
            ),
            "a &lt;b&gt;t<!-- <img src=a.png> -->"
        );
        assert_eq!(
            rewrite_html_images("<img alt=x srcset=\"u 1x\">", keep),
            "<img alt=x>"
        );
        assert_eq!(
            rewrite_html_images("no tags < here", keep),
            "no tags < here"
        );
    }
}
