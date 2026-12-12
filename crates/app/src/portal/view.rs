use super::options::Mode;
use super::picker::Picker;
use crate::actions::*;
use crate::workspace::{
    place_icon, place_tint,
    titlebar::{self, DragRegion, WindowControls},
};
use crate::{glass::Glass, overlay};
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Enter as InputEnter, Escape, Input},
};
use gpui_kit::{prelude::FluentBuilder as _, *};

impl Picker {
    fn item(&self, pos: usize, cx: &Context<Self>) -> AnyElement {
        let revision = self.revision;
        let i = self.rows[pos];
        let entry = &self.entries[i as usize];
        let selected = self.selection.is_selected(i);
        overlay::row(("picker-entry", i as usize), selected, cx)
            .child(crate::file_list::entry_icon(entry, 16, cx))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(entry.name.clone()),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if this.revision != revision
                    || this.rows.get(pos) != Some(&i)
                    || this.validating
                    || this.updating()
                {
                    return;
                }
                let modifiers = event.modifiers();
                this.selection.click(
                    &this.rows,
                    pos,
                    this.options.multiple && modifiers.control,
                    this.options.multiple && modifiers.shift,
                );
                this.selected(window, cx);
                if event.click_count() >= 2 {
                    this.accept(true, window, cx);
                }
            }))
            .into_any_element()
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.creating && !self.validating {
            self.creating = false;
            self.clear_message();
            window.focus(&self.focus, cx);
            cx.notify();
        } else {
            self.close((1, Default::default()), window);
        }
    }

    fn start_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.validating || self.updating() {
            return;
        }
        self.creating = true;
        self.clear_message();
        self.folder.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.focus(window, cx);
        });
        cx.notify();
    }

    fn filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.validating {
            return;
        }
        let count = self.options.filters.len();
        if count > 1 {
            self.options.selected_filter = (self.options.selected_filter + 1) % count;
            self.navigate(self.directory.clone(), window, cx);
        }
    }

    fn access(&mut self, cx: &mut Context<Self>) {
        if !self.validating && self.options.mode == Mode::Open {
            self.options.writable = !self.options.writable;
            cx.notify();
        }
    }

    fn apply_choice(&mut self, next: bool, cx: &mut Context<Self>) {
        if self.validating || self.options.choices.is_empty() {
            return;
        }
        if next {
            self.choice = (self.choice + 1) % self.options.choices.len();
        } else {
            self.options.choices[self.choice].next();
        }
        cx.notify();
    }

    fn option_row(&self, cx: &Context<Self>) -> impl IntoElement {
        let options = &self.options;
        div()
            .flex()
            .gap_1()
            .items_center()
            .text_xs()
            .when_some(
                options.filters.get(options.selected_filter),
                |row, filter| {
                    row.child(
                        Button::new("pick-filter")
                            .disabled(self.validating)
                            .small()
                            .ghost()
                            .label(filter.0.clone())
                            .tooltip("Next file type   Alt+F")
                            .on_click(cx.listener(|this, _, w, cx| this.filter(w, cx))),
                    )
                },
            )
            .when_some(options.choices.get(self.choice), |row, choice| {
                row.child(
                    Button::new("pick-choice")
                        .disabled(self.validating)
                        .small()
                        .ghost()
                        .label(format!("{}   {}", choice.label, choice.value()))
                        .tooltip("Change value   Alt+C")
                        .on_click(cx.listener(|this, _, _, cx| this.apply_choice(false, cx))),
                )
                .when(options.choices.len() > 1, |row| {
                    row.child(
                        Button::new("next-choice")
                            .disabled(self.validating)
                            .xsmall()
                            .ghost()
                            .label(format!("{}/{}", self.choice + 1, options.choices.len()))
                            .tooltip("Next option   Alt+Right")
                            .on_click(cx.listener(|this, _, _, cx| this.apply_choice(true, cx))),
                    )
                })
            })
            .child(div().flex_1())
            .when(options.mode == Mode::Open, |row| {
                row.child(
                    Button::new("pick-write")
                        .disabled(self.validating)
                        .small()
                        .ghost()
                        .label(if options.writable {
                            "Allow editing"
                        } else {
                            "Read only"
                        })
                        .tooltip("Toggle write access   Alt+W")
                        .on_click(cx.listener(|this, _, _, cx| this.access(cx))),
                )
            })
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.is_window_active()
            && !self.updating()
            && let Some(ready) = self.ready.take()
        {
            window.defer(cx, move |_, _| {
                let _ = ready.send(());
            });
        }
        let theme = cx.theme();
        let glass = Glass::of(cx);
        let line = glass.hairline;
        let corners = titlebar::workspace_corners(window, cx);
        let count = self.rows.len();
        let message = if !self.message.is_empty() {
            self.message.clone()
        } else if self.loading {
            "Loading…".into()
        } else if self.validating {
            "Checking selection…".into()
        } else if self.options.mode == Mode::SaveMany {
            format!(
                "{} files    {}",
                self.options.files.len(),
                self.options
                    .files
                    .iter()
                    .take(4)
                    .map(|p| p.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else if self.selection.len() > 1 {
            format!("{} selected", self.selection.len())
        } else {
            if count == 1 {
                "1 item".into()
            } else {
                format!("{count} items")
            }
        };
        let accept = if self.creating {
            "Create folder"
        } else if self.confirm.is_some() {
            "Replace"
        } else {
            self.options.accept.as_str()
        };
        let side = div()
            .id("picker-places")
            .w(px(178.))
            .bg(glass.sheet)
            .h_full()
            .overflow_y_scroll()
            .flex_none()
            .border_r_1()
            .border_color(line)
            .p_1()
            .when(!self.bookmarks.is_empty(), |el| {
                el.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Bookmarks"),
                )
                .children(self.bookmarks.iter().map(|bookmark| {
                    let path = bookmark.path.clone();
                    overlay::row(
                        ElementId::from(std::sync::Arc::<std::path::Path>::from(path.as_path())),
                        path == self.directory,
                        cx,
                    )
                    .child(Icon::new(AssetIcon::Star).small().text_color(theme.yellow))
                    .child(div().truncate().child(bookmark.label.clone()))
                    .on_click(cx.listener(move |this, _, w, cx| this.navigate(path.clone(), w, cx)))
                }))
            })
            .child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Places"),
            )
            .children(self.places.iter().map(|place| {
                let path = place.path.clone();
                overlay::row(
                    SharedString::from(path.display().to_string()),
                    path == self.directory,
                    cx,
                )
                .child(
                    Icon::new(place_icon(place.kind))
                        .small()
                        .text_color(place_tint(place.kind, theme)),
                )
                .child(div().truncate().child(place.label.clone()))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.navigate(path.clone(), window, cx)),
                )
            }));
        let list = uniform_list(
            "picker-rows",
            count,
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|pos| this.item(pos, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        let toolbar = div()
            .bg(glass.content)
            .flex()
            .items_center()
            .gap_1()
            .p_2()
            .border_b_1()
            .border_color(line)
            .child(
                Button::new("pick-parent")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowUp)
                    .tooltip("Parent folder   Alt+Up")
                    .on_click(cx.listener(|this, _, w, cx| this.up(w, cx))),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.address)
                        .small()
                        .disabled(self.creating || self.validating),
                ),
            )
            .child(div().w(px(138.)).child(Input::new(&self.search).small()))
            .child(
                Button::new("pick-create")
                    .ghost()
                    .small()
                    .label("New folder")
                    .tooltip("Create folder   Ctrl+Shift+N")
                    .on_click(cx.listener(|this, _, w, cx| this.start_folder(w, cx))),
            );
        let content = div().flex().flex_1().min_h_0().child(side).child(
            div()
                .flex_1()
                .h_full()
                .p_1()
                .min_w_0()
                .bg(glass.content)
                .when(count == 0, |el| {
                    el.child(
                        div()
                            .px_3()
                            .py_2()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(if self.loading {
                                "Loading…"
                            } else if !self.message.is_empty() {
                                "Folder unavailable"
                            } else if self.options.directory {
                                "No folders here"
                            } else {
                                "No files match"
                            }),
                    )
                })
                .when(count > 0, |el| el.child(list)),
        );
        let footer = div()
            .bg(glass.content)
            .rounded_bl(corners.bottom_left)
            .rounded_br(corners.bottom_right)
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(line)
            .px_3()
            .py_2()
            .gap_1()
            .when(self.creating || self.options.mode == Mode::Save, |div| {
                div.child(
                    Input::new(if self.creating {
                        &self.folder
                    } else {
                        &self.name
                    })
                    .readonly(self.validating)
                    .small(),
                )
            })
            .when(
                !self.creating
                    && (self.options.mode == Mode::Open
                        || !self.options.filters.is_empty()
                        || !self.options.choices.is_empty()),
                |div| div.child(self.option_row(cx)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(if self.message.is_empty() {
                                theme.muted_foreground
                            } else {
                                theme.danger
                            })
                            .child(message),
                    )
                    .child(
                        Button::new("picker-cancel")
                            .small()
                            .ghost()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, w, cx| this.cancel(w, cx))),
                    )
                    .child(
                        Button::new("picker-accept")
                            .small()
                            .primary()
                            .label(accept.to_owned())
                            .disabled(self.updating() || self.validating)
                            .on_click(cx.listener(|this, _, w, cx| this.accept(false, w, cx))),
                    ),
            );
        div()
            .id("picker")
            .key_context(PICKER)
            .track_focus(&self.focus)
            .capture_action(cx.listener(|this, _: &InputEnter, w, cx| {
                cx.stop_propagation();
                this.submit_input(w, cx);
            }))
            .flex()
            .flex_col()
            .size_full()
            .text_sm()
            .text_color(theme.foreground)
            .on_action(cx.listener(|this, _: &PickNext, w, cx| this.step(1, false, w, cx)))
            .on_action(cx.listener(|this, _: &PickPrevious, w, cx| this.step(-1, false, w, cx)))
            .on_action(cx.listener(|this, _: &PickExtendNext, w, cx| this.step(1, true, w, cx)))
            .on_action(
                cx.listener(|this, _: &PickExtendPrevious, w, cx| this.step(-1, true, w, cx)),
            )
            .on_action(cx.listener(|this, _: &PickUp, w, cx| this.up(w, cx)))
            .on_action(cx.listener(|this, _: &PickHidden, _, cx| {
                this.hidden = !this.hidden;
                this.project(cx);
            }))
            .on_action(cx.listener(|this, _: &PickAccept, w, cx| this.accept(false, w, cx)))
            .on_action(cx.listener(|this, _: &PickEnter, w, cx| this.accept(true, w, cx)))
            .on_action(cx.listener(|this, _: &PickCancel, w, cx| this.cancel(w, cx)))
            .on_action(cx.listener(|this, _: &Escape, w, cx| this.cancel(w, cx)))
            .on_action(cx.listener(|this, _: &PickList, w, cx| w.focus(&this.focus, cx)))
            .on_action(cx.listener(|this, _: &PickAddress, w, cx| {
                if this.creating || this.validating {
                    return;
                }
                this.address.update(cx, |input, cx| {
                    input.focus(w, cx);
                    input.set_selected_range(0..input.value().len(), cx);
                })
            }))
            .on_action(cx.listener(|this, _: &PickSearch, w, cx| {
                this.search.update(cx, |input, cx| input.focus(w, cx))
            }))
            .on_action(cx.listener(|this, _: &PickName, w, cx| {
                if !this.creating && !this.validating && this.options.mode == Mode::Save {
                    this.name.update(cx, |input, cx| input.focus(w, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &PickFilter, w, cx| this.filter(w, cx)))
            .on_action(cx.listener(|this, _: &PickWritable, _, cx| this.access(cx)))
            .on_action(cx.listener(|this, _: &PickChoice, _, cx| this.apply_choice(false, cx)))
            .on_action(cx.listener(|this, _: &PickNextChoice, _, cx| this.apply_choice(true, cx)))
            .on_action(cx.listener(|this, _: &PickNewFolder, w, cx| this.start_folder(w, cx)))
            .on_action(cx.listener(|this, _: &PickRefresh, w, cx| {
                this.navigate(this.directory.clone(), w, cx)
            }))
            .on_action(cx.listener(|this, _: &PickAll, _, cx| {
                if this.options.multiple {
                    if this.validating || this.updating() {
                        return;
                    }
                    if this.options.directory {
                        this.selection.select_all(&this.rows);
                    } else {
                        let files = this
                            .rows
                            .iter()
                            .copied()
                            .filter(|&row| !this.entries[row as usize].kind.is_navigable())
                            .collect::<Vec<_>>();
                        this.selection.select_all(&files);
                    }
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .h(px(32.))
                    .bg(glass.sheet)
                    .rounded_tl(corners.top_left)
                    .rounded_tr(corners.top_right)
                    .pl_3()
                    .child(
                        DragRegion::new("picker-title")
                            .child(
                                Icon::new(AssetIcon::FolderOpen)
                                    .small()
                                    .text_color(glass.accent),
                            )
                            .child(
                                div()
                                    .ml_2()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(self.options.title.clone()),
                            )
                            .child(
                                div()
                                    .mr_2()
                                    .truncate()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(self.options.app_id.clone()),
                            ),
                    )
                    .when(titlebar::client_decorated(window, cx), |row| {
                        let picker = cx.weak_entity();
                        row.child(WindowControls::new(move |window, cx| {
                            let _ = picker.update(cx, |picker, _| {
                                picker.close((1, Default::default()), window)
                            });
                        }))
                    }),
            )
            .child(toolbar)
            .child(content)
            .child(footer)
    }
}
