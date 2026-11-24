//! The policy for attribute values: URLs and inline styles.

/// URL schemes that links and resources may use.
const ALLOWED_SCHEMES: &[&str] = &["http", "https", "mailto", "tel"];

/// `data:` image types that `img src` may use.
const ALLOWED_DATA_PREFIXES: &[&str] = &[
    "data:image/png;",
    "data:image/gif;",
    "data:image/jpeg;",
    "data:image/webp;",
];

/// The only CSS properties an inline style may set.
const ALLOWED_STYLE_PROPERTIES: &[&str] = &[
    "color",
    "background-color",
    "font-weight",
    "font-style",
    "text-decoration",
    "text-align",
];

/// CSS fragments that can load resources or run code.
const FORBIDDEN_STYLE_FRAGMENTS: &[&str] = &["url(", "expression(", "\\", "/*", "@import"];

/// The stand-in for a named reference that is not decoded: it is not a valid
/// scheme character, which is all the checks need to know about it.
const OPAQUE: char = '\u{FFFD}';

/// Decodes the character references of an attribute value as far as the
/// checks need.
///
/// Numeric references are decoded exactly. Of the named references only
/// `&Tab;`, `&NewLine;` and `&colon;` can influence a URL scheme (no
/// reference produces an ASCII letter or digit), so those are decoded and
/// every other terminated name becomes [`OPAQUE`].
pub(super) fn decode_references(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(amp) = rest.find('&') {
        out.push_str(rest.get(..amp).unwrap_or_default());
        let after = rest.get(amp + 1..).unwrap_or_default();
        let (decoded, used) = decode_one(after);
        match decoded {
            Some(c) => out.push(c),
            None => out.push('&'),
        }
        rest = after.get(used..).unwrap_or_default();
    }
    out.push_str(rest);
    out
}

/// Decodes the reference that starts right after an `&`; returns the
/// character and how many bytes of `after` it used.
fn decode_one(after: &str) -> (Option<char>, usize) {
    if let Some(numeric) = after.strip_prefix('#') {
        let (radix, digits) = match numeric.strip_prefix(['x', 'X']) {
            Some(hex) => (16, hex),
            None => (10, numeric),
        };
        let count = digits.chars().take_while(|c| c.is_digit(radix)).count();
        if count == 0 {
            return (None, 0);
        }
        let value = digits
            .chars()
            .take(count)
            .filter_map(|c| c.to_digit(radix))
            .fold(0_u32, |acc, digit| {
                acc.saturating_mul(radix)
                    .saturating_add(digit)
                    .min(0x11_0000)
            });
        let c = char::from_u32(value)
            .filter(|&c| c != '\0')
            .unwrap_or(OPAQUE);
        let prefix = if radix == 16 { 2 } else { 1 };
        let semicolon = usize::from(digits.get(count..).is_some_and(|r| r.starts_with(';')));
        return (Some(c), prefix + count + semicolon);
    }
    let len = after
        .chars()
        .take_while(char::is_ascii_alphanumeric)
        .count();
    if len == 0 || !after.get(len..).is_some_and(|r| r.starts_with(';')) {
        return (None, 0);
    }
    let c = match after.get(..len) {
        Some("Tab") => '\t',
        Some("NewLine") => '\n',
        Some("colon") => ':',
        _ => OPAQUE,
    };
    (Some(c), len + 1)
}

/// Returns `true` when `value` is a URL a browser may load or follow.
///
/// ASCII whitespace and control characters are ignored and character
/// references are decoded before the scheme is read, so obfuscated schemes
/// like `java&#x73;cript:` are seen for what they are. Relative URLs and
/// fragments are safe. `data:` image URLs are safe only when
/// `allow_data_image` is set.
pub(super) fn is_safe_url(value: &str, allow_data_image: bool) -> bool {
    let cleaned: String = decode_references(value)
        .chars()
        .filter(|c| !c.is_ascii_control() && *c != ' ')
        .collect();
    let Some(colon) = cleaned.find([':', '/', '?', '#']) else {
        return true;
    };
    if !cleaned
        .get(colon..)
        .is_some_and(|rest| rest.starts_with(':'))
    {
        return true;
    }
    let scheme = cleaned.get(..colon).unwrap_or_default();
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    if !valid {
        return true;
    }
    let lower = cleaned.to_ascii_lowercase();
    ALLOWED_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str())
        || (allow_data_image
            && ALLOWED_DATA_PREFIXES
                .iter()
                .any(|prefix| lower.starts_with(prefix)))
}

/// Returns `true` when every candidate URL of a `srcset` value is safe.
pub(super) fn is_safe_srcset(value: &str) -> bool {
    value.split(',').all(|candidate| {
        candidate
            .split_whitespace()
            .next()
            .is_none_or(|url| is_safe_url(url, false))
    })
}

/// Returns `true` when an inline style only sets allowed properties to
/// values that cannot load resources or run code.
pub(super) fn is_safe_style(value: &str) -> bool {
    let decoded = decode_references(value).to_ascii_lowercase();
    let squeezed: String = decoded.chars().filter(|c| !c.is_ascii_control()).collect();
    if FORBIDDEN_STYLE_FRAGMENTS
        .iter()
        .any(|fragment| decoded.contains(fragment) || squeezed.contains(fragment))
    {
        return false;
    }
    decoded
        .split(';')
        .map(str::trim)
        .filter(|declaration| !declaration.is_empty())
        .all(|declaration| {
            declaration
                .split_once(':')
                .is_some_and(|(property, _)| ALLOWED_STYLE_PROPERTIES.contains(&property.trim()))
        })
}
