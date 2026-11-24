//! Pure structural editing commands (docs §7.1, §7.2).
//!
//! Every command reads a [`DocumentSession`](crate::DocumentSession) and a
//! [`PaneState`](crate::PaneState) and returns the
//! [`Transaction`](pica_buffer::Transaction) to commit, or `None` when it does
//! not apply. Commands never mutate and never commit; structure is read from
//! the concrete syntax tree, never from ad-hoc text scanning.
//!
//! Structural special cases (list continuation, marker removal, fence pairing,
//! heading level, format toggles) apply with exactly one selection; with
//! several selections the commands fall back to plain text behaviour. While an
//! IME composition is active (`PaneState::marked_range`), `enter`,
//! `backspace`, `indent`, `outdent`, `toggle_inline`, `set_heading_level`,
//! `insert_link` and `paste` return `None`.

mod backspace;
mod context;
mod edit;
mod enter;
mod fence;
mod heading;
mod inline;
mod link;
mod list;
mod task;
mod typing;
mod url;

pub use backspace::backspace;
pub use enter::enter;
pub use heading::set_heading_level;
pub use inline::{InlineFormat, toggle_inline};
pub use link::{insert_link, paste};
pub use list::{indent, outdent};
pub use task::toggle_task;
pub use typing::{delete_forward, insert_text};
