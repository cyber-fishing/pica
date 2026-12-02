//! Creating a new online document from a note, on a fake CLI.

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Tests fail loudly.

mod common;

use std::fs;
use std::path::Path;

use common::{DirSink, RootResolver, canonical, session};
use pica_lark::docx::{
    CreateParent, MediaLimits, NewDocument, SyncContext, WriteOutcome, create_document,
    prepare_create,
};
use pica_lark::testing::FakeLark;
use pica_lark::{CancelToken, LarkError, LocalSnapshot, SyncStore};

struct Workspace {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    store: SyncStore,
}

fn workspace() -> Workspace {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    fs::create_dir_all(root.join("图 片")).unwrap();
    let root = canonical(&root);
    let store = SyncStore::new(dir.path().join("private")).unwrap();
    Workspace {
        _dir: dir,
        root,
        store,
    }
}

fn request(root: &Path, note: &Path, parent: CreateParent) -> NewDocument {
    NewDocument {
        workspace_root: root.to_path_buf(),
        local_path: canonical(note),
        fallback_title: "新".to_owned(),
        parent,
    }
}

fn create(
    fake: &FakeLark,
    space: &Workspace,
    request: &NewDocument,
    text: &str,
) -> Result<WriteOutcome, LarkError> {
    let local = LocalSnapshot::capture(&session(text));
    let resolver = RootResolver {
        root: space.root.clone(),
        note_dir: "".into(),
    };
    let upload = prepare_create(request, &local, &resolver)?;
    let mut cli = fake.cli();
    let mut sink = DirSink(space.root.clone());
    let cancel = CancelToken::new();
    let mut context = SyncContext {
        transport: &mut cli,
        sink: &mut sink,
        limits: MediaLimits::default(),
        cancel: &cancel,
    };
    create_document(request, &local, &upload, &mut context, &space.store)
}

#[test]
fn create_uploads_local_media_with_the_document_and_links_it() {
    let fake = FakeLark::new().unwrap();
    fake.set_create_reply("newdoc", 1).unwrap();
    fake.set_doc("newdoc", 1, "<title>新文档 🙂</title>\n\n正文\n", 0)
        .unwrap();
    let space = workspace();
    fs::write(space.root.join("图 片/封面 🙂.png"), b"PNG").unwrap();
    fs::write(space.root.join("图 片/录屏.mp4"), b"MP4").unwrap();
    let text = "---\ntitle: \"新文档 🙂\"\n---\n\n正文\n\n![封面](<图 片/封面 🙂.png>)\n\n![录屏](<图 片/录屏.mp4>)\n";
    let note = space.root.join("新.md");
    fs::write(&note, text).unwrap();
    let parent = CreateParent::Position("my_library".to_owned());
    let outcome = create(&fake, &space, &request(&space.root, &note, parent), text).unwrap();

    let args = fake.recorded("create.args");
    assert!(args.contains("docs +create --doc-format markdown --title 新文档 🙂 --content - --parent-position my_library --as user"), "{args}");
    let sent = fake.recorded("create.stdin");
    assert!(sent.contains("![封面](<@./media/0.png>)"), "{sent}");
    assert!(
        sent.contains("<figure view-type=\"Preview\"><source path=\"@./media/1.mp4\"/></figure>"),
        "{sent}"
    );
    assert!(
        !sent.contains("title:") && !sent.contains("<title>"),
        "{sent}"
    );
    let files = fake.recorded("create.files");
    assert!(
        files.contains("./media/0.png") && files.contains("./media/1.mp4"),
        "{files}"
    );
    let record = &outcome.record;
    assert_eq!(record.file_token.as_str(), "newdoc");
    assert_eq!(record.base.remote_version.as_str(), "1");
    assert_eq!(
        record.base.content, "---\ntitle: 新文档 🙂\n---\n\n正文\n",
        "Base is Feishu's rendering"
    );
    assert_eq!(space.store.load(&record.id).unwrap(), *record);
    assert!(
        outcome.follow_up.is_some(),
        "the note still has its local media links"
    );
}

#[test]
fn create_that_cannot_be_verified_is_reported_unlinked() {
    let fake = FakeLark::new().unwrap();
    fake.set_create_reply("newdoc", 1).unwrap();
    let space = workspace();
    let note = space.root.join("a.md");
    fs::write(&note, "x\n").unwrap();
    let result = create(
        &fake,
        &space,
        &request(&space.root, &note, CreateParent::Root),
        "x\n",
    );
    assert!(
        matches!(result, Err(LarkError::CreatedUnlinked)),
        "{result:?}"
    );
    assert!(space.store.list().unwrap().is_empty());
}

#[test]
fn a_note_outside_the_workspace_is_refused_before_anything_is_sent() {
    let fake = FakeLark::new().unwrap();
    let space = workspace();
    let outside = tempfile::tempdir().unwrap();
    let note = outside.path().join("a.md");
    fs::write(&note, "x\n").unwrap();
    let result = create(
        &fake,
        &space,
        &request(&space.root, &note, CreateParent::Root),
        "x\n",
    );
    assert!(result.is_err(), "{result:?}");
    assert_eq!(fake.recorded("create.args"), "");
}
