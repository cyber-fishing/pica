//! The icons chrome may show, and the asset source that serves them.

use gpui::{App, Hsla, IntoElement, RenderOnce, SharedString, Window, px};
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon as ComponentIcon, Sizable as _};

/// A glyph of the chrome icon set (Lucide). Each variant names what it shows,
/// not where it is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, IntoElement)]
pub enum Icon {
    /// A document.
    File,
    /// A document with text lines.
    FileText,
    /// A document with an outward arrow: export.
    Export,
    /// A document with a plus sign: new file.
    FilePlus,
    /// A closed folder.
    Folder,
    /// An open folder.
    FolderOpen,
    /// A folder with a plus sign: new folder.
    FolderPlus,
    /// A pencil: rename or edit.
    Pencil,
    /// A bin: delete.
    Trash,
    /// Two overlapping sheets: copy.
    Copy,
    /// A magnifier: search.
    Search,
    /// An eye: show concealed entries.
    Eye,
    /// A crossed-out eye: hide concealed entries.
    EyeOff,
    /// `.*`: regular-expression matching.
    Regex,
    /// Upper- and lowercase letters: case-sensitive matching.
    CaseSensitive,
    /// A word bounded by lines: whole-word matching.
    WholeWord,
    /// Search and replace.
    Replace,
    /// Search and replace every match.
    ReplaceAll,
    /// An upward arrow: previous.
    ArrowUp,
    /// A downward arrow: next.
    ArrowDown,
    /// A gear: settings.
    Settings,
    /// A cross: close or dismiss.
    Close,
    /// A plus sign.
    Plus,
    /// A minus sign.
    Minus,
    /// A tick.
    Check,
    /// A chevron pointing down: expanded.
    ChevronDown,
    /// A chevron pointing right: collapsed.
    ChevronRight,
    /// A chevron pointing left: return to a previous location.
    ChevronLeft,
    /// Three dots: more actions.
    Ellipsis,
    /// An encircled `i`: information.
    Info,
    /// A triangle with `!`: warning.
    Warning,
    /// An encircled `!`: error.
    Error,
    /// An encircled tick: success.
    Success,
    /// A sun: the light theme.
    Sun,
    /// A moon: the dark theme.
    Moon,
    /// A tree of list rows: outline.
    Outline,
    /// A panel at the left edge: the sidebar.
    Sidebar,
    /// An arrow leaving a box: open externally.
    ExternalLink,
    /// Circling arrows: refresh.
    Refresh,
    /// Two stacked documents: a collection of files.
    Files,
    /// A robot head: an AI agent.
    Bot,
    /// A magnifier over lines of text: search in text.
    TextSearch,
    /// An inbox tray: nothing waiting.
    Inbox,
    /// A box split into two columns: split side by side.
    Columns,
    /// A left panel with an arrow pointing in: collapse the sidebar.
    PanelLeftClose,
    /// A left panel with an arrow pointing out: expand the sidebar.
    PanelLeftOpen,
    /// A branching line: Git.
    GitBranch,
    /// A list folding into its parent: collapse all tree rows.
    ListCollapse,
    /// The GitHub mark: the GitHub account.
    GitHub,
    /// An arrow leaving a door: sign out.
    SignOut,
}

impl Icon {
    /// Every icon, for the gallery and the asset test.
    pub const ALL: &'static [Self] = &[
        Self::File,
        Self::FileText,
        Self::Export,
        Self::FilePlus,
        Self::Folder,
        Self::FolderOpen,
        Self::FolderPlus,
        Self::Pencil,
        Self::Trash,
        Self::Copy,
        Self::Search,
        Self::Eye,
        Self::EyeOff,
        Self::Regex,
        Self::CaseSensitive,
        Self::WholeWord,
        Self::Replace,
        Self::ReplaceAll,
        Self::ArrowUp,
        Self::ArrowDown,
        Self::Settings,
        Self::Close,
        Self::Plus,
        Self::Minus,
        Self::Check,
        Self::ChevronDown,
        Self::ChevronRight,
        Self::ChevronLeft,
        Self::Ellipsis,
        Self::Info,
        Self::Warning,
        Self::Error,
        Self::Success,
        Self::Sun,
        Self::Moon,
        Self::Outline,
        Self::Sidebar,
        Self::ExternalLink,
        Self::Refresh,
        Self::Files,
        Self::Bot,
        Self::TextSearch,
        Self::Inbox,
        Self::Columns,
        Self::PanelLeftClose,
        Self::PanelLeftOpen,
        Self::ListCollapse,
        Self::GitBranch,
        Self::GitHub,
        Self::SignOut,
    ];

    pub(super) fn name(self) -> IconName {
        match self {
            Self::File => IconName::File,
            Self::FileText => IconName::FileText,
            Self::Export => IconName::FileOutput,
            Self::FilePlus => IconName::FilePlus,
            Self::Folder => IconName::Folder,
            Self::FolderOpen => IconName::FolderOpen,
            Self::FolderPlus => IconName::FolderPlus,
            Self::Pencil => IconName::Pencil,
            Self::Trash => IconName::Trash,
            Self::Copy => IconName::Copy,
            Self::Search => IconName::Search,
            Self::Eye => IconName::Eye,
            Self::EyeOff => IconName::EyeOff,
            Self::Regex => IconName::Regex,
            Self::CaseSensitive => IconName::CaseSensitive,
            Self::WholeWord => IconName::WholeWord,
            Self::Replace => IconName::Replace,
            Self::ReplaceAll => IconName::ReplaceAll,
            Self::ArrowUp => IconName::ArrowUp,
            Self::ArrowDown => IconName::ArrowDown,
            Self::Settings => IconName::Settings,
            Self::Close => IconName::Close,
            Self::Plus => IconName::Plus,
            Self::Minus => IconName::Minus,
            Self::Check => IconName::Check,
            Self::ChevronDown => IconName::ChevronDown,
            Self::ChevronRight => IconName::ChevronRight,
            Self::ChevronLeft => IconName::ChevronLeft,
            Self::Ellipsis => IconName::Ellipsis,
            Self::Info => IconName::Info,
            Self::Warning => IconName::TriangleAlert,
            Self::Error => IconName::CircleAlert,
            Self::Success => IconName::CircleCheck,
            Self::Sun => IconName::Sun,
            Self::Moon => IconName::Moon,
            Self::Outline => IconName::ListTree,
            Self::Sidebar => IconName::PanelLeft,
            Self::ExternalLink => IconName::ExternalLink,
            Self::Refresh => IconName::RefreshCw,
            Self::Files => IconName::Files,
            Self::Bot => IconName::Bot,
            Self::TextSearch => IconName::TextSearch,
            Self::Inbox => IconName::Inbox,
            Self::Columns => IconName::Columns2,
            Self::PanelLeftClose => IconName::PanelLeftClose,
            Self::PanelLeftOpen => IconName::PanelLeftOpen,
            Self::ListCollapse => IconName::ListCollapse,
            Self::GitBranch => IconName::GitBranch,
            Self::GitHub => IconName::Github,
            Self::SignOut => IconName::LogOut,
        }
    }

    /// Where the glyph lives in the [`Assets`](super::Assets) source.
    #[must_use]
    pub fn path(self) -> SharedString {
        self.name().path()
    }

    /// The icon as an element, sized and coloured by the surrounding text
    /// unless [`IconElement::size`] or [`IconElement::color`] say otherwise.
    #[must_use]
    pub fn element(self) -> IconElement {
        IconElement {
            icon: self,
            size: None,
            color: None,
        }
    }

    pub(super) fn component(self) -> ComponentIcon {
        ComponentIcon::new(self.name())
    }
}

/// An [`Icon`] placed in a layout.
#[derive(IntoElement)]
pub struct IconElement {
    icon: Icon,
    size: Option<f32>,
    color: Option<Hsla>,
}

impl IconElement {
    /// Draws the glyph `size` logical pixels square.
    #[must_use]
    pub fn size(mut self, size: f32) -> Self {
        self.size = Some(size);
        self
    }

    /// Draws the glyph in `color`.
    #[must_use]
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

impl RenderOnce for IconElement {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        use gpui::Styled as _;
        let mut icon = self.icon.component();
        if let Some(size) = self.size {
            icon = icon.with_size(px(size));
        }
        if let Some(color) = self.color {
            icon = icon.text_color(color);
        }
        icon
    }
}

impl RenderOnce for Icon {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.element().render(window, cx)
    }
}
