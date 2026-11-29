//! The export panel: File → Export… writes the active Markdown document
//! through `pica-export` (CST → Pandoc JSON AST → `pandoc --from=json`).
//!
//! The panel is non-modal. It checks for pandoc when it opens, exports the
//! text of one revision in the background (editing may go on), and never lets
//! a stale check or export write into a newer one. All export work lives in
//! `pica-export`; this module is chrome and bookkeeping.

mod keys;
pub(crate) mod messages;
mod options;
mod output;
mod panel;
mod state;
mod target;
mod tasks;
mod view;

pub use keys::bindings;
pub(crate) use keys::bindings_for;
pub(crate) use messages::unavailable_message;
pub use options::FormatControls;
pub use panel::{ExportEvent, ExportPanel};
pub use state::{Blocker, Check, Failure, Run};
pub use target::Unavailable;
pub(crate) use target::{ExportTarget, TargetState};
