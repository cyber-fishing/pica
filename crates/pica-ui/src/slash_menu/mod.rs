//! Inline `/` slash block-insert command palette with uninterrupted CJK IME.
//!
//! Keeps keyboard focus strictly on `EDITOR_KEY` (`blocks_editor_input() == false`)
//! so users can type `/biaoge` or `/gongshi` in Chinese/Japanese/Korean IME,
//! see live filtered candidates anchored to `EDITOR_CARET` while composing,
//! commit via OS IME candidate window without key-hijacking, and confirm with
//! `Enter` / `Tab` or click to replace `/<query>` with a clean Markdown block.

pub(crate) mod view;

use pica_buffer::{
    BufferOffset, Selection, SelectionSet, TextEdit, TextSource as _, Transaction, UndoPolicy,
};
use pica_editor::PaneId;
use pica_markdown::SyntaxKind;
use pica_workspace::DocumentId;
use rune::{Key, KeyEvent, Tx};

use crate::state::{WindowViewMut, WorkbenchRead};

/// Element key of the floating slash-command menu popover.
pub(crate) const SLASH_MENU_KEY: &str = "slash-menu-popover";

/// Block template inserted by the inline `/` slash menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SlashCommandId {
    Heading1,
    Heading2,
    Heading3,
    Table,
    MathBlock,
    Mermaid,
    CodeBlock,
    TaskList,
    BulletList,
    OrderedList,
    Quote,
    Callout,
    FoldSection,
    ProofBlock,
    FoldBlock,
    Bookmark,
    Divider,
}

/// Static catalog entry with English, Chinese, and Pinyin search aliases.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SlashCommandSpec {
    pub id: SlashCommandId,
    pub title_en: &'static str,
    pub title_zh: &'static str,
    pub badge: &'static str,
    pub aliases: &'static [&'static str],
}

pub(crate) const SLASH_COMMANDS: &[SlashCommandSpec] = &[
    SlashCommandSpec {
        id: SlashCommandId::Heading1,
        title_en: "Heading 1",
        title_zh: "一级标题",
        badge: "H1",
        aliases: &[
            "h1",
            "heading1",
            "title",
            "bt1",
            "biaoti1",
            "一级标题",
            "标题",
        ],
    },
    SlashCommandSpec {
        id: SlashCommandId::Heading2,
        title_en: "Heading 2",
        title_zh: "二级标题",
        badge: "H2",
        aliases: &["h2", "heading2", "bt2", "biaoti2", "二级标题", "标题"],
    },
    SlashCommandSpec {
        id: SlashCommandId::Heading3,
        title_en: "Heading 3",
        title_zh: "三级标题",
        badge: "H3",
        aliases: &["h3", "heading3", "bt3", "biaoti3", "三级标题", "标题"],
    },
    SlashCommandSpec {
        id: SlashCommandId::Table,
        title_en: "Table",
        title_zh: "表格",
        badge: "| |",
        aliases: &["table", "tbl", "grid", "bg", "biaoge", "表格"],
    },
    SlashCommandSpec {
        id: SlashCommandId::MathBlock,
        title_en: "Math Block",
        title_zh: "公式块",
        badge: "$$",
        aliases: &[
            "math",
            "latex",
            "formula",
            "eq",
            "gs",
            "gongshi",
            "公式",
            "公式块",
        ],
    },
    SlashCommandSpec {
        id: SlashCommandId::Mermaid,
        title_en: "Mermaid Diagram",
        title_zh: "Mermaid 流程图",
        badge: "◇",
        aliases: &[
            "mermaid",
            "diagram",
            "flow",
            "chart",
            "lct",
            "liuchengtu",
            "流程图",
            "图表",
        ],
    },
    SlashCommandSpec {
        id: SlashCommandId::CodeBlock,
        title_en: "Code Block",
        title_zh: "代码块",
        badge: "</>",
        aliases: &["code", "fence", "snippet", "dm", "daima", "代码", "代码块"],
    },
    SlashCommandSpec {
        id: SlashCommandId::TaskList,
        title_en: "Task List",
        title_zh: "待办列表",
        badge: "☑",
        aliases: &["task", "todo", "check", "db", "daiban", "待办", "任务"],
    },
    SlashCommandSpec {
        id: SlashCommandId::BulletList,
        title_en: "Bullet List",
        title_zh: "无序列表",
        badge: "•",
        aliases: &["bullet", "list", "ul", "lb", "liebiao", "无序列表", "列表"],
    },
    SlashCommandSpec {
        id: SlashCommandId::OrderedList,
        title_en: "Numbered List",
        title_zh: "有序列表",
        badge: "1.",
        aliases: &["number", "ordered", "ol", "yxlb", "youxu", "有序列表"],
    },
    SlashCommandSpec {
        id: SlashCommandId::Quote,
        title_en: "Blockquote",
        title_zh: "引用",
        badge: "❝",
        aliases: &["quote", "blockquote", "yy", "yinyong", "引用"],
    },
    SlashCommandSpec {
        id: SlashCommandId::Callout,
        title_en: "Callout",
        title_zh: "提示块",
        badge: "ℹ",
        aliases: &[
            "callout",
            "note",
            "tip",
            "admonition",
            "ts",
            "tishi",
            "提示",
            "提示块",
        ],
    },
    SlashCommandSpec {
        id: SlashCommandId::FoldSection,
        title_en: "Collapsible Section",
        title_zh: "折叠小节（选读）",
        badge: "▸H",
        aliases: &[
            "fold-section",
            "section",
            "optional",
            "zdxj",
            "xuandu",
            "折叠小节",
            "选读",
        ],
    },
    SlashCommandSpec {
        id: SlashCommandId::ProofBlock,
        title_en: "Proof (Collapsible)",
        title_zh: "证明块（默认折叠）",
        badge: "∎",
        aliases: &[
            "proof",
            "lemma",
            "derivation",
            "zm",
            "zhengming",
            "证明",
            "推导",
        ],
    },
    SlashCommandSpec {
        id: SlashCommandId::FoldBlock,
        title_en: "Fold Block",
        title_zh: "折叠块",
        badge: "▸",
        aliases: &[
            "fold",
            "details",
            "collapse",
            "zd",
            "zhedie",
            "折叠",
            "折叠块",
        ],
    },
    SlashCommandSpec {
        id: SlashCommandId::Bookmark,
        title_en: "Toggle Line Bookmark",
        title_zh: "切换当前行书签",
        badge: "🔖",
        aliases: &["bookmark", "mark", "sq", "shuqian", "书签"],
    },
    SlashCommandSpec {
        id: SlashCommandId::Divider,
        title_en: "Divider",
        title_zh: "分割线",
        badge: "—",
        aliases: &["divider", "hr", "rule", "line", "fgx", "fenge", "分割线"],
    },
];

/// Per-window transient state for the inline `/` slash command menu.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SlashMenuState {
    open: bool,
    pub(crate) doc_id: Option<DocumentId>,
    pub(crate) pane_id: Option<PaneId>,
    pub(crate) slash_offset: BufferOffset,
    pub(crate) selected: usize,
}

impl SlashMenuState {
    #[must_use]
    pub(crate) const fn is_open(&self) -> bool {
        self.open
    }

    pub(crate) fn close(&mut self) {
        self.open = false;
        self.doc_id = None;
        self.pane_id = None;
        self.selected = 0;
    }

    pub(crate) fn open_at(
        &mut self,
        doc_id: DocumentId,
        pane_id: PaneId,
        slash_offset: BufferOffset,
    ) {
        self.open = true;
        self.doc_id = Some(doc_id);
        self.pane_id = Some(pane_id);
        self.slash_offset = slash_offset;
        self.selected = 0;
    }
}

/// Filters [`SLASH_COMMANDS`] against `query` (matching English, Chinese, and Pinyin aliases).
#[must_use]
pub(crate) fn filter_commands(query: &str) -> Vec<&'static SlashCommandSpec> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return SLASH_COMMANDS.iter().collect();
    }
    let mut exact_prefix = Vec::new();
    let mut substring = Vec::new();
    for spec in SLASH_COMMANDS {
        let hit_prefix = spec.title_en.to_ascii_lowercase().starts_with(&q)
            || spec.title_zh.starts_with(query.trim())
            || spec
                .aliases
                .iter()
                .any(|a| a.starts_with(&q) || a.starts_with(query.trim()));
        if hit_prefix {
            exact_prefix.push(spec);
            continue;
        }
        let hit_sub = spec.title_en.to_ascii_lowercase().contains(&q)
            || spec.title_zh.contains(query.trim())
            || spec
                .aliases
                .iter()
                .any(|a| a.contains(&q) || a.contains(query.trim()));
        if hit_sub {
            substring.push(spec);
        }
    }
    exact_prefix.extend(substring);
    exact_prefix
}

/// Computes the active live query string (`committed_after_slash + ime_preedit`)
/// when `slash_menu` is open on the current document and pane.
#[must_use]
pub(crate) fn active_query_for(
    doc: &pica_editor::DocumentSession,
    pane: &pica_editor::PaneState,
    menu: &SlashMenuState,
    preedit: Option<&str>,
) -> Option<String> {
    if !menu.is_open() {
        return None;
    }
    let sel = pane.selections().primary();
    if !sel.is_empty() {
        return None;
    }
    let slash_start = menu.slash_offset.get();
    let caret = sel.head.get();
    let doc_len = doc.text().end().get();
    if slash_start >= doc_len || caret <= slash_start || caret > doc_len {
        return None;
    }
    let slice = doc
        .text()
        .slice(BufferOffset::new(slash_start)..BufferOffset::new(caret));
    if !slice.starts_with('/') || slice.contains('\n') || slice.contains('\r') {
        return None;
    }
    let mut query = slice[1..].to_owned();
    if let Some(comp) = preedit {
        query.push_str(comp);
    }
    if query.chars().count() > 28 {
        return None;
    }
    Some(query)
}

/// Intercepts navigation/confirm keys when the slash menu is open and the OS
/// IME is **not** actively composing. While `composition_text().is_some()`,
/// always returns `false` so OS IME candidate selection stays 100% uninterrupted.
pub(crate) fn handle_key_before_editor(
    state: &mut WindowViewMut<'_>,
    event: &KeyEvent,
    tx: &mut Tx,
) -> bool {
    if !state.window.sub.slash_menu.is_open() {
        return false;
    }
    if state.composition_text().is_some() {
        return false;
    }
    if event.mods.cmd || event.mods.ctrl || event.mods.alt || event.mods.logo {
        return false;
    }
    let Some(doc_id) = state.active_document() else {
        state.window.sub.slash_menu.close();
        return false;
    };
    let query = {
        let Some((doc, pane)) = state.document_and_pane(doc_id) else {
            state.window.sub.slash_menu.close();
            return false;
        };
        active_query_for(doc, pane, &state.window.sub.slash_menu, None)
    };
    let Some(query) = query else {
        state.window.sub.slash_menu.close();
        return false;
    };
    let items = filter_commands(&query);
    match event.key {
        Key::Escape => {
            state.window.sub.slash_menu.close();
            true
        }
        Key::Down if !items.is_empty() => {
            let next = (state.window.sub.slash_menu.selected + 1) % items.len();
            state.window.sub.slash_menu.selected = next;
            true
        }
        Key::Up if !items.is_empty() => {
            let cur = state.window.sub.slash_menu.selected.min(items.len() - 1);
            state.window.sub.slash_menu.selected = if cur == 0 { items.len() - 1 } else { cur - 1 };
            true
        }
        Key::Enter | Key::Tab if !items.is_empty() => {
            let idx = state.window.sub.slash_menu.selected.min(items.len() - 1);
            let cmd = items[idx].id;
            let inserted = execute_command(state, cmd);
            if inserted {
                tx.instant();
            }
            inserted
        }
        _ => false,
    }
}

/// Synchronizes `slash_menu` state after plain text input, IME preedit/commit,
/// backspace, or caret motion.
pub(crate) fn sync_after_input(state: &mut WindowViewMut<'_>, just_typed_slash: bool) {
    let Some(doc_id) = state.active_document() else {
        state.window.sub.slash_menu.close();
        return;
    };
    let Some(pane_id) = state.window.active_pane_id(doc_id) else {
        state.window.sub.slash_menu.close();
        return;
    };
    if state.is_read_only() || !state.document_path(doc_id).is_none_or(|p| p.is_markdown()) {
        state.window.sub.slash_menu.close();
        return;
    }

    if just_typed_slash && state.composition_text().is_none() {
        let should_open = state.document_and_pane(doc_id).and_then(|(doc, pane)| {
            let sel = pane.selections().primary();
            if !sel.is_empty() || sel.head.get() == 0 {
                return None;
            }
            let slash_pos = BufferOffset::new(sel.head.get() - 1);
            if doc.text().slice(slash_pos..sel.head) != "/" {
                return None;
            }
            if let Some(blk_idx) = doc.syntax().top_level_index_at(slash_pos)
                && matches!(
                    doc.syntax().top_level_kind(blk_idx),
                    Some(
                        SyntaxKind::FencedCodeBlock
                            | SyntaxKind::IndentedCodeBlock
                            | SyntaxKind::MathBlock
                            | SyntaxKind::Table
                            | SyntaxKind::Frontmatter
                            | SyntaxKind::HtmlBlock
                    )
                )
            {
                return None;
            }
            // Only open when `/` is the first non-whitespace token on its line.
            let line_start = find_line_start(doc.text(), slash_pos.get());
            let prefix = doc.text().slice(BufferOffset::new(line_start)..slash_pos);
            prefix
                .chars()
                .all(|c| c == ' ' || c == '\t')
                .then_some(slash_pos)
        });
        if let Some(slash_pos) = should_open {
            state
                .window
                .sub
                .slash_menu
                .open_at(doc_id, pane_id, slash_pos);
            return;
        }
    }

    if !state.window.sub.slash_menu.is_open() {
        return;
    }
    if state.window.sub.slash_menu.doc_id != Some(doc_id)
        || state.window.sub.slash_menu.pane_id != Some(pane_id)
    {
        state.window.sub.slash_menu.close();
        return;
    }
    let preedit = state.composition_text().map(str::to_owned);
    let keep = state.document_and_pane(doc_id).and_then(|(doc, pane)| {
        let q = active_query_for(doc, pane, &state.window.sub.slash_menu, preedit.as_deref())?;
        let matches = filter_commands(&q);
        // Keep open while IME is actively composing even if raw pinyin is mid-word;
        // once committed with whitespace and zero matches, auto-dismiss cleanly.
        if matches.is_empty() && preedit.is_none() && (q.contains(' ') || q.chars().count() > 8) {
            return None;
        }
        Some(matches.len())
    });
    match keep {
        Some(len) => {
            if len == 0 || state.window.sub.slash_menu.selected >= len {
                state.window.sub.slash_menu.selected = 0;
            }
        }
        None => state.window.sub.slash_menu.close(),
    }
}

/// Replaces `/<query>` with the selected block template in one undoable transaction.
pub(crate) fn execute_command(state: &mut WindowViewMut<'_>, cmd: SlashCommandId) -> bool {
    let menu = state.window.sub.slash_menu.clone();
    state.window.sub.slash_menu.close();
    if !menu.is_open() || state.is_read_only() {
        return false;
    }
    let (Some(doc_id), Some(pane_id)) = (menu.doc_id, menu.pane_id) else {
        return false;
    };
    state.ime_cancel();
    let (template, caret_delta) = command_template(cmd);
    let tx_opt = state.document_and_pane(doc_id).and_then(|(doc, pane)| {
        let end = pane.selections().primary().head;
        let start = menu.slash_offset;
        if start > end || end > doc.text().end() {
            return None;
        }
        let caret = BufferOffset::new(start.get() + caret_delta);
        Some(
            Transaction::new(vec![TextEdit::replace(start..end, template)])
                .with_selection(SelectionSet::single(Selection::caret(caret)))
                .with_undo_policy(UndoPolicy::Boundary),
        )
    });
    let Some(edit_tx) = tx_opt else {
        return false;
    };
    let ts = crate::state::monotonic_now_timestamp();
    if let Some(doc) = state.workspace.document_mut(doc_id)
        && doc.commit(Some(pane_id), &edit_tx, None, ts).is_ok()
    {
        state.note_document_mutated(doc_id);
        if cmd == SlashCommandId::Bookmark {
            toggle_bookmark_at_offset(state, doc_id, menu.slash_offset);
        }
        return true;
    }
    false
}

fn toggle_bookmark_at_offset(
    state: &mut WindowViewMut<'_>,
    doc_id: DocumentId,
    offset: BufferOffset,
) {
    let Some(doc) = state.workspace.document(doc_id) else {
        return;
    };
    let clamped = BufferOffset::new(offset.get().min(doc.text().len()));
    let target_line = doc.text().offset_to_point(clamped).row as usize + 1;
    let use_sidecar = state.window.sub.session_mode.is_workspace()
        && state.window.sub.sidecar.for_document(doc_id).is_some();
    let existing = if let Some(sc) = state.window.sub.sidecar.for_document(doc_id) {
        sc.bookmarks.clone()
    } else {
        state
            .window
            .sub
            .ephemeral_bookmarks
            .get(&doc_id)
            .map_or_else(Vec::new, |r| {
                pica_workspace::resolve_bookmarks(r, doc.text())
            })
    };
    let matching_ids: Vec<String> = existing
        .iter()
        .filter(|b| b.line == target_line)
        .map(|b| b.record.id.clone())
        .collect();
    if !matching_ids.is_empty() {
        if use_sidecar && let Some(path) = state.workspace.document_path(doc_id) {
            let target = crate::sidecar_host::SidecarDocRef {
                doc_id,
                doc_rel: path.as_str(),
                doc,
            };
            for id in &matching_ids {
                let _ = state.window.sub.sidecar.delete_bookmark(target, id);
            }
        } else if let Some(list) = state.window.sub.ephemeral_bookmarks.get_mut(&doc_id) {
            list.retain(|b| !matching_ids.iter().any(|id| id == &b.id));
        }
        if state
            .window
            .sub
            .last_bookmark_id
            .get(&doc_id)
            .is_some_and(|last| matching_ids.iter().any(|id| id == last))
        {
            state.window.sub.last_bookmark_id.remove(&doc_id);
        }
        return;
    }
    let now_ms = pica_workspace::sidecar::now_unix_ms();
    let seed = format!("{doc_id:?}:{target_line}:{now_ms}");
    let id = format!("bm-{}", &pica_workspace::sha1_hex(seed.as_bytes())[..12]);
    let record =
        pica_workspace::build_line_bookmark_record(id.clone(), target_line, doc.text(), now_ms);
    if use_sidecar && let Some(path) = state.workspace.document_path(doc_id) {
        let target = crate::sidecar_host::SidecarDocRef {
            doc_id,
            doc_rel: path.as_str(),
            doc,
        };
        let _ = state.window.sub.sidecar.set_bookmark(target, record);
    } else {
        state
            .window
            .sub
            .ephemeral_bookmarks
            .entry(doc_id)
            .or_default()
            .push(record);
    }
    state.window.sub.last_bookmark_id.insert(doc_id, id);
}

fn command_template(cmd: SlashCommandId) -> (&'static str, usize) {
    match cmd {
        SlashCommandId::Heading1 => ("# ", 2),
        SlashCommandId::Heading2 => ("## ", 3),
        SlashCommandId::Heading3 => ("### ", 4),
        SlashCommandId::Table => ("| Column 1 | Column 2 |\n| --- | --- |\n|  |  |\n", 2),
        SlashCommandId::MathBlock => ("$$\n\n$$\n", 3),
        SlashCommandId::Mermaid => ("```mermaid\ngraph TD\n    A --> B\n```\n", 11),
        SlashCommandId::CodeBlock => ("```\n\n```\n", 4),
        SlashCommandId::TaskList => ("- [ ] ", 6),
        SlashCommandId::BulletList => ("- ", 2),
        SlashCommandId::OrderedList => ("1. ", 3),
        SlashCommandId::Quote => ("> ", 2),
        SlashCommandId::Callout => ("> [!NOTE]\n> ", 12),
        SlashCommandId::FoldSection => ("###  <!-- fold -->\n\n", 4),
        SlashCommandId::ProofBlock => {
            let tpl = "> [!PROOF]- 证明（选读）\n> ";
            (tpl, tpl.len())
        }
        SlashCommandId::FoldBlock => (":::fold 选读详情\n\n:::\n", ":::fold 选读详情\n".len()),
        SlashCommandId::Bookmark => ("", 0),
        SlashCommandId::Divider => ("---\n\n", 5),
    }
}

fn find_line_start(rope: &pica_buffer::Rope, offset: usize) -> usize {
    let clamped = offset.min(rope.end().get());
    let row = rope.offset_to_point(BufferOffset::new(clamped)).row;
    rope.line_range(row).map_or(0, |r| r.start.get())
}
