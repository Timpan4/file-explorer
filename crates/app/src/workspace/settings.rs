use super::{
    sheet::{Answer, Content},
    *,
};
use crate::preferences::{change, current};

impl Workspace {
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prefs) = current(cx) else {
            return;
        };
        let on = |flag| if flag { "On" } else { "Off" };
        let rows = vec![
            "Keyboard shortcuts".into(),
            "Saved layouts".into(),
            format!("Remember folder views    {}", on(prefs.remember_views)),
            format!("Git status    {}", on(prefs.git)),
            format!("PDF and media previews    {}", on(prefs.media)),
            format!(
                "Disk thumbnail cache    {}",
                if prefs.disk_thumbnails && !crate::thumbnails::DiskCache::available(cx) {
                    "Unavailable"
                } else {
                    on(prefs.disk_thumbnails)
                }
            ),
            "Search indexes".into(),
            "Manage drives".into(),
            "Connect to server".into(),
            format!(
                "Restore windows on startup    {}",
                on(prefs.restore_session)
            ),
        ];
        self.sheet(
            "Settings",
            Content::Choices(rows),
            window,
            cx,
            |this, answer, w, cx| {
                let Answer::Row(i) = *answer else {
                    return;
                };
                match i {
                    0 => this.shortcuts(w, cx),
                    1 => this.open_layouts(w, cx),
                    6 => this.open_index(true, w, cx),
                    7 => this.manage_devices(w, cx),
                    8 => this.ask_server(w, cx),
                    9 => {
                        change(cx, |p| p.restore_session = !p.restore_session);
                        if current(cx).is_some_and(|p| p.restore_session) {
                            Self::publish_windows(cx);
                        } else if let Some(writer) = &this.persistence {
                            writer.update(cx, |p, _| p.pause_session());
                        }
                        this.open_settings(w, cx);
                    }
                    _ => {
                        change(cx, |prefs| match i {
                            2 => prefs.remember_views = !prefs.remember_views,
                            3 => prefs.git = !prefs.git,
                            4 => prefs.media = !prefs.media,
                            5 => prefs.disk_thumbnails = !prefs.disk_thumbnails,
                            _ => {}
                        });
                        for slot in &this.panels {
                            slot.panel
                                .read(cx)
                                .active_pane()
                                .clone()
                                .update(cx, |pane, cx| pane.refresh(cx));
                        }
                        this.open_settings(w, cx);
                    }
                }
            },
        );
    }

    fn shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let labels = COMMANDS
            .iter()
            .map(|spec| {
                let key = shortcut(spec, cx).map(str::to_owned).unwrap_or_else(|| {
                    spec.keys
                        .iter()
                        .map(|(_, key)| *key)
                        .collect::<Vec<_>>()
                        .join(", ")
                });
                format!("{}    {key}", spec.name)
            })
            .collect();
        self.sheet(
            "Keyboard shortcuts",
            Content::Searchable(labels),
            window,
            cx,
            |this, answer, w, cx| {
                if let Answer::Row(i) = answer {
                    this.edit_shortcut(&COMMANDS[*i], None, w, cx);
                }
            },
        );
    }

    fn edit_shortcut(
        &mut self,
        spec: &'static CommandSpec,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = error
            .unwrap_or_else(|| format!("{}    ·    Leave empty to restore the default", spec.name));
        self.sheet(
            label,
            Content::Input {
                initial: String::new(),
                placeholder: "Example   ctrl-shift-j".into(),
                masked: false,
            },
            window,
            cx,
            move |this, answer, w, cx| {
                let Answer::Text(value) = answer else {
                    return;
                };
                let key = value.trim().to_ascii_lowercase();
                if !key.is_empty()
                    && let Some(settings) = current(cx)
                    && let Err(error) = valid_shortcut(spec, &key, &settings.shortcuts, cx)
                {
                    this.edit_shortcut(spec, Some(error), w, cx);
                    return;
                }
                change(cx, |prefs| {
                    if key.is_empty() {
                        prefs.shortcuts.remove(spec.id);
                    } else {
                        prefs.shortcuts.insert(spec.id.into(), key);
                    }
                });
            },
        );
    }

    pub(super) fn open_layouts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prefs) = current(cx) else {
            return;
        };
        let names = prefs.layouts.keys().cloned().collect::<Vec<_>>();
        let mut choices = vec!["Save current layout…".to_string()];
        choices.extend(names.iter().map(|name| format!("Open    {name}")));
        choices.extend(names.iter().map(|name| format!("Remove    {name}")));
        self.sheet(
            "Saved workspace layouts",
            Content::Choices(choices),
            window,
            cx,
            move |this, answer, w, cx| {
                let Answer::Row(i) = *answer else {
                    return;
                };
                if i == 0 {
                    this.sheet(
                        "Name this layout",
                        Content::Input {
                            placeholder: "Layout name".into(),
                            initial: String::new(),
                            masked: false,
                        },
                        w,
                        cx,
                        |this, answer, w, cx| {
                            let Answer::Text(name) = answer else {
                                return;
                            };
                            let name = name.trim().to_owned();
                            if name.is_empty() {
                                return;
                            }
                            let snapshot = this.session_snapshot(cx);
                            if current(cx).is_some_and(|p| p.layouts.contains_key(&name)) {
                                this.sheet(
                                    format!("Replace saved layout {name}?"),
                                    Content::Choices(vec!["Cancel".into(), "Replace".into()]),
                                    w,
                                    cx,
                                    move |_, answer, _, cx| {
                                        if matches!(answer, Answer::Row(1)) {
                                            change(cx, |p| {
                                                p.layouts.insert(name, snapshot);
                                            });
                                        }
                                    },
                                );
                            } else {
                                change(cx, |p| {
                                    p.layouts.insert(name, snapshot);
                                });
                            }
                        },
                    );
                } else if i <= names.len() {
                    if let Some(snapshot) = current(cx)
                        .and_then(|p| p.layouts.get(&names[i - 1]))
                        .cloned()
                    {
                        this.restore_layout(snapshot, w, cx);
                        this.focus_active(w, cx);
                    }
                } else {
                    let name = names[i - 1 - names.len()].clone();
                    this.sheet(
                        format!("Remove saved layout {name}?"),
                        Content::Choices(vec!["Cancel".into(), "Remove".into()]),
                        w,
                        cx,
                        move |_, answer, _, cx| {
                            if matches!(answer, Answer::Row(1)) {
                                change(cx, |p| {
                                    p.layouts.remove(&name);
                                });
                            }
                        },
                    );
                }
            },
        );
    }

    pub(super) fn restore_layout(
        &mut self,
        session: SessionSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inspector = None;
        self.panels.clear();
        self.sidebar_open = !session.sidebar_collapsed;
        self.layout = session.layout;
        self.show_folder_sizes = session.folder_sizes;
        self.set_column_widths(session.column_widths, cx);
        self.menu_pins.update(cx, |pins, cx| {
            *pins = session.pinned_menu_actions;
            cx.notify();
        });
        for snapshot in session.panels {
            let panel = cx.new(|cx| {
                let mut panel = Panel::empty(self.clipboard.clone(), window, cx);
                panel.restore_tabs(snapshot.tabs, snapshot.active_tab, window, cx);
                panel.apply_mode(snapshot.view_mode.into(), cx);
                panel
            });
            self.register_panel(panel, window, cx);
        }
        self.active = session.active_panel;
        if session.inspector_open {
            self.open_inspector(cx);
        }
    }
}
