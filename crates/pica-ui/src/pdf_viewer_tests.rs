use super::*;
use pica_workspace::WorkspaceSession;
use rune::{Cx, Env, Mods, Runtime};
use tempfile::TempDir;

const TEST_RESOURCES: &str = "<< /Font << /F1 << /Type /Font /Subtype /Type1 \
     /BaseFont /Helvetica /Encoding /WinAnsiEncoding >> /F2 5 0 R >> >>";

const TEST_TO_UNICODE: &str = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
    /CMapName /Adobe-Identity-UCS def /CMapType 2 def \
    1 begincodespacerange <0000> <FFFF> endcodespacerange \
    2 beginbfchar <0001> <4F60> <0002> <597D> endbfchar \
    endcmap CMapName currentdict /CMap defineresource pop end end";

/// Minimal valid multi-page PDF fixture with Helvetica text, CJK ToUnicode font,
/// internal GoTo link, and external URI links (no external files required).
pub(crate) fn build_fixture_pdf(pages: &[(&str, &str)]) -> Vec<u8> {
    let kids = (0..pages.len())
        .map(|i| format!("{} 0 R", 7 + i * 2))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        format!(
            "<< /Length {} >>\nstream\n{TEST_TO_UNICODE}\nendstream",
            TEST_TO_UNICODE.len()
        ),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Arial \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /DW 1000 >>"
            .to_owned(),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Arial /Encoding /Identity-H \
         /DescendantFonts [4 0 R] /ToUnicode 3 0 R >>"
            .to_owned(),
        "<< >>".to_owned(),
    ];
    for (idx, (content, annots)) in pages.iter().enumerate() {
        let content_id = 8 + idx * 2;
        let annot_entry = if annots.is_empty() {
            String::new()
        } else {
            format!(" /Annots [{annots}]")
        };
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] \
             /Resources {TEST_RESOURCES} /Contents {content_id} 0 R{annot_entry} >>"
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }

    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    bytes
}

fn workspace_pdf_fixture(pages: &[(&str, &str)]) -> (TempDir, PathBuf, WorkspacePath, Vec<u8>) {
    let dir = TempDir::new().expect("temp dir");
    let bytes = build_fixture_pdf(pages);
    let file_path = dir.path().join("guide.pdf");
    std::fs::write(&file_path, &bytes).expect("write pdf");
    let session = WorkspaceSession::open(dir.path(), pica_workspace::WorkspaceConfig::default())
        .expect("open workspace");
    let ws_path = session.resolve("guide.pdf").expect("resolve pdf");
    (dir, session.root().to_path_buf(), ws_path, bytes)
}

fn wait_until(mut predicate: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !predicate() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for background PDF task"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn zoom_mode_math_clamps_steps_pinches_and_formats_labels() {
    assert_eq!(PdfZoomMode::clamp_scale(0.01), MIN_ZOOM);
    assert_eq!(PdfZoomMode::clamp_scale(99.0), MAX_ZOOM);
    assert_eq!(PdfZoomMode::clamp_scale(f32::NAN), 1.0);
    assert_eq!(PdfZoomMode::clamp_scale(f32::INFINITY), 1.0);

    let page = (200.0, 400.0);
    assert!((PdfZoomMode::FitWidth.scale((232.0, 100.0), 16.0, page) - 1.0).abs() < 1e-5);
    assert!((PdfZoomMode::FitPage.scale((1000.0, 432.0), 16.0, page) - 1.0).abs() < 1e-5);
    assert!((PdfZoomMode::FitPage.scale((232.0, 2000.0), 16.0, page) - 1.0).abs() < 1e-5);

    assert_eq!(
        PdfZoomMode::zoom_in(MAX_ZOOM),
        PdfZoomMode::Custom(MAX_ZOOM)
    );
    assert_eq!(
        PdfZoomMode::zoom_out(MIN_ZOOM),
        PdfZoomMode::Custom(MIN_ZOOM)
    );
    assert_eq!(PdfZoomMode::zoom_in(1.0), PdfZoomMode::Custom(1.25));
    assert_eq!(PdfZoomMode::zoom_out(1.25), PdfZoomMode::Custom(1.0));
    assert_eq!(PdfZoomMode::pinch_scale(1.0, 0.2), PdfZoomMode::Custom(1.2));
    assert_eq!(
        PdfZoomMode::pinch_scale(1.0, -5.0),
        PdfZoomMode::Custom(MIN_ZOOM)
    );
    assert_eq!(PdfZoomMode::reset(), PdfZoomMode::FitWidth);
    assert_eq!(PdfZoomMode::fit_page(), PdfZoomMode::FitPage);
    assert_eq!(PdfZoomMode::FitWidth.toggle_fit(), PdfZoomMode::FitPage);
    assert_eq!(PdfZoomMode::FitPage.toggle_fit(), PdfZoomMode::FitWidth);
    assert_eq!(PdfZoomMode::Custom(1.5).toggle_fit(), PdfZoomMode::FitWidth);
    assert_eq!(PdfZoomMode::Custom(1.5).percent(1.0), 150);
    assert!(PdfZoomMode::Custom(1.5).percent_label(1.0).contains("150"));
}

#[test]
fn goto_state_validates_one_based_bounds_and_rejects_non_ascii_inputs() {
    assert_eq!(PdfGoToState::parse_page("1", 10), Some(1));
    assert_eq!(PdfGoToState::parse_page(" 10 ", 10), Some(10));
    assert_eq!(PdfGoToState::parse_page("0", 10), None);
    assert_eq!(PdfGoToState::parse_page("11", 10), None);
    assert_eq!(PdfGoToState::parse_page("-2", 10), None);
    assert_eq!(PdfGoToState::parse_page("", 10), None);
    assert_eq!(PdfGoToState::parse_page("第2页", 10), None);
    assert_eq!(PdfGoToState::parse_page("2️⃣", 10), None);
    assert_eq!(PdfGoToState::parse_page("1", 0), None);

    let mut goto = PdfGoToState::new();
    goto.open(3);
    assert!(goto.is_open());
    assert_eq!(goto.input_text(), "3");
    assert_eq!(goto.validate(5), Some(3));
    assert!(goto.error().is_none());

    goto.set_input("99");
    assert_eq!(goto.validate(5), None);
    assert!(goto.error().is_some());
    goto.close();
    assert!(!goto.is_open());
    assert!(goto.error().is_none());
}

#[test]
fn raster_cache_enforces_byte_budget_pins_and_generation_fencing() {
    let img_cache = ImageCache::new(Arc::new(|| {}));
    let tiny_img = || img_cache.rgba(1, 1, vec![255, 255, 255, 255]);

    let mut cache = PdfPageCache::with_budget(100);
    cache.reset_document(1);

    let k0 = RasterKey::new(1, 0, 0, 1.0);
    let k1 = RasterKey::new(1, 0, 1, 1.0);
    let k2 = RasterKey::new(1, 0, 2, 1.0);
    assert!(cache.finish(k0, Ok((tiny_img(), 60))));
    assert!(cache.finish(k1, Ok((tiny_img(), 60))));
    // Exceeded 100-byte budget -> oldest unpinned entry (k0) was evicted.
    assert_eq!(cache.entry_count(), 1);
    assert_eq!(cache.total_bytes(), 60);
    assert!(!cache.has_exact(0, 1.0));
    assert!(cache.has_exact(1, 1.0));

    // Pinned entry survives even when over budget.
    cache.pin([k1]);
    assert!(cache.finish(k2, Ok((tiny_img(), 60))));
    assert!(cache.has_exact(1, 1.0));
    assert!(!cache.has_exact(2, 1.0));

    // Zoom generation fence rejects stale zoom completions while keeping same-doc fallback.
    cache.invalidate_zoom();
    assert_eq!(cache.zoom_generation(), 1);
    assert!(
        cache.pixels_for(1, 2.0).is_some(),
        "same-doc fallback stays"
    );
    let stale_zoom = RasterKey::new(1, 0, 3, 1.0);
    assert!(!cache.finish(stale_zoom, Ok((tiny_img(), 20))));
    assert!(!cache.has_exact(3, 1.0));

    // Document generation fence rejects stale doc completions and clears all entries.
    cache.reset_document(2);
    assert_eq!(cache.entry_count(), 0);
    assert_eq!(cache.total_bytes(), 0);
    let stale_doc = RasterKey::new(1, 0, 0, 1.0);
    assert!(!cache.finish(stale_doc, Ok((tiny_img(), 20))));
    assert_eq!(cache.entry_count(), 0);
}

#[test]
fn find_state_cycles_forward_backward_and_supports_case_and_cjk() {
    let bytes = build_fixture_pdf(&[
        ("BT /F1 12 Tf 20 170 Td (Alpha alpha ALPHA) Tj ET", ""),
        ("BT /F2 14 Tf 20 150 Td <00010002> Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (alpha end) Tj ET", ""),
    ]);
    let doc = Arc::new(pica_pdf::parse(Arc::new(bytes)).expect("parse pdf"));

    let mut find = PdfFindState::with_debounce(Duration::ZERO);
    find.open();
    find.set_query("alpha");
    find.search_sync(&doc, 0);
    assert_eq!(find.match_count(), 4);
    assert_eq!(find.active_ordinal(), Some(1));
    assert_eq!(find.active_match().map(|(p, _)| p), Some(0));

    // Cycle forward across pages and wrap around.
    assert_eq!(find.next_match().map(|(p, _)| p), Some(0));
    assert_eq!(find.next_match().map(|(p, _)| p), Some(0));
    assert_eq!(find.next_match().map(|(p, _)| p), Some(2));
    assert_eq!(find.next_match().map(|(p, _)| p), Some(0));
    // Cycle backward wraps to last match on page 2.
    assert_eq!(find.prev_match().map(|(p, _)| p), Some(2));

    // Case-sensitive search narrows matches.
    find.toggle_case_sensitive();
    assert!(find.case_sensitive());
    find.set_query("Alpha");
    find.search_sync(&doc, 0);
    assert_eq!(find.match_count(), 1);
    assert_eq!(find.active_ordinal(), Some(1));

    // CJK search through ToUnicode map.
    find.toggle_case_sensitive();
    find.set_query("你好");
    find.search_sync(&doc, 0);
    assert_eq!(find.match_count(), 1);
    assert_eq!(find.active_match().map(|(p, _)| p), Some(1));

    // Async Latest worker completes cleanly.
    find.set_query("alpha");
    find.start_search(Arc::clone(&doc), 2);
    wait_until(|| find.poll().0);
    assert!(!find.is_searching());
    assert_eq!(find.match_count(), 4);
    assert_eq!(find.active_match().map(|(p, _)| p), Some(2));
}

#[test]
fn pdf_link_routing_screens_external_uris_and_resolves_internal_pages() {
    assert_eq!(
        route_pdf_link(&LinkTarget::Uri("https://example.com/docs".to_owned())),
        PdfLinkRoute::External("https://example.com/docs".to_owned())
    );
    assert!(matches!(
        route_pdf_link(&LinkTarget::Uri("javascript:alert(1)".to_owned())),
        PdfLinkRoute::Refused { .. }
    ));
    assert!(matches!(
        route_pdf_link(&LinkTarget::Uri("file:///etc/passwd".to_owned())),
        PdfLinkRoute::Refused { .. }
    ));
    assert_eq!(
        route_pdf_link(&LinkTarget::Page {
            page: 2,
            y: Some(42.0),
        }),
        PdfLinkRoute::Internal {
            page: 3,
            y: Some(42.0),
        }
    );
}

#[test]
fn async_load_layout_page_jump_selection_reload_and_visibility_eviction() {
    let link_annot = "<< /Type /Annot /Subtype /Link /Rect [10 10 100 50] /Dest [9 0 R /Fit] >> \
                      << /Type /Annot /Subtype /Link /Rect [110 10 200 50] /A << /S /URI /URI (https://example.org) >> >> \
                      << /Type /Annot /Subtype /Link /Rect [210 10 290 50] /A << /S /URI /URI (javascript:alert\\(1\\)) >> >>";
    let (_dir, root, ws_path, _) = workspace_pdf_fixture(&[
        (
            "BT /F1 12 Tf 20 170 Td (First page Hello) Tj ET",
            link_annot,
        ),
        ("BT /F1 12 Tf 20 170 Td (Second page World) Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (Third page End) Tj ET", ""),
    ]);

    let mut tab = PdfTabState::new(root.clone(), ws_path);
    wait_until(|| {
        tab.poll();
        matches!(tab.load_state(), PdfLoadState::Ready(_))
    });

    assert_eq!(tab.page_count(), 3);
    assert_eq!(tab.current_page(), 1);
    assert_eq!(tab.layout().pages.len(), 3);

    // Page jump clamps to bounds and ignores page 0.
    assert_eq!(tab.jump_to_page(0), None);
    assert_eq!(tab.jump_to_page(2), Some(2));
    assert_eq!(tab.current_page(), 2);
    assert_eq!(tab.jump_to_page(99), Some(3));
    assert_eq!(tab.current_page(), 3);

    // Select all & copy via keyboard shortcuts.
    let mut tx = Tx::default();
    let mod_a = KeyEvent {
        key: Key::Command('a'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    };
    assert_eq!(tab.handle_key(&mod_a, &mut tx), PdfKeyResult::Handled);
    let mod_c = KeyEvent {
        key: Key::Command('c'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    };
    assert_eq!(
        tab.handle_key(&mod_c, &mut tx),
        PdfKeyResult::Action(PdfAction::CopyText("Third page End".to_owned()))
    );

    // Verify real link annotations parsed from page 0 of the fixture PDF.
    let parsed_links = tab
        .document()
        .expect("ready document")
        .page_links(0)
        .expect("page links");
    assert_eq!(parsed_links.len(), 3);
    assert!(matches!(
        parsed_links[0].target,
        LinkTarget::Page { page: 1, .. }
    ));

    // Link activation: internal jump, safe external URL, refused unsafe URL.
    assert_eq!(
        tab.activate_link(&parsed_links[0].target, Some(&mut tx)),
        Some(PdfAction::JumpedToPage(2))
    );
    assert_eq!(tab.current_page(), 2);
    assert_eq!(
        tab.activate_link(&parsed_links[1].target, Some(&mut tx)),
        Some(PdfAction::OpenExternalUrl("https://example.org".to_owned()))
    );
    assert_eq!(
        tab.activate_link(&parsed_links[2].target, Some(&mut tx)),
        None
    );
    assert!(tab.notice().is_some());

    // Full-page selection on extracted page text (current page is page 2).
    assert!(tab.select_all_on_page());
    assert!(
        tab.selected_text()
            .as_deref()
            .is_some_and(|s| s.contains("Second"))
    );
    assert!(tab.clear_selection());
    assert_eq!(tab.selected_text(), None);

    // Keyboard shortcuts for zoom, page nav, find, and escape.
    let mod_plus = KeyEvent {
        key: Key::Command('='),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    };
    assert_eq!(tab.handle_key(&mod_plus, &mut tx), PdfKeyResult::Handled);
    assert!(matches!(tab.zoom(), PdfZoomMode::Custom(_)));
    let mod_zero = KeyEvent {
        key: Key::Command('0'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    };
    assert_eq!(tab.handle_key(&mod_zero, &mut tx), PdfKeyResult::Handled);
    assert_eq!(tab.zoom(), PdfZoomMode::FitWidth);
    let mod_nine = KeyEvent {
        key: Key::Command('9'),
        mods: Mods {
            cmd: true,
            ..Mods::default()
        },
    };
    assert_eq!(tab.handle_key(&mod_nine, &mut tx), PdfKeyResult::Handled);
    assert_eq!(tab.zoom(), PdfZoomMode::FitPage);
    let home = KeyEvent {
        key: Key::Home,
        mods: Mods::default(),
    };
    assert_eq!(tab.handle_key(&home, &mut tx), PdfKeyResult::Handled);
    assert_eq!(tab.current_page(), 1);
    let end = KeyEvent {
        key: Key::End,
        mods: Mods::default(),
    };
    assert_eq!(tab.handle_key(&end, &mut tx), PdfKeyResult::Handled);
    assert_eq!(tab.current_page(), 3);

    // Wait for at least one raster to land, then verify hiding evicts rasters.
    tab.schedule_visible_work();
    wait_until(|| {
        tab.poll();
        tab.cache().entry_count() > 0
    });
    assert!(tab.cache().total_bytes() > 0);
    tab.set_visible(false);
    assert_eq!(tab.cache().entry_count(), 0);
    assert_eq!(tab.cache().total_bytes(), 0);
    tab.set_visible(true);

    // Disk reload detection via FileVersion.
    let abs = root.join("guide.pdf");
    assert!(!tab.reload_if_changed(&abs));
    let updated = build_fixture_pdf(&[("BT /F1 12 Tf 20 170 Td (Updated single page) Tj ET", "")]);
    std::fs::write(&abs, updated).expect("overwrite pdf");
    assert!(tab.reload_if_changed(&abs));
    wait_until(|| {
        tab.poll();
        tab.page_count() == 1
    });
    assert_eq!(tab.page_count(), 1);
}

#[test]
fn headless_rune_runtime_mounts_virtualized_pdf_view_and_dialogs() {
    struct Harness {
        tab: PdfTabState,
        actions: Vec<PdfAction>,
    }

    let (_dir, root, ws_path, bytes) = workspace_pdf_fixture(&[
        ("BT /F1 12 Tf 20 170 Td (Page One) Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (Page Two) Tj ET", ""),
    ]);
    let doc = Arc::new(pica_pdf::parse(Arc::new(bytes)).expect("parse pdf"));
    let tab = PdfTabState::from_document(root, ws_path, doc);

    fn harness_view(state: &Harness, _cx: &mut Cx<Harness>) -> El {
        let theme = WorkbenchTheme::new(false);
        view(
            &state.tab,
            theme,
            |s: &Harness| &s.tab,
            |s: &mut Harness| &mut s.tab,
            |s: &mut Harness, action, _tx| s.actions.push(action),
        )
    }

    let mut rt = Runtime::new(
        Harness {
            tab,
            actions: Vec::new(),
        },
        harness_view,
        (800.0, 600.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);

    let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
    assert!(keys.iter().any(|k| k == PDF_ROOT_KEY));
    assert!(keys.iter().any(|k| k == PDF_VIEWPORT_KEY));
    assert!(keys.iter().any(|k| k == "pdf-toolbar"));
    assert!(keys.iter().any(|k| k == "pdf-page-0"));

    // Open Find bar and Go-to-Page dialog via Runtime::update and confirm they render.
    rt.update(|s, tx| {
        s.tab.open_find(Some(tx));
        s.tab.open_goto(Some(tx));
    });
    rt.frame(1.0 / 60.0);
    let keys_after: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
    assert!(keys_after.iter().any(|k| k == "pdf-find-bar"));
    assert!(keys_after.iter().any(|k| k == "pdf-goto-overlay"));

    // Escape dismisses Go-to-Page first, then Find bar.
    rt.update(|s, tx| {
        let esc = KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        };
        assert_eq!(s.tab.handle_key(&esc, tx), PdfKeyResult::Handled);
        assert!(!s.tab.goto().is_open());
        assert!(s.tab.find().is_open());
        assert_eq!(s.tab.handle_key(&esc, tx), PdfKeyResult::Handled);
        assert!(!s.tab.find().is_open());
    });
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    let keys_closed: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.key)
        .collect();
    assert!(!keys_closed.iter().any(|k| k == "pdf-goto-overlay"));
    assert!(!keys_closed.iter().any(|k| k == "pdf-find-bar"));

    // Verify Cancelled placeholder renders Retry button cleanly.
    rt.update(|s, _tx| {
        s.tab.load_state = PdfLoadState::Cancelled;
    });
    rt.frame(1.0 / 60.0);
    let keys_cancelled: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
    assert!(keys_cancelled.iter().any(|k| k == "pdf-retry-load"));
}

#[test]
fn positioned_text_layer_mounts_over_pdf_page_and_preserves_geometry() {
    struct Harness {
        tab: PdfTabState,
        actions: Vec<PdfAction>,
    }

    let (_dir, root, ws_path, bytes) = workspace_pdf_fixture(&[(
        "BT /F1 12 Tf 20 170 Td (Hello Rune PDF) Tj 0 -18 Td (Second Line) Tj ET",
        "",
    )]);
    let doc = Arc::new(pica_pdf::parse(Arc::new(bytes)).expect("parse pdf"));
    let page0 = doc.page_text(0).expect("page 0 text");
    let info0 = doc.pages()[0];

    let pt = build_positioned_text(&page0, info0);
    assert!(pt.text().contains("Hello Rune PDF"));
    assert_eq!(pt.char_count(), pt.text().chars().count());
    assert!(pt.bounds()[2] > 0.0 && pt.bounds()[3] > 0.0);

    let mut tab = PdfTabState::from_document(root, ws_path, Arc::clone(&doc));
    tab.set_viewport(800.0, 600.0);
    assert!(tab.positioned_text_for(0).is_some());

    fn harness_view(state: &Harness, _cx: &mut rune::Cx<Harness>) -> El {
        view(
            &state.tab,
            WorkbenchTheme::new(false),
            |s: &Harness| &s.tab,
            |s: &mut Harness| &mut s.tab,
            |s: &mut Harness, action, _| s.actions.push(action),
        )
    }

    let mut rt = Runtime::new(
        Harness {
            tab,
            actions: Vec::new(),
        },
        harness_view,
        (800.0, 600.0),
        Env::new(false, 1.0),
    );
    rt.frame(0.0);
    let keys: Vec<String> = rt.elements().into_iter().filter_map(|e| e.key).collect();
    assert!(
        keys.iter().any(|k| k == "pdf-page-text-0"),
        "PDF page 0 must mount rune::positioned_text layer: {keys:?}"
    );
}

#[test]
fn hidden_pdf_in_flight_raster_completions_never_refill_cache_or_budget() {
    let (_dir, root, ws_path, bytes) = workspace_pdf_fixture(&[
        ("BT /F1 12 Tf 20 170 Td (Page One Content) Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (Page Two Content) Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (Page Three Content) Tj ET", ""),
        ("BT /F1 12 Tf 20 170 Td (Page Four Content) Tj ET", ""),
    ]);
    let doc = Arc::new(pica_pdf::parse(Arc::new(bytes)).expect("parse pdf"));
    let budget = RichIslandMemoryBudget::new(64 * 1024 * 1024);
    let mut tab = PdfTabState::from_document(root, ws_path, Arc::clone(&doc));
    tab.attach_memory_budget(&budget);
    tab.set_viewport(800.0, 2000.0);

    // 1. Trigger concurrent in-flight page rasters, then hide BEFORE workers finish.
    tab.on_visible_pages(0..4);
    let stale_evict_gen = tab.cache.evict_generation();
    let stale_doc_gen = tab.cache.doc_generation();
    let stale_zoom_gen = tab.cache.zoom_generation();
    assert!(tab.cache.in_flight_count() > 0);

    tab.set_visible(false);
    assert_eq!(tab.cache.entry_count(), 0);
    assert_eq!(tab.cache.total_bytes(), 0);
    assert_eq!(budget.snapshot().pdf_bytes, 0);

    // Directly deliver both stale Ok and stale Err completions matching doc/zoom generation
    // but carrying the pre-hide eviction fence: neither may enter the cache.
    let image_cache = ImageCache::new(Arc::new(|| {}));
    let rgba: Arc<[u8]> = Arc::from([255_u8, 255, 255, 255]);
    let tiny = image_cache.rgba(1, 1, rgba);
    let stale_ok = RasterKey::new(stale_doc_gen, stale_zoom_gen, 0, 1.0);
    let stale_err = RasterKey::new(stale_doc_gen, stale_zoom_gen, 1, 1.0);
    assert!(
        !tab.cache
            .finish_for_generation(stale_ok, stale_evict_gen, Ok((tiny, 4096)))
    );
    assert!(!tab.cache.finish_for_generation(
        stale_err,
        stale_evict_gen,
        Err("worker failed".to_owned())
    ));

    // Drain real background workers while hidden and verify raster cache + budget stay strictly zero.
    let drain_until = std::time::Instant::now() + Duration::from_millis(250);
    while std::time::Instant::now() < drain_until {
        assert!(
            !tab.cache.poll(),
            "hidden PDF raster cache must not accept stale in-flight completions"
        );
        let _ = tab.poll();
        assert_eq!(tab.cache.entry_count(), 0);
        assert_eq!(tab.cache.total_bytes(), 0);
        assert_eq!(budget.snapshot().pdf_bytes, 0);
        std::thread::sleep(Duration::from_millis(5));
    }

    // 2. Zoom change + hide: workers from new zoom batch must also never refill cache.
    tab.set_visible(true);
    tab.zoom_in(None);
    tab.set_visible(false);
    let drain_zoom = std::time::Instant::now() + Duration::from_millis(150);
    while std::time::Instant::now() < drain_zoom {
        let _ = tab.poll();
        assert_eq!(tab.cache.entry_count(), 0);
        assert_eq!(tab.cache.total_bytes(), 0);
        assert_eq!(budget.snapshot().pdf_bytes, 0);
        std::thread::sleep(Duration::from_millis(5));
    }

    // 3. Reload + hide: old generation and reload while hidden must not refill raster cache.
    tab.set_visible(true);
    tab.reload();
    tab.set_visible(false);
    wait_until(|| {
        let _ = tab.poll();
        matches!(tab.load_state(), PdfLoadState::Ready(_))
    });
    assert_eq!(tab.cache.entry_count(), 0);
    assert_eq!(tab.cache.total_bytes(), 0);
    assert_eq!(budget.snapshot().pdf_bytes, 0);

    // 4. Making visible again reschedules cleanly at the new generation and populates cache.
    tab.set_visible(true);
    tab.on_visible_pages(0..2);
    wait_until(|| {
        tab.poll();
        tab.cache.entry_count() > 0
    });
    assert!(tab.cache.total_bytes() > 0);
    assert_eq!(budget.snapshot().pdf_bytes, tab.cache.total_bytes());
}
