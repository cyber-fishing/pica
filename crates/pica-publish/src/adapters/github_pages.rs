//! The GitHub docs site (#216) as a registered target.
//!
//! Its steps (sign in, find or create `<login>/docs`, build, plan, confirm, push,
//! turn on Pages) are interleaved with account sign-in and dialogs, so the app
//! runs them as the guided flow in `pica-ui` (`github/docs_site`), which wraps
//! this crate's building blocks. This adapter makes the flow a first-class
//! target: it appears in the registry, declares its capabilities and an empty
//! settings form (the destination is fixed), and the app records each result in
//! the publish state through [`PublishService::record_published`](crate::PublishService::record_published).
//! The generic steps refuse with [`PublishError::GuidedFlowOnly`].

use crate::error::PublishError;
use crate::schema::ConfigSchema;
use crate::target::{Capabilities, PublishPlan, PublishTarget, Receipt, Run, ThemeSupport};
use crate::values::ConfigValues;

/// The kind stored in the publish state.
pub const GITHUB_PAGES_KIND: &str = "github-pages";

/// The GitHub docs site target.
#[derive(Clone, Copy, Debug, Default)]
pub struct GithubPagesTarget;

impl PublishTarget for GithubPagesTarget {
    fn kind(&self) -> &'static str {
        GITHUB_PAGES_KIND
    }

    fn name(&self) -> &'static str {
        "publish_center.target_github_pages"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            whole_site: true,
            single_note: false,
            can_update: true,
            can_unpublish: false,
            uploads_media: true,
            themes: ThemeSupport::Local,
            offline_preview: false,
            guided_flow: true,
        }
    }

    fn schema(&self) -> ConfigSchema {
        ConfigSchema::default()
    }

    fn describe(&self, _values: &ConfigValues) -> String {
        "GitHub Pages".to_owned()
    }

    fn plan(&self, _run: &Run<'_>, _values: &ConfigValues) -> Result<PublishPlan, PublishError> {
        Err(PublishError::GuidedFlowOnly(GITHUB_PAGES_KIND))
    }

    fn publish(&self, _run: &Run<'_>, _plan: &PublishPlan) -> Result<Receipt, PublishError> {
        Err(PublishError::GuidedFlowOnly(GITHUB_PAGES_KIND))
    }
}
