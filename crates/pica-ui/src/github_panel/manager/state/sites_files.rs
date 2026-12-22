use std::sync::Arc;

use rune::TextEdit;

use crate::i18n;

use super::super::super::service::GitHubService;
use super::super::super::state::GitHubHostAction;
use super::super::ops;
use super::super::{ManagerBanner, ManagerEvent};
use super::GitHubManagerState;

impl GitHubManagerState {
    // -----------------------------------------------------------------------
    // Tab 1: Account-Wide Published Sites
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
        self.sites_repo_owner = owner;
        self.sites_repo_name = name;
        self.selected_site = None;
        self.confirm = None;
        self.refresh_sites(service);
    }

    pub(super) fn refresh_sites(&mut self, service: Arc<dyn GitHubService>) {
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
    // Tab 2: All-Repos File & Document Manager
    // -----------------------------------------------------------------------

    pub(in super::super) fn select_repo(&mut self, index: usize, service: Arc<dyn GitHubService>) {
        let Some(repo) = self.repos.get(index).cloned() else {
            return;
        };
        self.selected_repo = Some(index);
        self.branches.clear();
        self.selected_branch = repo.default_branch.clone();
        self.tree = None;
        self.selected_file_path = None;
        self.loaded_file = None;
        self.new_file_mode = false;
        self.confirm = None;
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
        self.selected_branch = Some(branch.clone());
        self.tree = None;
        self.selected_file_path = None;
        self.loaded_file = None;
        self.new_file_mode = false;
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
        let branch = self.selected_branch.clone();
        self.selected_file_path = Some(path.clone());
        self.new_file_mode = false;
        self.loaded_file = None;
        self.files_loading = true;
        self.confirm = None;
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
        self.new_file_mode = true;
        self.selected_file_path = None;
        self.loaded_file = None;
        self.new_file_path = TextEdit::default();
        self.file_editor = TextEdit::default();
        self.file_commit_msg = TextEdit::default();
        self.confirm = None;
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
                    "github_manager.files_path_placeholder",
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
        let bytes = self.file_editor.text.as_bytes().to_vec();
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
