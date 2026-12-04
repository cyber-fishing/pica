//! Closed product-action metadata shared by menus, chrome, key bindings and
//! the future command palette (ADR 0005).
//!
//! The registry does not execute arbitrary strings. Every descriptor constructs
//! one existing GPUI action, while the owning view keeps the business logic.

use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, MenuItem, SharedString, Window};
use pica_buffer::Revision;
use pica_workspace::{DocumentId, WorkspacePath};

use crate::components::Icon;
use crate::editor::{FormatDocument, InsertImage, ToggleDraft};
use crate::export::Unavailable;
use crate::github::{CreateRepository, PublishDocsSite, SignIn, SignOut};
use crate::i18n;
use crate::keybindings::{Chord, KeybindingsManager, Resolution};
use crate::keymap::{
    ExportDocument, OpenSettings, ShortcutPlatform, ShowCommandPalette, ToggleProjection,
};
use crate::shell::site_publish::PublishSite;
use crate::shell::{
    CreateFeishuDocument, ImportFromFeishu, LinkToFeishu, ShowFeishuDiff, SyncWithFeishu,
    UnlinkFromFeishu,
};
use crate::site_visibility::ToggleSiteVisibility;

/// Stable identifier of the local-document export command.
pub const EXPORT_DOCUMENT_ID: &str = "document.export";
/// Stable identifier of the media-import command.
pub const INSERT_MEDIA_ID: &str = "editor.insert_media";
/// Stable identifier of the Format Document command.
pub const FORMAT_DOCUMENT_ID: &str = "editor.format_document";
/// Stable identifier of the settings command.
pub const OPEN_SETTINGS_ID: &str = "workbench.open_settings";
/// Stable identifier of the Live/Source projection command.
pub const TOGGLE_PROJECTION_ID: &str = "editor.toggle_projection";
/// Stable identifier of the command palette itself.
pub const SHOW_COMMAND_PALETTE_ID: &str = "workbench.show_command_palette";
/// Stable identifier of the GitHub sign-in command.
pub const GITHUB_SIGN_IN_ID: &str = "github.sign_in";
/// Stable identifier of the GitHub sign-out command.
pub const GITHUB_SIGN_OUT_ID: &str = "github.sign_out";
/// Stable identifier of the command that creates a GitHub repository for the workspace.
pub const GITHUB_CREATE_REPOSITORY_ID: &str = "github.create_repository";
/// Stable identifier of the generic Git site publish command.
pub const SITE_PUBLISH_ID: &str = "site.publish";
/// Stable identifier of the command that publishes the workspace as a GitHub docs site.
pub const SITE_PUBLISH_GITHUB_DOCS_ID: &str = "site.publish_github_docs";

/// Stable identifier of the command that hides or shows the current document
/// on the published website.
pub const SITE_TOGGLE_VISIBILITY_ID: &str = "site.toggle_visibility";
/// Stable identifier of the command that toggles the standard draft field.
pub const TOGGLE_DRAFT_ID: &str = "editor.toggle_draft";
/// Stable identifier of the command that imports a Feishu online document.
pub const FEISHU_IMPORT_ID: &str = "feishu.import";
/// Stable identifier of the command that syncs the open note with Feishu.
pub const FEISHU_SYNC_ID: &str = "feishu.sync";
/// Stable identifier of the command that unlinks the open note from Feishu.
pub const FEISHU_UNLINK_ID: &str = "feishu.unlink";
/// Stable identifier of the command that links the open note to a document.
pub const FEISHU_LINK_ID: &str = "feishu.link";
/// Stable identifier of the command that shows the difference from Feishu.
pub const FEISHU_DIFF_ID: &str = "feishu.diff";
/// Stable identifier of the command that creates a document from the note.
pub const FEISHU_CREATE_ID: &str = "feishu.create";

#[derive(Clone, Copy)]
struct ActionFactory {
    instantiate: fn() -> Box<dyn Action>,
    bind: fn(&'static str, Option<&'static str>) -> KeyBinding,
}

impl ActionFactory {
    /// GPUI's static binding constructor takes a concrete action type.
    const fn of<A: Action + Default>() -> Self {
        Self {
            instantiate: || Box::new(A::default()),
            bind: |chord, context| KeyBinding::new(chord, A::default(), context),
        }
    }
}

/// The platform-specific default chord and the key context that owns it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DefaultBinding {
    /// macOS chord, where `cmd` is the primary modifier.
    pub mac: &'static str,
    /// Linux and Windows chord, where `ctrl` is the primary modifier.
    pub other: &'static str,
    /// GPUI key context, or `None` for a workbench-global binding.
    pub context: Option<&'static str>,
}

impl DefaultBinding {
    fn chord(self, platform: ShortcutPlatform) -> &'static str {
        match platform {
            ShortcutPlatform::Mac => self.mac,
            ShortcutPlatform::Other => self.other,
        }
    }
}

/// The document kind a command can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocumentKind {
    /// No particular document; the command also works without a workspace.
    Any,
    /// A workspace Markdown resource.
    Markdown,
}

/// When a command freezes the revision it operates on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevisionPolicy {
    /// The command does not consume a revision snapshot.
    NotCaptured,
    /// Opening or focusing the command UI does not capture text; starting the
    /// background operation captures the then-current document revision.
    BackgroundStart,
}

/// The target contract declared by a registered action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetRequirement {
    /// Required resource kind.
    pub document: DocumentKind,
    /// Revision capture semantics for that resource.
    pub revision: RevisionPolicy,
}

/// How an unavailable target is represented by an enabled command surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnavailablePolicy {
    /// The command remains enabled where explanations are supported, and opens
    /// its ordinary UI to explain the target instead of performing the task.
    Explain,
    /// The command is disabled until a suitable target is active.
    Disable,
}

/// A product surface that can present a registered action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionSurface {
    /// The operating-system or workbench menu, including pane overflow.
    Menu,
    /// A directly visible toolbar icon.
    Toolbar,
    /// A tab or file-tree context menu.
    ContextMenu,
    /// The command palette implemented by #138.
    CommandPalette,
}

impl ActionSurface {
    fn explains_unavailable(self) -> bool {
        matches!(self, Self::Menu | Self::CommandPalette)
    }
}

/// An exact target captured when resolving a command for presentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionTarget {
    /// An open Markdown document and its revision at resolution time.
    OpenMarkdown {
        /// Shared workspace document identity.
        document: DocumentId,
        /// Current document revision; the action's policy says when work freezes it.
        revision: Revision,
    },
    /// A Markdown path chosen in the file tree. The ordinary workspace open
    /// path resolves it to [`ActionTarget::OpenMarkdown`] before dispatch.
    WorkspaceMarkdown(WorkspacePath),
    /// An editable non-Markdown UTF-8 document shown with RawSource. It shares
    /// the document identity and save pipeline but is not a Markdown command
    /// target.
    SourceText {
        /// Shared workspace document identity.
        document: DocumentId,
        /// Current document revision.
        revision: Revision,
    },
    /// A PDF tab.
    Pdf,
    /// A standalone read-only media, image or binary resource.
    Resource(WorkspacePath),
    /// The settings tab.
    Settings,
    /// No open workspace document.
    NoDocument,
}

impl ActionTarget {
    /// The open document identity, if the resource has already been opened.
    #[must_use]
    pub fn document(&self) -> Option<DocumentId> {
        match self {
            Self::OpenMarkdown { document, .. } | Self::SourceText { document, .. } => {
                Some(*document)
            }
            _ => None,
        }
    }

    /// The revision captured at resolution time, if the document is open.
    #[must_use]
    pub fn revision(&self) -> Option<Revision> {
        match self {
            Self::OpenMarkdown { revision, .. } | Self::SourceText { revision, .. } => {
                Some(*revision)
            }
            _ => None,
        }
    }

    /// Whether two resolutions name the same resource, ignoring revisions.
    /// Command execution uses this to reject a target switched while its
    /// palette was open, then resolves the current revision afresh.
    #[must_use]
    pub fn same_resource(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::OpenMarkdown { document: left, .. },
                Self::OpenMarkdown {
                    document: right, ..
                },
            ) => left == right,
            (
                Self::SourceText { document: left, .. },
                Self::SourceText {
                    document: right, ..
                },
            ) => left == right,
            (Self::WorkspaceMarkdown(left), Self::WorkspaceMarkdown(right)) => left == right,
            (Self::Resource(left), Self::Resource(right)) => left == right,
            (Self::Pdf, Self::Pdf)
            | (Self::Settings, Self::Settings)
            | (Self::NoDocument, Self::NoDocument) => true,
            _ => false,
        }
    }

    fn is_markdown(&self) -> bool {
        matches!(self, Self::OpenMarkdown { .. } | Self::WorkspaceMarkdown(_))
    }

    fn unavailable(&self) -> Option<Unavailable> {
        match self {
            Self::OpenMarkdown { .. } | Self::WorkspaceMarkdown(_) => None,
            Self::Pdf => Some(Unavailable::Pdf),
            Self::SourceText { .. } | Self::Resource(_) => Some(Unavailable::Resource),
            Self::Settings => Some(Unavailable::Settings),
            Self::NoDocument => Some(Unavailable::NoDocument),
        }
    }
}

/// Immutable metadata for one compiled-in product action.
#[derive(Clone, Copy)]
pub struct ActionDescriptor {
    id: &'static str,
    title_key: &'static str,
    accessibility_key: &'static str,
    icon: Icon,
    default_binding: Option<DefaultBinding>,
    target: TargetRequirement,
    unavailable: UnavailablePolicy,
    /// Target-explanation override for disabled non-export commands.
    unavailable_key: Option<&'static str>,
    menu: bool,
    command_palette: bool,
    rebindable: bool,
    action: ActionFactory,
}

impl ActionDescriptor {
    /// Stable ID persisted in the user's `keybindings.toml`.
    #[must_use]
    pub fn id(&self) -> &'static str {
        self.id
    }

    /// Localized title shared by menus, buttons and the command palette.
    #[must_use]
    pub fn title(&self) -> SharedString {
        i18n::tr(self.title_key)
    }

    /// Localized accessible name for an icon-only presentation.
    #[must_use]
    pub fn accessibility_name(&self) -> SharedString {
        i18n::tr(self.accessibility_key)
    }

    /// Chrome glyph supplied by the component facade.
    #[must_use]
    pub fn icon(&self) -> Icon {
        self.icon
    }

    /// Default binding metadata, if this action has a default chord.
    #[must_use]
    pub fn default_binding(&self) -> Option<DefaultBinding> {
        self.default_binding
    }

    /// Required target and revision semantics.
    #[must_use]
    pub fn target_requirement(&self) -> TargetRequirement {
        self.target
    }

    /// Whether users may replace the default chord (#139).
    #[must_use]
    pub fn rebindable(&self) -> bool {
        self.rebindable
    }

    /// Whether this action may appear on `surface`.
    #[must_use]
    pub fn allows(&self, surface: ActionSurface) -> bool {
        match surface {
            ActionSurface::Menu => self.menu,
            ActionSurface::CommandPalette => self.command_palette,
            ActionSurface::Toolbar | ActionSurface::ContextMenu => true,
        }
    }

    /// The default chord in a compact, human-readable form; user overrides are
    /// shown through [`ResolvedAction::current_shortcut`].
    #[must_use]
    pub fn shortcut(&self, platform: ShortcutPlatform) -> Option<String> {
        let text = self.default_binding?.chord(platform);
        Chord::parse(text, platform).ok().map(|chord| chord.label())
    }

    fn key_binding(&self, platform: ShortcutPlatform) -> Option<KeyBinding> {
        let metadata = self.default_binding?;
        Some((self.action.bind)(
            metadata.chord(platform),
            metadata.context,
        ))
    }

    fn menu_item(&self, disabled: bool) -> MenuItem {
        MenuItem::Action {
            name: self.title(),
            action: (self.action.instantiate)(),
            os_action: None,
            checked: false,
            disabled,
        }
    }
}

/// One action resolved against an exact target and presentation surface.
#[derive(Clone)]
pub struct ResolvedAction<'a> {
    descriptor: &'a ActionDescriptor,
    target: ActionTarget,
    visible: bool,
    enabled: bool,
    unavailable: Option<Unavailable>,
}

impl ResolvedAction<'_> {
    /// The immutable registered metadata.
    #[must_use]
    pub fn descriptor(&self) -> &ActionDescriptor {
        self.descriptor
    }

    /// The exact resolved target, including an open document's revision.
    #[must_use]
    pub fn target(&self) -> &ActionTarget {
        &self.target
    }

    /// Whether this surface should show the action for this target.
    #[must_use]
    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Whether dispatch is enabled. Export remains enabled on explanatory
    /// surfaces so the existing panel can describe PDF/Settings/NoDocument.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Why the target is not directly operable.
    #[must_use]
    pub fn unavailable(&self) -> Option<Unavailable> {
        self.unavailable
    }

    /// Localized title from the shared descriptor.
    #[must_use]
    pub fn title(&self) -> SharedString {
        self.descriptor.title()
    }

    /// Localized accessible name from the shared descriptor.
    #[must_use]
    pub fn accessibility_name(&self) -> SharedString {
        self.descriptor.accessibility_name()
    }

    /// Shared component-facade icon.
    #[must_use]
    pub fn icon(&self) -> Icon {
        self.descriptor.icon()
    }

    /// The shortcut currently presented by the command palette.
    #[must_use]
    pub fn shortcut(&self) -> Option<String> {
        self.descriptor.shortcut(crate::keymap::CURRENT_PLATFORM)
    }

    /// The shortcut in effect after user overrides (#139); `None` when the
    /// action is unbound. Command surfaces show this, not the default.
    #[must_use]
    pub fn current_shortcut(&self, cx: &App) -> Option<String> {
        match KeybindingsManager::try_global(cx) {
            Some(manager) => manager.chord(self.descriptor.id).map(Chord::label),
            None => self.shortcut(),
        }
    }

    /// Why this row is unavailable, in the current interface language.
    #[must_use]
    pub fn unavailable_message(&self) -> Option<SharedString> {
        let reason = self.unavailable?;
        Some(match self.descriptor.unavailable_key {
            Some(key) => i18n::tr(key),
            None => crate::export::unavailable_message(reason),
        })
    }

    /// Builds a native menu item with the resolved title and enabled state.
    #[must_use]
    pub fn menu_item(&self) -> Option<MenuItem> {
        self.visible
            .then(|| self.descriptor.menu_item(!self.enabled))
    }

    /// Dispatches the one existing GPUI action. Disabled commands are inert.
    pub fn execute(&self, window: &mut Window, cx: &mut App) {
        if self.enabled {
            window.dispatch_action((self.descriptor.action.instantiate)(), cx);
        }
    }
}

/// A closed collection of product descriptors. Construction is infallible so
/// static production lookup cannot panic; [`ActionRegistry::validate`] is the
/// mechanical gate used by tests and future dynamic registration changes.
pub struct ActionRegistry {
    descriptors: &'static [ActionDescriptor],
}

impl ActionRegistry {
    /// Wraps a static descriptor collection.
    #[must_use]
    pub const fn new(descriptors: &'static [ActionDescriptor]) -> Self {
        Self { descriptors }
    }

    /// Every descriptor in registration order.
    #[must_use]
    pub fn descriptors(&self) -> &'static [ActionDescriptor] {
        self.descriptors
    }

    /// Finds a descriptor by its stable ID.
    #[must_use]
    pub fn descriptor(&self, id: &str) -> Option<&'static ActionDescriptor> {
        self.descriptors.iter().find(|action| action.id == id)
    }

    /// Resolves shared metadata and target-dependent presentation.
    #[must_use]
    pub fn resolve<'a>(
        &'a self,
        id: &str,
        surface: ActionSurface,
        target: &ActionTarget,
    ) -> Option<ResolvedAction<'a>> {
        let descriptor = self.descriptor(id)?;
        if !descriptor.allows(surface) {
            return None;
        }
        let available = match descriptor.target.document {
            DocumentKind::Any => true,
            DocumentKind::Markdown => target.is_markdown(),
        };
        let unavailable = if available {
            None
        } else {
            target.unavailable()
        };
        Some(ResolvedAction {
            descriptor,
            target: target.clone(),
            visible: available || surface.explains_unavailable(),
            enabled: available || descriptor.unavailable == UnavailablePolicy::Explain,
            unavailable,
        })
    }

    /// Visible actions available to a surface, in stable registration order.
    #[must_use]
    pub fn visible_actions(
        &self,
        surface: ActionSurface,
        target: &ActionTarget,
    ) -> Vec<ResolvedAction<'_>> {
        self.descriptors
            .iter()
            .filter_map(|action| self.resolve(action.id, surface, target))
            .filter(|action| action.visible)
            .collect()
    }

    /// An application-menu item whose action is routed through the focus
    /// and handlers in effect when it is invoked.
    #[must_use]
    pub fn menu_item(&self, id: &str) -> Option<MenuItem> {
        let descriptor = self.descriptor(id)?;
        descriptor
            .allows(ActionSurface::Menu)
            .then(|| descriptor.menu_item(false))
    }

    /// Default key bindings owned by the registry.
    #[must_use]
    pub fn key_bindings(&self, platform: ShortcutPlatform) -> Vec<KeyBinding> {
        self.descriptors
            .iter()
            .filter_map(|action| action.key_binding(platform))
            .collect()
    }

    /// Key bindings for the chords in effect after user overrides: the
    /// default factory for an untouched action, a loaded binding in the
    /// action's own key context for a remapped one, nothing when unbound.
    pub(crate) fn key_bindings_with(
        &self,
        platform: ShortcutPlatform,
        effective: &Resolution,
        cx: &App,
    ) -> Vec<KeyBinding> {
        self.descriptors
            .iter()
            .filter(|action| crate::official_plugins::action_available(action.id, cx))
            .filter_map(|action| {
                let chord = effective.chord(action.id)?;
                let default = action
                    .default_binding
                    .map(|binding| binding.chord(platform));
                if default.is_some_and(|text| Chord::parse(text, platform).as_ref() == Ok(chord)) {
                    return action.key_binding(platform);
                }
                let context = action
                    .default_binding
                    .and_then(|binding| binding.context)
                    .and_then(|source| KeyBindingContextPredicate::parse(source).ok())
                    .map(Rc::new);
                KeyBinding::load(
                    &chord.text(),
                    (action.action.instantiate)(),
                    context,
                    false,
                    None,
                    cx,
                )
                .ok()
            })
            .collect()
    }

    /// Checks duplicate IDs and default-chord/context conflicts on both
    /// platforms. A global chord conflicts with every other claim; two
    /// disjoint non-global contexts may intentionally reuse one chord.
    pub fn validate(&self) -> Result<(), Vec<RegistryError>> {
        let mut errors = Vec::new();
        for (index, action) in self.descriptors.iter().enumerate() {
            if action.id.is_empty()
                || action.title_key.is_empty()
                || action.accessibility_key.is_empty()
            {
                errors.push(RegistryError::InvalidMetadata { id: action.id });
            }
            for other in &self.descriptors[index + 1..] {
                if action.id == other.id {
                    errors.push(RegistryError::DuplicateId { id: action.id });
                }
                for platform in [ShortcutPlatform::Mac, ShortcutPlatform::Other] {
                    let (Some(left), Some(right)) = (action.default_binding, other.default_binding)
                    else {
                        continue;
                    };
                    if left.chord(platform) == right.chord(platform)
                        && contexts_conflict(left.context, right.context)
                    {
                        errors.push(RegistryError::ConflictingBinding {
                            first: action.id,
                            second: other.id,
                            chord: left.chord(platform),
                            platform,
                            first_context: left.context,
                            second_context: right.context,
                        });
                    }
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

fn contexts_conflict(left: Option<&str>, right: Option<&str>) -> bool {
    left.is_none() || right.is_none() || left == right
}

/// Mechanical registry validation failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegistryError {
    /// An ID or required localization key is empty.
    InvalidMetadata {
        /// Offending action ID.
        id: &'static str,
    },
    /// Two descriptors claim one stable ID.
    DuplicateId {
        /// Duplicated ID.
        id: &'static str,
    },
    /// Two descriptors claim an ambiguous chord/context combination.
    ConflictingBinding {
        /// First registered action.
        first: &'static str,
        /// Conflicting action.
        second: &'static str,
        /// Platform-specific chord.
        chord: &'static str,
        /// Platform on which the conflict occurs.
        platform: ShortcutPlatform,
        /// First action's key context.
        first_context: Option<&'static str>,
        /// Second action's key context.
        second_context: Option<&'static str>,
    },
}

const NO_REVISION: RevisionPolicy = RevisionPolicy::NotCaptured;
const ANY_TARGET: TargetRequirement = TargetRequirement {
    document: DocumentKind::Any,
    revision: NO_REVISION,
};
const MARKDOWN_TARGET: TargetRequirement = TargetRequirement {
    document: DocumentKind::Markdown,
    revision: NO_REVISION,
};

const EXPORT_DOCUMENT: ActionDescriptor = ActionDescriptor {
    id: EXPORT_DOCUMENT_ID,
    title_key: "menu.export",
    accessibility_key: "shell.export_current",
    icon: Icon::Export,
    default_binding: Some(DefaultBinding {
        mac: "cmd-shift-e",
        other: "ctrl-shift-e",
        context: None,
    }),
    target: TargetRequirement {
        document: DocumentKind::Markdown,
        revision: RevisionPolicy::BackgroundStart,
    },
    unavailable: UnavailablePolicy::Explain,
    unavailable_key: None,
    menu: true,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<ExportDocument>(),
};

const INSERT_MEDIA: ActionDescriptor = ActionDescriptor {
    id: INSERT_MEDIA_ID,
    title_key: "menu.insert_image",
    accessibility_key: "menu.insert_image",
    icon: Icon::Plus,
    default_binding: Some(DefaultBinding {
        mac: "cmd-shift-i",
        other: "ctrl-shift-i",
        context: Some(crate::editor::KEY_CONTEXT),
    }),
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: Some("command_palette.unavailable_markdown"),
    menu: true,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<InsertImage>(),
};

const FORMAT_DOCUMENT: ActionDescriptor = ActionDescriptor {
    id: FORMAT_DOCUMENT_ID,
    title_key: "menu.format_document",
    accessibility_key: "menu.format_document",
    icon: Icon::FileText,
    default_binding: Some(DefaultBinding {
        mac: "shift-alt-f",
        other: "shift-alt-f",
        context: Some(crate::editor::KEY_CONTEXT),
    }),
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: Some("command_palette.unavailable_markdown"),
    menu: true,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<FormatDocument>(),
};

const OPEN_SETTINGS: ActionDescriptor = ActionDescriptor {
    id: OPEN_SETTINGS_ID,
    title_key: "menu.settings",
    accessibility_key: "menu.settings",
    icon: Icon::Settings,
    default_binding: Some(DefaultBinding {
        mac: "cmd-,",
        other: "ctrl-,",
        context: None,
    }),
    target: ANY_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: true,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<OpenSettings>(),
};

const TOGGLE_PROJECTION: ActionDescriptor = ActionDescriptor {
    id: TOGGLE_PROJECTION_ID,
    title_key: "menu.toggle_projection",
    accessibility_key: "menu.toggle_projection",
    icon: Icon::FileText,
    default_binding: Some(DefaultBinding {
        mac: "cmd-/",
        other: "ctrl-/",
        context: None,
    }),
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: Some("command_palette.unavailable_markdown"),
    menu: true,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<ToggleProjection>(),
};

const SHOW_COMMAND_PALETTE: ActionDescriptor = ActionDescriptor {
    id: SHOW_COMMAND_PALETTE_ID,
    title_key: "command_palette.title",
    accessibility_key: "command_palette.title",
    icon: Icon::Search,
    default_binding: Some(DefaultBinding {
        mac: "cmd-shift-p",
        other: "ctrl-shift-p",
        context: None,
    }),
    target: ANY_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: true,
    command_palette: false,
    rebindable: true,
    action: ActionFactory::of::<ShowCommandPalette>(),
};

const GITHUB_SIGN_IN: ActionDescriptor = ActionDescriptor {
    id: GITHUB_SIGN_IN_ID,
    title_key: "github.sign_in",
    accessibility_key: "github.sign_in",
    icon: Icon::GitHub,
    default_binding: None,
    target: ANY_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<SignIn>(),
};

const GITHUB_SIGN_OUT: ActionDescriptor = ActionDescriptor {
    id: GITHUB_SIGN_OUT_ID,
    title_key: "github.sign_out",
    accessibility_key: "github.sign_out",
    icon: Icon::SignOut,
    default_binding: None,
    target: ANY_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<SignOut>(),
};

const GITHUB_CREATE_REPOSITORY: ActionDescriptor = ActionDescriptor {
    id: GITHUB_CREATE_REPOSITORY_ID,
    title_key: "github.create_repository",
    accessibility_key: "github.create_repository",
    icon: Icon::GitBranch,
    default_binding: None,
    target: ANY_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<CreateRepository>(),
};

const SITE_PUBLISH: ActionDescriptor = ActionDescriptor {
    id: SITE_PUBLISH_ID,
    title_key: "site_publish.title",
    accessibility_key: "site_publish.title",
    icon: Icon::Export,
    default_binding: None,
    target: ANY_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: true,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<PublishSite>(),
};

const SITE_PUBLISH_GITHUB_DOCS: ActionDescriptor = ActionDescriptor {
    id: SITE_PUBLISH_GITHUB_DOCS_ID,
    title_key: "github.publish_docs",
    accessibility_key: "github.publish_docs",
    icon: Icon::Export,
    default_binding: None,
    target: ANY_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<PublishDocsSite>(),
};

const SITE_TOGGLE_VISIBILITY: ActionDescriptor = ActionDescriptor {
    id: SITE_TOGGLE_VISIBILITY_ID,
    title_key: "site_visibility.toggle",
    accessibility_key: "site_visibility.toggle",
    icon: Icon::EyeOff,
    default_binding: None,
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: Some("command_palette.unavailable_markdown"),
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<ToggleSiteVisibility>(),
};

const TOGGLE_DRAFT: ActionDescriptor = ActionDescriptor {
    id: TOGGLE_DRAFT_ID,
    title_key: "frontmatter.toggle_draft",
    accessibility_key: "frontmatter.toggle_draft",
    icon: Icon::FileText,
    default_binding: None,
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: Some("command_palette.unavailable_markdown"),
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<ToggleDraft>(),
};

const FEISHU_IMPORT: ActionDescriptor = ActionDescriptor {
    id: FEISHU_IMPORT_ID,
    title_key: "feishu_sync.import_title",
    accessibility_key: "feishu_sync.import_title",
    icon: Icon::FilePlus,
    default_binding: None,
    target: ANY_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: None,
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<ImportFromFeishu>(),
};

const FEISHU_SYNC: ActionDescriptor = ActionDescriptor {
    id: FEISHU_SYNC_ID,
    title_key: "feishu_sync.sync_title",
    accessibility_key: "feishu_sync.sync_title",
    icon: Icon::ExternalLink,
    default_binding: None,
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: Some("command_palette.unavailable_markdown"),
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<SyncWithFeishu>(),
};

const FEISHU_UNLINK: ActionDescriptor = ActionDescriptor {
    id: FEISHU_UNLINK_ID,
    title_key: "feishu_sync.unlink_title",
    accessibility_key: "feishu_sync.unlink_title",
    icon: Icon::ExternalLink,
    default_binding: None,
    target: MARKDOWN_TARGET,
    unavailable: UnavailablePolicy::Disable,
    unavailable_key: Some("command_palette.unavailable_markdown"),
    menu: false,
    command_palette: true,
    rebindable: true,
    action: ActionFactory::of::<UnlinkFromFeishu>(),
};

const fn feishu_note_command(
    id: &'static str,
    title_key: &'static str,
    action: ActionFactory,
) -> ActionDescriptor {
    ActionDescriptor {
        id,
        title_key,
        accessibility_key: title_key,
        icon: Icon::ExternalLink,
        default_binding: None,
        target: MARKDOWN_TARGET,
        unavailable: UnavailablePolicy::Disable,
        unavailable_key: Some("command_palette.unavailable_markdown"),
        menu: false,
        command_palette: true,
        rebindable: true,
        action,
    }
}

const FEISHU_LINK: ActionDescriptor = feishu_note_command(
    FEISHU_LINK_ID,
    "feishu_sync.link_title",
    ActionFactory::of::<LinkToFeishu>(),
);

const FEISHU_DIFF: ActionDescriptor = feishu_note_command(
    FEISHU_DIFF_ID,
    "feishu_sync.diff_title",
    ActionFactory::of::<ShowFeishuDiff>(),
);

const FEISHU_CREATE: ActionDescriptor = feishu_note_command(
    FEISHU_CREATE_ID,
    "feishu_sync.create_title",
    ActionFactory::of::<CreateFeishuDocument>(),
);

static ACTIONS: [ActionDescriptor; 19] = [
    EXPORT_DOCUMENT,
    INSERT_MEDIA,
    FORMAT_DOCUMENT,
    OPEN_SETTINGS,
    TOGGLE_PROJECTION,
    SHOW_COMMAND_PALETTE,
    GITHUB_SIGN_IN,
    GITHUB_SIGN_OUT,
    GITHUB_CREATE_REPOSITORY,
    SITE_PUBLISH,
    SITE_PUBLISH_GITHUB_DOCS,
    SITE_TOGGLE_VISIBILITY,
    TOGGLE_DRAFT,
    FEISHU_IMPORT,
    FEISHU_SYNC,
    FEISHU_UNLINK,
    FEISHU_LINK,
    FEISHU_DIFF,
    FEISHU_CREATE,
];
static REGISTRY: ActionRegistry = ActionRegistry::new(&ACTIONS);

/// The process-wide closed product registry.
#[must_use]
pub fn registry() -> &'static ActionRegistry {
    &REGISTRY
}

#[cfg(test)]
mod tests {
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    use super::*;

    const fn descriptor(id: &'static str, binding: Option<DefaultBinding>) -> ActionDescriptor {
        ActionDescriptor {
            id,
            default_binding: binding,
            ..EXPORT_DOCUMENT
        }
    }

    static DUPLICATE_IDS: [ActionDescriptor; 2] = [
        descriptor("document.test", None),
        descriptor("document.test", None),
    ];
    static GLOBAL_CONTEXT_CONFLICT: [ActionDescriptor; 2] = [
        descriptor(
            "document.first",
            Some(DefaultBinding {
                mac: "cmd-alt-e",
                other: "ctrl-alt-e",
                context: None,
            }),
        ),
        descriptor(
            "document.second",
            Some(DefaultBinding {
                mac: "cmd-alt-e",
                other: "ctrl-alt-e",
                context: Some("Editor"),
            }),
        ),
    ];
    static DISABLED: [ActionDescriptor; 1] = [ActionDescriptor {
        unavailable: UnavailablePolicy::Disable,
        ..EXPORT_DOCUMENT
    }];
    static MISSING_TITLE: [ActionDescriptor; 1] = [ActionDescriptor {
        title_key: "",
        ..EXPORT_DOCUMENT
    }];
    static DISJOINT_CONTEXTS: [ActionDescriptor; 2] = [
        descriptor(
            "document.first",
            Some(DefaultBinding {
                mac: "cmd-alt-e",
                other: "ctrl-alt-e",
                context: Some("Editor"),
            }),
        ),
        descriptor(
            "document.second",
            Some(DefaultBinding {
                mac: "cmd-alt-e",
                other: "ctrl-alt-e",
                context: Some("Pdf"),
            }),
        ),
    ];

    fn open_target() -> (tempfile::TempDir, ActionTarget) {
        let directory = tempfile::tempdir().expect("workspace");
        std::fs::write(directory.path().join("note.md"), "# Note\n").expect("note");
        let mut session = WorkspaceSession::open(directory.path(), WorkspaceConfig::default())
            .expect("open workspace");
        let path = session.resolve("note.md").expect("resolve note");
        let document = session.open_document(&path).expect("open note");
        let revision = session.document(document).expect("document").revision();
        (directory, ActionTarget::OpenMarkdown { document, revision })
    }

    #[test]
    fn the_registered_export_metadata_is_complete_and_valid() {
        assert_eq!(registry().validate(), Ok(()));
        let action = registry().descriptor(EXPORT_DOCUMENT_ID).expect("export");
        assert_eq!(action.id(), "document.export");
        assert_eq!(action.title(), "Export…");
        assert_eq!(action.accessibility_name(), "Export current document");
        assert_eq!(action.icon(), Icon::Export);
        assert!(action.allows(ActionSurface::Menu));
        assert!(action.allows(ActionSurface::CommandPalette));
        assert!(action.rebindable());
        assert_eq!(action.target_requirement().document, DocumentKind::Markdown);
        assert_eq!(
            action.target_requirement().revision,
            RevisionPolicy::BackgroundStart
        );
        assert!(registry().descriptor("unknown.action").is_none());
    }

    #[test]
    fn menus_toolbar_and_palette_share_title_state_target_and_action() {
        let (_directory, target) = open_target();
        let menu = registry()
            .resolve(EXPORT_DOCUMENT_ID, ActionSurface::Menu, &target)
            .expect("menu export");
        let toolbar = registry()
            .resolve(EXPORT_DOCUMENT_ID, ActionSurface::Toolbar, &target)
            .expect("toolbar export");
        let palette_actions = registry().visible_actions(ActionSurface::CommandPalette, &target);
        let palette_commands = registry()
            .descriptors()
            .iter()
            .filter(|action| action.allows(ActionSurface::CommandPalette))
            .count();
        assert_eq!(
            palette_actions.len(),
            palette_commands,
            "every palette command is visible for an open Markdown document"
        );
        let palette = palette_actions
            .iter()
            .find(|action| action.descriptor().id() == EXPORT_DOCUMENT_ID)
            .expect("export in palette");
        for action in [&menu, &toolbar, palette] {
            assert_eq!(action.title(), "Export…");
            assert_eq!(action.accessibility_name(), "Export current document");
            assert_eq!(action.icon(), Icon::Export);
            assert!(action.visible());
            assert!(action.enabled());
            assert_eq!(action.target(), &target);
            assert_eq!(action.unavailable(), None);
            assert_eq!(
                (action.descriptor.action.instantiate)().name(),
                ExportDocument.name()
            );
        }
        assert_eq!(target.document(), menu.target().document());
        assert!(target.revision().is_some());
        match menu.menu_item().expect("native export menu item") {
            MenuItem::Action {
                name,
                action,
                disabled,
                ..
            } => {
                assert_eq!(name, "Export…");
                assert!(!disabled);
                assert_eq!(action.name(), ExportDocument.name());
            }
            _ => panic!("export registry produced a non-action menu item"),
        }
        for platform in [ShortcutPlatform::Mac, ShortcutPlatform::Other] {
            let bindings = registry().key_bindings(platform);
            let with_default = registry()
                .descriptors()
                .iter()
                .filter(|action| action.default_binding().is_some())
                .count();
            assert_eq!(bindings.len(), with_default);
            assert!(
                bindings
                    .iter()
                    .any(|binding| binding.action().name() == ExportDocument.name())
            );
        }
    }

    #[test]
    fn palette_commands_share_registry_metadata_and_current_context_state() {
        let actions =
            registry().visible_actions(ActionSurface::CommandPalette, &ActionTarget::NoDocument);
        let ids: Vec<_> = actions
            .iter()
            .map(|action| action.descriptor().id())
            .collect();
        let palette_ids: Vec<_> = registry()
            .descriptors()
            .iter()
            .filter(|action| action.allows(ActionSurface::CommandPalette))
            .map(ActionDescriptor::id)
            .collect();
        assert_eq!(ids, palette_ids, "registration order, nothing extra");
        assert_eq!(
            ids[..5],
            [
                EXPORT_DOCUMENT_ID,
                INSERT_MEDIA_ID,
                FORMAT_DOCUMENT_ID,
                OPEN_SETTINGS_ID,
                TOGGLE_PROJECTION_ID,
            ],
            "the first commands keep their order as later ones are appended"
        );
        let settings = registry()
            .resolve(
                OPEN_SETTINGS_ID,
                ActionSurface::CommandPalette,
                &ActionTarget::NoDocument,
            )
            .expect("settings without a document");
        assert!(settings.enabled());
        assert_eq!(settings.unavailable(), None);
        assert_eq!(settings.unavailable_message(), None);
        let settings_tab = registry()
            .resolve(
                OPEN_SETTINGS_ID,
                ActionSurface::CommandPalette,
                &ActionTarget::Settings,
            )
            .expect("settings command on the settings tab");
        assert!(settings_tab.enabled());
        assert_eq!(settings_tab.unavailable(), None);
        assert_eq!(settings_tab.unavailable_message(), None);
        let expected = if cfg!(target_os = "macos") {
            "Cmd+,"
        } else {
            "Ctrl+,"
        };
        assert_eq!(settings.shortcut().as_deref(), Some(expected));
        for id in [INSERT_MEDIA_ID, FORMAT_DOCUMENT_ID, TOGGLE_PROJECTION_ID] {
            let action = registry()
                .resolve(id, ActionSurface::CommandPalette, &ActionTarget::Pdf)
                .expect("markdown command");
            assert!(!action.enabled());
            assert_eq!(
                action.unavailable_message().as_deref(),
                Some("Open a Markdown editor to use this command.")
            );
        }
        let format = registry()
            .descriptor(FORMAT_DOCUMENT_ID)
            .expect("format document");
        for platform in [ShortcutPlatform::Mac, ShortcutPlatform::Other] {
            assert_eq!(format.shortcut(platform).as_deref(), Some("Alt+Shift+F"));
        }
        assert!(!ActionTarget::Pdf.same_resource(&ActionTarget::NoDocument));
        assert!(ActionTarget::Pdf.same_resource(&ActionTarget::Pdf));
    }

    #[test]
    fn unavailable_targets_hide_compact_entries_but_keep_explanatory_surfaces() {
        for (target, reason) in [
            (ActionTarget::Pdf, Unavailable::Pdf),
            (ActionTarget::Settings, Unavailable::Settings),
            (ActionTarget::NoDocument, Unavailable::NoDocument),
        ] {
            for surface in [ActionSurface::Toolbar, ActionSurface::ContextMenu] {
                let action = registry()
                    .resolve(EXPORT_DOCUMENT_ID, surface, &target)
                    .expect("registered export");
                assert!(!action.visible());
                assert!(action.enabled());
                assert_eq!(action.unavailable(), Some(reason));
            }
            for surface in [ActionSurface::Menu, ActionSurface::CommandPalette] {
                let action = registry()
                    .resolve(EXPORT_DOCUMENT_ID, surface, &target)
                    .expect("registered export");
                assert!(action.visible());
                assert!(action.enabled());
                assert_eq!(action.unavailable(), Some(reason));
            }
        }
    }

    #[test]
    fn disabled_policy_retains_menu_reason_without_allowing_dispatch() {
        let registry = ActionRegistry::new(&DISABLED);
        let menu = registry
            .resolve(
                EXPORT_DOCUMENT_ID,
                ActionSurface::Menu,
                &ActionTarget::NoDocument,
            )
            .expect("disabled menu export");
        assert!(menu.visible());
        assert!(!menu.enabled());
        assert_eq!(menu.unavailable(), Some(Unavailable::NoDocument));
        assert!(matches!(
            menu.menu_item(),
            Some(MenuItem::Action { disabled: true, .. })
        ));
        let toolbar = registry
            .resolve(
                EXPORT_DOCUMENT_ID,
                ActionSurface::Toolbar,
                &ActionTarget::NoDocument,
            )
            .expect("disabled toolbar export");
        assert!(!toolbar.visible());
        assert!(!toolbar.enabled());
    }

    #[test]
    fn every_default_binding_matches_the_dispatched_action() {
        for descriptor in &ACTIONS {
            for platform in [ShortcutPlatform::Mac, ShortcutPlatform::Other] {
                let binding = descriptor.key_binding(platform);
                assert_eq!(binding.is_some(), descriptor.default_binding().is_some());
                if let Some(binding) = binding {
                    let dispatched = (descriptor.action.instantiate)();
                    assert!(binding.action().partial_eq(dispatched.as_ref()));
                }
            }
        }
    }

    #[test]
    fn required_metadata_cannot_be_empty() {
        assert_eq!(
            ActionRegistry::new(&MISSING_TITLE).validate(),
            Err(vec![RegistryError::InvalidMetadata {
                id: EXPORT_DOCUMENT_ID,
            }])
        );
    }

    #[test]
    fn duplicate_ids_and_global_context_chords_are_rejected() {
        assert!(matches!(
            ActionRegistry::new(&DUPLICATE_IDS).validate(),
            Err(errors) if errors.contains(&RegistryError::DuplicateId { id: "document.test" })
        ));
        let errors = ActionRegistry::new(&GLOBAL_CONTEXT_CONFLICT)
            .validate()
            .expect_err("global and Editor chords conflict");
        assert_eq!(errors.len(), 2, "one conflict on each platform: {errors:?}");
        assert!(errors.iter().all(|error| matches!(
            error,
            RegistryError::ConflictingBinding {
                first_context: None,
                second_context: Some("Editor"),
                ..
            }
        )));
    }

    #[test]
    fn disjoint_non_global_contexts_may_share_a_chord() {
        assert_eq!(ActionRegistry::new(&DISJOINT_CONTEXTS).validate(), Ok(()));
    }
}
