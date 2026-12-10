//! Lowering audio and video embeds (see `docs/architecture.zh-CN.md` §6).
//!
//! `![alt](clip.mp4)` is an `Image` node in the AST. Whether its target is an
//! image, audio or video is decided by content probing during resource
//! materialisation, which is where this crate already reads files. HTML-family
//! writers get a `<video>` / `<audio>` element; every other format gets a link
//! to the original path, so no writer is asked to place a movie in a page.

use std::fs::File;
use std::path::Path;

use pica_media::{MediaKind, probe_reader};
use pica_workspace::uri::decode_link_component_lossy;
use serde_json::{Value, json};

/// The content kind of the file at `path`, or `None` when it is not a
/// recognised image, audio or video container (or cannot be read).
pub(crate) fn probe_file(path: &Path) -> Option<MediaKind> {
    let mut file = File::open(path).ok()?;
    probe_reader(&mut file)
        .ok()
        .flatten()
        .map(|probe| probe.kind)
}

/// The node an audio or video embed becomes. `embedded` is the materialised
/// path for writers that embed (HTML, EPUB); `None` selects the link fallback.
pub(crate) fn lower(
    kind: MediaKind,
    alt: &Value,
    destination: &str,
    title: &str,
    embedded: Option<&str>,
) -> Value {
    let label = plain_text(alt);
    match embedded {
        Some(src) => json!({
            "t": "RawInline",
            "c": ["html", element(kind, src, &label_or_name(&label, destination))],
        }),
        None => {
            let content = if label.is_empty() {
                json!([{"t": "Str", "c": file_name(destination)}])
            } else {
                alt.clone()
            };
            json!({
                "t": "Link",
                "c": [["", [], []], content, [destination, title]],
            })
        }
    }
}

fn element(kind: MediaKind, src: &str, label: &str) -> String {
    let tag = if kind == MediaKind::Audio {
        "audio"
    } else {
        "video"
    };
    format!(
        "<{tag} controls preload=\"metadata\" src=\"{}\">{}</{tag}>",
        escape(src),
        escape(label)
    )
}

fn label_or_name(label: &str, destination: &str) -> String {
    if label.is_empty() {
        file_name(destination)
    } else {
        label.to_owned()
    }
}

/// The last path segment of a destination, percent-decoded, without query or
/// fragment.
fn file_name(destination: &str) -> String {
    let path = destination.split(['?', '#']).next().unwrap_or_default();
    let name = path.rsplit('/').next().unwrap_or(path);
    decode_link_component_lossy(name)
}

/// The text of an inline list, spaces and breaks as single spaces.
fn plain_text(inlines: &Value) -> String {
    let mut out = String::new();
    collect(inlines, &mut out);
    out
}

fn collect(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect(item, out)),
        Value::Object(map) => match map.get("t").and_then(Value::as_str) {
            Some("Str") => out.push_str(map["c"].as_str().unwrap_or_default()),
            Some("Space" | "SoftBreak" | "LineBreak") => out.push(' '),
            Some("Code") => out.push_str(map["c"][1].as_str().unwrap_or_default()),
            _ => {
                if let Some(content) = map.get("c") {
                    collect(content, out);
                }
            }
        },
        _ => {}
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alt(text: &str) -> Value {
        json!([{"t": "Str", "c": text}, {"t": "Space"}, {"t": "Str", "c": "<b>"}])
    }

    #[test]
    fn html_gets_a_media_element_with_escaped_text() {
        let node = lower(
            MediaKind::Video,
            &alt("a\"b"),
            "v.mp4",
            "",
            Some(".pica-generated/media-0.mp4"),
        );
        assert_eq!(node["t"], "RawInline");
        assert_eq!(
            node["c"][1],
            "<video controls preload=\"metadata\" src=\".pica-generated/media-0.mp4\">a&quot;b &lt;b&gt;</video>"
        );
        let audio = lower(
            MediaKind::Audio,
            &json!([]),
            "录音%20一.m4a",
            "",
            Some("x.m4a"),
        );
        assert!(audio["c"][1].as_str().unwrap().contains("<audio controls"));
        assert!(
            audio["c"][1]
                .as_str()
                .unwrap()
                .contains(">录音 一.m4a</audio>")
        );
    }

    #[test]
    fn other_formats_get_a_link_to_the_original_path() {
        let node = lower(MediaKind::Video, &alt("clip"), "视频/a%20b.mp4", "t", None);
        assert_eq!(node["t"], "Link");
        assert_eq!(node["c"][2], json!(["视频/a%20b.mp4", "t"]));
        assert_eq!(node["c"][1], alt("clip"));
        let bare = lower(MediaKind::Audio, &json!([]), "dir/a%20b.wav#t=3", "", None);
        assert_eq!(bare["c"][1], json!([{"t": "Str", "c": "a b.wav"}]));
    }
}
