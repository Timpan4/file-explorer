use super::*;

impl Workspace {
    pub(super) fn render_bookmarks(
        &self,
        current: &Path,
        needle: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let filtering = !needle.is_empty();
        let open = self.bookmarks_open || filtering;
        let pinned = self
            .bookmarks
            .iter()
            .any(|bookmark| bookmark.path.as_os_str() == current.as_os_str());
        let pin_label = if pinned {
            "Remove current folder bookmark"
        } else {
            "Bookmark current folder"
        };
        let disclosure = section_heading(
            "bookmarks-toggle",
            "Bookmarks",
            AssetIcon::Bookmark,
            open,
            theme.muted_foreground,
        )
        .flex_1()
        .disabled(filtering)
        .on_click(cx.listener(|this, _, _, cx| {
            this.bookmarks_open = !this.bookmarks_open;
            if this.bookmarks_open {
                this.refresh_bookmarks(cx);
            }
            cx.notify();
        }));

        div()
            .flex()
            .flex_none()
            .flex_col()
            .child(
                div().flex().items_center().child(disclosure).child(
                    Button::new("bookmark-current")
                        .debug_selector(|| "bookmark-current".into())
                        .ghost()
                        .xsmall()
                        .icon(if pinned {
                            AssetIcon::StarFill
                        } else {
                            AssetIcon::Star
                        })
                        .toggled(pinned)
                        .accessibility_label(pin_label)
                        .tooltip_with_action(pin_label, &ToggleBookmark, Some(WORKSPACE))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_bookmark(&ToggleBookmark, window, cx)
                        })),
                ),
            )
            .when(open && self.bookmarks.is_empty(), |el| {
                el.child(
                    div()
                        .debug_selector(|| "bookmarks-empty".into())
                        .flex()
                        .items_center()
                        .h(px(SIDEBAR_ROW))
                        .pl(px(SIDEBAR_INDENT))
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("No bookmarks (Ctrl+B)"),
                )
            })
            .when(open, |el| {
                // Rows keep their position in the full list: it names their
                // selectors and bounds the reorder buttons.
                el.children(
                    self.bookmarks
                        .iter()
                        .enumerate()
                        .filter(|(_, bookmark)| label_matches(&bookmark.label, needle))
                        .map(|(index, bookmark)| {
                            self.render_bookmark(index, bookmark, current, cx)
                        }),
                )
            })
    }

    fn render_bookmark(
        &self,
        index: usize,
        bookmark: &Bookmark,
        current: &Path,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let path = &bookmark.path;
        let unavailable = self.unavailable_bookmarks.contains(path.as_os_str());
        let label = if unavailable {
            format!("{} (unavailable)", bookmark.label)
        } else {
            bookmark.label.clone()
        };
        let control = |id, icon, name: &str| {
            let label = format!("{name} {}", bookmark.label);
            Button::new(id)
                .debug_selector(move || format!("bookmark-{id}-{index}"))
                .ghost()
                .xsmall()
                .flex_none()
                .text_color(theme.muted_foreground)
                .icon(icon)
                .accessibility_label(label.clone())
                .tooltip(label)
        };
        div()
            .id(format!("bookmark:{:?}", path.as_os_str()))
            .flex()
            .items_center()
            .h(px(SIDEBAR_ROW))
            .rounded(px(ITEM_RADIUS))
            .when(path.as_os_str() == current.as_os_str(), |el| {
                el.glass_raised(cx)
            })
            .child(
                Button::new("open")
                    .debug_selector(move || {
                        if unavailable {
                            format!("bookmark-unavailable-{index}")
                        } else {
                            format!("bookmark-open-{index}")
                        }
                    })
                    .ghost()
                    .xsmall()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl(px(SIDEBAR_INDENT))
                    .pr_1()
                    .text_color(if unavailable {
                        theme.muted_foreground
                    } else {
                        theme.sidebar_foreground
                    })
                    .accessibility_label(label.clone())
                    .tooltip(format!("{label}\n{}", path.display()))
                    .child(if unavailable {
                        Icon::new(AssetIcon::TriangleAlert)
                            .small()
                            .text_color(theme.warning)
                    } else {
                        Icon::new(AssetIcon::Folder)
                            .small()
                            .text_color(theme.yellow)
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(SIDEBAR_LABEL))
                            .child(bookmark.label.clone()),
                    )
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, window, cx| this.open_bookmark(path.clone(), window, cx)
                    })),
            )
            .child(
                control("up", AssetIcon::ArrowUp, "Move up")
                    .disabled(index == 0)
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, _, cx| this.reorder_bookmark(&path, -1, cx)
                    })),
            )
            .child(
                control("down", AssetIcon::ArrowDown, "Move down")
                    .disabled(index + 1 == self.bookmarks.len())
                    .on_click(cx.listener({
                        let path = path.clone();
                        move |this, _, _, cx| this.reorder_bookmark(&path, 1, cx)
                    })),
            )
            .child(
                control("remove", AssetIcon::Close, "Remove bookmark").on_click(cx.listener({
                    let path = path.clone();
                    move |this, _, _, cx| {
                        if remove_bookmark(&mut this.bookmarks, &path) {
                            this.save_bookmarks(cx);
                        }
                    }
                })),
            )
    }
}
