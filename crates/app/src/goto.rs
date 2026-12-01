//! The GoTo bar: recent folders when empty, child-folder completion while a path
//! is typed. Folder reads run in the background and stale results are dropped.

use crate::glass::Glass;
use crate::overlay::{self, OverlayEvent};
use file_explorer_core::{
    accept_completion, display_path, fuzzy_rank, parse_path_query, rank_completions,
};
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::component::input::{
    Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveUp, OutdentInline,
};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, UniformListScrollHandle,
    Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const ROW_HEIGHT: f32 = 28.0;
/// Rows visible before the list scrolls.
const VISIBLE_ROWS: usize = 10;

#[derive(Clone)]
enum CandidateKind {
    Recent,
    /// The folder being completed in, offered so Enter on `/usr/` opens `/usr`.
    Parent,
    Child(String),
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
    names: Arc<Vec<String>>,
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
            InputEvent::Change => self.update_candidates(cx),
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
            Some(query) => match &self.listing {
                Some(listing) if listing.dir == query.parent => {
                    self.status = Status::Ready;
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
                            .map(|index| {
                                let name = listing.names[index].clone();
                                Candidate {
                                    path: listing.dir.join(&name),
                                    label: name.clone().into(),
                                    kind: CandidateKind::Child(name),
                                }
                            }),
                    );
                    Some(candidates)
                }
                _ => {
                    if self.reading.as_deref() != Some(query.parent.as_path()) {
                        self.read_folder(query.parent, cx);
                    }
                    self.status = Status::Reading;
                    None
                }
            },
        };
        if let Some(candidates) = candidates {
            self.candidates = candidates;
            self.highlight = (!self.candidates.is_empty()).then_some(0);
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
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
                let names = entries
                    .into_iter()
                    .filter(|entry| entry.kind.is_navigable())
                    .map(|entry| entry.name)
                    .collect();
                self.listing = Some(Listing {
                    dir,
                    names: Arc::new(names),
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
        let Some(candidate) = self.highlight.and_then(|index| self.candidates.get(index)) else {
            return;
        };
        let typed = self.input.read(cx).value().to_string();
        let text = match &candidate.kind {
            CandidateKind::Child(name) => accept_completion(&typed, name),
            CandidateKind::Recent => format!("{}/", display_path(&candidate.path, &self.home)),
            CandidateKind::Parent => return,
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
                .text_sm()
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
        let glass = Glass::of(cx);
        let highlighted = self.highlight == Some(index);
        let detail = match &candidate.kind {
            CandidateKind::Parent => Some("open this folder"),
            CandidateKind::Recent | CandidateKind::Child(_) => None,
        };
        div()
            .id(SharedString::from(format!(
                "goto-{}",
                candidate.path.display()
            )))
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .h(px(ROW_HEIGHT))
            .px_2()
            .rounded(theme.radius)
            .text_sm()
            .cursor_pointer()
            .when(highlighted, |el| {
                el.bg(theme.accent).text_color(theme.accent_foreground)
            })
            .when(!highlighted, |el| el.hover(|style| style.bg(glass.hover)))
            .child(
                Icon::new(IconName::Folder)
                    .small()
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
                        .text_color(theme.muted_foreground)
                        .child(detail),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.highlight = Some(index);
                this.confirm(cx);
            }))
            .into_any_element()
    }
}

impl Render for GoTo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list = self.render_list(cx);
        let theme = cx.theme();
        let glass = Glass::of(cx);
        let hint = |key: &'static str, label: &'static str| {
            h_flex()
                .gap_1()
                .child(Kbd::label(key).outline())
                .child(label)
        };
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
                .child(
                    div()
                        .flex_none()
                        .px_3()
                        .border_b_1()
                        .border_color(glass.hairline)
                        .child(
                            Input::new(&self.input)
                                .prefix(
                                    Icon::new(IconName::FolderOpen)
                                        .text_color(theme.muted_foreground),
                                )
                                .appearance(false)
                                .p_0(),
                        ),
                )
                .child(list)
                .child(
                    h_flex()
                        .flex_none()
                        .gap_3()
                        .px_3()
                        .py_1p5()
                        .border_t_1()
                        .border_color(glass.hairline)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(hint("Enter", "open"))
                        .child(hint("Tab", "complete"))
                        .child(hint("Esc", "close")),
                ),
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::GoTo;
    use crate::overlay::OverlayEvent;
    use file_explorer_core::{Entry, EntryKind};
    use gpui_kit::TestAppContext;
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
}
