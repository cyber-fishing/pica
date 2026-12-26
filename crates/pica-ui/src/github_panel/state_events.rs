use std::sync::Arc;
use std::time::{Duration, Instant};

use pica_git::{GitConfig, Timeouts};
use pica_workspace::ScanCancel;
use rune::Tx;

use crate::i18n;
use crate::ui_kit::is_site_link;

use super::docs_publish::{
    DocsPushFailure, DocsRunError, describe_docs_error, execute_docs_push_and_pages,
    prepare_docs_site, record_github_pages_publish,
};
use super::docs_site::{
    DocsCancel, DocsPublishContext, DocsSiteBuilder, DocsSitePublisher, GitDocsPublisher,
    WorkspaceSiteBuilder,
};
use super::repo_link::{
    CreateRepoError, describe_create_error, docs_site_address, explain_account_error, folder_name,
};
use super::service::AccountError;
use super::state::{
    AccountState, CreateRepoPending, DocsReviewState, DocsSiteDialogState, DocsSiteStage,
    GitHubEvent, GitHubHostAction, GitHubHostState, GitHubNotice, GitHubNoticeAction,
    GitHubNoticeKind, SignInContinuation, SignInDialogPhase,
};

impl GitHubHostState {
    /// Starts the guided "Publish GitHub docs site…" flow, signing in first if needed.
    pub(crate) fn start_publish_docs_site(&mut self, context: DocsPublishContext) {
        self.menu_open = false;
        if !self.is_signed_in() {
            self.start_sign_in(Some(SignInContinuation::PublishDocsSite(Box::new(context))));
            return;
        }
        self.begin_docs_prepare(context);
    }

    pub(super) fn begin_docs_prepare(&mut self, context: DocsPublishContext) {
        if let Some(prev) = self.docs_dialog.take() {
            prev.cancel.cancel();
        }
        self.docs_run_id = self.docs_run_id.saturating_add(1);
        let run_id = self.docs_run_id;
        let cancel = DocsCancel::new();
        self.docs_dialog = Some(DocsSiteDialogState {
            run_id,
            stage: DocsSiteStage::Preparing {
                detail: i18n::tr("github.docs_checking"),
                progress: None,
            },
            cancel: cancel.clone(),
        });

        let service = Arc::clone(&self.service);
        let (builder, publisher) = self.docs_services(&context);
        let _ = self
            .events
            .spawn_with_sender("github-docs-prepare", move |sender| {
                let progress_tx = sender.clone();
                let result = prepare_docs_site(
                    service,
                    builder,
                    publisher,
                    context.clone(),
                    &cancel,
                    &move |detail, progress| {
                        let _ = progress_tx.send(GitHubEvent::DocsProgress {
                            run_id,
                            detail,
                            progress,
                        });
                    },
                );
                let _ = sender.send(GitHubEvent::DocsPrepared {
                    run_id,
                    context: Box::new(context),
                    result: result.map(Box::new),
                });
            });
    }

    fn docs_services(
        &self,
        context: &DocsPublishContext,
    ) -> (Arc<dyn DocsSiteBuilder>, Arc<dyn DocsSitePublisher>) {
        #[cfg(test)]
        if let Some((b, p)) = &self.test_docs_hooks {
            return (Arc::clone(b), Arc::clone(p));
        }
        let title = folder_name(&context.root);
        let builder: Arc<dyn DocsSiteBuilder> = Arc::new(WorkspaceSiteBuilder {
            root: context.root.clone(),
            config: context.config,
            environment: Arc::clone(&context.environment),
            title,
            note_css: context.note_css.clone(),
            custom_syntax: context.custom_syntax.clone(),
        });
        let publisher: Arc<dyn DocsSitePublisher> = Arc::new(GitDocsPublisher::new(
            GitConfig::system()
                .with_push(context.push_command)
                .with_timeouts(Timeouts::site_publish()),
        ));
        (builder, publisher)
    }

    /// Confirms the staged docs-site preview and pushes `gh-pages` + enables Pages.
    pub(crate) fn confirm_docs_publish(&mut self) {
        let Some(dialog) = self.docs_dialog.as_mut() else {
            return;
        };
        let run_id = dialog.run_id;
        let cancel = dialog.cancel.clone();
        let prev = std::mem::replace(
            &mut dialog.stage,
            DocsSiteStage::Publishing {
                detail: i18n::tr("github.docs_publishing"),
                progress: Some(0.1),
            },
        );
        let DocsSiteStage::Review(review) = prev else {
            dialog.stage = prev;
            return;
        };
        let staged = review.staged;
        let context = staged.context.clone();
        let _ = self
            .events
            .spawn_with_sender("github-docs-push", move |sender| {
                let progress_tx = sender.clone();
                let result =
                    execute_docs_push_and_pages(&staged, &cancel, &move |detail, progress| {
                        let _ = progress_tx.send(GitHubEvent::DocsProgress {
                            run_id,
                            detail,
                            progress,
                        });
                    });
                drop(staged);
                let _ = sender.send(GitHubEvent::DocsPushed {
                    run_id,
                    context: Box::new(context),
                    result,
                });
            });
    }

    /// Retries enabling GitHub Pages after a confirmed push without pushing again.
    pub(crate) fn retry_docs_pages(&mut self) {
        let Some(dialog) = self.docs_dialog.as_mut() else {
            return;
        };
        let run_id = dialog.run_id;
        let DocsSiteStage::PagesRecovery {
            checkpoint, busy, ..
        } = &mut dialog.stage
        else {
            return;
        };
        if *busy {
            return;
        }
        *busy = true;
        let checkpoint = checkpoint.clone();
        let cancel = ScanCancel::new();
        dialog.cancel.pages = cancel.clone();
        let service = Arc::clone(&self.service);
        let _ = self.events.spawn_send("github-docs-pages", move || {
            let result = service
                .ensure_pages(&checkpoint.repository, &cancel)
                .map(|root| {
                    let url = docs_site_address(&root, &checkpoint.folder);
                    record_github_pages_publish(&checkpoint.context, &url);
                    url
                });
            GitHubEvent::DocsPagesRetried {
                run_id,
                checkpoint,
                result,
            }
        });
    }

    /// Cancels and closes the Docs Site dialog (drops staging dir off the UI thread).
    pub(crate) fn close_docs_dialog(&mut self) {
        if let Some(dialog) = self.docs_dialog.take() {
            dialog.cancel.cancel();
            self.docs_run_id = self.docs_run_id.saturating_add(1);
            if matches!(dialog.stage, DocsSiteStage::Review(_)) {
                crate::async_slot::spawn_cleanup_or_run("github-docs-cleanup", move || {
                    drop(dialog);
                });
            }
        }
    }

    /// Retires all GitHub overlays and cancels in-flight work when the `github` plugin disables.
    pub(crate) fn teardown(&mut self) {
        self.menu_open = false;
        self.cancel_sign_in();
        self.close_create_repo();
        self.close_docs_dialog();
        self.manager.close();
    }

    pub(super) fn run_continuation(&mut self, continuation: SignInContinuation) {
        match continuation {
            SignInContinuation::CreateRepo { root, folder } => self.open_create_repo(root, folder),
            SignInContinuation::PublishDocsSite(ctx) => self.begin_docs_prepare(*ctx),
        }
    }

    /// Polls background results and transient UI timers (`CopyButton` + device-code countdown).
    pub(crate) fn poll(&mut self, now: f64, tx: Option<&mut Tx>) -> bool {
        let mut changed = false;
        if self.code_copy_btn.poll(now) {
            changed = true;
        }
        if self.docs_url_copy_btn.poll(now) {
            changed = true;
        }
        while let Some(event) = self.events.try_recv() {
            self.apply_event(event);
            changed = true;
        }
        if self.manager.poll(&self.service) {
            changed = true;
        }
        if let Some(banner) = self.manager.banner.take() {
            let (kind, message) = match banner {
                super::manager::ManagerBanner::Success(msg) => (GitHubNoticeKind::Success, msg),
                super::manager::ManagerBanner::Info(msg) => (GitHubNoticeKind::Info, msg),
                super::manager::ManagerBanner::Warning(msg) => (GitHubNoticeKind::Warning, msg),
                super::manager::ManagerBanner::Error(msg) => (GitHubNoticeKind::Error, msg),
            };
            self.notices.push(GitHubNotice {
                kind,
                message,
                action: None,
            });
            changed = true;
        }
        for err in self.manager.drain_auth_errors() {
            self.handle_auth_error(&err);
            changed = true;
        }
        for action in self.manager.drain_actions() {
            self.actions.push(action);
            changed = true;
        }
        if let Some(dialog) = &self.sign_in_dialog
            && matches!(dialog.phase, SignInDialogPhase::WaitingForUser { .. })
            && let Some(tx) = tx
        {
            tx.wake_after(Duration::from_secs(1));
        }
        changed
    }

    fn apply_event(&mut self, event: GitHubEvent) {
        match event {
            GitHubEvent::Restored { startup, result } => match result {
                Ok(Some(user)) => {
                    self.manager
                        .on_signed_in(&user.login, Arc::clone(&self.service));
                    self.account = Self::signed_in_variant(self.service.as_ref(), user);
                }
                Ok(None) => {
                    if matches!(self.account, AccountState::Restoring) {
                        self.account = AccountState::SignedOut;
                    }
                }
                Err(_) => {
                    self.account = if startup {
                        AccountState::Unreadable
                    } else {
                        self.notices.push(GitHubNotice {
                            kind: GitHubNoticeKind::Error,
                            message: i18n::tr("github.unreadable"),
                            action: None,
                        });
                        AccountState::Unreadable
                    };
                }
            },
            GitHubEvent::DeviceCodeReady { attempt, result } => {
                let Some(dialog) = self.sign_in_dialog.as_mut() else {
                    return;
                };
                if dialog.attempt != attempt {
                    return;
                }
                match result {
                    Ok(code) => {
                        let deadline = Instant::now() + code.expires_in;
                        dialog.phase = SignInDialogPhase::WaitingForUser { code, deadline };
                        let cancel = Arc::clone(&dialog.cancel);
                        let service = Arc::clone(&self.service);
                        let _ = self.events.spawn_send("github-device-poll", move || {
                            let result = service.poll_device_flow(cancel);
                            GitHubEvent::DeviceFlowFinished { attempt, result }
                        });
                    }
                    Err(AccountError::Cancelled) => {
                        self.sign_in_dialog = None;
                    }
                    Err(error) => {
                        dialog.phase = SignInDialogPhase::Failed(error);
                    }
                }
            }
            GitHubEvent::DeviceFlowFinished { attempt, result } => {
                let active = self
                    .sign_in_dialog
                    .as_ref()
                    .is_some_and(|d| d.attempt == attempt);
                if !active {
                    if let Ok(saved) = result {
                        let service = Arc::clone(&self.service);
                        crate::async_slot::spawn_cleanup_or_run(
                            "github-undo-stale-signin",
                            move || {
                                let _ = service.undo_sign_in(&saved);
                            },
                        );
                    }
                    return;
                }
                match result {
                    Ok(saved) => {
                        let continuation = self.sign_in_dialog.take().and_then(|d| d.continuation);
                        let login = saved.user.login.clone();
                        self.account = Self::signed_in_variant(self.service.as_ref(), saved.user);
                        self.manager.on_signed_in(&login, Arc::clone(&self.service));
                        self.notices.push(GitHubNotice {
                            kind: GitHubNoticeKind::Success,
                            message: i18n::tr_fmt!("github.signed_in_toast", login => &login),
                            action: None,
                        });
                        if let Some(next) = continuation {
                            self.run_continuation(next);
                        }
                    }
                    Err(AccountError::Cancelled) => {
                        self.sign_in_dialog = None;
                    }
                    Err(error) => {
                        if let Some(dialog) = self.sign_in_dialog.as_mut() {
                            dialog.phase = SignInDialogPhase::Failed(error);
                        }
                    }
                }
            }
            GitHubEvent::SignedOut(result) => match result {
                Ok(()) => {
                    self.account = AccountState::SignedOut;
                    self.notices.push(GitHubNotice {
                        kind: GitHubNoticeKind::Info,
                        message: i18n::tr("github.signed_out_toast"),
                        action: None,
                    });
                }
                Err(error) => {
                    let reason = explain_account_error(&error);
                    self.notices.push(GitHubNotice {
                        kind: GitHubNoticeKind::Error,
                        message: i18n::tr_fmt!("github.sign_out_failed", message => &reason),
                        action: None,
                    });
                }
            },
            GitHubEvent::CreateRepoFinished {
                replace_origin,
                result,
            } => {
                let Some(dialog) = self.create_repo_dialog.as_mut() else {
                    return;
                };
                dialog.busy = false;
                dialog.cancel = None;
                match result {
                    Ok(created) => {
                        let repo_name = format!("{}/{}", created.owner, created.name);
                        self.create_repo_dialog = None;
                        self.check_persist_warning();
                        self.notices.push(GitHubNotice {
                            kind: GitHubNoticeKind::Success,
                            message: i18n::tr_fmt!("github.repository_created", repository => &repo_name),
                            action: None,
                        });
                        self.manager
                            .on_repository_created(Arc::clone(&self.service));
                        self.actions
                            .push(GitHubHostAction::RepositoryCreated(created));
                    }
                    Err(error) => {
                        dialog.error = Some(describe_create_error(&error));
                        let account_err = match error {
                            CreateRepoError::Account(acc) => Some(acc),
                            CreateRepoError::OriginExists { .. } => {
                                dialog.pending = if let CreateRepoPending::Link {
                                    created, ..
                                } = &dialog.pending
                                {
                                    CreateRepoPending::Link {
                                        created: created.clone(),
                                        replace_origin: true,
                                    }
                                } else {
                                    CreateRepoPending::ReplaceOrigin
                                };
                                None
                            }
                            CreateRepoError::Linking(failure) => {
                                dialog.pending = CreateRepoPending::Link {
                                    created: failure.created,
                                    replace_origin,
                                };
                                None
                            }
                            _ => None,
                        };
                        if let Some(acc) = account_err {
                            self.handle_auth_error(&acc);
                        }
                    }
                }
            }
            GitHubEvent::DocsProgress {
                run_id,
                detail,
                progress,
            } => {
                if let Some(dialog) = self.docs_dialog.as_mut()
                    && dialog.run_id == run_id
                {
                    match &mut dialog.stage {
                        DocsSiteStage::Preparing {
                            detail: d,
                            progress: p,
                        }
                        | DocsSiteStage::Publishing {
                            detail: d,
                            progress: p,
                        } => {
                            *d = detail;
                            *p = progress;
                        }
                        _ => {}
                    }
                }
            }
            GitHubEvent::DocsPrepared {
                run_id,
                context,
                result,
            } => {
                if self.docs_dialog.as_ref().is_none_or(|d| d.run_id != run_id) {
                    return;
                }
                match result {
                    Ok(boxed) => {
                        let (preview, staged) = *boxed;
                        self.check_persist_warning();
                        let local_preview = staged.local_preview();
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::Review(Box::new(DocsReviewState {
                                preview,
                                staged,
                                local_preview,
                                error: None,
                            }));
                        }
                    }
                    Err(DocsRunError::Cancelled) => {
                        self.docs_dialog = None;
                    }
                    Err(error) => {
                        if let DocsRunError::Account(ref acc) = error {
                            self.handle_auth_error(acc);
                        }
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::Failed {
                                message: describe_docs_error(&error),
                                context,
                            };
                        }
                    }
                }
            }
            GitHubEvent::DocsPushed {
                run_id,
                context,
                result,
            } => {
                if self.docs_dialog.as_ref().is_none_or(|d| d.run_id != run_id) {
                    return;
                }
                match result {
                    Ok((url, repo)) => {
                        self.check_persist_warning();
                        let repository = format!("{}/{}", repo.owner, repo.name);
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::Completed {
                                url: url.clone(),
                                repository: repository.clone(),
                            };
                        }
                        self.actions.push(GitHubHostAction::DocsSitePublished {
                            url: url.clone(),
                            repository,
                        });
                        self.notices.push(GitHubNotice {
                            kind: GitHubNoticeKind::Success,
                            message: url.clone(),
                            action: is_site_link(&url).then_some(GitHubNoticeAction::OpenUrl(url)),
                        });
                    }
                    Err(DocsPushFailure::BeforePush(DocsRunError::VisibilityChanged)) => {
                        self.notices.push(GitHubNotice {
                            kind: GitHubNoticeKind::Warning,
                            message: i18n::tr("site_visibility.changed_while_building"),
                            action: None,
                        });
                        self.begin_docs_prepare(*context);
                    }
                    Err(DocsPushFailure::BeforePush(error)) => {
                        if let DocsRunError::Account(ref acc) = error {
                            self.handle_auth_error(acc);
                        }
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::Failed {
                                message: describe_docs_error(&error),
                                context,
                            };
                        }
                    }
                    Err(DocsPushFailure::AfterPush { checkpoint, error }) => {
                        self.handle_auth_error(&error);
                        let msg = if error == AccountError::Cancelled {
                            i18n::tr("github.docs_pages_paused")
                        } else {
                            i18n::tr_fmt!("github.docs_pages_failed", message => &explain_account_error(&error))
                        };
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::PagesRecovery {
                                checkpoint,
                                error: msg,
                                busy: false,
                            };
                        }
                    }
                }
            }
            GitHubEvent::DocsPagesRetried {
                run_id,
                checkpoint,
                result,
            } => {
                if self.docs_dialog.as_ref().is_none_or(|d| d.run_id != run_id) {
                    return;
                }
                match result {
                    Ok(url) => {
                        let repository = format!(
                            "{}/{}",
                            checkpoint.repository.owner, checkpoint.repository.name
                        );
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::Completed {
                                url: url.clone(),
                                repository: repository.clone(),
                            };
                        }
                        self.actions
                            .push(GitHubHostAction::DocsSitePublished { url, repository });
                    }
                    Err(error) => {
                        self.handle_auth_error(&error);
                        if let Some(dialog) = self.docs_dialog.as_mut() {
                            dialog.stage = DocsSiteStage::PagesRecovery {
                                checkpoint,
                                error: i18n::tr_fmt!("github.docs_pages_failed", message => &explain_account_error(&error)),
                                busy: false,
                            };
                        }
                    }
                }
            }
        }
    }
}
