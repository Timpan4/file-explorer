//! A keyboard-first, modal list or a single input prompt.
use super::{Workspace, overlays::Overlay};
use crate::{actions::*, overlay};
use file_explorer_core::fuzzy_rank;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp},
};
use gpui_kit::{prelude::FluentBuilder as _, *};

pub(super) enum Content {
    Choices(Vec<String>),
    Searchable(Vec<String>),
    Input {
        placeholder: String,
        initial: String,
        masked: bool,
    },
}

pub(super) enum Answer {
    Cancel,
    Row(usize),
    Text(String),
}

pub(super) struct Sheet {
    title: String,
    focus: FocusHandle,
    rows: Vec<String>,
    // Keep the original row ID when the query reorders or hides actions.
    visible: Vec<usize>,
    selected: usize,
    scroll: UniformListScrollHandle,
    input: Option<Entity<InputState>>,
    text_input: bool,
    _subscription: Option<Subscription>,
    _row_watch: Option<Subscription>,
}
impl EventEmitter<Answer> for Sheet {}

impl Workspace {
    pub(super) fn sheet_open(&self) -> bool {
        self.overlay
            .as_ref()
            .is_some_and(|o| o.view.clone().downcast::<Sheet>().is_ok())
    }

    pub(super) fn watch_sheet_row<G: Global>(
        &self,
        row: usize,
        label: fn(&App) -> String,
        cx: &mut App,
    ) {
        if let Some(sheet) = self
            .overlay
            .as_ref()
            .and_then(|o| o.view.clone().downcast::<Sheet>().ok())
        {
            sheet.update(cx, |this, cx| {
                this._row_watch = Some(cx.observe_global::<G>(move |sheet, cx| {
                    if let Some(text) = sheet.rows.get_mut(row) {
                        *text = label(cx);
                        cx.notify();
                    }
                }));
            });
        }
    }

    pub(super) fn sheet(
        &mut self,
        title: impl Into<String>,
        content: Content,
        window: &mut Window,
        cx: &mut Context<Self>,
        finish: impl FnOnce(&mut Self, &Answer, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.batch_dialog_open() {
            return;
        }
        let sheet = cx.new(|cx| Sheet::new(title.into(), content, window, cx));
        let mut finish = Some(finish);
        let subscription = cx.subscribe_in(&sheet, window, move |this, _, answer, window, cx| {
            if let Some(finish) = finish.take() {
                this.overlay = None;
                this.focus_list(window, cx);
                finish(this, answer, window, cx);
                cx.notify();
            }
        });
        self.index_lookup = None;
        self.overlay = Some(Overlay::new(sheet.into(), vec![subscription]));
        cx.notify();
    }
}

impl Sheet {
    fn new(title: String, content: Content, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let mut sheet = Self {
            title,
            focus,
            rows: Vec::new(),
            visible: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            input: None,
            text_input: matches!(content, Content::Input { .. }),
            _subscription: None,
            _row_watch: None,
        };
        let field = match content {
            Content::Choices(rows) => {
                sheet.rows = rows;
                window.focus(&sheet.focus, cx);
                None
            }
            Content::Searchable(rows) => {
                sheet.rows = rows;
                Some(("Find a command or shortcut".into(), String::new(), false))
            }
            Content::Input {
                placeholder,
                initial,
                masked,
            } => Some((placeholder, initial, masked)),
        };
        if let Some((placeholder, initial, masked)) = field {
            let field = cx.new(|cx| {
                let mut field = InputState::new(window, cx)
                    .placeholder(placeholder)
                    .masked(masked);
                field.set_value(initial, window, cx);
                field.focus(window, cx);
                field
            });
            sheet._subscription =
                Some(cx.subscribe(&field, |this, input, event, cx| match event {
                    InputEvent::Change if !this.rows.is_empty() => {
                        this.visible = fuzzy_rank(
                            &input.read(cx).value(),
                            this.rows.iter().map(String::as_str),
                        );
                        this.selected = 0;
                        this.scroll.scroll_to_item(0, ScrollStrategy::Nearest);
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => this.submit(cx),
                    _ => {}
                }));
            sheet.input = Some(field);
        }
        sheet.visible = (0..sheet.rows.len()).collect();
        sheet
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        if let Some(&row) = self.visible.get(self.selected) {
            cx.emit(Answer::Row(row));
        } else if self.text_input
            && let Some(input) = &self.input
        {
            cx.emit(Answer::Text(input.read(cx).value().to_string()));
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.visible.is_empty() {
            return;
        }
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.visible.len() - 1);
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }
}

impl Render for Sheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = (window.viewport_size().height - px(180.))
            .max(px(28.))
            .min(px(28. * self.visible.len().min(12) as f32));
        let panel = overlay::panel(cx)
            .track_focus(&self.focus)
            .key_context(SHEET)
            .debug_selector(|| "choice-sheet".into())
            .on_action(cx.listener(|this, _: &ChoiceUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &ChoiceDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &ChoiceApply, _, cx| this.submit(cx)))
            .on_action(cx.listener(|_, _: &ChoiceCancel, _, cx| cx.emit(Answer::Cancel)))
            .on_action(cx.listener(|_, _: &Escape, _, cx| cx.emit(Answer::Cancel)))
            .when(!self.rows.is_empty() && self.input.is_some(), |panel| {
                panel
                    .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                        cx.stop_propagation();
                        this.step(-1, cx);
                    }))
                    .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                        cx.stop_propagation();
                        this.step(1, cx);
                    }))
            })
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(cx.theme().foreground)
                    .child(self.title.clone()),
            )
            .when_some(self.input.as_ref(), |p, input| {
                p.child(div().px_3().pb_2().child(Input::new(input).small()))
            })
            .when(!self.text_input && self.visible.is_empty(), |panel| {
                panel.child(
                    div()
                        .px_3()
                        .py_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("No matching commands"),
                )
            })
            .when(!self.visible.is_empty(), |panel| {
                panel.child(
                    uniform_list(
                        "choice-list",
                        self.visible.len(),
                        cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                            range
                                .map(|position| {
                                    let i = this.visible[position];
                                    let label = this.rows[i]
                                        .split("    ")
                                        .next()
                                        .unwrap_or_default()
                                        .to_owned();
                                    overlay::row(("choice", i), position == this.selected, cx)
                                        .debug_selector(move || format!("choice-{label}"))
                                        .child(
                                            div().flex_1().truncate().child(this.rows[i].clone()),
                                        )
                                        .on_click(
                                            cx.listener(move |_, _, _, cx| cx.emit(Answer::Row(i))),
                                        )
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .track_scroll(&self.scroll)
                    .h(height)
                    .mx_1(),
                )
            })
            .child(
                overlay::footer(cx)
                    .child(
                        Button::new("choice-apply")
                            .small()
                            .ghost()
                            .label("Continue   Enter")
                            .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("choice-cancel")
                            .small()
                            .ghost()
                            .label("Cancel   Esc")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Answer::Cancel))),
                    ),
            );
        overlay::frame("choice-frame", panel, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::{Answer, Content, Sheet, Workspace};
    use crate::thumbnails::DiskCache;
    use gpui_kit::{TestAppContext, px, size};

    #[gpui_kit::test]
    fn empty_search_keeps_the_sheet_open_and_cache_changes_update_the_live_row(
        cx: &mut TestAppContext,
    ) {
        let root = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
            cx.set_global(DiskCache::new(root.path().join("cache")));
        });
        let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(root.path().to_owned(), w, cx));
        cx.simulate_resize(size(px(1000.), px(700.)));
        cx.update(|w, cx| {
            w.activate_window();
            ws.update(cx, |ws, cx| {
                ws.sheet(
                    "No choices",
                    Content::Searchable(vec!["Open".into()]),
                    w,
                    cx,
                    |_, answer, _, _| {
                        assert!(matches!(answer, Answer::Cancel));
                    },
                )
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("choice-Open").is_some());
        cx.simulate_input("zzzzzz");
        cx.run_until_parked();
        assert!(cx.debug_bounds("choice-Open").is_none());
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|_, cx| assert!(ws.read(cx).sheet_open()));
        cx.simulate_keystrokes("escape ctrl-,");
        cx.run_until_parked();
        let sheet = cx.update(|_, cx| {
            ws.read(cx)
                .overlay
                .as_ref()
                .unwrap()
                .view
                .clone()
                .downcast::<Sheet>()
                .ok()
                .unwrap()
        });
        cx.update(|_, cx| assert!(sheet.read(cx).rows[5].ends_with("On")));
        let dir = root.path().join("cache");
        std::fs::rename(&dir, root.path().join("before")).unwrap();
        std::fs::write(&dir, "unavailable").unwrap();
        cx.update(|_, cx| DiskCache::configure(true, cx));
        cx.run_until_parked();
        cx.update(|_, cx| assert!(sheet.read(cx).rows[5].ends_with("Unavailable")));
    }
}
