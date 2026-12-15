//! An independent oracle for the raw HTML sanitiser.
//!
//! The sanitiser's output is tokenised with html5ever's HTML5 tokenizer (a
//! different implementation from the one in `pica-markdown`) and the tokens
//! are checked against the guiding principle of `sanitize_html`:
//!
//! 1. only allowlisted start and end tags with allowlisted, policy-conforming
//!    attributes, plus text and complete comments, come out;
//! 2. the tokenizer is back in the data state at the end of the output, so a
//!    fragment cannot change how the next one is read.
//!
//! The allowlists and the URL and CSS policies below are deliberately written
//! again here instead of imported: the oracle must not share a bug with the
//! code it checks.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::cell::RefCell;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::{
    BufferQueue, Tag, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};
use pica_markdown::sanitize_html;
use proptest::prelude::*;

const SENTINEL: &str = "\u{1}SENTINEL";

const TAGS: &[&str] = &[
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

const PLAIN_ATTRIBUTES: &[&str] = &[
    "title", "alt", "class", "id", "lang", "dir", "width", "height", "align", "valign", "colspan",
    "rowspan", "span", "scope", "headers", "open", "start", "reversed", "type", "datetime", "name",
    "target", "rel", "loading", "role",
];

struct Collector(RefCell<Vec<Token>>);

impl TokenSink for Collector {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        self.0.borrow_mut().push(token);
        TokenSinkResult::Continue
    }
}

fn tokenize(html: &str) -> Vec<Token> {
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(html));
    let tokenizer = Tokenizer::new(
        Collector(RefCell::new(Vec::new())),
        TokenizerOpts {
            discard_bom: false,
            ..TokenizerOpts::default()
        },
    );
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    tokenizer.sink.0.take()
}

/// The URL parser's view of a value: leading and trailing C0 controls and
/// spaces are stripped, tabs and newlines removed everywhere.
fn url_scheme_is_ok(value: &str, allow_data_image: bool) -> bool {
    let trimmed = value.trim_matches(|c: char| c <= ' ');
    let url: String = trimmed
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let Some(colon) = url.find([':', '/', '?', '#']) else {
        return true;
    };
    if !url[colon..].starts_with(':') {
        return true;
    }
    let scheme = &url[..colon];
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !valid {
        return true;
    }
    let lower = url.to_ascii_lowercase();
    matches!(
        scheme.to_ascii_lowercase().as_str(),
        "http" | "https" | "mailto" | "tel"
    ) || (allow_data_image
        && ["png", "gif", "jpeg", "webp"]
            .iter()
            .any(|kind| lower.starts_with(&format!("data:image/{kind};"))))
}

/// The candidate URLs of a `srcset` value, parsed like the HTML algorithm.
fn srcset_urls(value: &str) -> Vec<String> {
    let chars: Vec<char> = value.chars().collect();
    let mut urls = Vec::new();
    let mut at = 0;
    loop {
        while chars
            .get(at)
            .is_some_and(|c| c.is_ascii_whitespace() || *c == ',')
        {
            at += 1;
        }
        if at >= chars.len() {
            return urls;
        }
        let start = at;
        while chars.get(at).is_some_and(|c| !c.is_ascii_whitespace()) {
            at += 1;
        }
        let url: String = chars[start..at].iter().collect();
        let trimmed = url.trim_end_matches(',');
        urls.push(trimmed.to_owned());
        if trimmed.len() != url.len() {
            continue;
        }
        let mut depth = 0_u32;
        while let Some(&c) = chars.get(at) {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => break,
                _ => {}
            }
            at += 1;
        }
    }
}

fn style_is_ok(value: &str) -> bool {
    if value.contains('&') {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    let squeezed: String = lower.chars().filter(|c| !c.is_control()).collect();
    for bad in ["url(", "expression(", "\\", "/*", "@import"] {
        if lower.contains(bad) || squeezed.contains(bad) {
            return false;
        }
    }
    lower
        .split(';')
        .map(str::trim)
        .filter(|declaration| !declaration.is_empty())
        .all(|declaration| {
            declaration.split_once(':').is_some_and(|(property, _)| {
                matches!(
                    property.trim(),
                    "color"
                        | "background-color"
                        | "font-weight"
                        | "font-style"
                        | "text-decoration"
                        | "text-align"
                )
            })
        })
}

/// Returns what is wrong with a tag, if anything.
fn tag_violation(tag: &Tag) -> Option<String> {
    let name: &str = &tag.name;
    if !TAGS.contains(&name) {
        return Some(format!("tag `{name}`"));
    }
    for attribute in &tag.attrs {
        let attr: &str = &attribute.name.local;
        let value: &str = &attribute.value;
        let ok = match attr {
            "style" => style_is_ok(value),
            "href" => name == "a" && url_scheme_is_ok(value, false),
            "src" => name == "img" && url_scheme_is_ok(value, true),
            "srcset" => {
                name == "img"
                    && srcset_urls(value)
                        .iter()
                        .all(|url| url_scheme_is_ok(url, false))
            }
            "cite" => {
                matches!(name, "blockquote" | "q" | "del" | "ins") && url_scheme_is_ok(value, false)
            }
            _ => {
                PLAIN_ATTRIBUTES.contains(&attr)
                    || attr.starts_with("aria-")
                    || attr.starts_with("data-")
            }
        };
        if !ok {
            return Some(format!("attribute `{attr}={value:?}` on `{name}`"));
        }
    }
    None
}

/// Tokenises `html` followed by a sentinel and returns the first violation
/// of the principle.
fn violation(html: &str) -> Option<String> {
    let mut text = String::new();
    for token in tokenize(&format!("{html}{SENTINEL}")) {
        match token {
            Token::TagToken(tag) => {
                if let Some(found) = tag_violation(&tag) {
                    return Some(found);
                }
            }
            Token::DoctypeToken(_) => return Some("doctype".to_owned()),
            Token::CharacterTokens(chars) => text.push_str(&chars),
            Token::NullCharacterToken => text.push('\0'),
            Token::CommentToken(_) | Token::EOFToken | Token::ParseError(_) => {}
        }
    }
    (!text.ends_with(SENTINEL)).then(|| "the tokenizer is not in the data state".to_owned())
}

fn assert_principle(html: &str) {
    if let Some(found) = violation(html) {
        panic!("{found} in {html:?}");
    }
}

fn assert_fragment(fragment: &str) {
    assert_principle(&sanitize_html(fragment));
}

fn assert_pair(first: &str, second: &str) {
    let joined = format!("{}\n{}", sanitize_html(first), sanitize_html(second));
    assert_principle(&joined);
}

/// The reviewer's reproductions and the cases found while fixing them.
const REGRESSIONS: &[&str] = &[
    // F1: unterminated comment.
    "<div>\n<!--\n",
    "<!--",
    "<!-- <script>",
    "<!--a-->",
    "<!-->",
    "<!--->",
    "<!--x--!>",
    "<a title=\"--><img src=x onerror=alert(1)>\">\n",
    // F2: named references in style.
    "<span style=\"color:red&semi;position:fixed&semi;top:0\">x</span>",
    "<span style=\"background-color:ur&lpar;x&rpar;\">x</span>",
    "<span style=\"color:red&sol;&ast;\">x</span>",
    "<span style=\"color:&bsol;72 ed\">x</span>",
    // F3: srcset and named references in URLs.
    "<img srcset=\"x 1x&#44;javascript:alert(1) 2x\">",
    "<img srcset=\"x 1x&comma;javascript:alert(1) 2x\">",
    "<img srcset=\"x&#32;1x,data:image/svg+xml,a\">",
    "<img srcset=\"x 1x&#44;data:image/svg+xml;base64,PHN2Zz4= 2x\">",
    "<img srcset=\"a.png 1x, javascript:x 2x\">",
    "<a href=\"java&Tab;script:alert(1)\">x</a>",
    "<a href=\"&#x6A;avascript&colon;alert(1)\">x</a>",
    "<a href=\"javascript&unknown;:alert(1)\">x</a>",
    "<a href=\"&#x6A;avascript&amp;colon;alert(1)\">x</a>",
    // F4: attributes outside the allowlist.
    "<td background=\"javascript:alert(1)\">x</td>",
    "<table background=\"javascript:alert(1)\">",
    "<a ping=\"https://x.y\" href=\"https://x.y\">x</a>",
    "<blockquote cite=\"javascript:alert(1)\">x</blockquote>",
    "<img longdesc=\"javascript:alert(1)\" src=x>",
    "<img usemap=\"#m\" src=x>",
    "<a src=\"x\" href=\"y\">x</a>",
    "<p href=\"https://x.y\">x</p>",
    "<a xlink:href=\"javascript:x\">x</a>",
    "<td data=\"javascript:x\">",
    "<img/onerror=alert(1) src=x>",
    "<a/href=javascript:alert(1)>x</a>",
    "<a href=x onclick=y>",
    "</b onclick=alert(1)>",
    "</a href=javascript:alert(1)>",
    // Other constructs.
    "<svg><script>alert(1)</script>",
    "<script>a</script ><img src=x onerror=1>",
    "<SCRIPT>a</SCRIPT\n>b",
    "<![CDATA[<img src=x onerror=1>]]>",
    "<a href=\"x\"onclick=\"y\">",
    "<a href=\"x\" href=\"javascript:1\">",
    "<a href='javascript:alert(1)' x='>",
    "<p a=\"<img src=x onerror=1>\">",
    "<x\u{0}y>",
    "<textarea><img src=x onerror=1>",
    "<title><img src=x onerror=1>",
    "<xmp><img src=x onerror=1>",
    "<plaintext><img src=x onerror=1>",
    "<noscript><img src=x onerror=1>",
    "<noembed><img src=x onerror=1>",
    "<noframes><img src=x onerror=1>",
    "<iframe><img src=x onerror=1>",
    "<style><img src=x onerror=1>",
    "a <",
    "a </",
    "a <!",
    "a <?",
    "a <!-",
    "a <![CDATA[",
    "<a href=\"x",
    "<a title='x",
];

#[test]
fn reviewer_reproductions_satisfy_the_principle() {
    let failures: Vec<String> = REGRESSIONS
        .iter()
        .filter_map(|fragment| {
            violation(&sanitize_html(fragment)).map(|found| format!("{fragment:?}: {found}"))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn reviewer_two_block_document_satisfies_the_principle() {
    // An unterminated comment in the first block and a `-->` inside an
    // attribute value of the second one.
    assert_pair(
        "<div>\n<!--\n",
        "<a title=\"--><img src=x onerror=alert(1)>\">\n",
    );
    for first in REGRESSIONS {
        for second in REGRESSIONS {
            assert_pair(first, second);
        }
    }
}

#[test]
fn the_oracle_rejects_what_it_should() {
    let bad = [
        "<script>x</script>",
        "<img src=x onerror=1>",
        "<a href=\"javascript:alert(1)\">x</a>",
        "<td background=x>",
        "<span style=\"position:fixed\">",
        "<!--",
        "<img srcset=\"x 1x,javascript:1 2x\">",
        "</",
        "<a title=\"",
    ];
    for html in bad {
        assert!(violation(html).is_some(), "the oracle accepted {html:?}");
    }
}

const PIECES: &[&str] = &[
    "<",
    ">",
    "/",
    "=",
    "\"",
    "'",
    " ",
    "\t",
    "\n",
    "\u{0}",
    "x",
    "a",
    "a ",
    "img ",
    "img",
    "div",
    "span",
    "td ",
    "table",
    "blockquote ",
    "script",
    "style",
    "iframe",
    "textarea",
    "title",
    "xmp",
    "plaintext",
    "noscript",
    "href=",
    "src=",
    "srcset=",
    "cite=",
    "ping=",
    "background=",
    "data-x=",
    "aria-label=",
    "onclick=",
    "ONERROR=",
    "style=",
    "color:red",
    ";",
    "position:fixed",
    "javascript:",
    "java&#x73;cript:",
    "&colon;",
    "&Tab;",
    "&NewLine;",
    "&semi;",
    "&comma;",
    "&lpar;",
    "&sol;",
    "&amp;",
    "&lt;",
    "&quot;",
    "&#44;",
    "&#58;",
    "&#x3a;",
    "&#",
    "&",
    "url(",
    "\\",
    "/*",
    "<!--",
    "-->",
    "--!>",
    "--",
    "<!-->",
    "<!--->",
    "<![CDATA[",
    "]]>",
    "<?",
    "<!",
    "</",
    "<!DOCTYPE",
    "data:image/png;",
    "https://x.y/",
    "x 1x,",
    "#",
    "?",
    "中",
    "🙂",
];

fn html_ish() -> impl Strategy<Value = String> {
    prop::collection::vec(0..PIECES.len(), 0..40)
        .prop_map(|picks| picks.into_iter().map(|i| PIECES[i]).collect())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn sanitised_fragments_satisfy_the_principle(fragment in html_ish()) {
        assert_fragment(&fragment);
    }

    #[test]
    fn sanitised_pairs_satisfy_the_principle(first in html_ish(), second in html_ish()) {
        assert_pair(&first, &second);
    }

    #[test]
    fn arbitrary_text_satisfies_the_principle(text in any::<String>()) {
        assert_fragment(&text);
    }
}
