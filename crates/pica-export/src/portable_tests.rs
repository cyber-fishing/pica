use super::*;

#[test]
fn site_pages_share_one_staged_asset_with_page_relative_links() {
    let workspace = tempfile::tempdir().expect("workspace");
    let output = tempfile::tempdir().expect("stage");
    let attachment = workspace.path().join("attachment.pdf");
    std::fs::write(&attachment, b"the staged attachment").expect("attachment");
    let shared = SharedAssets::new(workspace.path());
    let cancel = CancelToken::new();
    let budget = Budget::starting_now(std::time::Duration::from_secs(30), &cancel);

    let stage = Some(output.path());
    let mut first = PortableStore::new(stage, &budget, "").with_shared(Some(&shared));
    let link = first
        .place(&attachment, None)
        .expect("place")
        .expect("link");
    // This store has already resolved the same workspace path. A second
    // reader would fail, while the build can safely use its staged copy.
    std::fs::remove_file(&attachment).expect("remove source");
    let mut nested = PortableStore::new(stage, &budget, "../").with_shared(Some(&shared));
    assert_eq!(
        nested.place(&attachment, None).expect("reuse"),
        Some(format!("../{link}"))
    );
    assert_eq!(nested.written(), 1);
    assert_eq!(
        std::fs::read(output.path().join(&link)).expect("staged file"),
        b"the staged attachment"
    );
}

#[test]
fn concurrent_portable_stores_place_assets_and_css_without_eexist_collision() {
    let workspace = tempfile::tempdir().expect("workspace");
    let stage = tempfile::tempdir().expect("stage");
    let asset_a = workspace.path().join("a.bin");
    let asset_b = workspace.path().join("b.bin");
    std::fs::write(&asset_a, b"shared payload a").expect("write a");
    std::fs::write(&asset_b, b"shared payload b").expect("write b");

    let shared = SharedAssets::new(workspace.path());
    let cancel = CancelToken::new();
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for idx in 0..8 {
            let stage_path = stage.path().to_path_buf();
            let src = if idx % 2 == 0 {
                asset_a.clone()
            } else {
                asset_b.clone()
            };
            let shared = shared.clone();
            let cancel = cancel.clone();
            handles.push(s.spawn(move || {
                let budget = Budget::starting_now(std::time::Duration::from_secs(30), &cancel);
                let mut store =
                    PortableStore::new(Some(&stage_path), &budget, "").with_shared(Some(&shared));
                let placed = store.place(&src, None).expect("place").expect("url");
                let css = store
                    .place_css("pica-theme.css", "body{color:#111}")
                    .expect("place_css");
                (placed, css)
            }));
        }
        for handle in handles {
            let (placed, css) = handle.join().expect("worker panicked");
            assert!(stage.path().join(&placed).is_file(), "missing {placed}");
            assert!(
                stage.path().join(&css).is_file(),
                "missing {}",
                css.display()
            );
        }
    });
}
