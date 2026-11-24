//! GPUI views for Pica.
//!
//! This is the only crate that depends on `gpui`. It paints the headless
//! editor core: a [`Theme`] with a raw palette under semantic tokens, a
//! [`WorkspaceModel`] entity that owns the workspace session, and an
//! [`EditorView`] that draws one document through a single direct-painted
//! [`EditorCanvasElement`] (docs §8). Text and structure always come from
//! `pica-editor` and `pica-markdown`; nothing here parses Markdown.

pub mod canvas;
pub mod editor;
pub mod model;
pub mod theme;

pub use canvas::{EditorCanvasElement, Mode};
pub use editor::{DirtyFlags, EditorError, EditorEvent, EditorView, FrameStats, Motion, bind_keys};
pub use model::{ModelEvent, WorkspaceModel};
pub use theme::{Palette, Theme};
