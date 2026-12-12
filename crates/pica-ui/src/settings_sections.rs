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
    SpellCheckLevel,
};
use pica_workbench::actions::rebindable_actions;
use pica_workbench::plugin_host::{PluginHealthSeverity, PluginRuntimeStatus};
use pica_workbench::plugin_packs::PackSource;
use pica_workbench::plugins::{OFFICIAL_PLUGINS, PluginCategory, ids as plugin_ids};
use rune::{
    Color, El, ScrollSpec, ShortcutError, TextEdit, TextStyle, Tx, col, el, row, text, text_input,
};
use rune_kit::{Button, ButtonVariant, ControlSize, ShortcutRecorder};

use crate::i18n::{tr, tr_fmt};
use crate::keybindings::rune_shortcut_to_chord;
use crate::setting_item::{self, SettingItemMeta, TextItemOptions};
use crate::settings::{
    AUTO_SAVE_DELAY_SPEC, ExportHealthState, FeishuProbeState, PanelLens, PromptEditorForm,
    SettingsPanel, UpdateCheckState,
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
    /// Display order in the navigation rail (Appearance & Typography first so
    /// primary visual preferences stay immediately reachable).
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
            Self::Editor => {
                "editor markdown view live source wysiwyg spell grammar dictionary 编辑器 视图 实时 源码 拼写 语法 词典"
            }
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

/// Builds the left navigation rail (visible concrete sections matching the live query).
pub(crate) fn navigation_rail<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let query = panel.search_query();
    let active = panel.effective_section();
    let mut rail = col()
        .key("settings-nav-rail")
        .role("navigation")
        .label(tr("settings.title"))
        .w(164.0)
        .h_full()
        .gap(2.0)
        .pr(12.0);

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
            move |host| sec_lens(host).set_active_section(section),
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
        .on_press(move |host: &mut S, _tx: &mut Tx| on_press(host))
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
    let lang_choices = [
        (Language::System, tr("settings.language_system")),
        (Language::English, tr("settings.language_english")),
        (Language::SimplifiedChinese, tr("settings.language_chinese")),
    ];
    let lang_labels: Vec<String> = lang_choices.iter().map(|(_, l)| l.clone()).collect();
    let lang_sel = lang_choices
        .iter()
        .position(|(lang, _)| *lang == panel.draft().general.language);
    let lang_lens = Rc::clone(&lens);
    let language_item = setting_item::segmented_item(
        SettingItemMeta::new("settings-language-group", tr("settings.language"))
            .description(tr("settings.language_description"))
            .stacked(),
        &lang_labels,
        lang_sel,
        Some(380.0),
        theme,
        move |host: &mut S, idx, _tx| {
            if let Some((lang, _)) = lang_choices.get(idx) {
                lang_lens(host).set_language(*lang);
            }
        },
    );

    let launch_choices = [
        (LaunchBehavior::Launcher, tr("settings.launch_launcher")),
        (
            LaunchBehavior::ResumeLast,
            tr("settings.launch_resume_last"),
        ),
        (LaunchBehavior::QuickNote, tr("settings.launch_quick_note")),
    ];
    let launch_labels: Vec<String> = launch_choices.iter().map(|(_, l)| l.clone()).collect();
    let launch_sel = launch_choices
        .iter()
        .position(|(b, _)| *b == panel.draft().general.launch_behavior);
    let launch_lens = Rc::clone(&lens);
    let launch_item = setting_item::segmented_item(
        SettingItemMeta::new("settings-launch-group", tr("settings.launch_behavior"))
            .description(tr("settings.launch_behavior_description"))
            .stacked(),
        &launch_labels,
        launch_sel,
        Some(460.0),
        theme,
        move |host: &mut S, idx, _tx| {
            if let Some((behavior, _)) = launch_choices.get(idx) {
                launch_lens(host).set_launch_behavior(*behavior);
            }
        },
    );

    let inbox_edit_lens = Rc::clone(&lens);
    let inbox_change_lens = Rc::clone(&lens);
    let inbox_browse_lens = Rc::clone(&lens);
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
    let inbox_item = setting_item::text_item(
        SettingItemMeta::new("settings-inbox-directory", tr("settings.inbox_directory"))
            .description(tr("settings.inbox_directory_description"))
            .stacked()
            .trailing_action(inbox_browse),
        &panel.core_form().inbox_directory,
        TextItemOptions {
            placeholder: tr("settings.inbox_directory_placeholder"),
            ..TextItemOptions::default()
        },
        theme,
        move |host| &mut inbox_edit_lens(host).core_form_mut().inbox_directory,
        move |host, _tx| {
            inbox_change_lens(host).preview_draft();
        },
    );

    let show_tray = panel.draft().general.show_tray_icon;
    let tray_lens = Rc::clone(&lens);
    let tray_item = setting_item::boolean_item(
        SettingItemMeta::new("settings-show-tray-icon", tr("settings.show_tray_icon"))
            .description(tr("settings.show_tray_icon_description")),
        show_tray,
        theme,
        move |host| {
            tray_lens(host).set_show_tray_icon(!show_tray);
        },
    );

    let keep_running_bg = panel.draft().general.keep_running_in_background;
    let keep_running_lens = Rc::clone(&lens);
    let keep_running_item = setting_item::boolean_item(
        SettingItemMeta::new(
            "settings-keep-running-in-background",
            tr("settings.keep_running_in_background"),
        )
        .description(tr("settings.keep_running_in_background_description")),
        keep_running_bg,
        theme,
        move |host| {
            keep_running_lens(host).set_keep_running_in_background(!keep_running_bg);
        },
    );

    section_heading_block(tr("settings.section_general"), theme)
        .child(language_item)
        .child(launch_item)
        .child(inbox_item)
        .child(tray_item)
        .child(keep_running_item)
}

/// Builds the Editor section (Default Markdown View, Spell & Grammar Check,
/// and Custom User Dictionary).
pub(crate) fn editor_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let choices = [
        (MarkdownViewMode::Live, tr("settings.markdown_view_live")),
        (
            MarkdownViewMode::Source,
            tr("settings.markdown_view_source"),
        ),
        (
            MarkdownViewMode::Reading,
            tr("settings.markdown_view_reading"),
        ),
    ];
    let labels: Vec<String> = choices.iter().map(|(_, l)| l.clone()).collect();
    let selected = choices
        .iter()
        .position(|(mode, _)| *mode == panel.draft().editor.default_markdown_view);
    let l = Rc::clone(&lens);
    let view_item = setting_item::segmented_item(
        SettingItemMeta::new(
            "settings-editor-view-group",
            tr("settings.default_markdown_view"),
        )
        .description(tr("settings.default_markdown_view_description"))
        .stacked(),
        &labels,
        selected,
        Some(380.0),
        theme,
        move |host: &mut S, idx, _tx| {
            if let Some((mode, _)) = choices.get(idx) {
                l(host).set_default_markdown_view(*mode);
            }
        },
    );

    let spell_choices = [
        (SpellCheckLevel::Off, tr("settings.spell_check_off")),
        (
            SpellCheckLevel::SystemOnly,
            tr("settings.spell_check_system"),
        ),
        (
            SpellCheckLevel::SystemAndGrammar,
            tr("settings.spell_check_system_grammar"),
        ),
    ];
    let spell_labels: Vec<String> = spell_choices.iter().map(|(_, l)| l.clone()).collect();
    let spell_sel = spell_choices
        .iter()
        .position(|(lvl, _)| *lvl == panel.draft().editor.spell_check);
    let spell_lens = Rc::clone(&lens);
    let spell_item = setting_item::segmented_item(
        SettingItemMeta::new("settings-spell-check-group", tr("settings.spell_check"))
            .description(tr("settings.spell_check_description"))
            .stacked(),
        &spell_labels,
        spell_sel,
        Some(520.0),
        theme,
        move |host: &mut S, idx, _tx| {
            if let Some((lvl, _)) = spell_choices.get(idx) {
                spell_lens(host).set_spell_check_level(*lvl);
            }
        },
    );

    let dict_words = panel.spell_dict_words();
    let dict_count_label = tr_fmt!(
        "settings.spell_dictionary_count",
        count => dict_words.len();
        "Custom words"
    );
    let add_lens = Rc::clone(&lens);
    let add_btn = small_button(
        "settings-spell-dict-add",
        tr("settings.spell_dictionary_add"),
        theme,
        move |host: &mut S, _tx| {
            add_lens(host).submit_spell_dict_add();
        },
    );
    let dict_edit_lens = Rc::clone(&lens);
    let dict_submit_lens = Rc::clone(&lens);
    let dict_input_row = row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(
            text_input(&panel.core_form().spell_dict_input, theme.detail)
                .key("settings-spell-dict-input")
                .label(tr("settings.spell_dictionary"))
                .placeholder(tr("settings.spell_dictionary_placeholder"), theme.muted)
                .color(theme.ink)
                .grow(1.0)
                .min_w(0.0)
                .max_w(320.0)
                .h(28.0)
                .px(8.0)
                .radius(5.0)
                .fill(theme.canvas)
                .border(1.0, theme.rule)
                .focus_ring(1.5, 1.0, focus_color(theme))
                .on_edit(move |host: &mut S| {
                    &mut dict_edit_lens(host).core_form_mut().spell_dict_input
                })
                .on_submit(move |host: &mut S, _tx| {
                    dict_submit_lens(host).submit_spell_dict_add();
                }),
        )
        .child(add_btn);

    let mut dict_card = col()
        .key("settings-spell-dictionary")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .pt(4.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(
                    text(tr("settings.spell_dictionary"))
                        .font(theme.label_sm)
                        .color(theme.ink)
                        .min_w(0.0)
                        .shrink(),
                )
                .child(
                    text(dict_count_label)
                        .key("settings-spell-dict-count")
                        .font(theme.caption)
                        .color(theme.muted)
                        .shrink_by(0.0),
                ),
        )
        .child(
            text(tr("settings.spell_dictionary_description"))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        )
        .child(dict_input_row);

    if dict_words.is_empty() {
        dict_card = dict_card.child(
            text(tr("settings.spell_dictionary_empty"))
                .key("settings-spell-dict-empty")
                .font(theme.caption)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    } else {
        let mut chips = row()
            .key("settings-spell-dict-chips")
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .gap(6.0);
        for (idx, word) in dict_words.iter().take(40).enumerate() {
            let rm_lens = Rc::clone(&lens);
            let rm_word = word.clone();
            let rm_label = tr_fmt!(
                "settings.spell_dictionary_remove",
                word => word.clone();
                "Remove word"
            );
            chips = chips.child(
                row()
                    .key(format!("settings-spell-dict-chip-{idx}"))
                    .items_center()
                    .gap(4.0)
                    .pl(8.0)
                    .pr(4.0)
                    .py(2.0)
                    .radius(4.0)
                    .fill(theme.canvas)
                    .border(1.0, theme.rule)
                    .child(text(word.clone()).font(theme.caption).color(theme.ink))
                    .child(
                        crate::ui_kit::button_base(
                            format!("settings-spell-dict-remove-{idx}"),
                            rm_label,
                            theme,
                        )
                        .size(16.0, 16.0)
                        .center()
                        .radius(3.0)
                        .on_press(move |host: &mut S, _tx: &mut Tx| {
                            rm_lens(host).requests_mut().spell_dict_remove = Some(rm_word.clone());
                        })
                        .child(
                            text("×")
                                .font(theme.caption)
                                .color(theme.muted)
                                .a11y_hidden(),
                        ),
                    ),
            );
        }
        dict_card = dict_card.child(chips);
    }

    section_heading_block(tr("settings.section_editor"), theme)
        .child(view_item)
        .child(spell_item)
        .child(dict_card)
}

/// Builds the Files section (Open gesture, Open location, Auto-save, Auto-save delay).
pub(crate) fn files_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let files = &panel.draft().files;

    let gestures = [
        (FileOpenGesture::Preview, tr("settings.file_click_preview")),
        (
            FileOpenGesture::SingleClick,
            tr("settings.file_single_click"),
        ),
        (
            FileOpenGesture::DoubleClick,
            tr("settings.file_double_click"),
        ),
    ];
    let gesture_labels: Vec<String> = gestures.iter().map(|(_, l)| l.clone()).collect();
    let gesture_sel = gestures.iter().position(|(g, _)| *g == files.open_gesture);
    let gesture_lens = Rc::clone(&lens);
    let gesture_item = setting_item::segmented_item(
        SettingItemMeta::new("settings-gesture-group", tr("settings.file_open_gesture")).stacked(),
        &gesture_labels,
        gesture_sel,
        Some(420.0),
        theme,
        move |host: &mut S, idx, _tx| {
            if let Some((gesture, _)) = gestures.get(idx) {
                gesture_lens(host).set_file_open_gesture(*gesture);
            }
        },
    );

    let locations = [
        (
            FileOpenLocation::CurrentWindow,
            tr("settings.file_open_current_window"),
        ),
        (
            FileOpenLocation::NewWindow,
            tr("settings.file_open_new_window"),
        ),
    ];
    let loc_labels: Vec<String> = locations.iter().map(|(_, l)| l.clone()).collect();
    let loc_sel = locations
        .iter()
        .position(|(loc, _)| *loc == files.open_location);
    let loc_lens = Rc::clone(&lens);
    let location_item = setting_item::segmented_item(
        SettingItemMeta::new("settings-location-group", tr("settings.file_open_location"))
            .stacked(),
        &loc_labels,
        loc_sel,
        Some(360.0),
        theme,
        move |host: &mut S, idx, _tx| {
            if let Some((loc, _)) = locations.get(idx) {
                loc_lens(host).set_file_open_location(*loc);
            }
        },
    );

    let autosaves = [
        (AutoSaveMode::Off, tr("settings.auto_save_off")),
        (
            AutoSaveMode::AfterDelay,
            tr("settings.auto_save_after_delay"),
        ),
        (
            AutoSaveMode::OnFocusChange,
            tr("settings.auto_save_on_focus_change"),
        ),
    ];
    let autosave_labels: Vec<String> = autosaves.iter().map(|(_, l)| l.clone()).collect();
    let autosave_sel = autosaves.iter().position(|(m, _)| *m == files.auto_save);
    let autosave_lens = Rc::clone(&lens);
    let autosave_item = setting_item::segmented_item(
        SettingItemMeta::new("settings-autosave-group", tr("settings.auto_save")).stacked(),
        &autosave_labels,
        autosave_sel,
        Some(420.0),
        theme,
        move |host: &mut S, idx, _tx| {
            if let Some((mode, _)) = autosaves.get(idx) {
                autosave_lens(host).set_auto_save_mode(*mode);
            }
        },
    );

    let delay_disabled = files.auto_save != AutoSaveMode::AfterDelay;
    let delay_edit_l = Rc::clone(&lens);
    let delay_chg_l = Rc::clone(&lens);
    let delay_com_l = Rc::clone(&lens);
    let delay_item = setting_item::number_item(
        SettingItemMeta::new("settings-autosave-delay-ms", tr("settings.auto_save_delay"))
            .disabled(delay_disabled)
            .disabled_reason(tr("settings.auto_save_delay_disabled_reason")),
        &panel.core_form().auto_save_delay,
        None,
        AUTO_SAVE_DELAY_SPEC,
        theme,
        move |host| &mut delay_edit_l(host).core_form_mut().auto_save_delay,
        move |host, value, _tx| {
            if value.is_some() {
                delay_chg_l(host).preview_draft();
            }
        },
        move |host, value, _tx| {
            if value.is_some() {
                delay_com_l(host).preview_draft();
            }
        },
    );

    section_block(
        tr("settings.section_files"),
        tr("settings.section_files_description"),
        theme,
    )
    .child(gesture_item)
    .child(location_item)
    .child(autosave_item)
    .child(delay_item)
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
            tr_fmt!(
                "settings.export_runtime_ready",
                pandoc => ready.pandoc().version,
                typst => ready.typst().version;
                "Ready"
            ),
            theme.saved,
        ),
        ExportHealthState::Checked(status) => {
            let detail = status.problem().unwrap_or("runtime verification failed");
            (
                tr_fmt!(
                    "settings.export_runtime_unavailable",
                    detail => detail;
                    "Unavailable"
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
        Some(summary) => tr_fmt!(
            "settings.last_publish_record",
            summary => summary;
            "Last publish"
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
        let conflict_msg = tr_fmt!(
            "keybindings.conflict_action",
            chord => label,
            names => conflict_id;
            "Shortcut conflict"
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
                        open_backup_lens(host).set_active_section(SettingsSection::Backup);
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
                        let hint = tr_fmt!(
                            "settings.note_media_assets_hint",
                            dir => pica_workspace::MANAGED_MEDIA_DIR;
                            "Media files are managed automatically."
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
        let metrics_line = tr_fmt!(
            "settings.plugins_pack_metrics_line",
            version => pack.version,
            source => source_label,
            load_ms => format!("{:.2}", pack.load_ms),
            memory => memory,
            snippets => pack.snippet_count,
            templates => pack.template_count,
            presets => pack.export_preset_count;
            "Pack metrics"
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
        let metrics_line = tr_fmt!(
            "settings.plugins_metrics_line",
            load_ms => format!("{:.2}", metrics.load_ms),
            avg_ms => format!("{:.2}", metrics.avg_call_ms),
            p95_ms => format!("{:.2}", metrics.p95_call_ms),
            max_ms => format!("{:.2}", metrics.max_call_ms),
            memory => memory,
            timeouts => metrics.timeout_count;
            "Plugin metrics"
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
    let probe_lens = Rc::clone(&lens);
    let cancel_lens = Rc::clone(&lens);
    let is_checking = matches!(panel.feishu_probe(), FeishuProbeState::Checking);
    let (probe_msg, probe_color) = match panel.feishu_probe() {
        FeishuProbeState::Idle => (tr("settings.feishu_ready"), theme.muted),
        FeishuProbeState::Checking => (tr("settings.feishu_checking"), theme.info),
        FeishuProbeState::Done(Ok(version)) => (
            tr_fmt!(
                "settings.feishu_connected",
                version => version;
                "Connected"
            ),
            theme.saved,
        ),
        FeishuProbeState::Done(Err(err)) => (err.clone(), theme.error),
    };
    let probe_action = if is_checking {
        small_button(
            "settings-feishu-probe-cancel",
            tr("settings.feishu_cancel"),
            theme,
            move |host, _tx| {
                cancel_lens(host).cancel_feishu_probe();
            },
        )
    } else {
        small_button(
            "settings-feishu-probe",
            tr("settings.feishu_check"),
            theme,
            move |host, _tx| {
                probe_lens(host).start_feishu_probe();
            },
        )
    };
    let cli_edit_l = Rc::clone(&lens);
    let cli_chg_l = Rc::clone(&lens);
    let cli_item = setting_item::text_item(
        SettingItemMeta::new("settings-feishu-cli-path", tr("settings.feishu_cli_path"))
            .description(tr("settings.feishu_cli_path_description"))
            .stacked()
            .trailing_action(probe_action),
        &panel.core_form().feishu_cli_path,
        TextItemOptions::default(),
        theme,
        move |host| &mut cli_edit_l(host).core_form_mut().feishu_cli_path,
        move |host, _tx| {
            cli_chg_l(host).preview_draft();
        },
    );
    col()
        .w_full()
        .min_w(0.0)
        .pt(6.0)
        .gap(8.0)
        .child(el().w_full().h(1.0).fill(theme.rule))
        .child(cli_item)
        .child(
            text(probe_msg)
                .key("settings-feishu-probe-status")
                .font(theme.detail)
                .color(probe_color)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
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
            tr_fmt!(
                "settings.about_host_version",
                version => env!("CARGO_PKG_VERSION");
                "Pica"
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
                    tr_fmt!(
                        "settings.about_update_available_pair",
                        latest => check.latest,
                        current => check.current;
                        "Update available"
                    ),
                    theme.accent,
                )
            } else {
                (
                    tr_fmt!(
                        "settings.about_up_to_date_version",
                        version => check.current;
                        "Up to date"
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
///
/// Preserves immediate persistence (`apply_selected_prompt_edits` -> `settings.toml`)
/// while reusing the unified Setting Item text/custom controls.
pub(crate) fn ai_prompts_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let templates = &panel.draft().ai_prompts.templates;
    let form = panel.prompt_form();
    let selected_id = form.selected_id.as_deref();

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
        return root.child(
            text(tr("settings.ai_prompts_empty"))
                .key("settings-ai-prompts-empty")
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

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
                .on_press(move |host: &mut S, _tx: &mut Tx| {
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
        let prompt_field =
            |key: &'static str,
             label_key: &'static str,
             placeholder_key: Option<&'static str>,
             value: &TextEdit,
             proj: fn(&mut PromptEditorForm) -> &mut TextEdit| {
                let edit_l = Rc::clone(&lens);
                let chg_l = Rc::clone(&lens);
                col().grow(1.0).min_w(220.0).child(setting_item::text_item(
                    SettingItemMeta::new(key, tr(label_key)).stacked(),
                    value,
                    TextItemOptions {
                        placeholder: placeholder_key.map_or_else(String::new, tr),
                        ..TextItemOptions::default()
                    },
                    theme,
                    move |host| proj(edit_l(host).prompt_form_mut()),
                    move |host, _tx| {
                        chg_l(host).apply_selected_prompt_edits();
                    },
                ))
            };

        let body_edit_l = Rc::clone(&lens);
        let body_chg_l = Rc::clone(&lens);
        let body_input = text_input(&form.body, TextStyle::new(12.5, 420.0).lh(18.0))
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
            .on_edit(move |host| &mut body_edit_l(host).prompt_form_mut().body)
            .on_input_change(move |host, _tx| {
                body_chg_l(host).apply_selected_prompt_edits();
            });
        let body_item = setting_item::custom_item(
            SettingItemMeta::new(
                "settings-ai-prompt-body-wrap",
                tr("settings.ai_prompts_field_prompt"),
            )
            .stacked(),
            body_input,
            theme,
        );

        let mut editor = col()
            .key("settings-ai-prompt-editor")
            .w_full()
            .min_w(0.0)
            .gap(10.0)
            .pt(8.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule.alpha(0.6))
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .flex_wrap()
                    .gap(10.0)
                    .child(prompt_field(
                        "settings-ai-prompt-id",
                        "settings.ai_prompts_field_id",
                        None,
                        &form.id,
                        |f| &mut f.id,
                    ))
                    .child(prompt_field(
                        "settings-ai-prompt-name",
                        "settings.ai_prompts_field_name",
                        None,
                        &form.name,
                        |f| &mut f.name,
                    )),
            )
            .child(prompt_field(
                "settings-ai-prompt-desc",
                "settings.ai_prompts_field_description",
                None,
                &form.description,
                |f| &mut f.description,
            ))
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .flex_wrap()
                    .gap(10.0)
                    .child(prompt_field(
                        "settings-ai-prompt-output-dir",
                        "settings.ai_prompts_field_output_dir",
                        None,
                        &form.output_dir,
                        |f| &mut f.output_dir,
                    ))
                    .child(prompt_field(
                        "settings-ai-prompt-filename",
                        "settings.ai_prompts_field_filename",
                        None,
                        &form.filename,
                        |f| &mut f.filename,
                    )),
            )
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .flex_wrap()
                    .gap(10.0)
                    .child(prompt_field(
                        "settings-ai-prompt-frontmatter",
                        "settings.ai_prompts_field_frontmatter",
                        Some("settings.ai_prompts_field_frontmatter_hint"),
                        &form.frontmatter,
                        |f| &mut f.frontmatter,
                    ))
                    .child(prompt_field(
                        "settings-ai-prompt-headings",
                        "settings.ai_prompts_field_headings",
                        Some("settings.ai_prompts_field_headings_hint"),
                        &form.headings,
                        |f| &mut f.headings,
                    )),
            )
            .child(body_item);

        if let Some(err) = form.error.as_deref() {
            editor = editor.child(
                text(err.to_owned())
                    .key("settings-ai-prompt-error")
                    .role("alert")
                    .font(theme.detail)
                    .color(theme.error)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            );
        }

        editor = editor.child(
            text(tr("settings.ai_prompts_cli_hint"))
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        );
        root = root.child(editor);
    }

    root
}

fn section_heading_block(title: String, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(text(title).font(theme.heading_sm).color(theme.ink))
}

fn section_block(title: String, description: String, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(text(title).font(theme.heading_sm).color(theme.ink))
        .child(
            text(description)
                .font(theme.detail)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .wrap_anywhere(),
        )
}

/// Custom Syntax Rules launch card: summarizes configured global rules and
/// opens the independent Syntax Studio for full visual + TOML editing across
/// Global (`settings.toml`) and Workspace (`.pica-syntax.toml`) scopes.
pub(crate) fn custom_syntax_section<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    lens: PanelLens<S>,
) -> El {
    let custom = &panel.draft().custom_syntax;
    let inline_count = custom.inline.len();
    let block_count = custom.block.len();
    let report = pica_markdown::check_syntax_rules(custom);

    let l_global = Rc::clone(&lens);
    let l_ws = Rc::clone(&lens);

    let mut root = col()
        .key("settings-custom-syntax-section")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(tr("settings.section_custom_syntax"))
                        .font(theme.label_sm)
                        .color(theme.ink)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                )
                .child(
                    text(tr("settings.section_custom_syntax_description"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .w_full()
                        .min_w(0.0)
                        .wrap_anywhere(),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .gap(8.0)
                .child(crate::ui_kit::stat_pill(
                    tr("syntax_studio.custom_inline_group"),
                    inline_count.to_string(),
                    theme,
                ))
                .child(crate::ui_kit::stat_pill(
                    tr("syntax_studio.custom_block_group"),
                    block_count.to_string(),
                    theme,
                )),
        );

    if !report.is_safe() {
        let count = report.errors().count().to_string();
        root = root.child(
            crate::ui_kit::notice_banner(
                "settings-custom-syntax-conflict-note",
                tr_fmt!(
                    "syntax_studio.checker_blocking_summary",
                    count => count;
                    "Syntax rules have blocking conflicts."
                ),
                crate::ui_kit::Tone::Danger,
                theme,
            )
            .role("alert"),
        );
    }

    root.child(
        row()
            .w_full()
            .min_w(0.0)
            .flex_wrap()
            .items_center()
            .gap(8.0)
            .child(crate::ui_kit::action_chip(
                "settings-open-syntax-studio",
                tr("syntax_studio.open_studio"),
                crate::ui_kit::Tone::Primary,
                false,
                false,
                theme,
                move |host: &mut S| {
                    l_global(host).request_open_syntax_studio(
                        crate::syntax_studio::StudioLaunchTarget::CustomRules(
                            crate::syntax_studio::StudioScope::Global,
                        ),
                    );
                },
            ))
            .child(crate::ui_kit::action_chip(
                "settings-open-syntax-studio-workspace",
                tr("syntax_studio.open_workspace_scope"),
                crate::ui_kit::Tone::Subtle,
                false,
                false,
                theme,
                move |host: &mut S| {
                    l_ws(host).request_open_syntax_studio(
                        crate::syntax_studio::StudioLaunchTarget::CustomRules(
                            crate::syntax_studio::StudioScope::Workspace,
                        ),
                    );
                },
            )),
    )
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
        .on_press(on_press)
        .build(&theme.kit())
        .key(key.into())
}
