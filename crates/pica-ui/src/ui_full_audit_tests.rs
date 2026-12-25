//! Comprehensive Model-Based Full UI Audit Suite & Planted-Bug Self-Verification.
//!
//! Combines the highest-leverage headless UI testing patterns (see `docs/ui-audit.zh-CN.md`):
//! 1. **Deterministic Action × Breakpoint × Theme × Locale Matrix**: exercises every
//!    primary stage, chrome rail, inspector tab, modal, popover, split pane, Z-axis
//!    floating rich-block editors (tall Math, Mermaid, multi-line Code, Image),
//!    Live atomic image cards (standalone + embedded), and unified Agent review flow
//!    across narrow (`640×720`), medium (`960×740`), and wide (`1360×840`) viewports,
//!    Dark/Light themes, and ZH/EN.
//! 2. **Overlay Layer Collision Matrix**: verifies single-authority `ui_layers` arbitration
//!    enforces `<= 1` blocking modal (including `RichBlockEditor`), `<= 1` popover, and
//!    `0` popovers beneath any modal in both state AND live Rune element trees.
//! 3. **Model-Based Stateful UI Explorer + Delta-Debugging Shrinker**: drives multi-seed
//!    random/coverage-guided sequences of 47 real UI transitions, asserting `audit_runtime`
//!    (`G1–G12` geometry + `S1–S5` scroll & dialog integrity + `E1–E5` ergonomics & rich
//!    object contracts + `H1–H6` hierarchy + `R1–R2` `PaintKeep`/`live_only`),
//!    shadow-model layer consistency, and `H5` Escape unwind on every step; any failure
//!    automatically shrinks via `shrink_minimal` to a minimal reproducer.
//! 4. **Planted-Bug / Mutation Self-Verification (Darkline `tear` pattern)**: 11 tests
//!    deliberately injecting broken scrollbars, bleed-throughs, `.center()` top-cuts,
//!    missing line numbers, dead voids, raw image Markdown leaks, and colliding layers
//!    to prove the oracle catches real defects rather than silently passing.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use pica_editor::ProjectionPolicy;
use pica_settings::{Language, ThemeSetting};
use pica_workbench::state_graph::harness::{DeterministicRng, shrink_minimal};
use rune::{ElementInfo, FlexDirection, FlexInfo, FlexJustify, Key};

use crate::commands::CommandEffect;
use crate::layout_audit::hierarchy::{active_overlay_roots, assert_escape_peels_to_base};
use crate::layout_audit::{audit_elements, audit_runtime, settle_math_and_layout};
use crate::state::{MAIN_WINDOW_KEY, RightInspectorTab, WindowHost as _};
use crate::status_chrome::StatusAction;
use crate::test_support::{FRAME_DT, TestRuntime, TestWorkbench};
use crate::ui_layers::{resolve_active_modal, resolve_active_popover};
use crate::workbench_host::{
    SidebarTab, dispatch_command_effect, dispatch_status_action, inline_review_navigate,
    open_location_siblings_popover, select_sidebar_tab,
};

const AUDIT_GUIDE_MD: &str = "\
# Pica UI Architecture Guide

This document exercises prose, **bold emphasis**, `inline_code()`, and inline math $E = mc^2$.

![Architecture Diagram](images/diagram.png)

Reference diagram embedded inside a paragraph:
![Inline Diagram](images/diagram.png)

## Mermaid Workflow

```mermaid
flowchart TD
    A[\"Draft Note\"] --> B[\"Agent CoW Edit\"]
    B --> C[\"Unified Review\"]
    C --> D[\"Saved\"]
```

## Equations & Metrics

$$
\\begin{array}{l}
\\hline
\\textbf{Algorithm: Semi-gradient TD}(\\lambda) \\\\
\\hline
\\text{Input: policy } \\pi\\text{, differentiable } \\hat{v}(s, \\mathbf{w}) \\\\
\\text{Params: step size } \\alpha > 0\\text{, decay } \\lambda \\in [0, 1] \\\\
\\textbf{Loop for each episode:} \\\\
\\quad \\text{Initialize } S\\text{ and } \\mathbf{z} \\leftarrow \\mathbf{0} \\\\
\\quad \\textbf{Loop for each step:} \\\\
\\qquad A \\sim \\pi(\\cdot \\mid S)\\text{, observe } R, S' \\\\
\\qquad \\mathbf{z} \\leftarrow \\gamma \\lambda \\mathbf{z} + \\nabla \\hat{v}(S, \\mathbf{w}) \\\\
\\qquad \\delta \\leftarrow R + \\gamma \\hat{v}(S', \\mathbf{w}) - \\hat{v}(S, \\mathbf{w}) \\\\
\\qquad \\mathbf{w} \\leftarrow \\mathbf{w} + \\alpha \\delta \\mathbf{z} \\\\
\\qquad S \\leftarrow S' \\\\
\\quad \\text{until } S' \\text{ is terminal} \\\\
\\text{Note 1: } \\nabla \\cdot \\mathbf{E} = \\rho / \\varepsilon_0 \\\\
\\text{Note 2: } \\lambda = 0 \\text{ reduces to one-step TD(0)} \\\\
\\text{Note 3: } \\lambda = 1 \\text{ approaches Monte Carlo updates} \\\\
\\text{Note 4: scale } \\alpha \\text{ with feature dimension} \\\\
\\text{Note 5: terminal state value is identically } 0 \\\\
\\text{Note 6: online updates require no full rollout} \\\\
\\hline
\\end{array}
$$

| Layer | Rule | Owner |
| :--- | :--- | :--- |
| Primary Stage | Single active view | `ActiveSurface` |
| Modal Layer | At most one modal | `ActiveModalLayer` |
| Popover Layer | Suppressed under modal | `ActivePopoverLayer` |

## Code Sample

```rust
fn verify_ui_layer(modals: usize, popovers: usize) -> bool {
    let modal_ok = modals <= 1;
    let popover_ok = popovers <= 1;
    let exclusive = modals == 0 || popovers == 0;
    let scroll_clip_ok = true;
    let scroll_bar_ok = true;
    let line_numbers_ok = true;
    let dialog_disjoint_ok = true;
    let image_lock_ok = true;
    let copy_image_ok = true;
    let escape_peel_ok = true;
    let a11y_targets_ok = true;
    let paint_keep_ok = true;
    let live_only_ok = true;
    let editorial_583_ok = true;
    modal_ok
        && popover_ok
        && exclusive
        && scroll_clip_ok
        && scroll_bar_ok
        && line_numbers_ok
        && dialog_disjoint_ok
        && image_lock_ok
        && copy_image_ok
        && escape_peel_ok
        && a11y_targets_ok
        && paint_keep_ok
        && live_only_ok
        && editorial_583_ok
}
```

Closing paragraph for review and scrolling verification.
";

fn audit_png_32x24() -> Vec<u8> {
    let rgba = [0x4f_u8, 0x46, 0xe5, 0xff].repeat(32 * 24);
    rune::ClipboardImage::from_rgba(32, 24, &rgba)
        .expect("32x24 audit PNG")
        .png()
        .to_vec()
}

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
    OpenBookmarksPopover,
    OpenSlashMenu,
    OpenProjectionMenu,
    OpenNotifications,
    // Endogenous heading section folding
    ToggleSectionFold,
    // Split panes, atomic Live objects, and Z-axis floating rich-block editors
    ToggleSplitPane,
    EnterMermaidBlock,
    EnterMathBlock,
    EnterCodeBlock,
    EnterProseBlock,
    OpenRichEditorMath,
    OpenRichEditorMermaid,
    OpenRichEditorCode,
    OpenRichEditorImage,
    ClickStandaloneImage,
    ClickEmbeddedImage,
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
    // Editing & clipboard content-invariant ops (#624)
    CopySelection,
    CutAndPasteInPlace,
    FormatDocument,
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
        Self::OpenBookmarksPopover,
        Self::OpenSlashMenu,
        Self::OpenProjectionMenu,
        Self::OpenNotifications,
        Self::ToggleSectionFold,
        Self::ToggleSplitPane,
        Self::EnterMermaidBlock,
        Self::EnterMathBlock,
        Self::EnterCodeBlock,
        Self::EnterProseBlock,
        Self::OpenRichEditorMath,
        Self::OpenRichEditorMermaid,
        Self::OpenRichEditorCode,
        Self::OpenRichEditorImage,
        Self::ClickStandaloneImage,
        Self::ClickEmbeddedImage,
        Self::InjectAgentInlineEdit,
        Self::InjectAgentProposal,
        Self::ReviewJumpNext,
        Self::ResizeNarrow,
        Self::ResizeMedium,
        Self::ResizeWide,
        Self::ToggleTheme,
        Self::ToggleLocale,
        Self::CopySelection,
        Self::CutAndPasteInPlace,
        Self::FormatDocument,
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
        let png_bytes = audit_png_32x24();
        let mut rt = TestWorkbench::new()
            .with_files(&[
                ("guide.md", AUDIT_GUIDE_MD),
                ("notes/design.md", AUDIT_DESIGN_MD),
                ("notes/draft.md", AUDIT_DRAFT_MD),
            ])
            .with_binary_files(&[("images/diagram.png", &png_bytes)])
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
        let _ = rt.settle_until(2_500, 8, |rt| {
            rt.elements()
                .iter()
                .filter(|e| !e.exiting && e.key.as_deref().is_some_and(|k| k.ends_with("-image")))
                .count()
                >= 2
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
        self.rt.resize_settled((w, h), 1.0);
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

    fn ensure_on_guide_live(&mut self) {
        let on_guide_live = {
            let win = self.rt.main_win();
            let surface = crate::workbench_chrome::effective_surface(win);
            let is_guide = win
                .active_document_id()
                .and_then(|id| self.rt.state.workspace.document_path(id))
                .is_some_and(|p| p.as_str() == "guide.md");
            let is_live = win.active_document_id().and_then(|id| {
                let pane_id = win.active_pane_id(id)?;
                Some(
                    self.rt
                        .state
                        .workspace
                        .document(id)?
                        .pane(pane_id)?
                        .projection(),
                )
            }) == Some(ProjectionPolicy::LiveWysiwyg);
            surface == crate::workbench_host::ActiveSurface::Document && is_guide && is_live
        };
        if !on_guide_live {
            self.return_to_guide();
            self.rt.set_projection(ProjectionPolicy::LiveWysiwyg);
            settle_math_and_layout(&mut self.rt);
        }
    }

    fn find_live_key(&self, key: &str) -> Option<ElementInfo> {
        self.rt
            .elements()
            .into_iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(key))
    }

    fn active_pane_elements(&self) -> Vec<ElementInfo> {
        let scroll_key = self.rt.main_win().active_scroll_key();
        let all = self.rt.elements();
        let Some(root_path) = all
            .iter()
            .find(|e| !e.exiting && e.key.as_deref() == Some(scroll_key.as_str()))
            .map(|e| e.path.clone())
        else {
            return Vec::new();
        };
        let prefix = format!("{root_path}/");
        all.into_iter()
            .filter(|e| !e.exiting && (e.path == root_path || e.path.starts_with(&prefix)))
            .collect()
    }

    fn active_pane_has_text(&self, needle: &str) -> bool {
        self.active_pane_elements()
            .iter()
            .any(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
    }

    fn scroll_into_view_and_click(&mut self, key: &str) {
        let scroll_key = self.rt.main_win().active_scroll_key();
        if let (Some(el), Some(sv)) = (self.find_live_key(key), self.find_live_key(&scroll_key)) {
            let needs_scroll = el.visible[2] < 2.0
                || el.visible[3] < 2.0
                || el.rect[1] < sv.rect[1] + 8.0
                || el.rect[1] + el.rect[3] > sv.rect[1] + sv.rect[3] - 8.0;
            if needs_scroll {
                let target_y = (el.rect[1] + el.scrolled[1] - sv.rect[1] - 96.0).max(0.0);
                let sk = scroll_key.clone();
                self.rt.update(move |_s, tx| {
                    tx.scroll_to_instant(&sk, 0.0, target_y);
                });
                settle_math_and_layout(&mut self.rt);
            }
        }
        if self
            .find_live_key(key)
            .is_some_and(|e| e.visible[2] >= 2.0 && e.visible[3] >= 2.0)
        {
            self.rt.click_frame(key);
        }
    }

    fn open_rich_block(&mut self, btn_prefix: &str, needle: &str) {
        self.ensure_on_guide_live();
        let (modals, popovers) = active_overlay_roots(&self.rt.elements());
        if modals.is_empty()
            && popovers.is_empty()
            && let Some(k) = self.rt.find_key_prefix(btn_prefix)
        {
            self.scroll_into_view_and_click(&k);
            if self.rt.has_key("rich-editor-dialog") {
                return;
            }
        }
        // When an overlay currently covers the canvas (e.g. overlay collision tests) or the
        // target block sits beyond a narrow scrolled fold, dispatch directly so preemption
        // and dialog invariants are still verified cleanly.
        self.rt.update(move |s, tx| {
            use pica_buffer::BufferOffset;
            let Some(doc_id) = s
                .windows
                .get(MAIN_WINDOW_KEY)
                .and_then(|w| w.active_document_id())
            else {
                return;
            };
            let Some(doc) = s.workspace.document(doc_id) else {
                return;
            };
            let full = doc.text().to_string();
            let Some(pos) = full.find(needle) else {
                return;
            };
            let off = BufferOffset::new(pos);
            let Some(blk_idx) = (0..doc.syntax().top_level_count()).find(|&idx| {
                doc.syntax()
                    .top_level_range(idx)
                    .is_some_and(|r| off >= r.start && off < r.end)
            }) else {
                return;
            };
            let _ = crate::rich_editor::open_rich_editor_at(s, MAIN_WINDOW_KEY, blk_idx, off, tx);
        });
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
                let (modals, popovers) = active_overlay_roots(&self.rt.elements());
                if modals.is_empty()
                    && popovers.is_empty()
                    && self
                        .find_live_key(crate::window::TITLEBAR_SIDEBAR_KEY)
                        .is_some_and(|e| e.visible[2] >= 12.0 && e.visible[3] >= 12.0)
                {
                    self.rt.click_settle(crate::window::TITLEBAR_SIDEBAR_KEY);
                } else {
                    self.rt.update(|s, tx| {
                        dispatch_command_effect(
                            s,
                            MAIN_WINDOW_KEY,
                            CommandEffect::ToggleSidebar,
                            tx,
                        );
                    });
                }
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
                let (modals, popovers) = active_overlay_roots(&self.rt.elements());
                if modals.is_empty()
                    && popovers.is_empty()
                    && self
                        .find_live_key(crate::window::COMMANDS_KEY)
                        .is_some_and(|e| e.visible[2] >= 12.0 && e.visible[3] >= 12.0)
                {
                    self.rt.click_settle(crate::window::COMMANDS_KEY);
                } else {
                    self.rt.update(|s, tx| {
                        crate::window::shortcuts::open_command_palette(s, MAIN_WINDOW_KEY, tx);
                    });
                }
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
                let (modals, popovers) = active_overlay_roots(&self.rt.elements());
                if modals.is_empty()
                    && popovers.is_empty()
                    && self
                        .find_live_key("tab-overflow-btn")
                        .is_some_and(|e| e.visible[2] >= 12.0 && e.visible[3] >= 12.0)
                {
                    self.rt.click_settle("tab-overflow-btn");
                } else {
                    self.rt.update(|s, _| {
                        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                        let slot = w.sub.dock.active_pane;
                        w.dismiss_all_popovers();
                        w.sub.tab_overflow_open = Some(slot);
                    });
                }
            }
            UiAuditOp::OpenLocationSiblings => {
                self.return_to_guide();
                let (modals, popovers) = active_overlay_roots(&self.rt.elements());
                if modals.is_empty()
                    && popovers.is_empty()
                    && self
                        .find_live_key("location-siblings-trigger")
                        .is_some_and(|e| e.visible[2] >= 12.0 && e.visible[3] >= 12.0)
                {
                    self.rt.click_settle("location-siblings-trigger");
                } else {
                    self.rt.update(|s, _| {
                        open_location_siblings_popover(s, MAIN_WINDOW_KEY, "", None);
                    });
                }
            }
            UiAuditOp::OpenBookmarksPopover => {
                self.ensure_on_guide_live();
                let anchor = if self.find_live_key("location-bookmarks-btn").is_some() {
                    "location-bookmarks-btn"
                } else {
                    crate::view::EDITOR_KEY
                };
                self.rt.update(|s, _| {
                    crate::workbench_host::toggle_bookmarks_popover(
                        s,
                        MAIN_WINDOW_KEY,
                        Some(anchor),
                    );
                });
            }
            UiAuditOp::OpenSlashMenu => {
                self.ensure_on_guide_live();
                self.rt.update(|s, _| {
                    let Some(id) = s
                        .windows
                        .get(MAIN_WINDOW_KEY)
                        .and_then(|w| w.active_document_id())
                    else {
                        return;
                    };
                    let text = s
                        .workspace
                        .document(id)
                        .map(|d| d.text().to_string())
                        .unwrap_or_default();
                    let end = text.len();
                    let _ = s.route(MAIN_WINDOW_KEY, |w| {
                        if text.ends_with("\n/") {
                            let start = pica_buffer::BufferOffset::new(end - 1);
                            let stop = pica_buffer::BufferOffset::new(end);
                            w.select_buffer_range(start..stop, false);
                            let _ = w.insert_text("");
                        } else if text.ends_with('\n') {
                            let off = pica_buffer::BufferOffset::new(end);
                            w.select_buffer_range(off..off, false);
                        } else {
                            let off = pica_buffer::BufferOffset::new(end);
                            w.select_buffer_range(off..off, false);
                            let _ = w.insert_text("\n");
                        }
                    });
                });
                self.rt.focus_editor();
                self.rt.ime_frame(rune::Ime::Commit("/".to_owned()));
            }
            UiAuditOp::CopySelection => {
                self.rt.press(crate::test_support::cmd_key('c'));
            }
            UiAuditOp::CutAndPasteInPlace => {
                self.rt.press(crate::test_support::cmd_key('x'));
                self.rt.press(crate::test_support::cmd_key('v'));
            }
            UiAuditOp::FormatDocument => {
                self.rt.update(|s, tx| {
                    let _ =
                        crate::commands::execute(s, tx, crate::commands::CommandId::FormatDocument);
                });
            }
            UiAuditOp::ToggleSectionFold => {
                self.ensure_on_guide_live();
                self.rt.update(|s, tx| {
                    crate::workbench_host::toggle_current_section_fold(s, MAIN_WINDOW_KEY, tx);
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
                let (modals, popovers) = active_overlay_roots(&self.rt.elements());
                if modals.is_empty()
                    && popovers.is_empty()
                    && self
                        .find_live_key(crate::status_chrome::STATUS_NOTICE_KEY)
                        .is_some_and(|e| e.visible[2] >= 12.0 && e.visible[3] >= 12.0)
                {
                    self.rt
                        .click_settle(crate::status_chrome::STATUS_NOTICE_KEY);
                } else {
                    self.rt.update(|s, tx| {
                        dispatch_command_effect(
                            s,
                            MAIN_WINDOW_KEY,
                            CommandEffect::ToggleNotifications,
                            tx,
                        );
                    });
                }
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
            UiAuditOp::OpenRichEditorMath => {
                self.open_rich_block("rich-obj-edit-math-", "Semi-gradient TD");
            }
            UiAuditOp::OpenRichEditorMermaid => {
                self.open_rich_block("rich-obj-edit-mermaid-", "flowchart TD");
            }
            UiAuditOp::OpenRichEditorCode => {
                self.open_rich_block("rich-obj-edit-code-", "verify_ui_layer");
            }
            UiAuditOp::OpenRichEditorImage => {
                self.open_rich_block("rich-obj-edit-image-", "Architecture Diagram");
            }
            UiAuditOp::ClickStandaloneImage => {
                self.return_to_guide();
                self.rt.set_projection(ProjectionPolicy::LiveWysiwyg);
                self.rt.update(|s, _| {
                    if let Some(id) = s
                        .windows
                        .get(MAIN_WINDOW_KEY)
                        .and_then(|w| w.active_document_id())
                        && let Some(pos) = s
                            .workspace
                            .document(id)
                            .and_then(|d| d.text().to_string().find("![Architecture Diagram]"))
                    {
                        crate::workbench_host::unfold_enclosing_at_offset(
                            s,
                            MAIN_WINDOW_KEY,
                            id,
                            pica_buffer::BufferOffset::new(pos),
                        );
                    }
                });
                settle_math_and_layout(&mut self.rt);
                let img_key = self
                    .active_pane_elements()
                    .into_iter()
                    .filter_map(|e| e.key)
                    .find(|k| k.ends_with("-image"));
                if let Some(k) = img_key {
                    self.scroll_into_view_and_click(&k);
                    settle_math_and_layout(&mut self.rt);
                    assert!(
                        !self.active_pane_has_text("![Architecture Diagram](images/diagram.png)"),
                        "clicking standalone image in Live mode must never reveal raw Markdown"
                    );
                }
            }
            UiAuditOp::ClickEmbeddedImage => {
                self.return_to_guide();
                self.rt.set_projection(ProjectionPolicy::LiveWysiwyg);
                self.rt.update(|s, _| {
                    if let Some(id) = s
                        .windows
                        .get(MAIN_WINDOW_KEY)
                        .and_then(|w| w.active_document_id())
                        && let Some(pos) = s
                            .workspace
                            .document(id)
                            .and_then(|d| d.text().to_string().find("![Inline Diagram]"))
                    {
                        crate::workbench_host::unfold_enclosing_at_offset(
                            s,
                            MAIN_WINDOW_KEY,
                            id,
                            pica_buffer::BufferOffset::new(pos),
                        );
                    }
                });
                settle_math_and_layout(&mut self.rt);
                let img_key = self
                    .active_pane_elements()
                    .into_iter()
                    .filter_map(|e| e.key)
                    .filter(|k| k.ends_with("-image"))
                    .nth(1);
                if let Some(k) = img_key {
                    self.scroll_into_view_and_click(&k);
                    settle_math_and_layout(&mut self.rt);
                    assert!(
                        !self.active_pane_has_text("![Inline Diagram](images/diagram.png)"),
                        "clicking paragraph-embedded image in Live mode must never reveal raw Markdown"
                    );
                }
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
            eprintln!("Full UI explorer hit failure on seed={seed:#x} step={step}/{steps}:\n{err}");
            let minimal = shrink_minimal(&executed, 24, |cand| replay_ui_ops(cand).is_err());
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
        UiAuditOp::OpenBookmarksPopover,
        UiAuditOp::PressEscape,
        UiAuditOp::ToggleSectionFold,
        UiAuditOp::ToggleSectionFold,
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
        UiAuditOp::ClickStandaloneImage,
        UiAuditOp::ClickEmbeddedImage,
        UiAuditOp::OpenRichEditorMath,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenRichEditorMermaid,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenRichEditorCode,
        UiAuditOp::PressEscape,
        UiAuditOp::OpenRichEditorImage,
        UiAuditOp::PressEscape,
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
        (UiAuditOp::OpenNotifications, UiAuditOp::OpenRichEditorMath),
        (
            UiAuditOp::OpenProjectionMenu,
            UiAuditOp::OpenRichEditorImage,
        ),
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
        UiAuditOp::OpenRichEditorMath,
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

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}

#[test]
fn model_based_stateful_ui_explorer_pr_gate() {
    let mut total_ops = BTreeSet::new();
    let mut total_surfaces = BTreeSet::new();
    let mut total_modals = BTreeSet::new();
    let mut total_popovers = BTreeSet::new();
    let mut total_viewports = BTreeSet::new();
    let salt = env_seed_salt();

    for seed in [0xA11D_0001u64, 0xA11D_0002u64, 0xA11D_0003u64] {
        let h = run_explorer_seed(seed ^ salt, 35);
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
    let salt = env_seed_salt();
    for i in 0..seeds {
        let seed = (0xB11D_0000u64 + i as u64) ^ salt;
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
    el.visible = rect;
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
fn planted_bug_scroll_viewport_bleed_and_top_cut_detected() {
    let mut sv = synth_el(
        "root/preview-scroll",
        Some("preview-scroll"),
        "group",
        [100.0, 100.0, 600.0, 200.0],
        None,
        None,
    );
    sv.scroll_axes = [false, true];
    sv.clips = true;
    sv.layout = Some(FlexInfo {
        direction: FlexDirection::Column,
        justify: FlexJustify::Center,
        ..FlexInfo::default()
    });

    // Tall child centered vertically inside 200px viewport: starts 80px above top AND
    // bleeds 80px below bottom (visible escapes viewport rect).
    let mut tall_child = synth_el(
        "root/preview-scroll/math-raster-px",
        Some("math-raster-px"),
        "img",
        [120.0, 20.0, 560.0, 360.0],
        Some("Formula"),
        None,
    );
    tall_child.visible = [120.0, 20.0, 560.0, 360.0];

    let els = vec![
        synth_el("root", None, "group", [0.0, 0.0, 1280.0, 800.0], None, None),
        sv,
        tall_child,
    ];
    let report = audit_elements(&els, (1280.0, 800.0));
    let checks: Vec<&str> = report.violations.iter().map(|v| v.check).collect();
    assert!(
        checks.contains(&"scroll_vertical_center_unsafe"),
        "expected S2a to catch centered vertical scroll column, got {checks:?}"
    );
    assert!(
        checks.contains(&"scroll_top_cut_at_origin"),
        "expected S2b to catch top-cut child at scroll_y=0, got {checks:?}"
    );
    assert!(
        checks.contains(&"scroll_viewport_bleed"),
        "expected S1 to catch descendant visible rect bleeding outside scroll viewport, got {checks:?}"
    );
}

#[test]
fn planted_bug_overflowing_scroll_missing_scrollbar_detected() {
    let mut sv = synth_el(
        "root/area/tall-list",
        Some("tall-list"),
        "group",
        [40.0, 40.0, 320.0, 200.0],
        None,
        None,
    );
    sv.scroll_axes = [false, true];
    sv.clips = true;

    let mut content = synth_el(
        "root/area/tall-list/inner",
        Some("inner"),
        "group",
        [40.0, 40.0, 320.0, 540.0],
        None,
        None,
    );
    content.visible = [40.0, 40.0, 320.0, 200.0];

    let area = synth_el(
        "root/area",
        Some("tall-list-scroll-area"),
        "group",
        [40.0, 40.0, 320.0, 200.0],
        None,
        None,
    );

    let els_missing = vec![
        synth_el("root", None, "group", [0.0, 0.0, 1280.0, 800.0], None, None),
        area.clone(),
        sv.clone(),
        content.clone(),
    ];
    let bad = audit_elements(&els_missing, (1280.0, 800.0));
    assert!(
        bad.violations
            .iter()
            .any(|v| v.check == "overflowing_scroll_missing_scrollbar"),
        "expected S3 to catch overflowing scroll viewport without scrollbar, got {:?}",
        bad.violations
    );

    // Wiring a Rune Kit overlay scrollbar (even at opacity=0 idle state) satisfies S3.
    let mut sb = synth_el(
        "root/area/scroll-bar",
        Some("scroll-bar"),
        "group",
        [352.0, 40.0, 8.0, 200.0],
        None,
        None,
    );
    sb.opacity = 0.0;
    let els_fixed = vec![
        synth_el("root", None, "group", [0.0, 0.0, 1280.0, 800.0], None, None),
        area,
        sv,
        content,
        sb,
    ];
    let clean = audit_elements(&els_fixed, (1280.0, 800.0));
    assert!(
        !clean
            .violations
            .iter()
            .any(|v| v.check == "overflowing_scroll_missing_scrollbar"),
        "wired overlay scrollbar must satisfy S3, got {:?}",
        clean.violations
    );
}

#[test]
fn planted_bug_dialog_bleed_and_pane_overlap_detected() {
    let mut dlg = synth_el(
        "root/dlg",
        Some("sample-dialog"),
        "dialog",
        [200.0, 100.0, 600.0, 400.0],
        Some("Sample Dialog"),
        None,
    );
    dlg.layout = Some(FlexInfo {
        direction: FlexDirection::Column,
        ..FlexInfo::default()
    });
    let pane_a = synth_el(
        "root/dlg/pane-a",
        Some("pane-a"),
        "group",
        [200.0, 100.0, 600.0, 180.0],
        None,
        None,
    );
    let pane_b = synth_el(
        "root/dlg/pane-b",
        Some("pane-b"),
        "group",
        [200.0, 280.0, 600.0, 220.0],
        None,
        None,
    );
    // Descendant of pane-a bleeds both into pane-b AND outside dlg bottom (540 > 500)!
    let mut leaker = synth_el(
        "root/dlg/pane-a/bleeding-preview",
        Some("bleeding-preview"),
        "img",
        [220.0, 120.0, 560.0, 420.0],
        Some("Tall Formula"),
        None,
    );
    leaker.visible = [220.0, 120.0, 560.0, 420.0];

    let els = vec![
        synth_el("root", None, "group", [0.0, 0.0, 1280.0, 800.0], None, None),
        dlg,
        pane_a,
        leaker,
        pane_b,
    ];
    let report = audit_elements(&els, (1280.0, 800.0));
    let checks: Vec<&str> = report.violations.iter().map(|v| v.check).collect();
    assert!(
        checks.contains(&"dialog_descendant_bleed"),
        "expected S4b to catch descendant bleeding outside dialog, got {checks:?}"
    );
    assert!(
        checks.contains(&"dialog_pane_descendant_bleed"),
        "expected S4c to catch preview bleeding into sibling pane, got {checks:?}"
    );
}

#[test]
fn planted_bug_rich_editor_missing_line_numbers_scrollbar_and_dead_void_detected() {
    let dlg = synth_el(
        "root/rich-editor-dialog",
        Some("rich-editor-dialog"),
        "dialog",
        [160.0, 80.0, 860.0, 600.0],
        Some("Edit Math Block"),
        None,
    );
    let hdr = synth_el(
        "root/rich-editor-dialog/rich-editor-header",
        Some("rich-editor-header"),
        "group",
        [160.0, 80.0, 860.0, 44.0],
        None,
        None,
    );
    let prev = synth_el(
        "root/rich-editor-dialog/body/rich-editor-preview",
        Some("rich-editor-preview"),
        "group",
        [160.0, 124.0, 860.0, 240.0],
        None,
        None,
    );
    // Source editor leaves 96px dead void at dialog bottom (584 vs 680), has no line numbers,
    // and has no scrollbar!
    let src = synth_el(
        "root/rich-editor-dialog/body/rich-editor-source",
        Some("rich-editor-source"),
        "group",
        [160.0, 364.0, 860.0, 220.0],
        Some("Math Source"),
        None,
    );
    let body = synth_el(
        "root/rich-editor-dialog/body",
        None,
        "group",
        [160.0, 124.0, 860.0, 556.0],
        None,
        None,
    );
    let els = vec![
        synth_el("root", None, "group", [0.0, 0.0, 1280.0, 800.0], None, None),
        dlg,
        hdr,
        body,
        prev,
        src,
    ];
    let report = audit_elements(&els, (1280.0, 800.0));
    let checks: Vec<&str> = report.violations.iter().map(|v| v.check).collect();
    assert!(
        checks.contains(&"rich_editor_dead_bottom_void"),
        "expected E2b to catch dead bottom void in rich-editor-dialog, got {checks:?}"
    );
    assert!(
        checks.contains(&"rich_editor_missing_line_numbers"),
        "expected E2c to catch missing line numbers in rich-editor-source, got {checks:?}"
    );
    assert!(
        checks.contains(&"rich_editor_missing_scrollbar"),
        "expected E2d to catch missing scrollbar in rich-editor-source, got {checks:?}"
    );
}

#[test]
fn planted_bug_live_image_missing_copy_image_and_raw_markdown_leak_detected() {
    let card = synth_el(
        "root/doc/leaf-b2-0",
        Some("leaf-b2-0"),
        "group",
        [120.0, 100.0, 600.0, 220.0],
        None,
        None,
    );
    let bar = synth_el(
        "root/doc/leaf-b2-0/rich-obj-bar-image-b2-0",
        Some("rich-obj-bar-image-b2-0"),
        "group",
        [580.0, 104.0, 120.0, 24.0],
        None,
        None,
    );
    // Missing `rich-obj-copy-img-image-b2-0`, `rich-obj-copy-image-b2-0`, `rich-obj-export-image-b2-0`!
    let edit_btn = synth_el(
        "root/doc/leaf-b2-0/rich-obj-bar-image-b2-0/rich-obj-edit-image-b2-0",
        Some("rich-obj-edit-image-b2-0"),
        "button",
        [582.0, 105.0, 22.0, 22.0],
        Some("Edit"),
        None,
    );
    let img = synth_el(
        "root/doc/leaf-b2-0/rich-media-0-image",
        Some("rich-media-0-image"),
        "img",
        [140.0, 130.0, 200.0, 120.0],
        Some("Diagram"),
        None,
    );
    // Raw Markdown leaked right beside rendered image!
    let leak = synth_el(
        "root/doc/leaf-b2-0/leaked-src",
        Some("leaked-src"),
        "text",
        [140.0, 260.0, 320.0, 20.0],
        None,
        Some("![Diagram](images/diagram.png)"),
    );
    let els = vec![
        synth_el("root", None, "group", [0.0, 0.0, 1280.0, 800.0], None, None),
        card,
        bar,
        edit_btn,
        img,
        leak,
    ];
    let report = audit_elements(&els, (1280.0, 800.0));
    let checks: Vec<&str> = report.violations.iter().map(|v| v.check).collect();
    assert!(
        checks.contains(&"live_image_missing_toolbar_action"),
        "expected E5 to catch missing Copy Image/Source/Export actions, got {checks:?}"
    );
    assert!(
        checks.contains(&"live_image_raw_markdown_leak"),
        "expected E5 to catch raw Markdown image syntax leak, got {checks:?}"
    );
}

#[test]
fn planted_bug_rich_editor_dual_modal_detected() {
    let els = vec![
        synth_el("root", None, "group", [0.0, 0.0, 1280.0, 800.0], None, None),
        synth_el(
            "root/rich-editor-dialog",
            Some("rich-editor-dialog"),
            "dialog",
            [180.0, 80.0, 880.0, 620.0],
            Some("Edit Math Block"),
            None,
        ),
        synth_el(
            "root/command-palette",
            Some("command-palette"),
            "dialog",
            [340.0, 120.0, 600.0, 380.0],
            Some("Command Palette"),
            None,
        ),
    ];
    let report = audit_elements(&els, (1280.0, 800.0));
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.check == "hierarchy_dual_modals"),
        "expected H2 oracle to catch rich-editor-dialog colliding with command-palette, got {:?}",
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

#[test]
fn planted_bug_pointer_occlusion_detected() {
    use rune::{Color, Env, Runtime, el, row};

    let mut rt = Runtime::new(
        (),
        |_: &(), _| {
            el().size(400.0, 200.0)
                .child(
                    row()
                        .key("save-btn")
                        .role("button")
                        .label("Save")
                        .focusable(true)
                        .size(120.0, 32.0)
                        .fill(Color::srgb(0x3366cc))
                        .on_press(|_: &mut ()| {}),
                )
                .child(
                    // Invisible hit-stealing overlay covering `save-btn`.
                    el().key("invisible-hit-trap")
                        .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
                        .on_press(|_: &mut ()| {}),
                )
        },
        (400.0, 200.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    rt.frame(FRAME_DT);

    let elements = rt.elements();
    let mut report = crate::layout_audit::LayoutAuditReport::default();
    crate::layout_audit::actionability::audit_pointer_actionability(
        &rt,
        &elements,
        (400.0, 200.0),
        &mut report,
    );
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.check == "pointer_occlusion"),
        "expected R7 pointer actionability oracle to detect invisible hit-stealing overlay, got {:?}",
        report.violations
    );
}

#[test]
fn planted_bug_cursor_semantics_violation_detected() {
    use rune::{Color, Env, Runtime, el, row};

    let mut rt = Runtime::new(
        (),
        |_: &(), _| {
            el().size(400.0, 200.0).child(
                row()
                    .key("cursorless-btn")
                    .role("button")
                    .label("Broken Cursor")
                    .focusable(true)
                    .size(140.0, 32.0)
                    .fill(Color::srgb(0x3366cc))
                    // Intentionally missing `.cursor(Cursor::Pointer)`!
                    .on_press(|_: &mut ()| {}),
            )
        },
        (400.0, 200.0),
        Env::new(true, 1.0),
    );
    rt.frame(0.0);
    rt.frame(FRAME_DT);

    let elements = rt.elements();
    let mut report = crate::layout_audit::LayoutAuditReport::default();
    crate::layout_audit::actionability::audit_pointer_actionability(
        &rt,
        &elements,
        (400.0, 200.0),
        &mut report,
    );
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.check == "cursor_semantics"),
        "expected cursor_semantics audit to detect interactive button missing Cursor::Pointer, got {:?}",
        report.violations
    );
}

#[test]
fn component_gallery_passes_full_audit_across_light_dark_and_dual() {
    use rune::Cursor;

    let mut rt = TestWorkbench::component_gallery((1240.0, 820.0), true);
    let audit_current =
        |rt: &mut rune::Runtime<crate::component_gallery::ComponentGalleryState>, label: &str| {
            rt.settle_all();
            rt.frame(FRAME_DT);
            let elements = rt.elements();
            let mut report = crate::layout_audit::audit_elements(&elements, (1240.0, 820.0));
            crate::layout_audit::actionability::audit_pointer_actionability(
                rt,
                &elements,
                (1240.0, 820.0),
                &mut report,
            );
            report.assert_clean(label);
        };

    audit_current(&mut rt, "component-gallery-dual");

    // Verify interactive buttons resolve Cursor::Pointer and disabled buttons resolve Cursor::NotAllowed.
    let (px, py) = rt.find("gallery-btn-primary-light").expect("primary btn");
    assert_eq!(rt.core().resolve_cursor_at(px, py).0, Cursor::Pointer);
    let (dx, dy) = rt.find("gallery-btn-disabled-light").expect("disabled btn");
    assert_eq!(rt.core().resolve_cursor_at(dx, dy).0, Cursor::NotAllowed);

    rt.click("gallery-mode-light");
    audit_current(&mut rt, "component-gallery-light");
    rt.click("gallery-mode-dark");
    audit_current(&mut rt, "component-gallery-dark");
    rt.click("gallery-mode-dual");
    audit_current(&mut rt, "component-gallery-dual-return");
}

#[test]
fn modal_focus_trap_and_exact_focus_return_across_single_and_split_panes() {
    let mut rt = TestWorkbench::new()
        .with_files(&[
            ("guide.md", AUDIT_GUIDE_MD),
            ("notes/design.md", AUDIT_DESIGN_MD),
        ])
        .enable_all_plugins()
        .open_markdown("guide.md")
        .open_markdown("notes/design.md")
        .live()
        .boot_strict((1280.0, 820.0), true);
    rt.update(|s, tx| {
        let _ = crate::workbench_host::open_workspace_path_interactive(
            s,
            MAIN_WINDOW_KEY,
            "guide.md",
            false,
            tx,
        );
    });
    rt.set_projection(ProjectionPolicy::LiveWysiwyg);
    settle_math_and_layout(&mut rt);
    rt.set_tab_visits_controls(true);

    // 1. Focus trap inside `rich-editor-dialog`: Tab & Shift+Tab must NEVER leak outside dialog.
    rt.update(|s, tx| {
        let doc_id = s.active_doc_id(MAIN_WINDOW_KEY).unwrap();
        let doc = s.workspace.document(doc_id).unwrap();
        let pos = doc.text().to_string().find("Semi-gradient TD").unwrap();
        let off = pica_buffer::BufferOffset::new(pos);
        let blk_idx = (0..doc.syntax().top_level_count())
            .find(|&i| {
                doc.syntax()
                    .top_level_range(i)
                    .is_some_and(|r| off >= r.start && off < r.end)
            })
            .unwrap();
        assert!(crate::rich_editor::open_rich_editor_at(
            s,
            MAIN_WINDOW_KEY,
            blk_idx,
            off,
            tx
        ));
    });
    rt.settle();
    assert!(rt.has_key("rich-editor-dialog"));
    let dialog_path = rt.element("rich-editor-dialog").path;
    for step in 0..12 {
        rt.press_key(Key::Tab);
        if let Some(fk) = rt.presented_focus_key() {
            let el = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && (e.key.as_deref() == Some(fk) || e.path == fk));
            assert!(
                el.as_ref().is_some_and(|e| {
                    e.path == dialog_path || e.path.starts_with(&format!("{dialog_path}/"))
                }),
                "Tab step {step} escaped rich-editor-dialog focus trap to {fk:?} (el={el:?})"
            );
        }
    }
    for step in 0..12 {
        rt.press(crate::test_support::shift_key(Key::Tab));
        if let Some(fk) = rt.presented_focus_key() {
            let el = rt
                .elements()
                .into_iter()
                .find(|e| !e.exiting && (e.key.as_deref() == Some(fk) || e.path == fk));
            assert!(
                el.as_ref().is_some_and(|e| {
                    e.path == dialog_path || e.path.starts_with(&format!("{dialog_path}/"))
                }),
                "Shift+Tab step {step} escaped rich-editor-dialog focus trap to {fk:?} (el={el:?})"
            );
        }
    }
    rt.press_key(Key::Escape);
    rt.settle();
    if rt.has_key("rich-editor-discard-banner") {
        rt.press_key(Key::Escape);
        rt.settle();
    }
    assert!(!rt.has_key("rich-editor-dialog"));

    // 2. Exact focus return across split pane (`pane-2-editor`), Search sidebar, and Comments composer.
    // 2a. Split pane right editor (`pane-2-editor`)
    rt.update(|s, tx| {
        dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::SplitRight, tx);
    });
    rt.settle();
    let split_editor_key = rt.state.active_editor_key(MAIN_WINDOW_KEY);
    assert_eq!(split_editor_key, "pane-2-editor");
    let expected_split = split_editor_key.clone();
    rt.update(move |_, tx| tx.focus(&expected_split, false));
    rt.settle();
    assert_eq!(rt.presented_focus_key(), Some("pane-2-editor"));

    for (modal_name, open_modal) in [
        (
            "CommandPalette",
            Box::new(|rt: &mut TestRuntime| {
                rt.update(|s, tx| {
                    crate::window::shortcuts::open_command_palette(s, MAIN_WINDOW_KEY, tx);
                });
            }) as Box<dyn Fn(&mut TestRuntime)>,
        ),
        (
            "GlossaryBrowser",
            Box::new(|rt: &mut TestRuntime| {
                rt.update(|s, tx| {
                    dispatch_command_effect(
                        s,
                        MAIN_WINDOW_KEY,
                        CommandEffect::OpenGlossaryBrowser,
                        tx,
                    );
                });
            }),
        ),
        (
            "ExportDrawer",
            Box::new(|rt: &mut TestRuntime| {
                rt.update(|s, tx| {
                    dispatch_command_effect(s, MAIN_WINDOW_KEY, CommandEffect::ExportDocument, tx);
                });
            }),
        ),
    ] {
        open_modal(&mut rt);
        rt.settle();
        rt.press_key(Key::Escape);
        rt.settle();
        assert_eq!(
            rt.presented_focus_key(),
            Some("pane-2-editor"),
            "dismissing {modal_name} must restore focus to split pane 'pane-2-editor'"
        );
    }

    // 2b. Search sidebar (`workspace-search-field`)
    rt.update(|s, tx| {
        select_sidebar_tab(s, MAIN_WINDOW_KEY, SidebarTab::Search, tx);
        tx.focus_when_shown("workspace-search-field", false);
    });
    rt.settle();
    assert_eq!(rt.presented_focus_key(), Some("workspace-search-field"));
    rt.update(|s, tx| {
        crate::window::shortcuts::open_command_palette(s, MAIN_WINDOW_KEY, tx);
    });
    rt.settle();
    rt.press_key(Key::Escape);
    rt.settle();
    assert_eq!(
        rt.presented_focus_key(),
        Some("workspace-search-field"),
        "dismissing CommandPalette must restore focus to 'workspace-search-field'"
    );

    // 2c. Comments inspector composer (`comments-composer-input`)
    rt.update(|s, tx| {
        crate::workbench_host::start_new_comment_from_selection(s, MAIN_WINDOW_KEY, tx);
    });
    rt.settle();
    if rt.has_key("comments-composer-input") {
        rt.update(|_, tx| tx.focus("comments-composer-input", false));
        rt.settle();
        assert_eq!(rt.presented_focus_key(), Some("comments-composer-input"));
        rt.update(|s, tx| {
            crate::window::shortcuts::open_command_palette(s, MAIN_WINDOW_KEY, tx);
        });
        rt.settle();
        rt.press_key(Key::Escape);
        rt.settle();
        assert_eq!(
            rt.presented_focus_key(),
            Some("comments-composer-input"),
            "dismissing CommandPalette must restore focus to 'comments-composer-input'"
        );
    }
}

#[test]
fn cross_platform_profiles_and_concurrent_toast_overlay_collision_matrix() {
    use crate::test_support::PlatformProfile;
    use crate::ui_layers::{ActiveModalLayer, ActivePopoverLayer};
    use pica_workbench::state_graph::g2_runtime::OverlayKind;

    // 1. Compile-time exhaustive OverlayKind coverage guard (no wildcard `_` arm):
    //    adding a new OverlayKind without registering it in `ui_layers` + audit matrix
    //    fails compilation immediately instead of slipping into CI unguarded.
    for kind in OverlayKind::ALL_BY_Z_DESC {
        match kind {
            OverlayKind::TabOverflow => assert!(
                ActivePopoverLayer::TabOverflow.matches_root_element("tab-overflow-menu", "menu")
            ),
            OverlayKind::TabContextMenu => assert!(
                ActivePopoverLayer::TabContextMenu.matches_root_element("tab-context-menu", "menu")
            ),
            OverlayKind::CodeLangPopover => assert!(
                ActivePopoverLayer::CodeLang.matches_root_element("code-lang-popover", "dialog")
            ),
            OverlayKind::LocationSiblings => assert!(
                ActivePopoverLayer::LocationSiblings
                    .matches_root_element("location-sibling-popover", "dialog")
            ),
            OverlayKind::BookmarksPopover => assert!(
                ActivePopoverLayer::Bookmarks
                    .matches_root_element(crate::bookmarks::BOOKMARKS_POPOVER_KEY, "dialog")
            ),
            OverlayKind::DefinitionPopover => assert!(
                ActivePopoverLayer::Definition.matches_root_element("definition-popover", "dialog")
            ),
            OverlayKind::SpellPopover => assert!(
                ActivePopoverLayer::Spell
                    .matches_root_element("spell-quickfix-popover-card", "dialog")
            ),
            OverlayKind::QuickFixPopover => assert!(
                ActivePopoverLayer::QuickFix
                    .matches_root_element("quickfix-popover-card", "dialog")
            ),
            OverlayKind::SlashMenu => assert!(
                ActivePopoverLayer::SlashMenu
                    .matches_root_element(crate::slash_menu::SLASH_MENU_KEY, "listbox")
            ),
            OverlayKind::NotificationCenter => assert!(
                ActivePopoverLayer::NotificationCenter
                    .matches_root_element(crate::status_chrome::NOTICE_POPOVER_KEY, "dialog")
            ),
            OverlayKind::FileMenu => {
                assert!(ActivePopoverLayer::FileMenu.matches_root_element("file-menu", "menu"))
            }
            OverlayKind::PluginApprovalModal => {
                assert!(
                    !ActiveModalLayer::PluginApproval
                        .root_element_keys()
                        .is_empty()
                )
            }
            OverlayKind::UnsavedPrompt => {
                assert!(
                    !ActiveModalLayer::UnsavedPrompt
                        .root_element_keys()
                        .is_empty()
                )
            }
            OverlayKind::DiscardRecoveryConfirm => assert!(
                !ActiveModalLayer::DiscardRecovery
                    .root_element_keys()
                    .is_empty()
            ),
            OverlayKind::MoveToWorkspaceModal => assert!(
                !ActiveModalLayer::MoveToWorkspace
                    .root_element_keys()
                    .is_empty()
            ),
            OverlayKind::HistoryModal => {
                assert!(
                    !ActiveModalLayer::LocalHistory
                        .root_element_keys()
                        .is_empty()
                )
            }
            OverlayKind::GlossaryBrowser => assert!(
                !ActiveModalLayer::GlossaryBrowser
                    .root_element_keys()
                    .is_empty()
            ),
            OverlayKind::PublishWizard => {
                assert!(
                    !ActiveModalLayer::PublishWizard
                        .root_element_keys()
                        .is_empty()
                )
            }
            OverlayKind::PublishRemoveConfirm => assert!(
                !ActiveModalLayer::PublishRemoveConfirm
                    .root_element_keys()
                    .is_empty()
            ),
            OverlayKind::GitHubDialog => {
                assert!(
                    !ActiveModalLayer::GitHubDialog
                        .root_element_keys()
                        .is_empty()
                )
            }
            OverlayKind::FeishuModal => {
                assert!(!ActiveModalLayer::FeishuModal.root_element_keys().is_empty())
            }
            OverlayKind::ComparisonDialog => {
                assert!(!ActiveModalLayer::Comparison.root_element_keys().is_empty())
            }
            OverlayKind::SiteExport => {
                assert!(!ActiveModalLayer::SiteExport.root_element_keys().is_empty())
            }
            OverlayKind::SiteVisibility => {
                assert!(
                    !ActiveModalLayer::SiteVisibility
                        .root_element_keys()
                        .is_empty()
                )
            }
            OverlayKind::FilesDialog => {
                assert!(!ActiveModalLayer::FilesDialog.root_element_keys().is_empty())
            }
            OverlayKind::SyntaxStudioGuard => assert!(
                !ActiveModalLayer::SyntaxStudioGuard
                    .root_element_keys()
                    .is_empty()
            ),
            OverlayKind::RichBlockEditor => assert!(
                !ActiveModalLayer::RichBlockEditor
                    .root_element_keys()
                    .is_empty()
            ),
            OverlayKind::ExportDrawer => {
                assert!(
                    !ActiveModalLayer::ExportDrawer
                        .root_element_keys()
                        .is_empty()
                )
            }
            OverlayKind::QuickOpen => {
                assert!(!ActiveModalLayer::QuickOpen.root_element_keys().is_empty())
            }
            OverlayKind::CommandPalette => {
                assert!(
                    !ActiveModalLayer::CommandPalette
                        .root_element_keys()
                        .is_empty()
                )
            }
            OverlayKind::FindBar
            | OverlayKind::SettingsOverlay
            | OverlayKind::SyntaxStudioOverlay => {}
        }
    }

    // 2. Concurrent Dual-Queue Toast × All Overlays × All 4 Platform Profiles
    //    (emulating macOS 78pt traffic-light inset, fullscreen 28pt top bar, and 2x Retina
    //    directly on Linux/Windows in milliseconds).
    let overlay_ops = [
        UiAuditOp::OpenBookmarksPopover,
        UiAuditOp::OpenLocationSiblings,
        UiAuditOp::OpenTabOverflow,
        UiAuditOp::OpenNotifications,
        UiAuditOp::OpenProjectionMenu,
        UiAuditOp::OpenSlashMenu,
        UiAuditOp::ToggleFindBar,
        UiAuditOp::OpenCommandPalette,
        UiAuditOp::OpenQuickOpen,
        UiAuditOp::OpenExportDrawer,
        UiAuditOp::OpenGlossaryBrowser,
        UiAuditOp::OpenLocalHistory,
        UiAuditOp::OpenRichEditorMath,
    ];

    for profile in PlatformProfile::ALL {
        let mut h = FullUiHarness::boot(
            (1280.0, 820.0),
            profile == PlatformProfile::MacWindowed,
            true,
        );
        h.rt.apply_platform_profile(profile);

        for op in overlay_ops {
            h.apply_op(UiAuditOp::PeelAllOverlays);
            // Seed BOTH a top-center confirmation toast AND a bottom-right alert toast before
            // opening each overlay to verify Z-order, top-zone dodge, and zero pointer occlusion.
            h.rt.with_tx(|s, tx| {
                let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
                let now = tx.clock();
                w.sub.toasts.push(
                    None,
                    crate::status_chrome::ToastItem {
                        severity: crate::status_chrome::ToastSeverity::Info,
                        title: "已在第 18 行添加书签".to_owned(),
                        description: None,
                        action: None,
                        duration_secs: Some(6.0),
                    },
                    now,
                    Some(tx),
                );
                w.sub.toasts.push(
                    None,
                    crate::status_chrome::ToastItem {
                        severity: crate::status_chrome::ToastSeverity::Warning,
                        title: "同步延迟提醒".to_owned(),
                        description: Some("稍后自动重试".to_owned()),
                        action: None,
                        duration_secs: Some(6.0),
                    },
                    now,
                    Some(tx),
                );
            });
            h.rt.settle();
            assert!(
                h.rt.has_key(crate::status_chrome::TOP_CENTER_TOAST_KEY),
                "top-center toast must be live before opening {op:?} on {}",
                profile.label()
            );

            h.apply_op(op);
            let label = format!("toast-matrix/{}/{op:?}", profile.label());
            if let Err(err) = h.verify_invariants(&label) {
                panic!("{err}");
            }
            assert_escape_peels_to_base(&mut h.rt, 6, &label);
        }
    }
}

#[test]
fn planted_bug_toast_above_popover_caught_by_z_order_oracle() {
    let mut h = FullUiHarness::boot((1280.0, 820.0), false, true);
    h.rt.apply_platform_profile(crate::test_support::PlatformProfile::MacWindowed);
    h.rt.with_tx(|s, tx| {
        let w = s.windows.get_mut(MAIN_WINDOW_KEY).unwrap();
        w.sub.toasts.push(
            None,
            crate::status_chrome::ToastItem {
                severity: crate::status_chrome::ToastSeverity::Info,
                title: "已在第 8 行添加书签".to_owned(),
                description: None,
                action: None,
                duration_secs: Some(6.0),
            },
            tx.clock(),
            Some(tx),
        );
    });
    h.apply_op(UiAuditOp::OpenBookmarksPopover);

    // Baseline must be 100% clean.
    let baseline = audit_runtime(&h.rt);
    baseline.assert_clean("planted-bug-toast-z-order-baseline");

    // Deliberately invert Z-order by moving top-center toast AFTER bookmarks-popover in elements.
    let mut mutated = h.rt.elements();
    let toast_indices: Vec<usize> = mutated
        .iter()
        .enumerate()
        .filter_map(|(idx, el)| {
            matches!(
                el.key.as_deref(),
                Some(crate::status_chrome::TOP_CENTER_TOAST_KEY | "top-center-toast-anchor")
            )
            .then_some(idx)
        })
        .collect();
    assert!(
        !toast_indices.is_empty(),
        "expected live top-center toast element"
    );
    let mut extracted = Vec::new();
    for idx in toast_indices.into_iter().rev() {
        extracted.push(mutated.remove(idx));
    }
    extracted.reverse();
    mutated.extend(extracted);

    let report = audit_elements(&mutated, h.rt.window_viewport());
    assert!(
        report
            .violations
            .iter()
            .any(|v| v.check == "toast_z_order_inversion"),
        "H2b Z-order oracle must catch passive toast mounted above bookmarks-popover, got: {:?}",
        report.violations
    );
}
