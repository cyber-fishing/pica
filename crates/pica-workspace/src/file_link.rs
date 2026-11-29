//! Markdown links to workspace files, for files dropped onto a document.

use std::path::Path;

use crate::path::WorkspacePath;
use crate::rename::relative_path;
use crate::session::WorkspaceSession;
use crate::uri::encode_markdown_path;

impl WorkspaceSession {
    /// The Markdown link `[file name](relative/destination)` from `document`
    /// to the regular file at `source`, with the destination relative to the
    /// document's folder and percent-encoded the way the workspace index
    /// decodes it. `None` when `source` is not a regular file inside the
    /// workspace sandbox.
    #[must_use]
    pub fn file_link(&self, document: &WorkspacePath, source: &Path) -> Option<String> {
        if !source.is_file() {
            return None;
        }
        let target = self.resolve(source.to_str()?).ok()?;
        let relative = relative_path(document.parent().as_ref(), Some(&target));
        let label = escape_label(target.file_name());
        Some(format!("[{label}]({})", encode_markdown_path(&relative)))
    }
}

/// Backslash-escapes every ASCII punctuation character that could start
/// emphasis, code, HTML, math, an entity or another construct, so the text
/// reads literally. `.`, `,` and `-` carry no meaning inside a link label and
/// stay bare; so do parentheses, because `\(` would open Pica's inline math.
fn escape_label(name: &str) -> String {
    let mut escaped = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_ascii_punctuation() && !matches!(character, '.' | ',' | '-' | '(' | ')') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use crate::{WorkspaceConfig, WorkspaceSession};

    #[test]
    fn links_are_relative_encoded_and_labelled_with_the_file_name() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(dir.path().join("笔记")).expect("folder");
        std::fs::create_dir_all(dir.path().join("文件")).expect("folder");
        std::fs::write(dir.path().join("文件/报告 [1] 🙂.pdf"), b"x").expect("file");
        std::fs::write(dir.path().join("笔记/同级 (2).md"), b"x").expect("file");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let document = session.resolve("笔记/a.md").expect("document");
        let link = |relative: &str| session.file_link(&document, &dir.path().join(relative));
        assert_eq!(
            link("文件/报告 [1] 🙂.pdf").as_deref(),
            Some("[报告 \\[1\\] 🙂.pdf](../文件/报告%20%5B1%5D%20🙂.pdf)")
        );
        assert_eq!(
            link("笔记/同级 (2).md").as_deref(),
            Some("[同级 (2).md](同级%20%282%29.md)")
        );
        assert_eq!(link("文件"), None, "directories are not linked");
    }

    #[test]
    fn files_outside_the_workspace_are_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let outside = tempfile::tempdir().expect("outside");
        std::fs::write(outside.path().join("a.txt"), b"x").expect("file");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let document = session.resolve("a.md").expect("document");
        assert_eq!(
            session.file_link(&document, &outside.path().join("a.txt")),
            None
        );
    }

    fn html_escape(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    }

    #[test]
    fn labels_render_literally_through_the_markdown_parser() {
        let names = [
            "*草稿*.pdf",
            "`x`.txt",
            "<b>.md",
            "_a_ **b** ~~c~~ 🙂.png",
            "$x$ & &amp; [l](u) ![i](u).md",
            "# h | pipe.md",
            "www.example.com.pdf",
            "a_b_c.md",
            "==mark== ^sup^ :smile:.md",
            "100% (final) [v2] {x} !.zip",
            "\\back\\slash.md",
        ];
        let dir = tempfile::tempdir().expect("temp dir");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let document = session.resolve("a.md").expect("document");
        for name in names {
            let file = dir.path().join(name);
            if std::fs::write(&file, b"x").is_err() {
                continue;
            }
            let link = session.file_link(&document, &file).expect(name);
            let tree = pica_markdown::SyntaxTree::parse(&link, pica_markdown::DialectFlags::pica());
            let html =
                pica_markdown::render_html(&tree, &link, pica_markdown::HtmlOptions::default());
            let label = html
                .split_once("\">")
                .and_then(|(_, rest)| rest.strip_suffix("</a></p>\n"))
                .unwrap_or_else(|| panic!("{name}: {html}"));
            assert_eq!(label, html_escape(name), "{name}: {html}");
        }
    }
}
