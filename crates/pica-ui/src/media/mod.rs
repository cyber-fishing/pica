//! Local Markdown images (docs §7.3 and §8.4): the one Markdown CST identifies
//! standalone image nodes, decoding happens off the paint thread, and the
//! canvas paints the cached result. Remote resources are deliberately not
//! fetched by this first pipeline.

mod accessibility;
mod player;
mod player_geometry;
mod player_input;
mod player_paint;
mod scrub;
mod source;
mod store;
mod view;

use gpui::{Context, Div, InteractiveElement as _};

use crate::action_registry::INSERT_MEDIA;
use crate::editor::{EditorView, InsertImage};
use crate::official_plugins::{Contribution, MenuLocation, OfficialPlugin};

pub(crate) const PLUGIN: OfficialPlugin = OfficialPlugin {
    id: "note_media",
    title_key: "settings.plugin_note_media",
    description_key: "settings.plugin_note_media_description",
    category: crate::official_plugins::PluginCategory::Browse,
    use_hint_key: "settings.plugin_note_media_use",
    contributions: &[
        Contribution::MenuCommand(MenuLocation::Edit, INSERT_MEDIA),
        Contribution::EditorActions(actions),
        Contribution::Settings {
            search_keys: &[
                "settings.asset_directory",
                "settings.asset_directory_description",
            ],
            render: crate::settings::SettingsPanel::asset_directory_row,
        },
    ],
};

fn actions(root: Div, cx: &mut Context<EditorView>) -> Div {
    root.on_action(cx.listener(|view, _: &InsertImage, window, cx| view.choose_media(window, cx)))
}

use std::ops::Range;
use std::path::Path;

use pica_buffer::BufferOffset;

pub(crate) use accessibility::{
    AccessibleControl, AccessibleNode, accessibility_command, accessibility_slider,
    register_actions as register_player_accessibility_actions, register_resource_actions,
    write_players as write_player_accessibility,
};
pub use player::{PlaybackBackend, install_backend};
pub(crate) use player::{PlayerStore, PlayerView, ViewState, backend_of, install_default_backend};
pub(crate) use player_geometry::{Controls, Hit, player_size};
pub(crate) use player_input::PlayerDrag;
pub(crate) use player_paint::{PlayerPaint, paint_player};
pub(crate) use scrub::Slider;
/// The file read a background load performs; re-exported so tests can hand a
/// real outcome to the completion seam.
#[doc(hidden)]
pub use store::load as load_for_test;
pub(crate) use store::load_preview_image;
pub use store::{MediaError, MediaImage, MediaKey, MediaStore};

pub(crate) use source::{embedded_keys, present};

/// What laying a block out needs to know about local Markdown images.
pub(crate) struct MediaContext<'a> {
    /// Where decoded images are looked up and requested.
    pub store: &'a MediaStore,
    /// Open audio and video players.
    pub playback_enabled: bool,
    pub players: &'a PlayerStore,
    /// The selections: an image they touch shows its Markdown source.
    pub reveal: &'a [Range<BufferOffset>],
    /// Canonical workspace root.
    pub root: &'a Path,
    /// Workspace-relative path of the current document.
    pub document: &'a str,
}

/// A standalone image's presentation in a leaf.
pub(crate) enum MediaBlock {
    /// The decoded image replaces the Markdown source.
    Rendered(std::sync::Arc<MediaImage>),
    /// The image is loading; reserve a stable box.
    Placeholder,
    /// The target is audio or video: a player island occupies the block.
    Player {
        /// The embedded file.
        key: MediaKey,
        /// The player's state at layout time.
        view: PlayerView,
    },
}
