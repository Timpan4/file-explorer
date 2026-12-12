mod items;
mod view;

use super::{Panel, PanelEvent};
use crate::actions::*;
use crate::desktop_actions::{self, DesktopLaunch};
use crate::file_grid::GridLayout;
use crate::file_list::ROW_HEIGHT;
use crate::file_ops::{ClipboardMode, FileCommand};
use crate::pane::Pane;
use file_explorer_core::{EntryKind, TransferKind, ViewMode, menu::PinnedActions};
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, EntityId, Focusable as _, IntoElement,
    ParentElement as _, Pixels, Point, Subscription, Window, anchored, deferred, point, px,
};
use items::{MenuAction, menu_items};
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;
use view::{MenuEvent, SearchMenu};

pub(super) struct ContextMenu {
    view: Entity<SearchMenu>,
    _subscription: Subscription,
}

impl ContextMenu {
    pub(super) fn render(&self) -> impl IntoElement {
        deferred(anchored().child(self.view.clone())).with_priority(gpui_kit::base::POPUP_PRIORITY)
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
    inside_archive: bool,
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
        let scroll = match self.view_mode {
            ViewMode::Details => pane.scroll.0.borrow().base_handle.clone(),
            ViewMode::Grid(_) => self.grid.scroll.0.borrow().base_handle.clone(),
        };
        let bounds = scroll.bounds();
        if bounds.size.height <= px(0.) {
            return None;
        }
        let Some(position) = position else {
            return Some(bounds.origin);
        };
        let (row, x, row_height) = match self.view_mode {
            ViewMode::Details => (position, bounds.left(), ROW_HEIGHT),
            ViewMode::Grid(density) => {
                // The laid-out frame, which may predate a density change, gives every
                // measure, so they agree with the tiles on screen.
                let layout = self
                    .grid
                    .layout()
                    .unwrap_or_else(|| GridLayout::fit(bounds.size.width, density));
                let cols = layout.cols.max(1);
                let x = bounds.left() + px(layout.tile_anchor_x(position % cols));
                (position / cols, x.min(bounds.right()), layout.row_height())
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
            inside_archive: pane.is_inside_archive(),
            row,
        });
        let focus = pane.focus.clone();
        let pins = self.menu_pins.clone();
        let label = if target.row.is_some() {
            "File actions"
        } else {
            "Folder actions"
        };
        let view = cx.new(|cx| {
            SearchMenu::new(
                at,
                label,
                focus,
                pins,
                menu_items(&target, Vec::new()),
                window,
                cx,
            )
        });
        let menu_target = target.clone();
        let subscription = cx.subscribe_in(
            &view,
            window,
            move |panel, view, event: &MenuEvent, window, cx| {
                if !panel
                    .context_menu
                    .as_ref()
                    .is_some_and(|menu| menu.view == *view)
                {
                    return;
                }
                panel.context_menu = None;
                cx.notify();
                match event {
                    MenuEvent::Close { refocus } => {
                        if *refocus {
                            panel.focus_list(window, cx);
                        }
                    }
                    MenuEvent::Run(action) => {
                        panel.focus_list(window, cx);
                        panel.run_menu_action(&menu_target, action, window, cx);
                    }
                }
            },
        );
        self.context_menu = Some(ContextMenu {
            view: view.clone(),
            _subscription: subscription,
        });
        view.focus_handle(cx).focus(window, cx);
        cx.notify();

        if !target.inside_archive
            && let Some(row) = &target.row
            && !row.kind.is_navigable()
        {
            let path = target.dir.join(&row.name);
            let task = desktop_actions::open_with_apps(path, cx);
            let view = view.downgrade();
            cx.spawn_in(window, async move |this, cx| {
                let handlers = task.await;
                let Some(view) = view.upgrade() else {
                    return;
                };
                match handlers {
                    Ok(apps) if !apps.is_empty() => {
                        view.update(cx, |menu, cx| {
                            menu.replace_items(menu_items(&target, apps), cx)
                        });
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

    pub(crate) fn attach_menu_pins(&mut self, pins: Entity<PinnedActions>) {
        self.menu_pins = pins;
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
            MenuAction::BatchRename => {
                if selection.is_some() {
                    self.focus_list(window, cx);
                    window.dispatch_action(Box::new(OpenBatchRename), cx);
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
            MenuAction::Compress | MenuAction::Extract => {
                if let Some(paths) = selection {
                    self.focus_list(window, cx);
                    if matches!(action, MenuAction::Compress) {
                        if !paths.is_empty() {
                            self.emit_file_command(FileCommand::Compress(paths), cx);
                        }
                    } else if let [path] = paths.as_slice() {
                        self.emit_file_command(FileCommand::Extract(path.clone()), cx);
                    } else {
                        self.show_action_error("Select one archive to extract".into(), cx);
                    }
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
        if self.refuse_archive_action("New file", cx) {
            return;
        }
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
        if self.refuse_archive_action("Open in terminal", cx) {
            return;
        }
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

    pub(crate) fn show_action_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.error = Some(message);
        cx.notify();
    }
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
