//! The Rune-native command palette over the existing workbench window state.
//!
//! The registry is closed: every stable ID maps to an existing [`WindowHost`]
//! transition or to a [`CommandEffect`] the native shell performs (open a
//! window, show find/search, run quit consent). The palette owns only its
//! query, ranking and selection; document text, tabs, history and window
//! opening stay in `pica-workbench` and the host.

use std::rc::Rc;

use pica_editor::{ProjectionPolicy, commands::InlineFormat};
use pica_workbench::plugins::ids as plugin_ids;
use pica_workspace::fuzzy_match;
use rune::{
    Color, Cx, El, InputMode, Key, KeyEvent, ScrollSpec, Spring, SpringPair, TextEdit, Transition,
    Tx, col, el, row, text, text_input,
};

use crate::state::{WindowHost, WorkbenchRead};
use crate::theme::{WorkbenchTheme, focus_color, frosted_surface};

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

/// A stable command identity; IDs never change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommandId {
    /// Save the active document.
    Save,
    /// Open another window on this workspace.
    NewWindow,
    /// Show raw Markdown source.
    SourceProjection,
    /// Show the live WYSIWYG projection.
    LiveProjection,
    /// Show the locked read-only reading projection.
    ReadingProjection,
    /// Undo the active document.
    Undo,
    /// Redo the active document.
    Redo,
    /// Select the active document's whole buffer.
    SelectAll,
    /// Open workspace search.
    WorkspaceSearch,
    /// Find in the active document.
    Find,
    /// Open the settings page.
    Settings,
    /// Close the active tab.
    CloseTab,
    /// Ask the host for a quit request.
    Quit,
    /// Open Quick Open file switcher (`Mod+P`).
    QuickOpen,
    /// Open another workspace folder (`Mod+O`).
    OpenFolder,
    /// Create a new Markdown note (`Mod+N`).
    NewNote,
    /// Split the active editor right (`Mod+\`).
    SplitRight,
    /// Focus the next split pane (`Mod+Alt+Right`).
    FocusNextPane,
    /// Reopen the most recently closed tab (`Mod+Shift+T`).
    ReopenClosedTab,
    /// Toggle sidebar collapse (`Mod+Shift+B`).
    ToggleSidebar,
    /// Open or toggle the Notification Center (`Mod+Shift+N`).
    ToggleNotifications,
    /// Open the Folder Browser tab.
    OpenFolders,
    /// Open the Workspace Problems page.
    OpenProblems,
    /// Open the standalone Glossary Vault browser & search overlay.
    OpenGlossaryBrowser,
    /// Open the Agent Review Center page.
    OpenReview,
    /// Focus the Backup & Sync sidebar (`pica-sync`).
    OpenSync,
    /// Focus the Static Site Publish sidebar.
    OpenPublish,
    /// Format the active Markdown document (`Alt+Shift+F`).
    FormatDocument,
    /// Toggle frontmatter draft state.
    ToggleDraft,
    /// Toggle strong emphasis (`Mod+B`).
    ToggleBold,
    /// Toggle emphasis (`Mod+I`).
    ToggleItalic,
    /// Toggle inline code (`Mod+E`).
    ToggleCode,
    /// Toggle strikethrough (`Mod+Shift+X`).
    ToggleStrikethrough,
    /// Toggle highlight (`Mod+Shift+H`).
    ToggleHighlight,
    /// Import and insert local image/audio/video media into the active note.
    InsertMedia,
    /// Consolidate scattered workspace media into `.pica-assets/` and rewrite Markdown links.
    CollectMedia,
    /// Prune empty folders (including `.DS_Store`-only folders) inside the workspace.
    CleanEmptyFolders,
    /// Open single-document Export dialog.
    ExportDocument,
    /// Export the workspace as a static website.
    ExportSite,
    /// Manage per-page static site visibility.
    ManageSiteVisibility,
    /// Open the Publish Website wizard.
    PublishSite,
    /// Publish GitHub Pages documentation site.
    PublishGitHubDocs,
    /// Sign in to GitHub via device flow.
    GitHubSignIn,
    /// Create a new GitHub repository for this workspace.
    GitHubCreateRepo,
    /// Import a Feishu online document into the workspace.
    FeishuImport,
    /// Link the active note to a Feishu document.
    FeishuLink,
    /// Create a remote Feishu document from the active note.
    FeishuCreate,
    /// Sync the active linked note with Feishu.
    FeishuSync,
    /// View read-only diff against the linked Feishu document.
    FeishuDiff,
    /// Unlink the active note from Feishu.
    FeishuUnlink,
    /// Print the active Markdown or PDF document via Rune's native print dialog.
    PrintDocument,
    /// Toggle Rune's live frame & cache performance monitor HUD.
    TogglePerfMonitor,
}

impl CommandId {
    /// Every command in palette order.
    pub const ALL: [Self; 52] = [
        Self::Save,
        Self::NewWindow,
        Self::SourceProjection,
        Self::LiveProjection,
        Self::ReadingProjection,
        Self::Undo,
        Self::Redo,
        Self::SelectAll,
        Self::WorkspaceSearch,
        Self::Find,
        Self::Settings,
        Self::CloseTab,
        Self::Quit,
        Self::QuickOpen,
        Self::OpenFolder,
        Self::NewNote,
        Self::SplitRight,
        Self::FocusNextPane,
        Self::ReopenClosedTab,
        Self::ToggleSidebar,
        Self::ToggleNotifications,
        Self::OpenFolders,
        Self::OpenProblems,
        Self::OpenGlossaryBrowser,
        Self::OpenReview,
        Self::OpenSync,
        Self::OpenPublish,
        Self::FormatDocument,
        Self::ToggleDraft,
        Self::ToggleBold,
        Self::ToggleItalic,
        Self::ToggleCode,
        Self::ToggleStrikethrough,
        Self::ToggleHighlight,
        Self::InsertMedia,
        Self::CollectMedia,
        Self::CleanEmptyFolders,
        Self::ExportDocument,
        Self::ExportSite,
        Self::ManageSiteVisibility,
        Self::PublishSite,
        Self::PublishGitHubDocs,
        Self::GitHubSignIn,
        Self::GitHubCreateRepo,
        Self::FeishuImport,
        Self::FeishuLink,
        Self::FeishuCreate,
        Self::FeishuSync,
        Self::FeishuDiff,
        Self::FeishuUnlink,
        Self::PrintDocument,
        Self::TogglePerfMonitor,
    ];

    /// The exact, stable command ID.
    pub fn id(self) -> &'static str {
        match self {
            Self::Save => "workbench.save_document",
            Self::NewWindow => "workbench.new_window",
            Self::SourceProjection => "editor.projection.source",
            Self::LiveProjection => "editor.projection.live",
            Self::ReadingProjection => "editor.projection.reading",
            Self::Undo => "edit.undo",
            Self::Redo => "edit.redo",
            Self::SelectAll => "edit.select_all",
            Self::WorkspaceSearch => "workbench.search_workspace",
            Self::Find => "editor.find",
            Self::Settings => "workbench.settings",
            Self::CloseTab => "workbench.close_tab",
            Self::Quit => "workbench.quit",
            Self::QuickOpen => "workbench.quick_open",
            Self::OpenFolder => "workbench.open_folder",
            Self::NewNote => "file.new_markdown",
            Self::SplitRight => "pane.split_right",
            Self::FocusNextPane => "pane.focus_next",
            Self::ReopenClosedTab => "tab.reopen_closed",
            Self::ToggleSidebar => "workbench.toggle_sidebar",
            Self::ToggleNotifications => "workbench.notifications",
            Self::OpenFolders => "workbench.folders",
            Self::OpenProblems => "workbench.problems",
            Self::OpenGlossaryBrowser => "workbench.glossary",
            Self::OpenReview => "workbench.review",
            Self::OpenSync => "workbench.sync",
            Self::OpenPublish => "workbench.publish",
            Self::FormatDocument => pica_workbench::actions::FORMAT_DOCUMENT_ID,
            Self::ToggleDraft => pica_workbench::actions::TOGGLE_DRAFT_ID,
            Self::ToggleBold => "editor.bold",
            Self::ToggleItalic => "editor.italic",
            Self::ToggleCode => "editor.code",
            Self::ToggleStrikethrough => "editor.strikethrough",
            Self::ToggleHighlight => "editor.highlight",
            Self::InsertMedia => pica_workbench::actions::INSERT_MEDIA_ID,
            Self::CollectMedia => "media.collect",
            Self::CleanEmptyFolders => "workspace.clean_empty_folders",
            Self::ExportDocument => pica_workbench::actions::EXPORT_DOCUMENT_ID,
            Self::ExportSite => "site.export",
            Self::ManageSiteVisibility => pica_workbench::actions::SITE_TOGGLE_VISIBILITY_ID,
            Self::PublishSite => pica_workbench::actions::SITE_PUBLISH_ID,
            Self::PublishGitHubDocs => pica_workbench::actions::SITE_PUBLISH_GITHUB_DOCS_ID,
            Self::GitHubSignIn => pica_workbench::actions::GITHUB_SIGN_IN_ID,
            Self::GitHubCreateRepo => pica_workbench::actions::GITHUB_CREATE_REPOSITORY_ID,
            Self::FeishuImport => pica_workbench::actions::FEISHU_IMPORT_ID,
            Self::FeishuLink => pica_workbench::actions::FEISHU_LINK_ID,
            Self::FeishuCreate => pica_workbench::actions::FEISHU_CREATE_ID,
            Self::FeishuSync => pica_workbench::actions::FEISHU_SYNC_ID,
            Self::FeishuDiff => pica_workbench::actions::FEISHU_DIFF_ID,
            Self::FeishuUnlink => pica_workbench::actions::FEISHU_UNLINK_ID,
            Self::PrintDocument => "file.print",
            Self::TogglePerfMonitor => "developer.toggle_perf_monitor",
        }
    }

    /// Resolves an exact ID, case-insensitively, around surrounding whitespace.
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|command| command.id().eq_ignore_ascii_case(id.trim()))
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|&c| c == self).unwrap_or(0)
    }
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
        if let Some(action) = pica_workbench::actions::action_by_id(self.command.id()) {
            return action.title();
        }
        let key = match self.command {
            CommandId::Save => Some("menu.save"),
            CommandId::NewWindow => Some("menu.new_window"),
            CommandId::SourceProjection => Some("settings.markdown_view_source"),
            CommandId::LiveProjection => Some("settings.markdown_view_live"),
            CommandId::ReadingProjection => Some("settings.markdown_view_reading"),
            CommandId::ToggleHighlight => Some("settings.style_target_highlight"),
            CommandId::Undo => Some("menu.undo"),
            CommandId::Redo => Some("menu.redo"),
            CommandId::SelectAll => Some("menu.select_all"),
            CommandId::WorkspaceSearch => Some("menu.search_workspace"),
            CommandId::Find => Some("menu.find"),
            CommandId::Settings => Some("settings.title"),
            CommandId::CloseTab => Some("menu.close_tab"),
            CommandId::Quit => Some("menu.quit"),
            CommandId::QuickOpen => Some("menu.go_to_file"),
            CommandId::OpenFolder => Some("menu.open_folder"),
            CommandId::NewNote => Some("menu.new_file"),
            CommandId::SplitRight => Some("menu.split_right"),
            CommandId::FocusNextPane => Some("menu.focus_next_pane"),
            CommandId::ReopenClosedTab => Some("menu.reopen_closed_tab"),
            CommandId::ToggleSidebar => Some("menu.toggle_sidebar"),
            CommandId::ToggleNotifications => Some("menu.view_notifications"),
            CommandId::OpenFolders => Some("activity.folders"),
            CommandId::OpenProblems => Some("problems.title"),
            CommandId::OpenGlossaryBrowser => Some("glossary_browser.title"),
            CommandId::OpenReview => Some("review.title"),
            CommandId::OpenSync => Some("activity.sync"),
            CommandId::OpenPublish => Some("activity.publish"),
            CommandId::CollectMedia => Some("media_vault.command_collect"),
            CommandId::CleanEmptyFolders => Some("workspace_clean.command_title"),
            CommandId::PrintDocument => Some("menu.print"),
            CommandId::TogglePerfMonitor => Some("menu.toggle_perf_monitor"),
            _ => None,
        };
        key.map_or_else(|| self.title.to_owned(), crate::i18n::tr)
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

const fn spec(
    command: CommandId,
    title: &'static str,
    keywords: &'static str,
    mac: &'static str,
    other: &'static str,
) -> CommandSpec {
    CommandSpec {
        command,
        title,
        keywords,
        mac,
        other,
    }
}

macro_rules! registry {
    ($($command:ident: $title:literal, $keywords:literal, $mac:literal, $other:literal;)+) => {
        [$(spec(CommandId::$command, $title, $keywords, $mac, $other)),+]
    };
}

/// The closed command registry, in display order.
pub static COMMANDS: [CommandSpec; 52] = registry![
    Save: "Save", "保存 save persist", "⌘S", "Ctrl+S";
    NewWindow: "New window", "新建窗口 window", "", "";
    SourceProjection: "Source projection", "源码 原文 source raw", "", "";
    LiveProjection: "Live projection", "实时 预览 live preview wysiwyg", "", "";
    ReadingProjection: "Read-only mode", "只读 锁定 阅读 read only lock reading", "", "";
    Undo: "Undo", "撤销 undo", "⌘Z", "Ctrl+Z";
    Redo: "Redo", "重做 redo", "⇧⌘Z", "Ctrl+Shift+Z";
    SelectAll: "Select all", "全选 select all", "⌘A", "Ctrl+A";
    WorkspaceSearch: "Search workspace", "工作区搜索 搜索 search", "", "";
    Find: "Find in document", "查找 find search", "⌘F", "Ctrl+F";
    Settings: "Settings", "设置 偏好 settings preferences", "⌘,", "Ctrl+,";
    CloseTab: "Close tab", "关闭标签 close tab", "⌘W", "Ctrl+W";
    Quit: "Quit Pica", "退出 quit exit", "⌘Q", "Ctrl+Q";
    QuickOpen: "Quick open file", "快速打开 跳转 quick open", "⌘P", "Ctrl+P";
    OpenFolder: "Open folder", "打开目录 folder directory", "⌘O", "Ctrl+O";
    NewNote: "New Markdown note", "新建笔记 文档 create note", "⌘N", "Ctrl+N";
    SplitRight: "Split editor right", "分屏 拆分 split pane", "⌘\\", "Ctrl+\\";
    FocusNextPane: "Focus next pane", "切换分屏 next pane", "⌥⌘→", "Ctrl+Alt+Right";
    ReopenClosedTab: "Reopen closed tab", "恢复标签 reopen tab", "⇧⌘T", "Ctrl+Shift+T";
    ToggleSidebar: "Toggle sidebar", "侧边栏 sidebar", "⇧⌘B", "Ctrl+Shift+B";
    ToggleNotifications: "Notifications", "通知中心 notifications", "⇧⌘N", "Ctrl+Shift+N";
    OpenFolders: "Browse folders", "目录画廊 browse gallery", "", "";
    OpenProblems: "Problems", "问题 诊断 lints problems", "", "";
    OpenGlossaryBrowser: "Glossary vault", "词库 术语 名词解释 glossary terms vocabulary", "", "";
    OpenReview: "Agent review", "代理审查 review proposals", "", "";
    OpenSync: "Backup & Sync", "备份 同步 快照 backup sync snapshot", "", "";
    OpenPublish: "Publish panel", "发布面板 publish targets", "", "";
    FormatDocument: "Format document", "格式化 排版 format", "⌥⇧F", "Alt+Shift+F";
    ToggleDraft: "Toggle draft status", "草稿 状态 draft frontmatter", "", "";
    ToggleBold: "Bold", "加粗 bold strong", "⌘B", "Ctrl+B";
    ToggleItalic: "Italic", "斜体 italic emphasis", "⌘I", "Ctrl+I";
    ToggleCode: "Inline code", "行内代码 code", "⌘E", "Ctrl+E";
    ToggleStrikethrough: "Strikethrough", "删除线 strikethrough", "⇧⌘X", "Ctrl+Shift+X";
    ToggleHighlight: "Highlight", "高亮 荧光笔 highlight mark", "⇧⌘H", "Ctrl+Shift+H";
    InsertMedia: "Insert image or media", "插入图片 媒体 音频 视频 insert media image", "", "";
    CollectMedia: "Consolidate scattered media into vault", "收纳 整理 散落 媒体 图片 资源库 collect consolidate vault media", "", "";
    CleanEmptyFolders: "Clean up empty folders", "清理 空文件夹 空目录 整理 clean empty folders directories prune", "", "";
    ExportDocument: "Export document", "导出文档 pandoc typst pdf docx", "⇧⌘E", "Ctrl+Shift+E";
    ExportSite: "Export website", "导出网站 static site", "", "";
    ManageSiteVisibility: "Manage site visibility", "网站可见性 visibility", "", "";
    PublishSite: "Publish website", "发布网站 deploy site", "", "";
    PublishGitHubDocs: "Publish GitHub docs", "发布文档 github pages", "", "";
    GitHubSignIn: "Sign in to GitHub", "登录账号 github auth", "", "";
    GitHubCreateRepo: "Create GitHub repository", "创建仓库 github repo", "", "";
    FeishuImport: "Feishu: Import doc", "飞书导入 feishu lark import", "", "";
    FeishuLink: "Feishu: Link note", "飞书关联 feishu lark link", "", "";
    FeishuCreate: "Feishu: Create online doc", "飞书创建 feishu lark create", "", "";
    FeishuSync: "Feishu: Sync note", "飞书同步 feishu lark sync", "", "";
    FeishuDiff: "Feishu: View diff", "飞书对比 feishu lark diff", "", "";
    FeishuUnlink: "Feishu: Unlink note", "飞书解绑 feishu lark unlink", "", "";
    PrintDocument: "Print document", "打印 print pdf", "", "";
    TogglePerfMonitor: "Toggle performance monitor", "性能监视器 帧率 调试 perf monitor fps", "", "";
];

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
    Feishu(crate::feishu_panel::FeishuCommand),
    /// Print the active Markdown or PDF document via Rune's OS print dialog.
    PrintDocument,
    /// Toggle the live Rune frame & cache performance monitor HUD.
    TogglePerfMonitor,
}

/// Resolves a command against the active window's real session & plugin state:
/// `Ok(())` when it may run, otherwise the reason it is inert.
pub fn availability(state: &impl WorkbenchRead, command: CommandId) -> Result<(), &'static str> {
    if !state.has_workspace() {
        return match command {
            CommandId::Settings
            | CommandId::OpenFolder
            | CommandId::NewNote
            | CommandId::Quit
            | CommandId::GitHubSignIn
            | CommandId::TogglePerfMonitor => Ok(()),
            _ => Err(NO_WORKSPACE_REASON),
        };
    }

    if !state.is_workspace_mode()
        && matches!(
            command,
            CommandId::NewWindow
                | CommandId::WorkspaceSearch
                | CommandId::QuickOpen
                | CommandId::ToggleSidebar
                | CommandId::OpenFolders
                | CommandId::OpenProblems
                | CommandId::OpenGlossaryBrowser
                | CommandId::OpenReview
                | CommandId::OpenSync
                | CommandId::OpenPublish
                | CommandId::CollectMedia
                | CommandId::CleanEmptyFolders
                | CommandId::ExportSite
                | CommandId::ManageSiteVisibility
                | CommandId::PublishSite
                | CommandId::PublishGitHubDocs
                | CommandId::GitHubCreateRepo
        )
    {
        return Err(WORKSPACE_ONLY_REASON);
    }

    let plugins = state.window().settings_panel.applied_settings().plugins;
    let required_plugin = match command {
        CommandId::FormatDocument => Some(plugin_ids::FORMATTER),
        CommandId::InsertMedia => Some(plugin_ids::NOTE_MEDIA),
        CommandId::ToggleDraft | CommandId::WorkspaceSearch => Some(plugin_ids::WORKSPACE_TOOLS),
        CommandId::OpenProblems => Some(plugin_ids::MARKDOWN_CHECKS),
        CommandId::OpenReview => Some(plugin_ids::AGENT_REVIEW),
        CommandId::ExportDocument => Some(plugin_ids::DOCUMENT_EXPORT),
        CommandId::OpenPublish
        | CommandId::ExportSite
        | CommandId::ManageSiteVisibility
        | CommandId::PublishSite
        | CommandId::PublishGitHubDocs => Some(plugin_ids::SITE_PUBLISHING),
        CommandId::GitHubSignIn | CommandId::GitHubCreateRepo => Some(plugin_ids::GITHUB),
        CommandId::FeishuImport
        | CommandId::FeishuLink
        | CommandId::FeishuCreate
        | CommandId::FeishuSync
        | CommandId::FeishuDiff
        | CommandId::FeishuUnlink => Some(plugin_ids::FEISHU),
        _ => None,
    };
    if let Some(id) = required_plugin
        && command != CommandId::WorkspaceSearch
        && !plugins.enabled(id)
    {
        return Err(PLUGIN_DISABLED_REASON);
    }

    let active_id = state.active_document();
    let is_markdown = active_id
        .and_then(|id| state.document_path(id))
        .is_none_or(pica_workspace::WorkspacePath::is_markdown);
    let doc_and_pane = active_id.and_then(|id| state.document_and_pane(id));
    let is_read_only = doc_and_pane.is_some_and(|(_, pane)| pane.projection().is_read_only());
    let document = doc_and_pane.map(|(document, _)| document);
    let Some(document) = document else {
        return match command {
            CommandId::NewWindow
            | CommandId::WorkspaceSearch
            | CommandId::Settings
            | CommandId::Quit
            | CommandId::QuickOpen
            | CommandId::OpenFolder
            | CommandId::NewNote
            | CommandId::ReopenClosedTab
            | CommandId::ToggleSidebar
            | CommandId::ToggleNotifications
            | CommandId::OpenFolders
            | CommandId::OpenProblems
            | CommandId::OpenGlossaryBrowser
            | CommandId::OpenReview
            | CommandId::OpenSync
            | CommandId::OpenPublish
            | CommandId::CollectMedia
            | CommandId::CleanEmptyFolders
            | CommandId::ExportSite
            | CommandId::ManageSiteVisibility
            | CommandId::PublishSite
            | CommandId::PublishGitHubDocs
            | CommandId::GitHubSignIn
            | CommandId::GitHubCreateRepo
            | CommandId::FeishuImport
            | CommandId::TogglePerfMonitor => Ok(()),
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
    if !is_markdown
        && matches!(
            command,
            CommandId::SourceProjection
                | CommandId::LiveProjection
                | CommandId::ReadingProjection
                | CommandId::FormatDocument
                | CommandId::ToggleDraft
                | CommandId::ToggleBold
                | CommandId::ToggleItalic
                | CommandId::ToggleCode
                | CommandId::ToggleStrikethrough
                | CommandId::ToggleHighlight
                | CommandId::InsertMedia
                | CommandId::ExportDocument
        )
    {
        return Err(MARKDOWN_ONLY_REASON);
    }
    if is_read_only && matches!(command, CommandId::InsertMedia) {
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
    use crate::feishu_panel::FeishuCommand;

    let key = S::event_key(tx).to_owned();
    state
        .route(&key, |window| {
            if availability(&*window, command).is_err() {
                return None;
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
                CommandId::NewWindow => return Some(CommandEffect::NewWindow),
                CommandId::WorkspaceSearch => return Some(CommandEffect::WorkspaceSearch),
                CommandId::Find => return Some(CommandEffect::Find),
                CommandId::Settings => return Some(CommandEffect::Settings),
                CommandId::Quit => return Some(CommandEffect::Quit),
                CommandId::QuickOpen => return Some(CommandEffect::QuickOpen),
                CommandId::OpenFolder => return Some(CommandEffect::OpenFolder),
                CommandId::NewNote => return Some(CommandEffect::NewNote),
                CommandId::SplitRight => return Some(CommandEffect::SplitRight),
                CommandId::FocusNextPane => return Some(CommandEffect::FocusNextPane),
                CommandId::ReopenClosedTab => return Some(CommandEffect::ReopenClosedTab),
                CommandId::ToggleSidebar => return Some(CommandEffect::ToggleSidebar),
                CommandId::ToggleNotifications => return Some(CommandEffect::ToggleNotifications),
                CommandId::OpenFolders => return Some(CommandEffect::OpenFolders),
                CommandId::OpenProblems => return Some(CommandEffect::OpenProblems),
                CommandId::OpenGlossaryBrowser => return Some(CommandEffect::OpenGlossaryBrowser),
                CommandId::OpenReview => return Some(CommandEffect::OpenReview),
                CommandId::OpenSync => return Some(CommandEffect::OpenSync),
                CommandId::OpenPublish => return Some(CommandEffect::OpenPublish),
                CommandId::InsertMedia => return Some(CommandEffect::InsertMedia),
                CommandId::CollectMedia => return Some(CommandEffect::CollectMedia),
                CommandId::CleanEmptyFolders => return Some(CommandEffect::CleanEmptyFolders),
                CommandId::ExportDocument => return Some(CommandEffect::ExportDocument),
                CommandId::ExportSite => return Some(CommandEffect::ExportSite),
                CommandId::ManageSiteVisibility => {
                    return Some(CommandEffect::ManageSiteVisibility);
                }
                CommandId::PublishSite => return Some(CommandEffect::PublishSite),
                CommandId::PublishGitHubDocs => return Some(CommandEffect::PublishGitHubDocs),
                CommandId::GitHubSignIn => return Some(CommandEffect::GitHubSignIn),
                CommandId::GitHubCreateRepo => return Some(CommandEffect::GitHubCreateRepo),
                CommandId::FeishuImport => {
                    return Some(CommandEffect::Feishu(FeishuCommand::Import));
                }
                CommandId::FeishuLink => return Some(CommandEffect::Feishu(FeishuCommand::Link)),
                CommandId::FeishuCreate => {
                    return Some(CommandEffect::Feishu(FeishuCommand::Create));
                }
                CommandId::FeishuSync => return Some(CommandEffect::Feishu(FeishuCommand::Sync)),
                CommandId::FeishuDiff => return Some(CommandEffect::Feishu(FeishuCommand::Diff)),
                CommandId::FeishuUnlink => {
                    return Some(CommandEffect::Feishu(FeishuCommand::Unlink));
                }
                CommandId::PrintDocument => return Some(CommandEffect::PrintDocument),
                CommandId::TogglePerfMonitor => return Some(CommandEffect::TogglePerfMonitor),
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
    query: TextEdit,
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
///
/// `lens` locates the host-owned [`Palette`]; `on_effect` must perform the
/// returned host work (open a shared window, show find/search, run the quit
/// consent flow) and may be a no-op in tests. The host mounts this element
/// only while [`Palette::is_open`] and routes Cmd/Ctrl+Shift+P to
/// [`Palette::open`]. Escape or an outside press closes it, Up/Down move the
/// highlight, and Enter runs the selected row.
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
        .label(crate::i18n::tr("command_palette.search_placeholder"))
        .help(crate::i18n::tr("command_palette.no_match_hint"))
        .placeholder(
            crate::i18n::tr("command_palette.search_placeholder"),
            theme.muted,
        )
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
        .label(crate::i18n::tr("shell.commands_btn"))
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

    col()
        .key(PALETTE_KEY)
        .role("dialog")
        .label(crate::i18n::tr("command_palette.title"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .px(16.0)
        .center()
        .fill(kit.c.scrim)
        .modal(true, {
            let lens = Rc::clone(&lens);
            move |host: &mut S| lens(host).close()
        })
        .on_key_preview({
            let lens = Rc::clone(&lens);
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
            }
        })
        .child(
            frosted_surface(
                col()
                    .key("command-palette-panel")
                    .w_full()
                    .max_w(560.0)
                    .max_h(460.0)
                    .px(10.0)
                    .py(10.0)
                    .gap(8.0)
                    .child(
                        row()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .px(4.0)
                            .child(
                                text(crate::i18n::tr("shell.commands_btn"))
                                    .font(theme.detail)
                                    .color(theme.muted),
                            )
                            .child(
                                text(crate::i18n::text(
                                    "command_palette.count_of",
                                    &[
                                        ("visible".to_owned(), palette.visible.len().to_string()),
                                        ("total".to_owned(), COMMANDS.len().to_string()),
                                    ],
                                    &format!("{} of {}", palette.visible.len(), COMMANDS.len()),
                                ))
                                .key("command-palette-count")
                                .font(theme.detail)
                                .color(theme.muted),
                            ),
                    )
                    .child(field)
                    .child(el().w_full().h(1.0).fill(theme.rule))
                    .child(scrolled_list),
                theme,
                10.0,
            )
            .transition(
                Transition::scale(0.96)
                    .combined(Transition::opacity())
                    .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH)),
            ),
        )
}

fn localized_reason(reason: &'static str) -> String {
    match reason {
        NO_DOCUMENT_REASON => crate::i18n::tr("command_palette.reason_no_doc"),
        NOTHING_TO_UNDO_REASON => crate::i18n::tr("command_palette.reason_nothing_undo"),
        NOTHING_TO_REDO_REASON => crate::i18n::tr("command_palette.reason_nothing_redo"),
        PLUGIN_DISABLED_REASON => crate::i18n::tr("command_palette.reason_plugin_disabled"),
        NO_WORKSPACE_REASON => crate::i18n::tr("command_palette.reason_no_workspace"),
        WORKSPACE_ONLY_REASON => crate::i18n::tr("command_palette.reason_workspace_only"),
        MARKDOWN_ONLY_REASON => crate::i18n::tr("command_palette.reason_markdown_only"),
        READ_ONLY_REASON => crate::i18n::tr("command_palette.reason_read_only"),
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
        .on_press_tx(move |host: &mut S, tx| run(host, tx, command, &lens, &sink))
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
    let heading = crate::i18n::text(
        "command_palette.no_match_for",
        &[("query".to_owned(), query.to_owned())],
        &format!("No commands match “{query}”"),
    );
    let hint = crate::i18n::tr("command_palette.no_match_hint");
    col()
        .key(EMPTY_KEY)
        .role("status")
        .label(format!("{heading}. {hint}"))
        .w_full()
        .px(12.0)
        .py(22.0)
        .child(
            text(heading)
                .font(theme.ui)
                .color(theme.ink)
                .wrap_anywhere(),
        )
        .child(
            text(hint)
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere()
                .a11y_hidden(),
        )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;

    use rune::{ElementInfo, Env, Runtime};
    use tempfile::TempDir;

    use super::*;
    use crate::find::FindPanel;
    use crate::state::{WindowView, WindowViewMut, WorkbenchState};

    fn workspace() -> (TempDir, WorkbenchState) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let state = WorkbenchState::open_for_tests(&root).unwrap();
        (temp, state)
    }

    fn note(temp: &TempDir, contents: &str) {
        fs::write(temp.path().join("workspace/note.md"), contents).unwrap();
    }

    fn ids(palette: &Palette) -> Vec<CommandId> {
        palette.matches().map(|spec| spec.command).collect()
    }

    #[test]
    fn exact_ids_and_cjk_queries_select_the_expected_commands() {
        let mut palette = Palette::default();
        palette.open();
        assert_eq!(ids(&palette), CommandId::ALL);
        for (query, expected) in [
            ("保存", CommandId::Save),
            ("关闭", CommandId::CloseTab),
            ("editor.projection.live", CommandId::LiveProjection),
            ("Find", CommandId::Find),
        ] {
            *palette.query_edit() = TextEdit::new(query);
            palette.refilter();
            assert_eq!(palette.selected_id(), Some(expected), "query {query:?}");
        }
        *palette.query_edit() = TextEdit::new("  🙂  ");
        palette.refilter();
        assert_eq!(palette.selected_id(), None);
        palette.step(true);
        *palette.query_edit() = TextEdit::new("window");
        palette.refilter();
        assert_eq!(palette.selected_id(), Some(CommandId::NewWindow));
        palette.open();
        palette.step(true);
        assert_eq!(palette.selected_id(), Some(CommandId::NewWindow));
        palette.step(false);
        assert_eq!(palette.selected_id(), Some(CommandId::Save));
        assert_eq!(CommandId::from_id("EDIT.UNDO"), Some(CommandId::Undo));
        assert_eq!(CommandId::from_id("edit.un"), None);
    }

    #[test]
    fn availability_and_dirty_close_use_the_real_session() {
        let (temp, mut state) = workspace();
        note(&temp, "saved");
        let mut tx = Tx::default();
        assert_eq!(
            availability(&state, CommandId::Find),
            Err(NO_DOCUMENT_REASON)
        );
        assert_eq!(execute(&mut state, &mut tx, CommandId::Save), None);
        assert_eq!(state.status(), None);

        let id = state.open_markdown("note.md").unwrap();
        assert_eq!(
            availability(&state, CommandId::Undo),
            Err(NOTHING_TO_UNDO_REASON)
        );
        assert_eq!(
            execute(&mut state, &mut tx, CommandId::Find),
            Some(CommandEffect::Find)
        );
        assert!(state.insert_text("draft "));
        assert_eq!(
            availability(&state, CommandId::Redo),
            Err(NOTHING_TO_REDO_REASON)
        );
        assert_eq!(execute(&mut state, &mut tx, CommandId::Undo), None);
        assert_eq!(state.document_text(id).as_deref(), Some("saved"));
        assert_eq!(execute(&mut state, &mut tx, CommandId::Redo), None);
        assert_eq!(state.document_text(id).as_deref(), Some("draft saved"));

        // A dirty close is refused by the workbench itself: the tab survives,
        // its shared session is intact, and the usual status explains why.
        assert_eq!(execute(&mut state, &mut tx, CommandId::CloseTab), None);
        assert_eq!(state.tabs().tabs(), &[id]);
        assert!(
            state
                .status()
                .is_some_and(|status| status.starts_with("save changes before closing: note.md"))
        );
        assert_eq!(
            execute(&mut state, &mut tx, CommandId::LiveProjection),
            None
        );
        assert_eq!(state.projection(), Some(ProjectionPolicy::LiveWysiwyg));
        assert_eq!(
            execute(&mut state, &mut tx, CommandId::SourceProjection),
            None
        );
        assert_eq!(state.projection(), Some(ProjectionPolicy::RawSource));
        assert_eq!(execute(&mut state, &mut tx, CommandId::SelectAll), None);
        assert_eq!(state.selected_text().as_deref(), Some("draft saved"));
        assert_eq!(
            execute(&mut state, &mut tx, CommandId::NewWindow),
            Some(CommandEffect::NewWindow)
        );
        assert_eq!(
            execute(&mut state, &mut tx, CommandId::Quit),
            Some(CommandEffect::Quit)
        );

        assert_eq!(execute(&mut state, &mut tx, CommandId::Save), None);
        // CommandId::Save runs through non-blocking SaveFlow; drain its worker
        // completion via the real poll path before verifying status and close.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while state.windows[crate::state::MAIN_WINDOW_KEY]
            .sub
            .save_flow
            .has_in_flight()
            && std::time::Instant::now() < deadline
        {
            crate::workbench_host::poll_all(
                &mut state,
                crate::state::MAIN_WINDOW_KEY,
                0.0,
                &mut tx,
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        crate::workbench_host::poll_all(&mut state, crate::state::MAIN_WINDOW_KEY, 0.0, &mut tx);
        assert_eq!(state.status(), Some("Saved note.md"));
        assert_eq!(execute(&mut state, &mut tx, CommandId::CloseTab), None);
        assert!(state.tabs().is_empty());
        assert!(state.workspace().document(id).is_none());
    }

    struct Harness {
        workbench: WorkbenchState,
        palette: Palette,
        effects: Vec<CommandEffect>,
    }

    impl WindowHost for Harness {
        fn view(&self, key: Option<&str>) -> Option<WindowView<'_>> {
            self.workbench.view(key)
        }
        fn find_mut(&mut self, key: &str) -> Option<&mut FindPanel> {
            self.workbench.find_mut(key)
        }
        fn palette_mut(&mut self, _key: &str) -> Option<&mut Palette> {
            Some(&mut self.palette)
        }
        fn search_mut(
            &mut self,
            key: &str,
        ) -> Option<&mut crate::workspace_search::WorkspaceSearch> {
            self.workbench.search_mut(key)
        }
        fn settings_panel_mut(&mut self, key: &str) -> Option<&mut crate::settings::SettingsPanel> {
            self.workbench.settings_panel_mut(key)
        }
        fn command_effect(&mut self, effect: CommandEffect, _tx: &mut Tx) {
            self.effects.push(effect);
        }
        fn route<R>(
            &mut self,
            key: &str,
            operation: impl FnOnce(&mut WindowViewMut<'_>) -> R,
        ) -> Option<R> {
            self.workbench.route(key, operation)
        }
    }

    fn harness_view(state: &Harness, cx: &mut Cx<Harness>) -> El {
        let mut root = col().key("harness-root");
        if state.palette.is_open() {
            root = root.child(view(
                &state.workbench,
                &state.palette,
                cx,
                |state| &mut state.palette,
                |state, effect, _tx| state.effects.push(effect),
            ));
        }
        root
    }

    fn runtime(mut harness: Harness) -> Runtime<Harness> {
        harness.palette.open();
        let mut runtime = Runtime::new(harness, harness_view, (900.0, 650.0), Env::new(true, 1.0));
        runtime.frame(0.0);
        runtime
    }

    fn live(runtime: &Runtime<Harness>, key: &str) -> Option<ElementInfo> {
        runtime
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key) && !element.exiting)
    }

    #[test]
    fn runtime_filters_cjk_submits_and_dirty_close_stays_refused() {
        let (temp, mut workbench) = workspace();
        note(&temp, "saved");
        let id = workbench.open_markdown("note.md").unwrap();
        workbench.insert_text("draft ");
        let mut runtime = runtime(Harness {
            workbench,
            palette: Palette::default(),
            effects: Vec::new(),
        });
        runtime.click(QUERY_KEY);
        runtime.key(KeyEvent::from(Key::Text("关闭".to_owned())));
        runtime.frame(1.0 / 60.0);
        assert_eq!(ids(&runtime.state.palette), [CommandId::CloseTab]);
        assert_eq!(
            live(&runtime, &row_key(CommandId::CloseTab)).map(|row| row.role),
            Some("option")
        );
        assert!(live(&runtime, &row_key(CommandId::Save)).is_none());

        runtime.key(KeyEvent::from(Key::Enter));
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.palette.is_open());
        assert_eq!(runtime.state.workbench.tabs().tabs(), &[id]);
        assert!(
            runtime
                .state
                .workbench
                .status()
                .is_some_and(|status| status.starts_with("save changes before closing: note.md"))
        );
        assert!(runtime.state.effects.is_empty());

        runtime.state.palette.open();
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);
        runtime.click(QUERY_KEY);
        runtime.key(KeyEvent::from(Key::Escape));
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.palette.is_open());
        assert!(live(&runtime, QUERY_KEY).is_none());
    }

    #[test]
    fn runtime_rows_emit_host_effects_and_skip_disabled_commands() {
        let (_temp, workbench) = workspace();
        let mut runtime = runtime(Harness {
            workbench,
            palette: Palette::default(),
            effects: Vec::new(),
        });
        runtime.click(&row_key(CommandId::Undo));
        runtime.frame(1.0 / 60.0);
        assert!(runtime.state.palette.is_open());
        assert!(runtime.state.effects.is_empty());

        runtime.state.palette.open();
        *runtime.state.palette.query_edit() = TextEdit::new("new window");
        runtime.state.palette.refilter();
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);
        runtime.click(QUERY_KEY);
        runtime.key(KeyEvent::from(Key::Enter));
        runtime.frame(1.0 / 60.0);
        assert!(!runtime.state.palette.is_open());
        assert_eq!(runtime.state.effects, [CommandEffect::NewWindow]);
        assert!(runtime.state.workbench.tabs().is_empty());
    }
}
