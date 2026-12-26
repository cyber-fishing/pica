use pica_sync::BackendConfig;
use rune::{El, FileDialogOptions, TextEdit, Tx, col, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize};

use crate::i18n::tr;
use crate::setting_item::{self, SettingItemMeta, TextItemOptions};
use crate::theme::WorkbenchTheme;

use super::state::{BackendChoice, SyncHostAction, SyncPanelState};
use super::view::on_sync;

pub(super) fn config_form_view<S: 'static>(
    panel: &SyncPanelState,
    theme: WorkbenchTheme,
    kit: &rune_kit::Kit,
    busy: bool,
    lens: impl Fn(&mut S) -> &mut SyncPanelState + Clone + 'static,
) -> El {
    const BACKENDS: [(BackendChoice, &str); 3] = [
        (BackendChoice::LocalDir, "sync.backend_local"),
        (BackendChoice::S3, "sync.backend_s3"),
        (BackendChoice::WebDav, "sync.backend_webdav"),
    ];
    let backend_labels: Vec<String> = BACKENDS.iter().map(|(_, k)| tr(k)).collect();
    let selected_backend = BACKENDS
        .iter()
        .position(|(choice, _)| *choice == panel.backend_choice);
    let backend_lens = lens.clone();
    let backend_selector = setting_item::segmented_item(
        SettingItemMeta::new("sync-backend-selector", tr("sync.backend_label"))
            .description(tr("sync.subtitle"))
            .disabled(busy)
            .stacked(),
        &backend_labels,
        selected_backend,
        None,
        theme,
        move |host: &mut S, idx, _tx| {
            if let Some((choice, _)) = BACKENDS.get(idx).copied() {
                backend_lens(host).backend_choice = choice;
            }
        },
    );

    let mut form = col()
        .key("sync-config-form")
        .w_full()
        .min_w(0.0)
        .gap(10.0)
        .child(backend_selector);

    type FieldSpec<'a> = (
        &'static str,
        &'static str,
        &'a TextEdit,
        bool,
        fn(&mut SyncPanelState) -> &mut TextEdit,
    );
    let render_text_fields = |mut parent: El, fields: &[FieldSpec<'_>]| -> El {
        for &(key, label_key, edit, secret, proj) in fields {
            let edit_l = lens.clone();
            parent = parent.child(setting_item::text_item(
                SettingItemMeta::new(key, tr(label_key))
                    .disabled(busy)
                    .stacked(),
                edit,
                TextItemOptions {
                    secret,
                    ..TextItemOptions::default()
                },
                theme,
                move |host: &mut S| proj(edit_l(host)),
                |_host, _tx| {},
            ));
        }
        parent
    };

    match panel.backend_choice {
        BackendChoice::S3 => {
            let fields: [FieldSpec<'_>; 6] = [
                (
                    "sync-s3-endpoint",
                    "sync.s3_endpoint",
                    &panel.s3_endpoint,
                    false,
                    |p| &mut p.s3_endpoint,
                ),
                (
                    "sync-s3-bucket",
                    "sync.s3_bucket",
                    &panel.s3_bucket,
                    false,
                    |p| &mut p.s3_bucket,
                ),
                (
                    "sync-s3-region",
                    "sync.s3_region",
                    &panel.s3_region,
                    false,
                    |p| &mut p.s3_region,
                ),
                (
                    "sync-s3-prefix",
                    "sync.s3_prefix",
                    &panel.s3_prefix,
                    false,
                    |p| &mut p.s3_prefix,
                ),
                (
                    "sync-s3-access-key",
                    "sync.s3_access_key",
                    &panel.s3_access_key,
                    false,
                    |p| &mut p.s3_access_key,
                ),
                (
                    "sync-s3-secret-key",
                    "sync.s3_secret_key",
                    &panel.s3_secret_key,
                    true,
                    |p| &mut p.s3_secret_key,
                ),
            ];
            form = render_text_fields(form, &fields).child(setting_item::boolean_item(
                SettingItemMeta::new("sync-s3-path-style", tr("sync.s3_path_style")).disabled(busy),
                panel.s3_path_style,
                theme,
                on_sync(&lens, |p| p.s3_path_style = !p.s3_path_style),
            ));
        }
        BackendChoice::WebDav => {
            let fields: [FieldSpec<'_>; 3] = [
                (
                    "sync-webdav-url",
                    "sync.webdav_url",
                    &panel.webdav_url,
                    false,
                    |p| &mut p.webdav_url,
                ),
                (
                    "sync-webdav-user",
                    "sync.webdav_user",
                    &panel.webdav_user,
                    false,
                    |p| &mut p.webdav_user,
                ),
                (
                    "sync-webdav-pass",
                    "sync.webdav_password",
                    &panel.webdav_password,
                    true,
                    |p| &mut p.webdav_password,
                ),
            ];
            form = render_text_fields(form, &fields);
        }
        BackendChoice::LocalDir => {
            let l_browse = lens.clone();
            let l_edit = lens.clone();
            let trailing_actions = row()
                .shrink_by(0.0)
                .gap(6.0)
                .items_center()
                .child(
                    Button::new(tr("sync.browse_folder"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press(move |_s: &mut S, tx: &mut Tx| {
                            let l_cb = l_browse.clone();
                            let options = FileDialogOptions {
                                title: tr("sync.local_path"),
                                ..FileDialogOptions::default()
                            };
                            tx.open_folder(options, move |state: &mut S, result, _| {
                                if let Ok(Some(dir)) = result {
                                    l_cb(state).local_path =
                                        TextEdit::new(dir.to_string_lossy().into_owned());
                                }
                            });
                        })
                        .build(kit)
                        .key("sync-local-browse-btn"),
                )
                .child(
                    Button::new(tr("sync.reset_default_local"))
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(busy)
                        .on_press(on_sync(&lens, |p| {
                            if let BackendConfig::LocalDir { path } =
                                p.default_local_config().backend
                            {
                                p.local_path = TextEdit::new(path.to_string_lossy().into_owned());
                            }
                        }))
                        .build(kit)
                        .key("sync-local-default-btn"),
                );
            form = form.child(setting_item::text_item(
                SettingItemMeta::new("sync-local-path", tr("sync.local_path"))
                    .disabled(busy)
                    .stacked()
                    .trailing_action(trailing_actions),
                &panel.local_path,
                TextItemOptions::default(),
                theme,
                move |host: &mut S| &mut l_edit(host).local_path,
                |_host, _tx| {},
            ));
        }
    }

    if panel.backend_choice != BackendChoice::LocalDir {
        form = form.child(
            text(tr("sync.keychain_hint"))
                .font(theme.caption)
                .color(theme.muted)
                .wrap_anywhere(),
        );
    }

    let mut actions = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(
            Button::new(tr("sync.save_config"))
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(on_sync(&lens, |p| {
                    if let Err(err) = p.save_form() {
                        p.pending_actions.push(SyncHostAction::Toast {
                            is_error: true,
                            message: err,
                        });
                    }
                }))
                .build(kit)
                .key("sync-save-config-btn"),
        )
        .child(
            Button::new(tr("sync.test_connection"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .disabled(busy)
                .on_press(on_sync(&lens, SyncPanelState::test_form_connection))
                .build(kit)
                .key("sync-test-btn"),
        );

    if panel.config.is_some() {
        actions = actions.child(
            Button::new(tr("sync.cancel"))
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Small)
                .on_press(on_sync(&lens, |p| p.editing_config = false))
                .build(kit)
                .key("sync-cancel-edit-btn"),
        );
    }

    form.child(actions)
}
