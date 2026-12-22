use std::sync::Arc;

use rune::TextEdit;

use crate::i18n;

use super::super::super::service::GitHubService;
use super::super::super::state::GitHubHostAction;
use super::super::look::LookState;
use super::super::ops;
use super::super::{DraftExit, ManagerBanner, ManagerEvent, PendingConfirm};
use super::GitHubManagerState;

impl GitHubManagerState {
    // -----------------------------------------------------------------------
    // Account-Wide Published Sites
    // -----------------------------------------------------------------------

    pub(super) fn refresh_repos(&mut self, service: Arc<dyn GitHubService>) {
        self.repos_loading = true;
        let generation = self.generation;
        let _ = self.events.spawn_send("gh-mgr-repos", move || {
            let result = ops::load_repos(service.as_ref());
            ManagerEvent::ReposLoaded { generation, result }
        });
    }

    pub(in super::super) fn select_sites_repo(
        &mut self,
        owner: String,
        name: String,
        service: Arc<dyn GitHubService>,
    ) {
        if self.busy {
            return;
        }
        if self.look_dirty() {
            self.banner = Some(ManagerBanner::Warning(i18n::tr(
                "github_manager.look_unsaved",
            )));
            return;
        }
        self.look = LookState::default();
        self.sites_repo_owner = owner;
        self.sites_repo_name = name;
        self.sites_pages = None;
        self.sites.clear();
        self.selected_site = None;
        self.confirm = None;
        self.refresh_sites(service);
    }

    pub(in super::super) fn refresh_sites(&mut self, service: Arc<dyn GitHubService>) {
        let owner = self.sites_repo_owner.clone();
        let name = self.sites_repo_name.clone();
        if owner.is_empty() || name.is_empty() {
            return;
        }
        let (clone_url, html_url) = self
            .repos
            .iter()
            .find(|r| r.owner == owner && r.name == name)
            .map(|r| (r.clone_url.clone(), r.html_url.clone()))
            .unwrap_or_else(|| {
                (
                    format!("https://github.com/{owner}/{name}.git"),
                    format!("https://github.com/{owner}/{name}"),
                )
            });
        self.sites_loading = true;
        let generation = self.generation;
        let cache_dir = self.cache_dir();
        let push_command = self.push_command();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-sites", move || {
            let (summary, result, auth_error) = ops::load_sites_for_repo(
                service.as_ref(),
                &owner,
                &name,
                &clone_url,
                &html_url,
                &cache_dir,
                push_command,
                &cancel,
            );
            ManagerEvent::SitesLoaded {
                generation,
                summary,
                result,
                auth_error,
            }
        });
    }

    pub(in super::super) fn enable_sites_pages(
        &mut self,
        owner: String,
        name: String,
        branch: String,
        service: Arc<dyn GitHubService>,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        let generation = self.generation;
        let _ = self.events.spawn_send("gh-mgr-enable-pages", move || {
            let result = ops::enable_repo_pages(service.as_ref(), &owner, &name, &branch);
            ManagerEvent::PagesEnabled { generation, result }
        });
    }

    pub(in super::super) fn open_local_source_for_published_file(
        &mut self,
        published_rel: &str,
    ) -> bool {
        let Some(root) = self.local_target.as_deref() else {
            return false;
        };
        if let Some(found) = ops::resolve_local_source_for_published_file(root, published_rel) {
            self.actions
                .push(GitHubHostAction::OpenWorkspaceFile(found));
            return true;
        }
        false
    }

    // -----------------------------------------------------------------------
    // All-Repos File & Document Manager
    // -----------------------------------------------------------------------

    /// Whether the remote-file editor holds text that is not on GitHub.
    #[must_use]
    pub(in crate::github_panel) fn draft_dirty(&self) -> bool {
        if self.new_file_mode {
            !self.new_file_path.text.trim().is_empty() || !self.file_editor.text.is_empty()
        } else {
            self.loaded_file
                .as_ref()
                .is_some_and(|f| f.text().is_some())
                && self.file_editor.text != self.editor_baseline
        }
    }

    /// Returns `true` when navigation has to wait: a save is running, or an
    /// unsaved draft needs the user's answer first.
    fn hold_for_draft(&mut self, exit: DraftExit) -> bool {
        if self.busy {
            return true;
        }
        if self.draft_dirty() {
            self.confirm = Some(PendingConfirm::DiscardDraft(exit));
            return true;
        }
        false
    }

    /// Drops the draft and continues to where the user was heading.
    pub(super) fn discard_draft(&mut self, exit: DraftExit, service: Arc<dyn GitHubService>) {
        self.clear_editor();
        match exit {
            DraftExit::Repo { owner, name } => {
                if let Some(index) = self
                    .repos
                    .iter()
                    .position(|r| r.owner == owner && r.name == name)
                {
                    self.select_repo(index, service);
                }
            }
            DraftExit::Branch(branch) => self.select_branch(branch, service),
            DraftExit::File(path) => self.open_remote_file(path, service),
            DraftExit::NewFile => self.begin_new_file(),
        }
    }

    pub(super) fn clear_editor(&mut self) {
        self.selected_file_path = None;
        self.loaded_file = None;
        self.new_file_mode = false;
        self.new_file_path = TextEdit::default();
        self.file_editor = TextEdit::default();
        self.editor_baseline = String::new();
        self.file_commit_msg = TextEdit::default();
        self.confirm = None;
    }

    pub(in super::super) fn toggle_dir(&mut self, path: &str) {
        if !self.expanded_dirs.remove(path) {
            self.expanded_dirs.insert(path.to_owned());
        }
    }

    /// Opens every folder above `path` so the file is visible in the tree.
    pub(super) fn reveal_in_tree(&mut self, path: &str) {
        for (idx, _) in path.match_indices('/') {
            self.expanded_dirs.insert(path[..idx].to_owned());
        }
    }

    pub(in crate::github_panel) fn select_repo(
        &mut self,
        index: usize,
        service: Arc<dyn GitHubService>,
    ) {
        let Some(repo) = self.repos.get(index).cloned() else {
            return;
        };
        if self.hold_for_draft(DraftExit::Repo {
            owner: repo.owner.clone(),
            name: repo.name.clone(),
        }) {
            return;
        }
        self.clear_editor();
        self.selected_repo = Some(index);
        self.branches.clear();
        self.selected_branch = repo.default_branch.clone();
        self.tree = None;
        self.expanded_dirs.clear();
        self.file_search = TextEdit::default();
        self.load_branches(service, repo.owner, repo.name);
    }

    pub(super) fn load_branches(
        &mut self,
        service: Arc<dyn GitHubService>,
        owner: String,
        name: String,
    ) {
        self.files_loading = true;
        let generation = self.generation;
        let _ = self.events.spawn_send("gh-mgr-branches", move || {
            let result = ops::load_branches(service.as_ref(), &owner, &name);
            ManagerEvent::BranchesLoaded {
                generation,
                owner,
                name,
                result,
            }
        });
    }

    pub(in super::super) fn select_branch(
        &mut self,
        branch: String,
        service: Arc<dyn GitHubService>,
    ) {
        let Some(repo) = self.selected_repo().cloned() else {
            return;
        };
        if self.hold_for_draft(DraftExit::Branch(branch.clone())) {
            return;
        }
        self.clear_editor();
        self.selected_branch = Some(branch.clone());
        self.tree = None;
        self.load_tree(service, repo.owner, repo.name, branch);
    }

    pub(super) fn load_tree(
        &mut self,
        service: Arc<dyn GitHubService>,
        owner: String,
        name: String,
        branch: String,
    ) {
        self.files_loading = true;
        let generation = self.generation;
        let _ = self.events.spawn_send("gh-mgr-tree", move || {
            let result = ops::load_tree(service.as_ref(), &owner, &name, &branch);
            ManagerEvent::TreeLoaded {
                generation,
                owner,
                name,
                branch,
                result,
            }
        });
    }

    pub(in crate::github_panel) fn open_remote_file(
        &mut self,
        path: String,
        service: Arc<dyn GitHubService>,
    ) {
        let Some(repo) = self.selected_repo().cloned() else {
            return;
        };
        if self.selected_file_path.as_deref() == Some(path.as_str())
            && (self.loaded_file.is_some() || self.files_loading)
        {
            return;
        }
        if self.hold_for_draft(DraftExit::File(path.clone())) {
            return;
        }
        let branch = self.selected_branch.clone();
        self.clear_editor();
        self.selected_file_path = Some(path.clone());
        self.files_loading = true;
        let generation = self.generation;
        let _ = self.events.spawn_send("gh-mgr-file", move || {
            let result = ops::load_file_content(
                service.as_ref(),
                &repo.owner,
                &repo.name,
                &path,
                branch.as_deref(),
            );
            ManagerEvent::FileLoaded {
                generation,
                path,
                result,
            }
        });
    }

    pub(in super::super) fn begin_new_file(&mut self) {
        if self.hold_for_draft(DraftExit::NewFile) {
            return;
        }
        self.clear_editor();
        self.new_file_mode = true;
    }

    pub(in crate::github_panel) fn save_remote_file(&mut self, service: Arc<dyn GitHubService>) {
        if self.busy {
            return;
        }
        let Some(repo) = self.selected_repo().cloned() else {
            return;
        };
        let Some(branch) = self.selected_branch.clone() else {
            return;
        };
        let (path, expected_sha) = if self.new_file_mode {
            let p = self.new_file_path.text.trim().to_owned();
            if p.is_empty() {
                self.banner = Some(ManagerBanner::Warning(i18n::tr(
                    "github_manager.files_path_required",
                )));
                return;
            }
            (p, None)
        } else if let Some(loaded) = &self.loaded_file {
            (loaded.path.clone(), Some(loaded.sha.clone()))
        } else {
            return;
        };
        let message = {
            let raw = self.file_commit_msg.text.trim();
            if raw.is_empty() {
                i18n::tr("github_manager.files_commit_placeholder")
            } else {
                raw.to_owned()
            }
        };
        let text = self.file_editor.text.to_string();
        let bytes = text.as_bytes().to_vec();
        self.saving_text = Some(text);
        self.busy = true;
        let generation = self.generation;
        let _ = self.events.spawn_send("gh-mgr-upsert", move || {
            let result = ops::upsert_remote_file(
                service.as_ref(),
                &repo.owner,
                &repo.name,
                &path,
                &branch,
                &bytes,
                &message,
                expected_sha.as_deref(),
            );
            ManagerEvent::FileSaved { generation, result }
        });
    }

    /// Downloads right away, or asks first when a local file would be replaced.
    pub(in crate::github_panel) fn request_download(&mut self) {
        let (Some(root), Some(loaded)) = (&self.local_target, &self.loaded_file) else {
            return;
        };
        if root.join(&loaded.path).symlink_metadata().is_ok() {
            self.confirm = Some(PendingConfirm::ReplaceLocalFile {
                path: loaded.path.clone(),
            });
        } else {
            self.download_loaded_file();
        }
    }

    pub(in crate::github_panel) fn download_loaded_file(&mut self) {
        if self.busy {
            return;
        }
        let Some(loaded) = self.loaded_file.clone() else {
            return;
        };
        let Some(root) = self.local_target.clone() else {
            return;
        };
        self.busy = true;
        let generation = self.generation;
        let _ = self.events.spawn_send("gh-mgr-download", move || {
            let result = ops::download_file_to_workspace(&root, &loaded.path, &loaded.bytes);
            ManagerEvent::FileDownloaded { generation, result }
        });
    }
}
