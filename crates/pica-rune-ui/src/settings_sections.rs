//! Extended Settings sections (General, Editor, Files, Git, Export, Keybindings,
//! Plugins with Live MCP & Feishu config, and About with update check) plus
//! live section search and left-rail navigation for [`crate::settings`].

use std::rc::Rc;

use pica_export::RuntimeStatus;
use pica_settings::{
    AgentRole, AutoSaveMode, FileOpenGesture, FileOpenLocation, Language, MarkdownViewMode,
    McpWriteMode, PushCommand,
};
use pica_workbench::actions::rebindable_actions;
use pica_workbench::plugins::{OFFICIAL_PLUGINS, PluginCategory, ids as plugin_ids};
use rune::{
    Color, El, InputMode, Orientation, ShortcutError, TextEdit, Tx, col, el, row, text, text_input,
};
use rune_kit::ShortcutRecorder;

use crate::i18n::tr;
use crate::keybindings::rune_shortcut_to_chord;
use crate::settings::{
    ExportHealthState, FeishuProbeState, PanelLens, SettingsPanel, UpdateCheckState,
};
use crate::theme::{WorkbenchTheme, focus_color};

/// All ten Settings sections matching the GPUI workbench.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SettingsSection {
    /// Appearance (Light / Dark / System).
    Appearance,
    /// Document typography metrics and live preview.
    Typography,
    /// General preferences (interface language).
    General,
    /// Default Markdown view mode.
    Editor,
    /// File opening, autosave, and asset directory.
    Files,
    /// Git push command preferences.
    Git,
    /// Bundled Pandoc / Typst export runtime health.
    Export,
    /// Customizable action keybindings (`rune_kit::ShortcutRecorder`).
    Keybindings,
    /// All 17 official bundled plugins and plugin-specific settings.
    Plugins,
    /// App version and manual release update check.
    About,
}

impl SettingsSection {
    /// Display order (Appearance & Typography first so above-the-fold controls
    /// remain immediately reachable when viewing all sections).
    pub(crate) const ALL: [Self; 10] = [
        Self::Appearance,
        Self::Typography,
        Self::General,
        Self::Editor,
        Self::Files,
        Self::Git,
        Self::Export,
        Self::Keybindings,
        Self::Plugins,
        Self::About,
    ];

    /// Section title shown in the navigation rail and heading.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Typography => "Typography",
            Self::General => "General",
            Self::Editor => "Editor",
            Self::Files => "Files",
            Self::Git => "Git",
            Self::Export => "Export",
            Self::Keybindings => "Keybindings",
            Self::Plugins => "Plugins",
            Self::About => "About",
        }
    }

    /// Stable element key for the section navigation button.
    #[must_use]
    pub(crate) const fn nav_key(self) -> &'static str {
        match self {
            Self::Appearance => "settings-nav-appearance",
            Self::Typography => "settings-nav-typography",
            Self::General => "settings-nav-general",
            Self::Editor => "settings-nav-editor",
            Self::Files => "settings-nav-files",
            Self::Git => "settings-nav-git",
            Self::Export => "settings-nav-export",
            Self::Keybindings => "settings-nav-keybindings",
            Self::Plugins => "settings-nav-plugins",
            Self::About => "settings-nav-about",
        }
    }

    /// Searchable keywords (English + Chinese + domain terms) for live search.
    #[must_use]
    const fn keywords(self) -> &'static str {
        match self {
            Self::Appearance => "appearance theme dark light system 外观 主题 深色 浅色",
            Self::Typography => {
                "typography font size line height spacing letter 字体 字号 行高 段落 间距 排版"
            }
            Self::General => "general language locale english chinese 通用 语言 简体中文",
            Self::Editor => "editor markdown view live source wysiwyg 编辑器 视图 实时 源码",
            Self::Files => {
                "files open click preview autosave delay assets folder 文件 自动保存 延迟 资源目录"
            }
            Self::Git => "git push send-pack remote 推送 版本控制",
            Self::Export => "export pandoc typst pdf docx html runtime 导出 运行时 健康检查",
            Self::Keybindings => "keybindings shortcut hotkey rebind 快捷键 绑定",
            Self::Plugins => {
                "plugins extensions mcp feishu lark mermaid math pdf media git github publish 插件 扩展 飞书"
            }
            Self::About => "about version update release github 关于 版本 更新",
        }
    }

    /// Returns whether `query` matches this section (empty query matches all).
    #[must_use]
    pub(crate) fn matches_query(self, query: &str) -> bool {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return true;
        }
        if self.keywords().to_ascii_lowercase().contains(&needle) {
            return true;
        }
        match self {
            Self::Plugins => OFFICIAL_PLUGINS.iter().any(|plugin| {
                plugin.id.to_ascii_lowercase().contains(&needle)
                    || tr(plugin.title_key).to_ascii_lowercase().contains(&needle)
                    || tr(plugin.description_key)
                        .to_ascii_lowercase()
                        .contains(&needle)
            }),
            Self::Keybindings => rebindable_actions().iter().any(|action| {
                action.id.to_ascii_lowercase().contains(&needle)
                    || tr(action.title_key).to_ascii_lowercase().contains(&needle)
            }),
            _ => false,
        }
    }
}

/// Builds the left navigation rail (All + 10 sections).
pub(crate) fn navigation_rail<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let query = panel.search_query();
    let active = panel.active_section();
    let mut rail = col()
        .key("settings-nav-rail")
        .role("navigation")
        .label("Settings sections")
        .w(164.0)
        .h_full()
        .gap(2.0)
        .pr(12.0);

    let all_lens = Rc::clone(&lens);
    rail = rail.child(nav_item(
        "settings-nav-all",
        "All settings",
        active.is_none(),
        theme,
        move |host| all_lens(host).set_active_section(None),
    ));
    for section in SettingsSection::ALL {
        if !section.matches_query(query) {
            continue;
        }
        let sec_lens = Rc::clone(&lens);
        rail = rail.child(nav_item(
            section.nav_key(),
            section.label(),
            active == Some(section),
            theme,
            move |host| sec_lens(host).set_active_section(Some(section)),
        ));
    }
    rail
}

fn nav_item<S: 'static>(
    key: &'static str,
    label: &'static str,
    selected: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .checked(selected)
        .focusable(true)
        .w_full()
        .min_h(28.0)
        .px(10.0)
        .items_center()
        .radius(5.0)
        .fill(if selected {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .hover(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(move |host, _tx| on_press(host))
        .child(
            text(label)
                .font(theme.detail)
                .color(if selected { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
}

/// Builds the General section (Language selector).
pub(crate) fn general_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let current = panel.draft().general.language;
    let choices = [
        (Language::System, "settings-lang-system", "System"),
        (Language::English, "settings-lang-en", "English"),
        (
            Language::SimplifiedChinese,
            "settings-lang-zh-cn",
            "简体中文",
        ),
    ];
    let mut group = radio_group("settings-language-group", "Language");
    for (idx, (lang, key, label)) in choices.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        group = group.child(radio_chip(
            key,
            label,
            idx,
            choices.len(),
            current == lang,
            theme,
            move |host| {
                l(host).set_language(lang);
            },
        ));
    }
    section_block(
        "General",
        "Interface language. System follows your operating system locale.",
        theme,
    )
    .child(group)
}

/// Builds the Editor section (Default Markdown View).
pub(crate) fn editor_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let current = panel.draft().editor.default_markdown_view;
    let choices = [
        (MarkdownViewMode::Live, "settings-editor-live", "Live"),
        (MarkdownViewMode::Source, "settings-editor-source", "Source"),
    ];
    let mut group = radio_group("settings-editor-view-group", "Default Markdown view");
    for (idx, (mode, key, label)) in choices.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        group = group.child(radio_chip(
            key,
            label,
            idx,
            choices.len(),
            current == mode,
            theme,
            move |host| {
                l(host).set_default_markdown_view(mode);
            },
        ));
    }
    section_block(
        "Editor",
        "Initial projection mode when opening a new Markdown tab.",
        theme,
    )
    .child(group)
}

/// Builds the Files section (Open gesture, Open location, Auto-save, Asset directory).
pub(crate) fn files_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let files = &panel.draft().files;

    let gestures = [
        (FileOpenGesture::Preview, "settings-open-preview", "Preview"),
        (
            FileOpenGesture::SingleClick,
            "settings-open-single",
            "Single click",
        ),
        (
            FileOpenGesture::DoubleClick,
            "settings-open-double",
            "Double click",
        ),
    ];
    let mut gesture_group = radio_group("settings-gesture-group", "File open gesture");
    for (idx, (gesture, key, label)) in gestures.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        gesture_group = gesture_group.child(radio_chip(
            key,
            label,
            idx,
            gestures.len(),
            files.open_gesture == gesture,
            theme,
            move |host| {
                l(host).set_file_open_gesture(gesture);
            },
        ));
    }

    let locations = [
        (
            FileOpenLocation::CurrentWindow,
            "settings-open-current-win",
            "Current window",
        ),
        (
            FileOpenLocation::NewWindow,
            "settings-open-new-win",
            "New window",
        ),
    ];
    let mut location_group = radio_group("settings-location-group", "File open location");
    for (idx, (loc, key, label)) in locations.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        location_group = location_group.child(radio_chip(
            key,
            label,
            idx,
            locations.len(),
            files.open_location == loc,
            theme,
            move |host| {
                l(host).set_file_open_location(loc);
            },
        ));
    }

    let autosaves = [
        (AutoSaveMode::Off, "settings-autosave-off", "Off"),
        (
            AutoSaveMode::AfterDelay,
            "settings-autosave-delay",
            "After delay",
        ),
        (
            AutoSaveMode::OnFocusChange,
            "settings-autosave-focus",
            "On focus change",
        ),
    ];
    let mut autosave_group = radio_group("settings-autosave-group", "Auto-save mode");
    for (idx, (mode, key, label)) in autosaves.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        autosave_group = autosave_group.child(radio_chip(
            key,
            label,
            idx,
            autosaves.len(),
            files.auto_save == mode,
            theme,
            move |host| {
                l(host).set_auto_save_mode(mode);
            },
        ));
    }

    let delay_input = styled_input(
        "settings-autosave-delay-ms",
        "Auto-save delay (ms)",
        panel.auto_save_delay_text(),
        InputMode::Numeric,
        120.0,
        theme,
        {
            let l = Rc::clone(&lens);
            move |host| l(host).auto_save_delay_edit()
        },
        {
            let l = Rc::clone(&lens);
            move |host| {
                l(host).preview_draft();
            }
        },
    );

    let mut block = section_block(
        "Files",
        "File tree opening behavior, auto-save timing, and imported asset paths.",
        theme,
    )
    .child(labeled_row("Open gesture", gesture_group, theme))
    .child(labeled_row("Open location", location_group, theme))
    .child(labeled_row("Auto-save", autosave_group, theme))
    .child(labeled_row(
        "Auto-save delay (1000–60000 ms)",
        delay_input,
        theme,
    ));

    if panel.draft().plugins.enabled(plugin_ids::NOTE_MEDIA) {
        let asset_input = styled_input(
            "settings-asset-directory",
            "Asset directory",
            panel.asset_directory_text(),
            InputMode::Text,
            180.0,
            theme,
            {
                let l = Rc::clone(&lens);
                move |host| l(host).asset_directory_edit()
            },
            {
                let l = Rc::clone(&lens);
                move |host| {
                    l(host).preview_draft();
                }
            },
        );
        block = block.child(labeled_row("Asset directory", asset_input, theme));
    }
    block
}

/// Builds the Git section (push command selector).
pub(crate) fn git_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let current = panel.draft().git.push_command;
    let choices = [
        (PushCommand::Push, "settings-git-push", "git push"),
        (
            PushCommand::SendPack,
            "settings-git-send-pack",
            "git send-pack",
        ),
    ];
    let mut group = radio_group("settings-git-push-group", "Git push command");
    for (idx, (cmd, key, label)) in choices.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        group = group.child(radio_chip(
            key,
            label,
            idx,
            choices.len(),
            current == cmd,
            theme,
            move |host| {
                l(host).set_push_command(cmd);
            },
        ));
    }
    section_block(
        "Git",
        "Choose the command used when pushing branches or publishing sites.",
        theme,
    )
    .child(labeled_row("Push command", group, theme))
}

/// Builds the Export section (bundled Pandoc/Typst health check + recheck button).
pub(crate) fn export_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let (status_text, status_color) = match panel.export_health() {
        ExportHealthState::Unchecked => (
            "Bundled Pandoc & Typst runtime not verified yet.".to_owned(),
            theme.muted,
        ),
        ExportHealthState::Checking => (
            "Verifying bundled Pandoc & Typst runtime digests…".to_owned(),
            theme.info,
        ),
        ExportHealthState::Checked(RuntimeStatus::Ready(ready)) => (
            format!(
                "Ready · Pandoc {} · Typst {}",
                ready.pandoc().version,
                ready.typst().version
            ),
            theme.saved,
        ),
        ExportHealthState::Checked(status) => (
            format!(
                "Unavailable: {}",
                status.problem().unwrap_or("runtime verification failed")
            ),
            theme.error,
        ),
    };
    let recheck_lens = Rc::clone(&lens);
    let recheck = small_button(
        "settings-export-recheck",
        "Check runtime",
        theme,
        move |host, _tx| {
            recheck_lens(host).start_export_health_check();
        },
    );

    section_block(
        "Export",
        "Pica uses its bundled, checksum-verified Pandoc and Typst runtime.",
        theme,
    )
    .child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .child(
                text(status_text)
                    .key("settings-export-health-status")
                    .font(theme.detail)
                    .color(status_color)
                    .wrap()
                    .grow(1.0),
            )
            .child(recheck),
    )
}

/// Builds the Keybindings section using `rune_kit::ShortcutRecorder` for every
/// rebindable workbench action plus conflict confirmation and Reset All.
pub(crate) fn keybindings_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let kit = theme.kit();
    let query = panel.search_query().trim().to_ascii_lowercase();
    let mut block = section_block(
        "Keybindings",
        "Click any shortcut box to record a new chord. Escape cancels; Backspace clears.",
        theme,
    );

    if let Some((action_id, chord, conflict_id)) = panel.pending_keybinding_conflict() {
        let confirm_lens = Rc::clone(&lens);
        let cancel_lens = Rc::clone(&lens);
        let label = chord.label(panel.keybindings().platform());
        block = block.child(
            row()
                .key("settings-keybinding-conflict-banner")
                .w_full()
                .px(10.0)
                .py(8.0)
                .radius(6.0)
                .fill(theme.raised)
                .outline(1.0, 0.0, theme.warning)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(format!(
                        "{label} is already assigned to {conflict_id}. Reassign to {action_id}?"
                    ))
                    .font(theme.detail)
                    .color(theme.ink)
                    .wrap()
                    .grow(1.0),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(small_button(
                            "settings-keybinding-conflict-replace",
                            "Replace",
                            theme,
                            move |host, _tx| {
                                confirm_lens(host).confirm_keybinding_conflict();
                            },
                        ))
                        .child(small_button(
                            "settings-keybinding-conflict-cancel",
                            "Cancel",
                            theme,
                            move |host, _tx| {
                                cancel_lens(host).clear_keybinding_conflict();
                            },
                        )),
                ),
        );
    }

    for issue in panel.keybindings().file_issues() {
        block = block.child(
            text(format!("keybindings.toml: {issue:?}"))
                .font(theme.detail)
                .color(theme.warning)
                .wrap(),
        );
    }

    for action in rebindable_actions() {
        let title = tr(action.title_key);
        if !query.is_empty()
            && !SettingsSection::Keybindings
                .keywords()
                .to_ascii_lowercase()
                .contains(&query)
            && !action.id.to_ascii_lowercase().contains(&query)
            && !title.to_ascii_lowercase().contains(&query)
        {
            continue;
        }
        let action_id = action.id;
        let rec_state = panel.recorder_state(action_id);
        let rec_lens = Rc::clone(&lens);
        let change_lens = Rc::clone(&lens);
        let recorder = ShortcutRecorder::new(
            format!("settings-kb-rec-{action_id}"),
            &rec_state,
            move |host| rec_lens(host).recorder_state_mut(action_id),
        )
        .label(title.clone())
        .width(176.0)
        .on_change(move |host, shortcut, _tx| {
            let panel = change_lens(host);
            let platform = panel.keybindings().platform();
            match shortcut {
                None => {
                    panel
                        .unbind_action(action_id)
                        .map_err(|_| ShortcutError::PermissionDenied)?;
                    Ok(())
                }
                Some(sc) => {
                    let Some(chord) = rune_shortcut_to_chord(sc, platform) else {
                        return Err(ShortcutError::Unsupported);
                    };
                    panel.rebind_action(action_id, chord)
                }
            }
        })
        .build(&kit);

        let reset_lens = Rc::clone(&lens);
        let reset_btn = small_button(
            format!("settings-kb-reset-{action_id}"),
            "Reset",
            theme,
            move |host, _tx| {
                reset_lens(host).reset_action_binding(action_id);
            },
        );
        let unbind_lens = Rc::clone(&lens);
        let unbind_btn = small_button(
            format!("settings-kb-unbind-{action_id}"),
            "Clear",
            theme,
            move |host, _tx| {
                let _ = unbind_lens(host).unbind_action(action_id);
            },
        );

        block = block.child(
            row()
                .key(format!("settings-kb-row-{action_id}"))
                .w_full()
                .py(4.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .child(text(title).font(theme.detail).color(theme.ink))
                        .child(text(action_id).font(theme.detail).color(theme.muted)),
                )
                .child(
                    row()
                        .items_center()
                        .gap(6.0)
                        .child(recorder)
                        .child(unbind_btn)
                        .child(reset_btn),
                ),
        );
    }

    let reset_all_lens = Rc::clone(&lens);
    block.child(row().w_full().pt(6.0).child(small_button(
        "settings-kb-reset-all",
        "Reset all keybindings",
        theme,
        move |host, _tx| {
            reset_all_lens(host).reset_all_keybindings();
        },
    )))
}

/// Builds the Plugins section with all 17 bundled plugins in 5 categories plus
/// expandable configuration cards for Live MCP, Feishu, and Note Media.
pub(crate) fn plugins_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let query = panel.search_query().trim().to_ascii_lowercase();
    let mut block = section_block(
        "Plugins",
        "Enable or disable official Pica capabilities. Changes apply immediately on save.",
        theme,
    );

    for category in PluginCategory::ALL {
        let plugins: Vec<_> = OFFICIAL_PLUGINS
            .iter()
            .filter(|p| {
                p.category == category
                    && (query.is_empty()
                        || SettingsSection::Plugins
                            .keywords()
                            .to_ascii_lowercase()
                            .contains(&query)
                        || p.id.to_ascii_lowercase().contains(&query)
                        || tr(p.title_key).to_ascii_lowercase().contains(&query)
                        || tr(p.description_key).to_ascii_lowercase().contains(&query))
            })
            .collect();
        if plugins.is_empty() {
            continue;
        }
        block = block.child(
            text(tr(category.title_key()))
                .font(theme.ui)
                .color(theme.muted)
                .pt(6.0),
        );
        for plugin in plugins {
            let id = plugin.id;
            let plugin_name = tr(plugin.title_key);
            let plugin_desc = tr(plugin.description_key);
            let enabled = panel.draft().plugins.enabled(id);
            let toggle_lens = Rc::clone(&lens);
            let has_config = matches!(
                id,
                plugin_ids::LIVE_MCP | plugin_ids::FEISHU | plugin_ids::NOTE_MEDIA
            );
            let expanded = panel.expanded_plugin() == Some(id);

            let mut right = row().items_center().gap(6.0);
            if has_config && enabled {
                let expand_lens = Rc::clone(&lens);
                right = right.child(small_button(
                    format!("settings-plugin-cfg-{id}"),
                    if expanded { "Hide" } else { "Configure" },
                    theme,
                    move |host, _tx| {
                        expand_lens(host).toggle_expanded_plugin(id);
                    },
                ));
            }
            right = right.child(
                row()
                    .key(format!("settings-plugin-toggle-{id}"))
                    .role("switch")
                    .label(plugin_name.clone())
                    .checked(enabled)
                    .focusable(true)
                    .min_h(26.0)
                    .px(10.0)
                    .center()
                    .radius(4.0)
                    .fill(if enabled {
                        theme.active_tab
                    } else {
                        theme.paper
                    })
                    .outline(1.0, 0.0, if enabled { theme.accent } else { theme.rule })
                    .hover(theme.hover)
                    .focus_ring(1.5, 1.0, focus_color(theme))
                    .on_press_tx(move |host, _tx| {
                        toggle_lens(host).set_plugin_enabled(id, !enabled);
                    })
                    .child(
                        text(if enabled { "Enabled" } else { "Disabled" })
                            .font(theme.detail)
                            .color(if enabled { theme.accent } else { theme.muted })
                            .a11y_hidden(),
                    ),
            );

            let mut card = col()
                .key(format!("settings-plugin-card-{id}"))
                .w_full()
                .px(10.0)
                .py(8.0)
                .gap(8.0)
                .radius(6.0)
                .fill(theme.paper)
                .outline(1.0, 0.0, theme.rule)
                .child(
                    row()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .child(
                            col()
                                .grow(1.0)
                                .min_w(0.0)
                                .gap(2.0)
                                .child(text(plugin_name).font(theme.detail).color(theme.ink))
                                .child(
                                    text(plugin_desc)
                                        .font(theme.detail)
                                        .color(theme.muted)
                                        .wrap(),
                                ),
                        )
                        .child(right),
                );

            if expanded && enabled {
                match id {
                    plugin_ids::LIVE_MCP => {
                        card = card.child(live_mcp_config_card(panel, theme, Rc::clone(&lens)));
                    }
                    plugin_ids::FEISHU => {
                        card = card.child(feishu_config_card(panel, theme, Rc::clone(&lens)));
                    }
                    plugin_ids::NOTE_MEDIA => {
                        card = card.child(
                            text(format!(
                                "Assets are stored under “{}” (editable in Files).",
                                panel.draft().files.asset_directory
                            ))
                            .font(theme.detail)
                            .color(theme.muted)
                            .wrap(),
                        );
                    }
                    _ => {}
                }
            }
            block = block.child(card);
        }
    }
    block
}

fn live_mcp_config_card<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let mcp = &panel.draft().mcp;
    let modes = [
        (McpWriteMode::ReadOnly, "settings-mcp-ro", "Read only"),
        (
            McpWriteMode::ReviewRequired,
            "settings-mcp-review",
            "Review required",
        ),
        (McpWriteMode::AutoApply, "settings-mcp-auto", "Auto apply"),
    ];
    let mut mode_group = radio_group("settings-mcp-write-mode", "MCP write mode");
    for (idx, (mode, key, label)) in modes.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        mode_group = mode_group.child(radio_chip(
            key,
            label,
            idx,
            modes.len(),
            mcp.write_mode == mode,
            theme,
            move |host| {
                l(host).set_mcp_write_mode(mode);
            },
        ));
    }

    let review_lens = Rc::clone(&lens);
    let allow_review = mcp.allow_agent_review;
    let review_toggle = small_button(
        "settings-mcp-allow-agent-review",
        if allow_review {
            "Agent review: Allowed"
        } else {
            "Agent review: Disabled"
        },
        theme,
        move |host, _tx| {
            review_lens(host).set_mcp_allow_agent_review(!allow_review);
        },
    );

    let author_lens = Rc::clone(&lens);
    let reviewer_lens = Rc::clone(&lens);
    let mut card = col()
        .w_full()
        .pt(6.0)
        .gap(8.0)
        .child(el().w_full().h(1.0).fill(theme.rule))
        .child(labeled_row("Write policy", mode_group, theme))
        .child(
            row()
                .gap(8.0)
                .items_center()
                .child(review_toggle)
                .child(small_button(
                    "settings-mcp-issue-author",
                    "Issue Author token",
                    theme,
                    move |host, _tx| {
                        author_lens(host).issue_mcp_credential(AgentRole::Author);
                    },
                ))
                .child(small_button(
                    "settings-mcp-issue-reviewer",
                    "Issue Reviewer token",
                    theme,
                    move |host, _tx| {
                        reviewer_lens(host).issue_mcp_credential(AgentRole::Reviewer);
                    },
                )),
        );

    if let Some((secret, role)) = panel.issued_mcp_secret() {
        let copy_secret = secret.to_owned();
        let dismiss_lens = Rc::clone(&lens);
        card = card.child(
            row()
                .key("settings-mcp-issued-secret")
                .w_full()
                .px(8.0)
                .py(6.0)
                .radius(4.0)
                .fill(theme.raised)
                .outline(1.0, 0.0, theme.accent)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(format!("New {role:?} token (shown once): {secret}"))
                        .font(theme.detail)
                        .color(theme.ink)
                        .wrap()
                        .grow(1.0),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(small_button(
                            "settings-mcp-copy-secret",
                            "Copy",
                            theme,
                            move |_host: &mut S, tx| {
                                tx.copy(copy_secret.clone());
                            },
                        ))
                        .child(small_button(
                            "settings-mcp-dismiss-secret",
                            "Dismiss",
                            theme,
                            move |host, _tx| {
                                dismiss_lens(host).clear_issued_mcp_secret();
                            },
                        )),
                ),
        );
    }

    for agent in mcp.credentials.agents() {
        let principal = agent.principal().to_owned();
        let role = agent.role();
        let rot_principal = principal.clone();
        let rev_principal = principal.clone();
        let rot_lens = Rc::clone(&lens);
        let rev_lens = Rc::clone(&lens);
        card = card.child(
            row()
                .key(format!("settings-mcp-agent-{}", agent.fingerprint()))
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(format!("{} · {role:?}", agent.fingerprint()))
                        .font(theme.detail)
                        .color(theme.ink),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(small_button(
                            format!("settings-mcp-rotate-{}", agent.fingerprint()),
                            "Rotate",
                            theme,
                            move |host, _tx| {
                                rot_lens(host).rotate_mcp_credential(&rot_principal, role);
                            },
                        ))
                        .child(small_button(
                            format!("settings-mcp-revoke-{}", agent.fingerprint()),
                            "Revoke",
                            theme,
                            move |host, _tx| {
                                rev_lens(host).revoke_mcp_credential(&rev_principal);
                            },
                        )),
                ),
        );
    }
    card
}

fn feishu_config_card<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let cli_input = styled_input(
        "settings-feishu-cli-path",
        "Feishu lark-cli executable path (empty for PATH)",
        panel.feishu_cli_path_text(),
        InputMode::Text,
        240.0,
        theme,
        {
            let l = Rc::clone(&lens);
            move |host| l(host).feishu_cli_path_edit()
        },
        {
            let l = Rc::clone(&lens);
            move |host| {
                l(host).preview_draft();
            }
        },
    );
    let probe_lens = Rc::clone(&lens);
    let (probe_msg, probe_color) = match panel.feishu_probe() {
        FeishuProbeState::Idle => ("Ready to test lark-cli executable.".to_owned(), theme.muted),
        FeishuProbeState::Checking => ("Checking lark-cli version…".to_owned(), theme.info),
        FeishuProbeState::Done(Ok(version)) => {
            (format!("Connected · lark-cli {version}"), theme.saved)
        }
        FeishuProbeState::Done(Err(err)) => (err.clone(), theme.error),
    };
    col()
        .w_full()
        .pt(6.0)
        .gap(8.0)
        .child(el().w_full().h(1.0).fill(theme.rule))
        .child(labeled_row("lark-cli path", cli_input, theme))
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(probe_msg)
                        .key("settings-feishu-probe-status")
                        .font(theme.detail)
                        .color(probe_color)
                        .wrap()
                        .grow(1.0),
                )
                .child(small_button(
                    "settings-feishu-probe",
                    "Test connection",
                    theme,
                    move |host, _tx| {
                        probe_lens(host).start_feishu_probe();
                    },
                )),
        )
}

/// Builds the About section (version + manual `pica-release` update check).
pub(crate) fn about_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let check_lens = Rc::clone(&lens);
    let mut actions = row().gap(8.0).items_center().child(small_button(
        "settings-about-check-updates",
        "Check for updates",
        theme,
        move |host, _tx| {
            check_lens(host).start_update_check();
        },
    ));
    let (status_text, status_color) = match panel.update_check() {
        UpdateCheckState::Idle => (
            format!("Pica v{} (Rune desktop host)", env!("CARGO_PKG_VERSION")),
            theme.muted,
        ),
        UpdateCheckState::Checking => ("Checking GitHub Releases…".to_owned(), theme.info),
        UpdateCheckState::Done(Ok(check)) => {
            if check.is_update_available() {
                let url = check.release_url.clone();
                actions = actions.child(small_button(
                    "settings-about-open-release",
                    "Open release page",
                    theme,
                    move |_host: &mut S, tx| {
                        let _ = tx.open_url(&url);
                    },
                ));
                (
                    format!(
                        "Update available: v{} (current v{})",
                        check.latest, check.current
                    ),
                    theme.accent,
                )
            } else {
                (format!("Up to date (v{})", check.current), theme.saved)
            }
        }
        UpdateCheckState::Done(Err(err)) => (err.clone(), theme.error),
    };

    section_block(
        "About Pica",
        "Version information and manual release check (never runs automatically).",
        theme,
    )
    .child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(12.0)
            .child(
                text(status_text)
                    .key("settings-about-status")
                    .font(theme.detail)
                    .color(status_color)
                    .wrap()
                    .grow(1.0),
            )
            .child(actions),
    )
}

fn section_block(title: &'static str, description: &'static str, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(el().w_full().h(1.0).fill(theme.rule))
        .child(text(title).font(theme.ui).color(theme.ink))
        .child(
            text(description)
                .font(theme.detail)
                .color(theme.muted)
                .wrap(),
        )
}

fn radio_group(key: &'static str, label: &'static str) -> El {
    row()
        .key(key)
        .role("radiogroup")
        .label(label)
        .orientation(Orientation::Horizontal)
        .focus_group()
        .gap(4.0)
}

#[allow(clippy::too_many_arguments)]
fn radio_chip<S: 'static>(
    key: &'static str,
    label: &'static str,
    index: usize,
    count: usize,
    selected: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    row()
        .key(key)
        .role("radio")
        .label(label)
        .checked(selected)
        .focus_selected(selected)
        .position_in_set(index + 1, count)
        .focusable(true)
        .min_h(28.0)
        .px(10.0)
        .center()
        .radius(4.0)
        .fill(if selected {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .hover(theme.hover)
        .press(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .press_on_return()
        .on_press_tx(move |host, _tx| on_press(host))
        .child(
            text(label)
                .font(theme.detail)
                .color(if selected { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
}

fn labeled_row(label: &'static str, control: El, theme: WorkbenchTheme) -> El {
    row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(text(label).font(theme.detail).color(theme.ink))
        .child(control)
}

#[allow(clippy::too_many_arguments)]
fn styled_input<S: 'static>(
    key: &'static str,
    label: &'static str,
    edit: &TextEdit,
    mode: InputMode,
    width: f32,
    theme: WorkbenchTheme,
    on_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
    on_change: impl Fn(&mut S) + 'static,
) -> El {
    text_input(edit, theme.ui)
        .key(key)
        .role("textbox")
        .label(label)
        .single_line()
        .input_mode(mode)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w(width)
        .h(30.0)
        .px(8.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .radius(4.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(on_edit)
        .on_input_change(move |host, _tx| on_change(host))
}

fn small_button<S: 'static>(
    key: impl Into<String>,
    label: &'static str,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .min_h(26.0)
        .px(10.0)
        .center()
        .radius(4.0)
        .fill(theme.active_tab)
        .hover(theme.hover)
        .press(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press_tx(on_press)
        .child(
            text(label)
                .font(theme.detail)
                .color(theme.ink)
                .a11y_hidden(),
        )
}
