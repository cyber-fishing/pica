//! Resizable inspector and its secondary views.
use super::*;
use crate::state::RightInspectorTab as Tab;
/// Persistent right-rail navigation shared by all document tools.
pub(crate) fn outline_inspector_view(
    host: &WorkbenchState,
    window_view: &WindowView<'_>,
    cx: &mut Cx<WorkbenchState>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> El {
    let window = window_view.window;
    let wk = WinKey::new(window_key);
    if !outline_inspector_visible(window) {
        return el().key("outline-inspector-collapsed");
    }
    let width = right_inspector_width(window);
    let is_narrow = window.sub.viewport_width < OUTLINE_INSPECTOR_MIN_VIEWPORT
        || (window.sub.viewport_width < BOTH_PANELS_MIN_WIDTH
            && window.right_inspector_tab == crate::state::RightInspectorTab::Actions);
    let k_read = wk.clone();
    let k_live = wk.clone();
    let k_commit = wk.clone();
    let resize_handle = crate::ui_kit::resize_handle::<WorkbenchState>(
        "outline-resize-handle",
        "Resize outline panel",
        OUTLINE_INSPECTOR_MIN_W,
        OUTLINE_INSPECTOR_MAX_W,
        OUTLINE_INSPECTOR_DEFAULT_W,
        -1.0,
        theme,
        move |s| s.with_window(&k_read, |w| w.outline_inspector_width),
        move |s, next| {
            s.with_window_mut(&k_live, |w| {
                if (w.outline_width_live.get() - next).abs() > 0.01 {
                    w.outline_width_live.set(next);
                }
            });
        },
        move |s, final_w| {
            s.with_window_mut(&k_commit, |w| {
                w.outline_inspector_width = final_w;
                w.outline_width_live.set(final_w);
            });
        },
    );

    let active_tab = window.right_inspector_tab;
    let open_comments = window
        .sub
        .sidecar
        .active()
        .map_or(0, crate::sidecar_host::ActiveDocSidecar::open_comment_count);
    let show_plugins_tab =
        window.sub.external_plugins.has_panel_plugins() || active_tab == Tab::PluginPanel;
    let tasks = &window.sub.tasks;
    let pending = tasks.active().len() + tasks.unread_count();
    let page_open = window
        .sub
        .dock
        .panes
        .values()
        .any(|p| p.contains(&crate::dock::PaneTab::Tasks));
    let english = crate::i18n::current_locale() == crate::i18n::ENGLISH;
    let entries = 3 + usize::from(show_plugins_tab) + usize::from(!page_open);
    // Avoid a single stranded task button under a three-column row. On
    // narrow rails dedicate two equal cells to each pair of destinations.
    let paired = entries == 4 && width < if english { 266. } else { 220. };
    let compact = width < 310.;
    let padding = if width < 204. {
        2.
    } else if compact {
        4.
    } else {
        6.
    };
    let cell = |button: El| {
        let button = button
            .grow(1.)
            .h(32.)
            .px(padding)
            .gap(3.)
            .center()
            .radius(7.);
        if paired {
            button.min_w((width - 30.) / 2.).shrink_by(0.)
        } else {
            button
        }
    };
    let make_tab = |key: &'static str, label: String, tab: Tab| {
        let selected = active_tab == tab;
        let k_tab = wk.clone();
        let accessible = if tab == Tab::Comments && open_comments > 0 {
            format!("{label} ({open_comments})")
        } else {
            label.clone()
        };
        cell(row())
            .key(key)
            .role("tab")
            .label(accessible)
            .a11y_selected(selected)
            .focusable(true)
            .preserve_focus_on_press(true)
            .cursor(Cursor::Pointer)
            .fill(if selected {
                theme.accent.alpha(0.12)
            } else {
                Color::TRANSPARENT
            })
            .hover(theme.hover)
            .focus_ring(1.5, 1., crate::theme::focus_color(theme))
            .on_press(move |s: &mut WorkbenchState| {
                s.with_window_mut(&k_tab, |w| {
                    if w.right_inspector_tab != tab {
                        actions::show(w, tab);
                    }
                    if tab == Tab::PluginPanel
                        && let Some(id) =
                            w.sub.external_plugins.active_panel_id().map(str::to_owned)
                    {
                        let _ = w.sub.external_plugins.ensure_booted(&id);
                    }
                });
            })
            .child(
                text(label)
                    .font(if selected { theme.ui_strong } else { theme.ui })
                    .color(if selected { theme.accent } else { theme.ink })
                    .a11y_hidden(),
            )
            .children(
                (tab == Tab::Comments && open_comments > 0 && (!english || width >= 204.))
                    .then(|| el().size(5., 5.).radius(3.).fill(theme.accent)),
            )
    };
    let tab_bar = row()
        .key("inspector-tab-bar")
        .role("tablist")
        .w_full()
        .min_w(0.)
        .flex_wrap()
        .px(10.)
        .pt(10.)
        .gap(3.)
        .items_center()
        .child(make_tab(
            "inspector-tab-actions",
            tr("desk.actions"),
            Tab::Actions,
        ))
        .child(make_tab("desk-outline", tr("panels.outline"), Tab::Outline))
        .child(make_tab(
            crate::window::COMMENTS_TOGGLE_KEY,
            tr("panels.comments"),
            Tab::Comments,
        ))
        .children(show_plugins_tab.then(|| {
            make_tab(
                "inspector-tab-plugins",
                tr("plugins_runtime.panel_tab"),
                Tab::PluginPanel,
            )
        }))
        .children((!page_open).then(|| {
            let label = tr("desk.tasks");
            let title = tr("tasks.title");
            let accessible = if pending > 0 {
                format!("{title} ({pending})")
            } else {
                title.clone()
            };
            cell(button_base("desk-tasks", accessible, theme))
                .help(title)
                .hover(theme.hover)
                .on_press(wk.on_tx(|s, k, tx| {
                    dispatch_status_action(
                        s,
                        k,
                        crate::status_chrome::StatusAction::ToggleTaskCenter,
                        tx,
                    )
                }))
                .child(text(label).font(theme.ui).color(theme.ink).a11y_hidden())
                .children((pending > 0).then(|| {
                    text(if pending > 99 {
                        "99+".to_owned()
                    } else {
                        pending.to_string()
                    })
                    .font(theme.caption_strong)
                    .color(if tasks.has_unread_failed() {
                        theme.error
                    } else {
                        theme.accent
                    })
                }))
        }));

    let body = match active_tab {
        crate::state::RightInspectorTab::Actions => actions::panel(host, window_view, &wk, theme),
        crate::state::RightInspectorTab::Outline => {
            crate::view::outline_section(host, window_view, cx, window_key)
        }
        crate::state::RightInspectorTab::Comments => {
            let workspace_enabled = host.is_workspace_session(window_key);
            let active_doc = window.active_document_id();
            let sidecar_active = active_doc.and_then(|id| window.sub.sidecar.for_document(id));
            let k_act = wk.clone();
            let k_comp = wk.clone();
            let k_rep = wk.clone();
            let hooks = crate::comments_panel::CommentsPanelHooks::<WorkbenchState> {
                width,
                on_action: Rc::new(move |s, action, tx| {
                    if s.with_window(&k_act, |w| w.active_document_id()) == Some(active_doc) {
                        crate::workbench_host::dispatch_comment_action(s, &k_act, action, tx);
                    }
                }),
                edit_composer: Rc::new(move |s| {
                    &mut s
                        .windows
                        .get_mut(k_comp.as_str())
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .comments_panel
                        .composer_body
                }),
                edit_reply: Rc::new(move |s| {
                    &mut s
                        .windows
                        .get_mut(k_rep.as_str())
                        .unwrap_or_else(|| unreachable!("window exists"))
                        .sub
                        .comments_panel
                        .reply_body
                }),
            };
            crate::comments_panel::view(
                &window.sub.comments_panel,
                sidecar_active,
                workspace_enabled,
                active_doc.is_some(),
                theme,
                hooks,
            )
        }
        crate::state::RightInspectorTab::PluginPanel => {
            let k_reload = wk.clone();
            let k_disable = wk.clone();
            let panel_content = window
                .sub
                .external_plugins
                .render_active_panel_readonly::<WorkbenchState>(
                    theme.dark,
                    theme,
                    move |s, tx| {
                        let err_msg = s
                            .with_window_mut(&k_reload, |w| {
                                let id = w.sub.external_plugins.active_panel_id()?.to_owned();
                                w.sub.external_plugins.reload_plugin(&id).err()
                            })
                            .flatten();
                        if let Some(msg) = err_msg {
                            s.toast_error(&k_reload, msg, tx);
                        }
                    },
                    move |s, _tx| {
                        s.with_window_mut(&k_disable, |w| {
                            if let Some(id) =
                                w.sub.external_plugins.active_panel_id().map(str::to_owned)
                            {
                                w.sub.external_plugins.set_enabled(&id, false);
                            }
                        });
                    },
                );
            rune_kit::scroll_bar(
                &theme.kit(),
                "external-plugin-panel-scroll",
                "external-plugin-panel-scrollbar",
                col().w_full().min_w(0.0).child(panel_content),
            )
            .grow(1.0)
            .w_full()
            .min_w(0.0)
        }
    };

    let mut rail = row()
        .key("outline-inspector")
        .w(width)
        .shrink_by(0.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .clip_rounded(0.0)
        .motion(rune::Spring::NONE)
        .fill(theme.canvas);
    if !is_narrow {
        rail = rail.live_width(&window.outline_width_live);
    }
    rail.children((!is_narrow).then_some(resize_handle)).child(
        col()
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .clip_rounded(0.0)
            .child(tab_bar)
            .child(
                col()
                    .key("inspector-content")
                    .grow(1.0)
                    .min_w(0.0)
                    .min_h(0.0)
                    .clip_rounded(0.0)
                    .child(body),
            ),
    )
}
