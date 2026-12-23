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
//! IME composition is active (`PaneState::marked_range`), every command
//! except `insert_text` returns `None`.
//!
//! Commands whose result must have a promised structure (a link, a wrapped
//! inline node, a demoted heading, a nested list item) verify it by applying
//! the candidate edits to a copy of the document and reparsing, and return
//! `None` instead of a transaction that would read back differently.

mod backspace;
mod block;
mod context;
mod edit;
mod enter;
mod fence;
mod heading;
mod inline;
mod link;
mod list;
mod pair;
mod spell;
mod task;
mod typing;
mod url;
mod verify;

pub use backspace::backspace;
pub use block::{
    insert_code_block, insert_horizontal_rule, insert_math_block, insert_table,
    set_code_block_language, set_code_block_language_at, toggle_blockquote, toggle_ordered_list,
    toggle_task_list, toggle_unordered_list,
};
pub use enter::{TrailingEscape, enter, leave_trailing_block, soft_enter};
pub use heading::set_heading_level;
pub use inline::{InlineFormat, toggle_inline};
pub use link::{insert_link, insert_link_template, paste, paste_at, paste_html, paste_plain_raw};
pub use list::{indent, indent_code_block, outdent};
pub use pair::{SmartInput, smart_backspace, smart_insert_text};
pub use spell::{replace_spell_range, replace_spell_range_with_options};
pub use task::{toggle_task, toggle_task_at_caret};
pub use typing::{delete_forward, insert_text};
