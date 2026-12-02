//! The workspace's publish state: configured targets, their last result and the
//! note to remote id mapping, stored in `.pica-publish/state.json`.
//!
//! The folder is a `.pica-*` name, so it never appears in the file tree, an
//! export or a publish. The file holds settings and results only. A secret
//! cannot get in: [`ConfigSchema::validate`](crate::ConfigSchema::validate)
//! refuses secret fields, and credentials live in the
//! [`CredentialStore`](crate::CredentialStore).

mod model;
mod store;

pub use model::{
    LastResult, NoteMap, PublishState, RemoteRef, STATE_VERSION, TargetId, TargetRecord,
};
pub use store::{StateError, StateStore};
