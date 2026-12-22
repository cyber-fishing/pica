//! Comprehensive Model-Based Full UI Audit Suite & Planted-Bug Self-Verification.
//!
//! Combines the highest-leverage headless UI testing patterns:
//! 1. **Deterministic Action × Breakpoint × Theme × Locale Matrix**: exercises every
//!    primary stage, chrome rail, inspector tab, modal, popover, split pane, rich
//!    Mermaid/Math preview dock, and unified Agent review flow across narrow (`640×720`),
//!    medium (`960×740`), and wide (`1360×840`) viewports, Dark/Light themes, and ZH/EN.
//! 2. **Overlay Layer Collision Matrix**: verifies single-authority `ui_layers` arbitration
//!    enforces `<= 1` blocking modal, `<= 1` popover, and `0` popovers beneath any modal
//!    in both state AND live Rune element trees.
//! 3. **Model-Based Stateful UI Explorer + Delta-Debugging Shrinker**: drives multi-seed
//!    random/coverage-guided sequences of 34 real UI transitions, asserting `audit_runtime`
//!    (geometry + E1–E4 ergonomics + H1–H6 hierarchy + `PaintKeep` + `live_only`),
//!    shadow-model layer consistency, and H5 Escape unwind on every step; any failure
//!    automatically shrinks via `shrink_minimal` to a minimal reproducer.
//! 4. **Planted-Bug / Mutation Self-Verification (Darkline `tear` pattern)**: 5 tests
//!    deliberately injecting broken layouts/hierarchies to prove the oracle catches real
//!    defects rather than silently passing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use pica_editor::ProjectionPolicy;
use pica_settings::{Language, ThemeSetting};
use pica_workbench::state_graph::harness::{DeterministicRng, shrink_minimal};
use rune::{ElementInfo, Key};

use crate::commands::CommandEffect;
use crate::layout_audit::hierarchy::{active_overlay_roots, assert_escape_peels_to_base};
use crate::layout_audit::{audit_elements, audit_runtime, settle_math_and_layout};
use crate::state::{MAIN_WINDOW_KEY, RightInspectorTab, WindowHost as _};
use crate::status_chrome::StatusAction;
use crate::test_support::{FRAME_DT, MINIMAL_PNG_BYTES, TestRuntime, TestWorkbench};
use crate::ui_layers::{resolve_active_modal, resolve_active_popover};
use crate::workbench_host::{
    SidebarTab, dispatch_command_effect, dispatch_status_action, inline_review_navigate,
    open_location_siblings_popover, select_sidebar_tab,
};

const AUDIT_GUIDE_MD: &str = "\
# Pica UI Architecture Guide

This document exercises prose, **bold emphasis**, `inline_code()`, and inline math $E = mc^2$.

## Mermaid Workflow

```mermaid
flowchart TD
    A[\"Draft Note\"] --> B[\"Agent CoW Edit\"]
    B --> C[\"Unified Review\"]
    C --> D[\"Saved\"]
```

## Equations & Metrics

$$
\\nabla \\cdot \\mathbf{E} = \\frac{\\rho}{\\varepsilon_0}
$$

| Layer | Rule | Owner |
| :--- | :--- | :--- |
| Primary Stage | Single active view | `ActiveSurface` |
| Modal Layer | At most one modal | `ActiveModalLayer` |
| Popover Layer | Suppressed under modal | `ActivePopoverLayer` |

## Code Sample

```rust
fn verify_ui_layer(modals: usize, popovers: usize) -> bool {
    modals <= 1 && (modals == 0 || popovers == 0) && popovers <= 1
}
```

Closing paragraph for review and scrolling verification.
";

const AUDIT_DESIGN_MD: &str = "\
# Design Notes

Secondary document for multi-tab switching, split panes, and sibling popovers.

- [x] Single unified review bar
- [ ] Zero overlapping toolbar controls
";

const AUDIT_DRAFT_MD: &str = "\
# Scratch Draft

Third open document used to exercise tab overflow and Quick Open filtering.
";

/// Exhaustive UI action space driven by the model-based explorer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum UiAuditOp {
    // Projections
    SwitchLive,
    SwitchRaw,
    SwitchReading,
    // Chrome rails & inspector
    ToggleSidebar,
    OpenSearchSidebar,
    ToggleInspector,
    InspectorActionsTab,
    InspectorOutlineTab,
    InspectorCommentsTab,
    ToggleFindBar,
    // Primary surfaces
    OpenSettings,
    OpenSyntaxStudio,
    OpenFolderBrowser,
    OpenProblems,
    OpenArtifacts,
    OpenTasks,
    ReturnToDocument,
    // Modals & popovers
    OpenCommandPalette,
    OpenQuickOpen,
    OpenExportDrawer,
    OpenGlossaryBrowser,
    OpenLocalHistory,
    OpenTabOverflow,
    OpenLocationSiblings,
    OpenProjectionMenu,
    OpenNotifications,
    // Split panes & rich block preview docks
    ToggleSplitPane,
    EnterMermaidBlock,
    EnterMathBlock,
    EnterCodeBlock,
    EnterProseBlock,
    // Unified in-editor Agent review
    InjectAgentInlineEdit,
    InjectAgentProposal,
    ReviewJumpNext,
    // Responsive breakpoints & appearance
    ResizeNarrow,
    ResizeMedium,
    ResizeWide,
    ToggleTheme,
    ToggleLocale,
    // Unwind
    PressEscape,
    PeelAllOverlays,
}

impl UiAuditOp {
    const ALL: &'static [Self] = &[
        Self::SwitchLive,
        Self::SwitchRaw,
        Self::SwitchReading,
        Self::ToggleSidebar,
        Self::OpenSearchSidebar,
        Self::ToggleInspector,
        Self::InspectorActionsTab,
        Self::InspectorOutlineTab,
        Self::InspectorCommentsTab,
        Self::ToggleFindBar,
        Self::OpenSettings,
        Self::OpenSyntaxStudio,
        Self::OpenFolderBrowser,
        Self::OpenProblems,
        Self::OpenArtifacts,
        Self::OpenTasks,
        Self::ReturnToDocument,
        Self::OpenCommandPalette,
        Self::OpenQuickOpen,
        Self::OpenExportDrawer,
        Self::OpenGlossaryBrowser,
        Self::OpenLocalHistory,
        Self::OpenTabOverflow,
        Self::OpenLocationSiblings,
        Self::OpenProjectionMenu,
        Self::OpenNotifications,
        Self::ToggleSplitPane,
        Self::EnterMermaidBlock,
        Self::EnterMathBlock,
        Self::EnterCodeBlock,
        Self::EnterProseBlock,
        Self::InjectAgentInlineEdit,
        Self::InjectAgentProposal,
        Self::ReviewJumpNext,
        Self::ResizeNarrow,
        Self::ResizeMedium,
        Self::ResizeWide,
        Self::ToggleTheme,
        Self::ToggleLocale,
        Self::PressEscape,
        Self::PeelAllOverlays,
    ];
}

struct FullUiHarness {
    rt: TestRuntime,
    dark: bool,
    zh: bool,
    agent_edit_seq: usize,
    seen_ops: BTreeSet<UiAuditOp>,
    seen_surfaces: BTreeSet<String>,
    seen_modals: BTreeSet<String>,
    seen_popovers: BTreeSet<String>,
    seen_viewports: BTreeSet<(u32, u32)>,
}

impl FullUiHarness {
    fn boot(size: (f32, f32), dark: bool, zh: bool) -> Self {
        let mut rt = TestWorkbench::new()
            .with_files(&[
                ("guide.md", AUDIT_GUIDE_MD),
                ("notes/design.md", AUDIT_DESIGN_MD),
                ("notes/draft.md", AUDIT_DRAFT_MD),
            ])
            .with_binary_files(&[("images/diagram.png", MINIMAL_PNG_BYTES)])
            .enable_all_plugins()
            .open_markdown("guide.md")
            .open_markdown("notes/design.md")
            .open_markdown("notes/draft.md")
            .live()
            .boot_strict(size, dark);

        // Return focus to guide.md as primary doc while keeping 3 tabs open.
        rt.update(|s, tx| {
            let lang = if zh {
                Language::SimplifiedChinese
            } else {
                Language::English
            };
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            w.settings_panel.set_language(lang);
            w.settings_panel.set_theme(if dark {
                ThemeSetting::Dark
            } else {
                ThemeSetting::Light
            });
            let _ = w.settings_panel.save();
            s.app.locale.apply(lang);
            // Seed a persistent notice so ToggleNotificationCenter opens a real popover.
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            w.sub.notifications.show_notice("Audit notice ready");
            let _ = crate::workbench_host::open_workspace_path_interactive(
                s,
                MAIN_WINDOW_KEY,
                "guide.md",
                false,
                tx,
            );
        });
        settle_math_and_layout(&mut rt);

        Self {
            rt,
            dark,
            zh,
            agent_edit_seq: 0,
            seen_ops: BTreeSet::new(),
            seen_surfaces: BTreeSet::new(),
            seen_modals: BTreeSet::new(),
            seen_popovers: BTreeSet::new(),
            seen_viewports: BTreeSet::new(),
        }
    }

    fn set_viewport(&mut self, w: f32, h: f32) {
        self.rt.set_viewport((w, h), 1.0);
        self.rt.settle();
        self.rt.frame(FRAME_DT);
        self.seen_viewports.insert((w as u32, h as u32));
    }

    fn set_appearance(&mut self, dark: bool, zh: bool) {
        self.dark = dark;
        self.zh = zh;
        let lang = if zh {
            Language::SimplifiedChinese
        } else {
            Language::English
        };
        let theme = if dark {
            ThemeSetting::Dark
        } else {
            ThemeSetting::Light
        };
        self.rt.update(|s, _| {
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            w.settings_panel.set_theme(theme);
            w.settings_panel.set_language(lang);
            let _ = w.settings_panel.save();
            s.app.locale.apply(lang);
        });
        self.rt.settle();
        self.rt.frame(FRAME_DT);
    }

    fn return_to_guide(&mut self) {
        self.rt.update(|s, tx| {
            let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
            w.dismiss_competing_transient_modals(None);
            w.settings_panel.set_open(false);
            w.syntax_studio.open = false;
            w.syntax_studio.pending_guard = None;
            let _ = crate::workbench_host::open_workspace_path_interactive(
                s,
                MAIN_WINDOW_KEY,
                "guide.md",
                false,
                tx,
            );
        });
        self.rt.settle();
        self.rt.frame(FRAME_DT);
    }

    fn apply_op(&mut self, op: UiAuditOp) {
        self.seen_ops.insert(op);
        match op {
            UiAuditOp::SwitchLive => {
                self.return_to_guide();
                self.rt.set_projection(ProjectionPolicy::LiveWysiwyg);
            }
            UiAuditOp::SwitchRaw => {
                self.return_to_guide();
                self.rt.set_projection(ProjectionPolicy::RawSource);
            }
            UiAuditOp::SwitchReading => {
                self.return_to_guide();
                self.rt.set_projection(ProjectionPolicy::Reading);
            }
            UiAuditOp::ToggleSidebar => {
                self.rt.update(|s, tx| {
                    dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::ToggleSidebar, tx);
                });
            }
            UiAuditOp::OpenSearchSidebar => {
                self.rt.update(|s, tx| {
                    select_sidebar_tab(s, MAIN_WINDOW_KEY, SidebarTab::Search, tx);
                });
            }
            UiAuditOp::ToggleInspector => {
                self.rt.update(|s, _| {
                    let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                    w.outline_inspector_open = !w.outline_inspector_open;
                });
            }
            UiAuditOp::InspectorActionsTab => {
                self.rt.update(|s, _| {
                    let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                    w.outline_inspector_open = true;
                    w.right_inspector_tab = RightInspectorTab::Actions;
                });
            }
            UiAuditOp::InspectorOutlineTab => {
                self.rt.update(|s, _| {
                    let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                    w.outline_inspector_open = true;
                    w.right_inspector_tab = RightInspectorTab::Outline;
                });
            }
            UiAuditOp::InspectorCommentsTab => {
                self.rt.update(|s, _| {
                    let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                    w.outline_inspector_open = true;
                    w.right_inspector_tab = RightInspectorTab::Comments;
                });
            }
            UiAuditOp::ToggleFindBar => {
                if self.rt.main_win().find.is_open() {
                    self.rt.update(|s, _| {
                        let _ = s.route(MAIN_WINDOW_KEY, |v| v.close_find());
                    });
                } else {
                    self.return_to_guide();
                    self.rt.update(|s, tx| {
                        dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::Find, tx);
                    });
                }
            }
            UiAuditOp::OpenSettings => {
                self.rt.update(|s, tx| {
                    dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::Settings, tx);
                });
            }
            UiAuditOp::OpenSyntaxStudio => {
                self.rt.update(|s, tx| {
                    dispatch_command_effect(
                        s,
                        MAIN_WINDOW_KEY,
                        CommandEffect::OpenSyntaxStudio,
                        tx,
                    );
                });
            }
            UiAuditOp::OpenFolderBrowser => {
                self.rt.update(|s, tx| {
                    dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::OpenFolders, tx);
                });
            }
            UiAuditOp::OpenProblems => {
                self.rt.update(|s, tx| {
                    dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::OpenProblems, tx);
                });
            }
            UiAuditOp::OpenArtifacts => {
                self.rt.update(|s, tx| {
                    dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::OpenArtifacts, tx);
                });
            }
            UiAuditOp::OpenTasks => {
                self.rt.update(|s, tx| {
                    dispatch_status_action(s, MAIN_WINDOW_KEY, StatusAction::ToggleTaskCenter, tx);
                });
            }
            UiAuditOp::ReturnToDocument => {
                self.return_to_guide();
            }
            UiAuditOp::OpenCommandPalette => {
                self.rt.update(|s, tx| {
                    crate::window::shortcuts::open_command_palette(s, MAIN_WINDOW_KEY, tx);
                });
            }
            UiAuditOp::OpenQuickOpen => {
                self.rt.update(|s, tx| {
                    dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::QuickOpen, tx);
                });
            }
            UiAuditOp::OpenExportDrawer => {
                self.rt.update(|s, tx| {
                    dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::ExportDocument, tx);
                });
            }
            UiAuditOp::OpenGlossaryBrowser => {
                self.rt.update(|s, tx| {
                    dispatch_command_effect(
                        s,
                        MAIN_WINDOW_KEY,
                        CommandEffect::OpenGlossaryBrowser,
                        tx,
                    );
                });
            }
            UiAuditOp::OpenLocalHistory => {
                self.return_to_guide();
                self.rt.update(|s, tx| {
                    dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::LocalHistory, tx);
                });
            }
            UiAuditOp::OpenTabOverflow => {
                self.rt.update(|s, _| {
                    let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                    let slot = w.sub.dock.active_pane;
                    w.dismiss_all_popovers();
                    w.sub.tab_overflow_open = Some(slot);
                });
            }
            UiAuditOp::OpenLocationSiblings => {
                self.return_to_guide();
                self.rt.update(|s, _| {
                    open_location_siblings_popover(s, MAIN_WINDOW_KEY, "", None);
                });
            }
            UiAuditOp::OpenProjectionMenu => {
                self.return_to_guide();
                self.rt.update(|s, _| {
                    let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                    if let Some(doc_id) = w.active_document_id() {
                        w.dismiss_all_popovers();
                        w.sub.projection_menu = Some((doc_id, None));
                    }
                });
            }
            UiAuditOp::OpenNotifications => {
                self.rt.update(|s, tx| {
                    dispatch_command_effect(
                        s,
                        MAIN_WINDOW_KEY,
                        CommandEffect::ToggleNotifications,
                        tx,
                    );
                });
            }
            UiAuditOp::ToggleSplitPane => {
                self.return_to_guide();
                if self.rt.main_win().sub.dock.pane_count() > 1 {
                    self.rt.update(|s, tx| {
                        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                        let second = w.sub.dock.pane_order().last().copied();
                        if let Some(slot) = second
                            && w.sub.dock.pane_count() > 1
                        {
                            let tabs: Vec<_> = w
                                .sub
                                .dock
                                .panes
                                .get(&slot)
                                .map(|p| p.all_tabs())
                                .unwrap_or_default();
                            for tab in tabs {
                                crate::workbench_host::close_pane_tab_guarded(
                                    s,
                                    MAIN_WINDOW_KEY,
                                    slot,
                                    &tab,
                                    tx,
                                );
                            }
                        }
                    });
                } else {
                    self.rt.update(|s, tx| {
                        dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::SplitRight, tx);
                    });
                }
            }
            UiAuditOp::EnterMermaidBlock => {
                self.return_to_guide();
                self.rt.set_projection(ProjectionPolicy::LiveWysiwyg);
                if self.rt.active_text().contains("flowchart TD") {
                    self.rt.place_caret_at("flowchart TD");
                }
            }
            UiAuditOp::EnterMathBlock => {
                self.return_to_guide();
                self.rt.set_projection(ProjectionPolicy::LiveWysiwyg);
                if self.rt.active_text().contains("\\varepsilon_0") {
                    self.rt.place_caret_at("\\varepsilon_0");
                }
            }
            UiAuditOp::EnterCodeBlock => {
                self.return_to_guide();
                self.rt.set_projection(ProjectionPolicy::LiveWysiwyg);
                if self.rt.active_text().contains("verify_ui_layer") {
                    self.rt.place_caret_at("verify_ui_layer");
                }
            }
            UiAuditOp::EnterProseBlock => {
                self.return_to_guide();
                self.rt.set_projection(ProjectionPolicy::LiveWysiwyg);
                self.rt.place_caret(2);
            }
            UiAuditOp::InjectAgentInlineEdit => {
                self.return_to_guide();
                self.agent_edit_seq += 1;
                let marker = format!("verification [rev-{}].", self.agent_edit_seq);
                let needle = if self.rt.active_text().contains("verification.") {
                    "verification.".to_owned()
                } else {
                    format!(
                        "verification [rev-{}].",
                        self.agent_edit_seq.saturating_sub(1)
                    )
                };
                if self.rt.active_text().contains(&needle) {
                    self.rt
                        .apply_mcp_inline_edits("AuditAgent", &[("guide.md", &needle, &marker)]);
                }
            }
            UiAuditOp::InjectAgentProposal => {
                self.return_to_guide();
                self.rt.update(|s, tx| {
                    let read = s
                        .workspace
                        .mcp_mut()
                        .execute_command(
                            "ProposalAgent",
                            "doc_read",
                            serde_json::json!({ "path": "notes/design.md" }),
                            None,
                        )
                        .unwrap();
                    let rev = read["revision"].as_u64().unwrap();
                    let text = read["text"].as_str().unwrap();
                    if let Some(pos) = text.find("Zero overlapping toolbar controls") {
                        let _ = s.workspace.mcp_mut().execute_command(
                            "ProposalAgent",
                            "doc_apply_edits",
                            serde_json::json!({
                                "path": "notes/design.md",
                                "expected_revision": rev,
                                "edits": [{
                                    "range": {"start": pos, "end": pos + "Zero overlapping toolbar controls".len()},
                                    "replacement": "Verified zero overlapping toolbar controls"
                                }]
                            }),
                            Some(pica_mcp::WriteMode::ReviewRequired),
                        );
                        crate::workbench_host::drain_live_workspace_effects(
                            s,
                            MAIN_WINDOW_KEY,
                            tx,
                        );
                    }
                });
            }
            UiAuditOp::ReviewJumpNext => {
                self.rt.update(|s, tx| {
                    let _ = inline_review_navigate(s, MAIN_WINDOW_KEY, true, tx);
                });
            }
            UiAuditOp::ResizeNarrow => self.set_viewport(640.0, 720.0),
            UiAuditOp::ResizeMedium => self.set_viewport(960.0, 740.0),
            UiAuditOp::ResizeWide => self.set_viewport(1360.0, 840.0),
            UiAuditOp::ToggleTheme => self.set_appearance(!self.dark, self.zh),
            UiAuditOp::ToggleLocale => self.set_appearance(self.dark, !self.zh),
            UiAuditOp::PressEscape => self.rt.press_key(Key::Escape),
            UiAuditOp::PeelAllOverlays => {
                for _ in 0..6 {
                    let els = self.rt.elements();
                    let (m, p) = active_overlay_roots(&els);
                    if m.is_empty() && p.is_empty() {
                        break;
                    }
                    self.rt.press_key(Key::Escape);
                    self.rt.settle();
                }
            }
        }
        settle_math_and_layout(&mut self.rt);
    }

    fn verify_invariants(&mut self, label: &str) -> Result<(), String> {
        let win = self.rt.main_win();
        let surface = crate::workbench_chrome::effective_surface(win);
        self.seen_surfaces.insert(format!("{surface:?}"));

        let expected_modal = resolve_active_modal(&self.rt.state, win, MAIN_WINDOW_KEY);
        let expected_popover = resolve_active_popover(&self.rt.state, win, MAIN_WINDOW_KEY);
        if let Some(m) = expected_modal {
            self.seen_modals.insert(format!("{m:?}"));
        }
        if let Some(p) = expected_popover {
            self.seen_popovers.insert(format!("{p:?}"));
        }

        // Shadow invariant S1: modal active implies popover arbitration MUST return None.
        if expected_modal.is_some() && expected_popover.is_some() {
            return Err(format!(
                "[{label}] ui_layers violated exclusivity: modal={expected_modal:?} popover={expected_popover:?}"
            ));
        }

        // Shadow invariant S2: live Rune overlay roots agree with ui_layers arbitration.
        let elements = self.rt.elements();
        let (live_modals, live_popovers) = active_overlay_roots(&elements);
        if live_modals.len() > 1 {
            return Err(format!(
                "[{label}] live tree mounted {} modals: {live_modals:?}",
                live_modals.len()
            ));
        }
        if live_popovers.len() > 1 {
            return Err(format!(
                "[{label}] live tree mounted {} popovers: {live_popovers:?}",
                live_popovers.len()
            ));
        }
        if !live_modals.is_empty() && !live_popovers.is_empty() {
            return Err(format!(
                "[{label}] live tree mounted popover(s) {live_popovers:?} alongside modal(s) {live_modals:?}"
            ));
        }

        // Full layout + E1-E4 ergonomics + H1-H6 hierarchy + PaintKeep + live_only oracle.
        let report = audit_runtime(&self.rt);
        if !report.violations.is_empty() {
            let mut msg = format!(
                "[{label}] audit_runtime found {} violation(s) (vp={:?}, dark={}, zh={}, surface={surface:?}, modal={expected_modal:?}, popover={expected_popover:?}):\n",
                report.violations.len(),
                self.rt.window_viewport(),
                self.dark,
                self.zh,
            );
            for (i, v) in report.violations.iter().take(15).enumerate() {
                msg.push_str(&format!("  {}. [{}] {}\n", i + 1, v.check, v.detail));
            }
            return Err(msg);
        }
        Ok(())
    }
}

fn replay_ui_ops(ops: &[UiAuditOp]) -> Result<(), String> {
    let mut h = FullUiHarness::boot((1280.0, 820.0), true, false);
    h.verify_invariants("init")?;
    for (idx, &op) in ops.iter().enumerate() {
        h.apply_op(op);
        h.verify_invariants(&format!("step#{idx}:{op:?}"))?;
    }
    Ok(())
}

fn run_explorer_seed(seed: u64, steps: usize) -> FullUiHarness {
    let mut rng = DeterministicRng::new(seed);
    let mut h = FullUiHarness::boot(
        (1280.0, 820.0),
        seed.is_multiple_of(2),
        seed.is_multiple_of(3),
    );
    if let Err(err) = h.verify_invariants("seed-init") {
        panic!("Full UI explorer init failed on seed={seed:#x}: {err}");
    }
    let mut executed = Vec::with_capacity(steps);
    for step in 0..steps {
        let op = UiAuditOp::ALL[rng.next_usize(UiAuditOp::ALL.len())];
        executed.push(op);
        h.apply_op(op);
        if let Err(err) = h.verify_invariants(&format!("seed={seed:#x}#step={step}:{op:?}")) {
            let minimal = shrink_minimal(&executed, 80, |cand| replay_ui_ops(cand).is_err());
            panic!(
                "Full UI explorer FAILED on seed={seed:#x} step={step}/{steps}!\n\
                 Error:\n{err}\n\
                 Shrunk minimal repro ({} ops from {}): {minimal:#?}",
                minimal.len(),
                executed.len()
            );
        }
        if step % 15 == 14 {
            assert_escape_peels_to_base(&mut h.rt, 6, &format!("seed={seed:#x}#step={step}"));
        }
    }
    assert_escape_peels_to_base(&mut h.rt, 6, &format!("seed={seed:#x}#final"));
    if let Err(err) = h.verify_invariants("seed-final") {
        panic!("Full UI explorer final audit failed on seed={seed:#x}: {err}");
    }
    h
}

#[test]
fn full_ui_action_matrix_across_breakpoints_themes_and_locales() {
    let configs = [
        ((640.0, 720.0), false, false, "narrow-light-en"),
        ((960.0, 740.0), true, true, "medium-dark-zh"),
        ((1360.0, 840.0), true, false, "wide-dark-en"),
        ((1360.0, 840.0), false, true, "wide-light-zh"),
    ];
    let ops = [
        UiAuditOp::SwitchLive,
        UiAuditOp::SwitchRaw,
        UiAuditOp::SwitchReading,
        UiAuditOp::SwitchLive,
        UiAuditOp::ToggleSidebar,
        UiAuditOp::OpenSearchSidebar,
        UiAuditOp::InspectorActionsTab,
        UiAuditOp::InspectorOutlineTab,
        UiAuditOp::InspectorCommentsTab,
        UiAuditOp::ToggleFindBar,
        UiAuditOp::OpenCommandPalette,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenQuickOpen,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenExportDrawer,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenGlossaryBrowser,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenLocalHistory,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenNotifications,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenTabOverflow,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenLocationSiblings,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenProjectionMenu,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenSettings,
        UiAuditOp::OpenSyntaxStudio,
        UiAuditOp::OpenFolderBrowser,
        UiAuditOp::OpenProblems,
        UiAuditOp::OpenArtifacts,
        UiAuditOp::OpenTasks,
        UiAuditOp::ReturnToDocument,
        UiAuditOp::EnterMermaidBlock,
        UiAuditOp::EnterMathBlock,
        UiAuditOp::EnterCodeBlock,
        UiAuditOp::EnterProseBlock,
        UiAuditOp::InjectAgentInlineEdit,
        UiAuditOp::InjectAgentProposal,
        UiAuditOp::ReviewJumpNext,
        UiAuditOp::ToggleSplitPane,
        UiAuditOp::ToggleSplitPane,
    ];

    for (size, dark, zh, tag) in configs {
        let mut h = FullUiHarness::boot(size, dark, zh);
        if let Err(err) = h.verify_invariants(&format!("{tag}/init")) {
            panic!("{err}");
        }
        for op in ops {
            h.apply_op(op);
            if let Err(err) = h.verify_invariants(&format!("{tag}/{op:?}")) {
                panic!("{err}");
            }
        }
        assert_escape_peels_to_base(&mut h.rt, 6, &format!("{tag}/final-peel"));
    }
}

#[test]
fn full_ui_overlay_collision_matrix_enforces_single_layer() {
    let mut h = FullUiHarness::boot((1280.0, 820.0), true, false);

    // 1. Popover -> Modal: opening a modal must dismiss/suppress any active popover.
    let popover_then_modal = [
        (UiAuditOp::OpenNotifications, UiAuditOp::OpenCommandPalette),
        (UiAuditOp::OpenTabOverflow, UiAuditOp::OpenQuickOpen),
        (UiAuditOp::OpenLocationSiblings, UiAuditOp::OpenExportDrawer),
        (
            UiAuditOp::OpenProjectionMenu,
            UiAuditOp::OpenGlossaryBrowser,
        ),
        (UiAuditOp::OpenNotifications, UiAuditOp::OpenLocalHistory),
    ];
    for (pop_op, modal_op) in popover_then_modal {
        h.apply_op(UiAuditOp::PeelAllOverlays);
        h.apply_op(pop_op);
        h.verify_invariants(&format!("collision/{pop_op:?}"))
            .unwrap();
        h.apply_op(modal_op);
        h.verify_invariants(&format!("collision/{pop_op:?}->{modal_op:?}"))
            .unwrap();
        let els = h.rt.elements();
        let (modals, popovers) = active_overlay_roots(&els);
        assert_eq!(
            modals.len(),
            1,
            "expected exactly 1 modal after {pop_op:?}->{modal_op:?}, got {modals:?}"
        );
        assert!(
            popovers.is_empty(),
            "expected 0 popovers after {pop_op:?}->{modal_op:?}, got {popovers:?}"
        );
        assert_escape_peels_to_base(&mut h.rt, 4, &format!("collision/{pop_op:?}->{modal_op:?}"));
    }

    // 2. Modal -> Modal: opening a competing transient modal must never stack two modals.
    let modal_chain = [
        UiAuditOp::OpenCommandPalette,
        UiAuditOp::OpenQuickOpen,
        UiAuditOp::OpenExportDrawer,
        UiAuditOp::OpenGlossaryBrowser,
        UiAuditOp::OpenLocalHistory,
        UiAuditOp::OpenSettings,
    ];
    for op in modal_chain {
        h.apply_op(op);
        h.verify_invariants(&format!("modal-chain/{op:?}")).unwrap();
        let els = h.rt.elements();
        let (modals, popovers) = active_overlay_roots(&els);
        assert!(
            modals.len() <= 1 && popovers.is_empty(),
            "modal chain violated exclusivity after {op:?}: modals={modals:?} popovers={popovers:?}"
        );
    }

    // 3. Direct multi-flag state corruption guard: even if two modal flags and a popover
    //    flag are flipped simultaneously, ui_layers render arbitration still mounts <= 1 modal
    //    and 0 popovers!
    h.return_to_guide();
    h.rt.update(|s, _| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.palette.open();
        w.sub.glossary_browser.open_modal();
        w.sub.notifications.set_open(true);
        w.sub.tab_overflow_open = Some(w.sub.dock.active_pane);
    });
    h.rt.settle();
    h.verify_invariants("forced-multi-flag-arbitration")
        .unwrap();
    let els = h.rt.elements();
    let (modals, popovers) = active_overlay_roots(&els);
    assert_eq!(modals, vec!["glossary-browser-overlay"]);
    assert!(popovers.is_empty());
}

#[test]
fn model_based_stateful_ui_explorer_pr_gate() {
    let mut total_ops = BTreeSet::new();
    let mut total_surfaces = BTreeSet::new();
    let mut total_modals = BTreeSet::new();
    let mut total_popovers = BTreeSet::new();
    let mut total_viewports = BTreeSet::new();

    for seed in [0xA11D_0001u64, 0xA11D_0002u64, 0xA11D_0003u64] {
        let h = run_explorer_seed(seed, 35);
        total_ops.extend(h.seen_ops);
        total_surfaces.extend(h.seen_surfaces);
        total_modals.extend(h.seen_modals);
        total_popovers.extend(h.seen_popovers);
        total_viewports.extend(h.seen_viewports);
    }

    assert!(
        total_ops.len() >= 25,
        "PR explorer should exercise >= 25 distinct UI actions, saw {}",
        total_ops.len()
    );
    assert!(
        total_surfaces.len() >= 4,
        "PR explorer should visit >= 4 primary surfaces, saw {total_surfaces:?}"
    );
    assert!(
        total_modals.len() >= 3,
        "PR explorer should exercise >= 3 modal layers, saw {total_modals:?}"
    );
    assert!(
        total_popovers.len() >= 2,
        "PR explorer should exercise >= 2 popover layers, saw {total_popovers:?}"
    );
    assert!(
        total_viewports.len() >= 2,
        "PR explorer should cover >= 2 responsive breakpoints, saw {total_viewports:?}"
    );
}

#[test]
#[ignore = "extended nightly stateful UI exploration campaign"]
fn model_based_stateful_ui_explorer_nightly() {
    let seeds: usize = std::env::var("PICA_UI_AUDIT_SEEDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(16);
    let steps: usize = std::env::var("PICA_UI_AUDIT_STEPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    for i in 0..seeds {
        let seed = 0xB11D_0000u64 + i as u64;
        let _ = run_explorer_seed(seed, steps);
    }
}

// ---------------------------------------------------------------------------
// Planted-Bug / Mutation Self-Verification Suite (Darkline `tear` pattern)
// ---------------------------------------------------------------------------

fn base_element_template() -> ElementInfo {
    let mut rt = rune::Runtime::new(
        (),
        |_, _| rune::el().key("tpl").size(10.0, 10.0),
        (100.0, 100.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("tpl"))
        .expect("template element")
}

fn synth_el(
    path: &str,
    key: Option<&str>,
    role: &'static str,
    rect: [f32; 4],
    label: Option<&str>,
    text: Option<&str>,
) -> ElementInfo {
    let mut el = base_element_template();
    el.path = path.to_owned();
    el.key = key.map(str::to_owned);
    el.role = role;
    el.rect = rect;
    el.target = rect;
    el.opacity = 1.0;
    el.exiting = false;
    el.moving = false;
    el.label = label.map(str::to_owned);
    el.text = text.map(str::to_owned);
    el
}

#[test]
fn planted_bug_dual_modals_detected() {
    let els = vec![
        synth_el("root", None, "group", [0.0, 0.0, 1280.0, 800.0], None, None),
        synth_el(
            "root/command-palette",
            Some("command-palette"),
            "dialog",
            [340.0, 120.0, 600.0, 380.0],
            Some("Command Palette"),
            None,
        ),
        synth_el(
            "root/export-panel",
            Some("export-panel"),
            "dialog",
            [780.0, 40.0, 460.0, 720.0],
            Some("Export"),
            None,
        ),
    ];
    let report = audit_elements(&els, (1280.0, 800.0));
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.check == "hierarchy_dual_modals"),
        "expected H2 oracle to catch planted dual modals, got {:?}",
        report.violations
    );
}

#[test]
fn planted_bug_popover_under_modal_detected() {
    let els = vec![
        synth_el("root", None, "group", [0.0, 0.0, 1280.0, 800.0], None, None),
        synth_el(
            "root/quick-open",
            Some("quick-open"),
            "dialog",
            [360.0, 100.0, 560.0, 360.0],
            Some("Quick Open"),
            None,
        ),
        synth_el(
            "root/notice-center-popover",
            Some("notice-center-popover"),
            "dialog",
            [900.0, 500.0, 340.0, 240.0],
            Some("Notifications"),
            None,
        ),
    ];
    let report = audit_elements(&els, (1280.0, 800.0));
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.check == "hierarchy_popover_under_modal"),
        "expected H2 oracle to catch planted popover under modal, got {:?}",
        report.violations
    );
}

#[test]
fn planted_bug_clipped_and_overlapping_bar_controls_detected() {
    let els = vec![
        synth_el(
            "root/workspace-titlebar",
            Some("workspace-titlebar"),
            "toolbar",
            [0.0, 0.0, 640.0, 40.0],
            Some("Titlebar"),
            None,
        ),
        synth_el(
            "root/workspace-titlebar/btn-a",
            Some("btn-a"),
            "button",
            [500.0, 7.0, 80.0, 26.0],
            Some("Action A"),
            None,
        ),
        synth_el(
            "root/workspace-titlebar/btn-b",
            Some("btn-b"),
            "button",
            [540.0, 7.0, 80.0, 26.0],
            Some("Action B"),
            None,
        ),
        synth_el(
            "root/workspace-titlebar/btn-offscreen",
            Some("btn-offscreen"),
            "button",
            [620.0, 7.0, 60.0, 26.0],
            Some("Clipped Action"),
            None,
        ),
    ];
    let report = audit_elements(&els, (640.0, 720.0));
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.check == "hierarchy_bar_control_overlap"),
        "expected H3 oracle to catch overlapping titlebar buttons, got {:?}",
        report.violations
    );
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.check == "hierarchy_bar_control_offscreen"),
        "expected H3 oracle to catch offscreen titlebar button, got {:?}",
        report.violations
    );
}

#[test]
fn planted_bug_unlabeled_and_collapsed_controls_detected() {
    let els = vec![
        synth_el("root", None, "group", [0.0, 0.0, 800.0, 600.0], None, None),
        synth_el(
            "root/mystery-btn",
            Some("mystery-btn"),
            "button",
            [20.0, 20.0, 28.0, 28.0],
            None,
            None,
        ),
        synth_el(
            "root/crushed-btn",
            Some("crushed-btn"),
            "button",
            [60.0, 20.0, 6.0, 24.0],
            Some("Crushed"),
            None,
        ),
    ];
    let report = audit_elements(&els, (800.0, 600.0));
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.check == "hierarchy_unlabeled_control"),
        "expected H6 oracle to catch unlabeled control, got {:?}",
        report.violations
    );
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.check == "hierarchy_collapsed_control"),
        "expected H6 oracle to catch collapsed hit target, got {:?}",
        report.violations
    );
}

#[test]
fn planted_bug_dual_primary_stages_detected() {
    let els = vec![
        synth_el("root", None, "group", [0.0, 0.0, 1280.0, 800.0], None, None),
        synth_el(
            "root/settings-panel",
            Some("settings-panel"),
            "region",
            [0.0, 40.0, 1280.0, 740.0],
            Some("Settings"),
            None,
        ),
        synth_el(
            "root/document-scroll",
            Some("document-scroll"),
            "region",
            [240.0, 40.0, 1040.0, 740.0],
            Some("Document"),
            None,
        ),
    ];
    let report = audit_elements(&els, (1280.0, 800.0));
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.check == "hierarchy_stage_coexistence"),
        "expected H1 oracle to catch Settings + Document coexistence, got {:?}",
        report.violations
    );
}

#[test]
fn narrow_quick_note_titlebar_never_overlaps_even_at_windows_caption_budget() {
    let inbox = tempfile::tempdir().unwrap();
    std::fs::write(inbox.path().join("note-1.md"), "# First quick note\n").unwrap();
    std::fs::write(inbox.path().join("note-2.md"), "# Second quick note\n").unwrap();

    for (locale, size, tag) in [
        (
            crate::i18n::ENGLISH,
            crate::window::NOTEBOOK_MIN_SIZE,
            "qn-en-560",
        ),
        (
            crate::i18n::SIMPLIFIED_CHINESE,
            crate::window::NOTEBOOK_MIN_SIZE,
            "qn-zh-560",
        ),
        // Simulates Windows NOTEBOOK_MIN_SIZE (560pt) minus ~140pt native caption inset.
        (crate::i18n::ENGLISH, (420.0, 400.0), "qn-en-win-budget-420"),
        (
            crate::i18n::SIMPLIFIED_CHINESE,
            (420.0, 400.0),
            "qn-zh-win-budget-420",
        ),
    ] {
        let _guard = crate::i18n::with_test_locale(locale);
        let mut rt = TestRuntime::from_state_strict(
            crate::state::WorkbenchState::open_quick_note_for_tests(inbox.path()).unwrap(),
            size,
            false,
        );
        rt.settle();
        audit_runtime(&rt).assert_clean(tag);
    }
}

#[test]
fn github_manager_with_child_dialog_enforces_single_modal_and_passes_audit() {
    let mut rt = TestWorkbench::new()
        .with_file("README.md", "# Project\n")
        .enable_all_plugins()
        .open_markdown("README.md")
        .live()
        .boot_strict((960.0, 740.0), true);

    rt.update(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.settings_panel
            .set_plugin_enabled(pica_workbench::plugins::ids::GITHUB_MANAGER, true);
        let _ = w.settings_panel.save();
        s.app.github.set_github_manager_enabled(true);
        dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::GitHubOpenManager, tx);
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("github-manager-open-960");
    let (modals, popovers) = active_overlay_roots(&rt.elements());
    assert_eq!(modals, vec![crate::github_panel::GITHUB_MANAGER_DIALOG_KEY]);
    assert!(popovers.is_empty());

    // Opening Sign-In while GitHub Manager is open must visually yield to Sign-In (never dual modals).
    rt.update(|s, _| {
        s.app.github.start_sign_in(None);
    });
    rt.settle();
    audit_runtime(&rt).assert_clean("github-manager-child-sign-in");
    let (modals, popovers) = active_overlay_roots(&rt.elements());
    assert_eq!(modals, vec![crate::github_panel::SIGN_IN_DIALOG_KEY]);
    assert!(popovers.is_empty());
}
