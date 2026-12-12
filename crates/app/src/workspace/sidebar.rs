mod bookmarks;
use super::*;
use gpui_kit::component::Disableable as _;

impl Workspace {
    fn drive_label(&self) -> &'static str {
        if self.volumes.pending.is_some() {
            "Connecting…"
        } else {
            "Manage drives"
        }
    }

    /// The filter text, trimmed and lowercased for [`label_matches`].
    fn sidebar_needle(&self, cx: &gpui_kit::App) -> String {
        self.sidebar_filter.read(cx).value().trim().to_lowercase()
    }

    fn places_in<'a>(
        &'a self,
        devices: bool,
        needle: &'a str,
    ) -> impl Iterator<Item = (usize, &'a Place)> {
        self.places.iter().enumerate().filter(move |(_, place)| {
            is_device(place) == devices && label_matches(&place.label, needle)
        })
    }

    fn recents_in<'a>(&'a self, needle: &'a str) -> impl Iterator<Item = &'a PathBuf> {
        self.recent
            .paths()
            .iter()
            .filter(move |path| label_matches(&recent_label(path), needle))
    }

    pub(super) fn on_sidebar_filter_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => self.open_first_sidebar_match(window, cx),
            _ => {}
        }
    }

    /// Enter in the filter opens the topmost row that is left and hands the keys
    /// back to the list.
    fn open_first_sidebar_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let needle = self.sidebar_needle(cx);
        if !needle.is_empty() {
            let bookmark = self
                .bookmarks
                .iter()
                .find(|bookmark| label_matches(&bookmark.label, &needle))
                .map(|bookmark| bookmark.path.clone());
            let folder = self
                .places_in(false, &needle)
                .chain(self.places_in(true, &needle))
                .map(|(_, place)| &place.path)
                .next()
                .cloned();
            if let Some(path) = bookmark {
                self.open_bookmark(path, window, cx);
            } else if let Some(path) = folder {
                self.active_panel()
                    .update(cx, |panel, cx| panel.navigate(path, window, cx));
            } else if label_matches(self.drive_label(), &needle) {
                self.manage_devices(window, cx);
                return;
            } else if let Some(path) = self.recents_in(&needle).next().cloned() {
                self.active_panel()
                    .update(cx, |panel, cx| panel.navigate(path, window, cx));
            } else if label_matches("Trash", &needle) {
                self.open_trash(window, cx);
                return;
            }
        }
        self.focus_list(window, cx);
    }

    fn clear_sidebar_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_filter
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.focus_list(window, cx);
        cx.notify();
    }

    pub(super) fn render_persistence_warnings(
        &self,
        cx: &Context<Self>,
    ) -> Option<impl IntoElement> {
        let warnings: Vec<_> = self
            .startup_warnings
            .iter()
            .cloned()
            .chain(self.bookmark_error.iter().cloned())
            .chain(self.bookmark_refresh_error.iter().cloned())
            .chain(
                self.persistence
                    .iter()
                    .flat_map(|writer| writer.read(cx).warnings()),
            )
            .collect();
        (!warnings.is_empty()).then(|| {
            div()
                .id("persistence-warning")
                .debug_selector(|| "persistence-warning".into())
                .absolute()
                .bottom(px(BAR_HEIGHT))
                .left_0()
                .right_0()
                .glass_floating(cx)
                .text_color(cx.theme().warning)
                .text_xs()
                .px_2()
                .py_1()
                .children(warnings.into_iter().map(|warning| div().child(warning)))
        })
    }

    pub(super) fn render_sidebar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let glass = Glass::of(cx);
        let current = self.active_pane(cx).read(cx).dir().to_path_buf();
        let sidebar_open = self.sidebar_open;
        // Sampled while collapsed too: the transition's state lives only as long as
        // it is sampled, and reopening animates from the collapsed value.
        let reveal = motion::value(
            ("sidebar", "reveal"),
            if sidebar_open { 1.0_f32 } else { 0.0 },
            Speed::Fast,
            window,
            cx,
        );
        let sidebar_label = if sidebar_open {
            "Hide sidebar"
        } else {
            "Show sidebar"
        };
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(BAR_HEIGHT))
            .px_1()
            .gap_2()
            .border_b_1()
            .border_color(glass.hairline)
            .child(
                Button::new("sidebar-toggle")
                    .debug_selector(|| "sidebar-toggle".into())
                    .ghost()
                    .small()
                    .icon(if sidebar_open {
                        AssetIcon::PanelLeftClose
                    } else {
                        AssetIcon::PanelLeftOpen
                    })
                    .aria_expanded(sidebar_open)
                    .accessibility_label(sidebar_label)
                    .tooltip(sidebar_label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_open = !this.sidebar_open;
                        if this.sidebar_open {
                            this.refresh_bookmarks(cx);
                        }
                        this.remember_session(cx);
                        cx.notify();
                    })),
            )
            .child(DragRegion::new("sidebar-drag").when(sidebar_open, |el| {
                el.child(
                    div()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap_1p5()
                        .child(
                            Icon::new(AssetIcon::FolderOpen)
                                .small()
                                .flex_none()
                                .text_color(glass.accent),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(SIDEBAR_LABEL))
                                .text_color(theme.muted_foreground)
                                .child(APP_TITLE),
                        ),
                )
            }))
            .when(sidebar_open, |row| {
                row.child(
                    Button::new("sidebar-index")
                        .xsmall()
                        .ghost()
                        .icon(AssetIcon::Search)
                        .tooltip("Search indexed folders   Ctrl+Alt+F")
                        .on_click(cx.listener(|this, _, w, cx| this.open_index(false, w, cx))),
                )
                .child(
                    Button::new("sidebar-settings")
                        .xsmall()
                        .ghost()
                        .icon(AssetIcon::Settings)
                        .tooltip("Settings   Ctrl+,")
                        .on_click(cx.listener(|this, _, w, cx| this.open_settings(w, cx))),
                )
            });
        let corners = titlebar::workspace_corners(window, cx);
        // The sidebar paints the window sheet itself. Nothing paints it under the
        // content well, whose own fill is translucent over a translucent backdrop.
        let shell = div()
            .id("sidebar")
            .debug_selector(|| "sidebar".into())
            .flex()
            .flex_col()
            .flex_none()
            .w(px(if sidebar_open {
                SIDEBAR_WIDTH
            } else {
                BAR_HEIGHT
            }))
            .h_full()
            .border_r_1()
            .border_color(glass.hairline)
            .rounded_tl(corners.top_left)
            .rounded_bl(corners.bottom_left)
            .bg(glass.sheet)
            .text_xs()
            .child(header);
        if !sidebar_open {
            return shell;
        }

        let needle = self.sidebar_needle(cx);
        let filtering = !needle.is_empty();
        let filter = div()
            .debug_selector(|| "sidebar-filter".into())
            .flex()
            .flex_none()
            .items_center()
            .h(px(SIDEBAR_FILTER_ROW))
            .px_1()
            .border_b_1()
            .border_color(glass.hairline)
            .when(reveal < 1.0, |el| el.opacity(reveal))
            .on_action(
                cx.listener(|this, _: &Escape, window, cx| this.clear_sidebar_filter(window, cx)),
            )
            .child(
                Input::new(&self.sidebar_filter)
                    .xsmall()
                    .appearance(false)
                    .cleanable(true)
                    .prefix(
                        Icon::new(AssetIcon::Search)
                            .small()
                            .text_color(theme.muted_foreground),
                    ),
            );

        let bookmarks = (!filtering
            || self
                .bookmarks
                .iter()
                .any(|bookmark| label_matches(&bookmark.label, &needle)))
        .then(|| {
            self.render_bookmarks(&current, &needle, cx)
                .into_any_element()
        });
        let place_rows = |devices: bool, cx: &mut Context<Self>| {
            self.places_in(devices, &needle)
                .map(|(index, place)| {
                    self.render_sidebar_item(
                        SidebarItem {
                            id: ("place", index).into(),
                            path: &place.path,
                            label: place.label.clone().into(),
                            icon: place_icon(place.kind),
                            tint: place_tint(place.kind, &theme),
                            usage: self.usage.get(&place.path).copied(),
                        },
                        &current,
                        cx,
                    )
                })
                .collect::<Vec<_>>()
        };
        let places = place_rows(false, cx);
        let devices = place_rows(true, cx);
        let recents: Vec<_> = self
            .recents_in(&needle)
            .map(|path| {
                self.render_sidebar_item(
                    SidebarItem {
                        id: Arc::<Path>::from(path.as_path()).into(),
                        path,
                        label: recent_label(path).into(),
                        icon: AssetIcon::Folder,
                        tint: theme.yellow,
                        usage: None,
                    },
                    &current,
                    cx,
                )
                .debug_selector(|| format!("recent-{}", path.display()))
            })
            .collect();
        let no_matches = bookmarks.is_none()
            && places.is_empty()
            && devices.is_empty()
            && recents.is_empty()
            && !label_matches("Trash", &needle)
            && !label_matches(self.drive_label(), &needle);

        // A section with no rows left is dropped, heading and all. The filter
        // shows its matches whether or not their section is collapsed.
        let section = |heading: Button, open: bool, rows: Vec<Button>| {
            (!rows.is_empty()).then(|| {
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .child(heading.disabled(filtering).flex_none().w_full())
                    .when(open || filtering, |el| el.children(rows))
            })
        };
        let heading = |selector, label, icon, open: bool| {
            section_heading(
                selector,
                label,
                icon,
                open || filtering,
                theme.muted_foreground,
            )
        };
        let places = section(
            heading(
                "places-toggle",
                "Places",
                AssetIcon::Folder,
                self.places_open,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.places_open = !this.places_open;
                cx.notify();
            })),
            self.places_open,
            places,
        );
        let devices = section(
            heading(
                "devices-toggle",
                "Devices",
                AssetIcon::HardDrive,
                self.devices_open,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.devices_open = !this.devices_open;
                cx.notify();
            })),
            self.devices_open,
            devices,
        );
        let recents = section(
            heading(
                "recents-toggle",
                "Recents",
                AssetIcon::Clock,
                self.recents_open,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.recents_open = !this.recents_open;
                cx.notify();
            })),
            self.recents_open,
            recents,
        );

        let slide = theme.motion.distance_short.0;
        shell.child(filter).child(
            div()
                .id("sidebar-items")
                .debug_selector(|| "sidebar-items".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap_1p5()
                .px_1p5()
                .py_1p5()
                .overflow_y_scroll()
                .when(reveal < 1.0, |el| {
                    el.opacity(reveal).left(rems(-(1.0 - reveal) * slide))
                })
                .children(bookmarks)
                .children(places)
                .children(devices)
                .when(
                    !filtering || label_matches(self.drive_label(), &needle),
                    |list| {
                        list.child(
                            Button::new("manage-drives")
                                .debug_selector(|| "manage-drives".into())
                                .ghost()
                                .xsmall()
                                .h(px(SIDEBAR_ROW))
                                .px_1p5()
                                .child(Icon::new(AssetIcon::HardDrive).xsmall())
                                .child(div().flex_1().child(self.drive_label()))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.manage_devices(window, cx)
                                })),
                        )
                    },
                )
                .children(recents)
                .when(!filtering || label_matches("Trash", &needle), |list| {
                    list.child(
                        Button::new("sidebar-trash")
                            .debug_selector(|| "sidebar-trash".into())
                            .ghost()
                            .xsmall()
                            .h(px(SIDEBAR_ROW))
                            .px_1p5()
                            .child(Icon::new(AssetIcon::Trash).xsmall())
                            .child(div().flex_1().child("Trash"))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_trash(window, cx)),
                            ),
                    )
                })
                .when(no_matches, |el| {
                    el.child(
                        div()
                            .debug_selector(|| "sidebar-no-matches".into())
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(SIDEBAR_ROW))
                            .px_1p5()
                            .text_color(theme.muted_foreground)
                            .child("No matches"),
                    )
                }),
        )
    }

    fn render_sidebar_item(
        &self,
        item: SidebarItem<'_>,
        current: &Path,
        cx: &mut Context<Self>,
    ) -> Button {
        let SidebarItem {
            id,
            path,
            label,
            icon,
            tint,
            usage,
        } = item;
        let glass = Glass::of(cx);
        let foreground = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let active = path == current;
        let path = path.to_path_buf();
        let name = div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(SIDEBAR_LABEL))
            .child(label.clone());
        let tooltip = match usage {
            Some(usage) => format!(
                "{}\n{} free of {}",
                path.display(),
                format::size(usage.free),
                format::size(usage.total)
            ),
            None => path.display().to_string(),
        };
        Button::new(id)
            .ghost()
            .xsmall()
            .flex_none()
            .h(px(SIDEBAR_ROW))
            .w_full()
            .pl(px(SIDEBAR_INDENT))
            .pr_2()
            .rounded(px(ITEM_RADIUS))
            .accessibility_label(label)
            .tooltip(tooltip)
            .text_color(foreground)
            .when(active, |el| el.glass_raised(cx))
            .child(Icon::new(icon).small().text_color(tint))
            .map(|el| match usage {
                None => el.child(name),
                // A device row grows by the bar under its label.
                Some(usage) => el.h_auto().py_1().child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.0))
                        .child(
                            div().flex().items_center().gap_2().child(name).child(
                                div()
                                    .flex_none()
                                    .text_color(muted)
                                    .child(format!("{} free", format::size(usage.free))),
                            ),
                        )
                        .child(
                            div()
                                .h(px(3.0))
                                .w_full()
                                .rounded_full()
                                .bg(glass.edge)
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(glass.accent)
                                        .w(relative(usage.used_fraction())),
                                ),
                        ),
                ),
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                let path = path.clone();
                this.active_panel()
                    .update(cx, |panel, cx| panel.navigate(path, window, cx));
            }))
    }
}

/// A section heading: its icon, its label, and a chevron showing whether the
/// section is open.
fn section_heading(
    selector: &'static str,
    label: &'static str,
    icon: AssetIcon,
    open: bool,
    color: Hsla,
) -> Button {
    Button::new(selector)
        .debug_selector(move || selector.into())
        .ghost()
        .xsmall()
        .h(px(SIDEBAR_ROW))
        .px_1p5()
        .text_color(color)
        .aria_expanded(open)
        .accessibility_label(label)
        .child(Icon::new(icon).xsmall())
        .child(div().flex_1().child(label))
        .child(
            Icon::new(if open {
                AssetIcon::ChevronDown
            } else {
                AssetIcon::ChevronRight
            })
            .xsmall(),
        )
}

pub(crate) fn place_icon(kind: PlaceKind) -> AssetIcon {
    match kind {
        PlaceKind::Home => AssetIcon::House,
        PlaceKind::Root | PlaceKind::Mount => AssetIcon::HardDrive,
        PlaceKind::Desktop => AssetIcon::Monitor,
        PlaceKind::Documents => AssetIcon::FileText,
        PlaceKind::Downloads => AssetIcon::Download,
        PlaceKind::Music => AssetIcon::Music,
        PlaceKind::Pictures => AssetIcon::Image,
        PlaceKind::Videos => AssetIcon::Video,
    }
}

/// The colour of a place's icon. Each kind keeps one hue, so a place is found by
/// colour as well as by shape; the label still names it.
pub(crate) fn place_tint(kind: PlaceKind, theme: &Theme) -> Hsla {
    match kind {
        PlaceKind::Home => theme.yellow,
        PlaceKind::Root | PlaceKind::Mount => theme.sidebar_foreground,
        PlaceKind::Desktop => theme.blue,
        PlaceKind::Documents => theme.cyan,
        PlaceKind::Downloads => theme.green,
        PlaceKind::Music => theme.magenta,
        PlaceKind::Pictures => theme.blue_light,
        PlaceKind::Videos => theme.red,
    }
}
