use super::{Panel, PanelEvent};
use crate::actions::*;
use crate::desktop_actions::{self, DesktopLaunch, OpenWithApp};
use crate::file_grid::GridLayout;
use crate::file_list::ROW_HEIGHT;
use crate::file_ops::{ClipboardMode, FileCommand};
use crate::pane::Pane;
use file_explorer_core::{EntryKind, TransferKind, ViewMode};
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::{
    Action, App, AppContext as _, ClipboardItem, Context, DismissEvent, Entity, EntityId,
    Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Point,
    SharedString, Styled as _, Subscription, WeakEntity, Window, anchored, deferred, div, point,
    px,
};
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;

pub(super) struct ContextMenu {
    view: Entity<PopupMenu>,
    position: Point<Pixels>,
    _dismiss: Subscription,
}

impl ContextMenu {
    pub(super) fn render(&self, window: &Window) -> impl IntoElement {
        let size = window.viewport_size();
        deferred(
            anchored().child(
                div()
                    .w(size.width)
                    .h(size.height)
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .child(
                        anchored()
                            .position(self.position)
                            .snap_to_window_with_margin(px(8.))
                            .child(
                                div()
                                    .debug_selector(|| "context-menu".into())
                                    .child(self.view.clone()),
                            ),
                    ),
            ),
        )
        .with_priority(gpui_kit::base::POPUP_PRIORITY)
    }
}

struct RowTarget {
    name: OsString,
    kind: EntryKind,
    selection: Vec<PathBuf>,
}

struct Target {
    pane: EntityId,
    dir: PathBuf,
    row: Option<RowTarget>,
}

impl RowTarget {
    /// Folder commands (new tab, other panel, bookmark) need one folder row to act on.
    fn is_single_folder(&self) -> bool {
        self.kind.is_navigable() && self.selection.len() == 1
    }

    fn position_in(&self, pane: &Pane) -> Option<usize> {
        if pane.is_showing_previous_folder() {
            return None;
        }
        pane.rows().iter().position(|&index| {
            let entry = &pane.entries()[index as usize];
            entry.raw_name == self.name && entry.kind == self.kind
        })
    }
}

enum MenuAction {
    Open,
    OpenInNewTab,
    OpenInOtherPanel,
    ToggleBookmark,
    OpenWith(OpenWithApp),
    Properties,
    Copy,
    Cut,
    Paste,
    Duplicate,
    CopyPath,
    Rename,
    Trash,
    NewFile,
    NewFolder,
    OpenInTerminal,
}

impl Panel {
    pub(super) fn open_keyboard_context_menu(
        &mut self,
        _: &OpenContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entity = self.active_pane();
        let pane = entity.read(cx);
        let position = (!pane.is_showing_previous_folder())
            .then(|| pane.selection().cursor_position(pane.rows()))
            .flatten();
        let at = self.keyboard_anchor(pane, position).unwrap_or_else(|| {
            let size = window.viewport_size();
            point(size.width / 2.0, size.height / 2.0)
        });
        let pane_id = entity.entity_id();
        self.open_context_menu(pane_id, position, at, window, cx);
    }

    /// Below the cursor row in the details view, or at the bottom right of the cursor
    /// tile in the grid; the top of the list without a cursor. `None` before the list
    /// is laid out.
    fn keyboard_anchor(&self, pane: &Pane, position: Option<usize>) -> Option<Point<Pixels>> {
        let (scroll, row_height) = match self.view_mode {
            ViewMode::Details => (pane.scroll.0.borrow().base_handle.clone(), ROW_HEIGHT),
            ViewMode::Grid(density) => (
                self.grid.scroll.0.borrow().base_handle.clone(),
                GridLayout::fit(px(0.), density).row_height(),
            ),
        };
        let bounds = scroll.bounds();
        if bounds.size.height <= px(0.) {
            return None;
        }
        let Some(position) = position else {
            return Some(bounds.origin);
        };
        let (row, x) = match self.view_mode {
            ViewMode::Details => (position, bounds.left()),
            // The grid's padding and gaps stay private to `file_grid`, so x steps by the
            // tile alone and lands left of the tile's right edge by the padding plus one
            // gap per column, which keeps it on the tile for the first `tile / gap - 1`
            // columns.
            ViewMode::Grid(density) => {
                let cols = self.grid.columns();
                let tile = px(f32::from(density.tile_px()));
                let x = bounds.left() + tile * (position % cols + 1) as f32;
                (position / cols, x.min(bounds.right()))
            }
        };
        let y = bounds.top() + scroll.offset().y + px(row_height) * (row + 1);
        Some(point(x, y.clamp(bounds.top(), bounds.bottom())))
    }

    pub(super) fn open_context_menu(
        &mut self,
        pane_id: EntityId,
        position: Option<usize>,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entity = self.active_pane();
        if entity.entity_id() != pane_id {
            return;
        }
        let row = if let Some(position) = position {
            let pane = entity.read(cx);
            if pane.is_showing_previous_folder() || pane.rows().get(position).is_none() {
                return;
            }
            entity.update(cx, |pane, cx| pane.select_for_context_menu(position, cx));
            let pane = entity.read(cx);
            let entry = &pane.entries()[pane.rows()[position] as usize];
            Some(RowTarget {
                name: entry.raw_name.clone(),
                kind: entry.kind,
                selection: pane.selected_paths(),
            })
        } else {
            None
        };
        let pane = entity.read(cx);
        let target = Rc::new(Target {
            pane: pane_id,
            dir: pane.dir().to_path_buf(),
            row,
        });
        let focus = pane.focus.clone();
        let panel = cx.weak_entity();
        let label = if target.row.is_some() {
            "File actions"
        } else {
            "Folder actions"
        };
        let view = PopupMenu::build(window, cx, |menu, window, cx| {
            menu_items(
                menu.action_context(focus).accessibility_label(label),
                &panel,
                &target,
                Vec::new(),
                window,
                cx,
            )
        });
        let dismiss = cx.subscribe_in(&view, window, |panel, view, _: &DismissEvent, _, cx| {
            if panel
                .context_menu
                .as_ref()
                .is_some_and(|menu| menu.view == *view)
            {
                panel.context_menu = None;
                cx.notify();
            }
        });
        self.context_menu = Some(ContextMenu {
            view: view.clone(),
            position: at,
            _dismiss: dismiss,
        });
        view.focus_handle(cx).focus(window, cx);
        cx.notify();

        if let Some(row) = &target.row
            && !row.kind.is_navigable()
        {
            let path = target.dir.join(&row.name);
            let view = view.downgrade();
            cx.spawn_in(window, async move |this, cx| {
                let handlers = cx
                    .background_spawn(async move { desktop_actions::list_open_with_apps(&path) })
                    .await;
                let Some(view) = view.upgrade() else {
                    return;
                };
                match handlers {
                    Ok(apps) if !apps.is_empty() => {
                        view.update_in(cx, |menu, window, cx| {
                            menu.rebuild(window, cx, |menu, window, cx| {
                                menu_items(menu, &this, &target, apps, window, cx)
                            });
                        })
                        .ok();
                    }
                    Err(error) => {
                        this.update(cx, |panel, cx| panel.show_action_error(error, cx))
                            .ok();
                    }
                    Ok(_) => {}
                }
            })
            .detach();
        }
    }

    fn run_menu_action(
        &mut self,
        target: &Target,
        action: &MenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entity = self.active_pane();
        let pane = entity.read(cx);
        if entity.entity_id() != target.pane || pane.dir() != target.dir {
            return;
        }
        let position = if let Some(row) = &target.row {
            let Some(position) = row.position_in(pane) else {
                return;
            };
            Some(position)
        } else {
            None
        };
        // Selection commands act only while the selection the menu captured is still current.
        let selection = target
            .row
            .as_ref()
            .filter(|row| pane.selected_paths() == row.selection)
            .map(|row| row.selection.clone());
        match action {
            MenuAction::Open => {
                if let Some(position) = position {
                    self.with_pane(cx, |pane, cx| pane.open_row(position, cx));
                }
            }
            MenuAction::OpenInNewTab => {
                if let Some(row) = &target.row {
                    self.open_tab(target.dir.join(&row.name), window, cx);
                }
            }
            MenuAction::OpenInOtherPanel => {
                if let Some(row) = &target.row {
                    cx.emit(PanelEvent::OpenInOtherPanel(target.dir.join(&row.name)));
                }
            }
            MenuAction::ToggleBookmark => {
                let path = match &target.row {
                    Some(row) => target.dir.join(&row.name),
                    None => target.dir.clone(),
                };
                cx.emit(PanelEvent::ToggleBookmarkPath(path));
            }
            MenuAction::OpenWith(app) => {
                if let Some(row) = &target.row {
                    let path = target.dir.join(&row.name);
                    self.run_desktop_action(
                        DesktopLaunch::With {
                            app: app.clone(),
                            path,
                        },
                        cx,
                    );
                }
            }
            MenuAction::Properties => {
                if position.is_some() {
                    self.focus_list(window, cx);
                    window.dispatch_action(Box::new(ShowInspector), cx);
                }
            }
            MenuAction::Copy => {
                if let Some(paths) = selection {
                    self.emit_file_command(FileCommand::Capture(ClipboardMode::Copy, paths), cx);
                }
            }
            MenuAction::Cut => {
                if let Some(paths) = selection {
                    self.emit_file_command(FileCommand::Capture(ClipboardMode::Cut, paths), cx);
                }
            }
            MenuAction::Paste => {
                self.emit_file_command(FileCommand::Paste(target.dir.clone()), cx);
            }
            MenuAction::Duplicate => {
                if let Some(paths) = selection {
                    self.emit_file_command(
                        FileCommand::Transfer(TransferKind::Duplicate, paths),
                        cx,
                    );
                }
            }
            MenuAction::CopyPath => {
                if target.row.is_some() {
                    if let Some(paths) = selection {
                        copy_paths(&paths, cx);
                    }
                } else {
                    copy_paths(std::slice::from_ref(&target.dir), cx);
                }
            }
            MenuAction::Rename => {
                if let Some(position) = position {
                    self.with_pane(cx, |pane, cx| pane.start_rename_at(position, window, cx));
                }
            }
            MenuAction::Trash => {
                if let Some(paths) = selection {
                    self.emit_file_command(FileCommand::Transfer(TransferKind::Trash, paths), cx);
                }
            }
            MenuAction::NewFile => self.new_file(&NewFile, window, cx),
            MenuAction::NewFolder => self.new_folder(&NewFolder, window, cx),
            MenuAction::OpenInTerminal => self.open_terminal_here(&OpenInTerminal, window, cx),
        }
    }

    pub(super) fn new_file(&mut self, _: &NewFile, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.active_pane();
        let dir = pane.read(cx).dir().to_path_buf();
        let filtered = !pane.read(cx).filter().is_empty();
        let task = pane.update(cx, |pane, cx| pane.create_file(window, cx));
        if filtered {
            self.sync_filter(window, cx);
        }
        self.focus_list(window, cx);
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                this.update(cx, |panel, cx| {
                    panel.show_action_error(
                        format!("Could not create a file in {}: {error}", dir.display()),
                        cx,
                    );
                })
                .ok();
            }
        })
        .detach();
    }

    pub(super) fn open_terminal_here(
        &mut self,
        _: &OpenInTerminal,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = self.active_pane().read(cx).dir().to_path_buf();
        self.run_desktop_action(DesktopLaunch::Terminal(dir), cx);
    }

    fn run_desktop_action(&self, launch: DesktopLaunch, cx: &mut Context<Self>) {
        let task = desktop_actions::launch(launch, cx);
        cx.spawn(async move |this, cx| {
            if let Err(error) = task.await {
                this.update(cx, |panel, cx| panel.show_action_error(error, cx))
                    .ok();
            }
        })
        .detach();
    }

    fn show_action_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.error = Some(message);
        cx.notify();
    }
}

fn menu_items(
    mut menu: PopupMenu,
    panel: &WeakEntity<Panel>,
    target: &Rc<Target>,
    apps: Vec<OpenWithApp>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let item = |label: &str, action, hint: Box<dyn Action>| {
        menu_item(label, action, panel, target).action(hint)
    };
    let single_folder = target.row.as_ref().is_some_and(RowTarget::is_single_folder);
    if target.row.is_some() {
        menu = menu.item(item("Open", MenuAction::Open, Box::new(OpenSelected)));
        if single_folder {
            menu = menu
                .item(menu_item(
                    "Open in new tab",
                    MenuAction::OpenInNewTab,
                    panel,
                    target,
                ))
                .item(menu_item(
                    "Open in other panel",
                    MenuAction::OpenInOtherPanel,
                    panel,
                    target,
                ));
        }
        if !apps.is_empty() {
            let panel = panel.clone();
            let target = target.clone();
            menu = menu.submenu("Open with", window, cx, move |submenu, _, _| {
                apps.iter().fold(submenu.scrollable(true), |submenu, app| {
                    submenu.item(menu_item(
                        app.name.as_str(),
                        MenuAction::OpenWith(app.clone()),
                        &panel,
                        &target,
                    ))
                })
            });
        }
        menu = menu
            .separator()
            .item(item("Cut", MenuAction::Cut, Box::new(CutSelection)))
            .item(item("Copy", MenuAction::Copy, Box::new(CopySelection)))
            .item(item("Paste", MenuAction::Paste, Box::new(PasteSelection)))
            .item(item(
                "Duplicate",
                MenuAction::Duplicate,
                Box::new(DuplicateSelection),
            ))
            .separator()
            .item(item("Copy path", MenuAction::CopyPath, Box::new(CopyPath)))
            .item(item("Rename", MenuAction::Rename, Box::new(Rename)))
            .item(item("Move to trash", MenuAction::Trash, Box::new(TrashSelected)).danger())
            .separator();
    }
    menu = menu
        .item(item("New file", MenuAction::NewFile, Box::new(NewFile)))
        .item(item(
            "New folder",
            MenuAction::NewFolder,
            Box::new(NewFolder),
        ))
        .separator();
    if target.row.is_some() {
        if single_folder {
            menu = menu.item(menu_item(
                "Toggle bookmark",
                MenuAction::ToggleBookmark,
                panel,
                target,
            ));
        }
        menu = menu.item(item(
            "Properties",
            MenuAction::Properties,
            Box::new(ShowInspector),
        ));
    } else {
        menu = menu
            .item(item("Paste", MenuAction::Paste, Box::new(PasteSelection)))
            .separator()
            .item(item(
                "Open in terminal",
                MenuAction::OpenInTerminal,
                Box::new(OpenInTerminal),
            ))
            .item(item("Copy path", MenuAction::CopyPath, Box::new(CopyPath)))
            .item(item(
                "Toggle bookmark",
                MenuAction::ToggleBookmark,
                Box::new(ToggleBookmark),
            ));
    }
    menu
}

fn menu_item(
    label: &str,
    action: MenuAction,
    panel: &WeakEntity<Panel>,
    target: &Rc<Target>,
) -> PopupMenuItem {
    let panel = panel.clone();
    let target = target.clone();
    PopupMenuItem::new(SharedString::from(label.to_owned())).on_click(move |_, window, cx| {
        panel
            .update(cx, |panel, cx| {
                panel.run_menu_action(&target, &action, window, cx)
            })
            .ok();
    })
}

pub(super) fn copy_paths(paths: &[PathBuf], cx: &mut App) {
    if !paths.is_empty() {
        let text = paths
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }
}
