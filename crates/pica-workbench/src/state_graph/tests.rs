#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;

use pica_settings::{
    ExternalPluginManifest, PluginGraphEdgeDecl, PluginGraphNodeDecl, PluginStateGraphDecl,
};

use super::catalog::{all_host_subgraphs, g1_window_surface_spec, g2_overlay_focus_spec};
use super::g2_runtime::{
    ActiveOverlaySet, HostWriteContext, OverlayKeyInput, OverlayKeyResolution, OverlayKind,
    OverlayPaletteShortcut, check_doc_write_allowed, resolve_overlay_key, trace_overlay_resolution,
};
use super::plugin_graph::{
    PluginLifecycleNode, record_plugin_transition, validate_plugin_manifest_graph,
};
use super::{
    EdgeSpec, GraphSpec, GraphViolation, NodeSpec, StoreAccess, StoreId, StoreOp, SubgraphId,
    TransitionOutcome, TransitionTrace, compute_sccs, render_mermaid, verify_graph,
};

#[test]
fn all_six_host_subgraphs_are_strongly_connected_and_valid() {
    let graphs = all_host_subgraphs();
    assert_eq!(graphs.len(), 6);
    for spec in &graphs {
        let summary = verify_graph(spec).unwrap_or_else(|errs| {
            panic!(
                "host subgraph {} ({}) failed verification:\n{}",
                spec.subgraph.code(),
                spec.title,
                errs.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        });
        assert_eq!(
            summary.scc_count,
            1,
            "{} must form ONE strongly connected component",
            spec.subgraph.code()
        );
        assert!(summary.node_count >= 5);
        assert!(summary.edge_count >= summary.node_count);
    }
}

#[test]
fn tarjan_scc_rejects_dead_end_sink_and_unreachable_island() {
    let broken = GraphSpec {
        subgraph: SubgraphId::PluginCustom,
        title: "Broken".to_owned(),
        initial_node: "A".to_owned(),
        nodes: vec![
            NodeSpec {
                id: "A".to_owned(),
                label: "Idle".to_owned(),
                user_visible_state: "Idle".to_owned(),
                allowed_actions: vec!["go".to_owned()],
                allowed_stores: Vec::new(),
                forbidden_stores: Vec::new(),
                on_exit: String::new(),
                blocks_doc_writes: false,
                is_approval_gate: false,
            },
            NodeSpec {
                id: "B".to_owned(),
                label: "StuckPending".to_owned(),
                user_visible_state: "Stuck".to_owned(),
                allowed_actions: Vec::new(),
                allowed_stores: Vec::new(),
                forbidden_stores: Vec::new(),
                on_exit: String::new(),
                blocks_doc_writes: false,
                is_approval_gate: false,
            },
            NodeSpec {
                id: "C".to_owned(),
                label: "Island".to_owned(),
                user_visible_state: "Unreachable".to_owned(),
                allowed_actions: vec!["spin".to_owned()],
                allowed_stores: Vec::new(),
                forbidden_stores: Vec::new(),
                on_exit: String::new(),
                blocks_doc_writes: false,
                is_approval_gate: false,
            },
        ],
        edges: vec![
            EdgeSpec {
                from: "A".to_owned(),
                action: "go".to_owned(),
                guard: String::new(),
                to: "B".to_owned(),
                store_effects: Vec::new(),
                requires_approval: false,
            },
            EdgeSpec {
                from: "C".to_owned(),
                action: "spin".to_owned(),
                guard: String::new(),
                to: "C".to_owned(),
                store_effects: Vec::new(),
                requires_approval: false,
            },
        ],
    };
    let sccs = compute_sccs(&broken);
    assert_eq!(sccs.len(), 3);
    let errs = verify_graph(&broken).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| matches!(e, GraphViolation::NotStronglyConnected { scc_count: 3, .. }))
    );
}

#[test]
fn verifier_catches_blocking_node_doc_write_and_unlisted_action() {
    let mut g1 = g1_window_surface_spec();
    // Inject illegal write:S1 on ReadOnly node and unlisted action.
    g1.edges.push(EdgeSpec {
        from: "WorkspaceDocReadOnly".to_owned(),
        action: "sneaky_edit".to_owned(),
        guard: String::new(),
        to: "WorkspaceDocReadOnly".to_owned(),
        store_effects: vec![StoreOp::new(StoreAccess::Write, StoreId::S1Rope)],
        requires_approval: false,
    });
    let errs = verify_graph(&g1).unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        GraphViolation::UnlistedAction { node, action }
        if node == "WorkspaceDocReadOnly" && action == "sneaky_edit"
    )));
    assert!(errs.iter().any(|e| matches!(
        e,
        GraphViolation::ForbiddenStoreEffect { node, op, .. }
        if node == "WorkspaceDocReadOnly" && *op == StoreOp::new(StoreAccess::Write, StoreId::S1Rope)
    )));
}

#[test]
fn g2_runtime_enforces_z_order_blocking_and_nested_esc() {
    let mut set = ActiveOverlaySet::empty();
    assert!(!set.blocks_editor_input());
    assert_eq!(set.active_g2_node(), "BaseSurface");

    // Non-blocking Find bar does not block editor input, closes on plain Esc when !text_focused.
    set.set(OverlayKind::FindBar, true);
    assert!(!set.blocks_editor_input());
    assert_eq!(
        resolve_overlay_key(
            set,
            OverlayKeyInput {
                is_escape: true,
                is_plain_escape: true,
                text_focused: false,
                ..Default::default()
            }
        ),
        OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::FindBar,
            restore_focus: true,
        }
    );

    // Export drawer blocks editor input and unwinds Format dropdown -> Overwrite -> Drawer.
    set.set(OverlayKind::ExportDrawer, true);
    assert!(set.blocks_editor_input());
    assert_eq!(
        resolve_overlay_key(
            set,
            OverlayKeyInput {
                is_escape: true,
                is_plain_escape: true,
                export_format_picker_open: true,
                export_pending_overwrite: true,
                ..Default::default()
            }
        ),
        OverlayKeyResolution::DelegateToMountedOverlay {
            owner: OverlayKind::ExportDrawer,
        }
    );
    assert_eq!(
        resolve_overlay_key(
            set,
            OverlayKeyInput {
                is_escape: true,
                is_plain_escape: true,
                export_pending_overwrite: true,
                ..Default::default()
            }
        ),
        OverlayKeyResolution::CancelExportOverwrite
    );
    assert_eq!(
        resolve_overlay_key(
            set,
            OverlayKeyInput {
                is_escape: true,
                is_plain_escape: true,
                ..Default::default()
            }
        ),
        OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::ExportDrawer,
            restore_focus: true,
        }
    );

    // Higher z-order TabOverflow wins over ExportDrawer on Esc without closing ExportDrawer.
    set.set(OverlayKind::TabOverflow, true);
    let mut trace = TransitionTrace::default();
    let res = resolve_overlay_key(
        set,
        OverlayKeyInput {
            is_escape: true,
            is_plain_escape: true,
            ..Default::default()
        },
    );
    assert_eq!(
        res,
        OverlayKeyResolution::CloseOverlay {
            kind: OverlayKind::TabOverflow,
            restore_focus: false,
        }
    );
    trace_overlay_resolution(&mut trace, set, res);
    assert_eq!(trace.len(), 1);
    let latest = trace.latest().unwrap();
    assert_eq!(latest.from_node, "TabMenu");
    assert_eq!(latest.to_node, "ExportDrawer");
    assert_eq!(latest.outcome, TransitionOutcome::Allowed);

    // QuickOpen <-> CommandPalette cross-switch.
    let mut pal = ActiveOverlaySet::empty();
    pal.set(OverlayKind::QuickOpen, true);
    assert_eq!(
        resolve_overlay_key(
            pal,
            OverlayKeyInput {
                palette_shortcut: OverlayPaletteShortcut::SwitchToPalette,
                ..Default::default()
            }
        ),
        OverlayKeyResolution::SwitchQuickOpenToPalette
    );
    assert_eq!(
        resolve_overlay_key(
            pal,
            OverlayKeyInput {
                key_repeat: true,
                palette_shortcut: OverlayPaletteShortcut::Dismiss,
                ..Default::default()
            }
        ),
        OverlayKeyResolution::ConsumeNoop {
            owner: OverlayKind::QuickOpen,
        }
    );
}

#[test]
fn host_write_gate_blocks_readonly_non_doc_and_modals_with_trace() {
    let mut trace = TransitionTrace::default();

    let readonly_err = check_doc_write_allowed(
        HostWriteContext {
            surface_is_document: true,
            projection_read_only: true,
            overlays: ActiveOverlaySet::empty(),
        },
        "plugin:demo.writer",
        "commit_tx",
        Some(&mut trace),
    )
    .unwrap_err();
    assert!(readonly_err.contains("read-only"));

    let mut modal_set = ActiveOverlaySet::empty();
    modal_set.set(OverlayKind::UnsavedPrompt, true);
    let modal_err = check_doc_write_allowed(
        HostWriteContext {
            surface_is_document: true,
            projection_read_only: false,
            overlays: modal_set,
        },
        "user",
        "insert_text",
        Some(&mut trace),
    )
    .unwrap_err();
    assert!(modal_err.contains("blocking overlay"));

    assert!(
        check_doc_write_allowed(
            HostWriteContext {
                surface_is_document: true,
                projection_read_only: false,
                overlays: ActiveOverlaySet::empty(),
            },
            "plugin:demo.writer",
            "commit_tx",
            Some(&mut trace),
        )
        .is_ok()
    );
    let non_doc_err = check_doc_write_allowed(
        HostWriteContext {
            surface_is_document: false,
            projection_read_only: false,
            overlays: ActiveOverlaySet::empty(),
        },
        "plugin:demo.writer",
        "commit_tx",
        Some(&mut trace),
    )
    .unwrap_err();
    assert!(non_doc_err.contains("not a document"));

    assert_eq!(trace.len(), 4);
    let diag = trace.format_diagnostics(10);
    assert!(diag.contains("DENIED(active surface is not a document)"));
    assert!(diag.contains("DENIED(document is in read-only mode)"));
    assert!(diag.contains("DENIED(blocking overlay active)"));
    assert!(diag.contains("write:S1"));
}

#[test]
fn plugin_graph_validator_enforces_scc_permissions_and_approval_gate() {
    fn base_manifest(perms: &[&str], slots: &[&str]) -> ExternalPluginManifest {
        ExternalPluginManifest {
            id: "test.plugin.graph".to_owned(),
            name: "Test Graph Plugin".to_owned(),
            version: "1.0.0".to_owned(),
            description: String::new(),
            layer: 1,
            backend: "psychoscript".to_owned(),
            entry: "init.js".to_owned(),
            bytecode: None,
            panel_title: None,
            permissions: perms.iter().map(|s| (*s).to_owned()).collect(),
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

    // 1. Rejects undeclared Write(S1) when plugin only has doc.read.
    let mut bad_perm = base_manifest(&["doc.read"], &["command.palette"]);
    bad_perm.state_graph = Some(PluginStateGraphDecl {
        initial: "idle".to_owned(),
        nodes: vec![PluginGraphNodeDecl {
            id: "idle".to_owned(),
            label: "Idle".to_owned(),
            host_slot: "command.palette".to_owned(),
            allowed_actions: vec!["mutate".to_owned()],
            stores: vec!["write:S1".to_owned()],
            on_exit: String::new(),
        }],
        edges: vec![PluginGraphEdgeDecl {
            from: "idle".to_owned(),
            action: "mutate".to_owned(),
            to: "idle".to_owned(),
            guard: String::new(),
            effects: vec!["write:S1".to_owned()],
            requires_approval: false,
        }],
    });
    let errs = validate_plugin_manifest_graph(&bad_perm).unwrap_err();
    assert!(errs.iter().any(|e| matches!(
        e,
        GraphViolation::PluginContractMismatch(msg) if msg.contains("write:S1")
    )));

    // 2. Rejects high-risk async:S8 without requires_approval or approval node.
    let mut bad_s8 = base_manifest(&["net.http"], &["command.palette"]);
    bad_s8.state_graph = Some(PluginStateGraphDecl {
        initial: "idle".to_owned(),
        nodes: vec![PluginGraphNodeDecl {
            id: "idle".to_owned(),
            label: "Idle".to_owned(),
            host_slot: "command.palette".to_owned(),
            allowed_actions: vec!["fetch".to_owned()],
            stores: vec!["async:S8".to_owned()],
            on_exit: String::new(),
        }],
        edges: vec![PluginGraphEdgeDecl {
            from: "idle".to_owned(),
            action: "fetch".to_owned(),
            to: "idle".to_owned(),
            guard: String::new(),
            effects: vec!["async:S8".to_owned()],
            requires_approval: false,
        }],
    });
    let s8_errs = validate_plugin_manifest_graph(&bad_s8).unwrap_err();
    assert!(
        s8_errs
            .iter()
            .any(|e| matches!(e, GraphViolation::UnapprovedHighRiskEdge { .. }))
    );

    // 3. Rejects non-SCC dead-end plugin graph.
    let mut bad_scc = base_manifest(&["doc.read"], &["sidebar.panel"]);
    bad_scc.state_graph = Some(PluginStateGraphDecl {
        initial: "dormant".to_owned(),
        nodes: vec![
            PluginGraphNodeDecl {
                id: "dormant".to_owned(),
                label: "Dormant".to_owned(),
                host_slot: "sidebar.panel".to_owned(),
                allowed_actions: vec!["open".to_owned()],
                stores: Vec::new(),
                on_exit: String::new(),
            },
            PluginGraphNodeDecl {
                id: "stuck".to_owned(),
                label: "Stuck".to_owned(),
                host_slot: "sidebar.panel".to_owned(),
                allowed_actions: Vec::new(),
                stores: vec!["read:S1".to_owned()],
                on_exit: String::new(),
            },
        ],
        edges: vec![PluginGraphEdgeDecl {
            from: "dormant".to_owned(),
            action: "open".to_owned(),
            to: "stuck".to_owned(),
            guard: String::new(),
            effects: Vec::new(),
            requires_approval: false,
        }],
    });
    let scc_errs = validate_plugin_manifest_graph(&bad_scc).unwrap_err();
    assert!(
        scc_errs
            .iter()
            .any(|e| matches!(e, GraphViolation::NotStronglyConnected { .. }))
    );

    // 4. Records G6 lifecycle transitions cleanly and flags undeclared edges.
    let mut trace = TransitionTrace::default();
    assert!(record_plugin_transition(
        &mut trace,
        "demo.plugin",
        PluginLifecycleNode::Dormant,
        "wake_low_risk",
        PluginLifecycleNode::AwakeIdle,
        Vec::new(),
        None,
    ));
    assert!(!record_plugin_transition(
        &mut trace,
        "demo.plugin",
        PluginLifecycleNode::Disabled,
        "invoke_command",
        PluginLifecycleNode::Executing,
        Vec::new(),
        None,
    ));
    assert!(matches!(
        trace.latest().unwrap().outcome,
        TransitionOutcome::Denied(_)
    ));
}

#[test]
fn real_example_plugins_pass_scc_and_contract_graph_validation() {
    let examples_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins");
    for name in ["doc-insights-panel", "heading-normalizer"] {
        let toml_path = examples_dir.join(name).join("plugin.toml");
        let raw = std::fs::read_to_string(&toml_path).unwrap();
        let manifest = ExternalPluginManifest::parse_toml(&raw).unwrap();
        assert!(
            manifest.state_graph.is_some(),
            "{name}/plugin.toml must declare [state_graph]"
        );
        let graph = validate_plugin_manifest_graph(&manifest).unwrap_or_else(|errs| {
            panic!("example plugin {name} failed state_graph validation: {errs:?}")
        });
        assert_eq!(compute_sccs(&graph).len(), 1);
    }
}

#[test]
fn g2_runtime_and_spec_share_valid_mermaid_output() {
    let g2 = g2_overlay_focus_spec();
    let mermaid = render_mermaid(&g2);
    assert!(mermaid.starts_with("flowchart TD\n"));
    for kind in OverlayKind::ALL_BY_Z_DESC {
        let node_id = kind.g2_node_id();
        assert!(
            g2.nodes.iter().any(|n| n.id == node_id),
            "OverlayKind::{kind:?} maps to undeclared G2 node '{node_id}'"
        );
    }
}

#[test]
fn design_doc_mermaid_diagrams_have_zero_drift() {
    let doc_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/state-graph-design.zh-CN.md");
    let raw_doc = std::fs::read_to_string(&doc_path)
        .unwrap_or_else(|e| panic!("failed reading {}: {e}", doc_path.display()));
    let mut doc = raw_doc.replace("\r\n", "\n");
    let update = std::env::var_os("PICA_UPDATE_STATE_GRAPH_DOC").is_some();

    let mut updated = false;
    for spec in all_host_subgraphs() {
        let code = spec.subgraph.code();
        let begin_marker = format!("<!-- BEGIN GENERATED: {code} -->");
        let end_marker = format!("<!-- END GENERATED: {code} -->");
        let start = doc
            .find(&begin_marker)
            .unwrap_or_else(|| panic!("missing marker '{begin_marker}' in design doc"));
        let content_start = start + begin_marker.len();
        let end = doc[content_start..]
            .find(&end_marker)
            .map(|rel| content_start + rel)
            .unwrap_or_else(|| panic!("missing marker '{end_marker}' in design doc"));

        let expected = format!("\n```mermaid\n{}```\n", render_mermaid(&spec));
        let actual = &doc[content_start..end];
        if actual != expected {
            if update {
                doc.replace_range(content_start..end, &expected);
                updated = true;
            } else {
                panic!(
                    "Mermaid diagram drift detected for {code} in docs/state-graph-design.zh-CN.md.\n\
                     Run `PICA_UPDATE_STATE_GRAPH_DOC=1 cargo test --locked -p pica-workbench \
                     design_doc_mermaid_diagrams_have_zero_drift` to regenerate."
                );
            }
        }
    }
    if update && updated {
        std::fs::write(&doc_path, doc).unwrap();
    }
}
