use super::*;
use crate::types::{FileToken, RemoteVersion};

fn doc(content: &str, comments: usize, references: usize) -> RawDoc {
    RawDoc {
        document_id: FileToken::parse("doc1").expect("id"),
        revision: RemoteVersion::parse("3").expect("revision"),
        content: content.to_owned(),
        comment_groups: comments,
        references,
    }
}

fn get(losses: &[RichLoss], kind: RichKind) -> Option<usize> {
    losses.iter().find(|l| l.kind == kind).map(|l| l.count)
}

#[test]
fn media_blocks_references_and_comments_are_listed() {
    let content = "<table><tr><td><figure view-type=\"Preview\"><source name=\"录屏 🙂.mp4\" token=\"t\"/></figure></td></tr></table>\n\n<table><tr><td>plain</td></tr></table>\n\n<whiteboard token=\"w\"></whiteboard>\n\n<sheet token=\"s\"></sheet>\n\npara <synced_reference a=\"1\"/> <sources/>\n";
    let losses = detect_losses(&doc(content, 2, 4));
    assert_eq!(get(&losses, RichKind::Attachment), Some(1));
    assert_eq!(
        get(&losses, RichKind::TableMedia),
        Some(1),
        "only the table with media"
    );
    assert_eq!(get(&losses, RichKind::Whiteboard), Some(1));
    assert_eq!(get(&losses, RichKind::Sheet), Some(1));
    assert_eq!(get(&losses, RichKind::SyncedBlock), Some(1));
    assert_eq!(get(&losses, RichKind::Reference), Some(4));
    assert_eq!(get(&losses, RichKind::Comments), Some(2));
    let other = losses
        .iter()
        .find(|l| l.kind == RichKind::Other)
        .expect("other");
    assert_eq!(other.names, ["<sources>"], "<sources/> is not <source>");
}

#[test]
fn a_document_of_only_images_is_not_a_silent_overwrite() {
    let losses = detect_losses(&doc(
        "<title>图</title>\n![a](https://x.feishu.cn/file/t1)\n\n<img src=\"t2\"/>\n",
        0,
        0,
    ));
    assert_eq!(get(&losses, RichKind::Image), Some(2));
}

#[test]
fn unknown_tags_and_constructs_fail_closed() {
    let content = "<grid><column><p>左</p></column></grid>\n\n<iframe src=\"x\"></iframe>\n\n<mindnote token=\"m\"/>\n\n<cite type=\"user\" user-id=\"u\"/>\n\n<button>b</button>\n\n[^1]: note\n";
    let losses = detect_losses(&doc(content, 0, 0));
    assert_eq!(get(&losses, RichKind::Layout), Some(1));
    assert_eq!(get(&losses, RichKind::Embed), Some(1));
    assert_eq!(get(&losses, RichKind::Mindnote), Some(1));
    assert_eq!(get(&losses, RichKind::Mention), Some(1));
    let other = losses
        .iter()
        .find(|l| l.kind == RichKind::Other)
        .expect("other");
    assert!(other.names.contains(&"<button>".to_owned()), "{other:?}");
    assert!(
        other.names.iter().any(|name| name.contains("Footnote")),
        "{other:?}"
    );
}

#[test]
fn plain_documents_and_code_samples_lose_nothing() {
    let plain = "# 标题\n\n- 列表 🙂\n\n**粗** `<whiteboard/>` \\<sheet/>\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
    assert!(detect_losses(&doc(plain, 0, 0)).is_empty());
    let code = "```\n<whiteboard token=\"w\"/>\n![x](https://x.feishu.cn/file/t)\n```\n";
    assert!(detect_losses(&doc(code, 0, 0)).is_empty());
}
