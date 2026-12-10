//! The publish adapter layer (see `docs/architecture.zh-CN.md` §6).
//!
//! One interface, [`PublishTarget`], publishes the same workspace to any kind of
//! destination: it declares what it can do ([`Capabilities`]), the settings it
//! needs ([`ConfigSchema`], from which a host builds a form without target
//! specific code), and the steps *preview* (offline), *plan* (read-only) and
//! *publish* (the only step that writes). A [`Registry`] holds
//! the targets, [`PublishService`] runs them and records what happened in the
//! workspace's `.pica-publish/state.json` ([`PublishState`]). Credentials never
//! go there: they live behind [`CredentialStore`].
//!
//! The crate does not link GPUI. The first adapters wrap what already existed:
//! [`GitRemoteTarget`] (the site exporter plus `pica-git`'s publisher) and the
//! descriptor of the GitHub docs site.

mod adapters;
mod cancel;
mod credentials;
mod error;
mod registry;
mod schema;
mod service;
mod site;
mod state;
mod target;
mod values;

pub use adapters::{GIT_REMOTE_KIND, GITHUB_PAGES_KIND, GitRemoteTarget, GithubPagesTarget};
pub use cancel::Cancellation;
pub use credentials::{CredentialError, CredentialStore, MemoryCredentials};
pub use error::{FailureKind, PublishError};
pub use registry::{DuplicateKind, Registry, Restored};
pub use schema::{Choice, ConfigSchema, Field, FieldKind, Initial};
pub use service::{PublishContext, PublishService};
pub use site::SiteRequest;
pub use state::{
    LastResult, NoteMap, PublishState, RemoteRef, STATE_VERSION, StateError, StateStore, TargetId,
    TargetRecord,
};
pub use target::{
    Capabilities, Changes, Line, NoProgress, Notice, Outcome, PlanHandle, Preview, ProgressSink,
    PublishPlan, PublishTarget, Receipt, ReceiptNote, RemoteItem, Run, Step, ThemeSupport,
};
pub use values::{ConfigError, ConfigValues, Value};
