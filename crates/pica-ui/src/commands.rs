//! The Rune-native command palette over the existing workbench window state.
//!
//! The registry is closed: every stable ID maps to an existing [`WindowHost`]
//! transition or to a [`CommandEffect`] the native shell performs (open a
//! window, show find/search, run quit consent). The palette owns only its
//! query, ranking and selection; document text, tabs, history and window
//! opening stay in `pica-workbench` and the host.

use std::rc::Rc;

use pica_editor::{ProjectionPolicy, commands::InlineFormat};
use pica_workbench::actions as wb_actions;
use pica_workbench::plugins::ids as plugin_ids;
use pica_workspace::fuzzy_match;
use rune::{
    Color, Cx, El, InputMode, Key, KeyEvent, ScrollSpec, TextEdit, Tx, col, el, row, text,
    text_input,
};

use crate::feishu_panel::FeishuCommand;
use crate::i18n::{tr, tr_fmt};
use crate::state::{WindowHost, WorkbenchRead};
use crate::theme::{WorkbenchTheme, focus_color};
use crate::ui_kit::{SpotlightConfig, SpotlightDismiss, empty_state, spotlight_modal};

/// Root overlay key of the palette.
pub const PALETTE_KEY: &str = "command-palette";
/// Key of the palette's search field.
pub const QUERY_KEY: &str = "command-palette-query";
/// Key of the scrolled command list.
pub const LIST_KEY: &str = "command-palette-list";
/// Key of the no-match guidance.
pub const EMPTY_KEY: &str = "command-palette-empty";
/// Why document commands are unavailable.
pub const NO_DOCUMENT_REASON: &str = "Open a Markdown document first.";
/// Why Undo is unavailable.
pub const NOTHING_TO_UNDO_REASON: &str = "Nothing to undo.";
/// Why Redo is unavailable.
pub const NOTHING_TO_REDO_REASON: &str = "Nothing to redo.";
/// Why plugin-owned commands are unavailable when their plugin is off.
pub const PLUGIN_DISABLED_REASON: &str = "Enable the corresponding plugin in Settings.";
/// Why workspace-level commands are unavailable on the Welcome Launcher.
pub const NO_WORKSPACE_REASON: &str = "Open a workspace folder first.";
/// Why directory-wide commands are unavailable in Single-File or Quick-Note mode.
pub const WORKSPACE_ONLY_REASON: &str = "Available only in Workspace mode.";
/// Why Markdown-specific commands are unavailable on plain-text/code tabs.
pub const MARKDOWN_ONLY_REASON: &str = "Available only on Markdown documents.";
/// Why mutating commands are unavailable while the active pane is read-only.
pub const READ_ONLY_REASON: &str = "Not available in read-only mode.";

/// Host work requested by the palette instead of performed by it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandEffect {
    /// Open another native window on the same workspace.
    NewWindow,
    /// Show workspace search.
    WorkspaceSearch,
    /// Show find for the active document.
    Find,
    /// Show the settings page.
    Settings,
    /// Show the independent Syntax Studio page.
    OpenSyntaxStudio,
    /// Ask the host to run its existing quit-consent flow.
    Quit,
    /// Open Quick Open file switcher.
    QuickOpen,
    /// Open folder picker for another workspace.
    OpenFolder,
    /// Create a new Markdown note in the workspace.
    NewNote,
    /// Split active editor pane to the right.
    SplitRight,
    /// Cycle focus to the next split pane.
    FocusNextPane,
    /// Reopen the most recently closed tab.
    ReopenClosedTab,
    /// Toggle sidebar collapse.
    ToggleSidebar,
    /// Toggle the Notification Center popover.
    ToggleNotifications,
    /// Open the Folder Browser view.
    OpenFolders,
    /// Open the Workspace Problems page.
    OpenProblems,
    /// Open the Glossary Vault browser modal.
    OpenGlossaryBrowser,
    /// Open the Agent Review Center page.
    OpenReview,
    /// Open the `#425` Artifact history, diff & restore viewer.
    OpenArtifacts,
    /// Toggle the persistent Agent/MCP Read-Only Safety Lock.
    ToggleAgentReadOnly,
    /// Focus the Backup & Sync sidebar (`pica-sync`).
    OpenSync,
    /// Focus the Static Site Publish sidebar.
    OpenPublish,
    /// Open OS file picker to import and insert media into the active Markdown note.
    InsertMedia,
    /// Open Settings → Statistics Media Vault consolidation controls.
    CollectMedia,
    /// Prune empty folders off-thread inside the active workspace.
    CleanEmptyFolders,
    /// Open single-document Export dialog.
    ExportDocument,
    /// Start Static Site Export flow.
    ExportSite,
    /// Open Site Visibility manager dialog.
    ManageSiteVisibility,
    /// Open Publish Website wizard.
    PublishSite,
    /// Open GitHub Docs publish flow.
    PublishGitHubDocs,
    /// Open GitHub Sign-in flow.
    GitHubSignIn,
    /// Open Create GitHub Repo modal.
    GitHubCreateRepo,
    /// Dispatch a Feishu command (`feishu.*`).
    Feishu(FeishuCommand),
    /// Print the active Markdown or PDF document via Rune's OS print dialog.
    PrintDocument,
    /// Toggle the live Rune frame & cache performance monitor HUD.
    TogglePerfMonitor,
    /// Open the code-block language picker for the fenced code block at the caret.
    OpenCodeLanguagePicker,
    /// Toggle the right-dock W3C Comments sidebar.
    ToggleComments,
    /// Anchor a new W3C sidecar comment to the current text selection.
    AddComment,
}

const NO_WS: u8 = 1 << 0;
const WS_ONLY: u8 = 1 << 1;
const NO_DOC: u8 = 1 << 2;
const MD_ONLY: u8 = 1 << 3;
const NO_RO: u8 = 1 << 4;

#[derive(Clone, Copy, Debug)]
struct CommandMeta {
    id: &'static str,
    i18n_key: Option<&'static str>,
    flags: u8,
    plugin: Option<&'static str>,
    effect: Option<CommandEffect>,
}

/// Immutable registry metadata: identity, English title, searchable aliases
/// (including CJK terms) and per-platform shortcut labels.
#[derive(Clone, Copy, Debug)]
pub struct CommandSpec {
    /// The registered identity.
    pub command: CommandId,
    /// The visible English title.
    pub title: &'static str,
    /// Aliases searched beside the title.
    pub keywords: &'static str,
    /// macOS shortcut label, empty when unbound.
    pub mac: &'static str,
    /// Linux/Windows shortcut label, empty when unbound.
    pub other: &'static str,
}

/// Single-source command registry macro generating [`CommandId`], [`CommandId::ALL`],
/// [`COMMANDS`], stable IDs, i18n keys, availability rules, and effect dispatch
/// from one authoritative table.
macro_rules! registry {
    ($(
        $variant:ident : $id:expr, $title:literal, $keywords:literal, ($mac:literal, $other:literal), $i18n:expr, $flags:expr, $plugin:expr, $effect:expr;
    )+) => {
        /// A stable command identity; IDs never change.
        #[repr(usize)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum CommandId {
            $($variant,)+
        }

        const COMMAND_COUNT: usize = [$(CommandId::$variant),+].len();

        impl CommandId {
            /// Every command in palette order.
            pub const ALL: [Self; COMMAND_COUNT] = [$(Self::$variant),+];

            /// The exact, stable command ID.
            pub fn id(self) -> &'static str {
                COMMAND_META[self as usize].id
            }

            /// Resolves an exact ID, case-insensitively, around surrounding whitespace.
            pub fn from_id(id: &str) -> Option<Self> {
                let needle = id.trim();
                Self::ALL
                    .into_iter()
                    .find(|command| command.id().eq_ignore_ascii_case(needle))
            }

            const fn index(self) -> usize {
                self as usize
            }

            const fn meta(self) -> &'static CommandMeta {
                &COMMAND_META[self as usize]
            }
        }

        static COMMAND_META: [CommandMeta; COMMAND_COUNT] = [$(
            CommandMeta {
                id: $id,
                i18n_key: $i18n,
                flags: $flags,
                plugin: $plugin,
                effect: $effect,
            }
        ),+];

        /// The closed command registry, in display order.
        pub static COMMANDS: [CommandSpec; COMMAND_COUNT] = [$(
            CommandSpec {
                command: CommandId::$variant,
                title: $title,
                keywords: $keywords,
                mac: $mac,
                other: $other,
            }
        ),+];
    };
}

registry![
    Save: "workbench.save_document", "Save", "保存 save persist", ("⌘S", "Ctrl+S"), Some("menu.save"), 0, None, None;
    NewWindow: "workbench.new_window", "New window", "新建窗口 window", ("", ""), Some("menu.new_window"), WS_ONLY | NO_DOC, None, Some(CommandEffect::NewWindow);
    SourceProjection: "editor.projection.source", "Source projection", "源码 原文 source raw", ("", ""), Some("settings.markdown_view_source"), MD_ONLY, None, None;
    LiveProjection: "editor.projection.live", "Live projection", "实时 预览 live preview wysiwyg", ("", ""), Some("settings.markdown_view_live"), MD_ONLY, None, None;
    ReadingProjection: "editor.projection.reading", "Read-only mode", "只读 锁定 阅读 read only lock reading", ("", ""), Some("settings.markdown_view_reading"), MD_ONLY, None, None;
    Undo: "edit.undo", "Undo", "撤销 undo", ("⌘Z", "Ctrl+Z"), Some("menu.undo"), 0, None, None;
    Redo: "edit.redo", "Redo", "重做 redo", ("⇧⌘Z", "Ctrl+Shift+Z"), Some("menu.redo"), 0, None, None;
    SelectAll: "edit.select_all", "Select all", "全选 select all", ("⌘A", "Ctrl+A"), Some("menu.select_all"), 0, None, None;
    WorkspaceSearch: "workbench.search_workspace", "Search workspace", "工作区搜索 搜索 search", ("", ""), Some("menu.search_workspace"), WS_ONLY | NO_DOC, None, Some(CommandEffect::WorkspaceSearch);
    Find: "editor.find", "Find in document", "查找 find search", ("⌘F", "Ctrl+F"), Some("menu.find"), 0, None, Some(CommandEffect::Find);
    Settings: "workbench.settings", "Settings", "设置 偏好 settings preferences", ("⌘,", "Ctrl+,"), Some("settings.title"), NO_WS | NO_DOC, None, Some(CommandEffect::Settings);
    OpenSyntaxStudio: "workbench.syntax_studio", "Syntax Studio", "语法工作台 语法样式 自定义语法 syntax style studio", ("", ""), Some("syntax_studio.title"), NO_WS | NO_DOC, None, Some(CommandEffect::OpenSyntaxStudio);
    CloseTab: "workbench.close_tab", "Close tab", "关闭标签 close tab", ("⌘W", "Ctrl+W"), Some("menu.close_tab"), 0, None, None;
    Quit: "workbench.quit", "Quit Pica", "退出 quit exit", ("⌘Q", "Ctrl+Q"), Some("menu.quit"), NO_WS | NO_DOC, None, Some(CommandEffect::Quit);
    QuickOpen: "workbench.quick_open", "Quick open file", "快速打开 跳转 quick open", ("⌘P", "Ctrl+P"), Some("menu.go_to_file"), WS_ONLY | NO_DOC, None, Some(CommandEffect::QuickOpen);
    OpenFolder: "workbench.open_folder", "Open folder", "打开目录 folder directory", ("⌘O", "Ctrl+O"), Some("menu.open_folder"), NO_WS | NO_DOC, None, Some(CommandEffect::OpenFolder);
    NewNote: "file.new_markdown", "New Markdown note", "新建笔记 文档 create note", ("⌘N", "Ctrl+N"), Some("menu.new_file"), NO_WS | NO_DOC, None, Some(CommandEffect::NewNote);
    SplitRight: "pane.split_right", "Split editor right", "分屏 拆分 split pane", ("⌘\\", "Ctrl+\\"), Some("menu.split_right"), 0, None, Some(CommandEffect::SplitRight);
    FocusNextPane: "pane.focus_next", "Focus next pane", "切换分屏 next pane", ("⌥⌘→", "Ctrl+Alt+Right"), Some("menu.focus_next_pane"), 0, None, Some(CommandEffect::FocusNextPane);
    ReopenClosedTab: "tab.reopen_closed", "Reopen closed tab", "恢复标签 reopen tab", ("⇧⌘T", "Ctrl+Shift+T"), Some("menu.reopen_closed_tab"), NO_DOC, None, Some(CommandEffect::ReopenClosedTab);
    ToggleSidebar: "workbench.toggle_sidebar", "Toggle sidebar", "侧边栏 sidebar", ("⇧⌘B", "Ctrl+Shift+B"), Some("menu.toggle_sidebar"), WS_ONLY | NO_DOC, None, Some(CommandEffect::ToggleSidebar);
    ToggleComments: "workbench.toggle_comments", "Toggle comments", "批注 评论 侧栏 comments sidebar", ("", ""), Some("menu.toggle_comments"), NO_DOC, None, Some(CommandEffect::ToggleComments);
    AddComment: "editor.add_comment", "Add comment", "添加批注 新建批注 评论 add comment annotate", ("", ""), Some("menu.add_comment"), MD_ONLY, None, Some(CommandEffect::AddComment);
    ToggleNotifications: "workbench.notifications", "Notifications", "通知中心 notifications", ("⇧⌘N", "Ctrl+Shift+N"), Some("menu.view_notifications"), NO_DOC, None, Some(CommandEffect::ToggleNotifications);
    OpenFolders: "workbench.folders", "Browse folders", "目录画廊 browse gallery", ("", ""), Some("activity.folders"), WS_ONLY | NO_DOC, None, Some(CommandEffect::OpenFolders);
    OpenProblems: "workbench.problems", "Problems", "问题 诊断 lints problems", ("", ""), Some("problems.title"), WS_ONLY | NO_DOC, Some(plugin_ids::MARKDOWN_CHECKS), Some(CommandEffect::OpenProblems);
    OpenGlossaryBrowser: "workbench.glossary", "Glossary vault", "词库 术语 名词解释 glossary terms vocabulary", ("", ""), Some("glossary_browser.title"), WS_ONLY | NO_DOC, None, Some(CommandEffect::OpenGlossaryBrowser);
    OpenReview: "workbench.review", "Agent review", "代理审查 review proposals", ("", ""), Some("review.title"), WS_ONLY | NO_DOC, Some(plugin_ids::AGENT_REVIEW), Some(CommandEffect::OpenReview);
    OpenArtifacts: "workbench.artifacts", "Artifacts & history", "制品 历史 版本 对比 恢复 artifacts history diff restore", ("", ""), Some("menu.artifacts"), WS_ONLY | NO_DOC, None, Some(CommandEffect::OpenArtifacts);
    ToggleAgentReadOnly: "workbench.toggle_agent_read_only", "Toggle Agent read-only lock", "只读 安全锁 锁定 agent read only lock safety mcp", ("", ""), Some("menu.agent_read_only"), NO_WS | NO_DOC, None, Some(CommandEffect::ToggleAgentReadOnly);
    OpenSync: "workbench.sync", "Backup & Sync", "备份 同步 快照 backup sync snapshot", ("", ""), Some("activity.sync"), WS_ONLY | NO_DOC, None, Some(CommandEffect::OpenSync);
    OpenPublish: "workbench.publish", "Publish panel", "发布面板 publish targets", ("", ""), Some("activity.publish"), WS_ONLY | NO_DOC, Some(plugin_ids::SITE_PUBLISHING), Some(CommandEffect::OpenPublish);
    FormatDocument: wb_actions::FORMAT_DOCUMENT_ID, "Format document", "格式化 排版 format", ("⌥⇧F", "Alt+Shift+F"), None, MD_ONLY, Some(plugin_ids::FORMATTER), None;
    ToggleDraft: wb_actions::TOGGLE_DRAFT_ID, "Toggle draft status", "草稿 状态 draft frontmatter", ("", ""), None, MD_ONLY, Some(plugin_ids::WORKSPACE_TOOLS), None;
    ToggleBold: "editor.bold", "Bold", "加粗 bold strong", ("⌘B", "Ctrl+B"), Some("menu.bold"), MD_ONLY | NO_RO, None, None;
    ToggleItalic: "editor.italic", "Italic", "斜体 italic emphasis", ("⌘I", "Ctrl+I"), Some("menu.italic"), MD_ONLY | NO_RO, None, None;
    ToggleCode: "editor.code", "Inline code", "行内代码 code", ("⌘E", "Ctrl+E"), Some("menu.inline_code"), MD_ONLY | NO_RO, None, None;
    ToggleStrikethrough: "editor.strikethrough", "Strikethrough", "删除线 strikethrough", ("⇧⌘X", "Ctrl+Shift+X"), Some("menu.strikethrough"), MD_ONLY | NO_RO, None, None;
    ToggleHighlight: "editor.highlight", "Highlight", "高亮 荧光笔 highlight mark", ("⇧⌘H", "Ctrl+Shift+H"), Some("menu.highlight"), MD_ONLY | NO_RO, None, None;
    InsertLink: "editor.insert_link", "Insert link", "插入链接 链接 link url", ("⇧⌘K", "Ctrl+Shift+K"), Some("menu.insert_link"), MD_ONLY | NO_RO, None, None;
    SetParagraph: "editor.heading.0", "Paragraph", "正文 段落 普通文本 paragraph body", ("⌥⌘0", "Ctrl+Alt+0"), Some("menu.paragraph"), MD_ONLY | NO_RO, None, None;
    SetHeading1: "editor.heading.1", "Heading 1", "一级标题 标题 heading h1", ("⌥⌘1", "Ctrl+Alt+1"), Some("menu.heading_1"), MD_ONLY | NO_RO, None, None;
    SetHeading2: "editor.heading.2", "Heading 2", "二级标题 标题 heading h2", ("⌥⌘2", "Ctrl+Alt+2"), Some("menu.heading_2"), MD_ONLY | NO_RO, None, None;
    SetHeading3: "editor.heading.3", "Heading 3", "三级标题 标题 heading h3", ("⌥⌘3", "Ctrl+Alt+3"), Some("menu.heading_3"), MD_ONLY | NO_RO, None, None;
    SetHeading4: "editor.heading.4", "Heading 4", "四级标题 标题 heading h4", ("⌥⌘4", "Ctrl+Alt+4"), Some("menu.heading_4"), MD_ONLY | NO_RO, None, None;
    SetHeading5: "editor.heading.5", "Heading 5", "五级标题 标题 heading h5", ("⌥⌘5", "Ctrl+Alt+5"), Some("menu.heading_5"), MD_ONLY | NO_RO, None, None;
    SetHeading6: "editor.heading.6", "Heading 6", "六级标题 标题 heading h6", ("⌥⌘6", "Ctrl+Alt+6"), Some("menu.heading_6"), MD_ONLY | NO_RO, None, None;
    ToggleUnorderedList: "editor.list.unordered", "Bulleted list", "无序列表 项目符号 bullet unordered list ul", ("⇧⌘8", "Ctrl+Shift+8"), Some("menu.unordered_list"), MD_ONLY | NO_RO, None, None;
    ToggleOrderedList: "editor.list.ordered", "Numbered list", "有序列表 编号列表 ordered numbered list ol", ("⇧⌘7", "Ctrl+Shift+7"), Some("menu.ordered_list"), MD_ONLY | NO_RO, None, None;
    ToggleTaskList: "editor.list.task", "Task list", "任务列表 待办 todo checkbox task list", ("⇧⌘9", "Ctrl+Shift+9"), Some("menu.task_list"), MD_ONLY | NO_RO, None, None;
    ToggleTaskCheckbox: "editor.task.toggle", "Toggle task checkbox", "勾选 完成 切换任务 toggle task checkbox done", ("⌘↵", "Ctrl+Enter"), Some("menu.toggle_task"), MD_ONLY | NO_RO, None, None;
    ToggleBlockquote: "editor.blockquote", "Blockquote", "引用 引用块 quote blockquote", ("⇧⌘.", "Ctrl+Shift+."), Some("menu.blockquote"), MD_ONLY | NO_RO, None, None;
    InsertTable: "editor.insert.table", "Insert table", "插入表格 表格 table grid", ("", ""), Some("menu.insert_table"), MD_ONLY | NO_RO, None, None;
    InsertCodeBlock: "editor.insert.code_block", "Insert code block", "插入代码块 代码块 code block fence", ("", ""), Some("menu.insert_code_block"), MD_ONLY | NO_RO, None, None;
    InsertMathBlock: "editor.insert.math_block", "Insert math block", "插入公式块 数学公式 math latex equation", ("", ""), Some("menu.insert_math_block"), MD_ONLY | NO_RO, None, None;
    InsertHorizontalRule: "editor.insert.horizontal_rule", "Insert horizontal rule", "插入分隔线 分割线 divider hr horizontal rule", ("", ""), Some("menu.insert_horizontal_rule"), MD_ONLY | NO_RO, None, None;
    SetCodeBlockLanguage: "editor.code_block.language", "Change code language", "切换代码块语言 代码语言 syntax language fence", ("", ""), Some("code.change_language"), MD_ONLY | NO_RO, None, Some(CommandEffect::OpenCodeLanguagePicker);
    InsertMedia: wb_actions::INSERT_MEDIA_ID, "Insert image or media", "插入图片 媒体 音频 视频 insert media image", ("", ""), None, MD_ONLY | NO_RO, Some(plugin_ids::NOTE_MEDIA), Some(CommandEffect::InsertMedia);
    CollectMedia: "media.collect", "Consolidate scattered media into vault", "收纳 整理 散落 媒体 图片 资源库 collect consolidate vault media", ("", ""), Some("media_vault.command_collect"), WS_ONLY | NO_DOC, None, Some(CommandEffect::CollectMedia);
    CleanEmptyFolders: "workspace.clean_empty_folders", "Clean up empty folders", "清理 空文件夹 空目录 整理 clean empty folders directories prune", ("", ""), Some("workspace_clean.command_title"), WS_ONLY | NO_DOC, None, Some(CommandEffect::CleanEmptyFolders);
    ExportDocument: wb_actions::EXPORT_DOCUMENT_ID, "Export document", "导出文档 pandoc typst pdf docx", ("⇧⌘E", "Ctrl+Shift+E"), None, MD_ONLY, Some(plugin_ids::DOCUMENT_EXPORT), Some(CommandEffect::ExportDocument);
    ExportSite: "site.export", "Export website", "导出网站 static site", ("", ""), None, WS_ONLY | NO_DOC, Some(plugin_ids::SITE_PUBLISHING), Some(CommandEffect::ExportSite);
    ManageSiteVisibility: wb_actions::SITE_TOGGLE_VISIBILITY_ID, "Manage site visibility", "网站可见性 visibility", ("", ""), None, WS_ONLY | NO_DOC, Some(plugin_ids::SITE_PUBLISHING), Some(CommandEffect::ManageSiteVisibility);
    PublishSite: wb_actions::SITE_PUBLISH_ID, "Publish website", "发布网站 deploy site", ("", ""), None, WS_ONLY | NO_DOC, Some(plugin_ids::SITE_PUBLISHING), Some(CommandEffect::PublishSite);
    PublishGitHubDocs: wb_actions::SITE_PUBLISH_GITHUB_DOCS_ID, "Publish GitHub docs", "发布文档 github pages", ("", ""), None, WS_ONLY | NO_DOC, Some(plugin_ids::SITE_PUBLISHING), Some(CommandEffect::PublishGitHubDocs);
    GitHubSignIn: wb_actions::GITHUB_SIGN_IN_ID, "Sign in to GitHub", "登录账号 github auth", ("", ""), None, NO_WS | NO_DOC, Some(plugin_ids::GITHUB), Some(CommandEffect::GitHubSignIn);
    GitHubCreateRepo: wb_actions::GITHUB_CREATE_REPOSITORY_ID, "Create GitHub repository", "创建仓库 github repo", ("", ""), None, WS_ONLY | NO_DOC, Some(plugin_ids::GITHUB), Some(CommandEffect::GitHubCreateRepo);
    FeishuImport: wb_actions::FEISHU_IMPORT_ID, "Feishu: Import doc", "飞书导入 feishu lark import", ("", ""), None, NO_DOC, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Import));
    FeishuLink: wb_actions::FEISHU_LINK_ID, "Feishu: Link note", "飞书关联 feishu lark link", ("", ""), None, 0, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Link));
    FeishuCreate: wb_actions::FEISHU_CREATE_ID, "Feishu: Create online doc", "飞书创建 feishu lark create", ("", ""), None, 0, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Create));
    FeishuSync: wb_actions::FEISHU_SYNC_ID, "Feishu: Sync note", "飞书同步 feishu lark sync", ("", ""), None, 0, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Sync));
    FeishuDiff: wb_actions::FEISHU_DIFF_ID, "Feishu: View diff", "飞书对比 feishu lark diff", ("", ""), None, 0, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Diff));
    FeishuUnlink: wb_actions::FEISHU_UNLINK_ID, "Feishu: Unlink note", "飞书解绑 feishu lark unlink", ("", ""), None, 0, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Unlink));
    PrintDocument: "file.print", "Print document", "打印 print pdf", ("", ""), Some("menu.print"), 0, None, Some(CommandEffect::PrintDocument);
    TogglePerfMonitor: "developer.toggle_perf_monitor", "Toggle performance monitor", "性能监视器 帧率 调试 perf monitor fps", ("", ""), Some("menu.toggle_perf_monitor"), NO_WS | NO_DOC, None, Some(CommandEffect::TogglePerfMonitor);
];

impl CommandSpec {
    /// The shortcut label for this platform, or `None` when unbound.
    pub fn shortcut(&self) -> Option<&'static str> {
        let label = if cfg!(any(target_os = "macos", target_os = "ios")) {
            self.mac
        } else {
            self.other
        };
        (!label.is_empty()).then_some(label)
    }

    /// Localized visible title for the active UI language.
    #[must_use]
    pub fn display_title(&self) -> String {
        if let Some(action) = wb_actions::action_by_id(self.command.id()) {
            return action.title();
        }
        self.command
            .meta()
            .i18n_key
            .map_or_else(|| self.title.to_owned(), tr)
    }

    fn haystack(&self) -> String {
        format!(
            "{} {} {} {}",
            self.title,
            self.display_title(),
            self.keywords,
            self.command.id()
        )
    }
}

/// Resolves a command against the active window's real session & plugin state:
/// `Ok(())` when it may run, otherwise the reason it is inert.
pub fn availability(state: &impl WorkbenchRead, command: CommandId) -> Result<(), &'static str> {
    let meta = command.meta();
    if !state.has_workspace() {
        return if meta.flags & NO_WS != 0 {
            Ok(())
        } else {
            Err(NO_WORKSPACE_REASON)
        };
    }
    if !state.is_workspace_mode() && meta.flags & WS_ONLY != 0 {
        return Err(WORKSPACE_ONLY_REASON);
    }
    if let Some(plugin_id) = meta.plugin
        && !state
            .window()
            .settings_panel
            .applied_settings()
            .plugins
            .enabled(plugin_id)
    {
        return Err(PLUGIN_DISABLED_REASON);
    }

    let active_id = state.active_document();
    let is_markdown = active_id
        .and_then(|id| state.document_path(id))
        .is_none_or(pica_workspace::WorkspacePath::is_markdown);
    let doc_and_pane = active_id.and_then(|id| state.document_and_pane(id));
    let is_read_only = doc_and_pane.is_some_and(|(_, pane)| pane.projection().is_read_only());
    let Some((document, _)) = doc_and_pane else {
        if meta.flags & NO_DOC != 0 {
            return Ok(());
        }
        return match command {
            CommandId::PrintDocument
                if matches!(
                    crate::workbench_chrome::effective_surface(state.window()),
                    crate::workbench_host::ActiveSurface::Pdf(_)
                ) =>
            {
                Ok(())
            }
            CommandId::CloseTab if state.window().sub.dock.active_tab().is_some() => Ok(()),
            _ => Err(NO_DOCUMENT_REASON),
        };
    };
    if !is_markdown && meta.flags & MD_ONLY != 0 {
        return Err(MARKDOWN_ONLY_REASON);
    }
    if is_read_only && meta.flags & NO_RO != 0 {
        return Err(READ_ONLY_REASON);
    }
    match command {
        CommandId::Undo if !document.can_undo() => Err(NOTHING_TO_UNDO_REASON),
        CommandId::Redo if !document.can_redo() => Err(NOTHING_TO_REDO_REASON),
        _ => Ok(()),
    }
}

fn ignore<T>(_: T) {}

/// Runs one command in the emitting Rune window.
pub fn execute<S: WindowHost>(
    state: &mut S,
    tx: &mut Tx,
    command: CommandId,
) -> Option<CommandEffect> {
    let key = S::event_key(tx).to_owned();
    state
        .route(&key, |window| {
            if availability(&*window, command).is_err() {
                return None;
            }
            if let Some(effect) = command.meta().effect {
                return Some(effect);
            }
            match command {
                CommandId::Save => ignore(window.start_save_active(tx)),
                CommandId::SourceProjection => {
                    ignore(window.set_projection(ProjectionPolicy::RawSource));
                }
                CommandId::LiveProjection => {
                    ignore(window.set_projection(ProjectionPolicy::LiveWysiwyg));
                }
                CommandId::ReadingProjection => {
                    ignore(window.set_projection(ProjectionPolicy::Reading));
                }
                CommandId::Undo => ignore(window.undo()),
                CommandId::Redo => ignore(window.redo()),
                CommandId::SelectAll => ignore(window.select_all()),
                CommandId::CloseTab => {
                    if let Some(id) = window.active_document() {
                        ignore(window.close(id));
                    }
                }
                CommandId::FormatDocument => {
                    let _ = window.format_document();
                    if let Some(flash) = window.window.sub.doc_flash.as_mut() {
                        let until = tx.clock() + crate::workbench_host::DOC_FLASH_SECS;
                        flash.expires_at = Some(until);
                        tx.wake_at(until);
                    }
                }
                CommandId::ToggleDraft => ignore(window.toggle_frontmatter_draft()),
                CommandId::ToggleBold => ignore(window.toggle_inline(InlineFormat::Strong)),
                CommandId::ToggleItalic => ignore(window.toggle_inline(InlineFormat::Emphasis)),
                CommandId::ToggleCode => ignore(window.toggle_inline(InlineFormat::Code)),
                CommandId::ToggleStrikethrough => {
                    ignore(window.toggle_inline(InlineFormat::Strikethrough));
                }
                CommandId::ToggleHighlight => {
                    ignore(window.toggle_inline(InlineFormat::Highlight));
                }
                CommandId::InsertLink => ignore(window.insert_link_template()),
                CommandId::SetParagraph => ignore(window.set_heading_level(0)),
                CommandId::SetHeading1 => ignore(window.set_heading_level(1)),
                CommandId::SetHeading2 => ignore(window.set_heading_level(2)),
                CommandId::SetHeading3 => ignore(window.set_heading_level(3)),
                CommandId::SetHeading4 => ignore(window.set_heading_level(4)),
                CommandId::SetHeading5 => ignore(window.set_heading_level(5)),
                CommandId::SetHeading6 => ignore(window.set_heading_level(6)),
                CommandId::ToggleUnorderedList => ignore(window.toggle_unordered_list()),
                CommandId::ToggleOrderedList => ignore(window.toggle_ordered_list()),
                CommandId::ToggleTaskList => ignore(window.toggle_task_list()),
                CommandId::ToggleTaskCheckbox => ignore(window.toggle_task_at_caret()),
                CommandId::ToggleBlockquote => ignore(window.toggle_blockquote()),
                CommandId::InsertTable => ignore(window.insert_table(2, 3)),
                CommandId::InsertCodeBlock => ignore(window.insert_code_block("")),
                CommandId::InsertMathBlock => ignore(window.insert_math_block()),
                CommandId::InsertHorizontalRule => ignore(window.insert_horizontal_rule()),
                _ => {}
            }
            None
        })
        .flatten()
}

/// A stable element key for one command row.
pub fn row_key(command: CommandId) -> String {
    format!("command-palette-row-{}", command.id())
}

/// The palette's query, filtered rows and keyboard selection.
#[derive(Default)]
pub struct Palette {
    open: bool,
    pub(crate) query: TextEdit,
    visible: Vec<usize>,
    selected: usize,
}

impl Palette {
    /// Opens the palette with an empty query and the full registry.
    pub fn open(&mut self) {
        self.open = true;
        self.query = TextEdit::default();
        self.refilter();
    }

    /// Closes the palette without executing anything.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Whether the host should mount [`view`].
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The native short-text model for the query; never document text.
    pub fn query_edit(&mut self) -> &mut TextEdit {
        &mut self.query
    }

    /// Recomputes visible commands after the native field changes.
    ///
    /// A trimmed exact ID selects exactly that command. Otherwise titles,
    /// CJK/emoji aliases and IDs are ranked with the shared workspace fuzzy
    /// matcher; equal scores keep registry order and the selection resets.
    pub fn refilter(&mut self) {
        self.selected = 0;
        let query = self.query.text.trim();
        if query.is_empty() {
            self.visible = (0..COMMANDS.len()).collect();
        } else if let Some(command) = CommandId::from_id(query) {
            self.visible = vec![command.index()];
        } else {
            let mut ranked = (0..COMMANDS.len())
                .filter_map(|index| {
                    fuzzy_match(query, &COMMANDS[index].haystack())
                        .map(|matched| (matched.score, index))
                })
                .collect::<Vec<_>>();
            ranked.sort_by(|left, right| right.0.cmp(&left.0).then(left.1.cmp(&right.1)));
            self.visible = ranked.into_iter().map(|(_, index)| index).collect();
        }
    }

    /// Matching commands in rank order.
    pub fn matches(&self) -> impl Iterator<Item = &'static CommandSpec> + '_ {
        self.visible.iter().map(|&index| &COMMANDS[index])
    }

    /// The highlighted command, if any row matches.
    pub fn selected_id(&self) -> Option<CommandId> {
        self.visible
            .get(self.selected)
            .map(|&index| COMMANDS[index].command)
    }

    /// Moves the highlight, wrapping at either end.
    pub fn step(&mut self, down: bool) {
        let len = self.visible.len();
        self.selected = if len == 0 {
            0
        } else if down {
            (self.selected + 1) % len
        } else {
            (self.selected + len - 1) % len
        };
    }
}

type Lens<S> = Rc<dyn for<'a> Fn(&'a mut S) -> &'a mut Palette>;
type Sink<S> = Rc<dyn Fn(&mut S, CommandEffect, &mut Tx)>;

fn run<S: WindowHost>(
    state: &mut S,
    tx: &mut Tx,
    command: CommandId,
    lens: &Lens<S>,
    sink: &Sink<S>,
) {
    let key = S::event_key(tx).to_owned();
    let enabled = state
        .view(Some(key.as_str()))
        .is_some_and(|view| availability(&view, command).is_ok());
    if !enabled {
        return;
    }
    lens(state).close();
    if let Some(effect) = execute(state, tx, command) {
        sink(state, effect, tx);
    }
}

/// Builds the modal palette over the current window.
pub fn view<S: WindowHost>(
    state: &impl WorkbenchRead,
    palette: &Palette,
    cx: &mut Cx<S>,
    lens: impl for<'a> Fn(&'a mut S) -> &'a mut Palette + 'static,
    on_effect: impl Fn(&mut S, CommandEffect, &mut Tx) + 'static,
) -> El {
    let theme = crate::settings_host::applied_theme(state, cx.system_dark());
    let lens: Lens<S> = Rc::new(lens);
    let sink: Sink<S> = Rc::new(on_effect);
    let matches = palette.matches().collect::<Vec<_>>();

    let field = text_input(&palette.query, theme.ui)
        .key(QUERY_KEY)
        .role("textbox")
        .label(tr("command_palette.search_placeholder"))
        .help(tr("command_palette.no_match_hint"))
        .placeholder(tr("command_palette.search_placeholder"), theme.muted)
        .single_line()
        .input_mode(InputMode::Search)
        .color(theme.ink)
        .caret(theme.accent, theme.selection)
        .autofocus()
        .w_full()
        .px(12.0)
        .py(8.0)
        .fill(theme.paper)
        .outline(1.0, 0.0, theme.rule)
        .radius(6.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit({
            let lens = Rc::clone(&lens);
            move |host| lens(host).query_edit()
        })
        .on_input_change({
            let lens = Rc::clone(&lens);
            move |host, _tx| lens(host).refilter()
        })
        .on_submit({
            let lens = Rc::clone(&lens);
            let sink = Rc::clone(&sink);
            move |host, tx| {
                if let Some(command) = lens(host).selected_id() {
                    run(host, tx, command, &lens, &sink);
                }
            }
        });

    let mut list = col()
        .key(LIST_KEY)
        .role("listbox")
        .label(tr("shell.commands_btn"))
        .w_full()
        .max_h(320.0)
        .pr(12.0)
        .gap(2.0)
        .scroll(ScrollSpec::default())
        .scroll_anchor();
    if matches.is_empty() {
        list = list.child(no_matches(palette.query.text.trim(), theme));
    } else {
        for (index, spec) in matches.into_iter().enumerate() {
            list = list.child(command_row::<S>(
                state,
                spec,
                palette.selected == index,
                theme,
                Rc::clone(&lens),
                Rc::clone(&sink),
            ));
        }
    }

    let kit = theme.kit();
    let scrolled_list = rune_kit::scroll_bar(&kit, LIST_KEY, "commands-scrollbar", list)
        .w_full()
        .max_h(320.0);

    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .px(4.0)
        .child(
            text(tr("shell.commands_btn"))
                .font(theme.detail)
                .color(theme.muted),
        )
        .child(
            text(tr_fmt!(
                "command_palette.count_of",
                visible => palette.visible.len(),
                total => COMMANDS.len()
            ))
            .key("command-palette-count")
            .font(theme.detail)
            .color(theme.muted),
        );

    spotlight_modal(
        SpotlightConfig {
            overlay_key: PALETTE_KEY,
            panel_key: "command-palette-panel",
            a11y_label: tr("command_palette.title"),
            max_w: 560.0,
            max_h: Some(460.0),
            top_inset: None,
            pad: 10.0,
            gap: 8.0,
            radius: 10.0,
            initial_scale: 0.96,
        },
        theme,
        Some(header),
        field,
        true,
        scrolled_list,
        SpotlightDismiss::Modal(Box::new({
            let lens = Rc::clone(&lens);
            move |host: &mut S| lens(host).close()
        })),
        move |host: &mut S, event: &KeyEvent, tx: &mut Tx| match &event.key {
            Key::Up | Key::Down => {
                let command = {
                    let palette = lens(host);
                    palette.step(event.key == Key::Down);
                    palette.selected_id()
                };
                if let Some(command) = command {
                    tx.scroll_into_view(row_key(command));
                }
                true
            }
            Key::Escape if !tx.key_repeat() => {
                lens(host).close();
                true
            }
            _ => false,
        },
    )
}

fn localized_reason(reason: &'static str) -> String {
    match reason {
        NO_DOCUMENT_REASON => tr("command_palette.reason_no_doc"),
        NOTHING_TO_UNDO_REASON => tr("command_palette.reason_nothing_undo"),
        NOTHING_TO_REDO_REASON => tr("command_palette.reason_nothing_redo"),
        PLUGIN_DISABLED_REASON => tr("command_palette.reason_plugin_disabled"),
        NO_WORKSPACE_REASON => tr("command_palette.reason_no_workspace"),
        WORKSPACE_ONLY_REASON => tr("command_palette.reason_workspace_only"),
        MARKDOWN_ONLY_REASON => tr("command_palette.reason_markdown_only"),
        READ_ONLY_REASON => tr("command_palette.reason_read_only"),
        other => other.to_owned(),
    }
}

fn command_row<S: WindowHost>(
    state: &impl WorkbenchRead,
    spec: &'static CommandSpec,
    selected: bool,
    theme: WorkbenchTheme,
    lens: Lens<S>,
    sink: Sink<S>,
) -> El {
    let command = spec.command;
    let title = spec.display_title();
    let reason = availability(state, command).err().map(localized_reason);
    let enabled = reason.is_none();
    let label = reason.as_ref().map_or_else(
        || title.clone(),
        |reason| format!("{title}, unavailable: {reason}"),
    );
    let trailing = reason.unwrap_or_else(|| {
        state
            .window()
            .settings_panel
            .keybindings()
            .label(command.id())
            .unwrap_or_else(|| spec.shortcut().unwrap_or_default().to_owned())
    });
    row()
        .key(row_key(command))
        .role("option")
        .label(label)
        .checked(selected)
        .focusable(enabled)
        .disabled(!enabled)
        .w_full()
        .min_h(34.0)
        .px(10.0)
        .gap(12.0)
        .items_center()
        .radius(5.0)
        .fill(if selected {
            theme.active_tab
        } else {
            Color::TRANSPARENT
        })
        .hover(theme.hover)
        .press(theme.hover)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_press(move |host: &mut S, tx: &mut Tx| run(host, tx, command, &lens, &sink))
        .child(
            text(title)
                .font(theme.ui)
                .color(if enabled { theme.ink } else { theme.muted })
                .truncate()
                .a11y_hidden(),
        )
        .child(el().grow(1.0).min_w(0.0))
        .child(
            text(trailing)
                .font(theme.detail)
                .color(if enabled {
                    theme.muted
                } else {
                    theme.muted.alpha(0.72)
                })
                .truncate()
                .a11y_hidden(),
        )
}

fn no_matches(query: &str, theme: WorkbenchTheme) -> El {
    let heading = tr_fmt!("command_palette.no_match_for", query => query);
    let hint = tr("command_palette.no_match_hint");
    empty_state(EMPTY_KEY, heading, Some(hint), theme)
}

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;
