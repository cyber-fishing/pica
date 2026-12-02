//! Shared fixtures: a fake export runtime, a fake per-note target that behaves
//! like a blog platform, and a service over a temporary workspace.

use std::path::Path;
use std::sync::{Arc, Mutex};

use pica_export::{ExportEnvironment, ExportError, ExportRequest, ReadyRuntime, RuntimeStatus};
use pica_git::GitConfig;
use pica_publish::ConfigValues;
use pica_publish::{
    Cancellation, Capabilities, Changes, ConfigSchema, Field, FieldKind, Line, MemoryCredentials,
    Outcome, PlanHandle, PublishContext, PublishError, PublishPlan, PublishService, PublishTarget,
    Receipt, Registry, RemoteItem, Run, ThemeSupport,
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

pub fn context(root: &Path, credentials: Arc<MemoryCredentials>) -> PublishContext {
    PublishContext {
        root: root.to_owned(),
        config: WorkspaceConfig::default(),
        environment: Arc::new(FakeExport),
        git: GitConfig::system().with_push(pica_git::PushCommand::SendPack),
        credentials,
    }
}

/// What the fake platform holds: remote id to text.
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

/// A fake blog: one remote post per note, created once and then updated.
pub struct FakeBlog {
    pub remote: Remote,
    /// Fail after this many posts were written in one publish.
    pub fail_after: Mutex<Option<usize>>,
}

struct Planned(Vec<(String, Option<String>, String)>);

impl FakeBlog {
    pub fn new() -> (Arc<Self>, Remote) {
        let remote = Remote::default();
        (
            Arc::new(Self {
                remote: remote.clone(),
                fail_after: Mutex::new(None),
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
            whole_site: false,
            single_note: true,
            can_update: true,
            can_unpublish: true,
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
                Field::text("token", "fake.token").kind(FieldKind::Secret),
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
        for path in session
            .markdown_files()
            .map_err(|e| PublishError::Temporary(std::io::Error::other(e)))?
        {
            let name = path.to_string();
            let text = std::fs::read_to_string(session.absolute(&path))
                .map_err(PublishError::Temporary)?;
            let existing = run.notes.get(&name).map(|remote| remote.remote_id.clone());
            if existing.is_some() {
                changes.modified.push(name.clone())
            } else {
                changes.added.push(name.clone())
            }
            planned.push((name, existing, text));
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
        let mut done = Vec::new();
        for (index, (note, existing, text)) in planned.0.iter().enumerate() {
            if run.cancel.is_cancelled() {
                return Err(PublishError::Cancelled);
            }
            if *self.fail_after.lock().unwrap() == Some(index) {
                return Err(PublishError::Partial {
                    done,
                    source: Box::new(PublishError::Unsupported("network down")),
                });
            }
            let mut remote = self.remote.0.lock().unwrap();
            let id = existing
                .clone()
                .unwrap_or_else(|| format!("post-{}", remote.len() + 1));
            match remote.iter_mut().find(|(key, _)| *key == id) {
                Some(entry) => entry.1 = text.clone(),
                None => remote.push((id.clone(), text.clone())),
            }
            done.push(RemoteItem {
                note: Some(note.clone()),
                remote_id: id.clone(),
                url: Some(format!("https://blog.example/{id}")),
            });
        }
        Ok(Receipt {
            outcome: Outcome::Published,
            url: None,
            detail: None,
            items: done,
            notes: Vec::new(),
        })
    }

    fn unpublish(&self, _run: &Run<'_>, ids: &[String]) -> Result<Receipt, PublishError> {
        self.remote
            .0
            .lock()
            .unwrap()
            .retain(|(id, _)| !ids.contains(id));
        Ok(Receipt {
            outcome: Outcome::Published,
            url: None,
            detail: None,
            items: Vec::new(),
            notes: Vec::new(),
        })
    }
}

pub fn service(
    root: &Path,
    blog: Arc<FakeBlog>,
    credentials: Arc<MemoryCredentials>,
) -> PublishService {
    let mut registry = Registry::builtin();
    registry.register(blog).expect("fake kind is new");
    PublishService::new(Arc::new(registry), context(root, credentials))
}

pub fn blog_values(name: &str) -> ConfigValues {
    let mut values = ConfigValues::new();
    values.set_text("blog", name);
    values
}

pub fn cancellation() -> Cancellation {
    Cancellation::new()
}
