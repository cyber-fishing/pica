//! What an overwrite may destroy: content of the current remote document that
//! a rebuild from Markdown cannot be trusted to keep. Detection fails closed:
//! the whole text is read through the CST, and every tag or construct that is
//! not on an explicit allow-list is reported.

use pica_markdown::SyntaxKind;

use super::html::{Tag, elements, tags};
use super::normalize::split_title;
use super::syntax::{Scan, scan};
use super::transport::RawDoc;

/// A class of remote content at risk when the document is rebuilt from
/// Markdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RichKind {
    /// Images (rebuilt blocks lose size, crop and anchored comments).
    Image,
    /// Videos, audio and file attachments (`<source>`).
    Attachment,
    /// Tables that contain media.
    TableMedia,
    /// Whiteboards.
    Whiteboard,
    /// Embedded spreadsheets.
    Sheet,
    /// Embedded multi-dimensional tables.
    Bitable,
    /// Synced blocks.
    SyncedBlock,
    /// Chat cards.
    ChatCard,
    /// Tasks and OKRs.
    Task,
    /// Column layouts (`<grid>`).
    Layout,
    /// Embedded pages, HTML blocks and bookmarks.
    Embed,
    /// Mind notes.
    Mindnote,
    /// Mentions of people and documents.
    Mention,
    /// Structured data the text only references (`reference_map`).
    Reference,
    /// Comments attached to the document.
    Comments,
    /// Feishu media links the note could not keep locally; they are sent as
    /// token copies, which may fail.
    RemoteReference,
    /// Anything not known to survive; `names` says what was seen.
    Other,
}

/// One class, how many items of it are at risk and, for
/// [`RichKind::Other`], the tag or construct names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RichLoss {
    /// Content class.
    pub kind: RichKind,
    /// Number of items.
    pub count: usize,
    /// Sorted names of unknown tags or constructs.
    pub names: Vec<String>,
}

/// Tags known to round-trip through Markdown overwrite unchanged.
const SAFE_TAGS: &[&str] = &[
    "a",
    "b",
    "blockquote",
    "br",
    "checkbox",
    "code",
    "col",
    "colgroup",
    "del",
    "em",
    "figure",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "h7",
    "h8",
    "h9",
    "hr",
    "i",
    "latex",
    "li",
    "ol",
    "p",
    "pre",
    "s",
    "span",
    "strong",
    "table",
    "tbody",
    "td",
    "th",
    "thead",
    "title",
    "tr",
    "u",
    "ul",
];

/// Children counted with their parent.
const PART_TAGS: &[&str] = &["column", "okr-objective", "okr-key-result", "okr-progress"];

fn tag_kind(name: &str) -> Option<RichKind> {
    Some(match name {
        "img" => RichKind::Image,
        "source" => RichKind::Attachment,
        "whiteboard" => RichKind::Whiteboard,
        "sheet" => RichKind::Sheet,
        "bitable" => RichKind::Bitable,
        "synced_reference" | "synced_source" => RichKind::SyncedBlock,
        "chat_card" => RichKind::ChatCard,
        "task" | "okr" => RichKind::Task,
        "grid" => RichKind::Layout,
        "iframe" | "html5-block" | "bookmark" => RichKind::Embed,
        "mindnote" => RichKind::Mindnote,
        "cite" => RichKind::Mention,
        _ => return None,
    })
}

/// Markdown constructs the export writes and the import reads back as is.
fn safe_kind(kind: SyntaxKind) -> bool {
    use SyntaxKind as K;
    matches!(
        kind,
        K::Document
            | K::BlockQuote
            | K::List
            | K::ListItem
            | K::BlankLines
            | K::Paragraph
            | K::Heading
            | K::ThematicBreak
            | K::FencedCodeBlock
            | K::IndentedCodeBlock
            | K::MathBlock
            | K::HtmlBlock
            | K::Table
            | K::TableHeaderRow
            | K::TableDelimiterRow
            | K::TableBodyRow
            | K::TableCell
            | K::ContainerPrefix
            | K::HeadingMarker
            | K::QuoteMarker
            | K::ListMarker
            | K::TaskCheckbox
            | K::OpenFence
            | K::CloseFence
            | K::InfoString
            | K::CodeBody
            | K::OpenMathFence
            | K::CloseMathFence
            | K::MathBody
            | K::Destination
            | K::Title
            | K::InlineContent
            | K::Emphasis
            | K::Strong
            | K::Strikethrough
            | K::CodeSpan
            | K::InlineMath
            | K::Link
            | K::Image
            | K::LinkText
            | K::Autolink
            | K::InlineHtml
            | K::Escape
            | K::CharacterReference
            | K::HardBreak
            | K::SoftBreak
            | K::OpenDelim
            | K::CloseDelim
            | K::OpenMathDelim
            | K::CloseMathDelim
    )
}

/// Accumulates counts per class.
#[derive(Default)]
pub(super) struct Losses(Vec<RichLoss>);

impl From<Vec<RichLoss>> for Losses {
    fn from(losses: Vec<RichLoss>) -> Self {
        Self(losses)
    }
}

impl Losses {
    pub(super) fn add(&mut self, kind: RichKind, count: usize) {
        self.add_named(kind, count, None);
    }

    fn add_named(&mut self, kind: RichKind, count: usize, name: Option<String>) {
        if count == 0 {
            return;
        }
        let index = match self.0.iter().position(|entry| entry.kind == kind) {
            Some(index) => index,
            None => {
                self.0.push(RichLoss {
                    kind,
                    count: 0,
                    names: Vec::new(),
                });
                self.0.len() - 1
            }
        };
        let entry = &mut self.0[index];
        entry.count += count;
        if let Some(name) = name.filter(|name| !entry.names.contains(name)) {
            entry.names.push(name);
            entry.names.sort();
        }
    }

    pub(super) fn into_vec(self) -> Vec<RichLoss> {
        self.0
    }
}

/// Lists the content in `remote` that an overwrite would put at risk.
#[must_use]
pub fn detect_losses(remote: &RawDoc) -> Vec<RichLoss> {
    let (_, body) = split_title(&remote.content);
    let found = scan(body);
    let all = tags(body, &found);
    let mut losses = Losses::default();
    losses.add(RichKind::Image, found.images.len());
    count_tags(&all, &mut losses);
    losses.add(RichKind::TableMedia, tables_with_media(body, &found, &all));
    for kind in found.kinds.iter().filter(|kind| !safe_kind(**kind)) {
        losses.add_named(RichKind::Other, 1, Some(format!("{kind:?}")));
    }
    losses.add(RichKind::Reference, remote.references);
    losses.add(RichKind::Comments, remote.comment_groups);
    losses.into_vec()
}

fn count_tags(all: &[Tag], losses: &mut Losses) {
    for tag in all.iter().filter(|tag| !tag.closing) {
        let name = tag.name.as_str();
        if SAFE_TAGS.contains(&name) || PART_TAGS.contains(&name) {
            continue;
        }
        match tag_kind(name) {
            Some(kind) => losses.add(kind, 1),
            None => losses.add_named(RichKind::Other, 1, Some(format!("<{name}>"))),
        }
    }
}

fn tables_with_media(body: &str, found: &Scan, all: &[Tag]) -> usize {
    elements(all, "table")
        .iter()
        .filter(|table| {
            table
                .inner
                .iter()
                .any(|tag| matches!(tag.name.as_str(), "figure" | "source" | "img"))
                || found
                    .images
                    .iter()
                    .any(|image| table.range.contains(&image.range.start))
                || body[table.range.clone()].contains("/file/")
        })
        .count()
}

#[cfg(test)]
mod tests;
