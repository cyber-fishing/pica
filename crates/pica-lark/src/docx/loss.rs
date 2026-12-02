//! What an overwrite may destroy: rich content of the current remote document
//! that Markdown cannot express. Listed for confirmation before any write.

use super::scan::prose_lines;
use super::transport::RawDoc;

/// A class of remote content at risk when the document is rebuilt from
/// Markdown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RichKind {
    /// Videos and other attachments (`<source>`).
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
    /// Comments attached to the document.
    Comments,
}

/// One class and how many items of it the remote document holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RichLoss {
    /// Content class.
    pub kind: RichKind,
    /// Number of items.
    pub count: usize,
}

const TAGS: &[(&str, RichKind)] = &[
    ("source", RichKind::Attachment),
    ("whiteboard", RichKind::Whiteboard),
    ("sheet", RichKind::Sheet),
    ("bitable", RichKind::Bitable),
    ("synced_reference", RichKind::SyncedBlock),
    ("synced_source", RichKind::SyncedBlock),
    ("chat_card", RichKind::ChatCard),
    ("task", RichKind::Task),
    ("okr", RichKind::Task),
];

/// Lists the rich content in `remote` that an overwrite would put at risk.
#[must_use]
pub fn detect_losses(remote: &RawDoc) -> Vec<RichLoss> {
    let mut counts: Vec<RichLoss> = Vec::new();
    let mut add = |kind: RichKind, count: usize| {
        if count == 0 {
            return;
        }
        match counts.iter_mut().find(|entry| entry.kind == kind) {
            Some(entry) => entry.count += count,
            None => counts.push(RichLoss { kind, count }),
        }
    };
    let prose: String = prose_lines(&remote.content)
        .into_iter()
        .map(|range| &remote.content[range])
        .collect();
    for (tag, kind) in TAGS {
        add(*kind, count_tag(&prose, tag));
    }
    add(RichKind::TableMedia, tables_with_media(&prose));
    add(RichKind::Comments, remote.comment_groups);
    counts
}

fn count_tag(text: &str, tag: &str) -> usize {
    let open = format!("<{tag}");
    text.match_indices(&open)
        .filter(|(index, _)| {
            text[index + open.len()..].starts_with([' ', '/', '>', '\n', '\t', '\r'])
        })
        .count()
}

fn tables_with_media(text: &str) -> usize {
    let mut count = 0;
    let mut cursor = 0;
    while let Some(start) = text[cursor..].find("<table") {
        let begin = cursor + start;
        let end = text[begin..]
            .find("</table>")
            .map_or(text.len(), |length| begin + length);
        let table = &text[begin..end];
        if ["<figure", "<source", "<img", "![", "feishu.cn/file/"]
            .iter()
            .any(|marker| table.contains(marker))
        {
            count += 1;
        }
        cursor = end.max(begin + 1);
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FileToken, RemoteVersion};

    fn doc(content: &str, comments: usize) -> RawDoc {
        RawDoc {
            document_id: FileToken::parse("doc1").expect("id"),
            revision: RemoteVersion::parse("3").expect("revision"),
            content: content.to_owned(),
            comment_groups: comments,
        }
    }

    #[test]
    fn videos_table_media_blocks_and_comments_are_listed() {
        let content = "<table><tr><td><figure view-type=\"Preview\"><source name=\"录屏 🙂.mp4\" token=\"t\"/></figure></td></tr></table>\n<table><tr><td>plain</td></tr></table>\n<whiteboard token=\"w\"/>\n<sheet token=\"s\"></sheet>\n<synced_reference a=\"1\"/>\n<sources/>\n";
        let losses = detect_losses(&doc(content, 2));
        let get = |kind| losses.iter().find(|l| l.kind == kind).map(|l| l.count);
        assert_eq!(get(RichKind::Attachment), Some(1));
        assert_eq!(
            get(RichKind::TableMedia),
            Some(1),
            "only the table with media counts"
        );
        assert_eq!(get(RichKind::Whiteboard), Some(1));
        assert_eq!(get(RichKind::Sheet), Some(1));
        assert_eq!(get(RichKind::SyncedBlock), Some(1));
        assert_eq!(get(RichKind::Comments), Some(2));
        assert_eq!(get(RichKind::Bitable), None, "<sources/> is not <source>");
    }

    #[test]
    fn plain_documents_and_code_samples_lose_nothing() {
        assert!(
            detect_losses(&doc(
                "# 标题\n\n- 列表 🙂\n![i](https://feishu.cn/file/x)\n",
                0
            ))
            .is_empty()
        );
        assert!(detect_losses(&doc("```\n<whiteboard token=\"w\"/>\n```\n", 0)).is_empty());
    }
}
