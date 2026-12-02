//! The adapter interface and the values that pass through its steps.

use std::any::Any;

use pica_export::{SiteBuildProgress, SiteIssue};

use crate::cancel::Cancellation;
use crate::error::PublishError;
use crate::schema::ConfigSchema;
use crate::service::PublishContext;
use crate::state::NoteMap;
use crate::values::ConfigValues;

/// Which themes a target can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeSupport {
    /// Pica renders the whole page, so a local theme applies.
    Local,
    /// The target's own site renders the content with its own theme.
    Site,
}

/// What a target can do, so that a host offers only what works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    /// It publishes the whole workspace as one site.
    pub whole_site: bool,
    /// It publishes a single note.
    pub single_note: bool,
    /// A later publish updates what is there instead of creating it again.
    pub can_update: bool,
    /// [`PublishTarget::unpublish`] works.
    pub can_unpublish: bool,
    /// It uploads images and attachments to the target.
    pub uploads_media: bool,
    /// Which themes apply.
    pub themes: ThemeSupport,
    /// [`PublishTarget::preview`] works without the network.
    pub offline_preview: bool,
    /// The app drives the target through its own guided flow; the generic
    /// steps are not offered.
    pub guided_flow: bool,
}

/// One step of work, for a host to show as progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Checking that the destination can be used at all.
    CheckTarget,
    /// Reading the workspace's pages.
    CollectPages,
    /// Building the site.
    Build(SiteBuildProgress),
    /// Checking that what the site shows did not change.
    CheckVisibility,
    /// Reading the destination and comparing.
    CompareBranch,
    /// Sending the result.
    Upload,
}

/// Receives the latest [`Step`]. Called from the worker thread.
pub trait ProgressSink: Send + Sync {
    /// The step that just began.
    fn report(&self, step: Step);
}

/// A sink that ignores progress.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn report(&self, _: Step) {}
}

/// Everything a step needs besides the settings.
#[derive(Clone, Copy)]
pub struct Run<'a> {
    /// The workspace and the services a target uses.
    pub context: &'a PublishContext,
    /// Stops the step.
    pub cancel: &'a Cancellation,
    /// Where progress goes.
    pub progress: &'a dyn ProgressSink,
    /// What is already published from this workspace to this target.
    pub notes: &'a NoteMap,
}

/// Something worth telling the user about a preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// A broken link or a left-out resource.
    Issue(SiteIssue),
    /// A page left out because the site hides it.
    Hidden(String),
    /// An entry of the visibility list that names nothing.
    Unmatched(String),
}

/// What a preview found, without any network use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// The settings with what the target worked out filled in.
    pub values: ConfigValues,
    /// Pages the site would have.
    pub pages: usize,
    /// Files the site would hold besides pages.
    pub assets: usize,
    /// Warnings.
    pub notices: Vec<Notice>,
}

/// A line that describes the destination in a plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// Text shown as it is.
    Text(String),
    /// An interface string with named values.
    Message {
        /// The interface string key.
        key: &'static str,
        /// The values it names.
        args: Vec<(&'static str, String)>,
    },
}

/// The change a publish would make, as paths relative to the destination.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// What the destination does not have yet.
    pub added: Vec<String>,
    /// What changes.
    pub modified: Vec<String>,
    /// What an earlier publish put there and is now taken away.
    pub removed: Vec<String>,
}

impl Changes {
    /// Whether nothing would change.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.removed.is_empty()
    }
}

/// The target's own state between plan and publish, which only that target can
/// open. Dropping it releases whatever the plan holds, such as a private build.
pub struct PlanHandle(Box<dyn Any + Send + Sync>);

impl PlanHandle {
    /// Wraps the target's state.
    #[must_use]
    pub fn new<T: Any + Send + Sync>(state: T) -> Self {
        Self(Box::new(state))
    }

    /// The state when it is a `T`.
    #[must_use]
    pub fn get<T: Any>(&self) -> Option<&T> {
        self.0.downcast_ref()
    }
}

/// What a publish would do. Reading it never writes to the destination.
pub struct PublishPlan {
    /// The settings the plan was made for.
    pub values: ConfigValues,
    /// Where it goes, one line per fact.
    pub destination: Vec<Line>,
    /// What changes there.
    pub changes: Changes,
    /// The publish replaces the destination's history, which needs a second,
    /// explicit confirmation.
    pub replaces_history: bool,
    /// The kind of the target that made the plan.
    pub kind: &'static str,
    /// The target's own state.
    pub handle: PlanHandle,
}

/// How a publish ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The destination already had exactly this content.
    NothingToPublish,
    /// Content was sent.
    Published,
}

/// A remote item and the note it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteItem {
    /// The note's workspace path, or `None` for a whole site.
    pub note: Option<String>,
    /// The target's id for it.
    pub remote_id: String,
    /// Its address.
    pub url: Option<String>,
}

/// Something to tell the user that does not make the publish fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiptNote {
    /// The destination was published, but the settings or the result could not
    /// be remembered for next time.
    NotRemembered,
}

/// The result of a publish or unpublish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// How it ended.
    pub outcome: Outcome,
    /// Where the result can be seen.
    pub url: Option<String>,
    /// A short identifier of the result, such as a commit.
    pub detail: Option<String>,
    /// The remote ids that were created or updated.
    pub items: Vec<RemoteItem>,
    /// Anything to tell the user.
    pub notes: Vec<ReceiptNote>,
}

/// A place Pica can publish to. Adding a destination means implementing this and
/// registering it; the host's form, preview and publish steps are generic.
pub trait PublishTarget: Send + Sync + 'static {
    /// The stable name of the kind, stored in the publish state.
    fn kind(&self) -> &'static str;

    /// The interface string key of the kind's name.
    fn name(&self) -> &'static str;

    /// What the target can do.
    fn capabilities(&self) -> Capabilities;

    /// The settings form.
    fn schema(&self) -> ConfigSchema;

    /// The settings of a new target of this kind.
    fn defaults(&self, _context: &PublishContext) -> ConfigValues {
        self.schema().initial_values()
    }

    /// A short name for a target with these settings, for lists.
    fn describe(&self, values: &ConfigValues) -> String;

    /// Reads the workspace and checks the settings without the network.
    ///
    /// # Errors
    ///
    /// [`PublishError::Unsupported`] unless the target has an offline preview,
    /// otherwise whatever makes the settings or the content unusable.
    fn preview(&self, _run: &Run<'_>, _values: &ConfigValues) -> Result<Preview, PublishError> {
        Err(PublishError::Unsupported(self.kind()))
    }

    /// Works out what a publish would change. May read from the destination;
    /// never writes to it.
    ///
    /// # Errors
    ///
    /// Invalid settings, a destination that cannot be reached or used, and
    /// [`PublishError::Cancelled`].
    fn plan(&self, run: &Run<'_>, values: &ConfigValues) -> Result<PublishPlan, PublishError>;

    /// Carries out `plan`, the only step that writes to the destination.
    ///
    /// # Errors
    ///
    /// [`PublishError::ForeignPlan`] for another target's plan, a destination
    /// that changed since the plan, and [`PublishError::Cancelled`].
    fn publish(&self, run: &Run<'_>, plan: &PublishPlan) -> Result<Receipt, PublishError>;

    /// Takes the items with these remote ids off the destination.
    ///
    /// # Errors
    ///
    /// [`PublishError::Unsupported`] unless `capabilities().can_unpublish`.
    fn unpublish(&self, _run: &Run<'_>, _ids: &[String]) -> Result<Receipt, PublishError> {
        Err(PublishError::Unsupported(self.kind()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_handle_opens_only_as_the_type_it_holds() {
        let handle = PlanHandle::new(String::from("staged"));
        assert_eq!(handle.get::<String>().map(String::as_str), Some("staged"));
        assert!(handle.get::<u32>().is_none());
    }

    #[test]
    fn changes_are_empty_only_when_nothing_changes() {
        let mut changes = Changes::default();
        assert!(changes.is_empty());
        changes.removed.push("旧.html".to_owned());
        assert!(!changes.is_empty());
    }
}
