//! The window: a places sidebar and one or two panels side by side. Window-level
//! actions (split, switch panel) live here; everything about a folder view lives in
//! `Panel` and `Pane`.

mod overlays;

use crate::actions::*;
use crate::file_list::ROW_HEIGHT;
use crate::file_ops::{FileClipboard, FileCommand, FileOpsQueue, Finished};
use crate::format;
use crate::inspector::Inspector;
use crate::pane::Pane;
use crate::panel::{BAR_HEIGHT, Panel, PanelEvent};
use file_explorer_core::{RecentFolders, TransferRequest};
use file_explorer_fs::{Place, PlaceKind, Usage, places, usage};
use gpui_kit::assets::IconName as AssetIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _};
use gpui_kit::{
    Action, AppContext as _, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px, relative,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) const SIDEBAR_WIDTH: f32 = 210.0;

struct PanelSlot {
    panel: Entity<Panel>,
    _subscriptions: [Subscription; 3],
}

pub struct Workspace {
    panels: Vec<PanelSlot>,
    /// The panel that last held focus; sidebar clicks and window actions target it.
    active: usize,
    places: Vec<Place>,
    /// Capacity of each device place, filled in by a background read.
    usage: HashMap<PathBuf, Usage>,
    sidebar_open: bool,
    recents_open: bool,
    /// Folders visited this session in any panel.
    recent: RecentFolders,
    overlay: Option<overlays::Overlay>,
    /// The right-hand dock, following the active pane. `None` while hidden.
    inspector: Option<Entity<Inspector>>,
    clipboard: Entity<FileClipboard>,
    file_ops: Entity<FileOpsQueue>,
    _file_ops_subscription: Subscription,
}

fn is_device(place: &Place) -> bool {
    matches!(place.kind, PlaceKind::Root | PlaceKind::Mount)
}

impl Workspace {
    pub fn new(start: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let clipboard = cx.new(|_| FileClipboard::default());
        let file_ops = cx.new(|cx| FileOpsQueue::new(clipboard.clone(), cx));
        let file_ops_subscription = cx.subscribe(&file_ops, Self::on_file_ops_finished);
        let queue = file_ops.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            queue.update(cx, FileOpsQueue::can_close).unwrap_or(true)
        });
        let mut workspace = Self {
            panels: Vec::new(),
            active: 0,
            places: places(),
            usage: HashMap::new(),
            sidebar_open: true,
            recents_open: true,
            recent: RecentFolders::default(),
            overlay: None,
            inspector: None,
            clipboard,
            file_ops,
            _file_ops_subscription: file_ops_subscription,
        };
        workspace.add_panel(start, window, cx);
        workspace.read_usage(cx);
        workspace
    }

    fn read_usage(&self, cx: &mut Context<Self>) {
        let devices: Vec<PathBuf> = self
            .places
            .iter()
            .filter(|place| is_device(place))
            .map(|place| place.path.clone())
            .collect();
        cx.spawn(async move |this, cx| {
            let usage = cx
                .background_spawn(async move {
                    devices
                        .into_iter()
                        .filter_map(|path| Some((path.clone(), usage(&path)?)))
                        .collect::<HashMap<_, _>>()
                })
                .await;
            this.update(cx, |this, cx| {
                this.usage = usage;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn active_panel(&self) -> &Entity<Panel> {
        &self.panels[self.active].panel
    }

    pub fn active_pane(&self, cx: &gpui_kit::App) -> Entity<Pane> {
        self.active_panel().read(cx).active_pane().clone()
    }

    pub fn file_operations(&self) -> &Entity<FileOpsQueue> {
        &self.file_ops
    }

    /// Schedules a transfer using the supplied source and destination paths.
    pub fn enqueue(&self, request: TransferRequest, cx: &mut Context<Self>) {
        self.file_ops
            .update(cx, |queue, cx| queue.enqueue(request, cx));
    }

    pub fn is_cut(&self, path: &Path, cx: &gpui_kit::App) -> bool {
        self.clipboard.read(cx).is_cut(path)
    }

    fn file_operation(&self, command: &FileCommand, cx: &mut Context<Self>) {
        match command {
            FileCommand::Capture(mode, paths) => self.clipboard.update(cx, |clipboard, cx| {
                clipboard.capture(*mode, paths.clone());
                cx.notify();
            }),
            FileCommand::Paste(dir) => self.file_ops.update(cx, |queue, cx| {
                queue.paste(dir.clone(), cx);
            }),
            FileCommand::Transfer(kind, paths) => self.enqueue(
                TransferRequest {
                    id: 0,
                    kind: *kind,
                    sources: paths.clone(),
                    destination: None,
                },
                cx,
            ),
        }
    }

    fn on_file_ops_finished(
        &mut self,
        _: Entity<FileOpsQueue>,
        event: &Finished,
        cx: &mut Context<Self>,
    ) {
        self.clipboard.update(cx, |_, cx| cx.notify());
        let affected: Vec<_> = self
            .panels
            .iter()
            .flat_map(|slot| slot.panel.read(cx).panes())
            .filter(|pane| event.directories.contains(pane.read(cx).dir()))
            .cloned()
            .collect();
        for pane in affected {
            pane.update(cx, |pane, cx| {
                pane.refresh_after_transfer(&event.trashed, cx)
            });
        }
    }

    fn add_panel(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.recent.visit(&dir);
        let panel = cx.new(|cx| Panel::with_clipboard(dir, self.clipboard.clone(), window, cx));
        let focus = panel.read(cx).focus_handle().clone();
        let panel_events =
            cx.subscribe_in(
                &panel,
                window,
                |this, panel, event, window, cx| match event {
                    PanelEvent::Closed => this.close_panel(panel, window, cx),
                    PanelEvent::Visited(dir) => {
                        this.recent.visit(dir);
                        cx.notify();
                    }
                    PanelEvent::FileOperation(command) => this.file_operation(command, cx),
                    PanelEvent::DropTransfer(request) => this.enqueue(request.clone(), cx),
                },
            );
        let focused = cx.on_focus_in(&focus, window, {
            let panel = panel.downgrade();
            move |this, _window, cx| {
                if let Some(index) = this.panels.iter().position(|slot| slot.panel == panel)
                    && this.active != index
                {
                    this.active = index;
                    this.sync_inspector(cx);
                    cx.notify();
                }
            }
        });
        // Tab switches notify only the panel.
        let changed = cx.observe(&panel, |this, _, cx| this.sync_inspector(cx));
        self.panels.push(PanelSlot {
            panel: panel.clone(),
            _subscriptions: [panel_events, focused, changed],
        });
        self.active = self.panels.len() - 1;
        panel.update(cx, |panel, cx| panel.focus_list(window, cx));
        self.sync_inspector(cx);
        cx.notify();
    }

    /// The inspector dock, while it is shown.
    pub fn inspector(&self) -> Option<&Entity<Inspector>> {
        self.inspector.as_ref()
    }

    /// Points the inspector at the active panel's active tab.
    fn sync_inspector(&self, cx: &mut Context<Self>) {
        if let Some(inspector) = &self.inspector {
            let pane = self.active_pane(cx);
            inspector.update(cx, |inspector, cx| inspector.follow(&pane, cx));
        }
    }

    /// Opens or closes the dock. Focus stays where it is, so the list keeps the keys.
    fn toggle_inspector(&mut self, _: &ToggleInspector, _: &mut Window, cx: &mut Context<Self>) {
        if self.inspector.take().is_none() {
            self.open_inspector(cx);
        }
        cx.notify();
    }

    fn show_inspector(&mut self, _: &ShowInspector, _: &mut Window, cx: &mut Context<Self>) {
        if self.inspector.is_none() {
            self.open_inspector(cx);
            cx.notify();
        }
    }

    fn open_inspector(&mut self, cx: &mut Context<Self>) {
        let pane = self.active_pane(cx);
        self.inspector = Some(cx.new(|cx| Inspector::new(&pane, cx)));
    }

    fn close_panel(&mut self, panel: &Entity<Panel>, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels.len() == 1 {
            if self.file_ops.update(cx, FileOpsQueue::can_close) {
                window.remove_window();
            }
            return;
        }
        self.panels.retain(|slot| &slot.panel != panel);
        self.active = 0;
        self.focus_active(window, cx);
    }

    /// Call after `active` changes: focuses its list and re-points the inspector.
    fn focus_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_list(window, cx);
        self.sync_inspector(cx);
        cx.notify();
    }

    /// Panel actions pressed while focus sits outside every panel (in an overlay)
    /// run in the active panel, as if pressed in its list.
    fn forward_to_panel<A: Action>(
        &mut self,
        action: &A,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel_focused = self.panels.iter().any(|slot| {
            slot.panel
                .read(cx)
                .focus_handle()
                .contains_focused(window, cx)
        });
        if panel_focused {
            return;
        }
        self.focus_list(window, cx);
        window.dispatch_action(action.boxed_clone(), cx);
    }

    fn focus_list(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_panel()
            .update(cx, |panel, cx| panel.focus_list(window, cx));
    }

    /// One panel splits into two showing the same folder; two collapse into the
    /// active one.
    fn toggle_split(&mut self, _: &ToggleSplit, window: &mut Window, cx: &mut Context<Self>) {
        if self.panels.len() > 1 {
            let keep = self.panels.remove(self.active);
            self.panels = vec![keep];
            self.active = 0;
            self.focus_active(window, cx);
        } else {
            let dir = self.active_pane(cx).read(cx).dir().to_path_buf();
            self.add_panel(dir, window, cx);
        }
    }

    fn focus_other_panel(
        &mut self,
        _: &FocusOtherPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panels.len() > 1 {
            self.active = (self.active + 1) % self.panels.len();
            self.focus_active(window, cx);
        }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let current = self.active_pane(cx).read(cx).dir().to_path_buf();
        let sidebar_open = self.sidebar_open;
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
            .bg(theme.tab_bar)
            .border_b_1()
            .border_color(theme.sidebar_border)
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
                        cx.notify();
                    })),
            )
            .when(sidebar_open, |el| el.child("Folders"));
        let shell = div()
            .id("sidebar")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(if sidebar_open {
                SIDEBAR_WIDTH
            } else {
                BAR_HEIGHT
            }))
            .h_full()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .text_sm()
            .child(header);
        if !sidebar_open {
            return shell;
        }

        let section = |label: &'static str| {
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(ROW_HEIGHT))
                .px_2()
                .mt_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(label)
        };
        let item = |id: ElementId,
                    path: &Path,
                    label: SharedString,
                    icon,
                    usage: Option<Usage>,
                    cx: &mut Context<Self>| {
            let active = path == current;
            let path = path.to_path_buf();
            Button::new(id)
                .ghost()
                .small()
                .flex_none()
                .h(px(ROW_HEIGHT))
                .w_full()
                .px_2()
                .rounded(px(4.0))
                .accessibility_label(label.clone())
                .tooltip(path.display().to_string())
                .text_color(cx.theme().sidebar_foreground)
                .when(active, |el| el.bg(cx.theme().sidebar_accent))
                .child(
                    Icon::new(icon)
                        .small()
                        .text_color(cx.theme().muted_foreground),
                )
                .when(usage.is_none(), |el| {
                    el.child(div().flex_1().min_w_0().truncate().child(label.clone()))
                })
                .when_some(usage, |el, usage| {
                    el.h_auto().py_1().child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(div().truncate().child(label))
                            .child(
                                div()
                                    .h(px(4.0))
                                    .w_full()
                                    .rounded_full()
                                    .bg(cx.theme().sidebar_border)
                                    .child(
                                        div()
                                            .h_full()
                                            .rounded_full()
                                            .bg(cx.theme().blue)
                                            .w(relative(usage.used_fraction())),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "{} free of {}",
                                        format::size(usage.free),
                                        format::size(usage.total)
                                    )),
                            ),
                    )
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    let path = path.clone();
                    this.active_panel()
                        .update(cx, |panel, cx| panel.navigate(path, window, cx));
                }))
        };

        let places = |devices: bool, cx: &mut Context<Self>| {
            self.places
                .iter()
                .enumerate()
                .filter(|(_, place)| is_device(place) == devices)
                .map(|(index, place)| {
                    item(
                        ("place", index).into(),
                        &place.path,
                        place.label.clone().into(),
                        place_icon(place.kind),
                        self.usage.get(&place.path).copied(),
                        cx,
                    )
                })
                .collect::<Vec<_>>()
        };
        let recents_open = self.recents_open;
        let recents = Button::new("recents-toggle")
            .debug_selector(|| "recents-toggle".into())
            .ghost()
            .xsmall()
            .flex_none()
            .h(px(ROW_HEIGHT))
            .w_full()
            .px_2()
            .text_color(theme.muted_foreground)
            .aria_expanded(recents_open)
            .accessibility_label("Recents")
            .child(
                Icon::new(if recents_open {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .xsmall(),
            )
            .child(div().flex_1().child("Recents"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.recents_open = !this.recents_open;
                cx.notify();
            }));
        shell.child(
            div()
                .id("sidebar-items")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .px_2()
                .pb_2()
                .overflow_y_scroll()
                .child(section("Places"))
                .children(places(false, cx))
                .child(section("Devices"))
                .children(places(true, cx))
                .child(recents.mt_2())
                .when(recents_open, |el| {
                    el.children(self.recent.paths().iter().map(|path| {
                        let label = path.file_name().unwrap_or(path.as_os_str());
                        item(
                            Arc::<Path>::from(path.as_path()).into(),
                            path,
                            label.to_string_lossy().into_owned().into(),
                            IconName::Folder,
                            None,
                            cx,
                        )
                    }))
                }),
        )
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        div()
            .id("workspace")
            .key_context(WORKSPACE)
            .flex()
            .relative()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .on_action(cx.listener(Self::toggle_split))
            .on_action(cx.listener(Self::focus_other_panel))
            .on_action(cx.listener(Self::toggle_inspector))
            .on_action(cx.listener(Self::show_inspector))
            .on_action(cx.listener(|this, _: &FocusList, window, cx| this.focus_list(window, cx)))
            .on_action(cx.listener(|this, _: &FocusFileOperations, window, cx| {
                this.file_ops
                    .update(cx, |queue, cx| queue.focus(window, cx));
            }))
            .on_action(cx.listener(Self::forward_to_panel::<GoBack>))
            .on_action(cx.listener(Self::forward_to_panel::<GoForward>))
            .on_action(cx.listener(Self::forward_to_panel::<GoUp>))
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
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(self.render_content(cx))
                    .child(self.file_ops.clone()),
            )
            .children(self.overlay.as_ref().map(|overlay| overlay.view.clone()))
    }
}

impl Workspace {
    /// The panels and the inspector. The file-operations bar sits below them only
    /// while it has something to show.
    fn render_content(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let split = self.panels.len() > 1;
        let active = self.active;
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .children(self.panels.iter().enumerate().map(|(index, slot)| {
                div()
                    .flex()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .when(index > 0, |el| el.border_l_1().border_color(theme.border))
                    .child(slot.panel.clone())
                    .when(split && index == active, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(2.0))
                                .bg(theme.blue),
                        )
                    })
                    .when(split && index != active, |el| {
                        el.child(
                            div()
                                .absolute()
                                .inset_0()
                                .bg(theme.background.opacity(0.20)),
                        )
                    })
            }))
            .children(self.inspector.clone())
    }
}

fn place_icon(kind: PlaceKind) -> IconName {
    match kind {
        PlaceKind::Home => IconName::Inbox,
        PlaceKind::Root | PlaceKind::Mount => IconName::HardDrive,
        PlaceKind::Desktop => IconName::LayoutDashboard,
        PlaceKind::Documents => IconName::FileText,
        PlaceKind::Downloads => IconName::ArrowDown,
        PlaceKind::Music => IconName::Mic,
        PlaceKind::Pictures => IconName::Frame,
        PlaceKind::Videos => IconName::Play,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use file_explorer_core::TransferKind;
    use gpui_kit::{Modifiers, TestAppContext, VisualTestContext, point, size};

    #[gpui_kit::test]
    async fn file_operations_bar_takes_space_only_while_it_has_content(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        cx.executor().allow_parking();
        let root = tempfile::tempdir().expect("temp dir");
        let source = root.path().join("notes.txt");
        let destination = root.path().join("destination");
        std::fs::write(&source, "new").expect("write source");
        std::fs::create_dir(&destination).expect("create destination");
        std::fs::write(destination.join("notes.txt"), "old").expect("write existing");
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(root.path().to_path_buf(), window, cx));
        cx.update(|window, _| window.activate_window());
        let height = px(640.0);
        cx.simulate_resize(size(px(960.0), height));
        cx.run_until_parked();

        let filter_bottom = |cx: &mut VisualTestContext| {
            cx.debug_bounds("filter-input")
                .expect("filter input")
                .bottom()
        };
        let idle = |cx: &mut VisualTestContext| {
            assert!(cx.debug_bounds("file-ops-bar").is_none());
            assert!(filter_bottom(cx) > height - px(BAR_HEIGHT));
        };
        let click = |cx: &mut VisualTestContext, selector: &'static str| {
            let bounds = cx.debug_bounds(selector).expect(selector);
            cx.simulate_click(bounds.center(), Modifiers::none());
            cx.run_until_parked();
        };
        idle(cx);

        workspace.update(cx, |workspace, cx| {
            workspace.enqueue(
                TransferRequest {
                    id: 0,
                    kind: TransferKind::Copy,
                    sources: vec![source],
                    destination: Some(destination),
                },
                cx,
            )
        });
        let queue = cx.update(|_, cx| workspace.read(cx).file_operations().clone());
        cx.condition(&queue, |queue, _| queue.conflict().is_some())
            .await;
        cx.run_until_parked();
        let bar = cx.debug_bounds("file-ops-bar").expect("bar while busy");
        assert_eq!(bar.bottom(), height);
        assert!(filter_bottom(cx) <= bar.top());

        click(cx, "file-ops-skip");
        cx.condition(&queue, |queue, _| !queue.is_busy()).await;
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-ops-outcome").is_some());
        click(cx, "file-ops-dismiss");
        idle(cx);
    }

    #[gpui_kit::test]
    fn sidebar_disclosures_keep_recents_available_to_the_active_panel(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let root = tempfile::tempdir().expect("temp dir");
        let child = root.path().join("child");
        std::fs::create_dir(&child).expect("create child");
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::new(root.path().to_path_buf(), window, cx));
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(1000.0), px(900.0)));
        workspace.update(cx, |workspace, cx| {
            workspace.places.clear();
            cx.notify();
        });
        cx.run_until_parked();
        cx.dispatch_action(ToggleSplit);
        cx.update(|window, cx| {
            let panel = workspace.read(cx).active_panel().clone();
            panel.update(cx, |panel, cx| {
                panel.navigate(child.clone(), window, cx);
            });
        });
        cx.run_until_parked();

        for (selector, sidebar_open, recents_open) in [
            ("recents-toggle", true, false),
            ("sidebar-toggle", false, false),
            ("sidebar-toggle", true, false),
            ("recents-toggle", true, true),
        ] {
            let button = cx.debug_bounds(selector).expect("disclosure button");
            cx.simulate_click(button.center(), Modifiers::none());
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("recents-toggle").is_some(), sidebar_open);
            assert_eq!(
                cx.update(|_, cx| workspace.read(cx).recents_open),
                recents_open
            );
        }
        let recents = cx.debug_bounds("recents-toggle").expect("Recents heading");
        let previous_folder = point(recents.center().x, recents.bottom() + px(1.5 * ROW_HEIGHT));
        cx.simulate_click(previous_folder, Modifiers::none());
        cx.run_until_parked();

        cx.update(|_, cx| {
            let workspace = workspace.read(cx);
            assert_eq!(workspace.active, 1);
            assert_eq!(workspace.active_pane(cx).read(cx).dir(), root.path());
        });
    }
}
