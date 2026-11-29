//! Regressions for the privacy rules of `.pica-site.toml` and front matter
//! (#231 review): when unsure, a document stays off the site.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::Rope;
use pica_markdown::{DialectFlags, SyntaxTree};
use pica_workspace::{HiddenBy, SiteVisibility, page_hidden_by_front_matter};

fn parse(text: &str) -> SiteVisibility {
    SiteVisibility::parse(text).unwrap()
}

fn hides(text: &str) -> bool {
    let source = Rope::from(text);
    let tree = SyntaxTree::parse(&source, DialectFlags::pica());
    page_hidden_by_front_matter(&tree, &source)
}

#[test]
fn an_entry_without_a_slash_hides_a_folder_of_that_name() {
    let mut config = parse(r#"hidden = ["私人 🙂"]"#);
    assert!(config.is_hidden("私人 🙂/深/a.md"));
    assert_eq!(
        config.hidden_by("私人 🙂/a.md"),
        Some(HiddenBy::Folder("私人 🙂".into()))
    );
    config.set_folder_hidden("私人 🙂", false);
    assert!(!config.is_hidden("私人 🙂/a.md"));
    assert!(config.is_empty());
}

#[test]
fn unhiding_removes_both_spellings() {
    let mut config = parse(r#"hidden = ["x", "x/"]"#);
    config.set_file_hidden("x", false);
    assert!(config.is_empty());
}

#[test]
fn entries_match_in_nfc_whatever_the_file_name_spelling() {
    let nfd = "e\u{301}.md";
    let nfc = "\u{e9}.md";
    let list = |entry: &str| format!("hidden = [{}]", toml::Value::String(entry.to_owned()));
    assert!(parse(&list(nfc)).is_hidden(nfd));
    assert!(parse(&list(nfd)).is_hidden(nfc));
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
fn entries_ignore_letter_case_on_case_insensitive_systems() {
    assert!(parse(r#"hidden = ["Private/"]"#).is_hidden("private/a.md"));
}

#[test]
fn front_matter_keys_and_values_fail_closed() {
    for text in [
        "---\nPublish: false\n---\n",
        "---\nDRAFT: true\n---\n",
        "---\npublish: no\n---\n",
        "---\npublish: OFF\n---\n",
        "---\ndraft: Yes\n---\n",
        "---\npublish: maybe\n---\n",
        "---\npublish: 0\n---\n",
        "---\ndraft:\n---\n",
        "---\npublish: [\n---\n",
        "---\n- just\n- a list\n---\n",
        "---\npublish: false\n",
    ] {
        assert!(hides(&format!("{text}正文\n")), "{text:?}");
    }
    for text in [
        "---\npublish: true\ndraft: false\n---\n",
        "---\npublish: Yes\ndraft: NO\n---\n",
        "---\ntitle: 🙂\n---\n",
        "没有 front matter\n",
    ] {
        assert!(!hides(&format!("{text}正文\n")), "{text:?}");
    }
}
