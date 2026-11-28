//! The stages of one publish. Each step moves the publish on and carries what
//! the next step needs, so a step cannot run on a stage that lacks its data.

use super::BuiltSite;
use crate::github::service::{CreatedRepository, DocsRepository};

/// Where a publish stands.
#[derive(Clone, Debug)]
pub(super) enum Stage {
    /// Nothing has happened yet.
    Started,
    /// The docs repository was looked up. Nothing was created.
    Looked(DocsRepository),
    /// The site is built, at its address.
    Built(Built),
    /// The change is described, and waits for the user to confirm it.
    Planned(Built),
    /// The change is pushed to this repository. Pages is turned on next.
    Pushed(CreatedRepository),
}

/// A built site and the repository it will go to.
#[derive(Clone, Debug)]
pub(super) struct Built {
    /// The docs repository, or the one that will be created.
    pub(super) docs: DocsRepository,
    /// What the build produced.
    pub(super) site: BuiltSite,
    /// The address the site will have.
    pub(super) address: String,
}
