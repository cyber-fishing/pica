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
/// Stable identifier of the Format Document command.
pub const FORMAT_DOCUMENT_ID: &str = "editor.format_document";
/// Stable identifier of the live table operations menu command.
pub const TABLE_OPERATIONS_ID: &str = "editor.table_operations";
/// Stable identifier of the PDF page link insertion command.
pub(crate) const INSERT_PDF_PAGE_LINK_ID: &str = "editor.insert_pdf_page_link";
/// Stable identifier of the new workbench window command.
pub const NEW_WINDOW_ID: &str = "workbench.new_window";
/// Stable identifier of the settings command.
pub const OPEN_SETTINGS_ID: &str = "workbench.open_settings";
/// Stable identifier of the Live/Source projection command.
pub const TOGGLE_PROJECTION_ID: &str = "editor.toggle_projection";
/// Stable identifier of the command palette itself.
pub const SHOW_COMMAND_PALETTE_ID: &str = "workbench.show_command_palette";
/// Stable identifier of the workspace search command.
pub const WORKSPACE_SEARCH_ID: &str = "workspace.search";
/// Stable identifier of the GitHub sign-in command.
pub const GITHUB_SIGN_IN_ID: &str = "github.sign_in";
/// Stable identifier of the GitHub sign-out command.
pub const GITHUB_SIGN_OUT_ID: &str = "github.sign_out";
/// Stable identifier of the create GitHub repository command.
pub const GITHUB_CREATE_REPOSITORY_ID: &str = "github.create_repository";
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

const ANY_TARGET: TargetRequirement = TargetRequirement {
    document: DocumentKind::Any,
    revision: RevisionPolicy::NotCaptured,
};

const MARKDOWN_TARGET: TargetRequirement = TargetRequirement {
    document: DocumentKind::Markdown,
    revision: RevisionPolicy::NotCaptured,
};

const MARKDOWN_EXPORT_TARGET: TargetRequirement = TargetRequirement {
    document: DocumentKind::Markdown,
    revision: RevisionPolicy::BackgroundStart,
};

/// Closed catalog of registered product actions for the core and its plugins.
pub const ACTIONS: &[ActionSpec] = &[
    ActionSpec {
        id: OPEN_SETTINGS_ID,
        title_key: "menu.settings",
        accessibility_key: "menu.settings",
        default_binding: Some(DefaultBinding {
            mac: "cmd-,",
            other: "ctrl-,",
            context: None,
        }),
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: Some(MenuSection::File),
        command_palette: true,
        rebindable: true,
    },
    ActionSpec {
        id: NEW_WINDOW_ID,
        title_key: "menu.new_window",
        accessibility_key: "menu.new_window",
        default_binding: None,
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: Some(MenuSection::File),
        command_palette: true,
        rebindable: true,
    },
    ActionSpec {
        id: SHOW_COMMAND_PALETTE_ID,
        title_key: "menu.command_palette",
        accessibility_key: "menu.command_palette",
        default_binding: Some(DefaultBinding {
            mac: "cmd-shift-p",
            other: "ctrl-shift-p",
            context: None,
        }),
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: Some(MenuSection::View),
        command_palette: false,
        rebindable: true,
    },
    ActionSpec {
        id: TOGGLE_PROJECTION_ID,
        title_key: "menu.toggle_projection",
        accessibility_key: "menu.toggle_projection",
        default_binding: Some(DefaultBinding {
            mac: "cmd-/",
            other: "ctrl-/",
            context: None,
        }),
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: Some(MenuSection::View),
        command_palette: true,
        rebindable: true,
    },
    ActionSpec {
        id: EXPORT_DOCUMENT_ID,
        title_key: "menu.export",
        accessibility_key: "menu.export",
        default_binding: Some(DefaultBinding {
            mac: "cmd-shift-e",
            other: "ctrl-shift-e",
            context: None,
        }),
        target: MARKDOWN_EXPORT_TARGET,
        unavailable: UnavailablePolicy::Explain,
        unavailable_key: None,
        menu_section: Some(MenuSection::File),
        command_palette: true,
        rebindable: true,
    },
    ActionSpec {
        id: INSERT_MEDIA_ID,
        title_key: "menu.insert_media",
        accessibility_key: "menu.insert_media",
        default_binding: Some(DefaultBinding {
            mac: "cmd-shift-i",
            other: "ctrl-shift-i",
            context: Some("EditorView"),
        }),
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: Some(MenuSection::Edit),
        command_palette: true,
        rebindable: true,
    },
    ActionSpec {
        id: FORMAT_DOCUMENT_ID,
        title_key: "menu.format_document",
        accessibility_key: "menu.format_document",
        default_binding: Some(DefaultBinding {
            mac: "alt-shift-f",
            other: "alt-shift-f",
            context: Some("EditorView"),
        }),
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: Some(MenuSection::Edit),
        command_palette: true,
        rebindable: true,
    },
    ActionSpec {
        id: TABLE_OPERATIONS_ID,
        title_key: "editor.table_menu_label",
        accessibility_key: "editor.table_menu_label",
        default_binding: Some(DefaultBinding {
            mac: "shift-f10",
            other: "shift-f10",
            context: Some("EditorView"),
        }),
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: false,
        rebindable: false,
    },
    ActionSpec {
        id: INSERT_PDF_PAGE_LINK_ID,
        title_key: "menu.insert_pdf_page_link",
        accessibility_key: "menu.insert_pdf_page_link",
        default_binding: Some(DefaultBinding {
            mac: "cmd-alt-l",
            other: "ctrl-alt-l",
            context: None,
        }),
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: Some(MenuSection::Edit),
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: WORKSPACE_SEARCH_ID,
        title_key: "menu.search_workspace",
        accessibility_key: "menu.search_workspace",
        default_binding: Some(DefaultBinding {
            mac: "cmd-shift-f",
            other: "ctrl-shift-f",
            context: None,
        }),
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: Some(MenuSection::Edit),
        command_palette: true,
        rebindable: true,
    },
    ActionSpec {
        id: LOCAL_HISTORY_ID,
        title_key: "desk.history",
        accessibility_key: "desk.history",
        default_binding: None,
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: true,
    },
    ActionSpec {
        id: TOGGLE_DRAFT_ID,
        title_key: "frontmatter.toggle_draft",
        accessibility_key: "frontmatter.toggle_draft",
        default_binding: None,
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: true,
    },
    ActionSpec {
        id: GITHUB_SIGN_IN_ID,
        title_key: "github.sign_in",
        accessibility_key: "github.sign_in",
        default_binding: None,
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: GITHUB_SIGN_OUT_ID,
        title_key: "github.sign_out",
        accessibility_key: "github.sign_out",
        default_binding: None,
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: GITHUB_CREATE_REPOSITORY_ID,
        title_key: "github.create_repository",
        accessibility_key: "github.create_repository",
        default_binding: None,
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: SITE_PUBLISH_ID,
        title_key: "site_publish.title",
        accessibility_key: "site_publish.title",
        default_binding: None,
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: Some(MenuSection::File),
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: SITE_PUBLISH_GITHUB_DOCS_ID,
        title_key: "github.publish_docs",
        accessibility_key: "github.publish_docs",
        default_binding: None,
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: SITE_TOGGLE_VISIBILITY_ID,
        title_key: "site_visibility.toggle",
        accessibility_key: "site_visibility.toggle",
        default_binding: None,
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: FEISHU_IMPORT_ID,
        title_key: "feishu_sync.import_title",
        accessibility_key: "feishu_sync.import_title",
        default_binding: None,
        target: ANY_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: Some(MenuSection::File),
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: FEISHU_SYNC_ID,
        title_key: "feishu_sync.sync_title",
        accessibility_key: "feishu_sync.sync_title",
        default_binding: None,
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: FEISHU_LINK_ID,
        title_key: "feishu_sync.link_title",
        accessibility_key: "feishu_sync.link_title",
        default_binding: None,
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: FEISHU_DIFF_ID,
        title_key: "feishu_sync.diff_title",
        accessibility_key: "feishu_sync.diff_title",
        default_binding: None,
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: FEISHU_CREATE_ID,
        title_key: "feishu_sync.create_title",
        accessibility_key: "feishu_sync.create_title",
        default_binding: None,
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: false,
    },
    ActionSpec {
        id: FEISHU_UNLINK_ID,
        title_key: "feishu_sync.unlink_title",
        accessibility_key: "feishu_sync.unlink_title",
        default_binding: None,
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: None,
        menu_section: None,
        command_palette: true,
        rebindable: false,
    },
];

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
