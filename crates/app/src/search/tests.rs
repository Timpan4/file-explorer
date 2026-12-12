use super::Search;
use file_explorer_core::SearchCandidate;
use gpui_kit::TestAppContext;
use std::path::PathBuf;

fn candidate(root: &std::path::Path, name: &str) -> SearchCandidate {
    SearchCandidate {
        rel_path: name.into(),
        file_name: name.into(),
        raw_path: root.join(name),
        parent_rel: String::new(),
        is_dir: false,
    }
}

#[gpui_kit::test]
fn a_superseded_walk_never_lands(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let root = tempfile::Builder::new()
        .prefix("search")
        .tempdir()
        .expect("temp dir");
    std::fs::write(root.path().join("fresh.txt"), "x").expect("write file");
    let root = root.path().to_path_buf();

    let (search, cx) =
        cx.add_window_view(|window, cx| Search::new(root.clone(), PathBuf::from("/"), window, cx));
    search.update(cx, |search, cx| {
        let stale = search.generation;
        search.toggle_hidden(cx);
        search.add_batch(stale, vec![candidate(&root, "stale.txt")], cx);
        assert!(search.pending.is_empty());
        search.finish_walk(stale, Ok(Default::default()), cx);
        assert!(matches!(search.walk, super::Walk::Scanning));
    });
    cx.run_until_parked();

    search.read_with(cx, |search, _| {
        assert_eq!(search.hit_paths(), [root.join("fresh.txt")]);
        assert!(matches!(search.walk, super::Walk::Done { .. }));
    });
}

fn open_on<'a>(
    files: &[&str],
    cx: &'a mut TestAppContext,
) -> (
    tempfile::TempDir,
    PathBuf,
    gpui_kit::Entity<Search>,
    &'a mut gpui_kit::VisualTestContext,
) {
    cx.update(crate::init);
    let dir = tempfile::Builder::new()
        .prefix("search")
        .tempdir()
        .expect("temp dir");
    for file in files {
        std::fs::write(dir.path().join(file), "x").expect("write file");
    }
    let root = dir.path().to_path_buf();
    let start = root.clone();
    let (search, cx) =
        cx.add_window_view(|window, cx| Search::new(start, PathBuf::from("/"), window, cx));
    cx.run_until_parked();
    (dir, root, search, cx)
}

fn highlighted(search: &gpui_kit::Entity<Search>, cx: &mut gpui_kit::VisualTestContext) -> PathBuf {
    search.read_with(cx, |search, _| {
        search
            .highlighted()
            .expect("a hit is highlighted")
            .candidate
            .raw_path
            .clone()
    })
}

#[gpui_kit::test]
fn a_moved_highlight_stays_on_its_entry_as_results_arrive(cx: &mut TestAppContext) {
    let (_dir, root, search, cx) = open_on(&["b.txt", "c.txt"], cx);
    let add =
        |name: &str, search: &gpui_kit::Entity<Search>, cx: &mut gpui_kit::VisualTestContext| {
            let batch = vec![candidate(&root, name)];
            search.update(cx, |search, cx| {
                search.add_batch(search.generation, batch, cx)
            });
            cx.run_until_parked();
        };

    // Untouched, the highlight follows the best match.
    add("a.txt", &search, cx);
    assert_eq!(highlighted(&search, cx), root.join("a.txt"));

    search.update(cx, |search, cx| search.move_highlight(1, cx));
    assert_eq!(highlighted(&search, cx), root.join("b.txt"));
    add("0.txt", &search, cx);
    assert_eq!(highlighted(&search, cx), root.join("b.txt"));
}

#[gpui_kit::test]
fn enter_on_a_query_with_no_hits_leaves_later_results_showing(cx: &mut TestAppContext) {
    let (_dir, root, search, cx) = open_on(&["x.txt"], cx);
    let revealed = std::rc::Rc::new(std::cell::Cell::new(false));
    let _subscription = cx.update(|_, cx| {
        let revealed = revealed.clone();
        cx.subscribe(&search, move |_, _: &super::SearchEvent, _| {
            revealed.set(true)
        })
    });

    // Enter before "zz" is ranked waits for that rank, which finds nothing.
    // A batch that arrived meanwhile must still be ranked and shown.
    cx.update(|window, cx| {
        search.update(cx, |search, cx| {
            search
                .input
                .update(cx, |input, cx| input.set_value("zz", window, cx));
            search.rerank(cx);
            assert!(!search.confirm(cx));
            let generation = search.generation;
            search.add_batch(generation, vec![candidate(&root, "zz.txt")], cx);
        })
    });
    cx.run_until_parked();

    assert_eq!(
        search.read_with(cx, |search, _| search.hit_paths()),
        [root.join("zz.txt")]
    );
    assert!(!revealed.get(), "Enter applied to the empty result only");
}

#[gpui_kit::test]
fn clicking_a_row_reveals_the_hit_it_was_drawn_for(cx: &mut TestAppContext) {
    let (_dir, root, search, cx) = open_on(&["alpha.txt", "beta.txt"], cx);
    let revealed = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let _subscription = cx.update(|_, cx| {
        let revealed = revealed.clone();
        cx.subscribe(&search, move |_, event: &super::SearchEvent, _| {
            let super::SearchEvent::Reveal { path, .. } = event;
            revealed.borrow_mut().push(path.clone());
        })
    });

    let beta = root.join("beta.txt");
    cx.update(|window, cx| {
        search.update(cx, |search, cx| {
            assert!(search.hit_paths().contains(&beta));
            search
                .input
                .update(cx, |input, cx| input.set_value("alp", window, cx));
            search.rerank(cx);
        })
    });
    // The newer rank lands before the click on beta's row is handled.
    cx.run_until_parked();
    cx.update(|_, cx| {
        search.update(cx, |search, cx| {
            assert!(!search.hit_paths().contains(&beta));
            search.click_hit(beta.clone(), false, cx);
        })
    });
    cx.run_until_parked();

    assert_eq!(*revealed.borrow(), [beta]);
}

#[gpui_kit::test]
fn indexed_edits_share_one_worker_and_rebuild_failure_keeps_query_status(cx: &mut TestAppContext) {
    use super::indexed::{IndexManager, install_index};
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let root = temp.path().join("root");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("alpha"), b"").unwrap();
    std::fs::write(root.join(".also"), b"").unwrap();
    let manager = cx.update(|cx| {
        crate::init(cx);
        install_index(&cache, cx);
        IndexManager::get(cx).unwrap()
    });
    let index = manager.read_with(cx, |m, _| m.index.clone());
    index.rebuild(&root, Default::default(), |_| {}).unwrap();
    let (search, cx) = cx.add_window_view(|w, cx| {
        Search::build(
            root.clone(),
            root.clone(),
            Some(manager.clone()),
            "al".into(),
            w,
            cx,
        )
    });
    cx.run_until_parked();
    search.update(cx, |s, cx| {
        s.query_index(cx);
        let first = s.generation;
        for _ in 0..10 {
            s.toggle_hidden(cx);
        }
        assert_eq!(s.generation, first);
        assert!(s.rank_again);
        assert!(s.cancel.load(std::sync::atomic::Ordering::Relaxed));
    });
    cx.run_until_parked();
    search.update(cx, |s, cx| s.toggle_hidden(cx));
    cx.run_until_parked();
    search.update(cx, |s, cx| {
        // Use the same query when changing a filter, with old hits visible.
        assert!(!s.hit_paths().is_empty());
        s.toggle_hidden(cx);
        assert!(s.ranking);
        assert!(!s.confirm(cx));
        assert!(s.confirm_when_ranked);
    });
    cx.run_until_parked();
    search.read_with(cx, |s, _| {
        assert!(!s.confirm_when_ranked);
        assert_eq!(s.hit_paths(), [root.join("alpha")]);
    });
    manager.update(cx, |manager, cx| {
        assert!(manager.start(super::IndexAction::Refresh(root.join("missing")), cx))
    });
    cx.run_until_parked();
    manager.read_with(cx, |m, _| {
        assert!(m.failed && m.status.contains("Cannot update"))
    });
    search.read_with(cx, |s, _| {
        assert_eq!(s.hit_paths(), [root.join("alpha")]);
        assert!(s.status().0.contains("1 match"), "{:?}", s.status());
    });
    std::fs::rename(&cache, temp.path().join("previous")).unwrap();
    std::fs::write(&cache, b"not a directory").unwrap();
    search.update(cx, |s, cx| s.query_index(cx));
    cx.run_until_parked();
    search.read_with(cx, |s, _| {
        let (status, warning) = s.status();
        assert!(
            warning && status.contains("Cannot search index"),
            "{status}"
        );
        assert!(s.hit_paths().is_empty());
    });
}
