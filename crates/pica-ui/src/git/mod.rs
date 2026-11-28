//! The Git panel: status, diff, stage, commit, fast-forward pull and a
//! confirmed push for the repository around the workspace folder
//! (docs/adr/0007-workspace-git.zh-CN.md).
//!
//! All Git work is `pica-git` running the system `git` on the background
//! executor; this module only shows its results. Saving documents before a
//! commit or pull, and reloading them after a pull, belong to the workbench
//! (`shell::git_host`), which reuses the normal save and external-change
//! paths.

mod diff;
mod panel;
mod render;
mod view_model;

pub use diff::DiffView;
pub use panel::{GitAction, GitEvent, GitPanel};
pub(crate) use view_model::describe;
pub use view_model::{FileRow, Section};
