//! Headless synchronization between Pica buffers and Feishu online Docx
//! documents through the official `lark-cli`.
//!
//! The CLI adapter owns transport only. Explicit three-way plans, media
//! localization, and one-transaction `DocumentSession` commits are separate
//! layers. No module in this crate may depend on GPUI, implement Markdown
//! parsing (it reads `pica-markdown`'s CST), write a workspace file, or handle
//! CLI credentials. See `docs/lark-sync.zh-CN.md`.

mod cli;
mod diff;
pub mod docx;
mod env;
mod error;
mod gate;
mod merge;
mod process;
mod recovery;
mod remote;
mod resolve;
mod session;
mod store;
#[cfg(all(unix, any(test, feature = "test-support")))]
pub mod testing;
mod types;

pub use cli::{CliTimeouts, FeishuMarkdownCli, MINIMUM_CLI_VERSION};
pub use diff::{DiffLine, LineChange, line_diff};
pub use env::LarkEnv;
pub use error::{LarkError, StoreError};
pub use gate::{SyncGate, SyncPermit};
pub use merge::{ChangeHunk, MergeConflict, MergeOutcome, SyncDecision, decide, three_way_merge};
pub use process::CancelToken;
pub use remote::LarkTransport;
pub use resolve::{ConflictBlock, Keep};
pub use store::{DocxLink, RecoveryReason, RecoveryRecord, SyncRecord, SyncStore};
pub use types::{
    AccountId, BaseSnapshot, ContentHash, FileToken, LinkId, LocalSnapshot, MAX_CONTENT_BYTES,
    PullKind, RemoteKind, RemoteVersion,
};
