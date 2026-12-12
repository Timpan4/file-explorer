//! Opening, closing and routing the command palette, GoTo bar and folder search.

use super::Workspace;
use crate::goto::GoTo;
use crate::overlay::OverlayEvent;
use crate::palette::Palette;
use crate::search::{Search, SearchEvent};
use gpui_kit::{
    AnyView, App, AppContext as _, Context, Entity, EventEmitter, Render, Subscription, Window,
};
use std::path::PathBuf;

/// The open command palette, GoTo bar or search.
pub(super) struct Overlay {
    pub(super) view: AnyView,
    _subscriptions: Vec<Subscription>,
}

impl Overlay {
    pub(super) fn new(view: AnyView, subscriptions: Vec<Subscription>) -> Self {
        Self {
            view,
            _subscriptions: subscriptions,
        }
    }
}

impl Workspace {
    /// Whether the command palette, GoTo bar or search is open.
    pub fn overlay_open(&self) -> bool {
        self.overlay.is_some()
    }

    /// Raw paths of the open search's results, best first; `None` when the search
    /// is closed.
    pub fn search_results(&self, cx: &App) -> Option<Vec<PathBuf>> {
        let search = self
            .overlay
            .as_ref()?
            .view
            .clone()
            .downcast::<Search>()
            .ok()?;
        Some(search.read(cx).hit_paths())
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

    /// Opens a recursive search below the active tab's folder, or closes it if it
    /// is open.
    pub fn toggle_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_search_mode(None, window, cx);
    }

    pub(super) fn toggle_search_mode(
        &mut self,
        manager: Option<Entity<crate::search::IndexManager>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.active_pane(cx);
        let pane = pane.read(cx);
        if manager.is_none()
            && let Some(message) = pane.archive_action_error("Search", pane.dir())
        {
            self.active_panel()
                .update(cx, |panel, cx| panel.show_action_error(message, cx));
            return;
        }
        let root = pane.dir().to_path_buf();
        let can_index_here = pane.has_complete_listing() && !pane.is_inside_archive();
        let query = self
            .overlay
            .as_ref()
            .and_then(|overlay| overlay.view.clone().downcast::<Search>().ok())
            .and_then(|search| search.read(cx).query_for_switch(manager.is_some(), cx));
        if query.is_some() {
            self.overlay = None;
        }
        let opened = self.toggle_overlay(window, cx, move |window, cx| {
            let mut search = Search::build(
                root,
                file_explorer_fs::home_dir(),
                manager,
                query.unwrap_or_default(),
                window,
                cx,
            );
            search.can_index_here = can_index_here;
            search
        });
        if let Some(search) = opened {
            let subscription = cx.subscribe_in(&search, window, Self::on_search_event);
            if let Some(overlay) = &mut self.overlay {
                overlay._subscriptions.push(subscription);
            }
        }
    }

    /// Closes the open overlay. If it was not a `V`, opens a new `V` and returns it.
    fn toggle_overlay<V: Render + EventEmitter<OverlayEvent>>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(&mut Window, &mut Context<V>) -> V,
    ) -> Option<Entity<V>> {
        if self.batch_dialog_open() {
            return None;
        }
        let was_open = self
            .overlay
            .take()
            .is_some_and(|overlay| overlay.view.downcast::<V>().is_ok());
        let opened = if was_open {
            self.focus_list(window, cx);
            None
        } else {
            let view = cx.new(|cx| build(window, cx));
            let subscription = cx.subscribe_in(&view, window, Self::on_overlay_event);
            self.index_lookup = None;
            self.overlay = Some(Overlay::new(view.clone().into(), vec![subscription]));
            Some(view)
        };
        cx.notify();
        opened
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

    fn on_search_event(
        &mut self,
        _: &Entity<Search>,
        event: &SearchEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.overlay = None;
        let SearchEvent::Reveal { path, .. } = event;
        let path = path.clone();
        self.active_panel().update(cx, |panel, cx| {
            panel
                .active_pane()
                .update(cx, |pane, cx| pane.reveal_path(path, cx));
            // A reveal in the same folder clears the filter without a navigation,
            // so the filter input is synced here.
            panel.set_filter("", window, cx);
        });
        self.focus_list(window, cx);
        cx.notify();
    }
}
