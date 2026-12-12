//! Extended Settings sections (General, Editor, Files, Git, Export, Keybindings,
//! Plugins with Feishu & Note Media config, and About with update check) plus
//! live section search and left-rail navigation for [`crate::settings`].
//!
//! 100% localized via `crate::i18n::{tr, text}` so English and Simplified Chinese
//! render cleanly with zero hardcoded UI prose.

mod about_prompts;
mod core_sections;
mod export_keybindings;
mod plugins;

use std::rc::Rc;

use pica_workbench::actions::rebindable_actions;
use pica_workbench::plugins::{OFFICIAL_PLUGINS, ids as plugin_ids};
use rune::{Color, El, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::i18n::tr;
use crate::settings::{PanelLens, SettingsPanel};
use crate::theme::{WorkbenchTheme, focus_color};

#[allow(unused_imports)]
pub(crate) use self::about_prompts::{about_section, ai_prompts_section, custom_syntax_section};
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
            Self::Plugins => {
                "plugins extensions feishu lark mermaid math pdf media github publish review pack toml sandbox layer 插件 扩展 飞书 审阅 沙箱 配置包"
            }
            Self::Statistics => {
                "statistics stats usage words lines reading time frequency media images videos audio pdf size workspace repository 统计 字数 行数 阅读时间 使用时长 频率 媒体 图片 视频 音频 仓库大小 工作区大小 存储 磁盘 空间 清理 空目录 统计数据 笔记数量 收纳 storage disk clean empty folders vault"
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
        if query.split_whitespace().nth(1).is_some() {
            return query
                .split_whitespace()
                .all(|part| self.matches_query(part));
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
        .pr(6.0)
        .scroll(rune::ScrollSpec::default());

    let mut group = None;

    let plugins = &panel.draft().plugins;
    for section in SettingsSection::ALL {
        if !section.is_visible_for(plugins) || !section.matches_query(query) {
            continue;
        }
        if query.trim().is_empty() && group != Some(section.group()) {
            rail = rail.child(
                text(tr(section.group()))
                    .font(theme.caption_strong)
                    .color(theme.muted)
                    .px(8.0)
                    .pt(if group.is_some() { 10.0 } else { 2.0 })
                    .pb(3.0)
                    .shrink_by(0.0),
            );
            group = Some(section.group());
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
        .shrink_by(0.0)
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

pub(super) fn section_heading_block(title: String, theme: WorkbenchTheme) -> El {
    col()
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(text(title).font(theme.heading_sm).color(theme.ink))
}

pub(super) fn section_block(title: String, description: String, theme: WorkbenchTheme) -> El {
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
