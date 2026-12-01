// Opt-in release measurements using the same platform text system and renderer as the screenshot tests.
use std::time::Instant;

fn millis(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.
}
fn percentile_ms(values: &[f64], fraction: f64) -> f64 {
    values[((values.len() as f64 * fraction).ceil() as usize).saturating_sub(1)]
}

fn measure_workbench(cx: &mut HeadlessAppContext) {
    use gpui::{PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, point};
    let large =
        std::iter::repeat_n("江水向东。 The river turns east.\n\n", 35000).collect::<String>();
    let image = image::RgbaImage::from_pixel(160, 100, image::Rgba([90, 133, 123, 255]));
    let sizes = [(1200., 800.), (720., 480.), (824., 650.)];
    for (case, files, has_image, text) in [
        ("small", 1, false, "# 河岸\n\nA short paragraph.\n"),
        ("long", 1, false, large.as_str()),
        ("tree", 10000, false, "# 记录\n\n今天沿南岸走。"),
        ("illustrated", 10000, true, "# 河道\n\n![南岸](map.png)"),
    ] {
        let dir = tempfile::tempdir().expect("fixture");
        if has_image {
            image.save(dir.path().join("map.png")).expect("map");
        }
        for i in 0..files {
            std::fs::write(dir.path().join(format!("note-{i:05}.md")), text).expect("note");
        }
        for (round, (width, height)) in sizes.iter().copied().enumerate() {
            for trial in 1..=3 {
                cx.update(|cx| {
                    SettingsManager::zoom_editor(pica_settings::ZoomStep::Reset, cx);
                    if round == 2 {
                        for _ in 0..4 {
                            SettingsManager::zoom_editor(pica_settings::ZoomStep::In, cx);
                        }
                    }
                    set_locale(if round == 1 { "en" } else { "zh-CN" }, cx);
                    if round == 1 {
                        Theme::dark().install(cx)
                    } else {
                        Theme::light().install(cx)
                    }
                });
                let (window, view) = cx
                    .update(|cx| {
                        components::open_window(
                            WindowOptions {
                                window_bounds: Some(WindowBounds::Windowed(Bounds {
                                    origin: Default::default(),
                                    size: size(px(width), px(height)),
                                })),
                                focus: false,
                                show: false,
                                ..Default::default()
                            },
                            cx,
                            |window, cx| cx.new(|cx| WorkbenchView::new(window, cx)),
                        )
                    })
                    .expect("measure window");
                let root = dir.path();
                let started = Instant::now();
                cx.update_window(window, |_, window, cx| {
                    view.update(cx, |view, cx| {
                        view.open_folder(root, window, cx).expect("open folder");
                        if files > 1 {
                            view.browse_folder(None, window, cx);
                        } else {
                            let panel = view.files().expect("measurement window").clone();
                            panel.update(cx, |p, cx| p.click_row(0, cx));
                        }
                    });
                    render_frame(window, cx);
                })
                .expect("measurement window");
                let feedback = millis(started);
                cx.run_until_parked();
                render_frames(cx, window);
                cx.update_window(window, |_, w, cx| {
                    if files > 1 {
                        assert!(w.try_find(("folder-entry", 0usize)).is_some());
                    } else {
                        assert!(view.read(cx).active_editor().is_some());
                    }
                })
                .expect("measurement window");
                let ready = millis(started);
                let pane_width = cx.update(|cx| {
                    view.read(cx)
                        .editor_pane_sizes(cx)
                        .first()
                        .copied()
                        .unwrap_or(0.)
                });
                if round == 2 {
                    assert!((pane_width - 520.).abs() < 1., "observed pane {pane_width}");
                }
                // One unreported warm-up sweep then three measured sweeps, including direction reversals.
                let mut frames = Vec::new();
                for sweep in 0..4 {
                    for step in 0..48 {
                        let duration = cx
                            .update_window(window, |_, window, cx| {
                                let dy = if step < 24 { -85. } else { 85. };
                                window.dispatch_event(
                                    PlatformInput::Scroll(ScrollEvent {
                                        position: point(px(width * 0.74), px(height * 0.52)),
                                        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                                        touch_phase: TouchPhase::Moved,
                                        ..Default::default()
                                    }),
                                    cx,
                                );
                                let draw = Instant::now();
                                window.draw(cx).clear(cx);
                                millis(draw)
                            })
                            .expect("measurement window");
                        if sweep > 0 {
                            frames.push(duration);
                        }
                    }
                    cx.run_until_parked();
                }
                frames.sort_by(f64::total_cmp);
                println!(
                    "UI295 case={case} trial={trial} config={} size={}x{} pane={pane_width:.0} chars={} files={files} first_ms={feedback:.2} ready_ms={ready:.2} draw_n={} p50_ms={:.3} p95_ms={:.3} over_16_7={} over_8_3={}",
                    round + 1,
                    width,
                    height,
                    text.chars().count(),
                    frames.len(),
                    percentile_ms(&frames, 0.5),
                    percentile_ms(&frames, 0.95),
                    frames.iter().filter(|&&m| m > 1000. / 60.).count(),
                    frames.iter().filter(|&&m| m > 1000. / 120.).count()
                );
                if files == 1 {
                    let editor =
                        cx.update(|cx| view.read(cx).active_editor().expect("editable").clone());
                    let mut input_draws = Vec::new();
                    let mut edits = Vec::new();
                    let mut prepares = Vec::new();
                    for i in 0..16 {
                        let (event, frame, prepare) = cx
                            .update_window(window, |_, w, cx| {
                                let start = Instant::now();
                                assert!(editor.update(cx, |editor, cx| {
                                    editor.insert_text(if i % 2 == 0 { "河" } else { "a" }, cx)
                                }));
                                let edit = millis(start);
                                let draw = Instant::now();
                                w.draw(cx).clear(cx);
                                (
                                    edit,
                                    millis(draw),
                                    editor.read(cx).stats().elapsed.as_secs_f64() * 1000.,
                                )
                            })
                            .expect("type and draw");
                        cx.run_until_parked();
                        if i >= 4 {
                            input_draws.push(frame);
                            prepares.push(prepare);
                            edits.push(event);
                        }
                    }
                    input_draws.sort_by(f64::total_cmp);
                    edits.sort_by(f64::total_cmp);
                    prepares.sort_by(f64::total_cmp);
                    println!(
                        "UI295_INPUT case={case} trial={trial} config={} n={} edit_p95={:.3} editor_prepare_p95={:.3} p50_ms={:.3} p95_ms={:.3} over_16_7={} over_8_3={}",
                        round + 1,
                        input_draws.len(),
                        percentile_ms(&edits, 0.95),
                        percentile_ms(&prepares, 0.95),
                        percentile_ms(&input_draws, 0.5),
                        percentile_ms(&input_draws, 0.95),
                        input_draws.iter().filter(|&&d| d > 1000. / 60.).count(),
                        input_draws.iter().filter(|&&d| d > 1000. / 120.).count()
                    );
                }
                cx.update_window(window, |_, w, _| w.remove_window())
                    .expect("measurement window");
                cx.run_until_parked();
            }
        }
    }
}
