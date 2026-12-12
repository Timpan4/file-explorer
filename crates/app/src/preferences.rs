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
    crate::thumbnails::DiskCache::configure(value.disk_thumbnails, cx);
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
    if !cx.has_global::<Settings>() {
        return;
    }
    let global = cx.global_mut::<Settings>();
    let shortcuts = global.value.shortcuts.clone();
    let was_caching = global.value.disk_thumbnails;
    let (git, media) = (global.value.git, global.value.media);
    edit(&mut global.value);
    let rebind = global.value.shortcuts != shortcuts;
    let caching = global.value.disk_thumbnails;
    let (git_changed, media_changed) = (git != global.value.git, media != global.value.media);
    if let Some(writer) = global.writer.clone() {
        let value = global.value.clone();
        writer.update(cx, |p, cx| p.write_preferences(value, cx));
    }
    if git_changed || media_changed {
        cx.defer(move |cx| crate::Workspace::update_enrichment(git_changed, media_changed, cx));
    }
    if caching != was_caching {
        crate::thumbnails::DiskCache::configure(caching, cx);
    }
    if rebind {
        crate::actions::rebind(cx);
    }
    cx.refresh_windows();
}
