//! The editing session of one workspace: which panes and tabs were open and
//! where each view was looking. It lives in the user data directory, keyed by
//! the workspace root, never inside the workspace folder, and is disposable:
//! a corrupt file loads as empty and a newer one is never overwritten.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::store::write_atomic;
use crate::versioned::{Versioned, read_versioned};
use crate::{MarkdownViewMode, SettingsError};

const SESSION_VERSION: u32 = 2;
/// Persisted media positions are hints, not decode state. One year is far
/// beyond normal media and keeps corrupted timestamps out of backend seeks.
const MAX_RESOURCE_POSITION_MS: u64 = 366 * 24 * 60 * 60 * 1000;

/// The caret, selection and scroll position of a Markdown view, as byte
/// offsets into the document.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TextPosition {
    /// The fixed end of the selection.
    pub anchor: u64,
    /// The moving end, where the caret is drawn.
    pub head: u64,
    /// The start of the block at the top of the viewport.
    pub scroll_offset: u64,
    /// Where that block's top edge sits relative to the viewport top.
    pub scroll_y: f32,
    /// The view used for this tab, if the session recorded it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markdown_view: Option<MarkdownViewMode>,
}

/// How a PDF view is scaled.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PdfZoom {
    /// The page fills the viewport width.
    FitWidth,
    /// A whole page fits the viewport.
    FitPage,
    /// An explicit scale, where 1.0 is 100%.
    Scale(f32),
}

/// The page and zoom of a PDF view.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfPosition {
    /// The one-based page at the top of the viewport.
    pub page: u32,
    /// The zoom.
    pub zoom: PdfZoom,
}

/// A standalone read-only resource. The path is reclassified on restore; this
/// position is only a bounded playback hint and never causes auto-play.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourcePosition {
    /// Playback position in milliseconds, when the resource was media.
    pub position_ms: Option<u64>,
}

impl ResourcePosition {
    /// Keeps a persistable position within the documented range.
    #[must_use]
    pub fn new(position_ms: Option<u64>) -> Self {
        let position_ms = position_ms.filter(|ms| *ms <= MAX_RESOURCE_POSITION_MS);
        Self { position_ms }
    }

    /// The validated playback hint.
    #[must_use]
    pub fn position_ms(self) -> Option<u64> {
        self.position_ms
            .filter(|ms| *ms <= MAX_RESOURCE_POSITION_MS)
    }
}

/// Where a tab's view was looking.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ViewPosition {
    /// A Markdown document.
    Text(TextPosition),
    /// A PDF.
    Pdf(PdfPosition),
    /// A standalone media, image-placeholder or binary resource.
    Resource(ResourcePosition),
}

/// One restorable tab.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TabSession {
    /// The workspace-relative path, with `/` separators.
    pub path: String,
    /// The view's position.
    pub view: ViewPosition,
}

/// One editor pane.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PaneSession {
    /// The tabs in display order.
    pub tabs: Vec<TabSession>,
    /// The index of the active tab, if any.
    pub active: Option<usize>,
}

/// The persisted session of one workspace.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionState {
    version: u32,
    /// The panes, left to right.
    pub panes: Vec<PaneSession>,
    /// The index of the active pane.
    pub active_pane: usize,
    /// Whether the interactive Files tree shows Git-ignored entries. This is a
    /// display preference only, not a workspace access or indexing setting.
    pub show_gitignored: bool,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            version: SESSION_VERSION,
            panes: Vec::new(),
            active_pane: 0,
            show_gitignored: false,
        }
    }
}

/// The file holding the session of the workspace at `root` inside `dir`: a
/// stable hash of the canonical root names it, so folders with the same name
/// never collide and no path text appears in the file name.
#[must_use]
pub fn session_path(dir: &Path, root: &Path) -> PathBuf {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in root.as_os_str().as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    dir.join(format!("{hash:016x}.toml"))
}

impl SessionState {
    /// A session with `panes` and the active pane index.
    #[must_use]
    pub fn new(panes: Vec<PaneSession>, active_pane: usize) -> Self {
        Self {
            panes,
            active_pane,
            ..Self::default()
        }
    }

    /// Loads `path`. A missing, unreadable or corrupt file yields an empty
    /// session, and so does one from a newer Pica; [`save`] leaves newer or
    /// corrupt files untouched on disk.
    ///
    /// [`save`]: Self::save
    #[must_use]
    pub fn load(path: &Path) -> Self {
        match read_versioned(path, SESSION_VERSION) {
            Versioned::Current(input) => toml::from_str(&input).unwrap_or_default(),
            Versioned::Older(input) => migrate_v1(&input).unwrap_or_default(),
            Versioned::Missing | Versioned::Newer | Versioned::Corrupt => Self::default(),
        }
    }

    /// Atomically writes the session to `path`, unless the file there was
    /// written by a newer Pica or is corrupt on disk.
    ///
    /// # Errors
    ///
    /// Returns a serialization or I/O error; the old file is untouched.
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        match read_versioned(path, SESSION_VERSION) {
            Versioned::Newer | Versioned::Corrupt => return Ok(()),
            Versioned::Current(raw) if toml::from_str::<Self>(&raw).is_err() => return Ok(()),
            Versioned::Missing | Versioned::Current(_) | Versioned::Older(_) => {}
        }
        write_atomic(path, toml::to_string_pretty(self)?.as_bytes())
    }
}

/// Migrates the v1 text/PDF schema without discarding the user's open tabs.
/// v2 only adds a resource view variant, so the old TOML deserializes directly
/// after its version has been checked explicitly.
fn migrate_v1(input: &str) -> Option<SessionState> {
    let table = toml::from_str::<toml::Table>(input).ok()?;
    if table.get("version")?.as_integer()? != 1 {
        return None;
    }
    let mut state: SessionState = toml::from_str(input).ok()?;
    state.version = SESSION_VERSION;
    Some(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> SessionState {
        let text = |path: &str, head: u64| TabSession {
            path: path.to_owned(),
            view: ViewPosition::Text(TextPosition {
                anchor: head,
                head,
                scroll_offset: 12,
                scroll_y: -3.5,
                markdown_view: None,
            }),
        };
        let mut session = SessionState::new(
            vec![
                PaneSession {
                    tabs: vec![text("笔记/日记 🙂.md", 9), text("b.md", 0)],
                    active: Some(1),
                },
                PaneSession {
                    tabs: vec![
                        TabSession {
                            path: "docs/a b.pdf".to_owned(),
                            view: ViewPosition::Pdf(PdfPosition {
                                page: 7,
                                zoom: PdfZoom::Scale(1.5),
                            }),
                        },
                        TabSession {
                            path: "c.pdf".to_owned(),
                            view: ViewPosition::Pdf(PdfPosition {
                                page: 1,
                                zoom: PdfZoom::FitPage,
                            }),
                        },
                        TabSession {
                            path: "media/课 件🙂.bin".to_owned(),
                            view: ViewPosition::Resource(ResourcePosition::new(Some(12_345))),
                        },
                    ],
                    active: Some(0),
                },
            ],
            1,
        );
        session.show_gitignored = true;
        session
    }

    #[test]
    fn a_session_round_trips_through_the_atomic_file() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("nested/session.toml");
        let session = sample();
        session.save(&path).expect("save");
        assert_eq!(SessionState::load(&path), session);
    }

    #[test]
    fn a_corrupt_or_missing_file_loads_empty() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("session.toml");
        assert_eq!(SessionState::load(&path), SessionState::default());
        std::fs::write(&path, "panes = [[[").expect("write");
        assert_eq!(SessionState::load(&path), SessionState::default());
        std::fs::write(&path, "version = 0\n").expect("write");
        assert_eq!(SessionState::load(&path), SessionState::default());
    }

    #[test]
    fn an_old_session_without_the_files_preference_hides_ignored_entries() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("session.toml");
        std::fs::write(&path, "version = 1\npanes = []\nactive_pane = 0\n").expect("write");
        let session = SessionState::load(&path);
        assert!(session.panes.is_empty());
        assert!(!session.show_gitignored);
    }

    #[test]
    fn a_v1_session_migrates_without_losing_text_tabs() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("session.toml");
        let mut old = SessionState::new(
            vec![PaneSession {
                tabs: vec![sample().panes[0].tabs[0].clone()],
                active: Some(0),
            }],
            0,
        );
        old.version = 1;
        let input = toml::to_string_pretty(&old).expect("v1 TOML");
        std::fs::write(&path, input).expect("write v1");
        let loaded = SessionState::load(&path);
        assert_eq!(loaded.panes, old.panes);
        assert_eq!(loaded.version, SESSION_VERSION);
    }

    #[test]
    fn resource_positions_are_bounded_and_reject_negative_toml_values() {
        assert_eq!(
            ResourcePosition::new(Some(MAX_RESOURCE_POSITION_MS + 1)).position_ms(),
            None
        );
        assert!(toml::from_str::<ResourcePosition>("position_ms = -1").is_err());
        assert_eq!(ResourcePosition::new(Some(9)).position_ms(), Some(9));
    }

    #[test]
    fn a_newer_session_file_is_never_overwritten() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("session.toml");
        let newer = "version = 99\nfuture = \"keep\"\n";
        std::fs::write(&path, newer).expect("write");
        assert!(SessionState::load(&path).panes.is_empty());
        sample().save(&path).expect("save is a no-op");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), newer);
    }

    #[test]
    fn a_corrupt_session_file_is_never_overwritten() {
        let directory = tempfile::tempdir().expect("tempdir");
        for corrupt in ["panes = [[[", "version = 2\npanes = 123\n"] {
            let path = directory.path().join("session.toml");
            std::fs::write(&path, corrupt).expect("write");
            assert_eq!(SessionState::load(&path), SessionState::default());
            sample().save(&path).expect("corrupt save must be a no-op");
            assert_eq!(std::fs::read_to_string(&path).expect("read"), corrupt);
        }
    }

    #[test]
    fn the_file_name_depends_only_on_the_root() {
        let dir = Path::new("/data/sessions");
        let a = session_path(dir, Path::new("/notes/笔记 本"));
        assert_eq!(a, session_path(dir, Path::new("/notes/笔记 本")));
        assert_ne!(a, session_path(dir, Path::new("/other/笔记 本")));
        assert_eq!(a.parent(), Some(dir));
        assert_eq!(a.extension().and_then(|e| e.to_str()), Some("toml"));
    }
}
