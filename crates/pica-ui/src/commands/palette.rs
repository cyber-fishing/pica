use super::*;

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

    /// Rank empty, exact ID and fuzzy searches, preserving registry order for ties.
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

    pub(crate) fn prioritize(&mut self, enabled: impl Fn(CommandId) -> bool) {
        self.visible.sort_by_key(|&i| !enabled(COMMANDS[i].command));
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
    } else if state
        .route(key.as_str(), |v| {
            crate::window::shortcuts::restore_surface_focus(v.window, tx);
        })
        .is_none()
    {
        tx.focus(crate::view::EDITOR_KEY, false);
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
        .radius(6.0)
        .focus_ring(1.5, 1.0, focus_color(theme))
        .on_edit({
            let lens = Rc::clone(&lens);
            move |host| lens(host).query_edit()
        })
        .on_input_change({
            let lens = Rc::clone(&lens);
            move |host, tx| {
                let key = S::event_key(tx).to_owned();
                let mut palette = std::mem::take(lens(host));
                palette.refilter();
                if let Some(view) = host.view(Some(&key)) {
                    palette.prioritize(|cmd| availability(&view, cmd).is_ok());
                }
                *lens(host) = palette;
                tx.scroll_to_instant(LIST_KEY, 0., 0.);
            }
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
        SpotlightDismiss::BackdropTx(Box::new({
            let lens = Rc::clone(&lens);
            let sink = Rc::clone(&sink);
            move |host: &mut S, tx: &mut Tx| {
                lens(host).close();
                sink(host, CommandEffect::RestoreFocus, tx);
            }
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
                sink(host, CommandEffect::RestoreFocus, tx);
                true
            }
            _ => false,
        },
    )
}

pub(crate) fn localized_reason(reason: &'static str) -> String {
    match reason {
        PANE_LIMIT_REASON => tr("shell.pane_limit"),
        SINGLE_PANE_REASON => tr("command_palette.single_pane"),
        NO_CLOSED_TABS_REASON => tr("command_palette.no_closed_tabs"),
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
    let label = reason
        .as_ref()
        .map_or_else(|| title.clone(), |reason| format!("{title} · {reason}"));
    let trailing =
        reason.unwrap_or_else(|| spec.shortcut_label(&state.window().settings_panel.keybindings()));
    row()
        .key(row_key(command))
        .role("option")
        .label(label)
        .checked(selected)
        .focusable(enabled)
        .disabled(!enabled)
        .cursor(if enabled {
            rune::Cursor::Pointer
        } else {
            rune::Cursor::NotAllowed
        })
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
