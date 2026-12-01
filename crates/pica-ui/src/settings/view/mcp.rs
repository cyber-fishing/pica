//! Live MCP lifecycle, write permissions and copyable stdio client configs.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, ClipboardItem, Context, Entity, Font, InteractiveElement, IntoElement,
    ParentElement, SharedString, Styled, div, px,
};
use pica_settings::{McpSettings, McpWriteMode};
use serde_json::json;

use super::{SettingsPanel, choice_row};
use crate::components::{Button, SegmentedControl, Switch};
use crate::i18n;
use crate::theme::Theme;

/// The maintained user guide opened from this settings section.
pub const MCP_GUIDE_URL: &str =
    "https://github.com/shihuaidexianyu/pica/blob/main/docs/mcp-client.zh-CN.md";
const AGENT_SKILL_URL: &str = "https://github.com/shihuaidexianyu/pica/blob/main/docs/mcp-client.zh-CN.md#安装-pica-agent-skill";

const WRITE_MODES: [McpWriteMode; 3] = [
    McpWriteMode::ReadOnly,
    McpWriteMode::ReviewRequired,
    McpWriteMode::AutoApply,
];

#[derive(Clone, Copy)]
enum ConfigKind {
    Live,
    Registered,
    Headless,
}

fn mode_label(mode: McpWriteMode) -> SharedString {
    i18n::tr(match mode {
        McpWriteMode::ReadOnly => "settings.mcp_mode_read_only",
        McpWriteMode::ReviewRequired => "settings.mcp_mode_review_required",
        McpWriteMode::AutoApply => "settings.mcp_mode_auto_apply",
    })
}

fn cli_mode(mode: McpWriteMode) -> &'static str {
    match mode {
        McpWriteMode::ReadOnly => "read-only",
        McpWriteMode::ReviewRequired => "review-required",
        McpWriteMode::AutoApply => "auto-apply",
    }
}

/// The CLI in the package's fixed location beside the desktop executable.
pub(super) fn discover_cli() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let program = executable
        .parent()?
        .join(format!("pica{}", std::env::consts::EXE_SUFFIX));
    program.is_file().then_some(program)
}

/// Builds a JSON stdio configuration without passing paths through a shell.
/// Non-UTF-8 paths have no portable JSON representation and are rejected.
fn stdio_config(
    program: &Path,
    workspace: &Path,
    kind: ConfigKind,
    mode: McpWriteMode,
) -> Option<String> {
    let mut args = vec![
        "mcp".to_owned(),
        "--workspace".to_owned(),
        workspace.to_str()?.to_owned(),
    ];
    match kind {
        ConfigKind::Live | ConfigKind::Registered => args.push("--live".to_owned()),
        ConfigKind::Headless => {
            args.push("--headless".to_owned());
            args.push("--mode".to_owned());
            args.push(cli_mode(mode).to_owned());
        }
    }
    // Serializing a Value made only of strings and arrays is infallible.
    let mut config = json!({
        "command": program.to_str()?,
        "args": args,
    });
    if matches!(kind, ConfigKind::Registered) {
        config["env"] = json!({"PICA_MCP_CREDENTIAL": "<credential>"});
    }
    serde_json::to_string_pretty(&config).ok()
}

impl SettingsPanel {
    /// Sets the canonical workspace whose Live server and configs this window
    /// shows. The setting itself remains application-wide.
    pub fn set_mcp_workspace(&mut self, workspace: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.mcp_workspace != workspace {
            self.mcp_workspace = workspace;
            self.published_site = None;
            if self.section == super::SettingsSection::Git {
                self.refresh_publish_record(cx);
            }
            cx.notify();
        }
    }

    /// Follows the real desktop model for Live counts, reviews and activity.
    pub fn set_mcp_model(
        &mut self,
        model: Entity<crate::model::WorkspaceModel>,
        cx: &mut Context<Self>,
    ) {
        self._mcp_model_events = Some(cx.observe(&model, |_, _, cx| cx.notify()));
        self.mcp_model = Some(model);
        cx.notify();
    }

    /// Overrides CLI discovery in integration tests without relying on PATH.
    #[doc(hidden)]
    pub fn set_mcp_cli_path(&mut self, program: Option<PathBuf>, cx: &mut Context<Self>) {
        self.mcp_cli = program;
        cx.notify();
    }

    /// Changes the draft Live switch. It takes effect only after Save.
    pub fn set_mcp_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.draft.mcp.enabled = enabled;
        self.clear_resolved_conflicts();
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Changes the draft Live write policy. It takes effect only after Save.
    pub fn set_mcp_write_mode(&mut self, mode: McpWriteMode, cx: &mut Context<Self>) {
        self.draft.mcp.write_mode = mode;
        self.clear_resolved_conflicts();
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// The copyable Live stdio JSON, when Live and both absolute paths are
    /// available on this platform.
    #[must_use]
    pub fn live_mcp_config(&self) -> Option<String> {
        if !cfg!(unix) {
            return None;
        }
        self.mcp_config(ConfigKind::Live)
    }

    /// The copyable Headless stdio JSON, using the selected permission as the
    /// independent process's initial `--mode`.
    #[must_use]
    pub fn headless_mcp_config(&self) -> Option<String> {
        self.mcp_config(ConfigKind::Headless)
    }

    fn mcp_config(&self, kind: ConfigKind) -> Option<String> {
        stdio_config(
            self.mcp_cli.as_deref()?,
            self.mcp_workspace.as_deref()?,
            kind,
            self.draft.mcp.write_mode,
        )
    }

    /// Copies the explicit Live configuration, never an implicit fallback.
    pub fn copy_live_mcp_config(&mut self, cx: &mut Context<Self>) -> bool {
        self.copy_mcp_config(ConfigKind::Live, cx)
    }

    /// Copies the independent Headless configuration.
    pub fn copy_headless_mcp_config(&mut self, cx: &mut Context<Self>) -> bool {
        self.copy_mcp_config(ConfigKind::Headless, cx)
    }

    fn copy_mcp_config(&mut self, kind: ConfigKind, cx: &mut Context<Self>) -> bool {
        let config = match kind {
            ConfigKind::Live => self.live_mcp_config(),
            ConfigKind::Registered => cfg!(unix).then(|| self.mcp_config(kind)).flatten(),
            ConfigKind::Headless => self.headless_mcp_config(),
        };
        let Some(config) = config else {
            self.error = Some(i18n::tr("settings.mcp_config_unavailable"));
            self.status = None;
            cx.notify();
            return false;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(config));
        self.status = Some(i18n::tr(match kind {
            ConfigKind::Live => "settings.mcp_live_copied",
            ConfigKind::Registered => "settings.mcp_registered_copied",
            ConfigKind::Headless => "settings.mcp_headless_copied",
        }));
        self.error = None;
        cx.notify();
        true
    }

    /// Opens the maintained guide without invoking a shell or accepting an
    /// unchecked URL.
    pub fn open_mcp_guide(&mut self, cx: &mut Context<Self>) -> bool {
        if pica_markdown::is_safe_url(MCP_GUIDE_URL, false) {
            cx.open_url(MCP_GUIDE_URL);
            true
        } else {
            false
        }
    }

    pub(super) fn mcp_matches(&self, query: &str) -> bool {
        [
            "settings.mcp_enabled",
            "settings.mcp_enabled_description",
            "settings.mcp_write_mode",
            "settings.mcp_write_mode_description",
            "settings.mcp_agent_review",
            "settings.mcp_credentials",
            "settings.mcp_register_author",
            "settings.mcp_register_reviewer",
            "settings.mcp_registered_config",
            "settings.mcp_mode_read_only",
            "settings.mcp_mode_review_required",
            "settings.mcp_mode_auto_apply",
            "settings.mcp_workspace",
            "settings.mcp_live_status",
            "settings.mcp_live_clients",
            "settings.mcp_pending_reviews",
            "settings.mcp_latest_activity",
            "settings.mcp_live_error",
            "settings.mcp_transport",
            "settings.mcp_cli_path",
            "settings.mcp_copy_live",
            "settings.mcp_copy_headless",
            "settings.mcp_open_guide",
            "settings.agent_skill",
        ]
        .into_iter()
        .any(|key| i18n::tr(key).to_lowercase().contains(query))
    }

    pub(super) fn agent_skill_button() -> Button {
        Button::new("settings-open-agent-skill")
            .label(i18n::tr("settings.agent_skill"))
            .on_click(|_, _, cx| {
                if pica_markdown::is_safe_url(AGENT_SKILL_URL, false) {
                    cx.open_url(AGENT_SKILL_URL);
                }
            })
    }

    pub(super) fn mcp_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let enabled_changed = cx.weak_entity();
        let mode_changed = cx.weak_entity();
        let selected = WRITE_MODES
            .iter()
            .position(|mode| *mode == self.draft.mcp.write_mode)
            .unwrap_or(0);
        let committed = &self.manager.read(cx).settings().mcp;
        let live_status = if !committed.enabled {
            i18n::tr("settings.mcp_status_disabled")
        } else if !cfg!(unix) {
            i18n::tr("settings.mcp_status_unsupported")
        } else if self.mcp_workspace.is_none() {
            i18n::tr("settings.mcp_status_no_workspace")
        } else {
            i18n::tr("settings.mcp_status_ready")
        };
        let transport = if cfg!(unix) {
            i18n::tr("settings.mcp_transport_unix")
        } else {
            i18n::tr("settings.mcp_transport_headless_only")
        };
        let workspace = self.mcp_workspace.as_ref().map_or_else(
            || i18n::tr("settings.mcp_no_workspace"),
            |path| SharedString::from(path.display().to_string()),
        );
        let cli = self.mcp_cli.as_ref().map_or_else(
            || i18n::tr("settings.mcp_cli_missing"),
            |path| SharedString::from(path.display().to_string()),
        );
        let (live_clients, pending_reviews, latest_activity, live_error) = self
            .mcp_model
            .as_ref()
            .map(|entity| {
                let model = entity.read(cx);
                let activity = model.latest_agent_activity().map(|activity| {
                    let client = activity.client().unwrap_or("Agent");
                    if let Some(error) = &activity.save_error {
                        i18n::text(
                            "status.agent_save_failed",
                            &[
                                ("client".to_owned(), client.to_owned()),
                                ("path".to_owned(), activity.path.to_string()),
                                ("error".to_owned(), error.clone()),
                            ],
                            &format!(
                                "{client} modified {}, but saving failed: {error}",
                                activity.path
                            ),
                        )
                    } else {
                        i18n::text(
                            "status.agent_applied",
                            &[
                                ("client".to_owned(), client.to_owned()),
                                ("path".to_owned(), activity.path.to_string()),
                            ],
                            &format!("{client} modified {}", activity.path),
                        )
                    }
                });
                (
                    model.server().live_client_count(),
                    model.server().proposals().count(),
                    activity,
                    model.last_live_error().map(SharedString::from),
                )
            })
            .unwrap_or((0, 0, None, None));
        let live_config = self.live_mcp_config();
        let headless_config = self.headless_mcp_config();
        let configs_unavailable = live_config.is_none() && headless_config.is_none();

        let mut content =
            div()
                .id("settings-mcp")
                .debug_selector(|| "settings-mcp".to_owned())
                .flex()
                .flex_col()
                .gap(px(shell.space_md))
                .child(choice_row(
                    "mcp-enabled",
                    i18n::tr("settings.mcp_enabled"),
                    i18n::tr("settings.mcp_enabled_description"),
                    Switch::new("settings-mcp-enabled")
                        .checked(self.draft.mcp.enabled)
                        .label(i18n::tr("settings.mcp_enabled_switch"))
                        .on_change(move |enabled, _, cx| {
                            let _ = enabled_changed
                                .update(cx, |this, cx| this.set_mcp_enabled(enabled, cx));
                        })
                        .into_any_element(),
                    &theme,
                    cx.listener(|this, _, _, cx| {
                        this.set_mcp_enabled(McpSettings::default().enabled, cx);
                    }),
                ))
                .child(choice_row(
                    "mcp-write-mode",
                    i18n::tr("settings.mcp_write_mode"),
                    i18n::tr("settings.mcp_write_mode_description"),
                    WRITE_MODES
                        .iter()
                        .fold(
                            SegmentedControl::new("settings-mcp-write-mode"),
                            |control, mode| control.option(mode_label(*mode)),
                        )
                        .selected(selected)
                        .on_change(move |index, _, cx| {
                            if let Some(mode) = WRITE_MODES.get(index) {
                                let _ = mode_changed
                                    .update(cx, |this, cx| this.set_mcp_write_mode(*mode, cx));
                            }
                        })
                        .into_any_element(),
                    &theme,
                    cx.listener(|this, _, _, cx| {
                        this.set_mcp_write_mode(McpSettings::default().write_mode, cx);
                    }),
                ))
                .children(
                    (self.draft.mcp.write_mode == McpWriteMode::AutoApply).then(|| {
                        div()
                            .id("settings-mcp-auto-apply-warning")
                            .text_color(shell.warning)
                            .child(i18n::tr("settings.mcp_auto_apply_warning"))
                    }),
                )
                .children(cfg!(unix).then(|| self.mcp_credentials_section(cx)))
                .child(status_row(
                    "workspace",
                    i18n::tr("settings.mcp_workspace"),
                    workspace,
                ))
                .child(status_row(
                    "live-status",
                    i18n::tr("settings.mcp_live_status"),
                    live_status,
                ))
                .children(self.mcp_model.is_some().then(|| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(shell.space_md))
                        .child(status_row(
                            "live-clients",
                            i18n::tr("settings.mcp_live_clients"),
                            live_clients.to_string().into(),
                        ))
                        .child(status_row(
                            "pending-reviews",
                            i18n::tr("settings.mcp_pending_reviews"),
                            pending_reviews.to_string().into(),
                        ))
                }))
                .children(latest_activity.map(|activity| {
                    status_row(
                        "latest-agent-activity",
                        i18n::tr("settings.mcp_latest_activity"),
                        activity,
                    )
                }))
                .children(live_error.map(|error| {
                    status_row("live-error", i18n::tr("settings.mcp_live_error"), error)
                }))
                .child(status_row(
                    "transport",
                    i18n::tr("settings.mcp_transport"),
                    transport,
                ))
                .child(status_row(
                    "cli-path",
                    i18n::tr("settings.mcp_cli_path"),
                    cli,
                ))
                .child(config_card(
                    "live",
                    i18n::tr("settings.mcp_live_config"),
                    i18n::tr("settings.mcp_live_config_description"),
                    live_config,
                    i18n::tr("settings.mcp_copy_live"),
                    cx.listener(|this, _, _, cx| {
                        this.copy_live_mcp_config(cx);
                    }),
                    &theme,
                ))
                .children(cfg!(unix).then(|| {
                    config_card(
                        "registered",
                        i18n::tr("settings.mcp_registered_config"),
                        i18n::tr("settings.mcp_registered_config_description"),
                        self.mcp_config(ConfigKind::Registered),
                        i18n::tr("settings.mcp_copy_registered"),
                        cx.listener(|this, _, _, cx| {
                            this.copy_mcp_config(ConfigKind::Registered, cx);
                        }),
                        &theme,
                    )
                }))
                .child(config_card(
                    "headless",
                    i18n::tr("settings.mcp_headless_config"),
                    i18n::tr("settings.mcp_headless_config_description"),
                    headless_config,
                    i18n::tr("settings.mcp_copy_headless"),
                    cx.listener(|this, _, _, cx| {
                        this.copy_headless_mcp_config(cx);
                    }),
                    &theme,
                ))
                .child(
                    Button::new("settings-mcp-open-guide")
                        .label(i18n::tr("settings.mcp_open_guide"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_mcp_guide(cx);
                        })),
                )
                .child(Self::agent_skill_button());
        if configs_unavailable {
            content = content.child(
                div()
                    .id("settings-mcp-config-unavailable")
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(i18n::tr("settings.mcp_config_unavailable")),
            );
        }
        content.into_any_element()
    }
}

fn status_row(
    name: &'static str,
    label: SharedString,
    value: SharedString,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(format!("settings-mcp-status-{name}")))
        .debug_selector({
            let value = value.clone();
            move || format!("settings-mcp-{name}:{value}")
        })
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(label))
        .child(div().child(value))
}

fn config_card(
    name: &'static str,
    title: SharedString,
    description: SharedString,
    config: Option<String>,
    copy_label: SharedString,
    copy: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    theme: &Theme,
) -> AnyElement {
    let shell = theme.shell;
    let mono = Font {
        fallbacks: Some(theme.mono_font_fallbacks.clone()),
        ..gpui::font(theme.mono_font.clone())
    };
    let unavailable = config.is_none();
    div()
        .id(SharedString::from(format!("settings-mcp-config-{name}")))
        .p(px(shell.space_md))
        .border_1()
        .border_color(shell.border)
        .rounded(px(theme.corner_radius))
        .flex()
        .flex_col()
        .gap(px(shell.space_sm))
        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title))
        .child(
            div()
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.text_muted)
                .child(description),
        )
        .children(config.map(|config| {
            div()
                .id(SharedString::from(format!(
                    "settings-mcp-config-json-{name}"
                )))
                .debug_selector(move || format!("settings-mcp-config-{name}-json"))
                .font(mono)
                .text_size(px(shell.ui_font_size_small))
                .child(config)
        }))
        .child(
            Button::new(SharedString::from(format!("settings-mcp-copy-{name}")))
                .label(copy_label)
                .disabled(unavailable)
                .on_click(copy),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_and_headless_configs_escape_paths_and_keep_modes_separate() {
        let program = Path::new("/tmp/Pica \"测试\"/pica");
        let workspace = Path::new("/tmp/笔记 🙂/\"inbox\"");
        for (kind, flag) in [
            (ConfigKind::Live, "--live"),
            (ConfigKind::Registered, "--live"),
            (ConfigKind::Headless, "--headless"),
        ] {
            let encoded = stdio_config(program, workspace, kind, McpWriteMode::AutoApply)
                .expect("UTF-8 config");
            let value: serde_json::Value = serde_json::from_str(&encoded).expect("valid JSON");
            assert_eq!(value["command"], program.to_str().expect("UTF-8"));
            let args = value["args"].as_array().expect("args");
            assert_eq!(args[1], "--workspace");
            assert_eq!(args[2], workspace.to_str().expect("UTF-8"));
            assert!(args.iter().any(|arg| arg == flag));
            if matches!(kind, ConfigKind::Registered) {
                assert_eq!(value["env"]["PICA_MCP_CREDENTIAL"], "<credential>");
            } else {
                assert!(value.get("env").is_none());
            }
            match kind {
                ConfigKind::Live | ConfigKind::Registered => {
                    assert!(!args.iter().any(|arg| arg == "--mode"));
                }
                ConfigKind::Headless => {
                    assert!(
                        args.windows(2)
                            .any(|pair| pair[0] == "--mode" && pair[1] == "auto-apply")
                    );
                    assert!(!args.iter().any(|arg| arg == "--live"));
                }
            }
        }
    }
}
