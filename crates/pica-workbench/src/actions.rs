//! Closed product-action metadata registry shared by menus, toolbars, context
//! menus, keybindings, and the command palette.

use pica_buffer::Revision;
use pica_settings::PluginSettings;
use pica_workspace::{DocumentId, WorkspacePath};

use crate::export_model::Unavailable;
use crate::keybindings::ShortcutPlatform;

/// Stable identifier of the local-document export command.
pub const EXPORT_DOCUMENT_ID: &str = "document.export";
/// Stable identifier of the media-import command.
pub const INSERT_MEDIA_ID: &str = "editor.insert_media";
/// Stable identifier for the active document’s local versions.
pub const LOCAL_HISTORY_ID: &str = "document.local_history";
/// Search this document (or the active PDF or Settings panel).
pub const FIND_DOCUMENT_ID: &str = "editor.find";
/// Show the replacement field for the active editable note.
pub const REPLACE_DOCUMENT_ID: &str = "editor.replace";
/// Stable identifier for commenting on the selection or current line.
pub const ADD_COMMENT_ID: &str = "editor.add_comment";
/// Stable identifier for showing and hiding the comment inspector.
pub const TOGGLE_COMMENTS_ID: &str = "workbench.toggle_comments";
/// Stable identifier of the Format Document command.
pub const FORMAT_DOCUMENT_ID: &str = "editor.format_document";
/// Stable identifier of the live table operations menu command.
pub const TABLE_OPERATIONS_ID: &str = "editor.table_operations";
/// Stable identifier of the PDF page link insertion command.
pub const INSERT_PDF_PAGE_LINK_ID: &str = "editor.insert_pdf_page_link";
/// Stable identifier of the new workbench window command.
pub const NEW_WINDOW_ID: &str = "workbench.new_window";
/// Stable identifier of the settings command.
pub const OPEN_SETTINGS_ID: &str = "workbench.open_settings";
/// Stable identifier of the Live/Source projection command.
pub const TOGGLE_PROJECTION_ID: &str = "editor.toggle_projection";
/// Stable identifier for toggling collapse/expand on the current heading section.
pub const TOGGLE_SECTION_FOLD_ID: &str = "editor.toggle_section_fold";
/// Stable identifier for toggling a reading bookmark on the current line.
pub const TOGGLE_BOOKMARK_ID: &str = "editor.toggle_bookmark";
/// Stable identifier for jumping to the next reading bookmark in the active document.
pub const NEXT_BOOKMARK_ID: &str = "editor.next_bookmark";
/// Stable identifier for jumping to the previous reading bookmark in the active document.
pub const PREV_BOOKMARK_ID: &str = "editor.prev_bookmark";
/// Stable identifier for opening the active document's bookmarks jump-back popover.
pub const LIST_BOOKMARKS_ID: &str = "workbench.list_bookmarks";
/// Stable identifier of the command palette itself.
pub const SHOW_COMMAND_PALETTE_ID: &str = "workbench.show_command_palette";
/// Stable identifier of the persistent right Actions sidebar toggle (#542).
pub const TOGGLE_ACTIONS_PANEL_ID: &str = "workbench.toggle_actions_panel";
/// Stable identifier of the workspace search command.
pub const WORKSPACE_SEARCH_ID: &str = "workspace.search";
/// Stable identifier of the GitHub sign-in command.
pub const GITHUB_SIGN_IN_ID: &str = "github.sign_in";
/// Stable identifier of the GitHub sign-out command.
pub const GITHUB_SIGN_OUT_ID: &str = "github.sign_out";
/// Stable identifier of the create GitHub repository command.
pub const GITHUB_CREATE_REPOSITORY_ID: &str = "github.create_repository";
/// Stable identifier of the GitHub Manager command.
pub const GITHUB_OPEN_MANAGER_ID: &str = "github.open_manager";
/// Stable identifier of the generic Git site publish command.
pub const SITE_PUBLISH_ID: &str = "site.publish";
/// Stable identifier of the GitHub docs site publish command.
pub const SITE_PUBLISH_GITHUB_DOCS_ID: &str = "site.publish_github_docs";
/// Stable identifier of the website visibility toggle command.
pub const SITE_TOGGLE_VISIBILITY_ID: &str = "site.toggle_visibility";
/// Stable identifier of the frontmatter draft toggle command.
pub const TOGGLE_DRAFT_ID: &str = "editor.toggle_draft";
/// Stable identifier of the Feishu import command.
pub const FEISHU_IMPORT_ID: &str = "feishu.import";
/// Stable identifier of the Feishu sync command.
pub const FEISHU_SYNC_ID: &str = "feishu.sync";
/// Stable identifier of the Feishu unlink command.
pub const FEISHU_UNLINK_ID: &str = "feishu.unlink";
/// Stable identifier of the Feishu link command.
pub const FEISHU_LINK_ID: &str = "feishu.link";
/// Stable identifier of the Feishu diff command.
pub const FEISHU_DIFF_ID: &str = "feishu.diff";
/// Stable identifier of the Feishu create command.
pub const FEISHU_CREATE_ID: &str = "feishu.create";

/// Platform-specific default chord and owning key context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefaultBinding {
    /// macOS chord (`cmd` primary).
    pub mac: &'static str,
    /// Linux and Windows chord (`ctrl` primary).
    pub other: &'static str,
    /// Logical key context (`None` = workbench global).
    pub context: Option<&'static str>,
}

impl DefaultBinding {
    /// Returns the chord specification string for `platform`.
    #[must_use]
    pub const fn chord(self, platform: ShortcutPlatform) -> &'static str {
        match platform {
            ShortcutPlatform::Mac => self.mac,
            ShortcutPlatform::Other => self.other,
        }
    }
}

/// Document resource kind a command requires.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentKind {
    /// Works regardless of active document.
    Any,
    /// Requires a workspace Markdown document.
    Markdown,
}

/// When a command freezes the document revision it operates on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevisionPolicy {
    /// Does not capture a revision snapshot.
    NotCaptured,
    /// Captures revision when background work begins.
    BackgroundStart,
}

/// Target contract declared by a registered action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetRequirement {
    /// Required resource kind.
    pub document: DocumentKind,
    /// Revision capture semantics.
    pub revision: RevisionPolicy,
}

/// How an unavailable target is represented on explanatory surfaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnavailablePolicy {
    /// Remains enabled on explanatory surfaces to open an explanatory panel.
    Explain,
    /// Disabled until a matching target is active.
    Disable,
}

/// Product surface presenting registered actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionSurface {
    /// OS or in-window menu bar and overflow menus.
    Menu,
    /// Directly visible toolbar button.
    Toolbar,
    /// Tab or file-tree context menu.
    ContextMenu,
    /// Command palette (`Mod+Shift+P`).
    CommandPalette,
}

impl ActionSurface {
    fn explains_unavailable(self) -> bool {
        matches!(self, Self::Menu | Self::CommandPalette)
    }
}

/// Menu section where a menu-exposed action belongs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuSection {
    /// File menu.
    File,
    /// Edit menu.
    Edit,
    /// View menu.
    View,
}

/// Exact target captured when resolving an action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionTarget {
    /// Open Markdown document at a captured revision.
    OpenMarkdown {
        /// Canonical workspace document identity.
        document: DocumentId,
        /// Revision at resolution time.
        revision: Revision,
    },
    /// Unopened Markdown file chosen from the file tree.
    WorkspaceMarkdown(WorkspacePath),
    /// Open editable non-Markdown UTF-8 text file.
    SourceText {
        /// Canonical workspace document identity.
        document: DocumentId,
        /// Revision at resolution time.
        revision: Revision,
    },
    /// Open PDF tab.
    Pdf,
    /// Open standalone read-only media/image/binary resource.
    Resource(WorkspacePath),
    /// Settings tab.
    Settings,
    /// No active document.
    NoDocument,
}

impl ActionTarget {
    /// Open document ID, if this target is an open text or Markdown document.
    #[must_use]
    pub fn document(&self) -> Option<DocumentId> {
        match self {
            Self::OpenMarkdown { document, .. } | Self::SourceText { document, .. } => {
                Some(*document)
            }
            _ => None,
        }
    }

    /// Captured revision, if open.
    #[must_use]
    pub fn revision(&self) -> Option<Revision> {
        match self {
            Self::OpenMarkdown { revision, .. } | Self::SourceText { revision, .. } => {
                Some(*revision)
            }
            _ => None,
        }
    }

    /// Whether two targets refer to the same underlying resource (ignoring revision).
    #[must_use]
    pub fn same_resource(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::OpenMarkdown { document: a, .. }, Self::OpenMarkdown { document: b, .. })
            | (Self::SourceText { document: a, .. }, Self::SourceText { document: b, .. }) => {
                a == b
            }
            (Self::WorkspaceMarkdown(a), Self::WorkspaceMarkdown(b))
            | (Self::Resource(a), Self::Resource(b)) => a == b,
            (Self::Pdf, Self::Pdf)
            | (Self::Settings, Self::Settings)
            | (Self::NoDocument, Self::NoDocument) => true,
            _ => false,
        }
    }

    /// Whether this target satisfies [`DocumentKind::Markdown`].
    #[must_use]
    pub fn is_markdown(&self) -> bool {
        matches!(self, Self::OpenMarkdown { .. } | Self::WorkspaceMarkdown(_))
    }

    /// Unavailability reason when a Markdown target is required.
    #[must_use]
    pub fn unavailable(&self) -> Option<Unavailable> {
        match self {
            Self::OpenMarkdown { .. } | Self::WorkspaceMarkdown(_) => None,
            Self::Pdf => Some(Unavailable::Pdf),
            Self::SourceText { .. } | Self::Resource(_) => Some(Unavailable::Resource),
            Self::Settings => Some(Unavailable::Settings),
            Self::NoDocument => Some(Unavailable::NoDocument),
        }
    }
}

/// Framework-agnostic descriptor for one product action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActionSpec {
    /// Stable persisted action ID.
    pub id: &'static str,
    /// Localized title key.
    pub title_key: &'static str,
    /// Localized accessible name key.
    pub accessibility_key: &'static str,
    /// Default keybinding chord, if any.
    pub default_binding: Option<DefaultBinding>,
    /// Target requirement.
    pub target: TargetRequirement,
    /// Policy when target is unavailable.
    pub unavailable: UnavailablePolicy,
    /// Optional localized unavailability explanation key.
    pub unavailable_key: Option<&'static str>,
    /// Menu bar section if exposed in menus.
    pub menu_section: Option<MenuSection>,
    /// Whether shown in the command palette.
    pub command_palette: bool,
    /// Whether users may rebind this action in `keybindings.toml`.
    pub rebindable: bool,
}

impl ActionSpec {
    /// Whether this action is allowed on `surface`.
    #[must_use]
    pub fn allows(&self, surface: ActionSurface) -> bool {
        match surface {
            ActionSurface::Menu => self.menu_section.is_some(),
            ActionSurface::CommandPalette => self.command_palette,
            ActionSurface::Toolbar | ActionSurface::ContextMenu => true,
        }
    }

    /// Localized title in the current locale.
    #[must_use]
    pub fn title(&self) -> String {
        crate::i18n::tr(self.title_key)
    }
}

/// One resolved action for a given target and surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedAction {
    /// Descriptor metadata.
    pub spec: &'static ActionSpec,
    /// Target captured during resolution.
    pub target: ActionTarget,
    /// Whether this entry should be displayed.
    pub visible: bool,
    /// Whether invoking this entry executes.
    pub enabled: bool,
    /// Unavailability reason when not directly operable.
    pub unavailable: Option<Unavailable>,
}

impl ResolvedAction {
    /// Localized explanation when unavailable.
    #[must_use]
    pub fn unavailable_message(&self) -> Option<String> {
        let reason = self.unavailable?;
        if let Some(key) = self.spec.unavailable_key {
            return Some(crate::i18n::tr(key));
        }
        let key = match reason {
            Unavailable::NoDocument => "export.no_document",
            Unavailable::Pdf => "export.unavailable_pdf",
            Unavailable::Resource => "export.unavailable_resource",
            Unavailable::Settings => "export.unavailable_settings",
        };
        Some(crate::i18n::tr(key))
    }
}

mod catalog;
pub use catalog::ACTIONS;

/// Finds a registered action spec by stable ID.
#[must_use]
pub fn action_by_id(id: &str) -> Option<&'static ActionSpec> {
    ACTIONS.iter().find(|action| action.id == id)
}

/// Resolves action `id` for `surface`, `target`, and active `plugins`.
#[must_use]
pub fn resolve_action(
    id: &str,
    surface: ActionSurface,
    target: &ActionTarget,
    plugins: &PluginSettings,
) -> Option<ResolvedAction> {
    if !crate::plugins::action_available(id, plugins) {
        return None;
    }
    let spec = action_by_id(id)?;
    if !spec.allows(surface) {
        return None;
    }
    let available = match spec.target.document {
        DocumentKind::Any => true,
        DocumentKind::Markdown => target.is_markdown(),
    };
    let unavailable = if available {
        None
    } else {
        target.unavailable()
    };
    Some(ResolvedAction {
        spec,
        target: target.clone(),
        visible: available || surface.explains_unavailable(),
        enabled: available || spec.unavailable == UnavailablePolicy::Explain,
        unavailable,
    })
}

/// Resolves all visible actions for `surface`, `target`, and active `plugins`.
#[must_use]
pub fn visible_actions(
    surface: ActionSurface,
    target: &ActionTarget,
    plugins: &PluginSettings,
) -> Vec<ResolvedAction> {
    ACTIONS
        .iter()
        .filter_map(|action| resolve_action(action.id, surface, target, plugins))
        .filter(|action| action.visible)
        .collect()
}

/// All actions eligible for user keybinding customization.
#[must_use]
pub fn rebindable_actions() -> Vec<&'static ActionSpec> {
    ACTIONS.iter().filter(|action| action.rebindable).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_ids_are_unique_and_export_explains_unavailable_targets() {
        let mut ids = std::collections::BTreeSet::new();
        for action in ACTIONS {
            assert!(ids.insert(action.id), "duplicate action {}", action.id);
        }
        let all_on = crate::plugins::all_plugins_enabled();
        let resolved = resolve_action(
            EXPORT_DOCUMENT_ID,
            ActionSurface::CommandPalette,
            &ActionTarget::Pdf,
            &all_on,
        )
        .expect("export visible on palette");
        assert!(resolved.visible);
        assert!(resolved.enabled);
        assert_eq!(resolved.unavailable, Some(Unavailable::Pdf));

        let toolbar = resolve_action(
            EXPORT_DOCUMENT_ID,
            ActionSurface::Toolbar,
            &ActionTarget::Pdf,
            &all_on,
        )
        .expect("resolved");
        assert!(!toolbar.visible);
    }
}
