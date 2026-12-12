use super::{Workspace, overlays::Overlay};
use crate::actions::*;
use crate::file_ops::{FileOpsQueue, Work};
use crate::overlay::{self, OverlayEvent};
use file_explorer_fs::recovery::{TrashEntry, trash_entries};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::Path;
use std::sync::Arc;

impl Workspace {
    pub(super) fn trash_open(&self) -> bool {
        self.overlay
            .as_ref()
            .is_some_and(|o| o.view.clone().downcast::<Trash>().is_ok())
    }
    pub(super) fn open_trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.batch_dialog_open() {
            return;
        }
        let queue = self.file_ops.clone();
        let trash = cx.new(|cx| Trash::new(queue, window, cx));
        let close = cx.subscribe_in(&trash, window, |this, _, _: &OverlayEvent, window, cx| {
            this.overlay = None;
            this.focus_list(window, cx);
            cx.notify();
        });
        self.index_lookup = None;
        self.overlay = Some(Overlay::new(trash.into(), vec![close]));
        cx.notify();
    }
}

struct Trash {
    focus: FocusHandle,
    queue: Entity<FileOpsQueue>,
    items: Vec<TrashEntry>,
    purgeable: usize,
    message: Option<String>,
    selected: Option<usize>,
    scroll: UniformListScrollHandle,
    confirming: bool,
    _queue: Subscription,
    _finished: Subscription,
    read: Option<Task<()>>,
}
impl EventEmitter<OverlayEvent> for Trash {}

impl Trash {
    fn new(queue: Entity<FileOpsQueue>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let subscription = cx.observe(&queue, |_, _, cx| cx.notify());
        let finished = cx.subscribe(&queue, |this, _, _: &crate::file_ops::Finished, cx| {
            this.reload(cx)
        });
        let mut browser = Self {
            focus,
            queue,
            items: Vec::new(),
            purgeable: 0,
            message: Some("Reading Trash…".into()),
            selected: None,
            scroll: UniformListScrollHandle::new(),
            confirming: false,
            _queue: subscription,
            _finished: finished,
            read: None,
        };
        browser.reload(cx);
        browser
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.items.clear();
        self.purgeable = 0;
        self.selected = None;
        self.confirming = false;
        self.message = Some("Reading Trash…".into());
        self.read = Some(cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async { trash_entries() }).await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(items) => {
                        this.message = items.is_empty().then(|| "Trash is empty".into());
                        this.purgeable = items
                            .iter()
                            .filter(|item| item.purge_blocker().is_none())
                            .count();
                        if this.purgeable < items.len() {
                            this.message = Some(format!(
                                "{} items cannot be emptied. They can still be restored.",
                                items.len() - this.purgeable
                            ));
                        }
                        this.items = items;
                    }
                    Err(e) => this.message = Some(format!("Cannot open Trash. {e}")),
                }
                cx.notify();
            })
            .ok();
        }));

        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.items.is_empty() || self.confirming {
            return;
        }
        let index = self.selected.map_or(0, |i| {
            i.saturating_add_signed(delta).min(self.items.len() - 1)
        });
        self.selected = Some(index);
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn restore(&mut self, cx: &mut Context<Self>) {
        if self.confirming || self.queue.read(cx).is_busy() {
            return;
        }
        if let Some(item) = self.selected.and_then(|i| self.items.get(i)).cloned() {
            self.queue
                .update(cx, |queue, cx| queue.work(Work::Restore(item), cx));
            cx.emit(OverlayEvent::Dismiss { refocus: true });
        }
    }

    fn ask(&mut self, cx: &mut Context<Self>) {
        self.confirming = self.purgeable > 0 && !self.queue.read(cx).is_busy();
        cx.notify();
    }

    fn empty(&mut self, cx: &mut Context<Self>) {
        if self.confirming && !self.queue.read(cx).is_busy() {
            let items = std::mem::take(&mut self.items)
                .into_iter()
                .filter(|item| item.purge_blocker().is_none())
                .collect();
            self.queue
                .update(cx, |queue, cx| queue.work(Work::Empty(items), cx));
            cx.emit(OverlayEvent::Dismiss { refocus: true });
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.confirming {
            self.confirming = false;
            cx.notify();
        } else {
            cx.emit(OverlayEvent::Dismiss { refocus: true });
        }
    }

    fn row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let item = &self.items[i];
        let path = item.original();
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let parent = path.parent().unwrap_or(Path::new("")).display().to_string();
        let date = chrono::DateTime::from_timestamp(item.deleted, 0)
            .filter(|_| item.deleted > 0)
            .map(|d| {
                d.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        overlay::row(
            ElementId::from(Arc::<Path>::from(item.id())),
            self.selected == Some(i),
            cx,
        )
        .child(div().max_w(relative(0.45)).truncate().child(name))
        .child(div().flex_1().min_w_0().truncate().text_xs().child(parent))
        .child(
            div().text_xs().child(
                item.purge_blocker()
                    .map_or(date, |reason| format!("Restore only · {reason}")),
            ),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.selected = Some(i);
            cx.notify();
        }))
        .into_any_element()
    }
}

impl Render for Trash {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.queue.read(cx).is_busy();
        let count = self.items.len();
        let panel = overlay::panel(cx)
            .track_focus(&self.focus)
            .key_context(TRASH)
            .debug_selector(|| "trash-browser".into())
            .on_action(cx.listener(|this, _: &CloseTrash, _, cx| this.close(cx)))
            .on_action(cx.listener(|this, _: &TrashUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &TrashDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &RestoreTrash, _, cx| this.restore(cx)))
            .on_action(cx.listener(|this, _: &EmptyTrash, _, cx| this.ask(cx)))
            .on_action(cx.listener(|this, _: &ConfirmEmpty, _, cx| this.empty(cx)))
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .child(format!("Trash   ·   {count}")),
            )
            .map(|panel| {
                if self.confirming {
                    panel
                        .child(
                            div()
                                .px_3()
                                .py_2()
                                .text_sm()
                                .text_color(cx.theme().danger)
                                .child(format!(
                                    "Permanently remove {} items? {} will remain in Trash. This cannot be undone.", self.purgeable, count - self.purgeable
                                )),
                        )
                        .child(
                            overlay::footer(cx)
                                .child(
                                    Button::new("cancel-empty")
                                        .small()
                                        .ghost()
                                        .label("Cancel   Esc")
                                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                                )
                                .child(
                                    Button::new("confirm-empty")
                                        .small()
                                        .disabled(busy)
                                        .label("Delete permanently   Ctrl+Enter")
                                        .on_click(cx.listener(|this, _, _, cx| this.empty(cx))),
                                ),
                        )
                } else {
                    let height = (window.viewport_size().height - px(180.))
                        .max(px(28.))
                        .min(px(28. * count.min(12) as f32));
                    panel
                        .when_some(self.message.clone(), |panel, message| {
                            panel.child(div().px_3().py_2().text_sm().child(message))
                        })
                        .when(count > 0, |panel| {
                            panel.child(
                                uniform_list(
                                    "trash-items",
                                    count,
                                    cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                                        range.map(|index| this.row(index, cx)).collect()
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
                                    Button::new("restore-item")
                                        .small()
                                        .ghost()
                                        .label("Restore   Enter")
                                        .disabled(busy || self.selected.is_none())
                                        .on_click(cx.listener(|this, _, _, cx| this.restore(cx))),
                                )
                                .child(
                                    Button::new("empty-trash")
                                        .small()
                                        .ghost()
                                        .label("Empty Trash   Ctrl+E")
                                        .disabled(busy || self.purgeable == 0)
                                        .on_click(cx.listener(|this, _, _, cx| this.ask(cx))),
                                )
                                .child(div().flex_1())
                                .child(
                                    Button::new("close-trash")
                                        .small()
                                        .ghost()
                                        .label("Close   Esc")
                                        .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                                ),
                        )
                }
            });
        overlay::frame("trash-overlay", panel, cx)
    }
}
