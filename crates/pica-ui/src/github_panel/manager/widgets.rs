//! Small shared controls for the GitHub Manager: searchable pickers and
//! "more" menus.

use rune::{El, Tx, col};
use rune_kit::{
    Combobox, ComboboxOption, ComboboxState, ControlSize, IconButton, IconButtonVariant, Kit, Menu,
    MenuItem, Placement,
};

use crate::files_panel::ICON_ELLIPSIS;
use crate::i18n;

use super::super::state::GitHubHostState;
use super::state::GitHubManagerState;

/// Static description of a searchable dropdown.
pub(super) struct Picker<'a> {
    pub key: &'static str,
    pub label: String,
    pub placeholder: String,
    pub width: f32,
    pub state: &'a ComboboxState,
    pub options: &'a [ComboboxOption],
    pub current: Option<&'a str>,
    pub disabled: bool,
}

/// Builds a searchable dropdown whose popover state lives in the manager.
pub(super) fn picker_view<S: 'static, F>(
    spec: Picker<'_>,
    kit: &Kit,
    popups: &mut Vec<El>,
    access: F,
    slot: fn(&mut GitHubManagerState) -> &mut ComboboxState,
    on_choose: impl Fn(&mut GitHubHostState, &str) + 'static,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    Combobox::new(spec.key, spec.state, spec.options, move |s: &mut S| {
        slot(&mut access(s).manager)
    })
    .label(spec.label)
    .placeholder(spec.placeholder)
    .search_placeholder(i18n::tr("github_manager.search"))
    .search_label(i18n::tr("github_manager.search"))
    .empty_message(i18n::tr("github_manager.search_empty"))
    .current(spec.current)
    .width(spec.width)
    .disabled(spec.disabled)
    .on_choose(move |s: &mut S, id: &str, _: &mut Tx| on_choose(access(s), id))
    .build(kit, popups)
}

/// Lets a text field share its row: on its own it takes the full row width and
/// pushes the button beside it out of the dialog.
pub(super) fn beside_button(input: El) -> El {
    col().grow(1.0).w(0.0).min_w(0.0).child(input)
}

type MenuRun = Box<dyn Fn(&mut GitHubHostState, &mut Tx)>;

/// One entry of a "more" menu.
pub(super) struct MenuAction {
    key: String,
    label: String,
    danger: bool,
    run: MenuRun,
}

impl MenuAction {
    pub(super) fn new(
        key: impl Into<String>,
        label: String,
        run: impl Fn(&mut GitHubHostState, &mut Tx) + 'static,
    ) -> Self {
        Self {
            key: key.into(),
            label,
            danger: false,
            run: Box::new(run),
        }
    }

    pub(super) fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

/// An ellipsis button opening `groups` of less common actions.
pub(super) fn more_menu<S: 'static, F>(
    key: String,
    mgr: &GitHubManagerState,
    groups: Vec<Vec<MenuAction>>,
    kit: &Kit,
    popups: &mut Vec<El>,
    access: F,
) -> El
where
    F: Fn(&mut S) -> &mut GitHubHostState + Copy + 'static,
{
    let open = mgr.open_menu.as_deref() == Some(key.as_str());
    let label = i18n::tr("github_manager.more_actions");
    let toggle_key = key.clone();
    let trigger = IconButton::new(&ICON_ELLIPSIS)
        .variant(IconButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .label(label.clone())
        .help(label.clone())
        .expanded(open)
        .on_press(move |s: &mut S| {
            let mgr = &mut access(s).manager;
            mgr.open_menu = if mgr.open_menu.as_deref() == Some(toggle_key.as_str()) {
                None
            } else {
                Some(toggle_key.clone())
            };
        })
        .build(kit)
        .key(format!("{key}-button"));
    let mut menu = Menu::new(key)
        .label(label)
        .trigger(trigger)
        .placement(Placement::BottomEnd)
        .min_width(200.0)
        .open(open)
        .on_close(move |s: &mut S| access(s).manager.open_menu = None);
    let mut first = true;
    for group in groups.into_iter().filter(|g| !g.is_empty()) {
        if !first {
            menu = menu.separator();
        }
        first = false;
        for action in group {
            let run = action.run;
            menu = menu.item(
                MenuItem::new(action.label)
                    .key(action.key)
                    .danger(action.danger)
                    .on_select_tx(move |s: &mut S, tx: &mut Tx| {
                        let host = access(s);
                        host.manager.open_menu = None;
                        run(host, tx);
                    }),
            );
        }
    }
    menu.build(kit, popups)
}
