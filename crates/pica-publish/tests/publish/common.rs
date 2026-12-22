//! Shared fixtures: a fake export runtime, a fake target, and a service over
//! a temporary workspace.

use std::path::Path;
use std::sync::{Arc, Mutex};

use pica_export::{ExportEnvironment, ExportError, ExportRequest, ReadyRuntime, RuntimeStatus};
use pica_git::GitConfig;
use pica_publish::ConfigValues;
use pica_publish::{
    Cancellation, Capabilities, Changes, ConfigSchema, Field, FieldKind, Line, Outcome, PlanHandle,
    PublishContext, PublishError, PublishPlan, PublishService, PublishTarget, Receipt, Registry,
    Run, ThemeSupport,
};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

pub struct FakeExport;

impl ExportEnvironment for FakeExport {
    fn status(&self) -> RuntimeStatus {
        RuntimeStatus::Ready(ReadyRuntime::for_tests("/opt/pica-test-runtime"))
    }

    fn recheck(&self) -> RuntimeStatus {
        self.status()
    }

    fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        std::fs::write(request.output, request.document.to_json()).expect("render test page");
        Ok(())
    }
}

pub fn context(root: &Path) -> PublishContext {
    PublishContext {
        root: root.to_owned(),
        config: WorkspaceConfig::default(),
        environment: Arc::new(FakeExport),
        git: GitConfig::system().with_push(pica_git::PushCommand::SendPack),
        note_css: String::new(),
        custom_syntax: Default::default(),
    }
}

/// What the fake platform holds: remote path to text.
#[derive(Clone, Default)]
pub struct Remote(pub Arc<Mutex<Vec<(String, String)>>>);

impl Remote {
    pub fn ids(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn text(&self, id: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, text)| text.clone())
    }
}

/// A fake whole-site destination for testing `PublishService` flows.
pub struct FakeBlog {
    pub remote: Remote,
}

struct Planned(Vec<(String, String)>);

impl FakeBlog {
    pub fn new() -> (Arc<Self>, Remote) {
        let remote = Remote::default();
        (
            Arc::new(Self {
                remote: remote.clone(),
            }),
            remote,
        )
    }
}

impl PublishTarget for FakeBlog {
    fn kind(&self) -> &'static str {
        "fake-blog"
    }

    fn name(&self) -> &'static str {
        "fake.blog"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            whole_site: true,
            can_update: true,
            uploads_media: false,
            themes: ThemeSupport::Site,
            offline_preview: false,
            guided_flow: false,
        }
    }

    fn schema(&self) -> ConfigSchema {
        ConfigSchema {
            fields: vec![
                Field::text("blog", "fake.blog_name").required(),
                Field::text("overwrite", "fake.overwrite")
                    .kind(FieldKind::Flag)
                    .one_shot(),
            ],
        }
    }

    fn describe(&self, values: &ConfigValues) -> String {
        values.text("blog").to_owned()
    }

    fn plan(&self, run: &Run<'_>, values: &ConfigValues) -> Result<PublishPlan, PublishError> {
        let session = WorkspaceSession::open(&run.context.root, run.context.config)
            .map_err(|error| PublishError::Temporary(std::io::Error::other(error)))?;
        let mut changes = Changes::default();
        let mut planned = Vec::new();
        let remote = self.remote.0.lock().unwrap();
        for path in session
            .markdown_files()
            .map_err(|e| PublishError::Temporary(std::io::Error::other(e)))?
        {
            let name = path.to_string();
            let text = std::fs::read_to_string(session.absolute(&path))
                .map_err(PublishError::Temporary)?;
            if remote.iter().any(|(key, _)| *key == name) {
                changes.modified.push(name.clone());
            } else {
                changes.added.push(name.clone());
            }
            planned.push((name, text));
        }
        Ok(PublishPlan {
            values: values.clone(),
            destination: vec![Line::Text(values.text("blog").to_owned())],
            changes,
            replaces_history: false,
            kind: "fake-blog",
            handle: PlanHandle::new(Planned(planned)),
        })
    }

    fn publish(&self, run: &Run<'_>, plan: &PublishPlan) -> Result<Receipt, PublishError> {
        let planned = plan
            .handle
            .get::<Planned>()
            .ok_or(PublishError::ForeignPlan)?;
        for (name, text) in &planned.0 {
            if run.cancel.is_cancelled() {
                return Err(PublishError::Cancelled);
            }
            let mut remote = self.remote.0.lock().unwrap();
            match remote.iter_mut().find(|(key, _)| key == name) {
                Some(entry) => entry.1 = text.clone(),
                None => remote.push((name.clone(), text.clone())),
            }
        }
        Ok(Receipt {
            outcome: Outcome::Published,
            url: None,
            detail: None,
            not_remembered: false,
        })
    }
}

pub fn service(root: &Path, blog: Arc<FakeBlog>) -> PublishService {
    let mut registry = Registry::builtin();
    registry.register(blog).expect("fake kind is new");
    PublishService::new(Arc::new(registry), context(root))
}

pub fn blog_values(name: &str) -> ConfigValues {
    let mut values = ConfigValues::new();
    values.set_text("blog", name);
    values
}

pub fn cancellation() -> Cancellation {
    Cancellation::new()
}
