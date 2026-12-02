//! Shared fixtures of the online-document tests: a directory-backed media
//! sink, a note-relative resolver and the synthetic document of issue #325.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

use std::fs;
use std::path::{Path, PathBuf};

use pica_buffer::Rope;
use pica_editor::DocumentSession;
use pica_lark::docx::{LocalMediaResolver, MediaSink, SinkError};
use pica_markdown::DialectFlags;

/// Remote Markdown shaped like a real fetch: title, bold heading, escaped list
/// markers, a long-alt image and a video inside an HTML table.
pub fn remote_v1() -> String {
    let alt = "这是一段由 AI 自动生成的非常长的图片描述，".repeat(4);
    format!(
        "<title>项目 进度 🙂</title>\n\n**阶段目标**\n\n\\- 完成导入\n\\- 完成推送\n\n![{alt}](https://feishu.cn/file/img_tok1)\n\n<table><tr><td><figure view-type=\"Preview\"><source name=\"演示 录屏 🙂.mp4\" mime=\"video/mp4\" size=\"5\" token=\"vid_tok1\"/></figure></td></tr></table>\n"
    )
}

pub fn session(text: &str) -> DocumentSession {
    DocumentSession::new(
        Rope::from(text),
        Default::default(),
        DialectFlags::default(),
    )
}

/// Media sink over a real directory standing in for the workspace root.
pub struct DirSink(pub PathBuf);

impl MediaSink for DirSink {
    fn list(&self, directory: &str) -> Result<Vec<String>, SinkError> {
        let Ok(entries) = fs::read_dir(self.0.join(directory)) else {
            return Ok(Vec::new());
        };
        Ok(entries
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect())
    }

    fn store(&mut self, directory: &str, file_name: &str, bytes: &[u8]) -> Result<(), SinkError> {
        let dir = self.0.join(directory);
        fs::create_dir_all(&dir)?;
        let path = dir.join(file_name);
        if path.exists() {
            return Err("media file already exists".into());
        }
        fs::write(path, bytes)?;
        Ok(())
    }
}

/// Resolves note-relative destinations inside `root` (no escapes).
pub struct RootResolver {
    pub root: PathBuf,
    pub note_dir: PathBuf,
}

impl LocalMediaResolver for RootResolver {
    fn resolve(&self, destination: &str) -> Option<PathBuf> {
        let path = fs::canonicalize(self.root.join(&self.note_dir).join(destination)).ok()?;
        (path.starts_with(&self.root) && path.is_file()).then_some(path)
    }
}

pub fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).expect("canonical path")
}

use pica_lark::docx::{DocSource, ImportRequest, ImportedDoc, MediaLimits, import_document};
use pica_lark::testing::FakeLark;
use pica_lark::{BaseSnapshot, CancelToken, FileToken, SyncRecord, SyncStore};

pub const NOTE_DIR: &str = "笔记 本";

/// A fake Feishu with the synthetic document and its media.
pub fn fake_with_document() -> FakeLark {
    let fake = FakeLark::new().expect("fake CLI");
    fake.set_doc("doc1", 1, &remote_v1(), 0).expect("doc");
    fake.set_media("img_tok1", "png", b"PNG..").expect("image");
    fake.set_media("vid_tok1", "mp4", b"VIDEO").expect("video");
    fake
}

pub fn import(fake: &FakeLark, root: &Path) -> ImportedDoc {
    let source = DocSource::parse("https://tenant.feishu.cn/wiki/doc1").expect("source");
    let request = ImportRequest {
        source: &source,
        note_dir: NOTE_DIR,
        limits: MediaLimits::default(),
    };
    import_document(
        &mut fake.cli(),
        &mut DirSink(root.to_path_buf()),
        &request,
        &mut |_| {},
        &CancelToken::new(),
    )
    .expect("import")
}

/// An imported, written and linked note.
pub struct Linked {
    pub root: PathBuf,
    pub note: PathBuf,
    pub store: SyncStore,
    pub record: SyncRecord,
}

pub fn linked(fake: &FakeLark, base: &Path) -> Linked {
    let root = base.join("workspace");
    fs::create_dir_all(root.join(NOTE_DIR)).expect("workspace");
    let root = canonical(&root);
    let imported = import(fake, &root);
    let note = root.join(NOTE_DIR).join("项目 进度.md");
    fs::write(&note, &imported.text).expect("note");
    let store = SyncStore::new(base.join("private")).expect("store");
    let record = SyncRecord::new_docx(
        root.clone(),
        canonical(&note),
        imported.account,
        (
            &imported.document_id,
            &imported.source,
            imported.title.as_deref().unwrap_or("untitled"),
        ),
        BaseSnapshot::new(imported.text, imported.revision),
        None,
    )
    .expect("record");
    store.save(&record).expect("save");
    Linked {
        root,
        note,
        store,
        record,
    }
}

pub fn token(text: &str) -> FileToken {
    FileToken::parse(text).expect("token")
}
