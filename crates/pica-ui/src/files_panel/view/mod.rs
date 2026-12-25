//! Rune element builders, context menus, and modal dialogs for the Files panel.

mod menus_dialogs;
mod rows;
mod toolbar_tree;

#[allow(unused_imports)]
use self::{menus_dialogs::*, rows::*, toolbar_tree::*};
#[allow(unused_imports)]
use super::{panel_ops::*, *};

/// Key of the fixed sidebar `[Gallery]` button visible across root/subfolders (#543).
pub(crate) const FILES_SIDEBAR_GALLERY_KEY: &str = "files-sidebar-gallery";

/// Crisp 2×2 grid icon used for explicit Gallery entry buttons (#543).
pub(crate) static ICON_GALLERY_GRID: Icon = Icon {
    name: "pica-gallery-grid",
    view: 16.0,
    body: concat!(
        r#"<rect x="2" y="2" width="5" height="5" rx="1.2" stroke="currentColor" stroke-width="1.35"/>"#,
        r#"<rect x="9" y="2" width="5" height="5" rx="1.2" stroke="currentColor" stroke-width="1.35"/>"#,
        r#"<rect x="2" y="9" width="5" height="5" rx="1.2" stroke="currentColor" stroke-width="1.35"/>"#,
        r#"<rect x="9" y="9" width="5" height="5" rx="1.2" stroke="currentColor" stroke-width="1.35"/>"#,
    ),
};

/// View configuration passed to [`view`].
#[derive(Clone, Debug)]
pub(crate) struct FilesViewConfig {
    /// Active workbench color/typography tokens.
    pub theme: WorkbenchTheme,
    /// Active official plugin enablement flags.
    pub plugins: PluginSettings,
    /// User file-open click gesture setting.
    pub open_gesture: FileOpenGesture,
    /// Persisted starred Markdown note relative paths for the active workspace.
    pub pinned_notes: Vec<String>,
    /// Up to 5 recently edited workspace Markdown notes `(rel_path, title)`.
    pub recent_notes: Vec<(String, String)>,
    /// Workspace-relative folder currently open in Gallery mode (`Some("")` = root), if any.
    pub gallery_active_folder: Option<String>,
}

pub(in crate::files_panel) trait EditHook<S>:
    for<'a> Fn(&'a mut S) -> (&'a mut FilesPanel, &'a mut WorkspaceSession) + Clone + 'static
{
}
impl<S, F> EditHook<S> for F where
    F: for<'a> Fn(&'a mut S) -> (&'a mut FilesPanel, &'a mut WorkspaceSession) + Clone + 'static
{
}

pub(in crate::files_panel) trait ActionHook<S>:
    Fn(&mut S, FilesAction, &mut Tx) + Clone + 'static
{
}
impl<S, F> ActionHook<S> for F where F: Fn(&mut S, FilesAction, &mut Tx) + Clone + 'static {}

pub(in crate::files_panel) struct PanelHooks<S, E, A> {
    pub(super) edit: E,
    pub(super) on_action: A,
    pub(super) _state: PhantomData<fn(&mut S)>,
}

impl<S, E: Clone, A: Clone> Clone for PanelHooks<S, E, A> {
    fn clone(&self) -> Self {
        Self {
            edit: self.edit.clone(),
            on_action: self.on_action.clone(),
            _state: PhantomData,
        }
    }
}

impl<S: 'static, E: EditHook<S>, A: ActionHook<S>> PanelHooks<S, E, A> {
    pub(super) fn new(edit: E, on_action: A) -> Self {
        Self {
            edit,
            on_action,
            _state: PhantomData,
        }
    }

    pub(super) fn run_actions(
        &self,
        state: &mut S,
        tx: &mut Tx,
        mutate: impl FnOnce(&mut FilesPanel, &mut WorkspaceSession) -> Vec<FilesAction>,
    ) {
        let actions = {
            let (p, ws) = (self.edit)(state);
            mutate(p, ws)
        };
        for action in actions {
            (self.on_action)(state, action, tx);
        }
    }

    pub(super) fn close_dialog_cb(&self) -> impl Fn(&mut S, &mut Tx) + Clone + 'static {
        let edit = self.edit.clone();
        move |s: &mut S, tx: &mut Tx| {
            edit(s).0.close_dialog();
            tx.focus_when_shown(FILES_TREE_SCROLL_KEY, false);
        }
    }

    pub(super) fn action_item(&self, label: String, action: FilesAction) -> MenuItem {
        let hooks = self.clone();
        MenuItem::new(label).on_select_tx(move |s: &mut S, tx| {
            (hooks.edit)(s).0.close_menus();
            (hooks.on_action)(s, action.clone(), tx);
        })
    }

    pub(super) fn dialog_input(
        &self,
        panel: &FilesPanel,
        theme: WorkbenchTheme,
        key: &'static str,
        mode: InputMode,
        placeholder: String,
        on_change: fn(&mut FilesPanel, &WorkspaceSession),
    ) -> El {
        let (ed_in, ed_chg) = (self.edit.clone(), self.edit.clone());
        single_line_input(
            key,
            &panel.dialog_input,
            mode,
            placeholder,
            true,
            theme,
            move |s: &mut S| &mut ed_in(s).0.dialog_input,
        )
        .on_input_change(move |s: &mut S, _tx| {
            let (p, ws) = ed_chg(s);
            on_change(p, ws);
        })
    }

    pub(super) fn dialog_footer(
        &self,
        kit: &Kit,
        confirm_label: String,
        variant: ButtonVariant,
        disabled: bool,
        on_confirm: fn(&mut FilesPanel, &mut WorkspaceSession) -> Vec<FilesAction>,
    ) -> El {
        let hooks = self.clone();
        crate::ui_kit::dialog_footer_tx(
            kit,
            tr("files.cancel"),
            self.close_dialog_cb(),
            confirm_label,
            variant,
            disabled,
            move |s: &mut S, tx| hooks.run_actions(s, tx, on_confirm),
        )
    }
}

pub(in crate::files_panel) fn error_banner(
    key: &'static str,
    message: impl Into<String>,
    theme: WorkbenchTheme,
) -> El {
    notice_banner(key, message, Tone::Danger, theme)
}

pub(super) fn dialog_error_text(err: &str, theme: WorkbenchTheme) -> El {
    text(err)
        .font(theme.detail)
        .color(theme.error)
        .w_full()
        .min_w(0.0)
        .wrap_anywhere()
}

pub(super) fn dirty_dot(key_suffix: &str, theme: WorkbenchTheme, dirty: bool) -> El {
    let state = if dirty { "dirty" } else { "idle" };
    el().key(format!("files-dirty-dot-{state}-{key_suffix}"))
        .size(6.0, 6.0)
        .radius(3.0)
        .fill(if dirty {
            theme.accent
        } else {
            Color::TRANSPARENT
        })
        .shrink_by(0.0)
        .a11y_hidden()
}

pub(super) fn star_toggle_btn<S: 'static, E: EditHook<S>, A: ActionHook<S>>(
    key: String,
    rel: String,
    is_starred: bool,
    theme: WorkbenchTheme,
    hooks: &PanelHooks<S, E, A>,
) -> El {
    let act_star = hooks.on_action.clone();
    button_base(
        key,
        tr(if is_starred {
            "files.unstar_note"
        } else {
            "files.star_note"
        }),
        theme,
    )
    .size(18.0, 18.0)
    .center()
    .radius(4.0)
    .shrink_by(0.0)
    .on_press(move |s: &mut S, tx: &mut rune::Tx| {
        act_star(s, FilesAction::ToggleStar(rel.clone()), tx);
    })
    .child(
        text(if is_starred { "★" } else { "☆" })
            .font(theme.caption)
            .color(if is_starred {
                theme.accent
            } else {
                theme.muted.alpha(0.55)
            })
            .a11y_hidden(),
    )
}

pub(super) struct RowVisual {
    pub(super) dirty: bool,
    pub(super) hidden: Option<SiteReason>,
    pub(super) is_selected: bool,
    pub(super) highlighted: bool,
    pub(super) bg: Color,
    pub(super) name_color: Color,
    pub(super) entry_icon: &'static Icon,
    pub(super) icon_color: Color,
}

pub(super) fn entry_row_visual(
    panel: &FilesPanel,
    path: &WorkspacePath,
    kind: EntryKind,
    expanded: bool,
    drop_state: Option<bool>,
    inactive_alpha: f32,
    theme: WorkbenchTheme,
) -> RowVisual {
    let dirty = panel.dirty_paths.contains(path);
    let hidden = panel.site_reason(path);
    let is_active = panel.active.as_ref() == Some(path);
    let is_selected = panel.selected.as_ref() == Some(path);
    let highlighted = is_active || (panel.active.is_none() && is_selected);
    let bg = match drop_state {
        Some(true) => theme.accent.alpha(0.16),
        Some(false) => theme.error.alpha(0.14),
        None if highlighted => theme.active_tab,
        None if is_selected => theme.hover,
        None => Color::TRANSPARENT,
    };
    let name_color = if kind == EntryKind::Other || hidden.is_some() {
        theme.muted
    } else if highlighted {
        theme.ink
    } else {
        theme.ink.alpha(inactive_alpha)
    };
    let entry_icon = match (kind, expanded) {
        (EntryKind::Directory, true) => &glyphs::FOLDER_OPEN,
        (EntryKind::Directory, false) => &glyphs::FOLDER,
        (EntryKind::Markdown, _) => &glyphs::FILE_TEXT,
        (EntryKind::Pdf | EntryKind::Other, _) => &glyphs::FILE,
    };
    let icon_color = if highlighted {
        theme.accent
    } else {
        theme.muted
    };
    RowVisual {
        dirty,
        hidden: hidden.cloned(),
        is_selected,
        highlighted,
        bg,
        name_color,
        entry_icon,
        icon_color,
    }
}

/// Renders the complete Rune-native Files sidebar panel: toolbar, error
/// banners, virtualized `El::virtual_rows` tree, frosted context menu,
/// Workspace Actions menu, and modal dialogs.
pub(crate) fn view<S: 'static>(
    panel: &FilesPanel,
    config: FilesViewConfig,
    overlays: &mut Vec<El>,
    read_panel: impl for<'a> Fn(&'a S) -> Option<&'a FilesPanel> + Clone + 'static,
    edit: impl for<'a> Fn(&'a mut S) -> (&'a mut FilesPanel, &'a mut WorkspaceSession) + Clone + 'static,
    on_action: impl Fn(&mut S, FilesAction, &mut Tx) + Clone + 'static,
) -> El {
    let theme = config.theme;
    let kit = theme.kit();
    let hooks = PanelHooks::new(edit, on_action);
    let toolbar = build_toolbar(panel, &config, &kit, overlays, &hooks);
    let scope_bar = build_scope_bar(panel, &config, &hooks);
    let tree_region = build_tree_region(panel, &config, &kit, overlays, read_panel, &hooks);
    build_active_dialog(panel, &config, &kit, overlays, &hooks);

    let mut root = col()
        .key(FILES_PANEL_KEY)
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(toolbar)
        .child(scope_bar);
    if let Some(site_err) = panel.site_config_error() {
        root = root.child(error_banner(FILES_SITE_CONFIG_ERROR_KEY, site_err, theme));
    }
    if let Some(err) = panel.error() {
        root = root.child(error_banner(FILES_ERROR_BANNER_KEY, err, theme));
    }
    root.child(tree_region)
}
