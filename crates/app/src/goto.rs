//! The GoTo bar: recent folders when empty, child-folder completion while a path
//! is typed. Folder reads run in the background and stale results are dropped.

use crate::overlay::{self, OverlayEvent, ROW_HEIGHT, VISIBLE_ROWS};
use file_explorer_core::{
    accept_completion, display_path, fuzzy_rank, parse_path_query, rank_completions, typeable_path,
};
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::component::input::{
    Escape, IndentInline, InputEvent, InputState, MoveDown, MoveUp, OutdentInline,
};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone)]
enum CandidateKind {
    Recent,
    /// The folder being completed in, offered so Enter on `/usr/` opens `/usr`.
    Parent,
    Child,
}

#[derive(Clone)]
struct Candidate {
    kind: CandidateKind,
    label: SharedString,
    path: PathBuf,
}

enum Status {
    Ready,
    Reading,
    Failed(String),
}

/// Child folder names of `dir`, as last read.
struct Listing {
    dir: PathBuf,
    /// Display names, for ranking and labels.
    names: Arc<Vec<String>>,
    /// The on-disk names, index for index; paths join these, since two display
    /// names can look alike.
    raw_names: Arc<Vec<OsString>>,
}

pub struct GoTo {
    input: Entity<InputState>,
    home: PathBuf,
    recent: Vec<PathBuf>,
    candidates: Vec<Candidate>,
    highlight: Option<usize>,
    status: Status,
    listing: Option<Listing>,
    /// Folder whose read is in flight.
    reading: Option<PathBuf>,
    /// Enter was pressed while a read was in flight; it applies when the read lands.
    confirm_when_read: bool,
    /// Bumped per read; results from an older read are dropped.
    generation: u64,
    cancel: Arc<AtomicBool>,
    _read_task: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<OverlayEvent> for GoTo {}

impl GoTo {
    /// `recent` lists folders most recent first.
    pub fn new(
        recent: Vec<PathBuf>,
        home: PathBuf,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Folder path or recent folder");
            input.set_value(query.to_string(), window, cx);
            input
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        // The input is the only focusable element, so clicks on rows or the footer
        // leave focus in it.
        let input_focus = input.focus_handle(cx);
        let subscriptions = vec![
            cx.subscribe_in(&input, window, Self::on_input_event),
            overlay::dismiss_on_focus_out(&input_focus, window, cx),
        ];
        let mut goto = Self {
            input,
            home,
            recent,
            candidates: Vec::new(),
            highlight: None,
            status: Status::Ready,
            listing: None,
            reading: None,
            confirm_when_read: false,
            generation: 0,
            cancel: Arc::default(),
            _read_task: None,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        };
        goto.update_candidates(cx);
        goto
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
                // Enter applied to the query it was pressed on, not a later one.
                self.confirm_when_read = false;
                self.update_candidates(cx)
            }
            InputEvent::PressEnter { .. } => self.confirm(cx),
            _ => {}
        }
    }

    /// Recomputes the candidates for the typed text, starting a folder read when
    /// the folder being completed in is not the one last read. While that read
    /// runs, the previous rows stay (dimmed) so the list keeps its size.
    fn update_candidates(&mut self, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).value().to_string();
        let candidates = match parse_path_query(&typed, &self.home) {
            None => {
                self.cancel_read();
                self.status = Status::Ready;
                self.confirm_when_read = false;
                let labels: Vec<String> = self
                    .recent
                    .iter()
                    .map(|path| display_path(path, &self.home))
                    .collect();
                let recent = fuzzy_rank(&typed, labels.iter().map(String::as_str))
                    .into_iter()
                    .map(|index| Candidate {
                        kind: CandidateKind::Recent,
                        label: labels[index].clone().into(),
                        path: self.recent[index].clone(),
                    })
                    .collect();
                Some(recent)
            }
            Some(query) if self.is_listed(&query.parent) => {
                self.cancel_read();
                self.status = Status::Ready;
                self.listing.as_ref().map(|listing| {
                    let mut candidates = Vec::new();
                    if query.partial.is_empty() {
                        candidates.push(Candidate {
                            kind: CandidateKind::Parent,
                            label: display_path(&listing.dir, &self.home).into(),
                            path: listing.dir.clone(),
                        });
                    }
                    candidates.extend(
                        rank_completions(&listing.names, &query.partial)
                            .into_iter()
                            .map(|index| Candidate {
                                path: listing.dir.join(&listing.raw_names[index]),
                                label: listing.names[index].clone().into(),
                                kind: CandidateKind::Child,
                            }),
                    );
                    candidates
                })
            }
            Some(query) => {
                if self.reading.as_deref() != Some(query.parent.as_path()) {
                    self.read_folder(query.parent, cx);
                }
                self.status = Status::Reading;
                None
            }
        };
        if let Some(candidates) = candidates {
            self.candidates = candidates;
            self.highlight = (!self.candidates.is_empty()).then_some(0);
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn is_listed(&self, dir: &Path) -> bool {
        self.listing
            .as_ref()
            .is_some_and(|listing| listing.dir == dir)
    }

    /// Drops the folder read in flight, when the typed text no longer needs it.
    fn cancel_read(&mut self) {
        if self.reading.take().is_some() {
            self.cancel.store(true, Ordering::Relaxed);
            self.generation += 1;
            self._read_task = None;
            self.confirm_when_read = false;
        }
    }

    fn read_folder(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.generation += 1;
        self.reading = Some(dir.clone());
        let generation = self.generation;
        let cancel = self.cancel.clone();
        self._read_task = Some(cx.spawn(async move |this, cx| {
            let result = {
                let dir = dir.clone();
                cx.background_spawn(async move { fs::list_directory(&dir, &cancel) })
                    .await
            };
            this.update(cx, |goto, cx| goto.apply_read(generation, dir, result, cx))
                .ok();
        }));
    }

    fn apply_read(
        &mut self,
        generation: u64,
        dir: PathBuf,
        result: Result<Vec<file_explorer_core::Entry>, FsError>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.reading = None;
        match result {
            Ok(entries) => {
                let (names, raw_names) = entries
                    .into_iter()
                    .filter(|entry| entry.kind.is_navigable())
                    .map(|entry| (entry.name, entry.raw_name))
                    .unzip();
                self.listing = Some(Listing {
                    dir,
                    names: Arc::new(names),
                    raw_names: Arc::new(raw_names),
                });
                self.update_candidates(cx);
                if std::mem::take(&mut self.confirm_when_read) {
                    self.confirm(cx);
                }
            }
            Err(FsError::Cancelled) => {}
            Err(error) => {
                self.confirm_when_read = false;
                self.candidates.clear();
                self.highlight = None;
                self.status = Status::Failed(format!(
                    "Cannot read {}: {error}",
                    display_path(&dir, &self.home)
                ));
                cx.notify();
            }
        }
    }

    fn move_highlight(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.candidates.len();
        if count == 0 {
            return;
        }
        let next = match self.highlight {
            Some(current) => (current as isize + step).rem_euclid(count as isize) as usize,
            None if step < 0 => count - 1,
            None => 0,
        };
        self.highlight = Some(next);
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Tab: put the highlighted folder in the input so completion continues inside it.
    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Dimmed rows belong to the previous folder.
        if matches!(self.status, Status::Reading) {
            return;
        }
        let Some(candidate) = self.highlight.and_then(|index| self.candidates.get(index)) else {
            return;
        };
        // Typed text cannot hold a name that is not UTF-8; Enter and clicks still
        // open such a folder by its exact path. A child is spelled by its own name
        // only, after a prefix that already parses to its folder.
        let typed = self.input.read(cx).value().to_string();
        let text = match &candidate.kind {
            CandidateKind::Child => candidate
                .path
                .file_name()
                .and_then(OsStr::to_str)
                .map(|name| accept_completion(&typed, name)),
            CandidateKind::Recent => {
                typeable_path(&candidate.path, &self.home).map(|path| format!("{path}/"))
            }
            CandidateKind::Parent => return,
        };
        let Some(text) = text else {
            return;
        };
        self.input
            .update(cx, |input, cx| input.set_value(text, window, cx));
        // A programmatic write emits no change event.
        self.update_candidates(cx);
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        // The rows on screen belong to the previous folder until the read lands.
        if matches!(self.status, Status::Reading) {
            self.confirm_when_read = true;
            return;
        }
        if let Some(candidate) = self.highlight.and_then(|index| self.candidates.get(index)) {
            cx.emit(OverlayEvent::Navigate(candidate.path.clone()));
        }
    }

    /// Dimmed rows belong to the previous folder, so clicking one does nothing.
    fn click_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if matches!(self.status, Status::Reading) {
            return;
        }
        self.highlight = Some(index);
        self.confirm(cx);
    }

    fn dismiss(&mut self, cx: &mut Context<Self>) {
        cx.stop_propagation();
        cx.emit(OverlayEvent::Dismiss { refocus: true });
    }

    fn render_list(&self, cx: &mut Context<Self>) -> gpui_kit::AnyElement {
        let theme = cx.theme();
        if self.candidates.is_empty() {
            let typed_empty = self.input.read(cx).value().is_empty();
            let message: SharedString = match &self.status {
                Status::Reading => "Reading folder…".into(),
                Status::Failed(message) => message.clone().into(),
                Status::Ready if typed_empty => "No recent folders".into(),
                Status::Ready => "No matching folders".into(),
            };
            let failed = matches!(self.status, Status::Failed(_));
            return div()
                .flex()
                .items_center()
                .h(px(ROW_HEIGHT))
                .m_1()
                .px_2()
                .text_size(overlay::ROW_TEXT)
                .truncate()
                .text_color(if failed {
                    theme.danger
                } else {
                    theme.muted_foreground
                })
                .child(message)
                .into_any_element();
        }
        let count = self.candidates.len();
        let height = ROW_HEIGHT * count.min(VISIBLE_ROWS) as f32;
        let stale = matches!(self.status, Status::Reading);
        uniform_list(
            "goto-candidates",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                range
                    .filter_map(|index| {
                        let candidate = this.candidates.get(index)?;
                        Some(this.render_row(index, candidate, cx))
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .h(px(height))
        .m_1()
        .when(stale, |list| list.opacity(0.5))
        .into_any_element()
    }

    fn render_row(
        &self,
        index: usize,
        candidate: &Candidate,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let theme = cx.theme();
        let highlighted = self.highlight == Some(index);
        let detail = match &candidate.kind {
            CandidateKind::Parent => Some("open this folder"),
            CandidateKind::Recent | CandidateKind::Child => None,
        };
        let detail_color = if highlighted {
            overlay::active_row(cx).text.opacity(0.8)
        } else {
            theme.muted_foreground
        };
        let id = SharedString::from(format!("goto-{}", candidate.path.display()));
        overlay::row(id, highlighted, cx)
            .child(
                Icon::new(IconName::Folder)
                    .small()
                    .flex_none()
                    .text_color(theme.warning),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(candidate.label.clone()),
            )
            .when_some(detail, |el, detail| {
                el.child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(detail_color)
                        .child(detail),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| this.click_row(index, cx)))
            .into_any_element()
    }
}

impl Render for GoTo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.render_list(cx);
        overlay::frame(
            "goto",
            overlay::panel(cx)
                .id("goto-panel")
                .key_context("GoTo")
                .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                    cx.stop_propagation();
                    this.move_highlight(-1, cx);
                }))
                .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                    cx.stop_propagation();
                    this.move_highlight(1, cx);
                }))
                .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                    cx.stop_propagation();
                    this.accept(window, cx);
                }))
                // The window's Tab focus cycling would carry focus out of GoTo.
                .capture_action(|_: &OutdentInline, _, cx| cx.stop_propagation())
                .capture_action(cx.listener(|this, _: &Escape, _, cx| this.dismiss(cx)))
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.dismiss(cx)))
                .child(overlay::query(&self.input, IconName::FolderOpen, cx))
                .child(list)
                .child(
                    overlay::footer(cx)
                        .child(overlay::hint("Enter", "Open", cx))
                        .child(overlay::hint("Tab", "Complete", cx))
                        .child(overlay::hint("Esc", "Close", cx)),
                ),
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{GoTo, Status};
    use crate::overlay::OverlayEvent;
    use file_explorer_core::{Entry, EntryKind};
    use gpui_kit::TestAppContext;
    use gpui_kit::component::input::InputEvent;
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    #[gpui_kit::test]
    fn a_superseded_read_never_lands(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let first = tempfile::tempdir().expect("temp dir");
        let second = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(second.path().join("from-second")).expect("create folder");
        let (first, second) = (first.path().to_path_buf(), second.path().to_path_buf());

        let (goto, cx) = cx.add_window_view(|window, cx| {
            GoTo::new(Vec::new(), PathBuf::from("/"), "", window, cx)
        });
        goto.update(cx, |goto, cx| {
            goto.read_folder(first.clone(), cx);
            let stale = goto.generation;
            goto.read_folder(second.clone(), cx);
            let late = vec![Entry::new("from-first", EntryKind::Directory)];
            goto.apply_read(stale, first.clone(), Ok(late), cx);
            assert!(goto.listing.is_none());
        });
        cx.run_until_parked();

        goto.read_with(cx, |goto, _| {
            let listing = goto.listing.as_ref().expect("second read landed");
            assert_eq!(listing.dir, second);
            assert_eq!(*listing.names, vec!["from-second".to_string()]);
        });
    }

    #[gpui_kit::test]
    fn enter_during_a_read_opens_the_match_once_it_lands(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let root = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(root.path().join("projects")).expect("create folder");
        let root = root.path().to_path_buf();
        let typed = format!("{}/proj", root.display());

        let (goto, cx) = cx.add_window_view(|window, cx| {
            GoTo::new(Vec::new(), PathBuf::from("/"), "", window, cx)
        });
        let opened = Rc::new(RefCell::new(None));
        let _subscription = cx.update(|_, cx| {
            let opened = opened.clone();
            cx.subscribe(&goto, move |_, event: &OverlayEvent, _| {
                if let OverlayEvent::Navigate(path) = event {
                    *opened.borrow_mut() = Some(path.clone());
                }
            })
        });
        // Typing starts the read of `root`; Enter in the same turn must wait for it.
        cx.update(|window, cx| {
            goto.update(cx, |goto, cx| {
                goto.input
                    .update(cx, |input, cx| input.set_value(typed, window, cx));
                goto.update_candidates(cx);
                goto.confirm(cx);
            })
        });
        assert_eq!(*opened.borrow(), None);
        cx.run_until_parked();

        assert_eq!(*opened.borrow(), Some(root.join("projects")));
    }

    type Opened = Rc<RefCell<Vec<PathBuf>>>;

    fn open_goto(
        cx: &mut TestAppContext,
    ) -> (
        gpui_kit::Entity<GoTo>,
        &mut gpui_kit::VisualTestContext,
        Opened,
        gpui_kit::Subscription,
    ) {
        cx.update(crate::init);
        let recent = vec![PathBuf::from("/recent")];
        let (goto, cx) =
            cx.add_window_view(|window, cx| GoTo::new(recent, PathBuf::from("/"), "", window, cx));
        let opened = Opened::default();
        let subscription = cx.update(|_, cx| {
            let opened = opened.clone();
            cx.subscribe(&goto, move |_, event: &OverlayEvent, _| {
                if let OverlayEvent::Navigate(path) = event {
                    opened.borrow_mut().push(path.clone());
                }
            })
        });
        (goto, cx, opened, subscription)
    }

    /// Types `text` as the user would: the input changes, then reports it.
    fn type_text(goto: &gpui_kit::Entity<GoTo>, text: &str, cx: &mut gpui_kit::VisualTestContext) {
        cx.update(|window, cx| {
            goto.update(cx, |goto, cx| {
                let input = goto.input.clone();
                input.update(cx, |input, cx| {
                    input.set_value(text.to_string(), window, cx)
                });
                goto.on_input_event(&input, &InputEvent::Change, window, cx);
            })
        });
    }

    #[gpui_kit::test]
    fn editing_after_enter_drops_the_pending_confirmation(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(root.path().join("projects")).expect("create folder");
        let root = root.path().to_path_buf();
        let (goto, cx, opened, _subscription) = open_goto(cx);

        type_text(&goto, &format!("{}/proj", root.display()), cx);
        goto.update(cx, |goto, cx| goto.confirm(cx));
        type_text(&goto, &format!("{}/pro", root.display()), cx);
        cx.run_until_parked();

        assert!(opened.borrow().is_empty());
    }

    #[gpui_kit::test]
    fn a_read_the_query_no_longer_needs_cannot_replace_its_rows(cx: &mut TestAppContext) {
        let (goto, cx, _opened, _subscription) = open_goto(cx);
        let missing = tempfile::tempdir()
            .expect("temp dir")
            .path()
            .join("missing");

        type_text(&goto, &format!("{}/", missing.display()), cx);
        type_text(&goto, "", cx);
        cx.run_until_parked();

        goto.read_with(cx, |goto, _| {
            assert!(matches!(goto.status, Status::Ready));
            let paths: Vec<_> = goto.candidates.iter().map(|c| c.path.clone()).collect();
            assert_eq!(paths, [PathBuf::from("/recent")]);
        });
    }

    #[gpui_kit::test]
    fn dimmed_rows_ignore_tab_and_clicks(cx: &mut TestAppContext) {
        let root = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir_all(root.path().join("alpha/inner")).expect("create folders");
        let root = root.path().to_path_buf();
        let (goto, cx, opened, _subscription) = open_goto(cx);
        type_text(&goto, &format!("{}/", root.display()), cx);
        cx.run_until_parked();

        // A read of `alpha` starts; the rows still list `root`.
        let typed = format!("{}/alpha/", root.display());
        type_text(&goto, &typed, cx);
        cx.update(|window, cx| {
            goto.update(cx, |goto, cx| {
                assert!(matches!(goto.status, Status::Reading));
                goto.click_row(1, cx);
                goto.accept(window, cx);
                assert_eq!(goto.input.read(cx).value(), typed.as_str());
            })
        });
        cx.run_until_parked();
        assert!(opened.borrow().is_empty());
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    fn look_alike_folder_names_open_their_own_paths(cx: &mut TestAppContext) {
        use std::os::unix::ffi::OsStringExt as _;
        let root = tempfile::tempdir().expect("temp dir");
        let invalid = root
            .path()
            .join(std::ffi::OsString::from_vec(b"caf\xff".to_vec()));
        let replacement = root.path().join("caf\u{FFFD}");
        for path in [&invalid, &replacement] {
            std::fs::create_dir(path).expect("create folder");
        }
        let (goto, cx, opened, _subscription) = open_goto(cx);
        type_text(&goto, &format!("{}/caf", root.path().display()), cx);
        cx.run_until_parked();

        let count = goto.read_with(cx, |goto, _| goto.candidates.len());
        assert_eq!(count, 2);
        for index in 0..count {
            goto.update(cx, |goto, cx| goto.click_row(index, cx));
        }
        let mut paths = opened.borrow().clone();
        paths.sort();
        let mut expected = vec![invalid.clone(), replacement];
        expected.sort();
        assert_eq!(paths, expected);

        // Tab cannot write the invalid name as text, so it leaves the input alone.
        let typed = format!("{}/caf", root.path().display());
        cx.update(|window, cx| {
            goto.update(cx, |goto, cx| {
                let index = goto
                    .candidates
                    .iter()
                    .position(|candidate| candidate.path == invalid)
                    .expect("invalid name listed");
                goto.highlight = Some(index);
                goto.accept(window, cx);
                assert_eq!(goto.input.read(cx).value(), typed.as_str());
            })
        });
    }

    #[cfg(unix)]
    #[gpui_kit::test]
    fn tab_completes_inside_a_home_whose_name_is_not_utf8(cx: &mut TestAppContext) {
        use std::os::unix::ffi::OsStringExt as _;
        let root = tempfile::tempdir().expect("temp dir");
        let home = root
            .path()
            .join(std::ffi::OsString::from_vec(b"m\xe9".to_vec()));
        let dev = home.join("dev");
        std::fs::create_dir_all(&dev).expect("create folders");
        cx.update(crate::init);
        let (goto, cx) = cx.add_window_view(|window, cx| {
            GoTo::new(vec![dev.clone()], home.clone(), "", window, cx)
        });

        // `~/` stands for the home folder exactly, so both rows can be written as text.
        for typed in ["", "~/de"] {
            type_text(&goto, typed, cx);
            cx.run_until_parked();
            cx.update(|window, cx| {
                goto.update(cx, |goto, cx| {
                    let index = goto
                        .candidates
                        .iter()
                        .position(|candidate| candidate.path == dev)
                        .expect("dev listed");
                    goto.highlight = Some(index);
                    goto.accept(window, cx);
                    assert_eq!(goto.input.read(cx).value(), "~/dev/", "typed {typed:?}");
                })
            });
        }
    }
}
