use std::path::Path;

use super::*;

/// Resolves existing files below a directory, like the host does after its
/// own sandbox, hidden-file and media checks.
struct Dir(tempfile::TempDir);

impl LocalMediaResolver for Dir {
    fn resolve(&self, destination: &str) -> Option<PathBuf> {
        if destination
            .split('/')
            .any(|part| part.starts_with('.') && part != "..")
        {
            return None;
        }
        let path = self.0.path().join(destination);
        path.is_file().then_some(path)
    }
}

fn dir_with(files: &[&str]) -> Dir {
    let dir = tempfile::tempdir().expect("dir");
    for file in files {
        let path = dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).expect("parent");
        fs::write(path, b"data").expect("file");
    }
    Dir(dir)
}

fn doc() -> FileToken {
    FileToken::parse("doc1").expect("doc")
}

#[test]
fn external_and_anchor_destinations_are_left_alone_and_missing_files_refused() {
    let dir = dir_with(&[]);
    let text = "![a](https://example.com/x.png) ![b](#frag) ![c](/abs.png) ![d](gone.png)\n";
    let upload = compose_upload(text, "Fallback", None, &dir).expect("upload");
    assert_eq!(upload.body, text);
    assert_eq!(upload.title, "Fallback");
    assert!(upload.staged.is_empty());
    assert_eq!(upload.refused, ["gone.png"]);
}

#[test]
fn only_media_files_are_staged_and_each_name_is_listed() {
    let dir = dir_with(&[
        "图 片/封面 🙂.PNG",
        "a b.mp3",
        "c.pdf",
        "notes.txt",
        ".env",
        "sub/.hidden.png",
    ]);
    let text = "---\ntitle: \"T & <U>\"\n---\n![封面](<图 片/封面 🙂.PNG>)\n![音](<a b.mp3>)\n![文件](c.pdf)\n![](notes.txt)\n![](.env)\n![](sub/.hidden.png)\n";
    let upload = compose_upload(text, "F", None, &dir).expect("upload");
    assert_eq!(upload.title, "T & <U>");
    assert_eq!(
        upload.body,
        "![封面](<@./media/0.PNG>)\n<figure view-type=\"Preview\"><source path=\"@./media/1.mp3\"/></figure>\n![文件](c.pdf)\n![](notes.txt)\n![](.env)\n![](sub/.hidden.png)\n"
    );
    let staged: Vec<_> = upload
        .staged
        .iter()
        .map(|m| (m.stage_path.as_str(), m.name.as_str()))
        .collect();
    assert_eq!(
        staged,
        [("media/0.PNG", "封面 🙂.PNG"), ("media/1.mp3", "a b.mp3")]
    );
    assert_eq!(
        upload.refused,
        ["c.pdf", "notes.txt", ".env", "sub/.hidden.png"]
    );
    assert!(
        upload
            .with_title()
            .starts_with("<title>T &amp; &lt;U&gt;</title>\n\n")
    );
}

#[test]
fn remote_origin_media_becomes_token_copies_and_alt_comments_fold_back() {
    let dir = dir_with(&[]);
    let text = "![short…](assets/feishu/doc1/tok_a.png) <!-- feishu-alt: 完整 \\[描述\\] --&gt; 末尾 -->\n![录 屏.mp4](<assets/feishu/doc1/录 屏.tok_b.mp4>)\n[报告.pdf](assets/feishu/doc1/报告.tok_c.pdf)\n\n<table><tr><td><a href=\"../assets/feishu/doc1/片 段.tok_d.mp4\">片 段.mp4</a></td></tr></table>\n";
    let upload = compose_upload(text, "F", Some(&doc()), &dir).expect("upload");
    assert_eq!(
        upload.body,
        "<img src=\"tok_a\"/>\n<figure view-type=\"Preview\"><source token=\"tok_b\" name=\"录 屏.mp4\"/></figure>\n<source token=\"tok_c\" name=\"报告.pdf\"/>\n\n<table><tr><td><figure view-type=\"Preview\"><source token=\"tok_d\" name=\"片 段.mp4\"/></figure></td></tr></table>\n"
    );
    assert!(upload.staged.is_empty() && upload.refused.is_empty());
    let other = compose_upload(
        text,
        "F",
        Some(&FileToken::parse("doc2").expect("doc")),
        &dir,
    )
    .expect("upload");
    assert_eq!(
        other.refused.len(),
        2,
        "another document's media is not copied"
    );
}

#[test]
fn feishu_links_left_remote_are_token_copies_and_counted() {
    let dir = dir_with(&[]);
    let text = "![大图](https://tenant.feishu.cn/file/big_tok)\n";
    let upload = compose_upload(text, "F", Some(&doc()), &dir).expect("upload");
    assert_eq!(upload.body, "<img src=\"big_tok\"/>\n");
    assert_eq!(upload.remote_references, 1);
}

#[test]
fn code_is_neither_rewritten_nor_uploaded() {
    let dir = dir_with(&["a.png"]);
    let text = "    ![x](a.png)\n\n`![x](a.png)`\n\n- list\n\n  ```\n  ![x](a.png)\n  ```\n\n> ~~~\n> ![x](a.png)\n> ~~~\n";
    let upload = compose_upload(text, "F", None, &dir).expect("upload");
    assert_eq!(upload.body, text);
    assert!(upload.staged.is_empty() && upload.refused.is_empty());
}

#[test]
fn too_many_staged_files_are_refused() {
    let names: Vec<String> = (0..=MAX_STAGED_FILES)
        .map(|n| format!("m{n}.png"))
        .collect();
    let dir = dir_with(&names.iter().map(String::as_str).collect::<Vec<_>>());
    let text: String = names.iter().map(|n| format!("![]({n})\n")).collect();
    let result = compose_upload(&text, "F", None, &dir);
    assert!(
        matches!(result, Err(LarkError::MediaTooLarge { .. })),
        "{result:?}"
    );
}
