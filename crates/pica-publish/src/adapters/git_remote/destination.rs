//! The Git remote target's settings, typed, and the workspace the site is
//! built from.

use std::path::PathBuf;
use std::sync::Arc;

use pica_export::{ExportEnvironment, ExportTheme};
use pica_git::{GitConfig, GitError, Publisher};
use pica_settings::{CustomSyntaxSettings, SitePublishRecord};
use pica_workspace::WorkspaceConfig;

use crate::service::PublishContext;
use crate::site::SiteRequest;
use crate::target::Line;
use crate::values::ConfigValues;

/// Where the site goes and how it is built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Destination {
    pub(super) remote: String,
    pub(super) branch: String,
    pub(super) folder: Option<String>,
    pub(super) url: Option<String>,
    pub(super) title: String,
    pub(super) theme: ExportTheme,
    pub(super) strict: bool,
    pub(super) replace_history: bool,
}

/// The workspace and the services the site is built and pushed with.
#[derive(Clone)]
pub(super) struct Source {
    root: PathBuf,
    config: WorkspaceConfig,
    environment: Arc<dyn ExportEnvironment>,
    pub(super) git: GitConfig,
    note_css: String,
    custom_syntax: CustomSyntaxSettings,
}

fn theme_value(theme: ExportTheme) -> &'static str {
    if theme == ExportTheme::Dark {
        "dark"
    } else {
        "light"
    }
}

fn theme_of(dark: bool) -> ExportTheme {
    if dark {
        ExportTheme::Dark
    } else {
        ExportTheme::Light
    }
}

impl Destination {
    /// The settings, already checked against the target's schema.
    pub(super) fn from_values(values: &ConfigValues) -> Self {
        Self {
            remote: values.text("remote").to_owned(),
            branch: values.text("branch").to_owned(),
            folder: values.optional("folder").map(str::to_owned),
            url: values.optional("url").map(str::to_owned),
            title: values.text("title").to_owned(),
            theme: theme_of(values.text("theme") == "dark"),
            strict: values.flag("strict"),
            replace_history: values.flag("force"),
        }
    }

    /// The destination an earlier version remembered; it never replaces
    /// history.
    pub(super) fn from_record(record: &SitePublishRecord) -> Self {
        Self {
            remote: record.remote.clone(),
            branch: record.branch.clone(),
            folder: record.folder.clone(),
            url: record.url.clone(),
            title: record.title.clone(),
            theme: theme_of(record.dark),
            strict: record.strict,
            replace_history: false,
        }
    }

    pub(super) fn to_values(&self) -> ConfigValues {
        let mut values = ConfigValues::new();
        values.set_text("remote", &self.remote);
        values.set_text("branch", &self.branch);
        if let Some(folder) = &self.folder {
            values.set_text("folder", folder);
        }
        if let Some(url) = &self.url {
            values.set_text("url", url);
        }
        values.set_text("title", &self.title);
        values.set_text("theme", theme_value(self.theme));
        values.set_flag("strict", self.strict);
        values.set_flag("force", self.replace_history);
        values
    }

    /// Refuses credentials in the remote and anything `Publisher` refuses.
    pub(super) fn validate(&self) -> Result<(), GitError> {
        if self.remote.contains("://") && self.remote.contains(['?', '#']) {
            return Err(GitError::CredentialsInUrl);
        }
        Publisher::validate_destination(&self.remote, &self.branch, self.folder.as_deref())
    }

    /// The remote, then the branch and folder, for the plan.
    pub(super) fn lines(&self) -> Vec<Line> {
        let folder = self.folder.clone().unwrap_or_else(|| "/".to_owned());
        vec![
            Line::Text(self.remote.clone()),
            Line::Message {
                key: "site_publish.branch_receipt",
                args: vec![("branch", self.branch.clone()), ("folder", folder)],
            },
        ]
    }
}

impl Source {
    pub(super) fn of(context: &PublishContext) -> Self {
        Self {
            root: context.root.clone(),
            config: context.config,
            environment: Arc::clone(&context.environment),
            git: context.git.clone(),
            note_css: context.note_css.clone(),
            custom_syntax: context.custom_syntax.clone(),
        }
    }

    pub(super) fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// The site build for `destination`, written to `output`.
    pub(super) fn site(&self, destination: &Destination, output: PathBuf) -> SiteRequest {
        SiteRequest {
            root: self.root.clone(),
            config: self.config,
            environment: Arc::clone(&self.environment),
            output,
            title: destination.title.clone(),
            theme: destination.theme,
            base_url: destination.url.clone(),
            strict: destination.strict,
            note_css: self.note_css.clone(),
            custom_syntax: self.custom_syntax.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn destination() -> Destination {
        Destination {
            remote: "/srv/远端 🙂/site.git".to_owned(),
            branch: "gh-pages".to_owned(),
            folder: Some("站点 🌱 docs".to_owned()),
            url: Some("https://example.org/notes/".to_owned()),
            title: "Field Notes".to_owned(),
            theme: ExportTheme::Dark,
            strict: true,
            replace_history: true,
        }
    }

    #[test]
    fn global_rules_and_note_styles_reach_the_site_job() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("笔记 🌱.md"), "# 标题\r\n\r\n@@重点@@\r\n").unwrap();
        let mut custom_syntax = CustomSyntaxSettings::default();
        custom_syntax.inline.push(Default::default());
        let source = Source::of(&PublishContext {
            root: root.path().to_owned(),
            config: WorkspaceConfig::default(),
            environment: Arc::new(pica_export::BundledEnvironment::installed()),
            git: GitConfig::system(),
            note_css: "h1 { color: #c00; }".to_owned(),
            custom_syntax: custom_syntax.clone(),
        });
        let job = source
            .site(&destination(), root.path().join("unwritten"))
            .job(&pica_export::CancelToken::new())
            .unwrap();
        assert_eq!(job.note_css, "h1 { color: #c00; }");
        assert_eq!(job.custom_syntax, custom_syntax.with_builtin_defaults());
    }

    #[test]
    fn settings_round_trip_through_values() {
        let destination = destination();
        assert_eq!(
            Destination::from_values(&destination.to_values()),
            destination
        );
    }

    #[test]
    fn an_earlier_record_never_replaces_history() {
        let destination = destination();
        let record = SitePublishRecord {
            remote: destination.remote.clone(),
            branch: destination.branch.clone(),
            folder: destination.folder.clone(),
            url: destination.url.clone(),
            title: destination.title.clone(),
            dark: true,
            strict: true,
            published_at: 1,
        };
        let back = Destination::from_record(&record);
        assert!(!back.replace_history);
        assert_eq!(
            Destination {
                replace_history: true,
                ..back
            },
            destination
        );
    }

    #[test]
    fn a_query_or_fragment_in_a_remote_address_is_refused() {
        let mut destination = destination();
        destination.remote = "https://example.org/site.git#token".to_owned();
        assert!(matches!(
            destination.validate(),
            Err(GitError::CredentialsInUrl)
        ));
        destination.remote = "/srv/site.git".to_owned();
        destination.branch = "bad..branch".to_owned();
        assert!(destination.validate().is_err());
    }

    #[test]
    fn the_plan_lines_name_the_remote_branch_and_root_folder() {
        let mut destination = destination();
        destination.folder = None;
        let lines = destination.lines();
        assert_eq!(lines[0], Line::Text("/srv/远端 🙂/site.git".to_owned()));
        let Line::Message { args, .. } = &lines[1] else {
            panic!("a message line");
        };
        assert_eq!(args[1], ("folder", "/".to_owned()));
    }
}
