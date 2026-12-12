use crate::persistence::Persistence;
use file_explorer_core::state::{FolderView, Preferences};
use gpui_kit::{App, Entity, Global};
use std::path::Path;

struct Settings {
    value: Preferences,
    writer: Option<Entity<Persistence>>,
}
impl Global for Settings {}

pub fn install(value: Preferences, writer: Option<Entity<Persistence>>, cx: &mut App) {
    if cx.has_global::<Settings>() {
        return;
    }
    let rebind = !value.shortcuts.is_empty();
    cx.set_global(Settings { value, writer });
    if rebind {
        crate::actions::rebind(cx);
    }
}

pub fn current(cx: &App) -> Option<&Preferences> {
    cx.try_global::<Settings>().map(|s| &s.value)
}

pub fn folder<'a>(path: &Path, cx: &'a App) -> Option<&'a FolderView> {
    current(cx)?.folder(path)
}

pub fn remember(view: FolderView, cx: &mut App) {
    if current(cx).is_some_and(|settings| {
        settings.remember_views && settings.folder(&view.path) != Some(&view)
    }) {
        change(cx, |prefs| prefs.remember(view));
    }
}

pub fn change(cx: &mut App, edit: impl FnOnce(&mut Preferences)) {
    let Some(mut settings) = cx.try_global::<Settings>().map(|s| s.value.clone()) else {
        return;
    };
    edit(&mut settings);
    let global = cx.global_mut::<Settings>();
    let rebind = global.value.shortcuts != settings.shortcuts;
    global.value = settings;
    if let Some(writer) = global.writer.clone() {
        let value = global.value.clone();
        writer.update(cx, |p, cx| p.write_preferences(value, cx));
    }
    if rebind {
        crate::actions::rebind(cx);
    }
    cx.refresh_windows();
}
