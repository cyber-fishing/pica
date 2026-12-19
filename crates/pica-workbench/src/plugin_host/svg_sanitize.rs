//! Conservative SVG markup validator for Layer 1 sandbox plugins.
//!
//! Rejects active script elements, XML DTD/ENTITY declarations, SMIL animation
//! triggers, inline `on*` event handlers (with arbitrary whitespace/namespace
//! prefixes), HTML-entity-obfuscated dangerous URI schemes, and external resource
//! references (`href`, `xlink:href`, `src`, CSS `url(...)`) while allowing
//! self-contained vector geometry and internal `#id` fragment references.

use super::protocol::SandboxAbort;

const FORBIDDEN_TAGS: &[&str] = &[
    "script",
    "foreignobject",
    "iframe",
    "object",
    "embed",
    "applet",
    "meta",
    "link",
    "base",
    "style",
    "animate",
    "animatemotion",
    "animatetransform",
    "set",
    "handler",
    "listener",
];

const LOCAL_FRAGMENT_ONLY_ATTRS: &[&str] =
    &["href", "src", "action", "formaction", "poster", "data"];

pub(super) fn validate_svg_markup(markup: &str) -> Result<(), SandboxAbort> {
    if markup.as_bytes().contains(&0) {
        return Err(SandboxAbort::InvalidUi(
            "SVG node contains NUL byte".to_owned(),
        ));
    }

    let bytes = markup.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(rel) = bytes[i..].iter().position(|&b| b == b'<') else {
            break;
        };
        i += rel + 1;
        skip_ws(bytes, &mut i);
        if i >= bytes.len() {
            return Err(SandboxAbort::InvalidUi(
                "SVG node contains unclosed tag".to_owned(),
            ));
        }

        if bytes[i..].starts_with(b"!--") {
            i += 3;
            let Some(end) = find_subslice(&bytes[i..], b"-->") else {
                return Err(SandboxAbort::InvalidUi(
                    "SVG node contains unclosed comment".to_owned(),
                ));
            };
            i += end + 3;
            continue;
        }

        if bytes[i] == b'!' {
            return Err(SandboxAbort::InvalidUi(
                "SVG node contains forbidden XML declaration or CDATA section".to_owned(),
            ));
        }

        if bytes[i] == b'?' {
            let start = i + 1;
            let Some(end) = find_subslice(&bytes[start..], b"?>") else {
                return Err(SandboxAbort::InvalidUi(
                    "SVG node contains unclosed processing instruction".to_owned(),
                ));
            };
            let target = std::str::from_utf8(&bytes[start..start + end])
                .unwrap_or_default()
                .trim_start()
                .to_ascii_lowercase();
            if !(target == "xml" || target.starts_with("xml ")) {
                return Err(SandboxAbort::InvalidUi(
                    "SVG node contains forbidden XML processing instruction".to_owned(),
                ));
            }
            i = start + end + 2;
            continue;
        }

        if bytes[i] == b'/' {
            let Some(end) = bytes[i..].iter().position(|&b| b == b'>') else {
                return Err(SandboxAbort::InvalidUi(
                    "SVG node contains unclosed closing tag".to_owned(),
                ));
            };
            i += end + 1;
            continue;
        }

        let name_start = i;
        while i < bytes.len() && is_name_byte(bytes[i]) {
            i += 1;
        }
        if i == name_start {
            return Err(SandboxAbort::InvalidUi(
                "SVG node contains malformed tag name".to_owned(),
            ));
        }
        let raw_tag = &markup[name_start..i];
        let local_tag = raw_tag
            .rsplit(':')
            .next()
            .unwrap_or(raw_tag)
            .to_ascii_lowercase();
        if FORBIDDEN_TAGS.contains(&local_tag.as_str()) {
            return Err(SandboxAbort::InvalidUi(format!(
                "SVG node contains forbidden <{local_tag}> element"
            )));
        }

        // Parse opening tag attributes until '>'.
        let mut closed = false;
        while i < bytes.len() {
            skip_ws(bytes, &mut i);
            if i >= bytes.len() {
                break;
            }
            if bytes[i] == b'>' {
                i += 1;
                closed = true;
                break;
            }
            if bytes[i] == b'/' {
                i += 1;
                continue;
            }

            let attr_start = i;
            while i < bytes.len() && is_name_byte(bytes[i]) {
                i += 1;
            }
            if i == attr_start {
                return Err(SandboxAbort::InvalidUi(
                    "SVG node contains malformed attribute syntax".to_owned(),
                ));
            }
            let raw_attr = &markup[attr_start..i];
            let local_attr = raw_attr
                .rsplit(':')
                .next()
                .unwrap_or(raw_attr)
                .to_ascii_lowercase();

            if is_event_handler_attr(&local_attr) {
                return Err(SandboxAbort::InvalidUi(format!(
                    "SVG node contains forbidden inline event handler `{raw_attr}`"
                )));
            }

            skip_ws(bytes, &mut i);
            let value = if i < bytes.len() && bytes[i] == b'=' {
                i += 1;
                skip_ws(bytes, &mut i);
                if i >= bytes.len() {
                    return Err(SandboxAbort::InvalidUi(
                        "SVG node contains truncated attribute value".to_owned(),
                    ));
                }
                if bytes[i] == b'"' || bytes[i] == b'\'' {
                    let quote = bytes[i];
                    i += 1;
                    let val_start = i;
                    let Some(end) = bytes[i..].iter().position(|&b| b == quote) else {
                        return Err(SandboxAbort::InvalidUi(
                            "SVG node contains unclosed attribute quote".to_owned(),
                        ));
                    };
                    i += end + 1;
                    &markup[val_start..val_start + end]
                } else {
                    let val_start = i;
                    while i < bytes.len()
                        && !bytes[i].is_ascii_whitespace()
                        && bytes[i] != b'>'
                        && bytes[i] != b'/'
                    {
                        i += 1;
                    }
                    &markup[val_start..i]
                }
            } else {
                ""
            };

            validate_attribute_value(&local_attr, value)?;
        }

        if !closed {
            return Err(SandboxAbort::InvalidUi(
                "SVG node contains unclosed opening tag".to_owned(),
            ));
        }
    }

    Ok(())
}

fn validate_attribute_value(local_attr: &str, raw_value: &str) -> Result<(), SandboxAbort> {
    let decoded = decode_html_entities(raw_value);
    let compact: String = decoded
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace() && !ch.is_control())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();

    for scheme in ["javascript:", "vbscript:", "data:", "file:"] {
        if compact.contains(scheme) {
            return Err(SandboxAbort::InvalidUi(format!(
                "SVG attribute `{local_attr}` contains forbidden URI scheme `{scheme}`"
            )));
        }
    }

    if LOCAL_FRAGMENT_ONLY_ATTRS.contains(&local_attr)
        && !compact.is_empty()
        && !(compact.starts_with('#') && !compact.contains(':') && !compact.contains("//"))
    {
        return Err(SandboxAbort::InvalidUi(format!(
            "SVG attribute `{local_attr}` references external or non-fragment resource"
        )));
    }

    if local_attr == "style" && (compact.contains("@import") || compact.contains("expression(")) {
        return Err(SandboxAbort::InvalidUi(
            "SVG style attribute contains forbidden CSS directive".to_owned(),
        ));
    }

    let mut search = compact.as_str();
    while let Some(pos) = search.find("url(") {
        let after = &search[pos + 4..];
        let trimmed = after.trim_start_matches(['"', '\'']);
        if !trimmed.starts_with('#') {
            return Err(SandboxAbort::InvalidUi(format!(
                "SVG attribute `{local_attr}` contains non-fragment url(...) reference"
            )));
        }
        search = after;
    }

    Ok(())
}

fn is_event_handler_attr(local_attr: &str) -> bool {
    local_attr.starts_with("on")
        && local_attr.len() > 2
        && local_attr[2..].bytes().all(|b| b.is_ascii_alphabetic())
}

fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.')
}

fn skip_ws(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && (bytes[*i].is_ascii_whitespace() || bytes[*i].is_ascii_control()) {
        *i += 1;
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some((decoded, consumed)) = parse_entity(&input[i + 1..])
        {
            out.push(decoded);
            i += 1 + consumed;
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_entity(rest: &str) -> Option<(char, usize)> {
    if let Some(num) = rest.strip_prefix('#') {
        let (radix, digits_str, prefix_len) =
            if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
                (16, hex, 2)
            } else {
                (10, num, 1)
            };
        let digit_len = digits_str
            .bytes()
            .take_while(|b| {
                if radix == 16 {
                    b.is_ascii_hexdigit()
                } else {
                    b.is_ascii_digit()
                }
            })
            .count();
        if digit_len == 0 {
            return None;
        }
        let code = u32::from_str_radix(&digits_str[..digit_len], radix).ok()?;
        let ch = char::from_u32(code)?;
        let semi = usize::from(digits_str.as_bytes().get(digit_len) == Some(&b';'));
        return Some((ch, prefix_len + digit_len + semi));
    }

    let semi = rest.find(';')?;
    let name = &rest[..semi];
    let ch = match name.to_ascii_lowercase().as_str() {
        "colon" => ':',
        "tab" => '\t',
        "newline" => '\n',
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => return None,
    };
    Some((ch, semi + 1))
}
