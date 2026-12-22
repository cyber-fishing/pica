use super::super::super::docs_site::{DocsPublishTarget, DocsSitePublisher, GitDocsPublisher};
use super::super::super::tests::fake::FakeGitHubService;
use super::super::unpublish::{Unpublish, unpublish};
use super::*;
use pica_git::Repo;

const PAGES: &str = "gh-pages";
const STYLE: &str = "assets/pica-style.css";

struct Docs {
    remote: tempfile::TempDir,
    cache: tempfile::TempDir,
    cancel: CancelToken,
}

fn look(title: &str, theme: &str) -> SiteLook {
    SiteLook {
        title: title.to_owned(),
        theme: theme.to_owned(),
    }
}

fn overview() -> OverviewBuilder {
    OverviewBuilder::new(|output, title, sites| {
        std::fs::create_dir_all(output.join("assets")).unwrap();
        std::fs::write(output.join(STYLE), "").unwrap();
        let summaries: Vec<_> = sites.into_iter().map(|site| site.summary).collect();
        let text = format!("{title}|{}", summaries.join("|"));
        std::fs::write(output.join("index.html"), text).unwrap();
        Ok(Vec::new())
    })
}

impl Docs {
    fn new() -> Self {
        let remote = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        Repo::init(remote.path(), &cancel).unwrap();
        Self {
            remote,
            cache: tempfile::tempdir().unwrap(),
            cancel,
        }
    }

    fn url(&self) -> &str {
        self.remote.path().to_str().unwrap()
    }

    /// Publishes a site the way the docs flow does, with an overview.
    fn publish(&self, folder: &str, themed: bool) {
        let work = tempfile::tempdir().unwrap();
        let site = work.path().join("site");
        std::fs::create_dir_all(site.join("assets")).unwrap();
        std::fs::write(
            site.join("index.html"),
            format!(
                "<a class=\"pica-brand-link\">{folder}</a>\r\n<div class=\"pica-crumbs\">\
                 <a class=\"pica-crumb\">{folder}</a></div><p>{folder} 正文 😀</p>\r\n"
            ),
        )
        .unwrap();
        std::fs::write(
            site.join("site.json"),
            format!(
                r#"{{"schema":1,"generator":"Pica","title":"{folder}","pages":1,"folders":0}}"#
            ),
        )
        .unwrap();
        if themed {
            std::fs::write(site.join(STYLE), "/* Pica theme */\n").unwrap();
        }
        let publisher = GitDocsPublisher::new(git_config(PushCommand::Push));
        let target = DocsPublishTarget {
            site,
            cache: self.cache.path().to_path_buf(),
            url: self.url().to_owned(),
            branch: PAGES.to_owned(),
            folder: folder.to_owned(),
        };
        publisher.plan(&target, None, &self.cancel).unwrap();
        let looks = publisher.appearance();
        let root = work.path().join("root");
        std::fs::create_dir_all(&root).unwrap();
        let title = looks.home_title().unwrap_or("默认").to_owned();
        overview().build(&root, &title, Vec::new()).unwrap();
        dress_page(&root, &looks.stylesheet(None)).unwrap();
        publisher.add_root_files(&root, &self.cancel).unwrap();
        publisher.push(None, &self.cancel).unwrap();
    }

    fn restyle(&self, before: &DocsAppearance, after: &DocsAppearance, push: bool) -> LookOutcome {
        let (result, auth) = restyle(
            &FakeGitHubService::new(),
            &Restyle {
                cache_dir: self.cache.path(),
                repo_url: self.url(),
                owner: "octo-cat",
                branch: PAGES,
                before,
                after,
                push,
                push_command: PushCommand::Push,
                overview: &overview(),
            },
            &self.cancel,
        );
        assert!(auth.is_none());
        result.unwrap()
    }

    fn show(&self, path: &str) -> String {
        let output = std::process::Command::new("git")
            .args(["show", &format!("{PAGES}:{path}")])
            .current_dir(self.remote.path())
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    }
}

#[test]
fn names_and_themes_change_published_pages_and_survive_publishing_again() {
    let docs = Docs::new();
    docs.publish("nav", true);
    docs.publish("文档 😀", true);
    let before = DocsAppearance::default();
    let mut after = before.clone();
    after.home = look("山海 😀", "ink");
    after
        .sites
        .insert("nav".to_owned(), look("导航 & 收藏", "neon"));

    let done = docs.restyle(&before, &after, true);
    assert!(matches!(&done, LookOutcome::Applied { outdated, .. } if outdated.is_empty()));
    for round in 0..2 {
        let home = docs.show("index.html");
        assert!(home.starts_with("山海 😀|"), "round {round}: {home}");
        assert_eq!(docs.show(STYLE), after.stylesheet(None));
        assert_eq!(
            docs.show("文档 😀/assets/pica-style.css"),
            after.stylesheet(None)
        );
        assert_eq!(
            docs.show("nav/assets/pica-style.css"),
            after.stylesheet(Some("nav"))
        );
        let page = docs.show("nav/index.html");
        assert_eq!(page.matches(">导航 &amp; 收藏<").count(), 2, "{page}");
        assert!(page.contains("<p>nav 正文 😀</p>\r\n"), "{page}");
        assert!(docs.show("nav/site.json").contains("导航 & 收藏"));
        docs.publish("nav", true);
    }

    // Clearing the name brings the folder's back.
    let mut cleared = after.clone();
    cleared.sites.remove("nav");
    docs.restyle(&after, &cleared, true);
    assert_eq!(docs.show("nav/index.html").matches(">nav<").count(), 2);
    assert_eq!(
        docs.show("nav/assets/pica-style.css"),
        after.stylesheet(None)
    );
}

#[test]
fn a_preview_pushes_nothing_and_old_or_foreign_looks_are_reported() {
    let docs = Docs::new();
    docs.publish("nav", false);
    let before = DocsAppearance::default();
    let mut after = before.clone();
    after.home = look("新", "sunset");
    let home = docs.show("index.html");
    let LookOutcome::Applied { outdated, staged } = docs.restyle(&before, &after, false) else {
        panic!("a preview must be staged");
    };
    assert_eq!(outdated, ["nav"], "an older site has no theme stylesheet");
    let text = std::fs::read_to_string(staged.join("index.html")).unwrap();
    assert!(text.starts_with("新|"));
    assert_eq!(docs.show("index.html"), home);
    assert_eq!(docs.show(".pica-look.json"), "");

    docs.restyle(&before, &after, true);
    assert_eq!(
        docs.restyle(&before, &DocsAppearance::default(), true),
        LookOutcome::ChangedElsewhere(Box::new(after))
    );
}

#[test]
fn a_removed_site_leaves_no_name_behind() {
    let docs = Docs::new();
    docs.publish("nav", true);
    docs.publish("blog", true);
    let before = DocsAppearance::default();
    let mut after = before.clone();
    after.home = look("家", "mono");
    after.sites.insert("nav".to_owned(), look("秘密", ""));
    docs.restyle(&before, &after, true);
    let request = Unpublish {
        cache_dir: docs.cache.path(),
        repo_url: docs.url(),
        owner: "octo-cat",
        branch: PAGES,
        subdir: Some("nav"),
        paths: None,
        push_command: PushCommand::Push,
        overview: &overview(),
    };
    unpublish(&FakeGitHubService::new(), &request, &docs.cancel)
        .0
        .unwrap();
    assert!(!docs.show(".pica-look.json").contains("秘密"));
    let home = docs.show("index.html");
    assert!(home.starts_with("家|") && !home.contains("秘密"), "{home}");
    assert_eq!(docs.show(STYLE), after.stylesheet(None));
}

#[test]
fn what_was_typed_for_one_site_never_lands_on_another() {
    let mut mgr = GitHubManagerState::new();
    mgr.seed_sites();
    assert!(!mgr.look_dirty());
    mgr.look.title = TextEdit::new("导航");
    mgr.show_site(Some(1));
    assert_eq!(mgr.look.title.text.to_string(), "");
    mgr.pick_theme("ink");
    mgr.show_site(None);
    mgr.look.title = TextEdit::new("山海");
    mgr.show_site(Some(0));
    let draft = mgr.look_draft();
    assert_eq!(draft.home, look("山海", ""));
    assert_eq!(draft.sites["nav"], look("导航", ""));
    assert_eq!(draft.sites["文档 😀"], look("", "ink"));
    // A refresh keeps unsaved work; undoing drops it.
    mgr.look_loaded(Ok(DocsAppearance::default()));
    assert!(mgr.look_dirty());
    mgr.revert_look();
    assert!(!mgr.look_dirty());
    assert_eq!(mgr.look.title.text.to_string(), "");
}

#[test]
fn a_custom_theme_can_be_made_checked_and_deleted() {
    let mut mgr = GitHubManagerState::new();
    mgr.seed_sites();
    mgr.pick_theme("neon");
    mgr.new_theme();
    assert_eq!(mgr.look.editor.base, "neon");
    assert_eq!(mgr.chosen_theme(), "custom-1");
    mgr.look.editor.background = TextEdit::new("#ffffff");
    assert!(mgr.look.editor.problem().is_some(), "light on a dark theme");
    mgr.show_site(Some(1));
    assert_eq!(
        mgr.selected_site,
        Some(0),
        "a broken theme is not left behind"
    );
    mgr.look.editor.background = TextEdit::new("#05010f");
    mgr.look.editor.css = TextEdit::new("h1 { letter-spacing: 0 }");
    assert!(mgr.look.editor.problem().is_none());
    let css = mgr.look_draft().stylesheet(Some("nav"));
    assert!(css.contains("#05010f") && css.contains("letter-spacing: 0"));
    mgr.delete_theme();
    assert_eq!(mgr.chosen_theme(), "", "the site follows the home again");
    assert!(!mgr.look_dirty());
}
