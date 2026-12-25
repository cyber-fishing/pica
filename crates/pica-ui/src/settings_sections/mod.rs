//! Extended Settings sections (General, Editor, Files, Git, Export, Keybindings,
//! Plugins with Feishu & Note Media config, and About with update check) plus
//! live section search and left-rail navigation for [`crate::settings`].
//!
//! 100% localized via `crate::i18n::{tr, text}` so English and Simplified Chinese
//! render cleanly with zero hardcoded UI prose.

mod about;
mod about_prompts;
mod core_sections;
mod export_keybindings;
mod plugins;
mod plugins_doctor_ui;

use std::rc::Rc;

use pica_workbench::actions::rebindable_actions;
use pica_workbench::plugins::{OFFICIAL_PLUGINS, PluginDescriptor, ids as plugin_ids};
use rune::{Color, El, Icon, Tx, col, icon, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::i18n::tr;
use crate::settings::{PanelLens, SettingsPanel};
use crate::theme::WorkbenchTheme;

#[allow(unused_imports)]
pub(crate) use self::about::about_section;
pub(crate) use self::about_prompts::{ai_prompts_section, custom_syntax_section};
#[allow(unused_imports)]
pub(crate) use self::core_sections::{editor_section, files_section, general_section};
#[allow(unused_imports)]
pub(crate) use self::export_keybindings::{export_section, keybindings_section};
#[allow(unused_imports)]
pub(crate) use self::plugins::plugins_section;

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
    /// Configurable AI Markdown publish templates and writing prompts (contributed when `ai_prompts` plugin is enabled).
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

static PLUGIN_ICON: Icon = Icon {
    name: "settings-plugin",
    view: 16.0,
    body: r#"<path d="M2 2h4.5v4.5H2zM2 9.5h4.5V14H2zM9.5 9.5H14V14H9.5zM9.5 4.25H14M11.75 2v4.5" fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.3"/>"#,
};

impl SettingsSection {
    /// Keep related destinations together, including when plugins are disabled.
    pub(crate) const ALL: [Self; 13] = [
        Self::General,
        Self::Appearance,
        Self::Typography,
        Self::Editor,
        Self::CustomSyntax,
        Self::Keybindings,
        Self::Files,
        Self::Backup,
        Self::Export,
        Self::Statistics,
        Self::AiPrompts,
        Self::Plugins,
        Self::About,
    ];

    fn glyph(self) -> &'static Icon {
        use rune_kit::glyphs;
        match self {
            Self::General => &crate::workbench_chrome::ICON_SETTINGS,
            Self::Appearance => &glyphs::EYEDROPPER,
            Self::Typography => &glyphs::CURSOR_TEXT,
            Self::Editor => &crate::status_chrome::ICON_PENCIL,
            Self::CustomSyntax => &glyphs::FILE_CODE,
            Self::Keybindings => &glyphs::KEYBOARD,
            Self::Files => &glyphs::FOLDER,
            Self::Backup => &crate::status_chrome::ICON_CLOUD_SYNC,
            Self::Export => &crate::status_chrome::ICON_EXTERNAL_LINK,
            Self::Statistics => &crate::usage_stats::ICON_STATS,
            Self::AiPrompts => &glyphs::FILE_TEXT,
            Self::Plugins => &PLUGIN_ICON,
            Self::About => &glyphs::INFO,
        }
    }

    const fn group(self) -> &'static str {
        match self {
            Self::General
            | Self::Appearance
            | Self::Typography
            | Self::Editor
            | Self::CustomSyntax
            | Self::Keybindings => "settings.group_writing",
            Self::Files | Self::Backup | Self::Export | Self::Statistics => {
                "settings.group_workspace"
            }
            Self::AiPrompts | Self::Plugins | Self::About => "settings.group_app",
        }
    }

    /// Dynamic visibility gate so official plugins contribute their own Settings
    /// section only while enabled.
    #[must_use]
    pub(crate) fn is_visible_for(self, plugins: &pica_settings::PluginSettings) -> bool {
        match self {
            Self::Backup => plugins.enabled(plugin_ids::BACKUP_SYNC),
            Self::AiPrompts => plugins.enabled(plugin_ids::AI_PROMPTS),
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
                "editor markdown view live source wysiwyg spell grammar dictionary 编辑器 视图 实时预览 只读 阅读 源码 拼写 语法 词典"
            }
            Self::Files => {
                "files open click preview autosave delay assets folder 文件 自动保存 延迟 资源目录 双击 单击 预览 自动保存延迟"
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
            Self::Plugins => "plugins extensions 插件 扩展",
            Self::Statistics => {
                "statistics stats usage words lines reading time frequency media images videos audio pdf size workspace repository 统计 字数 行数 阅读时间 使用时长 频率 媒体 图片 视频 音频 仓库大小 工作区大小 存储 磁盘 空间 清理 空目录 统计数据 笔记数量 收纳 storage disk clean empty folders vault"
            }
            Self::About => {
                "about version update release github download automatic cli skill 关于 版本 更新 下载 升级 自动检查 命令行"
            }
        }
    }

    // Match all terms on one row. A category prefix such as "快捷键" only
    // selects the section and must not exclude the individual action rows.
    fn row_matches(self, query: &str, fields: &[&str]) -> bool {
        query.split_whitespace().all(|term| {
            let term = term.to_ascii_lowercase();
            self.keywords().contains(&term)
                || self.label().to_ascii_lowercase().contains(&term)
                || fields
                    .iter()
                    .any(|s| s.to_ascii_lowercase().contains(&term))
        })
    }

    fn matches_plugin(query: &str, plugin: &PluginDescriptor) -> bool {
        let aliases = match plugin.id {
            plugin_ids::FEISHU => "lark 飞书",
            plugin_ids::AGENT_REVIEW => "审阅",
            plugin_ids::AI_PROMPTS => "ai prompt template 模板 提示词 发布",
            plugin_ids::MERMAID => "图表",
            plugin_ids::MATH_PREVIEW => "公式",
            plugin_ids::NOTE_MEDIA | plugin_ids::MEDIA_PREVIEW => "媒体",
            plugin_ids::BACKUP_SYNC => "备份 同步",
            _ => "",
        };
        Self::Plugins.row_matches(
            query,
            &[
                plugin.id,
                &tr(plugin.title_key),
                &tr(plugin.description_key),
                aliases,
            ],
        )
    }

    #[must_use]
    pub(crate) fn matches_query(self, query: &str) -> bool {
        if self.row_matches(query, &[]) {
            return true;
        }
        match self {
            Self::Plugins => {
                self.row_matches(query, &[PACK_TERMS])
                    || self.row_matches(query, &[SANDBOX_TERMS])
                    || OFFICIAL_PLUGINS
                        .iter()
                        .any(|p| Self::matches_plugin(query, p))
            }
            Self::Keybindings => rebindable_actions()
                .iter()
                .any(|action| self.row_matches(query, &[action.id, &tr(action.title_key)])),
            _ => false,
        }
    }

    fn matches_shortcut(
        panel: &SettingsPanel,
        action: &pica_workbench::actions::ActionSpec,
        title: &str,
    ) -> bool {
        let query = panel.search_query().trim();
        if query.is_empty() {
            return true;
        }
        let kb = panel.keybindings();
        let label = kb.label(action.id).unwrap_or_default();
        let spec = kb.chord(action.id).map(|c| c.to_spec()).unwrap_or_default();
        Self::Keybindings.row_matches(
            query,
            &[action.id, title, &label, &spec, &spec.replace('-', "+")],
        )
    }

    pub(crate) fn matches_panel(self, panel: &SettingsPanel) -> bool {
        let query = panel.search_query();
        if self == Self::Keybindings && !query.trim().is_empty() {
            return rebindable_actions()
                .into_iter()
                .any(|action| Self::matches_shortcut(panel, action, &tr(action.title_key)));
        }
        self.matches_query(query)
            || (self == Self::Plugins
                && (panel.pack_registry().packs().iter().any(|pack| {
                    self.row_matches(
                        query,
                        &[PACK_TERMS, &pack.id, &pack.name, &pack.description],
                    )
                }) || panel.sandbox_plugin_summaries().iter().any(|summary| {
                    let m = &summary.manifest;
                    self.row_matches(query, &[SANDBOX_TERMS, &m.id, &m.name, &m.description])
                })))
    }
}

const PACK_TERMS: &str = "pack toml layer0 配置包";
const SANDBOX_TERMS: &str = "sandbox layer1 沙箱";

/// Builds the left navigation rail (visible concrete sections matching the live query).
pub(crate) fn navigation_rail<S: 'static>(
    panel: &SettingsPanel,
    theme: WorkbenchTheme,
    short: bool,
    lens: PanelLens<S>,
) -> El {
    let query = panel.search_query();
    let active = panel.effective_section();
    let mut rail = col()
        .key("settings-nav-rail")
        .role("navigation")
        .label(tr("settings.title"))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .gap(2.0)
        .pr(2.0)
        .scroll(rune::ScrollSpec::default());

    let mut group = None;

    let plugins = &panel.draft().plugins;
    for section in SettingsSection::ALL {
        if !section.is_visible_for(plugins) || !section.matches_panel(panel) {
            continue;
        }
        if query.trim().is_empty() && group != Some(section.group()) {
            rail = rail.child(
                text(tr(section.group()))
                    .font(theme.caption_strong)
                    .color(theme.muted)
                    .px(8.0)
                    .pt(if group.is_some() && !short { 15.0 } else { 2.0 })
                    .pb(3.0)
                    .shrink_by(0.0),
            );
            group = Some(section.group());
        }
        let sec_lens = Rc::clone(&lens);
        rail = rail.child(nav_item(
            section,
            active == Some(section),
            short,
            theme,
            move |host| sec_lens(host).set_active_section(section),
        ));
    }
    rune_kit::ScrollBar::scroll_bar(rail, &theme.kit())
}

fn nav_item<S: 'static>(
    section: SettingsSection,
    selected: bool,
    short: bool,
    theme: WorkbenchTheme,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let label = section.label();
    crate::ui_kit::button_base(section.nav_key(), label.clone(), theme)
        .checked(selected)
        .w_full()
        .min_h(if short { 29.0 } else { 34.0 })
        .gap(10.0)
        .shrink_by(0.0)
        .px(10.0)
        .items_center()
        .radius(6.0)
        .fill(if selected {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .on_press(move |host: &mut S, tx: &mut Tx| {
            on_press(host);
            tx.scroll_to_instant(crate::settings::SETTINGS_BODY_KEY, 0.0, 0.0);
        })
        .child(
            icon(section.glyph(), 16.0)
                .color(if selected { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
        .child(
            text(label)
                .min_w(0.0)
                .truncate()
                .font(if selected { theme.ui_strong } else { theme.ui })
                .color(if selected { theme.ink } else { theme.muted })
                .a11y_hidden(),
        )
}

pub(super) fn section_heading_block(title: String, theme: WorkbenchTheme) -> El {
    let h2_size = (theme.title.size * 0.80).max(theme.heading_md.size + 1.5);
    let h2_lh = (h2_size * 1.35).round();
    col().w_full().min_w(0.0).gap(18.0).child(
        text(title)
            .role("heading")
            .level(2)
            .font(rune::TextStyle::new(h2_size, 580.0).lh(h2_lh))
            .color(theme.ink),
    )
}

pub(super) fn section_block(title: String, description: String, theme: WorkbenchTheme) -> El {
    let h2_size = (theme.title.size * 0.80).max(theme.heading_md.size + 1.5);
    let h2_lh = (h2_size * 1.35).round();
    col().w_full().min_w(0.0).gap(16.0).child(
        col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                text(title)
                    .role("heading")
                    .level(2)
                    .font(rune::TextStyle::new(h2_size, 580.0).lh(h2_lh))
                    .color(theme.ink),
            )
            .child(
                text(description)
                    .font(theme.detail)
                    .color(theme.muted)
                    .w_full()
                    .min_w(0.0)
                    .wrap_anywhere(),
            ),
    )
}

pub(super) fn small_button<S: 'static>(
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
