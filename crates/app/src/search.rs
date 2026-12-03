//! Recursive search below the active folder. The walk runs in the background and
//! hands over each folder's entries; ranking runs in the background too, over all
//! entries found so far, and starts again whenever more arrived while it ran. Results
//! from an older walk are dropped. Enter reveals the highlighted entry in its folder.

use crate::actions::{SEARCH, ToggleSearchHidden, ToggleSearchIgnored};
use crate::glass::Glass;
use crate::overlay::{self, OverlayEvent, ROW_HEIGHT, VISIBLE_ROWS};
use file_explorer_core::{SearchCandidate, SearchHit, display_path, rank_hits};
use file_explorer_fs::{CancelFlag, FsError, SearchOptions, SearchStats, walk_search};
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{
    Escape, IndentInline, InputEvent, InputState, MoveDown, MoveUp, OutdentInline,
};
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, Selectable as _, Sizable as _, h_flex,
};
use gpui_kit::{
    AnyElement, AppContext as _, Context, ElementId, Entity, EventEmitter, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub enum SearchEvent {
    /// Close the search and show `path` selected in its folder.
    Reveal { path: PathBuf, is_dir: bool },
}

enum Walk {
    Scanning,
    Done { unreadable_dirs: usize },
    Failed(String),
}

pub struct Search {
    root: PathBuf,
    home: PathBuf,
    input: Entity<InputState>,
    include_ignored: bool,
    include_hidden: bool,
    walk: Walk,
    /// Everything the current walk has found.
    candidates: Arc<Vec<SearchCandidate>>,
    /// Entries that arrived while a rank ran; the next rank adds them.
    pending: Vec<SearchCandidate>,
    hits: Arc<Vec<SearchHit>>,
    /// The query `hits` were ranked for.
    ranked_query: String,
    ranking: bool,
    /// Entries or the query changed while a rank ran; rank again when it lands.
    rank_again: bool,
    highlight: Option<usize>,
    /// The user moved the highlight, so it stays on that entry while results
    /// update. Otherwise it follows the best match.
    highlight_moved: bool,
    /// Enter was pressed before the typed query was ranked; it applies when it is.
    confirm_when_ranked: bool,
    /// Bumped per walk; batches and ranks from an older walk are dropped.
    generation: u64,
    cancel: Arc<CancelFlag>,
    _walk_task: Option<Task<()>>,
    _rank_task: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<OverlayEvent> for Search {}
impl EventEmitter<SearchEvent> for Search {}

impl Search {
    pub fn new(root: PathBuf, home: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search in this folder"));
        input.update(cx, |input, cx| input.focus(window, cx));
        // The input is the only focusable element; rows and chips leave focus in it.
        let input_focus = input.focus_handle(cx);
        let subscriptions = vec![
            cx.subscribe_in(&input, window, Self::on_input_event),
            overlay::dismiss_on_focus_out(&input_focus, window, cx),
        ];
        let mut search = Self {
            root,
            home,
            input,
            include_ignored: false,
            include_hidden: false,
            walk: Walk::Scanning,
            candidates: Arc::default(),
            pending: Vec::new(),
            hits: Arc::default(),
            ranked_query: String::new(),
            ranking: false,
            rank_again: false,
            highlight: None,
            highlight_moved: false,
            confirm_when_ranked: false,
            generation: 0,
            cancel: Arc::default(),
            _walk_task: None,
            _rank_task: None,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        search.start_walk(cx);
        search
    }

    /// Raw paths of the ranked hits, best first.
    pub fn hit_paths(&self) -> Vec<PathBuf> {
        self.hits
            .iter()
            .map(|hit| hit.candidate.raw_path.clone())
            .collect()
    }

    fn query(&self, cx: &Context<Self>) -> String {
        self.input.read(cx).value().to_string()
    }

    fn on_input_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.highlight_moved = false;
                // Enter applied to the query it was pressed on, not a later one.
                self.confirm_when_ranked = false;
                self.rerank(cx);
            }
            InputEvent::PressEnter { .. } => {
                self.confirm(cx);
            }
            _ => {}
        }
    }

    /// Cancels any running walk and starts a new one with the current toggles.
    fn start_walk(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        self.generation += 1;
        self.walk = Walk::Scanning;
        self.candidates = Arc::default();
        self.pending.clear();
        self.hits = Arc::default();
        self.ranked_query = self.query(cx);
        self.ranking = false;
        self.rank_again = false;
        self._rank_task = None;
        self.highlight = None;
        self.highlight_moved = false;
        self.confirm_when_ranked = false;

        let generation = self.generation;
        let root = self.root.clone();
        let cancel = self.cancel.clone();
        let options = SearchOptions {
            include_ignored: self.include_ignored,
            include_hidden: self.include_hidden,
            max_results: None,
        };
        let (sender, mut receiver) = futures::channel::mpsc::unbounded::<Vec<SearchCandidate>>();
        self._walk_task = Some(cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let walker = cx.background_spawn(async move {
                walk_search(&root, &options, &cancel, |batch| {
                    sender.unbounded_send(batch).ok();
                })
            });
            // The sender drops when the walk ends, which ends this loop.
            while let Some(mut batch) = receiver.next().await {
                // Everything queued since the last wake-up goes in one update.
                while let Ok(more) = receiver.try_recv() {
                    batch.extend(more);
                }
                let alive = this.update(cx, |search, cx| search.add_batch(generation, batch, cx));
                if alive.is_err() {
                    return;
                }
            }
            let result = walker.await;
            this.update(cx, |search, cx| search.finish_walk(generation, result, cx))
                .ok();
        }));
        cx.notify();
    }

    fn add_batch(&mut self, generation: u64, batch: Vec<SearchCandidate>, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        self.pending.extend(batch);
        self.rerank(cx);
        cx.notify();
    }

    fn finish_walk(
        &mut self,
        generation: u64,
        result: Result<SearchStats, FsError>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.walk = match result {
            Ok(stats) => Walk::Done {
                unreadable_dirs: stats.unreadable_dirs,
            },
            Err(error) => Walk::Failed(format!(
                "Cannot search {}: {error}",
                display_path(&self.root, &self.home)
            )),
        };
        cx.notify();
    }

    /// Ranks every entry found so far for the typed query in the background. A rank
    /// requested while one runs waits for it, so ranks never pile up.
    fn rerank(&mut self, cx: &mut Context<Self>) {
        if self.ranking {
            self.rank_again = true;
            return;
        }
        if !self.pending.is_empty() {
            // No rank holds `candidates` now, so this appends in place.
            Arc::make_mut(&mut self.candidates).append(&mut self.pending);
        }
        self.ranking = true;
        self.rank_again = false;
        let generation = self.generation;
        let query = self.query(cx);
        let candidates = self.candidates.clone();
        self._rank_task = Some(cx.spawn(async move |this, cx| {
            let hits = {
                let query = query.clone();
                cx.background_spawn(async move { rank_hits(&query, &candidates) })
                    .await
            };
            this.update(cx, |search, cx| {
                search.apply_rank(generation, query, hits, cx)
            })
            .ok();
        }));
    }

    fn apply_rank(
        &mut self,
        generation: u64,
        query: String,
        hits: Vec<SearchHit>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.ranking = false;
        let current = query == self.query(cx);
        if current {
            self.set_hits(hits, query);
            // A reveal closes the search, so nothing after it matters.
            if std::mem::take(&mut self.confirm_when_ranked) && self.confirm(cx) {
                return;
            }
        }
        if self.rank_again || !self.pending.is_empty() || !current {
            self.rerank(cx);
        }
        cx.notify();
    }

    fn set_hits(&mut self, hits: Vec<SearchHit>, query: String) {
        let kept_path = self
            .highlight_moved
            .then(|| self.highlighted().map(|hit| hit.candidate.raw_path.clone()))
            .flatten();
        self.hits = Arc::new(hits);
        self.ranked_query = query;
        let kept = kept_path.and_then(|path| {
            self.hits
                .iter()
                .position(|hit| hit.candidate.raw_path == path)
        });
        self.highlight_moved = kept.is_some();
        match kept {
            Some(index) => {
                self.highlight = Some(index);
                self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
            }
            None => {
                self.highlight = (!self.hits.is_empty()).then_some(0);
                self.scroll.scroll_to_item(0, ScrollStrategy::Top);
            }
        }
    }

    fn highlighted(&self) -> Option<&SearchHit> {
        self.highlight.and_then(|index| self.hits.get(index))
    }

    fn move_highlight(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.hits.len();
        if count == 0 {
            return;
        }
        let next = match self.highlight {
            Some(current) => (current as isize + step).rem_euclid(count as isize) as usize,
            None if step < 0 => count - 1,
            None => 0,
        };
        self.highlight = Some(next);
        self.highlight_moved = true;
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Reveals the highlighted hit. Returns whether a reveal was sent.
    fn confirm(&mut self, cx: &mut Context<Self>) -> bool {
        // The rows on screen belong to an earlier query until its rank lands.
        if self.ranked_query != self.query(cx) {
            self.confirm_when_ranked = true;
            return false;
        }
        let Some(hit) = self.highlighted() else {
            return false;
        };
        let event = SearchEvent::Reveal {
            path: hit.candidate.raw_path.clone(),
            is_dir: hit.candidate.is_dir,
        };
        cx.emit(event);
        true
    }

    /// Reveals the hit the clicked row was rendered for. Unlike Enter it does not
    /// wait for a newer query's rank, and it does not look the row up in the hits,
    /// which a rank may have replaced since the row was drawn.
    fn click_hit(&mut self, path: PathBuf, is_dir: bool, cx: &mut Context<Self>) {
        self.confirm_when_ranked = false;
        cx.emit(SearchEvent::Reveal { path, is_dir });
    }

    fn toggle_ignored(&mut self, cx: &mut Context<Self>) {
        self.include_ignored = !self.include_ignored;
        self.start_walk(cx);
    }

    fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.include_hidden = !self.include_hidden;
        self.start_walk(cx);
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        cx.stop_propagation();
        cx.emit(OverlayEvent::Dismiss { refocus: true });
    }

    fn status(&self) -> (String, bool) {
        let found = self.candidates.len() + self.pending.len();
        let counts = format!("{found} found · {} matches", self.hits.len());
        match &self.walk {
            Walk::Scanning => (format!("Scanning… {counts}"), false),
            Walk::Done { unreadable_dirs: 0 } => (counts, false),
            Walk::Done { unreadable_dirs } => {
                let folders = if *unreadable_dirs == 1 {
                    "folder"
                } else {
                    "folders"
                };
                (
                    format!("{counts} · {unreadable_dirs} unreadable {folders}"),
                    true,
                )
            }
            Walk::Failed(_) => (counts, true),
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let slot = div()
            .flex_none()
            .h(px(ROW_HEIGHT * VISIBLE_ROWS as f32))
            .m_1();
        if self.hits.is_empty() {
            let (message, failed): (SharedString, bool) = match &self.walk {
                Walk::Failed(message) => (message.clone().into(), true),
                Walk::Scanning => ("Searching…".into(), false),
                Walk::Done { .. } => ("No matches".into(), false),
            };
            return slot
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(ROW_HEIGHT))
                        .px_2()
                        .text_size(overlay::ROW_TEXT)
                        .truncate()
                        .text_color(if failed {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        })
                        .child(message),
                )
                .into_any_element();
        }
        slot.child(
            uniform_list(
                "search-hits",
                self.hits.len(),
                cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                    range
                        .filter_map(|index| {
                            let hit = this.hits.get(index)?;
                            Some(this.render_row(index, hit, cx))
                        })
                        .collect()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full(),
        )
        .into_any_element()
    }

    fn render_row(&self, index: usize, hit: &SearchHit, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let highlighted = self.highlight == Some(index);
        let candidate = &hit.candidate;
        // Quieter than the name, on either fill.
        let quiet = if highlighted {
            overlay::active_row(cx).text.opacity(0.8)
        } else {
            theme.muted_foreground
        };
        let (icon, icon_color) = if candidate.is_dir {
            (IconName::Folder, theme.warning)
        } else {
            (IconName::File, quiet)
        };
        let id = ElementId::from(Arc::<Path>::from(candidate.raw_path.as_path()));
        overlay::row(id, highlighted, cx)
            .child(Icon::new(icon).small().flex_none().text_color(icon_color))
            .child(
                div()
                    .flex_none()
                    .max_w(gpui_kit::relative(0.6))
                    .truncate()
                    .child(candidate.file_name.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(quiet)
                    .child(candidate.parent_rel.clone()),
            )
            .on_click({
                let (path, is_dir) = (candidate.raw_path.clone(), candidate.is_dir);
                cx.listener(move |this, _, _, cx| this.click_hit(path.clone(), is_dir, cx))
            })
            .into_any_element()
    }

    fn render_toggle(
        &self,
        id: &'static str,
        label: &'static str,
        tooltip: &'static str,
        on: bool,
        cx: &mut Context<Self>,
        toggle: fn(&mut Self, &mut Context<Self>),
    ) -> Button {
        Button::new(id)
            .debug_selector(move || id.into())
            .xsmall()
            .outline()
            .tab_stop(false)
            .label(label)
            .selected(on)
            .toggled(on)
            .tooltip(tooltip)
            .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx)))
    }
}

impl Drop for Search {
    fn drop(&mut self) {
        // Dropping the task does not stop a walk already running on a thread.
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Render for Search {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.render_list(cx);
        let ignored = self.render_toggle(
            "search-ignored",
            "Ignored",
            "Include .git, target and node_modules (Alt+I)",
            self.include_ignored,
            cx,
            Self::toggle_ignored,
        );
        let hidden = self.render_toggle(
            "search-hidden",
            "Hidden",
            "Include hidden files (Alt+H)",
            self.include_hidden,
            cx,
            Self::toggle_hidden,
        );
        let (status, warn) = self.status();
        let root = display_path(&self.root, &self.home);
        let theme = cx.theme();
        let glass = Glass::of(cx);
        overlay::frame(
            "search",
            overlay::panel(cx)
                .id("search-panel")
                .key_context(SEARCH)
                .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                    cx.stop_propagation();
                    this.move_highlight(-1, cx);
                }))
                .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                    cx.stop_propagation();
                    this.move_highlight(1, cx);
                }))
                // The window's Tab focus cycling would carry focus out of the search.
                .capture_action(|_: &IndentInline, _, cx| cx.stop_propagation())
                .capture_action(|_: &OutdentInline, _, cx| cx.stop_propagation())
                .capture_action(cx.listener(|this, _: &Escape, _, cx| this.dismiss(cx)))
                .on_action(
                    cx.listener(|this, _: &ToggleSearchIgnored, _, cx| this.toggle_ignored(cx)),
                )
                .on_action(
                    cx.listener(|this, _: &ToggleSearchHidden, _, cx| this.toggle_hidden(cx)),
                )
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss(cx)))
                .child(overlay::query(&self.input, IconName::Search, cx))
                .child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .px_3()
                        .py_1p5()
                        .border_b_1()
                        .border_color(glass.hairline)
                        .child(ignored)
                        .child(hidden)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(format!("in {root}")),
                        ),
                )
                .child(list)
                .child(
                    overlay::footer(cx)
                        .child(overlay::hint("↑↓", "Navigate", cx))
                        .child(overlay::hint("Enter", "Reveal", cx))
                        .child(overlay::hint("Esc", "Close", cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_right()
                                .when(warn, |el| el.text_color(theme.warning))
                                .child(status),
                        ),
                ),
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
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

        let (search, cx) = cx.add_window_view(|window, cx| {
            Search::new(root.clone(), PathBuf::from("/"), window, cx)
        });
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

    fn highlighted(
        search: &gpui_kit::Entity<Search>,
        cx: &mut gpui_kit::VisualTestContext,
    ) -> PathBuf {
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
        let add = |name: &str,
                   search: &gpui_kit::Entity<Search>,
                   cx: &mut gpui_kit::VisualTestContext| {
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
}
