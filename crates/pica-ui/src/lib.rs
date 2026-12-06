//! GPUI views for Pica.
//!
//! This is the only crate that depends on `gpui`. It paints the headless
//! editor core: a [`Theme`] with a raw palette under semantic tokens, a
//! [`WorkspaceModel`] entity that owns the workspace session, and an
//! [`EditorView`] that draws one document through a single direct-painted
//! [`EditorCanvasElement`] (docs §8). A [`WorkbenchView`] arranges the
//! sidebar, tabs, find bar and status bar around it. Text and structure always come from
//! `pica-editor` and `pica-markdown`; nothing here parses Markdown.

// Load the locale files into this crate. `t!` resolves keys against
// `crate::_rust_i18n_t`, so the invocation lives at the crate root.
rust_i18n::i18n!("locales", fallback = "en");

pub mod action_registry;
pub mod canvas;
mod clipboard;
pub mod command_palette;
pub mod components;
pub mod editor;
pub mod export;
pub mod fence;
pub mod findbar;
mod folders;
pub mod git;
pub mod github;
pub mod highlight;
pub mod i18n;
pub mod keybindings;
pub mod keymap;
pub mod math;
pub mod media;
mod memory;
pub mod mermaid;
pub mod model;
mod official_plugins;
pub mod pdf;
pub mod quick_open;
pub mod render_queue;
pub mod resource;
mod reveal;
pub mod settings;
pub mod shell;
pub mod sidebar;
mod site_visibility;
pub mod table;
mod task_center;
pub mod theme;

pub use canvas::{EditorCanvasElement, Mode, ScrollbarGeometry};
pub use editor::{
    AgentDecorationSnapshot, DirtyFlags, EditorError, EditorEvent, EditorView, FrameStats,
    ImportCancel, Motion, bind_keys,
};
pub use findbar::{FindBar, FindBarEvent};
pub use git::{GitAction, GitEvent, GitPanel};
pub use model::{ModelEvent, ReviewError, ReviewSession, WorkspaceModel};
pub use pdf::{PdfEvent, PdfView};
pub use resource::{ResourceEvent, ResourceView};
pub use settings::{SettingsEvent, SettingsManager, SettingsPanel};
pub use shell::{
    CreateFeishuDocument, DocumentSaveState, ImportFromFeishu, LaunchTarget, LineColumn,
    LinkToFeishu, NoticeDraft, NoticeEntry, NoticeKind, NoticeSeverity, ShellError, ShowFeishuDiff,
    StatusBar, SyncWithFeishu, TabStrip, ThemeChoice, UnlinkFromFeishu, WorkbenchView, launch,
    line_column, resolve_target,
};
pub use sidebar::{FilesPanel, OutlinePanel, ReviewPanel, SearchPanel, SidebarPanel};
pub use site_visibility::ToggleSiteVisibility;
pub use theme::{Palette, ShellTheme, Theme};
