//! Desktop clipboard representations. GPUI 0.3.14 exposes text and encoded
//! images but not HTML, so production uses the native clipboard for
//! `text/plain + text/html`; deterministic GPUI tests carry HTML in metadata.

use clipboard_rs::{Clipboard, ClipboardContent, ClipboardContext, ContentFormat};
use gpui::{App, ClipboardEntry, ClipboardItem, Image};

const TEST_METADATA_KEY: &str = "dev.pica.clipboard.html";

pub(crate) struct ClipboardData {
    pub plain: Option<String>,
    pub html: Option<String>,
    pub image: Option<Image>,
}

/// Writes both semantic representations. A native rich-clipboard failure never
/// loses the copy: GPUI still writes the exact Markdown as plain text and the
/// returned warning is shown to the user.
pub(crate) fn write(cx: &mut App, plain: String, html: Option<String>) -> Option<String> {
    if cx.is_test() {
        let item = match html {
            Some(html) => ClipboardItem::new_string_with_metadata(
                plain,
                serde_json::json!({ TEST_METADATA_KEY: html }).to_string(),
            ),
            None => ClipboardItem::new_string(plain),
        };
        cx.write_to_clipboard(item);
        return None;
    }
    let Some(html) = html else {
        cx.write_to_clipboard(ClipboardItem::new_string(plain));
        return None;
    };
    let rich = ClipboardContext::new().and_then(|context| {
        context.set(vec![
            ClipboardContent::Text(plain.clone()),
            ClipboardContent::Html(html),
        ])?;
        if context.has(ContentFormat::Text) && context.has(ContentFormat::Html) {
            Ok(())
        } else {
            Err("the native clipboard did not retain both text formats".into())
        }
    });
    match rich {
        Ok(()) => None,
        Err(error) => {
            cx.write_to_clipboard(ClipboardItem::new_string(plain));
            Some(format!(
                "Rich HTML copy failed; plain Markdown was copied instead: {error}"
            ))
        }
    }
}

pub(crate) fn read(cx: &App) -> ClipboardData {
    let item = cx.read_from_clipboard();
    let image = item.as_ref().and_then(|item| {
        item.entries.iter().find_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(image.clone()),
            _ => None,
        })
    });
    if cx.is_test() {
        let html = item
            .as_ref()
            .and_then(ClipboardItem::metadata)
            .and_then(|metadata| serde_json::from_str::<serde_json::Value>(metadata).ok())
            .and_then(|metadata| {
                metadata
                    .get(TEST_METADATA_KEY)
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned)
            });
        return ClipboardData {
            plain: item.as_ref().and_then(ClipboardItem::text),
            html,
            image,
        };
    }
    let native = ClipboardContext::new().map(|context| {
        (
            context.get_text().ok(),
            context.get_html().ok().filter(|html| !html.is_empty()),
        )
    });
    let (native_plain, html) = native.unwrap_or((None, None));
    ClipboardData {
        plain: native_plain.or_else(|| item.as_ref().and_then(ClipboardItem::text)),
        html,
        image,
    }
}
