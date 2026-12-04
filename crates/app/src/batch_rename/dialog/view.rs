use super::Dialog;
use crate::actions::*;
use crate::glass::Glass;
use crate::overlay;
use file_explorer_core::batch_rename::{Row, Status};
use gpui_kit::base::TestTextExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Escape, IndentInline, Input, InputState, OutdentInline};
use gpui_kit::component::select::Select;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::{base::StyledExt as _, prelude::FluentBuilder as _, *};
use std::ops::Range;

const ROW_HEIGHT: f32 = 26.0;

impl Dialog {
    fn summary(&self) -> (String, bool) {
        if let Some(error) = self.recheck_error.as_ref().or(self.error.as_ref()) {
            (error.clone(), true)
        } else if self.running {
            ("Renaming…".into(), false)
        } else if self.snapshot.is_none() {
            ("Checking selected entries…".into(), false)
        } else if self.recheck_task.is_some() {
            ("Rechecking names…".into(), false)
        } else if self.preview_task.is_some() {
            ("Updating preview…".into(), false)
        } else if self.preview.invalid + self.preview.conflicts > 0 {
            (
                match (self.preview.invalid, self.preview.conflicts) {
                    (0, 1) => "Resolve 1 conflicting name to apply".into(),
                    (1, 0) => "Fix 1 invalid name to apply".into(),
                    (0, conflicts) => format!("Resolve {conflicts} conflicting names to apply"),
                    (invalid, 0) => format!("Fix {invalid} invalid names to apply"),
                    (invalid, conflicts) => {
                        format!("Fix {invalid} invalid and {conflicts} conflicting names to apply")
                    }
                },
                true,
            )
        } else if self.preview.changed == 0 {
            ("No name changes".into(), false)
        } else {
            (
                format!(
                    "{} of {} names will change",
                    self.preview.changed,
                    self.sources.len()
                ),
                false,
            )
        }
    }

    fn scroll_preview(&mut self, step: isize, cx: &mut Context<Self>) {
        self.preview_cursor = self
            .preview_cursor
            .saturating_add_signed(step)
            .min(self.preview.rows.len().saturating_sub(1));
        self.scroll
            .scroll_to_item(self.preview_cursor, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn draw_preview(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = (window.viewport_size().height.as_f32() - overlay::PANEL_TOP - 280.).clamp(
            ROW_HEIGHT,
            ROW_HEIGHT * self.sources.len().clamp(1, 9) as f32,
        );
        let list = uniform_list(
            "batch-preview-rows",
            self.preview.rows.len(),
            cx.processor(|this, range: Range<usize>, window, cx| {
                let focused = this.preview_focus.is_focused(window);
                range
                    .map(|index| {
                        preview_row(
                            &this.preview.rows[index],
                            focused && index == this.preview_cursor,
                            cx,
                        )
                    })
                    .collect()
            }),
        )
        .h(px(height))
        .w_full()
        .track_scroll(&self.scroll);
        div()
            .id("batch-preview")
            .track_focus(&self.preview_focus)
            .tab_stop(true)
            .key_context(BATCH_RENAME_PREVIEW)
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &BatchPreviewUp, _, cx| this.scroll_preview(-1, cx)))
            .on_action(cx.listener(|this, _: &BatchPreviewDown, _, cx| this.scroll_preview(1, cx)))
            .border_1()
            .border_color(Glass::of(cx).hairline)
            .rounded(px(5.))
            .child(
                columns("Original", "New name", "Status", cx)
                    .h(px(ROW_HEIGHT))
                    .flex_none()
                    .text_color(cx.theme().muted_foreground)
                    .border_b_1()
                    .border_color(Glass::of(cx).hairline),
            )
            .child(list)
    }
}

impl Render for Dialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let (summary, issue) = self.summary();
        let case_open = self.case.read(cx).focus_handle(cx) != self.case_focus;
        let panel = overlay::panel(cx)
            .id("batch-rename-panel")
            .debug_selector(|| "batch-rename-panel".into())
            .w(px(754.))
            .tab_group()
            .key_context(BATCH_RENAME)
            .capture_action(
                cx.listener(|this, _: &BatchNextField, window, cx| this.tab(false, window, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &BatchPreviousField, window, cx| this.tab(true, window, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &IndentInline, window, cx| this.tab(false, window, cx)),
            )
            .capture_action(
                cx.listener(|this, _: &OutdentInline, window, cx| this.tab(true, window, cx)),
            )
            .capture_action(cx.listener(move |this, _: &BatchCancel, _, cx| {
                if !case_open {
                    this.cancel(cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &Escape, _, cx| this.cancel(cx)))
            .on_action(cx.listener(|this, _: &BatchApply, window, cx| {
                // Enter activates the focused button; elsewhere it applies. A run
                // moves focus to Cancel, so Enter then does nothing and a repeated
                // Enter cannot cancel the batch it started, nor close the dialog
                // over its error once it fails. Escape still cancels.
                if this.recheck_focus.is_focused(window) {
                    this.recheck(true, cx);
                } else if this.cancel_focus.is_focused(window) {
                    if !this.running && this.enter_released {
                        this.cancel(cx);
                    }
                } else {
                    if this.can_apply() {
                        this.enter_released = false;
                    }
                    this.apply(cx);
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if event.keystroke.key == "enter" {
                    this.enter_released = true;
                }
            }))
            .gap_3()
            .p_3()
            .child(
                div()
                    .text_sm()
                    .font_semibold()
                    .child(format!("Batch rename · {} selected", self.sources.len())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap_3()
                            .child(field("Template", &self.template, self.running, cx).flex_1())
                            .child(
                                Checkbox::new("batch-extension")
                                    .label("Include extension")
                                    .small()
                                    .pb_2()
                                    .checked(self.rule.include_extension)
                                    .disabled(self.running)
                                    .on_change(cx.listener(|this, value: &bool, _, cx| {
                                        this.rule.include_extension = *value;
                                        this.rule_changed(cx);
                                    })),
                            ),
                    )
                    .child(div().text_xs().text_color(muted).child(
                        "{name} stem   {ext} extension   {n} counter   {n:3} zero-padded counter",
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(field("Find", &self.find, self.running, cx).flex_1())
                    .child(field("Replace", &self.replace, self.running, cx).flex_1()),
            )
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_3()
                    .child(
                        Checkbox::new("batch-regex")
                            .label("Regex")
                            .small()
                            .pb_2()
                            .checked(self.rule.regex)
                            .disabled(self.running)
                            .on_change(cx.listener(|this, value: &bool, _, cx| {
                                this.rule.regex = *value;
                                this.rule_changed(cx);
                            })),
                    )
                    .child(
                        Checkbox::new("batch-match-case")
                            .label("Match case")
                            .small()
                            .pb_2()
                            .checked(self.rule.match_case)
                            .disabled(self.running)
                            .on_change(cx.listener(|this, value: &bool, _, cx| {
                                this.rule.match_case = *value;
                                this.rule_changed(cx);
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .w(px(108.))
                            .child(div().text_xs().text_color(muted).child("Case"))
                            .child(
                                div().h_6().child(
                                    Select::new(&self.case)
                                        .accessibility_label("Case")
                                        .small()
                                        .disabled(self.running),
                                ),
                            ),
                    )
                    .child(field("Counter start", &self.counter, self.running, cx).w(px(90.))),
            )
            .child(self.draw_preview(window, cx))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .id("batch-rename-summary")
                            .debug_selector(|| "batch-rename-summary".into())
                            .text_xs()
                            .flex_1()
                            .min_w_0()
                            .h(px(32.))
                            .overflow_y_scroll()
                            .text_color(if issue { cx.theme().danger } else { muted })
                            .child(summary.clone())
                            .test_text(summary),
                    )
                    .child(
                        Button::new("batch-recheck")
                            .track_focus(&self.recheck_focus)
                            .tab_stop(self.can_recheck())
                            .small()
                            .label("Recheck")
                            .disabled(!self.can_recheck())
                            .on_click(cx.listener(|this, _, _, cx| this.recheck(true, cx))),
                    )
                    .child(
                        Button::new("batch-cancel")
                            .track_focus(&self.cancel_focus)
                            .small()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                    )
                    .child(
                        Button::new("batch-apply")
                            .track_focus(&self.apply_focus)
                            .tab_stop(self.can_apply())
                            .primary()
                            .small()
                            .label("Apply")
                            .disabled(!self.can_apply())
                            .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                    ),
            );
        overlay::frame("batch-rename", panel, cx)
    }
}

fn field(label: &'static str, state: &Entity<InputState>, disabled: bool, cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_1()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            // Recessed like the toolbar filter, so empty fields stay visible on the
            // floating surface in dark mode.
            Input::new(state)
                .aria_label(label)
                .small()
                .bg(Glass::of(cx).hover)
                .border_color(Glass::of(cx).hairline)
                .disabled(disabled),
        )
}

fn columns(
    old: impl IntoElement,
    new: impl IntoElement,
    status: impl IntoElement,
    cx: &App,
) -> Div {
    div()
        .w_full()
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .text_xs()
        .child(div().flex_1().min_w_0().truncate().child(old))
        .child(
            div()
                .w_4()
                .flex_none()
                .text_color(cx.theme().muted_foreground)
                .child("→"),
        )
        .child(div().flex_1().min_w_0().truncate().child(new))
        .child(div().w(relative(0.39)).min_w_0().truncate().child(status))
}

fn preview_row(row: &Row, focused: bool, cx: &App) -> Stateful<Div> {
    let (label, color) = match &row.status {
        Status::Unchanged => ("Unchanged".into(), cx.theme().muted_foreground),
        Status::Renamed => ("Renamed".into(), cx.theme().foreground),
        Status::Invalid(reason) => (format!("Invalid · {reason}"), cx.theme().danger),
        Status::Conflict(reason) => (format!("Conflict · {reason}"), cx.theme().danger),
    };
    let old = row.old.to_string_lossy().into_owned();
    let new = row.new.as_ref().map_or_else(
        || "—".to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let selector = format!("batch-row-{old}");
    let accessibility = format!("{old} to {new}. {label}");
    columns(
        old,
        div().truncate().child(new.clone()).test_text(new),
        div()
            .text_color(color)
            .truncate()
            .child(label.clone())
            .test_text(label),
        cx,
    )
    .id(SharedString::from(format!("batch-row-{:?}", row.old)))
    .aria_label(accessibility)
    .debug_selector(move || selector.clone())
    .h(px(ROW_HEIGHT))
    .when(focused, |row| row.bg(Glass::of(cx).hover))
}
