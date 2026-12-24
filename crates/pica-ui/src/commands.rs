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
const PANE_LIMIT_REASON: &str = "Close a pane before opening another split.";
const SINGLE_PANE_REASON: &str = "Open another pane first.";
const NO_CLOSED_TABS_REASON: &str = "There are no closed tabs to reopen.";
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
    /// Close the visible tab through the host discard/save prompt.
    CloseTab,
    /// Show workspace search.
    WorkspaceSearch,
    /// Show find for the active document.
    Find,
    /// Find and replace in the active editable document.
    Replace,
    /// Show the settings page.
    Settings,
    /// Show the independent Syntax Studio page.
    OpenSyntaxStudio,
    /// Inspect and restore versions of the active document.
    LocalHistory,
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
    /// Toggle the persistent right Actions sidebar (#542).
    ToggleActionsPanel,
    /// Restore keyboard focus to the originating surface after canceling an overlay (#542).
    RestoreFocus,
    /// Browse the active document's folder explicitly in Gallery mode (#543).
    BrowseCurrentFolderGallery,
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
    /// Open unified 4-tab GitHub Manager dialog.
    GitHubOpenManager,
    /// Dispatch a Feishu command (`feishu.*`).
    Feishu(FeishuCommand),
    /// Print the active Markdown or PDF document via Rune's OS print dialog.
    PrintDocument,
    /// Toggle the live Rune frame & cache performance monitor HUD.
    TogglePerfMonitor,
    /// Open the built-in interactive starter live guide note (#598 M2.5).
    OpenStarterGuide,
    /// Open the code-block language picker for the fenced code block at the caret.
    OpenCodeLanguagePicker,
    /// Toggle the right-dock W3C Comments sidebar.
    ToggleComments,
    /// Anchor a new W3C sidecar comment to the current text selection.
    AddComment,
    /// Toggle collapse/expand on the heading section enclosing the caret.
    ToggleSectionFold,
    /// Toggle a per-line reading bookmark on the current caret line.
    ToggleBookmark,
    /// Jump to the next reading bookmark in the active document.
    NextBookmark,
    /// Jump to the previous reading bookmark in the active document.
    PrevBookmark,
    /// Open or close the active document's Line Bookmarks popover.
    ListBookmarks,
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
    Undo: "edit.undo", "Undo", "撤销 undo", ("⌘Z", "Ctrl+Z"), Some("menu.undo"), NO_RO, None, None;
    Redo: "edit.redo", "Redo", "重做 redo", ("⇧⌘Z", "Ctrl+Shift+Z"), Some("menu.redo"), NO_RO, None, None;
    SelectAll: "edit.select_all", "Select all", "全选 select all", ("⌘A", "Ctrl+A"), Some("menu.select_all"), 0, None, None;
    WorkspaceSearch: "workbench.search_workspace", "Search workspace", "工作区搜索 搜索 search", ("", ""), Some("menu.search_workspace"), WS_ONLY | NO_DOC, None, Some(CommandEffect::WorkspaceSearch);
    Find: wb_actions::FIND_DOCUMENT_ID, "Find in document", "查找 find search", ("⌘F", "Ctrl+F"), Some("menu.find"), 0, None, Some(CommandEffect::Find);
    Replace: wb_actions::REPLACE_DOCUMENT_ID, "Replace in document", "替换 查找替换 查找和替换 find replace", ("⌥⌘F", "Ctrl+H"), Some("menu.replace"), NO_RO, None, Some(CommandEffect::Replace);
    Settings: "workbench.settings", "Settings", "设置 偏好 settings preferences", ("⌘,", "Ctrl+,"), Some("settings.title"), NO_WS | NO_DOC, None, Some(CommandEffect::Settings);
    LocalHistory: wb_actions::LOCAL_HISTORY_ID, "Local history", "本地历史 版本 快照 还原 local history versions snapshots restore", ("", ""), Some("desk.history"), 0, None, Some(CommandEffect::LocalHistory);
    OpenSyntaxStudio: "workbench.syntax_studio", "Syntax Studio", "语法工作台 语法样式 自定义语法 syntax style studio", ("", ""), Some("syntax_studio.title"), NO_WS | NO_DOC, None, Some(CommandEffect::OpenSyntaxStudio);
    CloseTab: "workbench.close_tab", "Close tab", "关闭标签 close tab", ("⌘W", "Ctrl+W"), Some("menu.close_tab"), 0, None, Some(CommandEffect::CloseTab);
    Quit: "workbench.quit", "Quit Pica", "退出 quit exit", ("⌘Q", "Ctrl+Q"), Some("menu.quit"), NO_WS | NO_DOC, None, Some(CommandEffect::Quit);
    QuickOpen: "workbench.quick_open", "Quick open file", "快速打开 跳转 quick open", ("⌘P", "Ctrl+P"), Some("menu.go_to_file"), WS_ONLY | NO_DOC, None, Some(CommandEffect::QuickOpen);
    OpenFolder: "workbench.open_folder", "Open folder", "打开目录 folder directory", ("⌘O", "Ctrl+O"), Some("menu.open_folder"), NO_WS | NO_DOC, None, Some(CommandEffect::OpenFolder);
    NewNote: "file.new_markdown", "New Markdown note", "新建笔记 文档 create note", ("⌘N", "Ctrl+N"), Some("menu.new_file"), NO_WS | NO_DOC, None, Some(CommandEffect::NewNote);
    SplitRight: "pane.split_right", "Split editor right", "分屏 拆分 split pane", ("⌘\\", "Ctrl+\\"), Some("menu.split_right"), 0, None, Some(CommandEffect::SplitRight);
    FocusNextPane: "pane.focus_next", "Focus next pane", "切换分屏 next pane", ("⌥⌘→", "Ctrl+Alt+Right"), Some("menu.focus_next_pane"), 0, None, Some(CommandEffect::FocusNextPane);
    ReopenClosedTab: "tab.reopen_closed", "Reopen closed tab", "恢复标签 reopen tab", ("⇧⌘T", "Ctrl+Shift+T"), Some("menu.reopen_closed_tab"), NO_DOC, None, Some(CommandEffect::ReopenClosedTab);
    ToggleSidebar: "workbench.toggle_sidebar", "Toggle sidebar", "侧边栏 sidebar", ("⇧⌘B", "Ctrl+Shift+B"), Some("menu.toggle_sidebar"), WS_ONLY | NO_DOC, None, Some(CommandEffect::ToggleSidebar);
    ToggleActionsPanel: wb_actions::TOGGLE_ACTIONS_PANEL_ID, "Toggle actions sidebar", "操作栏 右栏 面板 actions sidebar inspector", ("⌥⌘K", "Ctrl+Alt+K"), Some("menu.toggle_actions_panel"), WS_ONLY | NO_DOC, None, Some(CommandEffect::ToggleActionsPanel);
    BrowseCurrentFolderGallery: "workbench.browse_current_gallery", "Browse current folder in gallery", "画廊 当前目录 文件夹卡片 gallery current folder", ("", ""), Some("files.browse_current_gallery"), WS_ONLY | NO_DOC, None, Some(CommandEffect::BrowseCurrentFolderGallery);
    ToggleComments: wb_actions::TOGGLE_COMMENTS_ID, "Toggle comments", "批注 评论 侧栏 comments sidebar", ("", ""), Some("menu.toggle_comments"), NO_DOC, None, Some(CommandEffect::ToggleComments);
    AddComment: wb_actions::ADD_COMMENT_ID, "Add comment", "添加批注 新建批注 评论 add comment annotate", ("⇧⌘M", "Ctrl+Shift+M"), Some("menu.add_comment"), MD_ONLY, None, Some(CommandEffect::AddComment);
    ToggleSectionFold: wb_actions::TOGGLE_SECTION_FOLD_ID, "Toggle section fold", "折叠小节 展开小节 收起 toggle section fold collapse expand", ("⌥⌘/", "Ctrl+Alt+/"), Some("menu.toggle_section_fold"), MD_ONLY, None, Some(CommandEffect::ToggleSectionFold);
    ToggleBookmark: wb_actions::TOGGLE_BOOKMARK_ID, "Toggle line bookmark", "书签 插入书签 移除书签 toggle line bookmark", ("⌘F2", "Ctrl+F2"), Some("menu.toggle_bookmark"), 0, None, Some(CommandEffect::ToggleBookmark);
    NextBookmark: wb_actions::NEXT_BOOKMARK_ID, "Next bookmark", "下一个书签 跳回书签 next bookmark jump back", ("⌥F2", "Alt+F2"), Some("menu.next_bookmark"), 0, None, Some(CommandEffect::NextBookmark);
    PrevBookmark: wb_actions::PREV_BOOKMARK_ID, "Previous bookmark", "上一个书签 previous bookmark", ("⌥⇧F2", "Alt+Shift+F2"), Some("menu.prev_bookmark"), 0, None, Some(CommandEffect::PrevBookmark);
    ListBookmarks: wb_actions::LIST_BOOKMARKS_ID, "Bookmarks", "书签列表 查看书签 list bookmarks", ("⌥⌘B", "Ctrl+Alt+B"), Some("menu.list_bookmarks"), 0, None, Some(CommandEffect::ListBookmarks);
    ToggleNotifications: "workbench.notifications", "Notifications", "通知中心 notifications", ("⇧⌘N", "Ctrl+Shift+N"), Some("menu.view_notifications"), NO_DOC, None, Some(CommandEffect::ToggleNotifications);
    OpenFolders: "workbench.folders", "Browse folders", "目录画廊 browse gallery", ("", ""), Some("activity.folders"), WS_ONLY | NO_DOC, None, Some(CommandEffect::OpenFolders);
    OpenProblems: "workbench.problems", "Problems", "问题 诊断 lints problems", ("", ""), Some("problems.title"), WS_ONLY | NO_DOC, Some(plugin_ids::MARKDOWN_CHECKS), Some(CommandEffect::OpenProblems);
    OpenGlossaryBrowser: "workbench.glossary", "Glossary vault", "词库 术语 名词解释 glossary terms vocabulary", ("", ""), Some("glossary_browser.title"), WS_ONLY | NO_DOC, None, Some(CommandEffect::OpenGlossaryBrowser);
    OpenReview: "workbench.review", "Agent review", "代理审查 review proposals", ("", ""), Some("status.agent_review"), WS_ONLY | NO_DOC, Some(plugin_ids::AGENT_REVIEW), Some(CommandEffect::OpenReview);
    OpenArtifacts: "workbench.artifacts", "Artifacts & history", "产物 制品 历史 版本 对比 恢复 artifacts history diff restore", ("", ""), Some("menu.artifacts"), WS_ONLY | NO_DOC, None, Some(CommandEffect::OpenArtifacts);
    ToggleAgentReadOnly: "workbench.toggle_agent_read_only", "Toggle Agent read-only lock", "只读 安全锁 锁定 agent read only lock safety mcp", ("", ""), Some("menu.agent_read_only"), NO_WS | NO_DOC, None, Some(CommandEffect::ToggleAgentReadOnly);
    OpenSync: "workbench.sync", "Backup & Sync", "备份 同步 快照 backup sync snapshot", ("", ""), Some("activity.sync"), WS_ONLY | NO_DOC, None, Some(CommandEffect::OpenSync);
    OpenPublish: "workbench.publish", "Publish panel", "发布面板 publish targets", ("", ""), Some("activity.publish"), WS_ONLY | NO_DOC, Some(plugin_ids::SITE_PUBLISHING), Some(CommandEffect::OpenPublish);
    FormatDocument: wb_actions::FORMAT_DOCUMENT_ID, "Format document", "格式化 排版 format", ("⌥⇧F", "Alt+Shift+F"), None, MD_ONLY | NO_RO, Some(plugin_ids::FORMATTER), None;
    ToggleDraft: wb_actions::TOGGLE_DRAFT_ID, "Toggle draft status", "草稿 状态 draft frontmatter", ("", ""), None, MD_ONLY | NO_RO, Some(plugin_ids::WORKSPACE_TOOLS), None;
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
    GitHubOpenManager: wb_actions::GITHUB_OPEN_MANAGER_ID, "GitHub Manager", "github manager 管理中心 仓库 站点 分支 同步", ("", ""), None, NO_WS | NO_DOC, Some(plugin_ids::GITHUB_MANAGER), Some(CommandEffect::GitHubOpenManager);
    FeishuImport: wb_actions::FEISHU_IMPORT_ID, "Feishu: Import doc", "飞书导入 feishu lark import", ("", ""), None, NO_DOC, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Import));
    FeishuLink: wb_actions::FEISHU_LINK_ID, "Feishu: Link note", "飞书关联 feishu lark link", ("", ""), None, 0, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Link));
    FeishuCreate: wb_actions::FEISHU_CREATE_ID, "Feishu: Create online doc", "飞书创建 feishu lark create", ("", ""), None, 0, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Create));
    FeishuSync: wb_actions::FEISHU_SYNC_ID, "Feishu: Sync note", "飞书同步 feishu lark sync", ("", ""), None, 0, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Sync));
    FeishuDiff: wb_actions::FEISHU_DIFF_ID, "Feishu: View diff", "飞书对比 feishu lark diff", ("", ""), None, 0, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Diff));
    FeishuUnlink: wb_actions::FEISHU_UNLINK_ID, "Feishu: Unlink note", "飞书解绑 feishu lark unlink", ("", ""), None, 0, Some(plugin_ids::FEISHU), Some(CommandEffect::Feishu(FeishuCommand::Unlink));
    PrintDocument: "file.print", "Print document", "打印 print pdf", ("", ""), Some("menu.print"), 0, None, Some(CommandEffect::PrintDocument);
    TogglePerfMonitor: "developer.toggle_perf_monitor", "Toggle performance monitor", "性能监视器 帧率 调试 perf monitor fps", ("", ""), Some("menu.toggle_perf_monitor"), NO_WS | NO_DOC, None, Some(CommandEffect::TogglePerfMonitor);
    OpenStarterGuide: "workbench.open_starter_guide", "Interactive Starter Guide", "上手 活文档 教程 示例 引导 starter guide tutorial showcase", ("", ""), Some("menu.starter_guide"), WS_ONLY | NO_DOC, None, Some(CommandEffect::OpenStarterGuide);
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

    pub(crate) fn shortcut_label(&self, bindings: &crate::keybindings::KeybindingsHost) -> String {
        let id = match self.command {
            CommandId::Settings => wb_actions::OPEN_SETTINGS_ID,
            CommandId::WorkspaceSearch => wb_actions::WORKSPACE_SEARCH_ID,
            _ => self.command.id(),
        };
        if bindings.has_override(id) {
            return bindings.label(id).unwrap_or_default();
        }
        bindings
            .label(id)
            .unwrap_or_else(|| self.shortcut().unwrap_or_default().to_owned())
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

    let dock = &state.window().sub.dock;
    match command {
        CommandId::SplitRight if !dock.can_split() => return Err(PANE_LIMIT_REASON),
        CommandId::SplitRight if dock.can_split_active() => return Ok(()),
        CommandId::FocusNextPane => {
            return (dock.pane_count() > 1)
                .then_some(())
                .ok_or(SINGLE_PANE_REASON);
        }
        CommandId::ReopenClosedTab if dock.closed.is_empty() => return Err(NO_CLOSED_TABS_REASON),
        _ => {}
    }

    // Utility tabs and resource viewers can retain a document behind them.
    // Only the document surface should expose that buffer's editing commands.
    let active_id = matches!(
        crate::workbench_chrome::effective_surface(state.window()),
        crate::workbench_host::ActiveSurface::Document
    )
    .then(|| state.active_document())
    .flatten();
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
            CommandId::PrintDocument | CommandId::Find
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
    execute_in(state, &key, tx, command)
}

pub(crate) fn execute_in<S: WindowHost>(
    state: &mut S,
    key: &str,
    tx: &mut Tx,
    command: CommandId,
) -> Option<CommandEffect> {
    state
        .route(key, |window| {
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
                CommandId::FormatDocument => {
                    let _ = window.format_document_with_tx(Some(tx));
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

mod palette;
pub(crate) use palette::localized_reason;
#[cfg(test)]
pub use palette::row_key;
pub use palette::{Palette, view};

#[cfg(test)]
#[path = "commands_tests.rs"]
mod tests;
