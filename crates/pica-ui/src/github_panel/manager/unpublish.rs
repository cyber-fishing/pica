//! Taking a published site, or single files of it, offline.
//!
//! A docs branch has an overview page listing every site. Removing a site
//! refreshes that page in the same push, so visitors never see a card that
//! leads nowhere.

use std::path::Path;
use std::sync::Arc;

use pica_export::{CancelToken as ExportCancel, DocsSite, ExportError};
use pica_git::{CancelToken, GitError, PublishPlan, Publisher, PushCommand};

use crate::i18n;

use super::super::docs_site::{TempStagingDir, build_docs_index};
use super::super::repo_link::{describe_git_error, explain_account_error};
use super::super::service::{AccountError, GitHubService};
use super::ops::git_config;

type BuildOverview =
    dyn Fn(&Path, &str, Vec<DocsSite>) -> Result<Vec<String>, ExportError> + Send + Sync;

/// Renders the overview page of a docs branch into a directory.
#[derive(Clone)]
pub(crate) struct OverviewBuilder(Arc<BuildOverview>);

impl std::fmt::Debug for OverviewBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OverviewBuilder")
    }
}

impl OverviewBuilder {
    pub(crate) fn new(
        build: impl Fn(&Path, &str, Vec<DocsSite>) -> Result<Vec<String>, ExportError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self(Arc::new(build))
    }

    /// The production renderer, using the export runtime bundled with Pica.
    pub(crate) fn bundled() -> Self {
        Self::new(|output, title, sites| {
            build_docs_index(
                &pica_export::BundledEnvironment::installed(),
                output,
                title,
                sites,
                &ExportCancel::new(),
            )
        })
    }
}

/// What to take offline.
pub(super) struct Unpublish<'a> {
    pub cache_dir: &'a Path,
    pub repo_url: &'a str,
    pub owner: &'a str,
    pub branch: &'a str,
    pub subdir: Option<&'a str>,
    /// Single files of the site, or the whole site.
    pub paths: Option<&'a [String]>,
    pub push_command: PushCommand,
    pub overview: &'a OverviewBuilder,
}

/// Outcome of a successful removal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::github_panel) enum Unpublished {
    Done,
    /// The site is offline, but the overview page still lists it.
    OverviewStale {
        reason: String,
    },
}

pub(super) fn unpublish(
    service: &dyn GitHubService,
    request: &Unpublish<'_>,
    cancel: &CancelToken,
) -> (Result<Unpublished, String>, Option<AccountError>) {
    let auth = match service.git_auth() {
        Ok(auth) => auth,
        Err(err) => return (Err(explain_account_error(&err)), Some(err)),
    };
    let publisher = Publisher::new(git_config(request.push_command));
    let run = || -> Result<Unpublished, GitError> {
        let mut plan = publisher.plan_delete_published(
            request.cache_dir,
            request.repo_url,
            request.branch,
            request.subdir,
            request.paths,
            auth.as_ref(),
            cancel,
        )?;
        let mut outcome = Unpublished::Done;
        // A root-level site has no overview beside it.
        if request.subdir.is_some() && request.paths.is_none() && publisher.has_overview(&plan)? {
            // Taking content offline matters more than the page listing it.
            match refresh_overview(&publisher, &mut plan, request, cancel) {
                Ok(()) => {}
                Err(RefreshError::Git(GitError::Cancelled)) => return Err(GitError::Cancelled),
                Err(error) => {
                    outcome = Unpublished::OverviewStale {
                        reason: match error {
                            RefreshError::Git(err) => describe_git_error(&err),
                            RefreshError::Export(err) => err.to_string(),
                        },
                    };
                }
            }
        }
        publisher.push(&plan, cancel, auth.as_ref())?;
        Ok(outcome)
    };
    (run().map_err(|err| describe_git_error(&err)), None)
}

enum RefreshError {
    Git(GitError),
    Export(ExportError),
}

fn refresh_overview(
    publisher: &Publisher,
    plan: &mut PublishPlan,
    request: &Unpublish<'_>,
    cancel: &CancelToken,
) -> Result<(), RefreshError> {
    let sites = publisher
        .sites_in_plan(plan)
        .map_err(RefreshError::Git)?
        .into_iter()
        .map(|site| DocsSite {
            folder: site.folder,
            summary: site.summary,
        })
        .collect();
    let work = TempStagingDir::create("pica-docs-overview")
        .map_err(|err| RefreshError::Git(err.into()))?;
    let title = i18n::tr_fmt!("github.docs_index_title", login => request.owner);
    (request.overview.0)(work.path(), &title, sites).map_err(RefreshError::Export)?;
    publisher
        .add_root_files(plan, work.path(), cancel)
        .map_err(RefreshError::Git)
}

#[cfg(test)]
mod tests {
    use super::super::super::tests::fake::FakeGitHubService;
    use super::*;
    use pica_git::{PublishRequest, Repo};

    const PAGES: &str = "gh-pages";

    struct Docs {
        remote: tempfile::TempDir,
        cache: tempfile::TempDir,
        publisher: Publisher,
        cancel: CancelToken,
    }

    impl Docs {
        fn new() -> Self {
            let remote = tempfile::tempdir().unwrap();
            let cancel = CancelToken::new();
            Repo::init(remote.path(), &cancel).unwrap();
            Self {
                remote,
                cache: tempfile::tempdir().unwrap(),
                publisher: Publisher::new(git_config(PushCommand::Push)),
                cancel,
            }
        }

        fn url(&self) -> &str {
            self.remote.path().to_str().unwrap()
        }

        fn publish(&self, folder: &str, overview: Option<&str>) {
            let site = tempfile::tempdir().unwrap();
            std::fs::write(site.path().join("index.html"), "page\r\n").unwrap();
            std::fs::write(
                site.path().join("site.json"),
                format!(r#"{{"schema":1,"title":"{folder}","pages":1}}"#),
            )
            .unwrap();
            let request = PublishRequest {
                site: site.path(),
                cache: self.cache.path(),
                url: self.url(),
                branch: PAGES,
                subdir: Some(folder),
                replace_history: false,
            };
            let mut plan = self.publisher.plan(&request, &self.cancel, None).unwrap();
            if let Some(text) = overview {
                let root = tempfile::tempdir().unwrap();
                std::fs::write(root.path().join("index.html"), text).unwrap();
                self.publisher
                    .add_root_files(&mut plan, root.path(), &self.cancel)
                    .unwrap();
            }
            self.publisher.push(&plan, &self.cancel, None).unwrap();
        }

        fn unpublish(&self, folder: &str, overview: &OverviewBuilder) -> Unpublished {
            let request = Unpublish {
                cache_dir: self.cache.path(),
                repo_url: self.url(),
                owner: "octo-cat",
                branch: PAGES,
                subdir: Some(folder),
                paths: None,
                push_command: PushCommand::Push,
                overview,
            };
            let (result, auth) = unpublish(&FakeGitHubService::new(), &request, &self.cancel);
            assert!(auth.is_none());
            result.unwrap()
        }

        fn git(&self, args: &[&str]) -> String {
            let output = std::process::Command::new("git")
                .args(args)
                .current_dir(self.remote.path())
                .output()
                .unwrap();
            String::from_utf8(output.stdout).unwrap()
        }
    }

    fn listing() -> OverviewBuilder {
        OverviewBuilder::new(|output, title, sites| {
            let folders: Vec<_> = sites.into_iter().map(|site| site.folder).collect();
            let text = format!("{title}: {}", folders.join(","));
            std::fs::write(output.join("index.html"), text).unwrap();
            Ok(vec!["index.html".to_owned()])
        })
    }

    #[test]
    fn removing_sites_updates_the_overview_in_the_same_push() {
        let docs = Docs::new();
        docs.publish("nav", Some("nav"));
        docs.publish("文档 😀", Some("nav,文档 😀"));

        assert_eq!(docs.unpublish("nav", &listing()), Unpublished::Done);
        let home = docs.git(&["show", "gh-pages:index.html"]);
        assert!(home.ends_with(": 文档 😀"), "{home}");

        assert_eq!(docs.unpublish("文档 😀", &listing()), Unpublished::Done);
        let home = docs.git(&["show", "gh-pages:index.html"]);
        assert!(home.ends_with(": "), "no site may be left: {home}");
        assert_eq!(docs.git(&["rev-list", "--count", PAGES]).trim(), "4");
    }

    #[test]
    fn a_removed_site_can_be_published_again() {
        let docs = Docs::new();
        docs.publish("文档 😀", Some("文档 😀"));
        for _ in 0..2 {
            assert_eq!(docs.unpublish("文档 😀", &listing()), Unpublished::Done);
            // The last site is gone; the same name must work as if new.
            docs.publish("文档 😀", Some("back: 文档 😀"));
            assert_eq!(docs.git(&["show", "gh-pages:index.html"]), "back: 文档 😀");
            assert_eq!(
                docs.git(&["show", "gh-pages:文档 😀/index.html"]),
                "page\r\n"
            );
            let sites = docs
                .publisher
                .list_published_sites(docs.cache.path(), docs.url(), PAGES, None, &docs.cancel)
                .unwrap();
            assert_eq!(sites.len(), 1);
            assert_eq!(sites[0].folder.as_deref(), Some("文档 😀"));
        }
    }

    #[test]
    fn a_failed_overview_still_takes_the_site_offline_and_says_so() {
        let docs = Docs::new();
        docs.publish("nav", Some("nav"));
        let broken = OverviewBuilder::new(|_, _, _| Err(ExportError::Cancelled));
        assert!(matches!(
            docs.unpublish("nav", &broken),
            Unpublished::OverviewStale { .. }
        ));
        let files = docs.git(&["ls-tree", "-r", "--name-only", PAGES]);
        assert!(!files.contains("nav/"), "{files}");
    }

    #[test]
    fn a_branch_without_a_pica_overview_does_not_gain_one() {
        let docs = Docs::new();
        docs.publish("nav", None);
        docs.publish("blog", None);
        assert_eq!(docs.unpublish("nav", &listing()), Unpublished::Done);
        let files = docs.git(&["ls-tree", "--name-only", PAGES]);
        assert!(!files.contains("index.html"), "{files}");
    }
}
