//! Accessibility semantics for direct-painted player controls.
//!
//! The document remains one canvas. Only when assistive technology requests an
//! accessibility tree does GPUI call this module to describe the visible
//! controls as synthetic nodes and register their actions.

use gpui::{
    A11ySubtreeBuilder, AccessibleAction, App, Bounds, Pixels, Role, Window,
    accesskit::{self, Node, NodeId},
    point, px, size,
};
use pica_media::{Command, MediaKind, PlaybackState, format_clock, fraction_of};

use super::player_paint::PlayerPaint;
use super::scrub::Slider;
use super::store::MediaKey;
use super::{Controls, ViewState};
use crate::canvas::Rect;
use crate::editor::EditorView;
use crate::i18n::{text, tr};

/// A visible control that assistive technology can focus or operate.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub(crate) enum AccessibleControl {
    /// Play or pause.
    Play,
    /// Mute or unmute.
    Mute,
    /// Playback position.
    Progress,
    /// Output volume.
    Volume,
}

/// A synthetic node and the player control it operates.
pub(crate) struct AccessibleNode {
    /// The accessibility-tree node.
    pub id: NodeId,
    /// The player whose control this is.
    pub key: MediaKey,
    /// Which control the node represents.
    pub control: AccessibleControl,
}

/// Adds every visible player's semantics to the canvas accessibility subtree.
pub(crate) fn write_players(
    players: &[PlayerPaint],
    origin: gpui::Point<Pixels>,
    scale_factor: f32,
    builder: &mut A11ySubtreeBuilder,
) -> Vec<AccessibleNode> {
    let mut controls = Vec::new();
    for player in players {
        let name = player_name(player);
        match &player.view.state {
            ViewState::Ready(snapshot) => {
                let geometry = Controls::new(player.view.kind, player.rect.w, player.rect.h);
                push_control(
                    player,
                    AccessibleControl::Play,
                    button_node(
                        if snapshot.state == PlaybackState::Playing {
                            tr("media.pause")
                        } else {
                            tr("media.play")
                        }
                        .to_string(),
                        &name,
                        absolute_bounds(origin, player.rect, geometry.play, scale_factor),
                    ),
                    builder,
                    &mut controls,
                );
                push_control(
                    player,
                    AccessibleControl::Progress,
                    slider_node(
                        tr("media.progress").to_string(),
                        &name,
                        fraction_of(snapshot.position, snapshot.duration),
                        snapshot.duration.map_or(0.05, |duration| {
                            (5.0 / duration.as_secs_f32().max(1.0)).clamp(0.001, 1.0)
                        }),
                        format!(
                            "{} / {}",
                            format_clock(snapshot.position),
                            snapshot
                                .duration
                                .map_or_else(|| "--:--".to_owned(), format_clock)
                        ),
                        absolute_bounds(origin, player.rect, geometry.progress, scale_factor),
                    ),
                    builder,
                    &mut controls,
                );
                if let Some(mute) = geometry.mute {
                    push_control(
                        player,
                        AccessibleControl::Mute,
                        button_node(
                            tr(if snapshot.muted {
                                "media.unmute"
                            } else {
                                "media.mute"
                            })
                            .to_string(),
                            &name,
                            absolute_bounds(origin, player.rect, mute, scale_factor),
                        ),
                        builder,
                        &mut controls,
                    );
                }
                if let Some(volume) = geometry.volume {
                    let value = if snapshot.muted { 0.0 } else { snapshot.volume };
                    push_control(
                        player,
                        AccessibleControl::Volume,
                        slider_node(
                            tr("media.volume").to_string(),
                            &name,
                            value,
                            0.1,
                            format!("{:.0}%", value * 100.0),
                            absolute_bounds(origin, player.rect, volume, scale_factor),
                        ),
                        builder,
                        &mut controls,
                    );
                }
            }
            ViewState::Loading => push_status(
                player,
                format!("{}: {}", name, tr("media.loading")),
                origin,
                scale_factor,
                builder,
            ),
            ViewState::Failed(placeholder) => push_status(
                player,
                format!("{}: {}", name, tr(placeholder.key())),
                origin,
                scale_factor,
                builder,
            ),
        }
    }
    controls
}

fn push_control(
    player: &PlayerPaint,
    control: AccessibleControl,
    node: Node,
    builder: &mut A11ySubtreeBuilder,
    controls: &mut Vec<AccessibleNode>,
) {
    let id = builder.synthetic_node_id((player.key.clone(), control));
    if builder.push_child(id, node) {
        controls.push(AccessibleNode {
            id,
            key: player.key.clone(),
            control,
        });
    }
}

fn push_status(
    player: &PlayerPaint,
    label: String,
    origin: gpui::Point<Pixels>,
    scale_factor: f32,
    builder: &mut A11ySubtreeBuilder,
) {
    let mut node = Node::new(Role::Label);
    node.set_label(label);
    node.set_bounds(access_bounds(absolute_bounds(
        origin,
        player.rect,
        Rect {
            x: 0.0,
            y: 0.0,
            w: player.rect.w,
            h: player.rect.h,
        },
        scale_factor,
    )));
    let id = builder.synthetic_node_id((player.key.clone(), "status"));
    builder.push_child(id, node);
}

fn player_name(player: &PlayerPaint) -> String {
    let name = player
        .key
        .path()
        .file_name()
        .map_or_else(
            || player.key.path().to_string_lossy(),
            |name| name.to_string_lossy(),
        )
        .into_owned();
    text(
        if player.view.kind == MediaKind::Video {
            "media.player_video"
        } else {
            "media.player_audio"
        },
        &[("name".to_owned(), name)],
        if player.view.kind == MediaKind::Video {
            "Video player"
        } else {
            "Audio player"
        },
    )
    .to_string()
}

fn button_node(label: String, player: &str, bounds: Bounds<Pixels>) -> Node {
    let mut node = Node::new(Role::Button);
    node.set_label(label);
    node.set_description(player.to_owned());
    node.set_bounds(access_bounds(bounds));
    node.add_action(AccessibleAction::Focus);
    node.add_action(AccessibleAction::Click);
    node
}

fn slider_node(
    label: String,
    player: &str,
    value: f32,
    step: f32,
    display_value: String,
    bounds: Bounds<Pixels>,
) -> Node {
    let mut node = Node::new(Role::Slider);
    node.set_label(label);
    node.set_description(player.to_owned());
    node.set_value(display_value);
    node.set_numeric_value(f64::from(value.clamp(0.0, 1.0)));
    node.set_min_numeric_value(0.0);
    node.set_max_numeric_value(1.0);
    node.set_numeric_value_step(f64::from(step));
    node.set_bounds(access_bounds(bounds));
    node.add_action(AccessibleAction::Focus);
    node.add_action(AccessibleAction::Increment);
    node.add_action(AccessibleAction::Decrement);
    node.add_action(AccessibleAction::SetValue);
    node
}

fn absolute_bounds(
    origin: gpui::Point<Pixels>,
    player: Rect,
    control: Rect,
    scale_factor: f32,
) -> Bounds<Pixels> {
    Bounds::new(
        point(
            (origin.x + px(player.x + control.x)) * scale_factor,
            (origin.y + px(player.y + control.y)) * scale_factor,
        ),
        size(px(control.w) * scale_factor, px(control.h) * scale_factor),
    )
}

fn access_bounds(bounds: Bounds<Pixels>) -> accesskit::Rect {
    accesskit::Rect {
        x0: f64::from(f32::from(bounds.origin.x)),
        y0: f64::from(f32::from(bounds.origin.y)),
        x1: f64::from(f32::from(bounds.origin.x + bounds.size.width)),
        y1: f64::from(f32::from(bounds.origin.y + bounds.size.height)),
    }
}

/// Registers assistive-technology actions for the nodes made in prepaint.
pub(crate) fn register_actions(
    view: &gpui::Entity<EditorView>,
    nodes: Vec<AccessibleNode>,
    window: &mut Window,
) {
    for node in nodes {
        for action in [
            AccessibleAction::Focus,
            AccessibleAction::Click,
            AccessibleAction::Increment,
            AccessibleAction::Decrement,
            AccessibleAction::SetValue,
        ] {
            let view = view.clone();
            let key = node.key.clone();
            let control = node.control;
            window.on_a11y_action(node.id, action, move |data, window, cx: &mut App| {
                let focus = view.read(cx).focus().clone();
                window.focus(&focus, cx);
                view.update(cx, |view, cx| {
                    view.player_accessibility_action(&key, control, action, data, cx);
                });
            });
        }
    }
}

/// Registers assistive-technology actions for a standalone resource player.
pub(crate) fn register_resource_actions(
    view: &gpui::Entity<crate::resource::ResourceView>,
    nodes: Vec<AccessibleNode>,
    window: &mut Window,
) {
    for node in nodes {
        for action in [
            AccessibleAction::Focus,
            AccessibleAction::Click,
            AccessibleAction::Increment,
            AccessibleAction::Decrement,
            AccessibleAction::SetValue,
        ] {
            let view = view.clone();
            let control = node.control;
            window.on_a11y_action(node.id, action, move |data, window, cx: &mut App| {
                let focus = view.read(cx).focus().clone();
                window.focus(&focus, cx);
                view.update(cx, |view, cx| {
                    view.player_accessibility_action(control, action, data, cx);
                });
            });
        }
    }
}

/// Maps one assistive-technology action to the same player operations as input.
pub(crate) fn accessibility_command(
    control: AccessibleControl,
    action: AccessibleAction,
) -> Option<Command> {
    match (control, action) {
        (AccessibleControl::Play, AccessibleAction::Click) => Some(Command::TogglePlay),
        (AccessibleControl::Mute, AccessibleAction::Click) => Some(Command::ToggleMute),
        (AccessibleControl::Progress, AccessibleAction::Increment) => Some(Command::SeekBy(5)),
        (AccessibleControl::Progress, AccessibleAction::Decrement) => Some(Command::SeekBy(-5)),
        (AccessibleControl::Volume, AccessibleAction::Increment) => Some(Command::VolumeBy(0.1)),
        (AccessibleControl::Volume, AccessibleAction::Decrement) => Some(Command::VolumeBy(-0.1)),
        _ => None,
    }
}

/// The slider whose direct numeric value an accessibility action changes.
pub(crate) fn accessibility_slider(control: AccessibleControl) -> Option<Slider> {
    match control {
        AccessibleControl::Progress => Some(Slider::Progress),
        AccessibleControl::Volume => Some(Slider::Volume),
        AccessibleControl::Play | AccessibleControl::Mute => None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use pica_media::PlayerSnapshot;

    use super::*;
    use crate::media::{PlayerView, Slider};

    fn player() -> PlayerPaint {
        PlayerPaint {
            rect: Rect {
                x: 10.0,
                y: 20.0,
                w: 600.0,
                h: 56.0,
            },
            key: MediaKey::new(
                std::path::Path::new("/workspace"),
                std::path::PathBuf::from("/workspace/录音 🙂.wav"),
            ),
            view: PlayerView {
                kind: MediaKind::Audio,
                state: ViewState::Ready(PlayerSnapshot {
                    state: PlaybackState::Playing,
                    position: Duration::from_secs(15),
                    duration: Some(Duration::from_secs(60)),
                    video_size: None,
                    volume: 0.7,
                    muted: false,
                }),
            },
            hot: None,
            focused: false,
        }
    }

    #[test]
    fn buttons_and_sliders_have_names_roles_values_and_actions() {
        let player = player();
        let name = player_name(&player);
        assert!(name.contains("录音 🙂.wav"), "{name}");
        let controls = Controls::new(MediaKind::Audio, 600.0, 56.0);
        let play = button_node(
            tr("media.pause").to_string(),
            &name,
            Bounds::new(point(px(10.0), px(20.0)), size(px(28.0), px(28.0))),
        );
        assert_eq!(play.role(), Role::Button);
        assert!(play.supports_action(AccessibleAction::Click));
        assert_eq!(play.description(), Some(name.as_str()));

        let progress = slider_node(
            tr("media.progress").to_string(),
            &name,
            0.25,
            5.0 / 60.0,
            "0:15 / 1:00".to_owned(),
            Bounds::new(point(px(46.0), px(20.0)), size(px(400.0), px(56.0))),
        );
        assert_eq!(progress.role(), Role::Slider);
        assert_eq!(progress.numeric_value(), Some(0.25));
        assert_eq!(progress.value(), Some("0:15 / 1:00"));
        assert!(progress.supports_action(AccessibleAction::Increment));
        assert!(progress.supports_action(AccessibleAction::Decrement));
        assert!(progress.supports_action(AccessibleAction::SetValue));
        assert!(controls.progress.w > 0.0);
    }

    #[test]
    fn accessible_actions_match_keyboard_commands() {
        assert_eq!(
            accessibility_command(AccessibleControl::Play, AccessibleAction::Click),
            Some(Command::TogglePlay)
        );
        assert_eq!(
            accessibility_command(AccessibleControl::Progress, AccessibleAction::Increment),
            Some(Command::SeekBy(5))
        );
        assert_eq!(
            accessibility_slider(AccessibleControl::Volume),
            Some(Slider::Volume)
        );
        assert_eq!(
            accessibility_command(AccessibleControl::Mute, AccessibleAction::Increment),
            None
        );
    }

    #[test]
    fn synthetic_bounds_include_canvas_origin_and_display_scale() {
        let player = player();
        let rect = absolute_bounds(
            point(px(100.0), px(200.0)),
            player.rect,
            Rect {
                x: 5.0,
                y: 6.0,
                w: 30.0,
                h: 40.0,
            },
            2.0,
        );
        assert_eq!(
            access_bounds(rect),
            accesskit::Rect::new(230.0, 452.0, 290.0, 532.0)
        );
    }
}
