#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use crate::layout_audit::audit_runtime;
use crate::style_customizer::SyntaxStyleTarget;
use crate::syntax_studio::{STUDIO_CANCEL_KEY, STUDIO_CLOSE_KEY, STUDIO_SAVE_KEY, StudioSelection};
use crate::test_support::{TestRuntime, TestWorkbench};

fn note(md: &str) -> TestRuntime {
    TestWorkbench::new()
        .unwatched()
        .with_file("课程.md", md)
        .enable_all_plugins()
        .open_markdown("课程.md")
        .live()
        .boot_strict((1350.0, 860.0), false)
}

#[test]
fn frontmatter_new_live_notes_start_in_the_body_and_restore_source_intent() {
    use crate::state::MAIN_WINDOW_KEY;
    for (header, body) in [
        (
            "---\ntitle: 海洋\ndraft: true\n---\n",
            "# 记录\n".to_owned(),
        ),
        (
            "+++\r\ntitle = '海洋'\r\n+++\r\n",
            "\r\n记录\r\n".repeat(82),
        ),
        ("---\ntitle: 海洋\n---\n", String::new()),
    ] {
        let md = format!("{header}{body}");
        let mut rt = TestWorkbench::new()
            .unwatched()
            .with_file("study.md", &md)
            .with_file("other.md", "第二篇\n")
            .enable_all_plugins()
            .boot_strict((1300., 730.), false);
        let open = |rt: &mut TestRuntime, path: &str| {
            rt.with_tx(|s, tx| {
                crate::workbench_host::open_workspace_path(s, MAIN_WINDOW_KEY, path, false, tx)
                    .unwrap()
            });
            rt.settle_frames(4);
        };
        open(&mut rt, "study.md");
        let id = rt.active_doc();
        assert_eq!(rt.caret_head(id), header.len());
        assert!(rt.has_key("frontmatter-card"), "{header}");
        rt.press_key(rune::Key::Text("N".into()));
        assert_eq!(rt.active_text(), format!("{header}N{body}"));
        rt.press_cmd('z');
        assert_eq!(rt.active_text(), md);
        rt.click_settle("frontmatter-header");
        rt.click_settle("frontmatter-edit-source");
        assert!(rt.has_key("inspector-return-to-body"));
        assert!(!rt.has_key("selection-bold"));
        let value = md.find("海洋").unwrap();
        rt.select_range(value..value + "海洋".len());
        assert!(!rt.has_key("frontmatter-card"));
        assert!(!rt.has_key("selection-bold"));
        assert!(rt.has_key("inspector-return-to-body"));
        rt.press_key(rune::Key::Text("陆地".into()));
        assert_eq!(rt.active_text(), md.replacen("海洋", "陆地", 1));
        rt.press_cmd('z');
        rt.select_range(value..md.len());
        assert!(!rt.has_key("selection-bold"));
        rt.place_caret_at("海洋");
        let at = rt.caret_head(id);
        open(&mut rt, "other.md");
        open(&mut rt, "study.md");
        assert_eq!(rt.caret_head(id), at);
        assert!(!rt.has_key("frontmatter-card"));
        rt.click_settle("inspector-return-to-body");
        assert_eq!(rt.caret_head(id), header.len());
        assert!(rt.has_key("frontmatter-card"));
        assert_eq!(rt.active_text(), md);
    }
}

#[test]
fn repeated_image_width_and_reset_are_scoped_and_undoable() {
    let md = "# 图\n\n![对照](chart.png) 和 ![实验](chart.png)\n";
    let mut rt = note(md);
    rt.place_caret_at("实验");
    rt.click_frame("inspector-image-preset-50");
    assert_eq!(rt.active_text(), md.replace("实验", "实验|50%"));
    rt.click_frame("inspector-image-preset-75");
    assert_eq!(rt.active_text(), md.replace("实验", "实验|75%"));
    rt.click_frame("inspector-image-preset-0");
    assert_eq!(rt.active_text(), md);
    assert!(rt.state.undo());
    assert_eq!(rt.active_text(), md.replace("实验", "实验|75%"));
}

#[test]
fn table_insertion_uses_the_active_cell_and_existing_undo_stack() {
    let md = "# 表\n\n| 实验 | 得分 |\n| --- | --- |\n| A | 10 |\n| B | 20 |\n";
    let mut rt = note(md);
    assert!(!rt.has_key("inspector-table"));
    rt.place_caret_at("10");
    assert!(rt.has_key("inspector-table"));
    rt.click_frame("inspector-add-row");
    let result = rt.active_text();
    assert_eq!(result.lines().count(), md.lines().count() + 1);
    assert!(result.lines().last().unwrap().contains("20"));
    assert!(rt.state.undo());
    rt.place_caret_at("10");
    rt.click_frame("inspector-add-column");
    assert_eq!(
        rt.active_text()
            .lines()
            .nth(2)
            .unwrap()
            .matches('|')
            .count(),
        4
    );
    assert!(rt.state.undo());
    assert_eq!(rt.active_text(), md);
}

#[test]
fn format_and_style_inspectors_use_selected_syntax_without_editing_the_note() {
    let md = "# 课程\n\n## 第二讲\n\n理解 **策略** 和 *奖励*。\n";
    let mut rt = note(md);
    rt.place_caret_at("策略");
    rt.click_frame("inspector-style");
    assert_eq!(
        rt.main_win().syntax_studio.selection,
        StudioSelection::Builtin(SyntaxStyleTarget::Strong)
    );
    assert!(rt.has_key("syntax-studio-active-note-stage"));
    assert!(!rt.has_key("syntax-studio-library-col"));
    rt.click_frame("studio-fg-coral");
    assert!(rt.main_win().syntax_studio.is_dirty());
    assert_eq!(
        rt.main_win()
            .syntax_studio
            .draft_global
            .styles
            .strong
            .color
            .as_deref(),
        Some("coral")
    );
    assert_eq!(rt.active_text(), md);
    audit_runtime(&rt).assert_clean("focused-style-inline");
    rt.click_frame(STUDIO_CANCEL_KEY);
    assert!(!rt.main_win().syntax_studio.is_dirty());
    rt.click_frame(STUDIO_CLOSE_KEY);
    rt.place_caret_at("第二讲");
    rt.click_frame("inspector-style");
    assert_eq!(
        rt.main_win().syntax_studio.selection,
        StudioSelection::Builtin(SyntaxStyleTarget::H2)
    );
    rt.click_frame("studio-fg-violet");
    rt.click_frame(STUDIO_SAVE_KEY);
    assert!(!rt.main_win().syntax_studio.is_dirty());
    assert_eq!(
        rt.main_win()
            .settings_panel
            .applied_settings()
            .styles
            .h2
            .color
            .as_deref(),
        Some("violet")
    );
    rt.click_frame("inspector-all-styles");
    assert!(rt.has_key("syntax-studio-library-col"));
    rt.click_frame(STUDIO_CLOSE_KEY);
    assert_eq!(rt.active_text(), md);
}

#[test]
fn literal_code_has_no_markdown_controls_and_regular_selection_can_be_highlighted() {
    let md = "# 标题\n\n```md\n![不是图片](a.png)\n```\n\n正文测试\n";
    let mut rt = note(md);
    rt.place_caret_at("不是图片");
    assert!(!rt.has_key("inspector-image"));
    assert!(!rt.has_key("inspector-format"));
    let start = md.find("正文").unwrap();
    rt.select_range(start..start + "正文".len());
    rt.click_frame("inspector-format");
    rt.click_frame("selection-highlight");
    assert_eq!(rt.active_text(), md.replace("正文", "==正文=="));
    assert!(rt.state.undo());
    assert_eq!(rt.active_text(), md);
}

#[test]
fn html_width_reset_preserves_other_properties_and_reading_hides_controls() {
    let md = "# 插图\n\n<img alt='图像' src='chart.png' style='width:50%;height:auto' />\n";
    let mut rt = note(md);
    rt.place_caret_at("图像");
    rt.click_frame("inspector-image-preset-0");
    assert_eq!(rt.active_text(), md.replace("width:50%;", ""));
    assert!(rt.has_key("selection-comment"));
    rt.set_projection(pica_editor::ProjectionPolicy::Reading);
    assert!(!rt.has_key("inspector-image"));
    assert!(!rt.has_key("inspector-format"));
    rt.set_projection(pica_editor::ProjectionPolicy::RawSource);
    assert!(!rt.has_key("inspector-image"));
    assert!(!rt.has_key("inspector-style"));
}

#[test]
fn resizing_a_collapsed_reference_keeps_the_original_reference_key() {
    let md = "# 图\n\n![曲线][]\n\n[曲线]: images/rl.png\n";
    let mut rt = note(md);
    rt.place_caret_at("曲线");
    rt.click_frame("inspector-image-preset-50");
    assert_eq!(
        rt.active_text(),
        md.replace("![曲线][]", "![曲线|50%][曲线]")
    );
    assert!(rt.has_key("inspector-image"));
    assert!(rt.state.undo());
    assert_eq!(rt.active_text(), md);
}

#[test]
fn active_syntax_resolves_every_builtin_style_from_the_note() {
    use SyntaxStyleTarget as T;
    use pica_buffer::BufferOffset;

    let md = "# 一级\n\n## 二级\n\n### 三级\n\n普通 **重点** *斜体* `行内` [网页](doc.md) ~~删除~~ ==高亮==\n\n> 引用\n\n> [!NOTE]\n> 提示\n\n```rust\nlet x = 1;\n```\n\n| 表头 | 值 |\n| --- | --- |\n| 行 | 1 |\n\n$$\nx+y\n$$\n";
    let rt = note(md);
    let doc = rt.state.workspace.document(rt.active_doc()).unwrap();
    for (needle, style) in [
        ("一级", T::H1),
        ("二级", T::H2),
        ("三级", T::H3),
        ("普通", T::Paragraph),
        ("重点", T::Strong),
        ("斜体", T::Emphasis),
        ("行内", T::InlineCode),
        ("网页", T::Link),
        ("删除", T::Strikethrough),
        ("高亮", T::Highlight),
        ("引用", T::Quote),
        ("提示", T::Callout),
        ("let x", T::CodeBlock),
        ("表头", T::Table),
        ("x+y", T::MathBlock),
    ] {
        let at = md.find(needle).unwrap();
        let range = BufferOffset::new(at)..BufferOffset::new(at + needle.len());
        assert_eq!(
            super::context::resolve(doc, &range).style,
            Some(style),
            "{needle}"
        );
    }
}

fn copy_excerpt(rt: &mut TestRuntime) -> String {
    let id = rt.active_doc();
    rt.main_win_mut()
        .agent_instructions
        .get_mut(&id)
        .unwrap()
        .text = "Check this excerpt".into();
    rt.step();
    rt.click_settle("agent-copy");
    let copy = rt
        .take_copy_request()
        .expect("the preview copies on request");
    copy.content()
        .text()
        .splitn(4, '\n')
        .nth(3)
        .unwrap()
        .to_owned()
}

#[test]
fn agent_preview_limits_the_excerpt_to_the_current_object() {
    let md = "# Private\n\n![图示](private.svg)\n\n| A | B |\n|---|---|\n| 123 | secret |\n";
    let mut rt = note(md);
    for (needle, expected) in [("图示", "图示"), ("123", "123")] {
        rt.place_caret_at(needle);
        rt.click_settle("agent-prepare");
        audit_runtime(&rt).assert_clean("agent draft");
        assert_eq!(copy_excerpt(&mut rt), expected);
    }
    let at = md.find("123").unwrap();
    rt.select_range(at..at + 2);
    rt.click_settle("agent-prepare");
    assert_eq!(copy_excerpt(&mut rt), "12");
    rt.select_range(2..9);
    rt.click_settle("agent-prepare");
    assert_eq!(copy_excerpt(&mut rt), "Private");
    rt.click_settle("agent-prepare");
    rt.place_caret_at("secret");
    assert!(!rt.has_key("agent-excerpt"));
}

#[test]
fn selection_tools_are_scoped_to_text_and_return_to_the_document() {
    let md = "探索率与奖励";
    for width in [176., 244., 288.] {
        let mut rt = note(md);
        rt.main_win_mut().outline_inspector_width = width;
        rt.select_range(0.."探索率".len());
        rt.settle();
        for key in [
            "selection-bold",
            "selection-italic",
            "selection-comment",
            "selection-search",
            "agent-prepare",
            "actions-query",
        ] {
            assert!(rt.has_key(key), "{key}");
        }
        for key in [
            "history-open-btn",
            "inspector-style",
            "desk-artifacts",
            "desk-review",
            "desk-all",
            "selection-code",
        ] {
            assert!(!rt.has_key(key), "{key}");
        }
        audit_runtime(&rt).assert_clean("selected text");
        rt.click_settle("inspector-format");
        audit_runtime(&rt).assert_clean("more formatting");
        rt.click_settle("selection-italic");
        assert_eq!(rt.active_text(), "*探索率*与奖励");
        assert!(rt.element(crate::view::EDITOR_KEY).focused);
        rt.press_cmd('z');
        rt.place_caret_at("奖励");
        assert_eq!(rt.active_text(), md);
        assert!(!rt.has_key("agent-prepare"));
        assert!(rt.has_key("inspector-style") && rt.has_key("desk-all"));
        assert!(!rt.has_key("selection-code"));
    }
}

#[test]
fn selection_toolbar_keeps_text_selected_across_formatting_and_undo() {
    let mut rt = note("到海边。潮水退去，礁石");
    rt.select_range("到".len().."到海边。潮水退去，".len());
    rt.click_settle("selection-bold");
    rt.click_settle("selection-italic");
    assert_eq!(rt.active_text(), "到***海边。潮水退去，***礁石");
    rt.press_cmd('z');
    assert_eq!(rt.active_text(), "到**海边。潮水退去，**礁石");
    rt.press_cmd('z');
    assert_eq!(rt.active_text(), "到海边。潮水退去，礁石");
}

#[test]
fn nested_formatting_marks_both_toggles_without_changing_the_style_target() {
    use pica_buffer::BufferOffset;
    let md = "**bold *both* text**";
    let rt = note(md);
    let doc = rt.state.workspace.document(rt.active_doc()).unwrap();
    let ctx = super::context::resolve(doc, &(BufferOffset::new(8)..BufferOffset::new(12)));
    assert_eq!(ctx.style, Some(SyntaxStyleTarget::Emphasis));
    assert!(ctx.inline.contains(&SyntaxStyleTarget::Strong));
    assert!(ctx.inline.contains(&SyntaxStyleTarget::Emphasis));
}

#[test]
fn large_agent_preview_preserves_instruction_when_switching_tabs_and_copies_exact_selection() {
    let content = "多次测量 🙂 和 e\u{301} 的数据。\n\n".repeat(1600);
    let md = format!("# Top\n\n{content}unselected");
    let mut rt = note(&md);
    rt.select_range(7..7 + content.len());
    rt.click_settle("agent-prepare");
    let visible = rt.keys_with_prefix("agent-excerpt-row-");
    assert!(!visible.is_empty() && visible.len() < 20, "{visible:?}");
    audit_runtime(&rt).assert_clean("large agent excerpt");
    let id = rt.active_doc();
    rt.press_key(rune::Key::Text("Check this excerpt".into()));
    rt.click_settle("desk-outline");
    rt.click_settle("inspector-tab-actions");
    assert!(rt.has_key("agent-instruction"));
    assert_eq!(
        rt.main_win().agent_instructions[&id].text,
        "Check this excerpt"
    );
    assert!(rt.take_copy_request().is_none());
    assert_eq!(copy_excerpt(&mut rt), content);
    assert!(!rt.main_win().agent_instructions.contains_key(&id));
    assert_eq!(rt.active_text(), md);
}
