use super::*;
use crate::panel::TabDrag;
use crate::persistence::WindowSnapshot;
use file_explorer_fs::{launch::Targets, state_store::Locations};
use gpui_kit::base::Root;
use gpui_kit::{
    AnyWindowHandle, App, Bounds, Global, Result as GpuiResult, TitlebarOptions, WeakEntity,
    WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowHandle, WindowOptions, size,
    transparent_black,
};

#[derive(Clone)]
struct Member {
    handle: AnyWindowHandle,
    view: WeakEntity<Workspace>,
    snapshot: Option<WindowSnapshot>,
}
struct Windows {
    exiting: bool,
    members: Vec<Member>,
    clipboard: Entity<FileClipboard>,
    queue: Entity<FileOpsQueue>,
    persistence: Option<Entity<Persistence>>,
}
impl Global for Windows {}

struct Restoring(bool);
impl Global for Restoring {}

impl Workspace {
    pub(crate) fn shared_queue(cx: &App) -> Option<Entity<FileOpsQueue>> {
        cx.try_global::<Windows>()
            .map(|windows| windows.queue.clone())
    }

    pub fn open_main(
        mut startup: StartupState,
        initial: Targets,
        cx: &mut App,
    ) -> Task<GpuiResult<WindowHandle<Root>>> {
        let rest = std::mem::take(&mut startup.additional);
        if rest.is_empty() {
            return open_window(startup, initial, None, cx);
        }
        let setups = rest
            .into_iter()
            .map(|session| {
                let mut other = StartupState::at(startup.home.clone());
                other.bookmarks = startup.bookmarks.clone();
                other.unavailable = startup.unavailable.clone();
                other.session = Some(session);
                other
            })
            .collect::<Vec<_>>();
        cx.set_global(Restoring(true));
        let first = open_window(startup, Targets::default(), None, cx);
        cx.spawn(async move |cx| {
            let opened: GpuiResult<_> = async {
                let first = first.await?;
                for setup in setups {
                    cx.update(|cx| open_window(setup, Targets::default(), None, cx))
                        .await?;
                }
                Ok(first)
            }
            .await;
            cx.update(|cx| cx.global_mut::<Restoring>().0 = false);
            let first = opened?;
            cx.update(|cx| {
                if !initial.folders.is_empty() || !initial.errors.is_empty() {
                    Self::route_targets(initial, cx);
                } else {
                    let _ = first.update(cx, |_, window, _| window.activate_window());
                }
                Self::publish_windows(cx);
            });
            Ok(first)
        })
    }

    /// All windows share one writer, operation queue and file clipboard.
    pub(super) fn register_window(
        locations: Option<Locations>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (
        Entity<FileClipboard>,
        Entity<FileOpsQueue>,
        Option<Entity<Persistence>>,
    ) {
        if !cx.has_global::<Windows>() {
            let clipboard = cx.new(|_| FileClipboard::default());
            let queue = cx.new(|cx| FileOpsQueue::new(clipboard.clone(), cx));
            let persistence = locations.map(|l| Persistence::attach(l, cx));
            cx.set_global(Windows {
                exiting: false,
                clipboard,
                queue,
                persistence,
                members: Vec::new(),
            });
            App::on_window_closed(cx, |cx, id| {
                let Some(windows) = cx.try_global::<Windows>() else {
                    return;
                };
                if windows.members.iter().any(|m| m.handle.window_id() == id) {
                    cx.global_mut::<Windows>()
                        .members
                        .retain(|m| m.handle.window_id() != id);
                    Self::publish_windows(cx);
                }
            })
            .detach();
            App::on_app_quit(cx, |cx| {
                cx.global_mut::<Windows>().exiting = true;
                async {}
            })
            .detach();
        }
        let view = cx.weak_entity();
        let id = view.entity_id();
        cx.on_release(move |_, cx| {
            if !cx.has_global::<Windows>() {
                return;
            }
            let windows = cx.global_mut::<Windows>();
            let count = windows.members.len();
            windows.members.retain(|m| m.view.entity_id() != id);
            if windows.members.len() != count {
                Self::publish_windows(cx);
            }
        })
        .detach();
        let windows = cx.global_mut::<Windows>();
        windows.members.push(Member {
            snapshot: None,
            view,
            handle: window.window_handle(),
        });
        (
            windows.clipboard.clone(),
            windows.queue.clone(),
            windows.persistence.clone(),
        )
    }

    pub(super) fn record_window(&self, changed: bool, cx: &mut Context<Self>) {
        if self.persistence.is_none() {
            return;
        }
        let snapshot = self.session_snapshot(cx);
        let id = cx.entity_id();
        let windows = cx.global_mut::<Windows>();
        let additional = windows.members.len() > 1;
        let Some(member) = windows
            .members
            .iter_mut()
            .find(|m| m.view.entity_id() == id)
        else {
            return;
        };
        if member
            .snapshot
            .as_ref()
            .is_some_and(|last| *last.borrow() == snapshot)
        {
            return;
        }
        member.snapshot = Some(WindowSnapshot::new(std::cell::RefCell::new(snapshot)));
        if changed || additional {
            Self::publish_windows(cx);
        }
    }

    pub(super) fn record_scroll(
        &self,
        panel: &Entity<Panel>,
        pane_id: gpui_kit::EntityId,
        cx: &mut Context<Self>,
    ) {
        if self.persistence.is_none() {
            return;
        }
        let Some(index) = self.panels.iter().position(|slot| &slot.panel == panel) else {
            return;
        };
        let Some((tab, pane)) = panel
            .read(cx)
            .panes()
            .enumerate()
            .find(|(_, p)| p.entity_id() == pane_id)
        else {
            return;
        };
        let pane = pane.read(cx);
        let windows = cx.global::<Windows>();
        let snapshot = windows
            .members
            .iter()
            .find(|member| member.view.entity_id() == cx.entity_id())
            .and_then(|member| member.snapshot.clone());
        let writer = windows.persistence.clone();
        // Update one scalar on the UI thread. The writer copies the layout
        // once after the quiet period, or on quit if the window closed first.
        if let Some(snapshot) = snapshot
            && let Some(saved) = snapshot
                .borrow_mut()
                .panels
                .get_mut(index)
                .and_then(|p| p.tabs.get_mut(tab))
            && saved.dir == pane.dir()
        {
            if saved.first_visible == pane.first_visible() {
                return;
            }
            saved.first_visible = pane.first_visible();
            if let Some(writer) = writer
                && writer.update(cx, |p, cx| p.defer_scroll(&snapshot, cx))
            {
                return;
            }
        } else {
            self.record_window(true, cx);
            return;
        }
        Self::publish_windows(cx);
    }

    // Snapshot each member at its own change boundary. Reading other windows
    // directly here would re-enter a borrowed workspace during a tab move.
    pub(super) fn publish_windows(cx: &mut App) {
        if cx.try_global::<Restoring>().is_some_and(|r| r.0)
            || !crate::preferences::current(cx).is_some_and(|p| p.restore_session)
        {
            return;
        }
        let windows = cx.global::<Windows>();
        if windows.exiting || windows.members.is_empty() {
            return;
        }
        let Some(writer) = windows.persistence.clone() else {
            return;
        };
        let Some(snapshots) = windows
            .members
            .iter()
            .map(|m| m.snapshot.clone())
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        writer.update(cx, |p, cx| p.schedule_session(snapshots, cx));
    }

    pub(super) fn quit_all(&mut self, _: &QuitExplorer, _: &mut Window, cx: &mut Context<Self>) {
        if !self.file_ops.update(cx, |q, cx| q.can_close(cx)) {
            return;
        }
        self.remember_session(cx);
        Self::publish_windows(cx);
        cx.quit();
    }

    // Batch completion can race an ordinary navigation or a cross-window tab move.
    pub(super) fn live_panes_in(
        dir: &Path,
        directory_id: Option<(u64, u64)>,
        borrowed: Option<(&Self, gpui_kit::EntityId)>,
        cx: &App,
    ) -> Vec<Entity<Pane>> {
        let mut panes = Vec::new();
        let mut collect = |ws: &Self| {
            panes.extend(
                ws.panels
                    .iter()
                    .flat_map(|slot| slot.panel.read(cx).panes())
                    .filter(|pane| {
                        let pane = pane.read(cx);
                        !pane.is_deferred()
                            && (pane.dir() == dir
                                || directory_id.is_some() && pane.directory_id() == directory_id)
                    })
                    .cloned(),
            );
        };
        for member in &cx.global::<Windows>().members {
            if let Some((workspace, id)) = borrowed
                && id == member.view.entity_id()
            {
                collect(workspace);
            } else if let Some(view) = member.view.upgrade() {
                collect(view.read(cx));
            }
        }
        panes
    }

    pub(crate) fn update_enrichment(git: bool, media: bool, cx: &mut App) {
        let Some(windows) = cx.try_global::<Windows>() else {
            return;
        };
        let enabled = crate::preferences::current(cx).is_some_and(|p| p.git);
        for member in windows.members.clone() {
            let _ = member.view.update(cx, |workspace, cx| {
                if git {
                    for slot in &workspace.panels {
                        let panel = slot.panel.read(cx);
                        // Clear every tab on disable. On enable, tabs out of
                        // sight defer the repository read until activation.
                        let panes = panel
                            .panes()
                            .filter(|pane| !enabled || *pane == panel.active_pane())
                            .cloned()
                            .collect::<Vec<_>>();
                        for pane in panes {
                            pane.update(cx, Pane::sync_git);
                        }
                    }
                }
                if media {
                    workspace.sync_inspector(cx);
                }
            });
        }
    }

    pub(super) fn sync_window_bookmarks(&self, cx: &mut Context<Self>) {
        let members = cx.global::<Windows>().members.clone();
        for other in members {
            if other.view.entity_id() != cx.entity_id() {
                other
                    .view
                    .update(cx, |workspace, cx| {
                        workspace.bookmarks.clone_from(&self.bookmarks);
                        workspace.refresh_bookmarks(cx);
                        cx.notify();
                    })
                    .ok();
            }
        }
    }

    pub fn route_targets(targets: Targets, cx: &mut App) -> bool {
        let Some(windows) = cx.try_global::<Windows>() else {
            return false;
        };
        let active = cx.active_window();
        let mut members = windows.members.clone();
        members.sort_by_key(|member| Some(member.handle) != active);
        let matching = members.iter().position(|m| {
            let Some(ws) = m.view.upgrade() else {
                return false;
            };
            targets.folders.first().is_some_and(|(path, _)| {
                ws.read(cx).panels.iter().any(|slot| {
                    slot.panel
                        .read(cx)
                        .panes()
                        .any(|p| p.read(cx).dir() == path)
                })
            })
        });
        if let Some(index) = matching {
            members[..=index].rotate_right(1);
        }
        let mut pending = Some(targets);
        for member in members {
            // A retained workspace can outlive its native window. Only take
            // the request once both updates have actually started.
            let _ = member.handle.update(cx, |_, window, cx| {
                let _ = member.view.update(cx, |ws, cx| {
                    if let Some(targets) = pending.take() {
                        ws.show_targets(targets, window, cx);
                    }
                });
            });
            if pending.is_none() {
                return true;
            }
        }
        false
    }

    fn transferable_tab(&self, window: &Window, cx: &mut Context<Self>) -> Option<TabDrag> {
        let drag = TabDrag::active(self.active_panel(), window, cx);
        if drag.source(cx).is_some() {
            return Some(drag);
        }
        self.active_panel().update(cx, |panel, cx| {
            panel.show_action_error(
                "Finish or cancel the rename before moving this tab".into(),
                cx,
            );
        });
        None
    }

    pub(super) fn new_window(&mut self, detach: bool, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.active_pane(cx);
        let mut startup = StartupState::at(file_explorer_fs::home_dir());
        startup.cli_dir = Some(pane.read(cx).dir().to_owned());
        startup.bookmarks = self.bookmarks.clone();
        startup.unavailable = self.unavailable_bookmarks.clone();
        let drag = if detach {
            let Some(drag) = self.transferable_tab(window, cx) else {
                return;
            };
            Some(drag)
        } else {
            None
        };
        let opened = open_window(startup, Targets::default(), drag, cx);
        cx.spawn(async move |this, cx| {
            if let Err(error) = opened.await {
                this.update(cx, |this, cx| {
                    this.active_panel().update(cx, |panel, cx| {
                        panel.show_action_error(format!("Cannot open window. {error}"), cx);
                    })
                })
                .ok();
            }
        })
        .detach();
    }

    pub(super) fn send_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ticket) = self.transferable_tab(window, cx) else {
            return;
        };
        let split = self.panels.len() == 1;
        if split {
            let dir = self.active_pane(cx).read(cx).dir().to_owned();
            self.add_panel(dir, window, cx);
        } else {
            self.active = (self.active + 1) % self.panels.len();
        }
        self.active_panel().update(cx, |target, cx| {
            target.receive_tab(&ticket, None, split, window, cx)
        });
        self.focus_active(window, cx);
    }
}

fn open_window(
    startup: StartupState,
    initial: Targets,
    detached: Option<TabDrag>,
    cx: &mut App,
) -> Task<GpuiResult<WindowHandle<Root>>> {
    let bounds = Bounds::centered(None, size(px(1200.0), px(760.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(APP_TITLE.into()),
            appears_transparent: true,
            ..Default::default()
        }),
        // The workspace's top row is the title bar; see `workspace::titlebar`.
        // `Root` draws the frame, its corners and the resize edges.
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some("dev.file-explorer".into()),
        window_background: WindowBackgroundAppearance::Blurred,
        ..crate::window_options()
    };
    let opening = cx.open_window(options, move |window, cx| {
        // Wayland reads the title from here, not from `TitlebarOptions`.
        window.set_window_title(APP_TITLE);
        // Wayland reports appearance per window, so sync from the window and
        // keep following it when the system switches light/dark.
        Theme::sync_system_appearance(Some(window), cx);
        window
            .observe_window_appearance(|window, cx| Theme::sync_system_appearance(Some(window), cx))
            .detach();
        let workspace = cx.new(|cx| Workspace::with_startup(startup, window, cx));
        workspace.update(cx, |workspace, cx| {
            workspace.show_targets(initial, window, cx);
        });
        // The component layer fills the root with the theme's opaque background,
        // which would cover the backdrop the sheet and the content well let
        // through. `gpui_kit::open_window` offers no way to clear that fill.
        cx.new(|cx| Root::new(workspace, window, cx).bg(transparent_black()))
    });
    let Some(drag) = detached else {
        return opening;
    };
    cx.spawn(async move |cx| {
        let handle = opening.await?;
        let moved = handle.update(cx, |root, window, cx| {
            let moved = root
                .view()
                .clone()
                .downcast::<Workspace>()
                .is_ok_and(|workspace| {
                    let target = workspace.read(cx).active_panel().clone();
                    target.update(cx, |target, cx| {
                        target.receive_tab(&drag, None, true, window, cx)
                    })
                });
            if !moved {
                window.remove_window();
            }
            moved
        })?;
        if !moved {
            return Err(
                std::io::Error::other("The source tab is no longer available to move").into(),
            );
        }
        Ok(handle)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn a_closed_matching_window_does_not_consume_a_forwarded_request(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let temp = tempfile::tempdir().unwrap();
        let matching = temp.path().join("matching");
        std::fs::create_dir(&matching).unwrap();
        let make = |cx: &mut TestAppContext, path: PathBuf| {
            let mut view = None;
            let handle = cx.open_window(size(px(1000.), px(670.)), |window, cx| {
                let ws = cx.new(|cx| Workspace::new(path, window, cx));
                view = Some(ws.clone());
                Root::new(ws, window, cx)
            });
            (view.unwrap(), handle)
        };
        let (closed, window) = make(cx, matching.clone());
        let (live, _) = make(cx, temp.path().into());
        cx.run_until_parked();
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            let members = &cx.global::<Windows>().members;
            assert_eq!(members.len(), 1);
            assert_eq!(members[0].view.entity_id(), live.entity_id());
            let request = Targets {
                folders: vec![(matching.clone(), vec![])],
                ..Default::default()
            };
            assert!(Workspace::route_targets(request, cx));
            assert_eq!(live.read(cx).active_pane(cx).read(cx).dir(), matching);
            assert_eq!(closed.read(cx).active_panel().read(cx).tab_count(), 1);
        });
    }

    #[gpui_kit::test]
    fn a_rename_blocks_detach_and_split_before_the_destination_is_created(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("entry"), "sample").unwrap();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let mut ws = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Workspace::new(dir.path().to_owned(), window, cx));
            ws = Some(view.clone());
            Root::new(view, window, cx)
        });
        let ws = ws.unwrap();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.simulate_keystrokes("down f2");
        cx.run_until_parked();
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                assert!(ws.active_pane(cx).read(cx).renaming().is_some());
                ws.new_window(true, window, cx);
                ws.send_tab(window, cx);
                assert_eq!(ws.panel_count(), 1);
                assert!(
                    ws.active_panel()
                        .read(cx)
                        .action_error()
                        .unwrap()
                        .contains("rename")
                );
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(cx.global::<Windows>().members.len(), 1));
    }

    #[gpui_kit::test]
    async fn a_closed_source_does_not_leave_a_placeholder_window(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let mut ws = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Workspace::new(dir.path().to_owned(), window, cx));
            ws = Some(view.clone());
            Root::new(view, window, cx)
        });
        let ws = ws.unwrap();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-t");
        let ticket =
            cx.update(|window, cx| TabDrag::active(ws.read(cx).active_panel(), window, cx));
        cx.simulate_keystrokes("ctrl-w");
        cx.run_until_parked();
        let opening = cx.update(|_, cx| {
            assert!(ticket.source(cx).is_none());
            open_window(
                StartupState::at(dir.path().into()),
                Targets::default(),
                Some(ticket),
                cx,
            )
        });
        cx.run_until_parked();
        assert!(opening.await.is_err());
        cx.run_until_parked();
        cx.update(|_, cx| {
            let group = cx.global::<Windows>();
            assert_eq!(group.members.len(), 1);
            assert_eq!(group.members[0].view.entity_id(), ws.entity_id());
        });
    }

    #[gpui_kit::test]
    async fn detaching_moves_the_live_pane_and_keeps_shared_operations(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("entry"), "sample").unwrap();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let mut ws = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Workspace::new(dir.path().to_owned(), window, cx));
            ws = Some(view.clone());
            Root::new(view, window, cx)
        });
        let ws = ws.unwrap();
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        cx.simulate_keystrokes("ctrl-t ctrl-shift-l");
        cx.run_until_parked();
        cx.simulate_keystrokes("down");
        let before = cx.update(|_, cx| ws.read(cx).active_pane(cx));
        cx.simulate_keystrokes("ctrl-alt-w");
        cx.run_until_parked();
        cx.update(|_, cx| {
            let group = cx.global::<Windows>();
            assert_eq!(group.members.len(), 2);
            let detached = group.members[1].view.upgrade().unwrap();
            let moved = detached.read(cx).active_pane(cx);
            assert_eq!(before, moved);
            assert!(moved.read(cx).is_locked());
            assert_eq!(moved.read(cx).selection().len(), 1);
            assert_eq!(ws.read(cx).active_panel().read(cx).tab_count(), 1);
            assert_eq!(
                ws.read(cx).file_operations(),
                detached.read(cx).file_operations()
            );
        });
    }
}
