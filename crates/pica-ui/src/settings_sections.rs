//! Extended Settings sections (General, Editor, Files, Git, Export, Keybindings,
//! Plugins with Feishu & Note Media config, and About with update check) plus
//! live section search and left-rail navigation for [`crate::settings`].
//!
//! 100% localized via `crate::i18n::{tr, text}` so English and Simplified Chinese
//! render cleanly with zero hardcoded UI prose.

use std::rc::Rc;

use pica_export::RuntimeStatus;
use pica_settings::{
    AutoSaveMode, FileOpenGesture, FileOpenLocation, Language, LaunchBehavior, MarkdownViewMode,
};
use pica_workbench::actions::rebindable_actions;
use pica_workbench::plugin_host::{PluginHealthSeverity, PluginRuntimeStatus};
use pica_workbench::plugin_packs::PackSource;
use pica_workbench::plugins::{OFFICIAL_PLUGINS, PluginCategory, ids as plugin_ids};
use rune::{
    Color, El, InputMode, Orientation, ScrollSpec, ShortcutError, TextEdit, TextStyle, Tx, col, el,
    row, text, text_input,
};
use rune_kit::{Button, ButtonVariant, ControlSize, ShortcutRecorder};

use crate::i18n::{text as tr_text, tr};
use crate::keybindings::rune_shortcut_to_chord;
use crate::settings::{
    ExportHealthState, FeishuProbeState, PanelLens, SettingsPanel, UpdateCheckState,
};
use crate::theme::{WorkbenchTheme, focus_color};

/// All Settings sections (core sections + plugin-contributed sections such as Backup & Sync).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SettingsSection {
    /// Appearance (Light / Dark / System).
    Appearance,
    /// Document typography metrics and live preview.
    Typography,
    /// User-defined custom syntax rules, conflict checker, and block layout attributes.
    CustomSyntax,
    /// General preferences (interface language).
    General,
    /// Default Markdown view mode.
    Editor,
    /// File opening, autosave, and asset directory.
    Files,
    /// Content-addressed automatic backup & sync (contributed when `backup_sync` plugin is enabled).
    Backup,
    /// Bundled Pandoc / Typst export runtime health and publish status.
    Export,
    /// Configurable AI Markdown publish templates and writing prompts.
    AiPrompts,
    /// Customizable action keybindings (`rune_kit::ShortcutRecorder`).
    Keybindings,
    /// Official bundled plugins and plugin-specific settings.
    Plugins,
    /// Usage duration, daily frequency, corpus volume, media, and workspace size insights.
    Statistics,
    /// App version, control-plane status, and manual release update check.
    About,
}

impl SettingsSection {
    /// Display order (Appearance & Typography first so above-the-fold controls
    /// remain immediately reachable when viewing all sections).
    pub(crate) const ALL: [Self; 13] = [
        Self::Appearance,
        Self::Typography,
        Self::CustomSyntax,
        Self::General,
        Self::Editor,
        Self::Files,
        Self::Backup,
        Self::Export,
        Self::AiPrompts,
        Self::Keybindings,
        Self::Plugins,
        Self::Statistics,
        Self::About,
    ];

    /// Dynamic visibility gate so official plugins contribute their own Settings
    /// section only while enabled.
    #[must_use]
    pub(crate) fn is_visible_for(self, plugins: &pica_settings::PluginSettings) -> bool {
        match self {
            Self::Backup => plugins.enabled(plugin_ids::BACKUP_SYNC),
            _ => true,
        }
    }

    /// Localized section title shown in the navigation rail and heading.
    #[must_use]
    pub(crate) fn label(self) -> String {
        tr(match self {
            Self::Appearance => "settings.section_appearance",
            Self::Typography => "settings.section_typography",
            Self::CustomSyntax => "settings.section_custom_syntax",
            Self::General => "settings.section_general",
            Self::Editor => "settings.section_editor",
            Self::Files => "settings.section_files",
            Self::Backup => "settings.section_backup",
            Self::Export => "settings.section_export",
            Self::AiPrompts => "settings.section_ai_prompts",
            Self::Keybindings => "keybindings.section_title",
            Self::Plugins => "settings.section_plugins",
            Self::Statistics => "stats.nav_label",
            Self::About => "settings.section_about",
        })
    }

    /// Stable element key for the section navigation button.
    #[must_use]
    pub(crate) const fn nav_key(self) -> &'static str {
        match self {
            Self::Appearance => "settings-nav-appearance",
            Self::Typography => "settings-nav-typography",
            Self::CustomSyntax => "settings-nav-custom-syntax",
            Self::General => "settings-nav-general",
            Self::Editor => "settings-nav-editor",
            Self::Files => "settings-nav-files",
            Self::Backup => "settings-nav-backup",
            Self::Export => "settings-nav-export",
            Self::AiPrompts => "settings-nav-ai-prompts",
            Self::Keybindings => "settings-nav-keybindings",
            Self::Plugins => "settings-nav-plugins",
            Self::Statistics => "settings-nav-statistics",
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
            Self::CustomSyntax => {
                "custom syntax rules inline block delimiter regex conflict checker fold card columns export 自定义语法 规则 冲突检查 折叠 卡片 多栏 排版块"
            }
            Self::General => {
                "general language locale english chinese launch startup launcher quick note inbox tray menu bar 通用 语言 简体中文 启动 启动台 随手记 收件箱 菜单栏 托盘"
            }
            Self::Editor => "editor markdown view live source wysiwyg 编辑器 视图 实时 源码",
            Self::Files => {
                "files open click preview autosave delay assets folder 文件 自动保存 延迟 资源目录"
            }
            Self::Backup => {
                "backup sync auto snapshot s3 webdav local encryption 备份 同步 自动备份 快照 加密"
            }
            Self::Export => {
                "export publish pandoc typst pdf docx html runtime 导出 发布 网页 运行时 健康检查"
            }
            Self::AiPrompts => {
                "ai prompt template artifact publish markdown daily brief research paper meeting 提示词 模板 发布 日报 调研 论文 纪要"
            }
            Self::Keybindings => "keybindings shortcut hotkey rebind 快捷键 绑定",
            Self::Plugins => {
                "plugins extensions feishu lark mermaid math pdf media github publish review pack toml sandbox layer 插件 扩展 飞书 审阅 沙箱 配置包"
            }
            Self::Statistics => {
                "statistics stats usage words lines reading time frequency media images videos audio pdf size workspace repository 统计 字数 行数 阅读时间 使用时长 频率 媒体 图片 视频 音频 仓库大小 工作区大小"
            }
            Self::About => "about version update release github cli skill 关于 版本 更新 命令行",
        }
    }

    /// Returns whether `query` matches this section (empty query matches all).
    #[must_use]
    pub(crate) fn matches_query(self, query: &str) -> bool {
        let needle = query.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return true;
        }
        if self.keywords().to_ascii_lowercase().contains(&needle)
            || self.label().to_ascii_lowercase().contains(&needle)
        {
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
        .label(tr("settings.title"))
        .w(164.0)
        .h_full()
        .gap(2.0)
        .pr(12.0);

    let all_lens = Rc::clone(&lens);
    rail = rail.child(nav_item(
        "settings-nav-all",
        tr("settings.all_sections"),
        active.is_none(),
        theme,
        move |host| all_lens(host).set_active_section(None),
    ));
    let plugins = &panel.draft().plugins;
    for section in SettingsSection::ALL {
        if !section.is_visible_for(plugins) || !section.matches_query(query) {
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
    label: String,
    selected: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    row()
        .key(key)
        .role("button")
        .label(label.clone())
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

/// Builds the General section (Language, Launch Behavior, Quick Note Inbox, Menu Bar Icon).
pub(crate) fn general_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let current = panel.draft().general.language;
    let choices = [
        (
            Language::System,
            "settings-lang-system",
            tr("settings.language_system"),
        ),
        (
            Language::English,
            "settings-lang-en",
            tr("settings.language_english"),
        ),
        (
            Language::SimplifiedChinese,
            "settings-lang-zh-cn",
            tr("settings.language_chinese"),
        ),
    ];
    let mut lang_group = radio_group("settings-language-group", tr("settings.language"));
    for (idx, (lang, key, label)) in choices.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        lang_group = lang_group.child(radio_chip(
            key,
            label,
            idx,
            3,
            current == lang,
            theme,
            move |host| {
                l(host).set_language(lang);
            },
        ));
    }

    let current_launch = panel.draft().general.launch_behavior;
    let launch_choices = [
        (
            LaunchBehavior::Launcher,
            "settings-launch-launcher",
            tr("settings.launch_launcher"),
        ),
        (
            LaunchBehavior::ResumeLast,
            "settings-launch-resume",
            tr("settings.launch_resume_last"),
        ),
        (
            LaunchBehavior::QuickNote,
            "settings-launch-quick-note",
            tr("settings.launch_quick_note"),
        ),
    ];
    let mut launch_group = radio_group("settings-launch-group", tr("settings.launch_behavior"));
    for (idx, (behavior, key, label)) in launch_choices.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        launch_group = launch_group.child(radio_chip(
            key,
            label,
            idx,
            3,
            current_launch == behavior,
            theme,
            move |host| {
                l(host).set_launch_behavior(behavior);
            },
        ));
    }

    let inbox_edit_lens = Rc::clone(&lens);
    let inbox_change_lens = Rc::clone(&lens);
    let inbox_browse_lens = Rc::clone(&lens);
    let inbox_input = styled_input(
        "settings-inbox-directory",
        tr("settings.inbox_directory"),
        panel.inbox_directory_text(),
        InputMode::Text,
        240.0,
        theme,
        move |host| inbox_edit_lens(host).inbox_directory_edit(),
        move |host| {
            inbox_change_lens(host).preview_draft();
        },
    )
    .placeholder(tr("settings.inbox_directory_placeholder"), theme.muted);
    let inbox_browse = small_button(
        "settings-inbox-browse",
        tr("export.choose"),
        theme,
        move |_host: &mut S, tx| {
            let l = Rc::clone(&inbox_browse_lens);
            let options = rune::FileDialogOptions {
                title: tr("settings.inbox_directory"),
                ..rune::FileDialogOptions::default()
            };
            tx.open_folder(options, move |host: &mut S, res, _tx| {
                if let Ok(Some(folder)) = res {
                    l(host).set_inbox_directory(Some(folder.display().to_string()));
                }
            });
        },
    );

    let show_tray = panel.draft().general.show_tray_icon;
    let tray_lens = Rc::clone(&lens);
    let tray_toggle = crate::theme::pica_switch(
        show_tray,
        tr("settings.show_tray_icon"),
        false,
        false,
        theme,
        move |host| {
            tray_lens(host).set_show_tray_icon(!show_tray);
        },
    )
    .key("settings-show-tray-icon");

    section_block(
        tr("settings.section_general"),
        tr("settings.language_description"),
        theme,
    )
    .child(lang_group)
    .child(
        col()
            .w_full()
            .pt(8.0)
            .gap(6.0)
            .child(
                text(tr("settings.launch_behavior"))
                    .font(theme.detail)
                    .color(theme.ink),
            )
            .child(
                text(tr("settings.launch_behavior_description"))
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            )
            .child(launch_group),
    )
    .child(
        col()
            .w_full()
            .pt(8.0)
            .gap(6.0)
            .child(
                text(tr("settings.inbox_directory"))
                    .font(theme.detail)
                    .color(theme.ink),
            )
            .child(
                text(tr("settings.inbox_directory_description"))
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap_anywhere(),
            )
            .child(
                row()
                    .w_full()
                    .items_center()
                    .gap(8.0)
                    .child(inbox_input)
                    .child(inbox_browse),
            ),
    )
    .child(
        row()
            .w_full()
            .pt(8.0)
            .items_center()
            .justify_between()
            .gap(12.0)
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(tr("settings.show_tray_icon"))
                            .font(theme.detail)
                            .color(theme.ink),
                    )
                    .child(
                        text(tr("settings.show_tray_icon_description"))
                            .font(theme.detail)
                            .color(theme.muted)
                            .wrap_anywhere(),
                    ),
            )
            .child(tray_toggle),
    )
}

/// Builds the Editor section (Default Markdown View).
pub(crate) fn editor_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let current = panel.draft().editor.default_markdown_view;
    let choices = [
        (
            MarkdownViewMode::Live,
            "settings-editor-live",
            tr("settings.markdown_view_live"),
        ),
        (
            MarkdownViewMode::Source,
            "settings-editor-source",
            tr("settings.markdown_view_source"),
        ),
        (
            MarkdownViewMode::Reading,
            "settings-editor-reading",
            tr("settings.markdown_view_reading"),
        ),
    ];
    let mut group = radio_group(
        "settings-editor-view-group",
        tr("settings.default_markdown_view"),
    );
    for (idx, (mode, key, label)) in choices.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        group = group.child(radio_chip(
            key,
            label,
            idx,
            3,
            current == mode,
            theme,
            move |host| {
                l(host).set_default_markdown_view(mode);
            },
        ));
    }
    section_block(
        tr("settings.section_editor"),
        tr("settings.default_markdown_view_description"),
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
        (
            FileOpenGesture::Preview,
            "settings-open-preview",
            tr("settings.file_click_preview"),
        ),
        (
            FileOpenGesture::SingleClick,
            "settings-open-single",
            tr("settings.file_single_click"),
        ),
        (
            FileOpenGesture::DoubleClick,
            "settings-open-double",
            tr("settings.file_double_click"),
        ),
    ];
    let mut gesture_group = radio_group("settings-gesture-group", tr("settings.file_open_gesture"));
    for (idx, (gesture, key, label)) in gestures.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        gesture_group = gesture_group.child(radio_chip(
            key,
            label,
            idx,
            3,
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
            tr("settings.file_open_current_window"),
        ),
        (
            FileOpenLocation::NewWindow,
            "settings-open-new-win",
            tr("settings.file_open_new_window"),
        ),
    ];
    let mut location_group =
        radio_group("settings-location-group", tr("settings.file_open_location"));
    for (idx, (loc, key, label)) in locations.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        location_group = location_group.child(radio_chip(
            key,
            label,
            idx,
            2,
            files.open_location == loc,
            theme,
            move |host| {
                l(host).set_file_open_location(loc);
            },
        ));
    }

    let autosaves = [
        (
            AutoSaveMode::Off,
            "settings-autosave-off",
            tr("settings.auto_save_off"),
        ),
        (
            AutoSaveMode::AfterDelay,
            "settings-autosave-delay",
            tr("settings.auto_save_after_delay"),
        ),
        (
            AutoSaveMode::OnFocusChange,
            "settings-autosave-focus",
            tr("settings.auto_save_on_focus_change"),
        ),
    ];
    let mut autosave_group = radio_group("settings-autosave-group", tr("settings.auto_save"));
    for (idx, (mode, key, label)) in autosaves.into_iter().enumerate() {
        let l = Rc::clone(&lens);
        autosave_group = autosave_group.child(radio_chip(
            key,
            label,
            idx,
            3,
            files.auto_save == mode,
            theme,
            move |host| {
                l(host).set_auto_save_mode(mode);
            },
        ));
    }

    let delay_input = styled_input(
        "settings-autosave-delay-ms",
        tr("settings.auto_save_delay"),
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

    section_block(
        tr("settings.section_files"),
        tr("settings.section_files_description"),
        theme,
    )
    .child(labeled_row(
        tr("settings.file_open_gesture"),
        gesture_group,
        theme,
    ))
    .child(labeled_row(
        tr("settings.file_open_location"),
        location_group,
        theme,
    ))
    .child(labeled_row(tr("settings.auto_save"), autosave_group, theme))
    .child(labeled_row(
        tr("settings.auto_save_delay_range"),
        delay_input,
        theme,
    ))
}

/// Builds the Export section (bundled Pandoc/Typst health check + last publish status).
pub(crate) fn export_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let (status_text, status_color) = match panel.export_health() {
        ExportHealthState::Unchecked => (tr("settings.export_runtime_unchecked"), theme.muted),
        ExportHealthState::Checking => (tr("settings.export_runtime_checking"), theme.info),
        ExportHealthState::Checked(RuntimeStatus::Ready(ready)) => (
            tr_text(
                "settings.export_runtime_ready",
                &[
                    ("pandoc".to_owned(), ready.pandoc().version.clone()),
                    ("typst".to_owned(), ready.typst().version.clone()),
                ],
                &format!(
                    "Ready · Pandoc {} · Typst {}",
                    ready.pandoc().version,
                    ready.typst().version
                ),
            ),
            theme.saved,
        ),
        ExportHealthState::Checked(status) => {
            let detail = status.problem().unwrap_or("runtime verification failed");
            (
                tr_text(
                    "settings.export_runtime_unavailable",
                    &[("detail".to_owned(), detail.to_owned())],
                    &format!("Unavailable: {detail}"),
                ),
                theme.error,
            )
        }
    };
    let recheck_lens = Rc::clone(&lens);
    let recheck = small_button(
        "settings-export-recheck",
        tr("settings.export_recheck"),
        theme,
        move |host, _tx| {
            recheck_lens(host).start_export_health_check();
        },
    );

    let publish_note = match panel.last_publish_summary() {
        Some(summary) => tr_text(
            "settings.last_publish_record",
            &[("summary".to_owned(), summary.to_owned())],
            &format!("Last publish: {summary}"),
        ),
        None => tr("settings.no_publish_record"),
    };

    section_block(
        tr("settings.section_export"),
        tr("settings.section_export_description"),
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
                    .wrap_anywhere()
                    .grow(1.0),
            )
            .child(recheck),
    )
    .child(
        text(publish_note)
            .key("settings-export-last-publish")
            .font(theme.detail)
            .color(theme.muted)
            .wrap_anywhere(),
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
        tr("keybindings.section_title"),
        tr("settings.kb_hint"),
        theme,
    );

    if let Some((_action_id, chord, conflict_id)) = panel.pending_keybinding_conflict() {
        let confirm_lens = Rc::clone(&lens);
        let cancel_lens = Rc::clone(&lens);
        let label = chord.label(panel.keybindings().platform());
        let conflict_msg = tr_text(
            "keybindings.conflict_action",
            &[
                ("chord".to_owned(), label),
                ("names".to_owned(), conflict_id.to_owned()),
            ],
            "Shortcut conflict",
        );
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
                    text(conflict_msg)
                        .font(theme.detail)
                        .color(theme.ink)
                        .wrap_anywhere()
                        .grow(1.0),
                )
                .child(
                    row()
                        .gap(6.0)
                        .child(small_button(
                            "settings-keybinding-conflict-replace",
                            tr("keybindings.replace"),
                            theme,
                            move |host, _tx| {
                                confirm_lens(host).confirm_keybinding_conflict();
                            },
                        ))
                        .child(small_button(
                            "settings-keybinding-conflict-cancel",
                            tr("keybindings.cancel"),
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
                .wrap_anywhere(),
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
            tr("settings.reset"),
            theme,
            move |host, _tx| {
                reset_lens(host).reset_action_binding(action_id);
            },
        );
        let unbind_lens = Rc::clone(&lens);
        let unbind_btn = small_button(
            format!("settings-kb-unbind-{action_id}"),
            tr("settings.kb_clear"),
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
        tr("keybindings.reset_all"),
        theme,
        move |host, _tx| {
            reset_all_lens(host).reset_all_keybindings();
        },
    )))
}

/// Builds the Plugins section with bundled plugins in 5 categories plus
/// expandable configuration cards for Feishu and Note Media.
/// (MCP UI entry points are intentionally omitted in favor of the local `pica` CLI control plane.)
pub(crate) fn plugins_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let query = panel.search_query().trim().to_ascii_lowercase();
    let mut block = section_block(
        tr("settings.section_plugins"),
        tr("settings.section_plugins_description"),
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
            let has_config = matches!(id, plugin_ids::FEISHU | plugin_ids::NOTE_MEDIA);
            let expanded = panel.expanded_plugin() == Some(id);

            let mut right = row().items_center().gap(6.0);
            if id == plugin_ids::BACKUP_SYNC && enabled {
                let open_backup_lens = Rc::clone(&lens);
                right = right.child(small_button(
                    "settings-plugin-open-backup".to_owned(),
                    tr("settings.plugin_open_backup_settings"),
                    theme,
                    move |host, _tx| {
                        open_backup_lens(host).set_active_section(Some(SettingsSection::Backup));
                    },
                ));
            }
            if has_config && enabled {
                let expand_lens = Rc::clone(&lens);
                right = right.child(small_button(
                    format!("settings-plugin-cfg-{id}"),
                    if expanded {
                        tr("settings.plugin_hide_settings")
                    } else {
                        tr("settings.plugin_show_settings")
                    },
                    theme,
                    move |host, _tx| {
                        expand_lens(host).toggle_expanded_plugin(id);
                    },
                ));
            }
            right = right.child(
                crate::theme::pica_switch(
                    enabled,
                    plugin_name.clone(),
                    false,
                    false,
                    theme,
                    move |host| {
                        toggle_lens(host).set_plugin_enabled(id, !enabled);
                    },
                )
                .key(format!("settings-plugin-toggle-{id}")),
            );

            let mut card = col()
                .key(format!("settings-plugin-card-{id}"))
                .w_full()
                .max_w(720.0)
                .px(14.0)
                .py(11.0)
                .gap(8.0)
                .radius(8.0)
                .fill(theme.paper)
                .border(1.0, theme.rule)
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
                                        .wrap_anywhere(),
                                ),
                        )
                        .child(right),
                );

            if expanded && enabled {
                match id {
                    plugin_ids::FEISHU => {
                        card = card.child(feishu_config_card(panel, theme, Rc::clone(&lens)));
                    }
                    plugin_ids::NOTE_MEDIA => {
                        let hint = tr_text(
                            "settings.note_media_assets_hint",
                            &[(
                                "dir".to_owned(),
                                pica_workspace::MANAGED_MEDIA_DIR.to_owned(),
                            )],
                            &format!(
                                "Media files are managed automatically under “{}” (images / audio / video).",
                                pica_workspace::MANAGED_MEDIA_DIR
                            ),
                        );
                        card = card.child(
                            text(hint)
                                .font(theme.detail)
                                .color(theme.muted)
                                .wrap_anywhere(),
                        );
                    }
                    _ => {}
                }
            }
            block = block.child(card);
        }
    }

    block = block
        .child(layer0_packs_subsection(
            panel,
            theme,
            Rc::clone(&lens),
            &query,
        ))
        .child(layer1_sandbox_subsection(panel, theme, lens, &query));
    block
}

fn layer0_packs_subsection<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
    query: &str,
) -> El {
    let reload_lens = Rc::clone(&lens);
    let mut section = col()
        .key("settings-plugins-layer0")
        .w_full()
        .gap(8.0)
        .pt(12.0)
        .child(
            row()
                .w_full()
                .max_w(720.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(tr("settings.plugins_layer0_title"))
                                .font(theme.ui)
                                .color(theme.ink),
                        )
                        .child(
                            text(tr("settings.plugins_layer0_description"))
                                .font(theme.detail)
                                .color(theme.muted)
                                .wrap_anywhere(),
                        ),
                )
                .child(small_button(
                    "settings-plugins-reload-packs".to_owned(),
                    tr("settings.plugins_layer0_reload"),
                    theme,
                    move |host, _tx| {
                        reload_lens(host).reload_plugin_packs(None, None);
                    },
                )),
        );

    let packs: Vec<_> = panel
        .pack_registry()
        .packs()
        .iter()
        .filter(|pack| {
            query.is_empty()
                || SettingsSection::Plugins
                    .keywords()
                    .to_ascii_lowercase()
                    .contains(query)
                || pack.id.to_ascii_lowercase().contains(query)
                || pack.name.to_ascii_lowercase().contains(query)
                || pack.description.to_ascii_lowercase().contains(query)
        })
        .collect();

    if packs.is_empty() {
        return section.child(
            text(tr("settings.plugins_layer0_empty"))
                .key("settings-plugins-layer0-empty")
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

    for pack in packs {
        let pack_id = pack.id.clone();
        let pack_name = pack.name.clone();
        let enabled = pack.enabled;
        let toggle_lens = Rc::clone(&lens);
        let toggle_id = pack_id.clone();
        let source_label = match pack.source {
            PackSource::UserConfig => tr("settings.plugins_pack_source_user"),
            PackSource::Workspace => tr("settings.plugins_pack_source_workspace"),
        };
        let memory = crate::plugins::format_plugin_bytes(pack.memory_bytes);
        let metrics_line = tr_text(
            "settings.plugins_pack_metrics_line",
            &[
                ("version".to_owned(), pack.version.clone()),
                ("source".to_owned(), source_label),
                ("load_ms".to_owned(), format!("{:.2}", pack.load_ms)),
                ("memory".to_owned(), memory),
                ("snippets".to_owned(), pack.snippet_count.to_string()),
                ("templates".to_owned(), pack.template_count.to_string()),
                ("presets".to_owned(), pack.export_preset_count.to_string()),
            ],
            &format!(
                "v{} · Load {:.2} ms · Mem {} · {} snippets",
                pack.version,
                pack.load_ms,
                crate::plugins::format_plugin_bytes(pack.memory_bytes),
                pack.snippet_count
            ),
        );

        let badge_label = if enabled {
            tr("settings.plugins_status_healthy")
        } else {
            tr("settings.plugins_status_disabled")
        };
        let badge_color = if enabled { theme.saved } else { theme.muted };

        let card = col()
            .key(format!("settings-pack-card-{pack_id}"))
            .w_full()
            .max_w(720.0)
            .px(14.0)
            .py(11.0)
            .gap(6.0)
            .radius(8.0)
            .fill(theme.paper)
            .border(1.0, theme.rule)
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
                            .child(
                                row()
                                    .items_center()
                                    .gap(8.0)
                                    .child(
                                        text(pack_name.clone()).font(theme.detail).color(theme.ink),
                                    )
                                    .child(status_pill(
                                        format!("settings-pack-status-{pack_id}"),
                                        badge_label,
                                        badge_color,
                                        theme,
                                    )),
                            )
                            .child(
                                text(pack.description.clone())
                                    .font(theme.detail)
                                    .color(theme.muted)
                                    .wrap_anywhere(),
                            )
                            .child(
                                text(metrics_line)
                                    .key(format!("settings-pack-metrics-{pack_id}"))
                                    .font(theme.detail)
                                    .color(theme.muted)
                                    .wrap_anywhere(),
                            ),
                    )
                    .child(
                        crate::theme::pica_switch(
                            enabled,
                            pack_name,
                            false,
                            false,
                            theme,
                            move |host| {
                                toggle_lens(host).set_pack_enabled(&toggle_id, !enabled);
                            },
                        )
                        .key(format!("settings-pack-toggle-{pack_id}")),
                    ),
            );
        section = section.child(card);
    }
    section
}

fn layer1_sandbox_subsection<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
    query: &str,
) -> El {
    let mut section = col()
        .key("settings-plugins-layer1")
        .w_full()
        .gap(8.0)
        .pt(12.0)
        .child(
            col()
                .w_full()
                .max_w(720.0)
                .gap(2.0)
                .child(
                    text(tr("settings.plugins_layer1_title"))
                        .font(theme.ui)
                        .color(theme.ink),
                )
                .child(
                    text(tr("settings.plugins_layer1_description"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        );

    let summaries: Vec<_> = panel
        .sandbox_plugin_summaries()
        .into_iter()
        .filter(|summary| {
            query.is_empty()
                || SettingsSection::Plugins
                    .keywords()
                    .to_ascii_lowercase()
                    .contains(query)
                || summary.manifest.id.to_ascii_lowercase().contains(query)
                || summary.manifest.name.to_ascii_lowercase().contains(query)
                || summary
                    .manifest
                    .description
                    .to_ascii_lowercase()
                    .contains(query)
        })
        .collect();

    for summary in summaries {
        let id = summary.manifest.id.clone();
        let name = summary.manifest.name.clone();
        let metrics = &summary.metrics;
        let enabled = matches!(metrics.status, PluginRuntimeStatus::Enabled);
        let paused_reason = metrics.paused_reason().map(str::to_owned);
        let memory = crate::plugins::format_plugin_bytes(metrics.memory_bytes);
        let metrics_line = tr_text(
            "settings.plugins_metrics_line",
            &[
                ("load_ms".to_owned(), format!("{:.2}", metrics.load_ms)),
                ("avg_ms".to_owned(), format!("{:.2}", metrics.avg_call_ms)),
                ("p95_ms".to_owned(), format!("{:.2}", metrics.p95_call_ms)),
                ("max_ms".to_owned(), format!("{:.2}", metrics.max_call_ms)),
                ("memory".to_owned(), memory.clone()),
                ("timeouts".to_owned(), metrics.timeout_count.to_string()),
            ],
            &format!(
                "Load {:.2} ms · Avg {:.2} ms · P95 {:.2} ms · Max {:.2} ms · Mem {} · Timeouts {}",
                metrics.load_ms,
                metrics.avg_call_ms,
                metrics.p95_call_ms,
                metrics.max_call_ms,
                memory,
                metrics.timeout_count
            ),
        );

        let (badge_label, badge_color) = match metrics.health() {
            PluginHealthSeverity::Healthy => (tr("settings.plugins_status_healthy"), theme.saved),
            PluginHealthSeverity::Warning => (tr("settings.plugins_status_slow"), theme.warning),
            PluginHealthSeverity::Paused => (tr("settings.plugins_status_paused"), theme.error),
            PluginHealthSeverity::Disabled => (tr("settings.plugins_status_disabled"), theme.muted),
        };

        let toggle_lens = Rc::clone(&lens);
        let toggle_id = id.clone();
        let mut right = row().items_center().gap(6.0);
        if paused_reason.is_some() {
            let resume_lens = Rc::clone(&lens);
            let resume_id = id.clone();
            right = right.child(small_button(
                format!("settings-sandbox-resume-{id}"),
                tr("settings.plugins_resume"),
                theme,
                move |host, _tx| {
                    resume_lens(host).set_sandbox_plugin_enabled(&resume_id, true);
                },
            ));
        }
        right = right.child(
            crate::theme::pica_switch(enabled, name.clone(), false, false, theme, move |host| {
                toggle_lens(host).set_sandbox_plugin_enabled(&toggle_id, !enabled);
            })
            .key(format!("settings-sandbox-toggle-{id}")),
        );

        let mut card = col()
            .key(format!("settings-sandbox-card-{id}"))
            .w_full()
            .max_w(720.0)
            .px(14.0)
            .py(11.0)
            .gap(6.0)
            .radius(8.0)
            .fill(theme.paper)
            .border(
                1.0,
                if paused_reason.is_some() {
                    theme.error.alpha(0.55)
                } else {
                    theme.rule
                },
            )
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
                            .child(
                                row()
                                    .items_center()
                                    .gap(8.0)
                                    .child(text(name).font(theme.detail).color(theme.ink))
                                    .child(status_pill(
                                        format!("settings-sandbox-status-{id}"),
                                        badge_label,
                                        badge_color,
                                        theme,
                                    )),
                            )
                            .child(
                                text(summary.manifest.description.clone())
                                    .font(theme.detail)
                                    .color(theme.muted)
                                    .wrap_anywhere(),
                            )
                            .child(
                                text(metrics_line)
                                    .key(format!("settings-sandbox-metrics-{id}"))
                                    .font(theme.detail)
                                    .color(theme.muted)
                                    .wrap_anywhere(),
                            ),
                    )
                    .child(right),
            );

        if let Some(reason) = paused_reason {
            card = card.child(
                text(reason)
                    .key(format!("settings-sandbox-paused-reason-{id}"))
                    .font(theme.detail)
                    .color(theme.error)
                    .wrap_anywhere(),
            );
        } else if enabled && let Some(ui_node) = panel.sandbox_last_ui(&id) {
            card = card.child(
                col()
                    .key(format!("settings-sandbox-preview-{id}"))
                    .w_full()
                    .pt(4.0)
                    .child(crate::plugins::render_plugin_ui_node(ui_node, theme)),
            );
        }
        section = section.child(card);
    }
    section
}

fn status_pill(key: String, label: String, color: Color, theme: WorkbenchTheme) -> El {
    row()
        .key(key)
        .px(7.0)
        .py(2.0)
        .radius(999.0)
        .fill(color.alpha(0.14))
        .border(1.0, color.alpha(0.4))
        .child(text(label).font(theme.detail).color(color))
}

fn feishu_config_card<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let cli_input = styled_input(
        "settings-feishu-cli-path",
        tr("settings.feishu_cli_path_description"),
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
    let cancel_lens = Rc::clone(&lens);
    let is_checking = matches!(panel.feishu_probe(), FeishuProbeState::Checking);
    let (probe_msg, probe_color) = match panel.feishu_probe() {
        FeishuProbeState::Idle => (tr("settings.feishu_ready"), theme.muted),
        FeishuProbeState::Checking => (tr("settings.feishu_checking"), theme.info),
        FeishuProbeState::Done(Ok(version)) => (
            tr_text(
                "settings.feishu_connected",
                &[("version".to_owned(), version.clone())],
                &format!("Connected · lark-cli {version}"),
            ),
            theme.saved,
        ),
        FeishuProbeState::Done(Err(err)) => (err.clone(), theme.error),
    };
    let mut probe_actions = row().gap(6.0).items_center();
    if is_checking {
        probe_actions = probe_actions.child(small_button(
            "settings-feishu-probe-cancel",
            tr("settings.feishu_cancel"),
            theme,
            move |host, _tx| {
                cancel_lens(host).cancel_feishu_probe();
            },
        ));
    } else {
        probe_actions = probe_actions.child(small_button(
            "settings-feishu-probe",
            tr("settings.feishu_check"),
            theme,
            move |host, _tx| {
                probe_lens(host).start_feishu_probe();
            },
        ));
    }
    col()
        .w_full()
        .pt(6.0)
        .gap(8.0)
        .child(el().w_full().h(1.0).fill(theme.rule))
        .child(labeled_row(
            tr("settings.feishu_cli_path"),
            cli_input,
            theme,
        ))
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
                        .wrap_anywhere()
                        .grow(1.0),
                )
                .child(probe_actions),
        )
}

/// Builds the About section (version, platform, CLI control-plane info, and manual update check).
pub(crate) fn about_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let check_lens = Rc::clone(&lens);
    let mut actions = row().gap(8.0).items_center().child(small_button(
        "settings-about-check-updates",
        tr("settings.about_check_updates"),
        theme,
        move |host, _tx| {
            check_lens(host).start_update_check();
        },
    ));
    let (status_text, status_color) = match panel.update_check() {
        UpdateCheckState::Idle => (
            tr_text(
                "settings.about_host_version",
                &[("version".to_owned(), env!("CARGO_PKG_VERSION").to_owned())],
                &format!("Pica v{}", env!("CARGO_PKG_VERSION")),
            ),
            theme.muted,
        ),
        UpdateCheckState::Checking => (tr("settings.about_update_checking"), theme.info),
        UpdateCheckState::Done(Ok(check)) => {
            if check.is_update_available() {
                let url = check.release_url.clone();
                actions = actions.child(small_button(
                    "settings-about-open-release",
                    tr("settings.about_open_release"),
                    theme,
                    move |_host: &mut S, tx| {
                        let _ = tx.open_url(&url);
                    },
                ));
                (
                    tr_text(
                        "settings.about_update_available_pair",
                        &[
                            ("latest".to_owned(), check.latest.to_string()),
                            ("current".to_owned(), check.current.to_string()),
                        ],
                        &format!(
                            "Update available: v{} (current v{})",
                            check.latest, check.current
                        ),
                    ),
                    theme.accent,
                )
            } else {
                (
                    tr_text(
                        "settings.about_up_to_date_version",
                        &[("version".to_owned(), check.current.to_string())],
                        &format!("Up to date (v{})", check.current),
                    ),
                    theme.saved,
                )
            }
        }
        UpdateCheckState::Done(Err(err)) => (err.clone(), theme.error),
    };

    section_block(tr("settings.section_about"), tr("settings.about"), theme)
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
                        .wrap_anywhere()
                        .grow(1.0),
                )
                .child(actions),
        )
        .child(
            text(format!(
                "{}: {} / {}",
                tr("settings.about_platform"),
                std::env::consts::OS,
                std::env::consts::ARCH
            ))
            .font(theme.detail)
            .color(theme.muted),
        )
        .child(
            text(tr("settings.cli_control_plane_note"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

/// Builds the AI Publish Templates & Prompts section (`SettingsSection::AiPrompts`).
pub(crate) fn ai_prompts_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let templates = &panel.draft().ai_prompts.templates;
    let selected_id = panel.selected_prompt_id();

    let new_l = Rc::clone(&lens);
    let dup_l = Rc::clone(&lens);
    let del_l = Rc::clone(&lens);
    let reset_l = Rc::clone(&lens);

    let mut toolbar = row()
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(small_button(
            "settings-ai-prompts-new",
            tr("settings.ai_prompts_new"),
            theme,
            move |host, _tx| {
                new_l(host).create_prompt_template();
            },
        ));
    if selected_id.is_some() {
        toolbar = toolbar
            .child(small_button(
                "settings-ai-prompts-duplicate",
                tr("settings.ai_prompts_duplicate"),
                theme,
                move |host, _tx| {
                    dup_l(host).duplicate_selected_prompt_template();
                },
            ))
            .child(small_button(
                "settings-ai-prompts-delete",
                tr("settings.ai_prompts_delete"),
                theme,
                move |host, _tx| {
                    del_l(host).delete_selected_prompt_template();
                },
            ));
    }
    toolbar = toolbar.child(small_button(
        "settings-ai-prompts-reset",
        tr("settings.ai_prompts_reset_defaults"),
        theme,
        move |host, _tx| {
            reset_l(host).reset_default_prompt_templates();
        },
    ));

    let mut root = section_block(
        tr("settings.section_ai_prompts"),
        tr("settings.section_ai_prompts_description"),
        theme,
    )
    .child(toolbar);

    if templates.is_empty() {
        root = root.child(
            text(tr("settings.ai_prompts_empty"))
                .key("settings-ai-prompts-empty")
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
        return root;
    }

    // Template selector strip
    let mut chips = row()
        .key("settings-ai-prompts-list")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(6.0);
    for tpl in templates {
        let is_selected = selected_id.is_some_and(|id| id.eq_ignore_ascii_case(&tpl.id));
        let select_l = Rc::clone(&lens);
        let target_id = tpl.id.clone();
        let chip_label = format!("{} ({})", tpl.name, tpl.id);
        chips = chips.child(
            row()
                .key(format!("settings-ai-prompt-chip-{}", tpl.id))
                .role("button")
                .label(chip_label.clone())
                .checked(is_selected)
                .focusable(true)
                .min_h(28.0)
                .px(10.0)
                .center()
                .radius(6.0)
                .fill(if is_selected {
                    theme.active_tab
                } else {
                    theme.sunken
                })
                .border(
                    1.0,
                    if is_selected {
                        theme.accent
                    } else {
                        theme.rule
                    },
                )
                .hover(theme.hover)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_press_tx(move |host, _tx| {
                    select_l(host).select_prompt_template(&target_id);
                })
                .child(
                    text(chip_label)
                        .font(theme.detail)
                        .color(if is_selected { theme.ink } else { theme.muted })
                        .a11y_hidden(),
                ),
        );
    }
    root = root.child(chips);

    if selected_id.is_some() {
        let id_edit_l = Rc::clone(&lens);
        let id_chg_l = Rc::clone(&lens);
        let name_edit_l = Rc::clone(&lens);
        let name_chg_l = Rc::clone(&lens);
        let desc_edit_l = Rc::clone(&lens);
        let desc_chg_l = Rc::clone(&lens);
        let dir_edit_l = Rc::clone(&lens);
        let dir_chg_l = Rc::clone(&lens);
        let file_edit_l = Rc::clone(&lens);
        let file_chg_l = Rc::clone(&lens);
        let fm_edit_l = Rc::clone(&lens);
        let fm_chg_l = Rc::clone(&lens);
        let hd_edit_l = Rc::clone(&lens);
        let hd_chg_l = Rc::clone(&lens);
        let body_edit_l = Rc::clone(&lens);
        let body_chg_l = Rc::clone(&lens);

        let field_col = |label_str: String, input_el: El| {
            col()
                .grow(1.0)
                .min_w(220.0)
                .gap(4.0)
                .child(text(label_str).font(theme.detail).color(theme.ink))
                .child(input_el)
        };

        let id_input = styled_input_full(
            "settings-ai-prompt-id",
            tr("settings.ai_prompts_field_id"),
            panel.prompt_id_text(),
            theme,
            move |host| id_edit_l(host).prompt_id_edit(),
            move |host| {
                id_chg_l(host).apply_selected_prompt_edits();
            },
        );
        let name_input = styled_input_full(
            "settings-ai-prompt-name",
            tr("settings.ai_prompts_field_name"),
            panel.prompt_name_text(),
            theme,
            move |host| name_edit_l(host).prompt_name_edit(),
            move |host| {
                name_chg_l(host).apply_selected_prompt_edits();
            },
        );
        let desc_input = styled_input_full(
            "settings-ai-prompt-desc",
            tr("settings.ai_prompts_field_description"),
            panel.prompt_desc_text(),
            theme,
            move |host| desc_edit_l(host).prompt_desc_edit(),
            move |host| {
                desc_chg_l(host).apply_selected_prompt_edits();
            },
        );
        let dir_input = styled_input_full(
            "settings-ai-prompt-output-dir",
            tr("settings.ai_prompts_field_output_dir"),
            panel.prompt_output_dir_text(),
            theme,
            move |host| dir_edit_l(host).prompt_output_dir_edit(),
            move |host| {
                dir_chg_l(host).apply_selected_prompt_edits();
            },
        );
        let filename_input = styled_input_full(
            "settings-ai-prompt-filename",
            tr("settings.ai_prompts_field_filename"),
            panel.prompt_filename_text(),
            theme,
            move |host| file_edit_l(host).prompt_filename_edit(),
            move |host| {
                file_chg_l(host).apply_selected_prompt_edits();
            },
        );
        let fm_input = styled_input_full(
            "settings-ai-prompt-frontmatter",
            tr("settings.ai_prompts_field_frontmatter"),
            panel.prompt_frontmatter_text(),
            theme,
            move |host| fm_edit_l(host).prompt_frontmatter_edit(),
            move |host| {
                fm_chg_l(host).apply_selected_prompt_edits();
            },
        )
        .placeholder(
            tr("settings.ai_prompts_field_frontmatter_hint"),
            theme.muted,
        );
        let headings_input = styled_input_full(
            "settings-ai-prompt-headings",
            tr("settings.ai_prompts_field_headings"),
            panel.prompt_headings_text(),
            theme,
            move |host| hd_edit_l(host).prompt_headings_edit(),
            move |host| {
                hd_chg_l(host).apply_selected_prompt_edits();
            },
        )
        .placeholder(tr("settings.ai_prompts_field_headings_hint"), theme.muted);

        let body_input = text_input(
            panel.prompt_body_text(),
            TextStyle::new(12.5, 420.0).lh(18.0),
        )
        .key("settings-ai-prompt-body")
        .role("textbox")
        .label(tr("settings.ai_prompts_field_prompt"))
        .placeholder(
            tr("settings.ai_prompts_field_prompt_placeholder"),
            theme.muted,
        )
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .h(140.0)
        .px(10.0)
        .py(8.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .radius(6.0)
        .scroll(ScrollSpec::default())
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(move |host| body_edit_l(host).prompt_body_edit())
        .on_input_change(move |host, _tx| {
            body_chg_l(host).apply_selected_prompt_edits();
        });

        let mut editor = col()
            .key("settings-ai-prompt-editor")
            .w_full()
            .gap(10.0)
            .pt(8.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.6))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(10.0)
                    .child(field_col(tr("settings.ai_prompts_field_id"), id_input))
                    .child(field_col(tr("settings.ai_prompts_field_name"), name_input)),
            )
            .child(field_col(
                tr("settings.ai_prompts_field_description"),
                desc_input,
            ))
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(10.0)
                    .child(field_col(
                        tr("settings.ai_prompts_field_output_dir"),
                        dir_input,
                    ))
                    .child(field_col(
                        tr("settings.ai_prompts_field_filename"),
                        filename_input,
                    )),
            )
            .child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(10.0)
                    .child(field_col(
                        tr("settings.ai_prompts_field_frontmatter"),
                        fm_input,
                    ))
                    .child(field_col(
                        tr("settings.ai_prompts_field_headings"),
                        headings_input,
                    )),
            )
            .child(
                col()
                    .w_full()
                    .gap(4.0)
                    .child(
                        text(tr("settings.ai_prompts_field_prompt"))
                            .font(theme.detail)
                            .color(theme.ink),
                    )
                    .child(body_input),
            );

        if let Some(err) = panel.prompt_error() {
            editor = editor.child(
                text(err.to_owned())
                    .key("settings-ai-prompt-error")
                    .role("alert")
                    .font(theme.detail)
                    .color(theme.error)
                    .wrap_anywhere(),
            );
        }

        editor = editor.child(
            text(tr("settings.ai_prompts_cli_hint"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
        root = root.child(editor);
    }

    root
}

fn styled_input_full<S: 'static>(
    key: &'static str,
    label: String,
    edit: &TextEdit,
    theme: WorkbenchTheme,
    on_edit: impl for<'a> Fn(&'a mut S) -> &'a mut TextEdit + 'static,
    on_change: impl Fn(&mut S) + 'static,
) -> El {
    text_input(edit, theme.ui)
        .key(key)
        .role("textbox")
        .label(label)
        .single_line()
        .input_mode(InputMode::Text)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .w_full()
        .px(9.0)
        .py(5.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .radius(6.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(on_edit)
        .on_input_change(move |host, _tx| on_change(host))
}

fn section_block(title: String, description: String, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .gap(8.0)
        .child(text(title).font(theme.ui).color(theme.ink))
        .child(
            text(description)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

fn radio_group(key: &'static str, label: String) -> El {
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
    label: String,
    index: usize,
    count: usize,
    selected: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    row()
        .key(key)
        .role("radio")
        .label(label.clone())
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

fn labeled_row(label: String, control: El, theme: WorkbenchTheme) -> El {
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
    label: String,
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
        .px(9.0)
        .py(5.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .radius(6.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit(on_edit)
        .on_input_change(move |host, _tx| on_change(host))
}

/// Custom Syntax Rules section: inline/block rule CRUD, live built-in Syntax
/// Conflict & Safety Checker diagnostics, and an interactive live test preview box.
#[allow(clippy::too_many_lines)]
pub(crate) fn custom_syntax_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let custom_settings = &panel.draft().custom_syntax;
    let selected = panel.selected_custom_rule();
    let check_report = panel.custom_syntax_check_report();

    let add_inline_l = Rc::clone(&lens);
    let add_fold_l = Rc::clone(&lens);
    let add_card_l = Rc::clone(&lens);
    let add_cols_l = Rc::clone(&lens);

    let toolbar = row()
        .key("settings-custom-syntax-toolbar")
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .child(small_button(
            "settings-custom-syntax-add-inline",
            tr("custom_syntax.add_inline"),
            theme,
            move |host, _tx| add_inline_l(host).add_custom_inline_preset(),
        ))
        .child(small_button(
            "settings-custom-syntax-add-fold",
            tr("custom_syntax.add_fold"),
            theme,
            move |host, _tx| add_fold_l(host).add_custom_block_preset("fold"),
        ))
        .child(small_button(
            "settings-custom-syntax-add-card",
            tr("custom_syntax.add_card"),
            theme,
            move |host, _tx| add_card_l(host).add_custom_block_preset("card"),
        ))
        .child(small_button(
            "settings-custom-syntax-add-columns",
            tr("custom_syntax.add_columns"),
            theme,
            move |host, _tx| add_cols_l(host).add_custom_block_preset("columns"),
        ));

    let mut root = section_block(
        tr("settings.section_custom_syntax"),
        tr("settings.section_custom_syntax_description"),
        theme,
    )
    .child(toolbar);

    // 1. Live Syntax Conflict & Safety Checker card.
    let error_count = check_report.errors().count();
    let ms_str = format!("{:.2}", check_report.estimated_ms_per_100k_chars);
    let checker_accent = if error_count == 0 {
        theme.accent
    } else {
        theme.error
    };
    let mut checker_card = col()
        .key("settings-custom-syntax-checker")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(6.0)
        .radius(8.0)
        .fill(checker_accent.alpha(if theme.dark { 0.12 } else { 0.08 }))
        .border(
            1.0,
            checker_accent.alpha(if theme.dark { 0.34 } else { 0.28 }),
        )
        .child(
            text(tr("custom_syntax.checker_title"))
                .w_full()
                .min_w(0.0)
                .font(TextStyle::new(12.5, 620.0).lh(17.0))
                .color(checker_accent)
                .wrap_anywhere(),
        );
    if error_count == 0 {
        checker_card = checker_card.child(
            text(tr_text(
                "custom_syntax.checker_safe",
                &[("ms".to_owned(), ms_str.clone())],
                &format!("All rules safe (~{ms_str} ms / 100k chars)"),
            ))
            .key("settings-custom-syntax-checker-safe")
            .w_full()
            .min_w(0.0)
            .font(theme.detail)
            .color(theme.ink)
            .wrap_anywhere(),
        );
    } else {
        checker_card = checker_card.child(
            text(tr_text(
                "custom_syntax.checker_blocked",
                &[("count".to_owned(), error_count.to_string())],
                &format!("Blocked {error_count} issue(s)"),
            ))
            .key("settings-custom-syntax-checker-blocked")
            .w_full()
            .min_w(0.0)
            .font(theme.detail)
            .color(theme.error)
            .wrap_anywhere(),
        );
        for (idx, conflict) in check_report.conflicts.iter().take(6).enumerate() {
            let line = if conflict.sample_snippet.is_empty() {
                format!("[{}] {}", conflict.rule_id, conflict.reason)
            } else {
                format!(
                    "[{}] {} — `{}`",
                    conflict.rule_id, conflict.reason, conflict.sample_snippet
                )
            };
            checker_card = checker_card.child(
                text(line)
                    .key(format!("settings-custom-syntax-conflict-{idx}"))
                    .w_full()
                    .min_w(0.0)
                    .font(TextStyle::new(11.5, 500.0).lh(16.0))
                    .color(theme.error)
                    .wrap_anywhere(),
            );
        }
    }
    root = root.child(checker_card);

    // 2. Configured rules list (Inline + Block).
    if custom_settings.is_empty() {
        root = root.child(
            text(tr("custom_syntax.empty_rules"))
                .key("settings-custom-syntax-empty")
                .w_full()
                .min_w(0.0)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    } else {
        let mut rules_list = col()
            .key("settings-custom-syntax-list")
            .w_full()
            .min_w(0.0)
            .gap(6.0);
        for (idx, rule) in custom_settings.inline.iter().enumerate() {
            let is_sel = selected == Some((true, idx));
            let syntax_hint = match (
                rule.start.as_deref(),
                rule.end.as_deref(),
                rule.pattern.as_deref(),
            ) {
                (Some(s), Some(e), _) if !s.is_empty() && !e.is_empty() => format!("{s}...{e}"),
                (_, _, Some(p)) if !p.is_empty() => format!("/{p}/"),
                _ => rule.id.clone(),
            };
            let sel_l = Rc::clone(&lens);
            let tog_l = Rc::clone(&lens);
            let del_l = Rc::clone(&lens);
            rules_list = rules_list.child(custom_rule_list_row(
                format!("settings-custom-rule-inline-{idx}"),
                tr("custom_syntax.badge_inline"),
                format!("{} ({syntax_hint})", rule.name),
                rule.enabled,
                is_sel,
                theme,
                move |host| sel_l(host).select_custom_rule(true, idx),
                move |host| tog_l(host).toggle_custom_rule(true, idx),
                move |host| del_l(host).delete_custom_rule(true, idx),
            ));
        }
        for (idx, rule) in custom_settings.block.iter().enumerate() {
            let is_sel = selected == Some((false, idx));
            let sel_l = Rc::clone(&lens);
            let tog_l = Rc::clone(&lens);
            let del_l = Rc::clone(&lens);
            rules_list = rules_list.child(custom_rule_list_row(
                format!("settings-custom-rule-block-{idx}"),
                tr("custom_syntax.badge_block"),
                format!("{} (:::{})", rule.name, rule.fence_type),
                rule.enabled,
                is_sel,
                theme,
                move |host| sel_l(host).select_custom_rule(false, idx),
                move |host| tog_l(host).toggle_custom_rule(false, idx),
                move |host| del_l(host).delete_custom_rule(false, idx),
            ));
        }
        root = root.child(rules_list);
    }

    // 3. Selected rule property editor.
    if let Some((is_inline, idx)) = selected {
        let field_col = |label_str: String, input_el: El| {
            col()
                .grow(1.0)
                .min_w(180.0)
                .gap(4.0)
                .child(
                    text(label_str)
                        .w_full()
                        .min_w(0.0)
                        .font(theme.detail)
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
                .child(input_el)
        };
        let id_e = Rc::clone(&lens);
        let id_c = Rc::clone(&lens);
        let name_e = Rc::clone(&lens);
        let name_c = Rc::clone(&lens);
        let bg_e = Rc::clone(&lens);
        let bg_c = Rc::clone(&lens);
        let exp_l = Rc::clone(&lens);

        let mut editor_box = col()
            .key("settings-custom-syntax-editor")
            .w_full()
            .min_w(0.0)
            .px(12.0)
            .py(12.0)
            .gap(10.0)
            .radius(8.0)
            .fill(theme.sunken)
            .border(1.0, theme.rule)
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .flex_wrap()
                    .gap(10.0)
                    .child(field_col(
                        tr("custom_syntax.field_id"),
                        styled_input_full(
                            "settings-cs-id",
                            tr("custom_syntax.field_id"),
                            panel.cs_id_text(),
                            theme,
                            move |h| id_e(h).cs_id_edit(),
                            move |h| id_c(h).apply_selected_custom_rule_edits(),
                        ),
                    ))
                    .child(field_col(
                        tr("custom_syntax.field_name"),
                        styled_input_full(
                            "settings-cs-name",
                            tr("custom_syntax.field_name"),
                            panel.cs_name_text(),
                            theme,
                            move |h| name_e(h).cs_name_edit(),
                            move |h| name_c(h).apply_selected_custom_rule_edits(),
                        ),
                    )),
            );

        if is_inline && let Some(rule) = custom_settings.inline.get(idx) {
            let st_e = Rc::clone(&lens);
            let st_c = Rc::clone(&lens);
            let en_e = Rc::clone(&lens);
            let en_c = Rc::clone(&lens);
            let pat_e = Rc::clone(&lens);
            let pat_c = Rc::clone(&lens);
            let col_e = Rc::clone(&lens);
            let col_c = Rc::clone(&lens);
            let ic_e = Rc::clone(&lens);
            let ic_c = Rc::clone(&lens);
            let bold_l = Rc::clone(&lens);
            let italic_l = Rc::clone(&lens);

            editor_box = editor_box
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .flex_wrap()
                        .gap(10.0)
                        .child(field_col(
                            tr("custom_syntax.field_start"),
                            styled_input_full(
                                "settings-cs-start",
                                tr("custom_syntax.field_start"),
                                panel.cs_start_text(),
                                theme,
                                move |h| st_e(h).cs_start_edit(),
                                move |h| st_c(h).apply_selected_custom_rule_edits(),
                            ),
                        ))
                        .child(field_col(
                            tr("custom_syntax.field_end"),
                            styled_input_full(
                                "settings-cs-end",
                                tr("custom_syntax.field_end"),
                                panel.cs_end_text(),
                                theme,
                                move |h| en_e(h).cs_end_edit(),
                                move |h| en_c(h).apply_selected_custom_rule_edits(),
                            ),
                        )),
                )
                .child(field_col(
                    tr("custom_syntax.field_pattern"),
                    styled_input_full(
                        "settings-cs-pattern",
                        tr("custom_syntax.field_pattern"),
                        panel.cs_pattern_text(),
                        theme,
                        move |h| pat_e(h).cs_pattern_edit(),
                        move |h| pat_c(h).apply_selected_custom_rule_edits(),
                    ),
                ))
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .flex_wrap()
                        .gap(10.0)
                        .child(field_col(
                            tr("custom_syntax.field_color"),
                            styled_input_full(
                                "settings-cs-color",
                                tr("custom_syntax.field_color"),
                                panel.cs_color_text(),
                                theme,
                                move |h| col_e(h).cs_color_edit(),
                                move |h| col_c(h).apply_selected_custom_rule_edits(),
                            ),
                        ))
                        .child(field_col(
                            tr("custom_syntax.field_background"),
                            styled_input_full(
                                "settings-cs-bg",
                                tr("custom_syntax.field_background"),
                                panel.cs_bg_text(),
                                theme,
                                move |h| bg_e(h).cs_bg_edit(),
                                move |h| bg_c(h).apply_selected_custom_rule_edits(),
                            ),
                        ))
                        .child(field_col(
                            tr("custom_syntax.field_icon_prefix"),
                            styled_input_full(
                                "settings-cs-icon",
                                tr("custom_syntax.field_icon_prefix"),
                                panel.cs_icon_text(),
                                theme,
                                move |h| ic_e(h).cs_icon_edit(),
                                move |h| ic_c(h).apply_selected_custom_rule_edits(),
                            ),
                        )),
                )
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .flex_wrap()
                        .items_center()
                        .gap(8.0)
                        .child(small_button(
                            "settings-cs-flag-bold",
                            format!(
                                "{}: {}",
                                tr("custom_syntax.flag_bold"),
                                if rule.bold.unwrap_or(false) {
                                    tr("custom_syntax.enabled")
                                } else {
                                    tr("custom_syntax.disabled")
                                }
                            ),
                            theme,
                            move |h, _| bold_l(h).toggle_selected_custom_flag("bold"),
                        ))
                        .child(small_button(
                            "settings-cs-flag-italic",
                            format!(
                                "{}: {}",
                                tr("custom_syntax.flag_italic"),
                                if rule.italic.unwrap_or(false) {
                                    tr("custom_syntax.enabled")
                                } else {
                                    tr("custom_syntax.disabled")
                                }
                            ),
                            theme,
                            move |h, _| italic_l(h).toggle_selected_custom_flag("italic"),
                        ))
                        .child(small_button(
                            "settings-cs-export",
                            tr_text(
                                "custom_syntax.export_strategy",
                                &[("strategy".to_owned(), format!("{:?}", rule.export))],
                                &format!("Export: {:?}", rule.export),
                            ),
                            theme,
                            move |h, _| exp_l(h).cycle_selected_custom_export(),
                        )),
                );
        } else if !is_inline && let Some(rule) = custom_settings.block.get(idx) {
            let ft_e = Rc::clone(&lens);
            let ft_c = Rc::clone(&lens);
            let bc_e = Rc::clone(&lens);
            let bc_c = Rc::clone(&lens);
            let my_e = Rc::clone(&lens);
            let my_c = Rc::clone(&lens);
            let px_e = Rc::clone(&lens);
            let px_c = Rc::clone(&lens);
            let py_e = Rc::clone(&lens);
            let py_c = Rc::clone(&lens);
            let mw_e = Rc::clone(&lens);
            let mw_c = Rc::clone(&lens);
            let cols_e = Rc::clone(&lens);
            let cols_c = Rc::clone(&lens);
            let fold_l = Rc::clone(&lens);
            let def_fold_l = Rc::clone(&lens);
            let top_l = Rc::clone(&lens);

            editor_box = editor_box
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .flex_wrap()
                        .gap(10.0)
                        .child(field_col(
                            tr("custom_syntax.field_fence_type"),
                            styled_input_full(
                                "settings-cs-fence-type",
                                tr("custom_syntax.field_fence_type"),
                                panel.cs_fence_type_text(),
                                theme,
                                move |h| ft_e(h).cs_fence_type_edit(),
                                move |h| ft_c(h).apply_selected_custom_rule_edits(),
                            ),
                        ))
                        .child(field_col(
                            tr("custom_syntax.field_background"),
                            styled_input_full(
                                "settings-cs-block-bg",
                                tr("custom_syntax.field_background"),
                                panel.cs_bg_text(),
                                theme,
                                move |h| bg_e(h).cs_bg_edit(),
                                move |h| bg_c(h).apply_selected_custom_rule_edits(),
                            ),
                        ))
                        .child(field_col(
                            tr("custom_syntax.field_border_color"),
                            styled_input_full(
                                "settings-cs-border-color",
                                tr("custom_syntax.field_border_color"),
                                panel.cs_border_color_text(),
                                theme,
                                move |h| bc_e(h).cs_border_color_edit(),
                                move |h| bc_c(h).apply_selected_custom_rule_edits(),
                            ),
                        )),
                )
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .flex_wrap()
                        .gap(10.0)
                        .child(field_col(
                            tr("custom_syntax.field_margin_y"),
                            styled_input_full(
                                "settings-cs-margin-y",
                                tr("custom_syntax.field_margin_y"),
                                panel.cs_margin_y_text(),
                                theme,
                                move |h| my_e(h).cs_margin_y_edit(),
                                move |h| my_c(h).apply_selected_custom_rule_edits(),
                            ),
                        ))
                        .child(field_col(
                            tr("custom_syntax.field_padding_x"),
                            styled_input_full(
                                "settings-cs-padding-x",
                                tr("custom_syntax.field_padding_x"),
                                panel.cs_padding_x_text(),
                                theme,
                                move |h| px_e(h).cs_padding_x_edit(),
                                move |h| px_c(h).apply_selected_custom_rule_edits(),
                            ),
                        ))
                        .child(field_col(
                            tr("custom_syntax.field_padding_y"),
                            styled_input_full(
                                "settings-cs-padding-y",
                                tr("custom_syntax.field_padding_y"),
                                panel.cs_padding_y_text(),
                                theme,
                                move |h| py_e(h).cs_padding_y_edit(),
                                move |h| py_c(h).apply_selected_custom_rule_edits(),
                            ),
                        ))
                        .child(field_col(
                            tr("custom_syntax.field_max_width"),
                            styled_input_full(
                                "settings-cs-max-width",
                                tr("custom_syntax.field_max_width"),
                                panel.cs_max_width_text(),
                                theme,
                                move |h| mw_e(h).cs_max_width_edit(),
                                move |h| mw_c(h).apply_selected_custom_rule_edits(),
                            ),
                        ))
                        .child(field_col(
                            tr("custom_syntax.field_columns"),
                            styled_input_full(
                                "settings-cs-columns",
                                tr("custom_syntax.field_columns"),
                                panel.cs_columns_text(),
                                theme,
                                move |h| cols_e(h).cs_columns_edit(),
                                move |h| cols_c(h).apply_selected_custom_rule_edits(),
                            ),
                        )),
                )
                .child(
                    row()
                        .w_full()
                        .min_w(0.0)
                        .flex_wrap()
                        .items_center()
                        .gap(8.0)
                        .child(small_button(
                            "settings-cs-flag-collapsible",
                            format!(
                                "{}: {}",
                                tr("custom_syntax.flag_collapsible"),
                                if rule.collapsible.unwrap_or(false) {
                                    tr("custom_syntax.enabled")
                                } else {
                                    tr("custom_syntax.disabled")
                                }
                            ),
                            theme,
                            move |h, _| fold_l(h).toggle_selected_custom_flag("collapsible"),
                        ))
                        .child(small_button(
                            "settings-cs-flag-default-collapsed",
                            format!(
                                "{}: {}",
                                tr("custom_syntax.flag_default_collapsed"),
                                if rule.default_collapsed.unwrap_or(false) {
                                    tr("custom_syntax.enabled")
                                } else {
                                    tr("custom_syntax.disabled")
                                }
                            ),
                            theme,
                            move |h, _| {
                                def_fold_l(h).toggle_selected_custom_flag("default_collapsed")
                            },
                        ))
                        .child(small_button(
                            "settings-cs-flag-top-bar",
                            format!(
                                "{}: {}",
                                tr("custom_syntax.flag_top_bar"),
                                if rule.top_bar.unwrap_or(false) {
                                    tr("custom_syntax.enabled")
                                } else {
                                    tr("custom_syntax.disabled")
                                }
                            ),
                            theme,
                            move |h, _| top_l(h).toggle_selected_custom_flag("top_bar"),
                        ))
                        .child(small_button(
                            "settings-cs-block-export",
                            tr_text(
                                "custom_syntax.export_strategy",
                                &[("strategy".to_owned(), format!("{:?}", rule.export))],
                                &format!("Export: {:?}", rule.export),
                            ),
                            theme,
                            move |h, _| exp_l(h).cycle_selected_custom_export(),
                        )),
                );
        }
        root = root.child(editor_box);
    }

    // 4. Interactive Live Test Preview & Conflict Highlight box.
    let preview_edit_l = Rc::clone(&lens);
    let test_text = &panel.cs_test_preview_text().text;
    let draft_rules = crate::custom_syntax::settings_to_rule_set(custom_settings);
    let safe_rules = draft_rules.active_safe_subset();
    let compiled = pica_markdown::CompiledSyntaxRules::compile(&safe_rules);
    let sample_rope = pica_buffer::Rope::from(test_text.as_str());
    let sample_tree =
        pica_markdown::SyntaxTree::parse(&sample_rope, pica_markdown::DialectFlags::pica());
    let sample_protected = pica_markdown::collect_protected_ranges(&sample_tree, &sample_rope);
    let sample_inline_hits = compiled.scan_inline(test_text, 0, &sample_protected);
    let sample_block_hits = compiled.scan_blocks(&sample_tree, &sample_rope);
    let preview_sheet = crate::layout_engine::DocumentStyleSheet::resolve_with_custom_syntax(
        theme,
        &panel.draft().typography,
        &panel.draft().styles,
        &safe_rules,
    );

    let mut preview_render = col()
        .key("settings-custom-syntax-live-preview")
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(12.0)
        .gap(8.0)
        .radius(8.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .child(
            text(tr_text(
                "custom_syntax.preview_summary",
                &[
                    ("inline".to_owned(), sample_inline_hits.len().to_string()),
                    ("blocks".to_owned(), sample_block_hits.len().to_string()),
                    ("ms".to_owned(), ms_str),
                ],
                &format!(
                    "Matched {} inline, {} block",
                    sample_inline_hits.len(),
                    sample_block_hits.len()
                ),
            ))
            .w_full()
            .min_w(0.0)
            .font(TextStyle::new(11.5, 550.0).lh(16.0))
            .color(theme.muted)
            .wrap_anywhere(),
        );

    if sample_block_hits.is_empty() {
        preview_render = preview_render.child(crate::custom_syntax::render_custom_inline_text(
            test_text,
            &compiled,
            preview_sheet.paragraph.font,
            theme.ink,
            theme,
        ));
    } else {
        // Render first non-block prose line (if any) + every matched custom block card.
        let mut cursor = 0_usize;
        for (bidx, bm) in sample_block_hits.iter().enumerate() {
            if bm.byte_range.start > cursor {
                let prose = test_text[cursor..bm.byte_range.start].trim();
                if !prose.is_empty() {
                    preview_render =
                        preview_render.child(crate::custom_syntax::render_custom_inline_text(
                            prose,
                            &compiled,
                            preview_sheet.paragraph.font,
                            theme.ink,
                            theme,
                        ));
                }
            }
            preview_render =
                preview_render.child(crate::custom_syntax::render_custom_block_card::<S>(
                    format!("settings-cs-preview-card-{bidx}"),
                    bm,
                    &compiled,
                    false,
                    true,
                    600.0,
                    theme,
                    &preview_sheet,
                    |_, _, _| {},
                    |_, _, _| {},
                ));
            cursor = bm.byte_range.end;
        }
        if cursor < test_text.len() {
            let tail = test_text[cursor..].trim();
            if !tail.is_empty() {
                preview_render =
                    preview_render.child(crate::custom_syntax::render_custom_inline_text(
                        tail,
                        &compiled,
                        preview_sheet.paragraph.font,
                        theme.ink,
                        theme,
                    ));
            }
        }
    }

    let preview_box = col()
        .key("settings-custom-syntax-preview-section")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(tr("custom_syntax.preview_title"))
                .w_full()
                .min_w(0.0)
                .font(TextStyle::new(13.0, 620.0).lh(18.0))
                .color(theme.ink)
                .wrap_anywhere(),
        )
        .child(
            text_input(panel.cs_test_preview_text(), theme.source)
                .key("settings-custom-syntax-test-input")
                .role("textbox")
                .label(tr("custom_syntax.preview_input_label"))
                .color(theme.ink)
                .caret(theme.accent, theme.selection)
                .w_full()
                .min_w(0.0)
                .min_h(92.0)
                .px(10.0)
                .py(8.0)
                .fill(theme.sunken)
                .outline(1.0, 0.0, theme.rule)
                .radius(6.0)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_edit(move |host| preview_edit_l(host).cs_test_preview_edit()),
        )
        .child(preview_render);

    root.child(preview_box)
}

#[allow(clippy::too_many_arguments)]
fn custom_rule_list_row<S: 'static>(
    key: String,
    badge: String,
    title: String,
    enabled: bool,
    selected: bool,
    theme: WorkbenchTheme,
    on_select: impl Fn(&mut S) + 'static,
    on_toggle: impl Fn(&mut S) + 'static,
    on_delete: impl Fn(&mut S) + 'static,
) -> El {
    let toggle_label = if enabled {
        tr("custom_syntax.enabled")
    } else {
        tr("custom_syntax.disabled")
    };
    row()
        .key(key.clone())
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .px(10.0)
        .py(6.0)
        .radius(6.0)
        .fill(if selected {
            theme.active_tab
        } else {
            theme.sunken
        })
        .border(1.0, if selected { theme.accent } else { theme.rule })
        .child(
            row()
                .role("button")
                .label(title.clone())
                .grow(1.0)
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .on_press_tx(move |host, _| on_select(host))
                .child(
                    row()
                        .shrink_by(0.0)
                        .px(6.0)
                        .py(2.0)
                        .radius(4.0)
                        .fill(theme.accent.alpha(if theme.dark { 0.22 } else { 0.14 }))
                        .child(
                            text(badge)
                                .font(TextStyle::new(10.0, 620.0).lh(13.0).mono())
                                .color(theme.accent),
                        ),
                )
                .child(
                    text(title)
                        .grow(1.0)
                        .min_w(0.0)
                        .font(theme.detail)
                        .color(if enabled { theme.ink } else { theme.muted })
                        .wrap_anywhere(),
                ),
        )
        .child(small_button(
            format!("{key}-toggle"),
            toggle_label,
            theme,
            move |host, _| on_toggle(host),
        ))
        .child(small_button(
            format!("{key}-delete"),
            tr("custom_syntax.delete"),
            theme,
            move |host, _| on_delete(host),
        ))
}

fn small_button<S: 'static>(
    key: impl Into<String>,
    label: String,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    Button::new(label)
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Small)
        .on_press_tx(on_press)
        .build(&theme.kit())
        .key(key)
}
