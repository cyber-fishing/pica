use std::path::PathBuf;
use std::sync::Arc;

use pica_lark::docx::{
    CreateParent, ImportRequest, LinkRequest, MediaLimits, NewDocument, create_document,
    fetch_rendering, import_document, plan_docx_sync, prepare_create, prepare_link,
};
use pica_lark::{BaseSnapshot, LarkError, LocalSnapshot, RemoteKind, SyncRecord};
use pica_workspace::{DocumentId, WorkspacePath, WorkspaceSession};
use rune::TextEdit;

use crate::i18n;

use super::helpers::{
    NoteMedia, WorkspaceSink, failure_text, join_rel, lark_cli, link_store, skipped_media_text,
    store_path, toast, toast_msg, validate_create_parent, validate_doc_source, with_context,
};
use super::state::{FeishuHostState, LinkedTarget, WorkerOutcome};
use super::types::{
    CreateDestination, FeishuCommand, FeishuHostAction, FeishuModal, ReviewKind, UrlPurpose,
};

impl FeishuHostState {
    /// Dispatches one of the six registered Feishu commands.
    pub(crate) fn run_command(
        &mut self,
        command: FeishuCommand,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        if self.active_job.is_some() {
            return toast("feishu_sync.task_check");
        }
        match command {
            FeishuCommand::Import => {
                self.url_edit = TextEdit::default();
                self.modal = Some(FeishuModal::UrlInput {
                    purpose: UrlPurpose::Import { directory: target },
                    error: None,
                });
                Vec::new()
            }
            FeishuCommand::Link => self.begin_link(target, active_document, workspace),
            FeishuCommand::Create => self.begin_create(target, active_document, workspace),
            FeishuCommand::Sync => self.begin_sync(target, active_document, workspace, cli_path),
            FeishuCommand::Diff => self.begin_diff(target, active_document, workspace, cli_path),
            FeishuCommand::Unlink => self.begin_unlink(target, active_document, workspace),
        }
    }

    fn resolve_target(
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &WorkspaceSession,
    ) -> Option<WorkspacePath> {
        target.or_else(|| active_document.and_then(|id| workspace.document_path(id).cloned()))
    }

    fn linked_record(
        &self,
        workspace: &WorkspaceSession,
        path: &WorkspacePath,
    ) -> Result<Option<SyncRecord>, LarkError> {
        let Ok(local) = std::fs::canonicalize(workspace.absolute(path)) else {
            return Ok(None);
        };
        if !store_path(self.store_root.as_deref())
            .join("links")
            .is_dir()
        {
            return Ok(None);
        }
        let store = link_store(self.store_root.as_deref())?;
        Ok(store
            .list()?
            .into_iter()
            .find(|rec| rec.remote_kind == RemoteKind::Docx && rec.local_path == local))
    }

    fn ensure_open(
        workspace: &mut WorkspaceSession,
        path: &WorkspacePath,
    ) -> Result<DocumentId, String> {
        if let Some(id) = workspace.find_open(path) {
            return Ok(id);
        }
        workspace
            .open_document(path)
            .map_err(|_| i18n::tr("feishu_sync.err_other"))
    }

    fn canonical_pair(
        workspace: &WorkspaceSession,
        path: &WorkspacePath,
    ) -> Option<(PathBuf, PathBuf)> {
        Some((
            std::fs::canonicalize(workspace.root()).ok()?,
            std::fs::canonicalize(workspace.absolute(path)).ok()?,
        ))
    }

    fn prepare_linked_target(
        &self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &mut WorkspaceSession,
    ) -> Result<LinkedTarget, String> {
        let path = Self::resolve_target(target, active_document, workspace)
            .ok_or_else(|| i18n::tr("feishu_sync.no_note"))?;
        let record = match self.linked_record(workspace, &path) {
            Ok(Some(rec)) => rec,
            Ok(None) => return Err(i18n::tr("feishu_sync.not_linked")),
            Err(err) => return Err(failure_text(&err)),
        };
        let document = Self::ensure_open(workspace, &path)?;
        let local = workspace
            .document(document)
            .map(LocalSnapshot::capture)
            .ok_or_else(|| i18n::tr("feishu_sync.err_other"))?;
        let files = workspace.media_files(&path);
        Ok(LinkedTarget {
            record,
            path,
            document,
            local,
            files,
        })
    }

    fn begin_link(
        &mut self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let Some(path) = Self::resolve_target(target, active_document, workspace) else {
            return toast("feishu_sync.no_note");
        };
        if !matches!(self.linked_record(workspace, &path), Ok(None)) {
            return toast("feishu_sync.already_linked");
        }
        self.url_edit = TextEdit::default();
        self.modal = Some(FeishuModal::UrlInput {
            purpose: UrlPurpose::Link { path },
            error: None,
        });
        Vec::new()
    }

    fn begin_create(
        &mut self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &mut WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let Some(path) = Self::resolve_target(target, active_document, workspace) else {
            return toast("feishu_sync.no_note");
        };
        if !matches!(self.linked_record(workspace, &path), Ok(None)) {
            return toast("feishu_sync.already_linked");
        }
        let Ok(document) = Self::ensure_open(workspace, &path) else {
            return toast("feishu_sync.err_other");
        };
        let (Some((workspace_root, local_path)), Some(local)) = (
            Self::canonical_pair(workspace, &path),
            workspace.document(document).map(LocalSnapshot::capture),
        ) else {
            return toast("feishu_sync.err_other");
        };
        let fallback_title = path.file_name().trim_end_matches(".md").to_owned();
        let files = workspace.media_files(&path);
        self.parent_edit = TextEdit::default();
        self.modal = Some(FeishuModal::Create {
            request: NewDocument {
                workspace_root,
                local_path,
                fallback_title,
                parent: CreateParent::Root,
            },
            local,
            files,
            path,
            document,
            destination: CreateDestination::MySpace,
            upload: None,
            error: None,
        });
        Vec::new()
    }

    fn begin_sync(
        &mut self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let target = match self.prepare_linked_target(target, active_document, workspace) {
            Ok(t) => t,
            Err(msg) => return toast_msg(msg),
        };
        let gate = Arc::clone(&self.gate);
        self.spawn_cli_job(
            "feishu_sync.task_check",
            cli_path,
            move |cli, cancel, progress| {
                let _permit = gate.try_begin(&target.record.file_token)?;
                let plan =
                    with_context(&cli, target.files, MediaLimits::default(), &cancel, |ctx| {
                        plan_docx_sync(&target.record, target.local, ctx, &mut |p| {
                            progress.publish(p)
                        })
                    })?;
                Ok(WorkerOutcome::PlannedSync {
                    record: target.record,
                    path: target.path,
                    document: target.document,
                    plan,
                })
            },
        )
    }

    fn begin_diff(
        &mut self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let target = match self.prepare_linked_target(target, active_document, workspace) {
            Ok(t) => t,
            Err(msg) => return toast_msg(msg),
        };
        let remote_title = target.record.file_name.clone();
        // Zero download limits + HoldingSink strictly guarantee zero local writes,
        // zero remote writes, and zero media downloads during read-only diff.
        let read_only = MediaLimits {
            per_file: 0,
            total: 0,
            files: 0,
        };
        self.spawn_cli_job(
            "feishu_sync.task_diff",
            cli_path,
            move |cli, cancel, progress| {
                let local_text = target.local.rope.to_string();
                let rendered = with_context(&cli, target.files, read_only, &cancel, |ctx| {
                    fetch_rendering(&target.record, &local_text, ctx, &mut |p| {
                        progress.publish(p)
                    })
                })?;
                Ok(WorkerOutcome::FetchedDiff {
                    path: target.path,
                    remote_title,
                    local: local_text,
                    remote: rendered.text,
                })
            },
        )
    }

    fn begin_unlink(
        &mut self,
        target: Option<WorkspacePath>,
        active_document: Option<DocumentId>,
        workspace: &WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let Some(path) = Self::resolve_target(target, active_document, workspace) else {
            return toast("feishu_sync.no_note");
        };
        match self.linked_record(workspace, &path) {
            Ok(Some(record)) => {
                self.modal = Some(FeishuModal::Review(ReviewKind::Unlink {
                    record: Arc::new(record),
                    path,
                }));
                Vec::new()
            }
            Ok(None) => toast("feishu_sync.not_linked"),
            Err(err) => toast_msg(failure_text(&err)),
        }
    }

    /// Validates and submits [`FeishuModal::UrlInput`], starting the background fetch.
    pub(crate) fn submit_url(
        &mut self,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let purpose = match &self.modal {
            Some(FeishuModal::UrlInput { purpose, .. }) => purpose.clone(),
            _ => return Vec::new(),
        };
        let source = match validate_doc_source(&self.url_edit.text) {
            Ok(source) => source,
            Err(_) => {
                if let Some(FeishuModal::UrlInput { error, .. }) = &mut self.modal {
                    *error = Some(i18n::tr("feishu_sync.invalid_url"));
                }
                return Vec::new();
            }
        };
        match purpose {
            UrlPurpose::Import { directory } => {
                let note_dir = directory
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let Ok(probe) = workspace.resolve(&join_rel(&note_dir, "import.md")) else {
                    return toast("feishu_sync.err_other");
                };
                let files = workspace.media_files(&probe);
                self.spawn_cli_job(
                    "feishu_sync.task_import",
                    cli_path,
                    move |cli, cancel, progress| {
                        let req = ImportRequest {
                            source: &source,
                            note_dir: &note_dir,
                            limits: MediaLimits::default(),
                        };
                        let imported = import_document(
                            &mut lark_cli(&cli),
                            &mut WorkspaceSink(files),
                            &req,
                            &mut |p| progress.publish(p),
                            &cancel,
                        )?;
                        Ok(WorkerOutcome::Imported {
                            imported,
                            directory,
                        })
                    },
                )
            }
            UrlPurpose::Link { path } => {
                let Ok(document) = Self::ensure_open(workspace, &path) else {
                    return toast("feishu_sync.err_other");
                };
                let (Some((workspace_root, local_path)), Some(local)) = (
                    Self::canonical_pair(workspace, &path),
                    workspace.document(document).map(LocalSnapshot::capture),
                ) else {
                    return toast("feishu_sync.err_other");
                };
                let files = workspace.media_files(&path);
                let req = LinkRequest {
                    workspace_root,
                    local_path,
                    source,
                };
                self.spawn_cli_job(
                    "feishu_sync.task_link",
                    cli_path,
                    move |cli, cancel, progress| {
                        let link =
                            with_context(&cli, files, MediaLimits::default(), &cancel, |ctx| {
                                prepare_link(&req, local, ctx, &mut |p| progress.publish(p))
                            })?;
                        Ok(WorkerOutcome::PreparedLink {
                            link,
                            path,
                            document,
                        })
                    },
                )
            }
        }
    }

    /// Confirms [`FeishuModal::ImportPreview`]: writes the local Markdown note
    /// atomically, saves its Docx sync link, and emits open/toast actions.
    pub(crate) fn confirm_import(
        &mut self,
        workspace: &mut WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let (imported, directory, wanted) = match self.modal.take() {
            Some(FeishuModal::ImportPreview {
                imported,
                directory,
                suggested_name,
            }) => (imported, directory, suggested_name),
            other => {
                self.modal = other;
                return Vec::new();
            }
        };
        let created = (|| {
            let free = workspace
                .free_name(directory.as_ref(), &wanted, false)
                .map_err(|e| e.to_string())?;
            let dir_str = directory
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            let path = workspace
                .resolve(&join_rel(&dir_str, &free))
                .map_err(|e| e.to_string())?;
            workspace
                .create_file(&path, &imported.text, false)
                .map_err(|e| e.to_string())?;
            let (root, local) =
                Self::canonical_pair(workspace, &path).ok_or_else(|| "canonical".to_owned())?;
            Ok::<_, String>((path, root, local))
        })();
        let Ok((path, root, local)) = created else {
            return toast("feishu_sync.err_other");
        };
        let title = imported.title.clone().unwrap_or(wanted);
        let saved = SyncRecord::new_docx(
            root,
            local,
            imported.account.clone(),
            (&imported.document_id, &imported.source, &title),
            BaseSnapshot::new(imported.text.clone(), imported.revision.clone()),
            None,
        )
        .and_then(|rec| link_store(self.store_root.as_deref())?.save(&rec));
        self.reload_links(workspace);

        let mut actions = vec![FeishuHostAction::OpenNote(path.to_string())];
        if saved.is_err() {
            actions.push(FeishuHostAction::Notice(i18n::tr(
                "feishu_sync.err_link_not_saved",
            )));
        } else {
            let done = i18n::tr_fmt!("feishu_sync.imported", name => path.file_name());
            actions.push(FeishuHostAction::Toast(done));
        }
        if !imported.report.skipped.is_empty() {
            actions.push(FeishuHostAction::Notice(skipped_media_text(
                imported.report.skipped.len(),
            )));
        }
        actions
    }

    /// Executes the user's explicit one-side choice in [`FeishuModal::FirstLink`].
    pub(crate) fn choose_first_link(
        &mut self,
        keep_remote: bool,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let (link, path, document) = match self.modal.take() {
            Some(FeishuModal::FirstLink {
                link,
                path,
                document,
            }) => (link, path, document),
            other => {
                self.modal = other;
                return Vec::new();
            }
        };
        self.diff_state.set_files(Vec::new());
        if !keep_remote {
            let res = link_store(self.store_root.as_deref())
                .map_err(LarkError::from)
                .and_then(|store| link.keep_local(&store));
            self.reload_links(workspace);
            return match res {
                Ok(_) => toast("feishu_sync.linked"),
                Err(err) => toast_msg(failure_text(&err)),
            };
        }
        let files = workspace.media_files(&path);
        let gate = Arc::clone(&self.gate);
        self.spawn_cli_job("feishu_sync.task_apply", cli_path, move |cli, cancel, _| {
            let _permit = gate.try_begin(&link.record.file_token)?;
            with_context(&cli, files, MediaLimits::default(), &cancel, |ctx| {
                link.fetch_media(ctx)
            })?;
            Ok(WorkerOutcome::FetchedFirstLinkMedia {
                link,
                path,
                document,
            })
        })
    }

    /// Validates destination and prepares upload preview inside [`FeishuModal::Create`].
    pub(crate) fn preview_create(&mut self) {
        let parent_input = self.parent_edit.text.clone();
        let Some(FeishuModal::Create {
            request,
            local,
            files,
            destination,
            upload,
            error,
            ..
        }) = &mut self.modal
        else {
            return;
        };
        let parent = match destination {
            CreateDestination::MySpace => Ok(CreateParent::Root),
            CreateDestination::MyLibrary => Ok(CreateParent::Position("my_library".to_owned())),
            CreateDestination::FolderOrWiki => validate_create_parent(&parent_input)
                .map_err(|_| i18n::tr("feishu_sync.invalid_parent")),
        };
        match parent.and_then(|chosen| {
            request.parent = chosen;
            prepare_create(request, local, &NoteMedia(files.clone())).map_err(|e| failure_text(&e))
        }) {
            Ok(built) => {
                *upload = Some(Arc::new(built));
                *error = None;
            }
            Err(msg) => *error = Some(msg),
        }
    }

    /// Re-verifies the open note has not changed and creates the remote Feishu doc.
    pub(crate) fn confirm_create(
        &mut self,
        workspace: &WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let Some(FeishuModal::Create {
            local,
            document,
            upload,
            error,
            ..
        }) = &mut self.modal
        else {
            return Vec::new();
        };
        if upload.is_none() {
            return Vec::new();
        }
        let Some(session) = workspace.document(*document) else {
            return toast("feishu_sync.err_changed");
        };
        if local.verify_current(session).is_err() {
            *local = LocalSnapshot::capture(session);
            *upload = None;
            *error = Some(i18n::tr("feishu_sync.note_changed"));
            return Vec::new();
        }
        let Some(FeishuModal::Create {
            request,
            local,
            files,
            path,
            document,
            upload: Some(upload),
            ..
        }) = self.modal.take()
        else {
            return Vec::new();
        };
        let store_root = self.store_root.clone();
        self.spawn_cli_job(
            "feishu_sync.task_create",
            cli_path,
            move |cli, cancel, _| {
                let store = link_store(store_root.as_deref())?;
                let outcome = with_context(&cli, files, MediaLimits::default(), &cancel, |ctx| {
                    create_document(&request, &local, &upload, ctx, &store)
                })?;
                Ok(WorkerOutcome::WrittenDoc {
                    outcome,
                    path,
                    document,
                    done_key: "feishu_sync.created",
                })
            },
        )
    }
}
