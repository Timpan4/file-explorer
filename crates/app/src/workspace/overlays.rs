//! Opening, closing and routing the command palette and GoTo bar.

use super::Workspace;
use crate::goto::GoTo;
use crate::overlay::OverlayEvent;
use crate::palette::Palette;
use gpui_kit::{
    AnyView, AppContext as _, Context, Entity, EventEmitter, Render, Subscription, Window,
};

/// The open command palette or GoTo bar.
pub(super) struct Overlay {
    pub(super) view: AnyView,
    _subscription: Subscription,
}

impl Workspace {
    /// Whether the command palette or GoTo bar is open.
    pub fn overlay_open(&self) -> bool {
        self.overlay.is_some()
    }

    /// Opens the command palette with `query` typed, or closes it if it is open.
    pub fn toggle_palette(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let query = query.to_string();
        self.toggle_overlay(window, cx, move |window, cx| {
            Palette::new(&query, window, cx)
        });
    }

    /// Opens the GoTo bar with `query` typed, or closes it if it is open.
    pub fn toggle_goto(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.active_pane(cx).read(cx).dir().to_path_buf();
        let recent = self
            .recent
            .paths()
            .iter()
            .filter(|path| **path != current)
            .cloned()
            .collect();
        let query = query.to_string();
        self.toggle_overlay(window, cx, move |window, cx| {
            GoTo::new(recent, file_explorer_fs::home_dir(), &query, window, cx)
        });
    }

    fn toggle_overlay<V: Render + EventEmitter<OverlayEvent>>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V,
    ) {
        let was_open = self
            .overlay
            .take()
            .is_some_and(|overlay| overlay.view.downcast::<V>().is_ok());
        if was_open {
            self.focus_list(window, cx);
        } else {
            let view = cx.new(|cx| build(window, cx));
            let subscription = cx.subscribe_in(&view, window, Self::on_overlay_event);
            self.overlay = Some(Overlay {
                view: view.into(),
                _subscription: subscription,
            });
        }
        cx.notify();
    }

    fn on_overlay_event<V>(
        &mut self,
        _: &Entity<V>,
        event: &OverlayEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlay = None;
        match event {
            OverlayEvent::Dismiss { refocus } => {
                if *refocus {
                    self.focus_list(window, cx);
                }
            }
            OverlayEvent::Run(action) => {
                // Dispatch is deferred and starts from the focused element, so the
                // list must hold focus first for file list commands to reach it.
                self.focus_list(window, cx);
                window.dispatch_action(action.boxed_clone(), cx);
            }
            OverlayEvent::Navigate(path) => {
                let path = path.clone();
                self.active_panel()
                    .update(cx, |panel, cx| panel.navigate(path, window, cx));
                self.focus_list(window, cx);
            }
        }
        cx.notify();
    }
}
