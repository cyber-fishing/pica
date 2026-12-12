//! Rune-native Feishu / Lark Sync suite (`feishu` official plugin).
//!
//! Covers all six registered Feishu commands (`feishu.import`, `feishu.link`,
//! `feishu.create`, `feishu.sync`, `feishu.diff`, `feishu.unlink`), the status
//! bar link badge ([`FeishuLinkStatus`]), the reusable Settings connection
//! probe ([`FeishuConnectionProbe`]), and [`FeishuHostState`] for modal
//! lifecycle, cancellable background `lark-cli` jobs, and link-status caching.
//!
//! All Feishu transport, merge, recovery, and loss-detection logic lives in
//! `pica-lark`; document text stays exclusively in `pica-buffer::Rope` /
//! `pica-editor::DocumentSession` and is never duplicated into `rune::TextEdit`.

mod commands;
mod dialogs;
mod dialogs_review;
mod helpers;
mod state;
mod sync;
mod types;

/// Stable element key of the active Feishu modal dialog.
pub(crate) const MODAL_KEY: &str = "feishu-modal";

const DIFF_CONTEXT_LINES: usize = 2;
const CONFLICT_PREVIEW_LINES: usize = 8;
const IMPORT_PREVIEW_LINES: usize = 10;

#[allow(unused_imports)]
pub(crate) use self::dialogs::modal_view;
#[allow(unused_imports)]
pub(crate) use self::helpers::{
    build_diff_state, failure_text, loss_text, note_file_name, target_name, validate_cli_path,
    validate_create_parent, validate_doc_source,
};
#[allow(unused_imports)]
pub(crate) use self::state::FeishuHostState;
#[allow(unused_imports)]
pub(crate) use self::types::{
    ConflictResolver, CreateDestination, FeishuCommand, FeishuHostAction, FeishuLinkStatus,
    FeishuModal, RemoteState, ReviewKind, UrlPurpose,
};

#[cfg(test)]
#[allow(unused_imports)]
use self::helpers::{link_store, now_timestamp};
#[cfg(test)]
#[allow(unused_imports)]
use crate::diff_ui::DiffLayoutMode;
#[cfg(test)]
#[allow(unused_imports)]
use crate::i18n;
#[cfg(test)]
#[allow(unused_imports)]
use crate::theme::WorkbenchTheme;
#[cfg(test)]
#[allow(unused_imports)]
use pica_buffer::Timestamp;
#[cfg(test)]
#[allow(unused_imports)]
use pica_lark::docx::{
    ConflictBlock, CreateParent, DocSource, DocxConflict, DocxPlan, DocxPull, DocxPush, FirstLink,
    ImportProgress, ImportedDoc, Keep, MediaLimits, MediaSink, RichKind, RichLoss, SinkError,
    SyncContext, Upload, plan_docx_sync,
};
#[cfg(test)]
#[allow(unused_imports)]
use pica_lark::{
    AccountId, BaseSnapshot, CancelToken, ContentHash, LarkError, LocalSnapshot, PullKind,
    RemoteKind, SyncRecord, SyncStore,
};
#[cfg(test)]
#[allow(unused_imports)]
use pica_workspace::{WorkspacePath, WorkspaceSession};
#[cfg(test)]
#[allow(unused_imports)]
use rune::{El, TextEdit, Tx, col};
#[cfg(test)]
#[allow(unused_imports)]
use std::path::{Path, PathBuf};
#[cfg(test)]
#[allow(unused_imports)]
use std::sync::Arc;

#[cfg(test)]
#[path = "../feishu_panel_tests.rs"]
mod tests;
