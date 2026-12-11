//! The workspace's publish state: configured targets and their last result,
//! stored in `.pica-publish/state.json`. It is the only place a destination is
//! remembered; the `.pica-publish.toml` record of earlier versions is moved
//! into it once.
//!
//! The folder is a `.pica-*` name, so it never appears in the file tree, an
//! export or a publish.

mod legacy;
mod lock;
mod model;
mod store;

pub use model::{LastResult, PublishState, STATE_VERSION, TargetId, TargetRecord};
pub use store::{StateError, StateStore};
