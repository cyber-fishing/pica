#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
#[cfg(unix)]
use std::time::Duration;

use pica_buffer::{TextEdit as BufferEdit, Transaction};
use pica_lark::docx::{DocReceipt, DocxTransport, Downloaded, RawDoc, StagedMedia};
use pica_lark::{FileToken, RemoteVersion};
use pica_workspace::WorkspaceConfig;
use rune::{Cx, Env, Runtime};
use tempfile::TempDir;

use super::*;

fn test_workspace(files: &[(&str, &str)]) -> (TempDir, WorkspaceSession, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws_root = dir.path().join("workspace");
    fs::create_dir_all(&ws_root).unwrap();
    for (rel, body) in files {
        let full = ws_root.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full, body).unwrap();
    }
    let store_root = dir.path().join("private-feishu");
    let session = WorkspaceSession::open(&ws_root, WorkspaceConfig::default()).unwrap();
    (dir, session, store_root)
}

fn seed_link(
    workspace: &WorkspaceSession,
    store_root: &Path,
    rel: &str,
    doc_id: &str,
    base_text: &str,
    revision: &str,
) -> SyncRecord {
    let path = workspace.resolve(rel).unwrap();
    let root = fs::canonicalize(workspace.root()).unwrap();
    let local = fs::canonicalize(workspace.absolute(&path)).unwrap();
    let account = AccountId::parse("feishu:cli_fake:ou_fake").unwrap();
    let token = FileToken::parse(doc_id).unwrap();
    let source = DocSource::parse(&format!("https://fake.feishu.cn/docx/{doc_id}")).unwrap();
    let record = SyncRecord::new_docx(
        root,
        local,
        account,
        (&token, &source, "测试文档 🙂"),
        BaseSnapshot::new(
            base_text.to_owned(),
            RemoteVersion::parse(revision).unwrap(),
        ),
        None,
    )
    .unwrap();
    link_store(Some(store_root)).unwrap().save(&record).unwrap();
    record
}

#[cfg(unix)]
fn wait_host(
    host: &mut FeishuHostState,
    ws: &mut WorkspaceSession,
    cli: &str,
) -> Vec<FeishuHostAction> {
    let mut all = Vec::new();
    for _ in 0..500 {
        all.extend(host.drain(ws, cli).1);
        if !host.is_busy() {
            return all;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("background Feishu job did not complete in time");
}

#[test]
fn url_and_parent_validation_strictly_rejects_non_feishu_urls() {
    assert_eq!(
        validate_doc_source("https://team.feishu.cn/docx/doxcnAbc_123?from=share#top")
            .unwrap()
            .as_str(),
        "https://team.feishu.cn/docx/doxcnAbc_123"
    );
    assert_eq!(
        validate_doc_source(" https://feishu.cn/wiki/wikcnXyZ-9 ")
            .unwrap()
            .as_str(),
        "https://feishu.cn/wiki/wikcnXyZ-9"
    );
    assert_eq!(
        validate_doc_source("doxcnBareToken_42").unwrap().as_str(),
        "doxcnBareToken_42"
    );
    for bad in [
        "",
        "   ",
        "http://team.feishu.cn/docx/doxcnAbc",
        "https://example.com/docx/doxcnAbc",
        "https://team.feishu.cn.evil.example/docx/doxcnAbc",
        "https://team.feishu.cn/sheets/shtcnAbc",
        "https://team.feishu.cn/docx/doxcnAbc/extra",
        "https://team.feishu.cn/docx/",
        "https://user:pass@team.feishu.cn/docx/doxcnAbc",
        "-flag",
        "tok;rm -rf /",
    ] {
        assert!(validate_doc_source(bad).is_err(), "must reject {bad:?}");
    }

    assert!(validate_create_parent("https://team.feishu.cn/drive/folder/fld_1").is_ok());
    assert!(validate_create_parent("https://team.feishu.cn/wiki/wik_1").is_ok());
    assert!(validate_create_parent("fldBare_1").is_ok());
    for bad in [
        "",
        "https://evil.example/drive/folder/fld_1",
        "https://team.feishu.cn/docx/doxcn_1",
        "-evil",
    ] {
        assert!(validate_create_parent(bad).is_err(), "must reject {bad:?}");
    }
}

#[test]
fn cli_path_validation_matches_settings_contract() {
    assert!(validate_cli_path("").is_ok());
    #[cfg(windows)]
    let (valid_ascii, valid_cjk) = (
        r"C:\Program Files\lark-cli\lark-cli.exe",
        r"C:\opt\feishu 飞书\lark-cli.exe",
    );
    #[cfg(not(windows))]
    let (valid_ascii, valid_cjk) = ("/usr/local/bin/lark-cli", "/opt/feishu 飞书/lark-cli");
    assert!(validate_cli_path(valid_ascii).is_ok());
    assert!(validate_cli_path(valid_cjk).is_ok());
    for bad in [
        "lark-cli",
        "./lark-cli",
        "../lark-cli",
        "/usr/bin/lark-cli\n--evil",
        "/usr/bin/lark\0cli",
    ] {
        assert!(validate_cli_path(bad).is_err(), "must reject {bad:?}");
    }
}

#[test]
fn command_ids_round_trip_for_all_six_registered_commands() {
    assert_eq!(FeishuCommand::ALL.len(), 6);
    for cmd in FeishuCommand::ALL {
        assert_eq!(FeishuCommand::from_id(cmd.id()), Some(cmd));
        assert_eq!(
            FeishuCommand::from_id(&format!("  {}  ", cmd.id().to_uppercase())),
            Some(cmd)
        );
    }
    assert_eq!(FeishuCommand::from_id("feishu.unknown"), None);
}

struct MemoryTransport {
    account: AccountId,
    raw: RawDoc,
}

impl DocxTransport for MemoryTransport {
    fn current_account(&mut self, _: &CancelToken) -> Result<AccountId, LarkError> {
        Ok(self.account.clone())
    }
    fn fetch_doc(
        &mut self,
        _: &DocSource,
        _: Option<&RemoteVersion>,
        _: &CancelToken,
    ) -> Result<RawDoc, LarkError> {
        Ok(self.raw.clone())
    }
    fn download_media(
        &mut self,
        _: &FileToken,
        _: u64,
        _: &CancelToken,
    ) -> Result<Downloaded, LarkError> {
        Err(LarkError::PermissionDenied)
    }
    fn create_doc(
        &mut self,
        _: &str,
        _: &CreateParent,
        _: &str,
        _: &[StagedMedia],
        _: &CancelToken,
    ) -> Result<DocReceipt, LarkError> {
        Err(LarkError::WrongPlan)
    }
    fn overwrite_doc(
        &mut self,
        _: &FileToken,
        _: &RemoteVersion,
        _: &str,
        _: &[StagedMedia],
        _: &CancelToken,
    ) -> Result<DocReceipt, LarkError> {
        Err(LarkError::WrongPlan)
    }
}

struct EmptySink;
impl MediaSink for EmptySink {
    fn list(&self, _: &str) -> Result<Vec<String>, SinkError> {
        Ok(Vec::new())
    }
    fn store(&mut self, _: &str, _: &str, _: &[u8]) -> Result<(), SinkError> {
        Ok(())
    }
}

#[test]
fn block_by_block_conflict_resolver_toggles_sides_and_preserves_non_conflicting_edits() {
    let base = "一\n二\n三\n四\n五 🙂\n六\n";
    let local = "一 本地\n二\n三 本地独改\n四\n五 本地冲突\n六\n";
    let remote = "一 远端\n二 远端独改\n三\n四\n五 远端冲突\n六\n";
    let (_dir, mut ws, store_root) = test_workspace(&[("冲突 🙂.md", local)]);
    let record = seed_link(&ws, &store_root, "冲突 🙂.md", "doxcnConflict1", base, "10");
    let path = ws.resolve("冲突 🙂.md").unwrap();
    let doc_id = ws.open_document(&path).unwrap();
    let snapshot = LocalSnapshot::capture(ws.document(doc_id).unwrap());

    let mut transport = MemoryTransport {
        account: record.account.clone(),
        raw: RawDoc {
            document_id: record.file_token.clone(),
            revision: RemoteVersion::parse("11").unwrap(),
            content: remote.to_owned(),
            comment_groups: 0,
            references: 0,
        },
    };
    let mut sink = EmptySink;
    let cancel = CancelToken::new();
    let mut ctx = SyncContext {
        transport: &mut transport,
        sink: &mut sink,
        limits: MediaLimits::default(),
        cancel: &cancel,
    };
    let plan = plan_docx_sync(&record, snapshot, &mut ctx, &mut |_| {}).unwrap();
    let DocxPlan::Conflict(conflict) = plan else {
        panic!("expected DocxPlan::Conflict, got {plan:?}");
    };

    let mut resolver = ConflictResolver::new(Arc::new(*conflict), path, doc_id);
    assert_eq!(resolver.blocks().len(), 2);
    assert_eq!(resolver.choices(), &[Keep::Local, Keep::Local]);

    resolver.toggle_choice(0);
    assert_eq!(resolver.choice(0), Some(Keep::Remote));
    assert_eq!(resolver.choice(1), Some(Keep::Local));

    let mixed = resolver.resolve().unwrap();
    assert!(mixed.result.contains("一 远端\n"));
    assert!(mixed.result.contains("五 本地冲突\n"));
    assert!(mixed.result.contains("二 远端独改\n"));
    assert!(mixed.result.contains("三 本地独改\n"));
    assert!(!mixed.result.contains("<<<<<<<"));

    resolver.choose_all(Keep::Remote);
    let all_remote = resolver.resolve().unwrap();
    assert!(all_remote.result.contains("一 远端\n"));
    assert!(all_remote.result.contains("五 远端冲突\n"));
    assert!(all_remote.result.contains("三 本地独改\n"));
}

#[test]
fn read_only_diff_state_supports_unified_and_split_modes() {
    let local = "# 标题\n本地行 🙂\n公共行\n";
    let remote = "# 标题\n远端行 🚀\n公共行\n新增行\n";
    let mut diff = build_diff_state("笔记.md", local, remote, DiffLayoutMode::Unified);
    assert_eq!(diff.mode(), DiffLayoutMode::Unified);
    assert_eq!(diff.files().len(), 1);
    assert_eq!(diff.files()[0].additions(), 2);
    assert_eq!(diff.files()[0].deletions(), 1);

    diff.set_mode(DiffLayoutMode::Split);
    assert_eq!(diff.mode(), DiffLayoutMode::Split);

    let identical = build_diff_state("same.md", local, local, DiffLayoutMode::Unified);
    assert_eq!(identical.files()[0].additions(), 0);
    assert_eq!(identical.files()[0].deletions(), 0);
}

#[test]
fn unlink_removes_metadata_only_and_transitions_status_to_unlinked() {
    let (_dir, mut ws, store_root) = test_workspace(&[("笔记.md", "# 标题\n内容\n")]);
    let record = seed_link(
        &ws,
        &store_root,
        "笔记.md",
        "doxcnUnlink1",
        "# 标题\n内容\n",
        "3",
    );
    let path = ws.resolve("笔记.md").unwrap();
    let doc_id = ws.open_document(&path).unwrap();

    let mut host = FeishuHostState::with_store_root(&store_root);
    host.reload_links(&ws);
    assert_eq!(
        host.link_status(&ws, Some(doc_id)),
        FeishuLinkStatus::Synced
    );

    let session = ws.document_mut(doc_id).unwrap();
    let end = session.text().end();
    session
        .commit(
            None,
            &Transaction::new(vec![BufferEdit::replace(end..end, "追加\n".to_owned())]),
            None,
            Timestamp::from_millis(1),
        )
        .unwrap();
    assert_eq!(
        host.link_status(&ws, Some(doc_id)),
        FeishuLinkStatus::LocalChanges
    );

    let actions = host.run_command(FeishuCommand::Unlink, None, Some(doc_id), &mut ws, "");
    assert!(actions.is_empty());
    assert!(matches!(
        host.modal(),
        Some(FeishuModal::Review(ReviewKind::Unlink { .. }))
    ));

    let actions = host.confirm_review(&ws, "");
    assert_eq!(
        actions,
        vec![FeishuHostAction::Toast(i18n::tr("feishu_sync.unlinked"))]
    );
    assert_eq!(
        host.link_status(&ws, Some(doc_id)),
        FeishuLinkStatus::Unlinked
    );
    assert!(host.modal().is_none());
    assert!(
        link_store(Some(&store_root))
            .unwrap()
            .load(&record.id)
            .is_err()
    );
    assert!(
        ws.absolute(&path).exists(),
        "local note must never be deleted"
    );
    assert!(
        ws.document(doc_id)
            .unwrap()
            .text()
            .to_string()
            .contains("追加\n")
    );
}

#[test]
fn url_dialog_rejects_arbitrary_url_and_renders_error_in_headless_runtime() {
    struct Harness {
        ws: WorkspaceSession,
        feishu: FeishuHostState,
        _dir: TempDir,
    }
    let (dir, mut ws, store_root) = test_workspace(&[("note.md", "hello\n")]);
    let mut feishu = FeishuHostState::with_store_root(store_root);
    feishu.run_command(FeishuCommand::Import, None, None, &mut ws, "");
    *feishu.url_edit_mut() = TextEdit::new("https://evil.example/docx/abc");

    let harness = Harness {
        ws,
        feishu,
        _dir: dir,
    };
    let view = |s: &Harness, _cx: &mut Cx<Harness>| {
        let theme = WorkbenchTheme::new(true);
        let mut layer = Vec::new();
        modal_view(
            s,
            theme,
            |h| &h.feishu,
            |h| &mut h.feishu,
            |h, _tx| {
                let _ = h.feishu.process_pending(&mut h.ws, "");
            },
            &mut layer,
        );
        rune_kit::root(col().w_full().h_full(), layer)
    };
    let mut rt = Runtime::new(harness, view, (960.0, 680.0), Env::new(true, 1.0));
    rt.frame(0.0);
    let actions = rt.state.feishu.submit_url(&mut rt.state.ws, "");
    assert!(actions.is_empty());
    assert!(!rt.state.feishu.is_busy());
    rt.invalidate();
    rt.frame(0.1);
    assert!(
        rt.elements()
            .iter()
            .any(|el| el.key.as_deref() == Some("feishu-url-error")),
        "inline validation error must render for non-Feishu URL"
    );
}

#[cfg(unix)]
#[test]
fn fake_lark_read_only_diff_writes_nothing_and_downloads_zero_media() {
    let fake = pica_lark::testing::FakeLark::new().unwrap();
    let cli_path = fake.program().to_string_lossy().into_owned();
    fake.set_media("imgTok1", "png", b"PNGDATA").unwrap();
    fake.set_doc(
        "doxcnDiff1",
        2,
        "<title>远端文档</title>\n\n本地没有的新段\n\n![](https://fake.feishu.cn/file/imgTok1)\n",
        0,
    )
    .unwrap();

    let (_dir, mut ws, store_root) =
        test_workspace(&[("note.md", "---\ntitle: 远端文档\n---\n\n旧段\n")]);
    seed_link(
        &ws,
        &store_root,
        "note.md",
        "doxcnDiff1",
        "---\ntitle: 远端文档\n---\n\n旧段\n",
        "1",
    );
    let path = ws.resolve("note.md").unwrap();
    let doc_id = ws.open_document(&path).unwrap();

    let mut host = FeishuHostState::with_store_root(&store_root);
    host.reload_links(&ws);
    let _ = host.run_command(FeishuCommand::Diff, None, Some(doc_id), &mut ws, &cli_path);
    assert!(host.is_busy());
    let _ = wait_host(&mut host, &mut ws, &cli_path);

    assert!(matches!(host.modal(), Some(FeishuModal::Diff { .. })));
    assert!(host.diff_state().files()[0].additions() > 0);
    assert!(!ws.root().join("assets/feishu").exists());
    let log = fake.log();
    assert!(
        !log.contains("+media-download"),
        "zero media downloads in diff: {log}"
    );
    assert!(!log.contains("+update") && !log.contains("+create"));
}

#[cfg(unix)]
#[test]
fn fake_lark_import_preview_creates_linked_note_and_localizes_media() {
    let fake = pica_lark::testing::FakeLark::new().unwrap();
    let cli_path = fake.program().to_string_lossy().into_owned();
    fake.set_media("imgImp1", "png", b"PNG-BYTES").unwrap();
    fake.set_doc(
        "doxcnImp1",
        5,
        "<title>导入笔记 🙂</title>\n\n正文\n\n![](https://fake.feishu.cn/file/imgImp1)\n",
        0,
    )
    .unwrap();

    let (_dir, mut ws, store_root) = test_workspace(&[]);
    let mut host = FeishuHostState::with_store_root(&store_root);
    let _ = host.run_command(FeishuCommand::Import, None, None, &mut ws, &cli_path);
    *host.url_edit_mut() = TextEdit::new("https://fake.feishu.cn/docx/doxcnImp1");
    let _ = host.submit_url(&mut ws, &cli_path);
    let _ = wait_host(&mut host, &mut ws, &cli_path);

    assert!(matches!(
        host.modal(),
        Some(FeishuModal::ImportPreview { .. })
    ));
    let actions = host.confirm_import(&mut ws);
    assert!(
        matches!(actions.first(), Some(FeishuHostAction::OpenNote(p)) if p == "导入笔记 🙂.md")
    );
    let path = ws.resolve("导入笔记 🙂.md").unwrap();
    let doc_id = ws.open_document(&path).unwrap();
    assert_eq!(
        host.link_status(&ws, Some(doc_id)),
        FeishuLinkStatus::Synced
    );
    assert!(ws.root().join("assets/feishu/doxcnImp1").is_dir());
}

#[cfg(unix)]
#[test]
fn fake_lark_first_link_requires_explicit_choice_and_applies_remote_with_recovery() {
    let fake = pica_lark::testing::FakeLark::new().unwrap();
    let cli_path = fake.program().to_string_lossy().into_owned();
    fake.set_doc("doxcnLink1", 3, "<title>飞书版</title>\n\n远端内容\n", 0)
        .unwrap();

    let (_dir, mut ws, store_root) = test_workspace(&[("local.md", "本地原始文本\n")]);
    let path = ws.resolve("local.md").unwrap();
    let doc_id = ws.open_document(&path).unwrap();

    let mut host = FeishuHostState::with_store_root(&store_root);
    let _ = host.run_command(FeishuCommand::Link, None, Some(doc_id), &mut ws, &cli_path);
    *host.url_edit_mut() = TextEdit::new("https://fake.feishu.cn/docx/doxcnLink1");
    let _ = host.submit_url(&mut ws, &cli_path);
    let _ = wait_host(&mut host, &mut ws, &cli_path);

    assert!(matches!(host.modal(), Some(FeishuModal::FirstLink { .. })));
    assert_eq!(ws.document(doc_id).unwrap().text(), "本地原始文本\n");

    let _ = host.choose_first_link(true, &mut ws, &cli_path);
    let actions = wait_host(&mut host, &mut ws, &cli_path);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, FeishuHostAction::ApplyPulledText { .. }))
    );
    assert!(
        ws.document(doc_id)
            .unwrap()
            .text()
            .to_string()
            .contains("远端内容")
    );
    assert_eq!(
        host.link_status(&ws, Some(doc_id)),
        FeishuLinkStatus::Synced
    );

    // Single undo restores the original local text and a private recovery copy exists.
    let store = link_store(Some(&store_root)).unwrap();
    let links = store.list().unwrap();
    assert_eq!(links.len(), 1);
    let recoveries = store.recoveries(&links[0].id).unwrap();
    assert_eq!(recoveries.len(), 1);
    assert_eq!(recoveries[0].attempted_content, "本地原始文本\n");
    ws.document_mut(doc_id).unwrap().undo(None).unwrap();
    assert_eq!(ws.document(doc_id).unwrap().text(), "本地原始文本\n");
}

#[cfg(unix)]
#[test]
fn fake_lark_push_blocks_without_loss_acknowledgment_and_pushes_after_ack() {
    let fake = pica_lark::testing::FakeLark::new().unwrap();
    let cli_path = fake.program().to_string_lossy().into_owned();
    let base = "---\ntitle: 文档\n---\n\n旧文\n";
    let local = "---\ntitle: 文档\n---\n\n新文 🙂\n";
    fake.set_doc("doxcnPush1", 1, "<title>文档</title>\n\n旧文\n", 2)
        .unwrap();
    fake.set_doc_after_update("doxcnPush1", 2, "<title>文档</title>\n\n新文 🙂\n")
        .unwrap();
    fake.set_update_reply(2).unwrap();

    let (_dir, mut ws, store_root) = test_workspace(&[("push.md", local)]);
    seed_link(&ws, &store_root, "push.md", "doxcnPush1", base, "1");
    let path = ws.resolve("push.md").unwrap();
    let doc_id = ws.open_document(&path).unwrap();

    let mut host = FeishuHostState::with_store_root(&store_root);
    host.reload_links(&ws);
    let _ = host.run_command(FeishuCommand::Sync, None, Some(doc_id), &mut ws, &cli_path);
    // `wait_host` drains `plan_docx_sync` (LocalChanges) and its chained `prepare_push`.
    let _ = wait_host(&mut host, &mut ws, &cli_path);

    assert!(matches!(
        host.modal(),
        Some(FeishuModal::Review(ReviewKind::Push { push, acknowledged: false, .. })) if !push.losses.is_empty()
    ));
    // Fail-closed: confirm without acknowledgment does nothing and sends no overwrite.
    let blocked = host.confirm_review(&ws, &cli_path);
    assert!(blocked.is_empty());
    assert!(!host.is_busy());
    assert!(!fake.log().contains("+update"));

    host.toggle_push_acknowledged();
    let _ = host.confirm_review(&ws, &cli_path);
    let actions = wait_host(&mut host, &mut ws, &cli_path);
    assert!(actions.contains(&FeishuHostAction::Toast(i18n::tr("feishu_sync.pushed"))));
    assert!(fake.log().contains("+update"));
}

#[cfg(unix)]
#[test]
fn create_rejects_stale_note_modified_while_dialog_was_open() {
    let (_dir, mut ws, store_root) = test_workspace(&[("draft.md", "初稿\n")]);
    let path = ws.resolve("draft.md").unwrap();
    let doc_id = ws.open_document(&path).unwrap();
    let mut host = FeishuHostState::with_store_root(&store_root);
    let _ = host.run_command(FeishuCommand::Create, None, Some(doc_id), &mut ws, "");
    host.preview_create();
    assert!(matches!(
        host.modal(),
        Some(FeishuModal::Create {
            upload: Some(_),
            ..
        })
    ));

    // Edit the note while the confirmation dialog is open.
    let session = ws.document_mut(doc_id).unwrap();
    let end = session.text().end();
    session
        .commit(
            None,
            &Transaction::new(vec![BufferEdit::replace(end..end, "改过\n".to_owned())]),
            None,
            Timestamp::from_millis(2),
        )
        .unwrap();

    let actions = host.confirm_create(&ws, "");
    assert!(actions.is_empty());
    assert!(!host.is_busy());
    assert!(matches!(
        host.modal(),
        Some(FeishuModal::Create {
            upload: None,
            error: Some(_),
            ..
        })
    ));
}
