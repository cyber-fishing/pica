use std::sync::Arc;

use pica_lark::docx::{DocxPlan, DocxPull, FirstLink, Keep, MediaLimits, RichKind, prepare_push};
use pica_lark::{CancelToken, LarkError, LocalSnapshot, SyncRecord};
use pica_workspace::{DocumentId, WorkspacePath, WorkspaceSession};

use crate::diff_ui::VirtualDiffFile;
use crate::i18n;

use super::DIFF_CONTEXT_LINES;
use super::helpers::{
    NoteMedia, build_diff_state, failure_text, lark_cli, link_store, note_file_name, now_timestamp,
    skipped_media_text, toast, toast_msg, validate_cli_path, with_context,
};
use super::state::{ActiveJob, FeishuHostState, PendingModalAction, SharedProgress, WorkerOutcome};
use super::types::{ConflictResolver, FeishuHostAction, FeishuModal, RemoteState, ReviewKind};

impl FeishuHostState {
    /// Applies the user's per-block (or all-local / all-remote) choices in
    /// [`FeishuModal::Conflict`], running `recheck_remote` before applying.
    pub(crate) fn apply_conflict(
        &mut self,
        all_override: Option<Keep>,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let mut resolver = match self.modal.take() {
            Some(FeishuModal::Conflict(resolver)) => resolver,
            other => {
                self.modal = other;
                return Vec::new();
            }
        };
        if let Some(keep) = all_override {
            resolver.choose_all(keep);
        }
        match resolver.resolve() {
            Ok(pull) => {
                self.start_recheck_pull(Arc::new(pull), resolver.path, resolver.document, cli_path)
            }
            Err(err) => toast_msg(failure_text(&err)),
        }
    }

    /// Executes the confirmed action of [`FeishuModal::Review`].
    pub(crate) fn confirm_review(
        &mut self,
        workspace: &WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let review = match &self.modal {
            Some(FeishuModal::Review(kind)) => kind.clone(),
            _ => return Vec::new(),
        };
        match review {
            ReviewKind::Unlink { record, .. } => {
                self.close_modal();
                let removed =
                    link_store(self.store_root.as_deref()).and_then(|s| s.remove(&record.id));
                self.reload_links(workspace);
                if removed.is_ok() {
                    toast("feishu_sync.unlinked")
                } else {
                    toast("feishu_sync.err_other")
                }
            }
            ReviewKind::Pull {
                pull,
                path,
                document,
                ..
            }
            | ReviewKind::Rendering {
                pull,
                path,
                document,
                ..
            } => {
                self.close_modal();
                self.start_recheck_pull(pull, path, document, cli_path)
            }
            ReviewKind::Push {
                push,
                path,
                document,
                acknowledged,
                ..
            } => {
                if !push.losses.is_empty() && !acknowledged {
                    return Vec::new();
                }
                let kinds: Vec<RichKind> = push.losses.iter().map(|l| l.kind).collect();
                let approval = match push.approve(&kinds) {
                    Ok(a) => a,
                    Err(err) => return toast_msg(failure_text(&err)),
                };
                if !workspace
                    .document(document)
                    .is_some_and(|s| push.verify_local(s).is_ok())
                {
                    self.close_modal();
                    return toast_msg(failure_text(&LarkError::StalePlan));
                }
                self.close_modal();
                let files = workspace.media_files(&path);
                let store_root = self.store_root.clone();
                let gate = Arc::clone(&self.gate);
                self.spawn_cli_job("feishu_sync.task_push", cli_path, move |cli, cancel, _| {
                    let _permit = gate.try_begin(&push.document)?;
                    let store = link_store(store_root.as_deref())?;
                    let outcome =
                        with_context(&cli, files, MediaLimits::default(), &cancel, |ctx| {
                            push.execute(&approval, ctx, &store)
                        })?;
                    Ok(WorkerOutcome::WrittenDoc {
                        outcome,
                        path,
                        document,
                        done_key: "feishu_sync.pushed",
                    })
                })
            }
        }
    }

    fn start_recheck_pull(
        &mut self,
        pull: Arc<DocxPull>,
        path: WorkspacePath,
        document: DocumentId,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let store_root = self.store_root.clone();
        let gate = Arc::clone(&self.gate);
        self.spawn_cli_job("feishu_sync.task_apply", cli_path, move |cli, cancel, _| {
            let stored = link_store(store_root.as_deref())?.load(&pull.link_id)?;
            let _permit = gate.try_begin(&stored.file_token)?;
            pull.recheck_remote(&mut lark_cli(&cli), &cancel)?;
            Ok(WorkerOutcome::RecheckedPull {
                pull,
                path,
                document,
            })
        })
    }

    pub(super) fn spawn_cli_job(
        &mut self,
        title_key: &'static str,
        cli_path: &str,
        work: impl FnOnce(String, CancelToken, SharedProgress) -> Result<WorkerOutcome, LarkError>
        + Send
        + 'static,
    ) -> Vec<FeishuHostAction> {
        if validate_cli_path(cli_path).is_err() {
            return toast("feishu_sync.err_cli");
        }
        self.cancel_active_job();
        let cancel = CancelToken::new();
        let progress = SharedProgress::default();
        self.active_job = Some(ActiveJob {
            cancel: cancel.clone(),
            progress: progress.clone(),
        });
        self.modal = Some(FeishuModal::Working {
            title_key,
            progress: None,
        });
        let cli = cli_path.to_owned();
        if !self
            .job_task
            .spawn("pica-feishu-job", move || work(cli, cancel, progress))
        {
            self.active_job = None;
            self.modal = None;
            return toast("feishu_sync.err_other");
        }
        Vec::new()
    }

    /// Executes any pending UI modal confirmation queued by [`modal_view`].
    pub(crate) fn process_pending(
        &mut self,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let Some(action) = self.pending_action.take() else {
            return Vec::new();
        };
        match action {
            PendingModalAction::SubmitUrl => self.submit_url(workspace, cli_path),
            PendingModalAction::ConfirmImport => self.confirm_import(workspace),
            PendingModalAction::FirstLinkChoice { keep_remote } => {
                self.choose_first_link(keep_remote, workspace, cli_path)
            }
            PendingModalAction::CreatePreview => {
                self.preview_create();
                Vec::new()
            }
            PendingModalAction::ConfirmCreate => self.confirm_create(workspace, cli_path),
            PendingModalAction::ConfirmReview => self.confirm_review(workspace, cli_path),
            PendingModalAction::ApplyConflict(override_all) => {
                self.apply_conflict(override_all, cli_path)
            }
        }
    }

    /// Polls progress updates and finished background jobs on the UI thread.
    /// Returns `(changed, actions)` so modal/progress/cancel updates immediately
    /// trigger UI rebuilds even when no external host action was emitted (#556).
    pub(crate) fn drain(
        &mut self,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> (bool, Vec<FeishuHostAction>) {
        let had_pending = self.pending_action.is_some();
        let mut changed = had_pending;
        let mut actions = self.process_pending(workspace, cli_path);
        if let Some(job) = &self.active_job
            && let Some(latest) = job.progress.take()
            && let Some(FeishuModal::Working { progress, .. }) = &mut self.modal
        {
            *progress = Some(latest);
            changed = true;
        }
        if let Some(result) = self.job_task.poll() {
            self.active_job = None;
            if matches!(self.modal, Some(FeishuModal::Working { .. })) {
                self.modal = None;
            }
            changed = true;
            match result {
                Err(LarkError::Cancelled) => {}
                Err(error) => {
                    self.reload_links(workspace);
                    actions.push(FeishuHostAction::Toast(failure_text(&error)));
                }
                Ok(outcome) => actions.extend(self.handle_outcome(outcome, workspace, cli_path)),
            }
        }
        changed |= !actions.is_empty();
        (changed, actions)
    }

    fn load_diff(&mut self, path: &WorkspacePath, old: &str, new: &str) -> bool {
        if old == new {
            self.diff_state.set_files(Vec::new());
            return false;
        }
        self.diff_state = build_diff_state(&path.to_string(), old, new, self.diff_state.mode());
        true
    }

    fn handle_outcome(
        &mut self,
        outcome: WorkerOutcome,
        workspace: &mut WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        match outcome {
            WorkerOutcome::Imported {
                imported,
                directory,
            } => {
                let suggested_name =
                    note_file_name(imported.title.as_deref(), imported.document_id.as_str());
                self.modal = Some(FeishuModal::ImportPreview {
                    imported: Arc::new(imported),
                    directory,
                    suggested_name,
                });
                Vec::new()
            }
            WorkerOutcome::PreparedLink {
                link,
                path,
                document,
            } => {
                if link.is_identical() {
                    let res = link_store(self.store_root.as_deref())
                        .map_err(LarkError::from)
                        .and_then(|s| link.keep_local(&s));
                    self.reload_links(workspace);
                    return match res {
                        Ok(_) => toast("feishu_sync.linked"),
                        Err(err) => toast_msg(failure_text(&err)),
                    };
                }
                self.load_diff(&path, &link.local.rope.to_string(), &link.remote_text);
                self.modal = Some(FeishuModal::FirstLink {
                    link: Arc::new(link),
                    path,
                    document,
                });
                Vec::new()
            }
            WorkerOutcome::FetchedFirstLinkMedia {
                link,
                path,
                document,
            } => self.commit_first_link_remote(&link, &path, document, workspace),
            WorkerOutcome::FetchedDiff {
                path,
                remote_title,
                local,
                remote,
            } => {
                let file = VirtualDiffFile::from_texts(
                    path.to_string(),
                    &local,
                    &remote,
                    DIFF_CONTEXT_LINES,
                );
                let (additions, deletions) = (file.additions(), file.deletions());
                if additions == 0 && deletions == 0 {
                    return toast("feishu_sync.up_to_date");
                }
                self.diff_state.set_files(vec![file]);
                self.modal = Some(FeishuModal::Diff {
                    path,
                    remote_title,
                    additions,
                    deletions,
                });
                Vec::new()
            }
            WorkerOutcome::PlannedSync {
                record,
                path,
                document,
                plan,
            } => self.handle_sync_plan(record, path, document, plan, workspace, cli_path),
            WorkerOutcome::PreparedPush {
                push,
                base_content,
                path,
                document,
            } => {
                let has_diff = self.load_diff(&path, &base_content, &push.local.rope.to_string());
                self.modal = Some(FeishuModal::Review(ReviewKind::Push {
                    push: Arc::new(push),
                    path,
                    document,
                    acknowledged: false,
                    has_diff,
                }));
                Vec::new()
            }
            WorkerOutcome::RecheckedPull {
                pull,
                path,
                document,
            } => self.commit_pull(&pull, &path, document, workspace),
            WorkerOutcome::WrittenDoc {
                outcome,
                path,
                document,
                done_key,
            } => {
                self.mark_remote_state(&path, None);
                self.reload_links(workspace);
                let actions = toast(done_key);
                if let Some(pull) = outcome.follow_up {
                    let has_diff =
                        self.load_diff(&path, &pull.local.rope.to_string(), &pull.result);
                    self.modal = Some(FeishuModal::Review(ReviewKind::Rendering {
                        pull: Arc::new(pull),
                        path,
                        document,
                        has_diff,
                    }));
                }
                actions
            }
        }
    }

    fn handle_sync_plan(
        &mut self,
        record: SyncRecord,
        path: WorkspacePath,
        document: DocumentId,
        plan: DocxPlan,
        workspace: &WorkspaceSession,
        cli_path: &str,
    ) -> Vec<FeishuHostAction> {
        let remote = match &plan {
            DocxPlan::Pull(_) => Some(RemoteState::Updated),
            DocxPlan::Conflict(_) => Some(RemoteState::Conflict),
            _ => None,
        };
        self.mark_remote_state(&path, remote);
        match plan {
            DocxPlan::UpToDate => toast("feishu_sync.up_to_date"),
            DocxPlan::LocalChanges => {
                let Some(local) = workspace.document(document).map(LocalSnapshot::capture) else {
                    return toast_msg(failure_text(&LarkError::StalePlan));
                };
                let files = workspace.media_files(&path);
                let base_content = record.base.content.clone();
                let gate = Arc::clone(&self.gate);
                self.spawn_cli_job("feishu_sync.task_check", cli_path, move |cli, cancel, _| {
                    let _permit = gate.try_begin(&record.file_token)?;
                    let push = prepare_push(
                        &record,
                        local,
                        &NoteMedia(files),
                        &mut lark_cli(&cli),
                        &cancel,
                    )?;
                    Ok(WorkerOutcome::PreparedPush {
                        push,
                        base_content,
                        path,
                        document,
                    })
                })
            }
            DocxPlan::Pull(pull) => {
                let has_diff = self.load_diff(&path, &pull.local.rope.to_string(), &pull.result);
                self.modal = Some(FeishuModal::Review(ReviewKind::Pull {
                    pull: Arc::new(*pull),
                    path,
                    document,
                    has_diff,
                }));
                Vec::new()
            }
            DocxPlan::Conflict(conflict) => {
                self.modal = Some(FeishuModal::Conflict(ConflictResolver::new(
                    Arc::new(*conflict),
                    path,
                    document,
                )));
                Vec::new()
            }
            DocxPlan::ResourceLimit(_) | DocxPlan::RelinkRequired(_) => {
                toast_msg(failure_text(&LarkError::InvalidInput("relink")))
            }
        }
    }

    fn commit_first_link_remote(
        &mut self,
        link: &FirstLink,
        path: &WorkspacePath,
        document: DocumentId,
        workspace: &mut WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let applied = (|| {
            let store = link_store(self.store_root.as_deref())?;
            let session = workspace
                .document_mut(document)
                .ok_or(LarkError::StalePlan)?;
            let before_rev = session.revision();
            let record = link.keep_remote(session, &store, now_timestamp())?;
            Ok::<_, LarkError>((record, session.revision() != before_rev))
        })();
        self.reload_links(workspace);
        match applied {
            Ok((_, mutated)) => {
                self.mark_remote_state(path, None);
                let mut actions = Vec::new();
                if mutated {
                    actions.push(FeishuHostAction::ApplyPulledText {
                        path: path.to_string(),
                        text: link.remote_text.clone(),
                    });
                }
                actions.push(FeishuHostAction::Toast(i18n::tr("feishu_sync.applied")));
                actions
            }
            Err(err) => toast_msg(failure_text(&err)),
        }
    }

    fn commit_pull(
        &mut self,
        pull: &DocxPull,
        path: &WorkspacePath,
        document: DocumentId,
        workspace: &mut WorkspaceSession,
    ) -> Vec<FeishuHostAction> {
        let applied = (|| {
            let store = link_store(self.store_root.as_deref())?;
            let session = workspace
                .document_mut(document)
                .ok_or(LarkError::StalePlan)?;
            let before_rev = session.revision();
            let record = pull.apply(session, &store, now_timestamp())?;
            Ok::<_, LarkError>((record, session.revision() != before_rev))
        })();
        self.reload_links(workspace);
        match applied {
            Ok((_, mutated)) => {
                self.mark_remote_state(path, None);
                let mut actions = Vec::new();
                if mutated {
                    actions.push(FeishuHostAction::ApplyPulledText {
                        path: path.to_string(),
                        text: pull.result.clone(),
                    });
                }
                actions.push(FeishuHostAction::Toast(i18n::tr("feishu_sync.applied")));
                if !pull.media.skipped.is_empty() {
                    actions.push(FeishuHostAction::Notice(skipped_media_text(
                        pull.media.skipped.len(),
                    )));
                }
                actions
            }
            Err(err) => toast_msg(failure_text(&err)),
        }
    }
}
