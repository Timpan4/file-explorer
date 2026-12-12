//! A tab owns its Pane. Move the entity intact, re-subscribing in the target
//! window, so history, selection and locks survive reordering and detaching.
use super::{Panel, PanelEvent, drag_drop::DragBadge};
use crate::{glass::Glass, pane::Pane};
use gpui_kit::*;
use std::path::PathBuf;
use std::rc::{Rc, Weak};

#[derive(Clone)]
pub(crate) struct TabDrag {
    panel: WeakEntity<Panel>,
    pane: EntityId,
    window: AnyWindowHandle,
}

impl TabDrag {
    pub(crate) fn active(panel: &Entity<Panel>, window: &Window, cx: &App) -> Self {
        Self {
            panel: panel.downgrade(),
            pane: panel.read(cx).active_pane().entity_id(),
            window: window.window_handle(),
        }
    }

    pub(crate) fn source(&self, cx: &App) -> Option<Entity<Pane>> {
        let source = self.panel.upgrade()?;
        let source = source.read(cx);
        let pane = source.tabs.get(source.tab_index(self.pane)?)?.pane.clone();
        if pane.read(cx).renaming().is_some() {
            return None;
        }
        Some(pane)
    }
}

/// GPUI transports only native file paths between Wayland windows. Retain the
/// tab identity *only* for the lifetime of the platform-owned drag preview.
struct PlatformTab(Weak<Transfer>);
impl Global for PlatformTab {}
struct Transfer {
    drag: TabDrag,
    path: PathBuf,
    #[cfg(target_os = "linux")]
    session: Rc<file_explorer_drag_icon::TabSession>,
}
struct Badge {
    _transfer: Rc<Transfer>,
    view: DragBadge,
}
impl Render for Badge {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.view.element(window, cx)
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn external(_: &ExternalPaths, _: &App) -> Option<TabDrag> {
    None
}

#[cfg(target_os = "linux")]
pub(super) fn external(paths: &ExternalPaths, cx: &App) -> Option<TabDrag> {
    let transfer = cx.try_global::<PlatformTab>()?.0.upgrade()?;
    if !transfer.session.entered() {
        return None;
    }
    if paths.paths().len() != 1 || paths.paths().first()? != &transfer.path {
        return None;
    }
    Some(transfer.drag.clone())
}

pub(super) fn bind(
    tab: Stateful<Div>,
    id: EntityId,
    window: &Window,
    cx: &Context<Panel>,
) -> Stateful<Div> {
    let drag = TabDrag {
        panel: cx.weak_entity(),
        pane: id,
        window: window.window_handle(),
    };
    let tab = tab
        .on_drag(drag, |drag, _, window, cx| {
            let path = drag
                .source(cx)
                .map(|p| p.read(cx).dir().to_owned())
                .unwrap_or_default();
            let transfer = Rc::new(Transfer {
                drag: drag.clone(),
                path,
                #[cfg(target_os = "linux")]
                session: file_explorer_drag_icon::TabSession::prepare(),
            });
            cx.set_global(PlatformTab(Rc::downgrade(&transfer)));
            let name = transfer
                .path
                .file_name()
                .unwrap_or(transfer.path.as_os_str())
                .to_string_lossy()
                .into_owned();
            cx.new(|cx| Badge {
                _transfer: transfer,
                view: DragBadge::new(name, window, cx),
            })
        })
        .external_drag_payload(|drag: &TabDrag, _, cx| {
            let pane = drag.source(cx)?;
            let state = pane.read(cx);
            if state.is_inside_archive() {
                return None;
            }
            Some(ExternalDragPayload::Files(FileDragPaths::new([(
                state.dir().to_owned(),
                true,
            )])))
        });
    target(tab, Some(id), cx)
}

pub(super) fn target<E: InteractiveElement>(
    element: E,
    before: Option<EntityId>,
    cx: &Context<Panel>,
) -> E {
    element
        .drag_over::<TabDrag>(|style, _, _, cx| style.bg(Glass::of(cx).selected))
        .on_drop::<TabDrag>(cx.listener(move |panel, drag, w, cx| {
            cx.stop_propagation();
            panel.receive_tab(drag, before, false, w, cx);
        }))
        .on_drop::<ExternalPaths>(cx.listener(move |panel, paths, w, cx| {
            if let Some(drag) = external(paths, cx) {
                cx.stop_propagation();
                panel.receive_tab(&drag, before, false, w, cx);
            }
        }))
}

impl Panel {
    pub(super) fn reorder(&mut self, delta: isize, w: &mut Window, cx: &mut Context<Self>) {
        let index = self
            .active
            .saturating_add_signed(delta)
            .min(self.tabs.len() - 1);
        let tab = self.tabs.remove(self.active);
        self.tabs.insert(index, tab);
        self.activate(index, w, cx);
    }

    pub(crate) fn receive_tab(
        &mut self,
        drag: &TabDrag,
        before: Option<EntityId>,
        replace: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let dest = before
            .and_then(|id| self.tab_index(id))
            .unwrap_or(self.tabs.len());
        if drag.panel.entity_id() == cx.entity_id() {
            let Some(from) = self.tab_index(drag.pane) else {
                return false;
            };
            if before == Some(drag.pane)
                || self.tabs[from].pane.read(cx).renaming().is_some()
                || self.active_pane().read(cx).renaming().is_some()
            {
                return false;
            }
            let tab = self.tabs.remove(from);
            let dest = dest - usize::from(from < dest);
            self.tabs.insert(dest, tab);
            self.activate(dest, w, cx);
            return true;
        }
        let Some(pane) = drag.source(cx) else {
            return false;
        };
        let Some(source) = drag.panel.upgrade() else {
            return false;
        };
        if drag.window == w.window_handle() {
            source.update(cx, |p, cx| p.transfer_out(drag.pane, w, cx));
        } else if drag
            .window
            .update(cx, |_, source_window, cx| {
                source.update(cx, |p, cx| p.transfer_out(drag.pane, source_window, cx));
            })
            .is_err()
        {
            return false;
        }
        if replace {
            self.tabs.clear();
        }
        let dest = dest.min(self.tabs.len());
        self.insert_pane(dest, pane, w, cx);
        self.activate(dest, w, cx);
        w.activate_window();
        true
    }

    fn transfer_out(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.tab_index(id) else {
            return;
        };
        self.tabs.remove(from);
        if self.tabs.is_empty() {
            let pane = cx.new(|cx| Pane::new_deferred(file_explorer_fs::home_dir(), cx));
            self.insert_pane(0, pane, window, cx);
            self.activate(0, window, cx);
            cx.emit(PanelEvent::Vacated);
        } else if self.active == from {
            self.activate(from.min(self.tabs.len() - 1), window, cx);
        } else {
            self.active -= usize::from(from < self.active);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Panel, TabDrag};
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn moving_before_a_tab_accounts_for_removing_the_source(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let (panel, cx) = cx.add_window_view(|w, cx| Panel::new(dir.path().into(), w, cx));
        cx.update(|w, cx| {
            panel.update(cx, |p, cx| {
                for _ in 0..2 {
                    p.open_tab(dir.path().into(), w, cx);
                }
                p.activate(0, w, cx);
            });
            let drag = TabDrag::active(&panel, w, cx);
            panel.update(cx, |p, cx| {
                let ids = |p: &Panel| p.panes().map(|pane| pane.entity_id()).collect::<Vec<_>>();
                let tabs = ids(p);
                p.receive_tab(&drag, Some(tabs[2]), false, w, cx);
                assert_eq!(ids(p), [tabs[1], tabs[0], tabs[2]]);
                p.receive_tab(&drag, Some(tabs[0]), false, w, cx);
                assert_eq!(p.active_tab_index(), 1);
                p.receive_tab(&drag, None, false, w, cx);
                assert_eq!(ids(p), [tabs[1], tabs[2], tabs[0]]);
                p.receive_tab(&drag, Some(tabs[1]), false, w, cx);
                assert_eq!(ids(p), tabs);
            });
        });
    }
}
