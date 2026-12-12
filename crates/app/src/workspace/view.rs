use super::*;
use gpui_kit::{AnyElement, DragMoveEvent, Empty, EntityId, MouseButton};

struct Divider {
    workspace: EntityId,
    id: usize,
}
struct ResizePreview;
impl Render for ResizePreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar = self.render_sidebar(window, cx).into_any_element();
        let content = self.render_content(window, cx).into_any_element();
        div()
            .id("workspace")
            .on_drag_move(
                |event: &DragMoveEvent<gpui_kit::ExternalPaths>, window, cx| {
                    // GPUI 0.3.16 updates input modality before translating a
                    // platform file drag to mouse motion. A target last used with
                    // the keyboard otherwise suppresses every drop hitbox.
                    if window.last_input_was_keyboard() {
                        let motion = event.event.clone();
                        window.defer(cx, move |w, cx| {
                            use gpui_kit::InputEvent as _;
                            if cx.has_active_drag() && w.last_input_was_keyboard() {
                                w.dispatch_event(motion.to_platform_input(), cx);
                            }
                        });
                    }
                },
            )
            .when(
                !self.batch_dialog_open() && !self.trash_open() && !self.sheet_open(),
                |root| root.key_context(WORKSPACE),
            )
            .flex()
            .relative()
            .size_full()
            .text_color(cx.theme().foreground)
            .capture_action(cx.listener(Self::batch_rename_on_f2))
            .on_action(cx.listener(Self::batch_rename_command))
            .on_action(cx.listener(Self::undo_batch_rename))
            .on_action(cx.listener(|this, _: &UndoLast, window, cx| {
                if !this
                    .file_ops
                    .update(cx, |queue, cx| queue.undo_transfer(cx))
                {
                    this.undo_batch_rename(&UndoBatchRename, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ShowTrash, window, cx| this.open_trash(window, cx)))
            .on_action(cx.listener(|this, _: &CompressZip, _, cx| this.archive_work(false, cx)))
            .on_action(cx.listener(|this, _: &ExtractArchive, _, cx| this.archive_work(true, cx)))
            .on_action(cx.listener(|this, _: &Devices, window, cx| this.manage_devices(window, cx)))
            .on_action(
                cx.listener(|this, _: &ConnectServer, window, cx| this.ask_server(window, cx)),
            )
            .on_action(cx.listener(|this, _: &Settings, w, cx| this.open_settings(w, cx)))
            .on_action(cx.listener(|this, _: &Layouts, w, cx| this.open_layouts(w, cx)))
            .on_action(cx.listener(Self::quit_all))
            .on_action(cx.listener(|this, _: &NewWindow, w, cx| this.new_window(false, w, cx)))
            .on_action(cx.listener(|this, _: &DetachTab, w, cx| this.new_window(true, w, cx)))
            .on_action(cx.listener(|this, _: &SendTab, w, cx| this.send_tab(w, cx)))
            .on_action(cx.listener(Self::toggle_split))
            .on_action(cx.listener(|this, _: &SplitRight, w, cx| {
                this.split_current(SplitAxis::Across, w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &SplitBelow, w, cx| {
                    this.split_current(SplitAxis::Down, w, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &GrowPanel, _, cx| this.adjust_panel(50, cx)))
            .on_action(cx.listener(|this, _: &ShrinkPanel, _, cx| this.adjust_panel(-50, cx)))
            .on_action(cx.listener(Self::toggle_folder_sizes))
            .on_action(cx.listener(Self::reset_column_widths))
            .on_action(cx.listener(Self::focus_other_panel))
            .on_action(cx.listener(Self::toggle_inspector))
            .on_action(cx.listener(Self::show_inspector))
            .on_action(cx.listener(|this, _: &ChangePermissions, window, cx| {
                this.edit_mode(false, None, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleExecutable, window, cx| {
                this.edit_mode(true, None, window, cx)
            }))
            .on_action(cx.listener(
                |this, entry: &crate::inspector::EditDisplayedMode, window, cx| {
                    this.edit_mode(entry.executable, Some(entry), window, cx)
                },
            ))
            .on_action(cx.listener(|this, _: &Checksum, window, cx| {
                this.show_inspector(&ShowInspector, window, cx);
                if let Some(view) = &this.inspector {
                    view.update(cx, |v, cx| v.request_hash(cx));
                }
            }))
            .on_action(cx.listener(Self::toggle_bookmark))
            .on_action(cx.listener(|this, _: &FocusList, window, cx| this.focus_list(window, cx)))
            .on_action(cx.listener(|this, _: &FocusFileOperations, window, cx| {
                this.file_ops
                    .update(cx, |queue, cx| queue.focus(window, cx));
            }))
            .on_action(cx.listener(Self::forward_to_panel::<GoBack>))
            .on_action(cx.listener(Self::forward_to_panel::<GoForward>))
            .on_action(cx.listener(Self::forward_to_panel::<GoUp>))
            .capture_action(cx.listener(|this, _: &Refresh, _, cx| {
                this.refresh_bookmarks(cx);
            }))
            .on_action(cx.listener(Self::forward_to_panel::<Refresh>))
            .on_action(cx.listener(Self::forward_to_panel::<ToggleHidden>))
            .on_action(cx.listener(Self::forward_to_panel::<NewFolder>))
            .on_action(cx.listener(Self::forward_to_panel::<NewTab>))
            .on_action(cx.listener(Self::forward_to_panel::<CloseTab>))
            .on_action(cx.listener(Self::forward_to_panel::<NextTab>))
            .on_action(cx.listener(Self::forward_to_panel::<PreviousTab>))
            .on_action(cx.listener(Self::forward_to_panel::<FocusAddress>))
            .on_action(cx.listener(Self::forward_to_panel::<FocusFilter>))
            .on_action(cx.listener(|this, _: &OpenCommandPalette, window, cx| {
                this.toggle_palette("", window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &GoToFolder, window, cx| this.toggle_goto("", window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenSearch, window, cx| this.toggle_search(window, cx)),
            )
            .on_action(cx.listener(|this, _: &SearchIndex, w, cx| this.open_index(false, w, cx)))
            .on_action(cx.listener(|this, _: &ManageIndex, w, cx| this.open_index(true, w, cx)))
            .child(sidebar)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .relative()
                    .h_full()
                    .child(content)
                    .child(self.file_ops.clone())
                    .children(self.render_persistence_warnings(cx)),
            )
            .children(self.overlay.as_ref().map(|overlay| overlay.view.clone()))
    }
}

impl Workspace {
    /// The panels and the inspector. The file-operations bar sits below them only
    /// while it has something to show.
    ///
    /// The inspector paints no fill behind its chrome, so the sheet goes under the
    /// whole dock here. A panel's tab strip paints its own.
    ///
    /// The rightmost column meets the window's right-hand corners, and its top
    /// row ends in the window controls on a client-decorated window. When the
    /// inspector is open it is that column, and the controls get a row above it.
    fn render_content(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let glass = Glass::of(cx);
        let corners = titlebar::workspace_corners(window, cx);
        let right = Corners {
            top_right: corners.top_right,
            bottom_right: corners.bottom_right,
            ..Corners::default()
        };
        let controls = titlebar::client_decorated(window, cx);
        let docked = self.inspector.is_some();
        let top = self.layout.right_edge(true);
        let bottom = self.layout.right_edge(false);
        for (index, slot) in self.panels.iter().enumerate() {
            let mut frame = FrameEdge::default();
            if !docked && index == top {
                frame.window_controls = controls;
                frame.corners.top_right = right.top_right;
            }
            if !docked && index == bottom {
                frame.corners.bottom_right = right.bottom_right;
            }
            slot.panel
                .update(cx, |panel, cx| panel.set_frame_edge(frame, cx));
        }
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(self.render_layout(&self.layout, window, cx))
            .children(self.inspector.clone().map(|inspector| {
                let workspace = cx.weak_entity();
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .h_full()
                    .rounded_tr(right.top_right)
                    .rounded_br(right.bottom_right)
                    .bg(glass.sheet)
                    .when(controls, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_none()
                                .h(px(BAR_HEIGHT))
                                .child(DragRegion::new("dock-drag"))
                                .child(WindowControls::new(move |window, cx| {
                                    workspace
                                        .update(cx, |this, cx| this.close_window(window, cx))
                                        .ok();
                                })),
                        )
                    })
                    .child(div().flex().flex_1().min_h_0().child(inspector))
            }))
    }

    fn render_layout(
        &self,
        layout: &PanelLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let glass = Glass::of(cx);
        let container = div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .relative()
            .overflow_hidden();
        match layout {
            PanelLayout::Panel(index) => {
                let index = *index;
                let slot = &self.panels[index];
                let split = self.panels.len() > 1;
                let edge = slot.panel.read(cx).frame_corners();
                let on = motion::value(
                    (("panel", index), "active"),
                    if index == self.active { 1.0_f32 } else { 0.0 },
                    Speed::Fast,
                    window,
                    cx,
                );
                container
                    .id(("window-panel", slot.panel.entity_id()))
                    .debug_selector(move || format!("window-panel-{index}"))
                    .child(slot.panel.clone())
                    .when(split && on > 0., |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(2.))
                                .rounded_tr(edge.top_right)
                                .bg(glass.accent.opacity(on)),
                        )
                    })
                    .when(split && on < 1., |el| {
                        el.child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded_tr(edge.top_right)
                                .rounded_br(edge.bottom_right)
                                .bg(glass.content.opacity(INACTIVE_PANEL_DIM * (1. - on))),
                        )
                    })
                    .into_any_element()
            }
            PanelLayout::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let across = *axis == SplitAxis::Across;
                let id = second.first_panel();
                let position = relative(f32::from(*ratio) / 1000.);
                let first = self.render_layout(first, window, cx);
                let second = self.render_layout(second, window, cx);
                let handle = div()
                    .id(("divider", id))
                    .debug_selector(move || format!("panel-divider-{id}"))
                    .absolute()
                    .occlude()
                    .group("panel-resize")
                    .map(|el| {
                        if across {
                            el.top_0()
                                .bottom_0()
                                .left(position)
                                .ml(px(-3.))
                                .w(px(6.))
                                .cursor_col_resize()
                        } else {
                            el.left_0()
                                .right_0()
                                .top(position)
                                .mt(px(-3.))
                                .h(px(6.))
                                .cursor_row_resize()
                        }
                    })
                    .child(
                        div()
                            .absolute()
                            .bg(glass.hairline)
                            .group_hover("panel-resize", |style| style.bg(glass.accent))
                            .map(|el| {
                                if across {
                                    el.top_0().bottom_0().left(px(3.)).w(px(1.))
                                } else {
                                    el.left_0().right_0().top(px(3.)).h(px(1.))
                                }
                            }),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui_kit::MouseDownEvent, _, cx| {
                            if event.click_count == 2 && this.layout.resize(id, 500) {
                                this.remember_session(cx);
                                cx.notify();
                            }
                        }),
                    )
                    .on_drag(
                        Divider {
                            workspace: cx.entity_id(),
                            id,
                        },
                        |_, _, _, cx| cx.new(|_| ResizePreview),
                    );
                container
                    .when(!across, |el| el.flex_col())
                    .on_drag_move(cx.listener(
                        move |this, event: &DragMoveEvent<Divider>, _, cx| {
                            let drag = event.drag(cx);
                            if drag.workspace != cx.entity_id() || drag.id != id {
                                return;
                            }
                            let point = event.event.position - event.bounds.origin;
                            let value = if across {
                                point.x / event.bounds.size.width
                            } else {
                                point.y / event.bounds.size.height
                            };
                            if value.is_finite()
                                && this.layout.resize(id, (value * 1000.).round() as i32)
                            {
                                this.remember_session(cx);
                                cx.notify();
                            }
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .min_w_0()
                            .min_h_0()
                            .map(|el| {
                                if across {
                                    el.w(position).h_full()
                                } else {
                                    el.h(position).w_full()
                                }
                            })
                            .child(first),
                    )
                    .child(second)
                    .child(handle)
                    .into_any_element()
            }
        }
    }
}
