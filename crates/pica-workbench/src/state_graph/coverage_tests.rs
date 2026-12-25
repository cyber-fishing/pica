#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_settings::{
    ExternalPluginManifest, PluginGraphEdgeDecl, PluginGraphNodeDecl, PluginStateGraphDecl,
};

use super::g2_runtime::{
    ActiveOverlaySet, OverlayKeyInput, OverlayKeyResolution, OverlayKind, OverlayPaletteShortcut,
    resolve_overlay_key, trace_overlay_resolution,
};
use super::plugin_graph::{
    PluginLifecycleNode, record_plugin_transition, validate_plugin_manifest_graph,
};
use super::{
    MAX_PLUGIN_GRAPH_EDGES, MAX_PLUGIN_GRAPH_NODES, StoreAccess, StoreId, StoreOp, SubgraphId,
    TransitionEntry, TransitionOutcome, TransitionTrace,
};

fn base_manifest(permissions: &[&str], slots: &[&str]) -> ExternalPluginManifest {
    ExternalPluginManifest {
        id: "dev.example.cov".to_owned(),
        name: "Coverage Plugin".to_owned(),
        version: "1.0.0".to_owned(),
        description: "Test plugin".to_owned(),
        layer: 1,
        backend: "psychoscript".to_owned(),
        entry: "init.js".to_owned(),
        bytecode: None,
        panel_title: None,
        permissions: permissions.iter().map(|s| (*s).to_owned()).collect(),
        events: Vec::new(),
        slots: slots.iter().map(|s| (*s).to_owned()).collect(),
        fenced_languages: Vec::new(),
        diagnostic_rules: Vec::new(),
        allowed_domains: Vec::new(),
        allowed_dirs: Vec::new(),
        allowed_commands: Vec::new(),
        secrets: Vec::new(),
        commands: Vec::new(),
        state_graph: None,
    }
}

#[test]
fn plugin_lifecycle_node_ids_and_record_transitions_cover_all_arms() {
    let all = [
        (PluginLifecycleNode::Disabled, "Disabled"),
        (PluginLifecycleNode::Dormant, "Dormant"),
        (PluginLifecycleNode::AwaitingApproval, "AwaitingApproval"),
        (PluginLifecycleNode::AwakeIdle, "AwakeIdle"),
        (PluginLifecycleNode::Executing, "Executing"),
        (PluginLifecycleNode::HotReloading, "HotReloading"),
        (
            PluginLifecycleNode::PausedCircuitBreaker,
            "PausedCircuitBreaker",
        ),
    ];
    for (node, expected) in all {
        assert_eq!(node.g6_node_id(), expected);
    }

    let mut trace = TransitionTrace::with_capacity(4);
    assert!(trace.is_empty());
    assert!(trace.latest().is_none());

    // Legal G6 edge.
    assert!(record_plugin_transition(
        &mut trace,
        "p1",
        PluginLifecycleNode::Dormant,
        "wake_low_risk",
        PluginLifecycleNode::AwakeIdle,
        vec![StoreOp::new(StoreAccess::Read, StoreId::S1Rope)],
        None,
    ));
    // Undeclared G6 edge.
    assert!(!record_plugin_transition(
        &mut trace,
        "p1",
        PluginLifecycleNode::Disabled,
        "bogus_action",
        PluginLifecycleNode::Executing,
        vec![StoreOp::new(StoreAccess::Write, StoreId::S1Rope)],
        None,
    ));
    // Explicit denial.
    assert!(!record_plugin_transition(
        &mut trace,
        "p1",
        PluginLifecycleNode::Dormant,
        "invoke",
        PluginLifecycleNode::Executing,
        Vec::new(),
        Some("circuit open".to_owned()),
    ));
    assert_eq!(trace.len(), 3);
    let diag = trace.format_diagnostics(10);
    assert!(diag.contains("read:S1"));
    assert!(diag.contains("DENIED(circuit open)"));
    assert!(diag.contains("undeclared G6 edge"));
}

#[test]
fn validate_plugin_manifest_graph_covers_default_and_custom_violations() {
    // Unknown permission.
    let mut bad_perm = base_manifest(&["nope.perm"], &[]);
    assert!(validate_plugin_manifest_graph(&bad_perm).is_err());

    // Default synthesized graph without approval.
    bad_perm.permissions = vec![
        "doc.read".to_owned(),
        "doc.write_tx".to_owned(),
        "storage.kv".to_owned(),
    ];
    let ok_default = validate_plugin_manifest_graph(&bad_perm).unwrap();
    assert_eq!(ok_default.subgraph, SubgraphId::PluginCustom);
    assert_eq!(ok_default.nodes.len(), 2);

    // Default synthesized graph requiring approval with external store.
    let mut approval_manifest = base_manifest(&["net.http", "workspace.read"], &[]);
    approval_manifest.allowed_domains = vec!["api.example.com".to_owned()];
    approval_manifest.secrets = vec!["api_key".to_owned()];
    let approval_graph = validate_plugin_manifest_graph(&approval_manifest).unwrap();
    assert_eq!(approval_graph.nodes.len(), 3);
    assert!(approval_graph.nodes.iter().any(|n| n.is_approval_gate));

    // Custom graph covering node/edge budget errors, slot errors, bad tokens, and S1..S8 permission checks.
    let mut custom = base_manifest(
        &["fs.read_dir", "fs.write_dir", "process.exec"],
        &["status.item"],
    );
    custom.state_graph = Some(PluginStateGraphDecl {
        initial: "idle".to_owned(),
        nodes: vec![
            PluginGraphNodeDecl {
                id: "idle".to_owned(),
                label: "Idle".to_owned(),
                host_slot: "unknown.slot".to_owned(),
                allowed_actions: vec!["go".to_owned()],
                stores: vec![
                    "bad_token".to_owned(),
                    "read:S2".to_owned(),
                    "write:S2".to_owned(),
                    "write:S3".to_owned(),
                    "write:S4".to_owned(),
                    "write:S5".to_owned(),
                    "write:S6".to_owned(),
                    "write:S7".to_owned(),
                    "async:S8".to_owned(),
                    "delete:S1".to_owned(),
                    "read:S5".to_owned(),
                    "read:S1".to_owned(),
                    "write:S1".to_owned(),
                ],
                on_exit: "cleanup".to_owned(),
            },
            PluginGraphNodeDecl {
                id: "approval".to_owned(),
                label: "Approval".to_owned(),
                host_slot: "sidebar.panel".to_owned(),
                allowed_actions: vec!["done".to_owned()],
                stores: Vec::new(),
                on_exit: String::new(),
            },
        ],
        edges: vec![
            PluginGraphEdgeDecl {
                from: "idle".to_owned(),
                action: "go".to_owned(),
                to: "approval".to_owned(),
                guard: String::new(),
                effects: vec!["not:valid".to_owned(), "write:S3".to_owned()],
                requires_approval: true,
            },
            PluginGraphEdgeDecl {
                from: "approval".to_owned(),
                action: "done".to_owned(),
                to: "idle".to_owned(),
                guard: String::new(),
                effects: Vec::new(),
                requires_approval: false,
            },
        ],
    });
    let errs = validate_plugin_manifest_graph(&custom).unwrap_err();
    let msg = errs
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(msg.contains("unknown.slot"));
    assert!(msg.contains("sidebar.panel"));
    assert!(msg.contains("bad_token"));
    assert!(msg.contains("not:valid"));

    // Budget exceeded on nodes and edges.
    let mut big = base_manifest(&[], &[]);
    big.state_graph = Some(PluginStateGraphDecl {
        initial: "n0".to_owned(),
        nodes: (0..=MAX_PLUGIN_GRAPH_NODES)
            .map(|i| PluginGraphNodeDecl {
                id: format!("n{i}"),
                label: format!("N{i}"),
                host_slot: String::new(),
                allowed_actions: vec!["next".to_owned()],
                stores: Vec::new(),
                on_exit: String::new(),
            })
            .collect(),
        edges: (0..=MAX_PLUGIN_GRAPH_EDGES)
            .map(|_i| PluginGraphEdgeDecl {
                from: "n0".to_owned(),
                action: "next".to_owned(),
                to: "n0".to_owned(),
                guard: String::new(),
                effects: Vec::new(),
                requires_approval: false,
            })
            .collect(),
    });
    let budget_errs = validate_plugin_manifest_graph(&big).unwrap_err();
    assert!(budget_errs.len() >= 2);
}

#[test]
fn transition_trace_eviction_telemetry_and_80_20_summary() {
    let mut trace = TransitionTrace::with_capacity(2);
    trace.record(TransitionEntry {
        subgraph: SubgraphId::G1WindowSurface,
        actor: "user".to_owned(),
        from_node: "A".to_owned(),
        action: "hot_one".to_owned(),
        to_node: "B".to_owned(),
        outcome: TransitionOutcome::Allowed,
        effects: Vec::new(),
    });
    trace.record(TransitionEntry {
        subgraph: SubgraphId::G1WindowSurface,
        actor: "user".to_owned(),
        from_node: "B".to_owned(),
        action: "hot_one".to_owned(),
        to_node: "B".to_owned(),
        outcome: TransitionOutcome::Allowed,
        effects: Vec::new(),
    });
    trace.record(TransitionEntry {
        subgraph: SubgraphId::G2OverlayFocus,
        actor: "user".to_owned(),
        from_node: "QuickOpen".to_owned(),
        action: "denied_act".to_owned(),
        to_node: "QuickOpen".to_owned(),
        outcome: TransitionOutcome::Denied("blocked".to_owned()),
        effects: vec![StoreOp::new(StoreAccess::Read, StoreId::S1Rope)],
    });
    assert_eq!(trace.len(), 2);
    assert_eq!(trace.iter().count(), 2);
    assert_eq!(trace.latest().unwrap().action, "denied_act");

    let tel = trace.path_telemetry();
    assert_eq!(tel["hot_one"].hit_count, 2);
    assert_eq!(tel["denied_act"].abandon_count, 1);

    let summary = trace.classify_80_20();
    assert_eq!(summary.hot_paths[0], ("hot_one".to_owned(), 2));
    assert!(!summary.cold_hidden_paths.is_empty() || !summary.cold_prominent_paths.is_empty());

    let formatted = trace.format_diagnostics(1);
    assert!(formatted.contains("denied_act"));
    assert!(formatted.contains("DENIED(blocked)"));
    assert!(formatted.contains("read:S1"));
}

#[test]
fn g2_runtime_covers_tiers_4_through_11_and_trace_arms() {
    let mut trace = TransitionTrace::with_capacity(64);
    let plain_esc = OverlayKeyInput {
        is_escape: true,
        is_plain_escape: true,
        ..OverlayKeyInput::default()
    };
    let mod_key = OverlayKeyInput {
        has_global_mod: true,
        ..OverlayKeyInput::default()
    };

    // Tier 4: MoveToWorkspaceModal nested target picker vs normal Escape.
    let mut s = ActiveOverlaySet::empty();
    s.set(OverlayKind::MoveToWorkspaceModal, true);
    let r1 = resolve_overlay_key(
        s,
        OverlayKeyInput {
            move_ws_choosing_target: true,
            ..plain_esc
        },
    );
    assert_eq!(r1, OverlayKeyResolution::CloseMoveWorkspaceTargetPicker);
    trace_overlay_resolution(&mut trace, s, r1);
    assert_eq!(
        resolve_overlay_key(s, plain_esc),
        OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::MoveToWorkspaceModal,
            restore_focus: true,
        }
    );
    assert_eq!(
        resolve_overlay_key(s, OverlayKeyInput::default()),
        OverlayKeyResolution::DelegateToMountedOverlay {
            owner: OverlayKind::MoveToWorkspaceModal,
        }
    );

    // Tier 5: Document-anchored popovers.
    for kind in [
        OverlayKind::DefinitionPopover,
        OverlayKind::SpellPopover,
        OverlayKind::QuickFixPopover,
        OverlayKind::SlashMenu,
    ] {
        let mut set = ActiveOverlaySet::empty();
        set.set(kind, true);
        let close = resolve_overlay_key(set, plain_esc);
        assert_eq!(
            close,
            OverlayKeyResolution::CloseOverlay {
                kind,
                restore_focus: false,
            }
        );
        trace_overlay_resolution(&mut trace, set, close);
        let deleg = resolve_overlay_key(set, mod_key);
        assert_eq!(
            deleg,
            OverlayKeyResolution::DelegateToMountedOverlay { owner: kind }
        );
        trace_overlay_resolution(&mut trace, set, deleg);
        let pass = resolve_overlay_key(set, OverlayKeyInput::default());
        assert_eq!(pass, OverlayKeyResolution::PassThrough);
        trace_overlay_resolution(&mut trace, set, pass);
    }

    // Tier 6: NotificationCenter.
    let mut notif = ActiveOverlaySet::empty();
    notif.set(OverlayKind::NotificationCenter, true);
    assert_eq!(
        resolve_overlay_key(notif, plain_esc),
        OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::NotificationCenter,
            restore_focus: true,
        }
    );

    // Tier 7: Workspace modals, SyntaxStudioGuard, RichBlockEditor.
    let mut ws = ActiveOverlaySet::empty();
    ws.set(OverlayKind::GitHubDialog, true);
    assert_eq!(
        resolve_overlay_key(ws, plain_esc),
        OverlayKeyResolution::DelegateToMountedOverlay {
            owner: OverlayKind::GitHubDialog,
        }
    );
    let mut guard = ActiveOverlaySet::empty();
    guard.set(OverlayKind::SyntaxStudioGuard, true);
    assert_eq!(
        resolve_overlay_key(guard, plain_esc),
        OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::SyntaxStudioGuard,
            restore_focus: false,
        }
    );
    assert_eq!(
        resolve_overlay_key(guard, OverlayKeyInput::default()),
        OverlayKeyResolution::DelegateToMountedOverlay {
            owner: OverlayKind::SyntaxStudioGuard,
        }
    );
    let mut rich = ActiveOverlaySet::empty();
    rich.set(OverlayKind::RichBlockEditor, true);
    assert_eq!(
        resolve_overlay_key(rich, plain_esc),
        OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::RichBlockEditor,
            restore_focus: true,
        }
    );
    assert_eq!(
        resolve_overlay_key(rich, OverlayKeyInput::default()),
        OverlayKeyResolution::DelegateToMountedOverlay {
            owner: OverlayKind::RichBlockEditor,
        }
    );

    // Tier 8: ExportDrawer nested states.
    let mut exp = ActiveOverlaySet::empty();
    exp.set(OverlayKind::ExportDrawer, true);
    assert_eq!(
        resolve_overlay_key(
            exp,
            OverlayKeyInput {
                export_format_picker_open: true,
                ..plain_esc
            }
        ),
        OverlayKeyResolution::DelegateToMountedOverlay {
            owner: OverlayKind::ExportDrawer,
        }
    );
    let cancel_ow = resolve_overlay_key(
        exp,
        OverlayKeyInput {
            export_pending_overwrite: true,
            ..plain_esc
        },
    );
    assert_eq!(cancel_ow, OverlayKeyResolution::CancelExportOverwrite);
    trace_overlay_resolution(&mut trace, exp, cancel_ow);
    assert_eq!(
        resolve_overlay_key(exp, plain_esc),
        OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::ExportDrawer,
            restore_focus: true,
        }
    );
    assert_eq!(
        resolve_overlay_key(exp, OverlayKeyInput::default()),
        OverlayKeyResolution::DelegateToMountedOverlay {
            owner: OverlayKind::ExportDrawer,
        }
    );

    // Tier 9: QuickOpen / CommandPalette cross-switch and repeat.
    let mut qo = ActiveOverlaySet::empty();
    qo.set(OverlayKind::QuickOpen, true);
    let sw_pal = resolve_overlay_key(
        qo,
        OverlayKeyInput {
            palette_shortcut: OverlayPaletteShortcut::SwitchToPalette,
            ..OverlayKeyInput::default()
        },
    );
    assert_eq!(sw_pal, OverlayKeyResolution::SwitchQuickOpenToPalette);
    trace_overlay_resolution(&mut trace, qo, sw_pal);
    let rep = resolve_overlay_key(
        qo,
        OverlayKeyInput {
            palette_shortcut: OverlayPaletteShortcut::Dismiss,
            key_repeat: true,
            ..OverlayKeyInput::default()
        },
    );
    assert_eq!(
        rep,
        OverlayKeyResolution::ConsumeNoop {
            owner: OverlayKind::QuickOpen,
        }
    );
    trace_overlay_resolution(&mut trace, qo, rep);
    assert_eq!(
        resolve_overlay_key(
            qo,
            OverlayKeyInput {
                palette_shortcut: OverlayPaletteShortcut::Dismiss,
                ..OverlayKeyInput::default()
            }
        ),
        OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::QuickOpen,
            restore_focus: true,
        }
    );
    let mut cp = ActiveOverlaySet::empty();
    cp.set(OverlayKind::CommandPalette, true);
    let sw_qo = resolve_overlay_key(
        cp,
        OverlayKeyInput {
            palette_shortcut: OverlayPaletteShortcut::SwitchToQuickOpen,
            ..OverlayKeyInput::default()
        },
    );
    assert_eq!(sw_qo, OverlayKeyResolution::SwitchPaletteToQuickOpen);
    trace_overlay_resolution(&mut trace, cp, sw_qo);
    assert_eq!(
        resolve_overlay_key(
            cp,
            OverlayKeyInput {
                palette_shortcut: OverlayPaletteShortcut::SwitchToPalette,
                key_repeat: true,
                ..OverlayKeyInput::default()
            }
        ),
        OverlayKeyResolution::ConsumeNoop {
            owner: OverlayKind::CommandPalette,
        }
    );
    assert_eq!(
        resolve_overlay_key(
            cp,
            OverlayKeyInput {
                palette_shortcut: OverlayPaletteShortcut::SwitchToQuickOpen,
                key_repeat: true,
                ..OverlayKeyInput::default()
            }
        ),
        OverlayKeyResolution::ConsumeNoop {
            owner: OverlayKind::CommandPalette,
        }
    );
    assert_eq!(
        resolve_overlay_key(cp, OverlayKeyInput::default()),
        OverlayKeyResolution::DelegateToMountedOverlay {
            owner: OverlayKind::CommandPalette,
        }
    );

    // Tier 10 & 11: FileMenu & FindBar.
    let mut fm = ActiveOverlaySet::empty();
    fm.set(OverlayKind::FileMenu, true);
    assert_eq!(
        resolve_overlay_key(fm, plain_esc),
        OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::FileMenu,
            restore_focus: false,
        }
    );
    let mut fb = ActiveOverlaySet::empty();
    fb.set(OverlayKind::FindBar, true);
    assert_eq!(
        resolve_overlay_key(fb, plain_esc),
        OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::FindBar,
            restore_focus: true,
        }
    );
    assert_eq!(
        resolve_overlay_key(
            fb,
            OverlayKeyInput {
                text_focused: true,
                ..plain_esc
            }
        ),
        OverlayKeyResolution::PassThrough
    );
    assert!(!trace.is_empty());
}
