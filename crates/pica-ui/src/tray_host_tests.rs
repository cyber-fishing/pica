#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

#[derive(Default)]
struct MockTrayState {
    created_configs: Vec<TrayCreateConfig>,
    menu_updates: Vec<Vec<TrayItem>>,
    tooltip_updates: Vec<String>,
    a11y_updates: Vec<String>,
    #[cfg(target_os = "linux")]
    title_updates: Vec<String>,
    drops: usize,
    last_handler: Option<TrayEventHandler>,
}

struct MockTrayHandle {
    state: Arc<Mutex<MockTrayState>>,
}

impl TrayHandle for MockTrayHandle {
    fn set_menu(&self, menu: Vec<TrayItem>) {
        self.state.lock().unwrap().menu_updates.push(menu);
    }

    fn set_tooltip(&self, tooltip: String) {
        self.state.lock().unwrap().tooltip_updates.push(tooltip);
    }

    fn set_accessibility_label(&self, label: String) {
        self.state.lock().unwrap().a11y_updates.push(label);
    }

    #[cfg(target_os = "linux")]
    fn set_title(&self, title: String) {
        self.state.lock().unwrap().title_updates.push(title);
    }
}

impl Drop for MockTrayHandle {
    fn drop(&mut self) {
        self.state.lock().unwrap().drops += 1;
    }
}

fn mock_factory(
    state: Arc<Mutex<MockTrayState>>,
) -> impl FnOnce(TrayCreateConfig, TrayEventHandler) -> TrayCreateResult {
    move |config, on_event| {
        let mut guard = state.lock().unwrap();
        guard.created_configs.push(config);
        guard.last_handler = Some(on_event);
        Ok(Box::new(MockTrayHandle {
            state: Arc::clone(&state),
        }))
    }
}

#[test]
fn tray_tooltip_and_header_are_localized_in_en_and_zh_cn() {
    {
        let _en = crate::i18n::with_test_locale("en");
        let tip = tray_tooltip();
        let header = tray_header_label();
        assert_eq!(tip, "Pica — Quick Entry (click to open menu)");
        assert_eq!(header, "Pica Quick Entry");
        assert!(tip.encode_utf16().count() < 127);
    }
    {
        let _zh = crate::i18n::with_test_locale("zh-CN");
        let tip = tray_tooltip();
        let header = tray_header_label();
        assert_eq!(tip, "Pica — 快速入口（点击打开快捷菜单）");
        assert_eq!(header, "Pica 快速入口");
        assert!(tip.encode_utf16().count() < 127);
    }
}

#[test]
fn tray_menu_builds_grouped_hierarchy_with_pinned_and_recent_workspaces_en_and_zh() {
    let ws = vec![
        (PathBuf::from("/tmp/pica-notes"), true),
        (PathBuf::from("/tmp/research"), false),
    ];

    {
        let _en = crate::i18n::with_test_locale("en");
        let (items, map) = build_tray_menu_items(&ws);
        assert_eq!(map.len(), 2);
        assert_eq!(items.len(), 13);
        assert_eq!(
            items[0],
            TrayItem::Action {
                id: ID_HEADER.to_owned(),
                label: "Pica Quick Entry".to_owned(),
                enabled: false,
            }
        );
        assert_eq!(
            items[1],
            TrayItem::Action {
                id: ID_QUICK_NOTE.to_owned(),
                label: "New Quick Note".to_owned(),
                enabled: true,
            }
        );
        assert_eq!(items[2], TrayItem::Separator);
        assert_eq!(
            items[3],
            TrayItem::Action {
                id: ID_WORKSPACES_HEADER.to_owned(),
                label: "Pinned & Recent Workspaces".to_owned(),
                enabled: false,
            }
        );
        assert_eq!(
            items[4],
            TrayItem::Action {
                id: "pica-tray-ws-0".to_owned(),
                label: "★ pica-notes".to_owned(),
                enabled: true,
            }
        );
        assert_eq!(
            items[5],
            TrayItem::Action {
                id: "pica-tray-ws-1".to_owned(),
                label: "research".to_owned(),
                enabled: true,
            }
        );
        assert_eq!(items[6], TrayItem::Separator);
        assert_eq!(
            items[7],
            TrayItem::Action {
                id: ID_OPEN_FOLDER.to_owned(),
                label: "Open Folder as Workspace…".to_owned(),
                enabled: true,
            }
        );
        assert_eq!(
            items[8],
            TrayItem::Action {
                id: ID_OPEN_FILE.to_owned(),
                label: "Open Single File…".to_owned(),
                enabled: true,
            }
        );
        assert_eq!(items[9], TrayItem::Separator);
        assert_eq!(
            items[10],
            TrayItem::Action {
                id: ID_OPEN_LAUNCHER.to_owned(),
                label: "Open Launcher".to_owned(),
                enabled: true,
            }
        );
        assert_eq!(items[11], TrayItem::Separator);
        assert_eq!(
            items[12],
            TrayItem::Action {
                id: ID_QUIT.to_owned(),
                label: "Quit Pica".to_owned(),
                enabled: true,
            }
        );
    }
}

#[test]
fn tray_menu_hierarchy_complete_en_zh_and_cap_six_workspaces() {
    let ws: Vec<(PathBuf, bool)> = (0..8)
        .map(|i| (PathBuf::from(format!("/tmp/ws-{i}")), i == 0))
        .collect();

    for (locale, expected_header, expected_ws_hdr, expected_quit) in [
        (
            "en",
            "Pica Quick Entry",
            "Pinned & Recent Workspaces",
            "Quit Pica",
        ),
        ("zh-CN", "Pica 快速入口", "固定与最近工作区", "退出 Pica"),
    ] {
        let _guard = crate::i18n::with_test_locale(locale);
        let (items, map) = build_tray_menu_items(&ws);
        assert_eq!(map.len(), MAX_TRAY_WORKSPACES);
        assert_eq!(
            items.first(),
            Some(&TrayItem::Action {
                id: ID_HEADER.to_owned(),
                label: expected_header.to_owned(),
                enabled: false,
            })
        );
        assert!(items.contains(&TrayItem::Action {
            id: ID_WORKSPACES_HEADER.to_owned(),
            label: expected_ws_hdr.to_owned(),
            enabled: false,
        }));
        assert!(items.contains(&TrayItem::Action {
            id: "pica-tray-ws-0".to_owned(),
            label: "★ ws-0".to_owned(),
            enabled: true,
        }));
        assert_eq!(
            items.last(),
            Some(&TrayItem::Action {
                id: ID_QUIT.to_owned(),
                label: expected_quit.to_owned(),
                enabled: true,
            })
        );
        assert!(
            !items
                .windows(2)
                .any(|pair| pair[0] == TrayItem::Separator && pair[1] == TrayItem::Separator),
            "menu must never emit adjacent separators ({locale})"
        );
    }
}

#[test]
fn tray_menu_without_workspaces_omits_workspaces_section_and_adjacent_separators() {
    let _en = crate::i18n::with_test_locale("en");
    let (items, map) = build_tray_menu_items(&[]);
    assert!(map.is_empty());
    assert!(
        !items
            .iter()
            .any(|item| matches!(item, TrayItem::Action { id, .. } if id == ID_WORKSPACES_HEADER))
    );
    assert!(
        !items
            .windows(2)
            .any(|pair| pair[0] == TrayItem::Separator && pair[1] == TrayItem::Separator)
    );
    assert_eq!(
        items.last(),
        Some(&TrayItem::Action {
            id: ID_QUIT.to_owned(),
            label: "Quit Pica".to_owned(),
            enabled: true,
        })
    );
}

#[test]
fn decode_tray_event_decodes_actions_and_ignores_disabled_headers_and_lifecycle_events() {
    let ws = vec![
        (PathBuf::from("/tmp/pica-notes"), true),
        (PathBuf::from("/tmp/research"), false),
    ];
    let (_, map) = build_tray_menu_items(&ws);

    assert_eq!(
        decode_tray_event(&TrayEvent::Menu(ID_HEADER.to_owned()), &map),
        None
    );
    assert_eq!(
        decode_tray_event(&TrayEvent::Menu(ID_WORKSPACES_HEADER.to_owned()), &map),
        None
    );
    assert_eq!(
        decode_tray_event(&TrayEvent::Menu("unknown-id".to_owned()), &map),
        None
    );
    assert_eq!(decode_tray_event(&TrayEvent::MenuOpened, &map), None);
    assert_eq!(decode_tray_event(&TrayEvent::HostChanged(true), &map), None);
    assert_eq!(
        decode_tray_event(&TrayEvent::Activate { token: None }, &map),
        Some(TrayAction::FocusApp)
    );
    assert_eq!(
        decode_tray_event(&TrayEvent::Menu(ID_QUICK_NOTE.to_owned()), &map),
        Some(TrayAction::NewQuickNote)
    );
    assert_eq!(
        decode_tray_event(&TrayEvent::Menu("pica-tray-ws-1".to_owned()), &map),
        Some(TrayAction::OpenWorkspace(PathBuf::from("/tmp/research")))
    );
    assert_eq!(
        decode_tray_event(&TrayEvent::Menu(ID_OPEN_FOLDER.to_owned()), &map),
        Some(TrayAction::OpenFolderDialog)
    );
    assert_eq!(
        decode_tray_event(&TrayEvent::Menu(ID_OPEN_FILE.to_owned()), &map),
        Some(TrayAction::OpenFileDialog)
    );
    assert_eq!(
        decode_tray_event(&TrayEvent::Menu(ID_OPEN_LAUNCHER.to_owned()), &map),
        Some(TrayAction::OpenLauncher)
    );
    assert_eq!(
        decode_tray_event(&TrayEvent::Menu(ID_QUIT.to_owned()), &map),
        Some(TrayAction::Quit)
    );
}

#[test]
fn tray_event_router_prevents_activate_focus_steal_around_menu_open() {
    let mut router = TrayEventRouter::default();
    let mut queue = VecDeque::new();
    let map = vec![(
        "pica-tray-ws-0".to_owned(),
        PathBuf::from("/tmp/pica-notes"),
    )];
    let t0 = Instant::now();

    // 1. MenuOpened never wakes UI and suppresses a trailing Activate in the same click window.
    assert!(!router.route(&TrayEvent::MenuOpened, t0, &map, &mut queue));
    assert!(queue.is_empty());
    assert!(!router.route(
        &TrayEvent::Activate { token: None },
        t0 + Duration::from_millis(25),
        &map,
        &mut queue
    ));
    assert!(queue.is_empty());

    // 2. Picking a menu item delivers the explicit action cleanly.
    assert!(router.route(
        &TrayEvent::Menu(ID_QUICK_NOTE.to_owned()),
        t0 + Duration::from_millis(180),
        &map,
        &mut queue
    ));
    assert_eq!(
        queue.drain(..).collect::<Vec<_>>(),
        vec![TrayAction::NewQuickNote]
    );

    // 3. Reversed quirky host order: Activate arrives right before MenuOpened -> MenuOpened purges FocusApp.
    let t1 = t0 + Duration::from_secs(2);
    assert!(router.route(&TrayEvent::Activate { token: None }, t1, &map, &mut queue));
    assert_eq!(queue.len(), 1);
    assert!(!router.route(
        &TrayEvent::MenuOpened,
        t1 + Duration::from_millis(5),
        &map,
        &mut queue
    ));
    assert!(
        queue.is_empty(),
        "MenuOpened must purge pending FocusApp so opening a native menu never fights focus"
    );

    // 4. Standalone Activate after MENU_ACTIVATE_SUPPRESS_WINDOW succeeds (Activate-only host fallback)
    //    and deduplicates rapid repeat clicks.
    let t2 = t1 + MENU_ACTIVATE_SUPPRESS_WINDOW + Duration::from_millis(50);
    assert!(router.route(&TrayEvent::Activate { token: None }, t2, &map, &mut queue));
    assert!(!router.route(
        &TrayEvent::Activate { token: None },
        t2 + Duration::from_millis(20),
        &map,
        &mut queue
    ));
    assert_eq!(
        queue.drain(..).collect::<Vec<_>>(),
        vec![TrayAction::FocusApp]
    );

    // 5. Explicit menu pick purges any pending FocusApp queued in the same tick.
    let t3 = t2 + Duration::from_secs(1);
    assert!(router.route(&TrayEvent::Activate { token: None }, t3, &map, &mut queue));
    assert!(router.route(
        &TrayEvent::Menu("pica-tray-ws-0".to_owned()),
        t3 + Duration::from_millis(10),
        &map,
        &mut queue
    ));
    assert_eq!(
        queue.drain(..).collect::<Vec<_>>(),
        vec![TrayAction::OpenWorkspace(PathBuf::from("/tmp/pica-notes"))]
    );
}

#[test]
fn tray_host_lifecycle_updates_locale_and_toggles_cleanly_on_settings_switch() {
    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    let workspaces_1 = vec![(ws_a.path().to_path_buf(), true)];
    let workspaces_2 = vec![
        (ws_a.path().to_path_buf(), false),
        (ws_b.path().to_path_buf(), true),
    ];

    let mock_state = Arc::new(Mutex::new(MockTrayState::default()));
    let wake_count = Arc::new(AtomicUsize::new(0));
    let wake_counter = Arc::clone(&wake_count);

    let mut host = TrayHost::new();
    host.install_waker(Arc::new(move || {
        wake_counter.fetch_add(1, Ordering::SeqCst);
    }));

    // 1. Initial sync creates tray with localized EN tooltip, header, and menu_on_primary_click=true.
    {
        let _en = crate::i18n::with_test_locale("en");
        host.sync_with_backend(
            true,
            "en",
            &workspaces_1,
            mock_factory(Arc::clone(&mock_state)),
        );
    }
    assert!(host.tray.is_some());
    {
        let s = mock_state.lock().unwrap();
        assert_eq!(s.created_configs.len(), 1);
        let cfg = &s.created_configs[0];
        assert_eq!(cfg.id, TRAY_ID);
        assert_eq!(cfg.title, "Pica Quick Entry");
        assert_eq!(cfg.tooltip, "Pica — Quick Entry (click to open menu)");
        assert_eq!(
            cfg.accessibility_label,
            "Pica — Quick Entry (click to open menu)"
        );
        assert!(cfg.menu_on_primary_click);
        assert_eq!(s.drops, 0);
    }

    // 2. Identical sync is a no-op (no extra OS updates).
    {
        let _en = crate::i18n::with_test_locale("en");
        host.sync_with_backend(
            true,
            "en",
            &workspaces_1,
            mock_factory(Arc::clone(&mock_state)),
        );
    }
    assert_eq!(mock_state.lock().unwrap().menu_updates.len(), 0);

    // 3. Locale switch updates menu, tooltip, and accessibility label in-place without recreating.
    {
        let _zh = crate::i18n::with_test_locale("zh-CN");
        host.sync_with_backend(
            true,
            "zh-CN",
            &workspaces_1,
            mock_factory(Arc::clone(&mock_state)),
        );
    }
    {
        let s = mock_state.lock().unwrap();
        assert_eq!(s.created_configs.len(), 1);
        assert_eq!(s.menu_updates.len(), 1);
        assert_eq!(
            s.tooltip_updates.last().map(String::as_str),
            Some("Pica — 快速入口（点击打开快捷菜单）")
        );
        assert_eq!(
            s.a11y_updates.last().map(String::as_str),
            Some("Pica — 快速入口（点击打开快捷菜单）")
        );
    }

    // 4. Fire MenuOpened + trailing Activate through live callback -> suppressed; Menu pick -> delivered!
    {
        let s = mock_state.lock().unwrap();
        let handler = s.last_handler.as_ref().unwrap();
        handler(TrayEvent::MenuOpened);
        handler(TrayEvent::Activate { token: None });
        handler(TrayEvent::Menu(ID_OPEN_LAUNCHER.to_owned()));
    }
    assert_eq!(wake_count.load(Ordering::SeqCst), 1);
    assert_eq!(host.drain(), vec![TrayAction::OpenLauncher]);

    // 5. Toggling Settings switch OFF immediately destroys the live tray and clears pending queue.
    {
        let s = mock_state.lock().unwrap();
        let handler = s.last_handler.as_ref().unwrap();
        handler(TrayEvent::Menu(ID_QUICK_NOTE.to_owned()));
    }
    host.sync_with_backend(
        false,
        "zh-CN",
        &workspaces_1,
        mock_factory(Arc::clone(&mock_state)),
    );
    assert!(host.tray.is_none());
    assert_eq!(mock_state.lock().unwrap().drops, 1);
    assert!(host.drain().is_empty());

    // 6. Toggling Settings switch back ON recreates the tray with fresh workspace menu state.
    {
        let _en = crate::i18n::with_test_locale("en");
        host.sync_with_backend(
            true,
            "en",
            &workspaces_2,
            mock_factory(Arc::clone(&mock_state)),
        );
    }
    assert!(host.tray.is_some());
    {
        let s = mock_state.lock().unwrap();
        assert_eq!(s.created_configs.len(), 2);
        let fresh = &s.created_configs[1];
        assert_eq!(fresh.tooltip, "Pica — Quick Entry (click to open menu)");
        let handler = s.last_handler.as_ref().unwrap();
        handler(TrayEvent::Menu("pica-tray-ws-1".to_owned()));
    }
    assert_eq!(
        host.drain(),
        vec![TrayAction::OpenWorkspace(ws_b.path().to_path_buf())]
    );
}

#[test]
fn tray_host_stays_disabled_in_isolated_or_headless_mode() {
    let mut host = TrayHost::new();
    host.sync(true, true, "en", &[]);
    assert!(host.tray.is_none());
    assert!(host.drain().is_empty());
}

#[test]
fn compute_tray_sync_signature_reacts_to_toggle_locale_and_path_cache() {
    let mut cache = BTreeMap::new();
    cache.insert(PathBuf::from("/tmp/a"), true);

    let s_on_en = crate::workbench_host::compute_tray_sync_signature(42, true, "en", &cache);
    let s_off_en = crate::workbench_host::compute_tray_sync_signature(42, false, "en", &cache);
    let s_on_zh = crate::workbench_host::compute_tray_sync_signature(42, true, "zh-CN", &cache);

    assert_ne!(s_on_en, 0);
    assert_ne!(s_on_en, s_off_en);
    assert_ne!(s_on_en, s_on_zh);

    // Changing cache value without changing map length must still invalidate signature.
    cache.insert(PathBuf::from("/tmp/a"), false);
    let s_deleted = crate::workbench_host::compute_tray_sync_signature(42, true, "en", &cache);
    assert_ne!(s_on_en, s_deleted);
}

#[test]
fn poll_tray_actions_drains_quick_note_and_launcher_cleanly() {
    let mut rt = crate::test_support::TestWorkbench::new()
        .with_file("note.md", "# Note\n")
        .open_markdown("note.md")
        .boot((920.0, 640.0), false);

    // Enqueue a stray FocusApp alongside an explicit OpenLauncher pick ->
    // poll_tray_actions skips redundant FocusApp and transitions to Launcher.
    {
        let mut q = rt.state.app.tray.queue.lock().unwrap();
        q.push_back(TrayAction::FocusApp);
        q.push_back(TrayAction::OpenLauncher);
    }
    rt.frame(crate::test_support::FRAME_DT);
    assert!(!rt.state.has_workspace);
    assert!(rt.state.app.tray.drain().is_empty());

    // Enqueue NewQuickNote -> opens Quick Note notebook mode cleanly.
    {
        let mut q = rt.state.app.tray.queue.lock().unwrap();
        q.push_back(TrayAction::NewQuickNote);
    }
    rt.frame(crate::test_support::FRAME_DT);
    assert!(rt.state.has_workspace);
    assert!(rt.main_win().sub.session_mode.is_quick_note());
}
