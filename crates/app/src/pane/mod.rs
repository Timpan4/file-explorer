//! One tab's folder view: what is listed, how it is projected, what is selected, and
//! the background load that keeps it current.

use crate::desktop_actions::{self, DesktopLaunch};
use file_explorer_core::{Entry, EntryKind, History, Selection, SortField, SortSpec, View};
use file_explorer_fs::archive::{could_be_archive, is_archive_name};
use futures::lock::Mutex;
use gpui_kit::{
    AnyWindowHandle, Context, EventEmitter, FocusHandle, ScrollStrategy, Task, TaskExt as _,
    UniformListScrollHandle,
};
use load::Watch;
use rename::Rename;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

pub enum PaneEvent {
    /// The pane's folder changed; the address bar follows it.
    Navigated,
    /// A filesystem action failed; the workspace shows the message.
    Failed(String),
}

#[derive(Debug, Clone)]
pub enum LoadState {
    Loading { since: Instant },
    Ready { took: Duration },
    Failed(String),
}

/// The entries of `dir` as last read. Kept visible while a refresh of the same
/// folder runs, then swapped in one step.
struct Listing {
    dir: PathBuf,
    entries: Arc<[Entry]>,
    archive: Option<PathBuf>,
    /// False until the first listing classifies this location, even if it is empty.
    resolved: bool,
}

mod create_file;
mod file_ops;
mod folder_sizes;
mod load;
mod rename;
pub(crate) use rename::BatchSelection;
mod reveal;

pub struct Pane {
    history: History,
    listing: Listing,
    /// Visible rows: indices into `listing.entries` in display order.
    rows: Vec<u32>,
    /// Filter, sort, and hidden-file setting that decide `rows`.
    view: View,
    selection: Selection,
    load: LoadState,
    /// Bumped per load; results from an older load are dropped.
    generation: u64,
    /// Also invalidates projections when the view changes within one load.
    reproject_generation: u64,
    metadata_revision: u64,
    reproject_task: Option<Task<()>>,
    reproject_worker: Arc<Mutex<()>>,
    /// Bumped on every observable change; see `revision`.
    revision: u64,
    cancel: Arc<AtomicBool>,
    size_pass: Option<folder_sizes::SizePass>,
    /// Name to select once the next listing arrives (the folder we came up from, a
    /// newly created entry).
    select_after_load: Option<OsString>,
    batch_selection: Option<rename::BatchSelection>,
    selection_revision: u64,
    batch_selection_revision: u64,
    /// Folder and file totals, recomputed with the rows.
    counts: Counts,
    /// A load (listing or metadata pass) is running.
    in_flight: bool,
    /// The folder changed on disk while a load was running; refresh once it ends.
    refresh_pending: bool,
    /// Live updates for `listing.dir`. `None` when the folder cannot be watched;
    /// manual refresh still works.
    watcher: Option<Watch>,
    /// Entry to start renaming once the next listing arrives.
    rename_after_load: Option<(OsString, AnyWindowHandle)>,
    rename: Option<Rename>,
    /// A locked tab ignores every close request until it is unlocked.
    locked: bool,
    _load_task: Option<Task<()>>,
    pub scroll: UniformListScrollHandle,
    pub focus: FocusHandle,
}

/// Status bar numbers for the current listing.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub folders: usize,
    pub files: usize,
    pub visible_folders: usize,
    pub visible_files: usize,
    pub selected: usize,
}

/// Whether panes watch their folder for changes. Absent means on. Deterministic
/// tests turn it off, because watcher threads wake tasks outside the test scheduler.
pub struct LiveRefresh(pub bool);

impl gpui_kit::Global for LiveRefresh {}

/// Overrides the number of entries at which projection moves off the UI thread.
/// Tests can exercise the background path with small folders.
pub struct ReprojectThreshold(pub usize);

impl gpui_kit::Global for ReprojectThreshold {}

impl EventEmitter<PaneEvent> for Pane {}

impl Drop for Pane {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Pane {
    pub fn new(dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut pane = Self::new_deferred(dir, cx);
        pane.ensure_loaded(cx);
        pane
    }

    pub(crate) fn new_deferred(dir: PathBuf, cx: &mut Context<Self>) -> Self {
        Self {
            history: History::new(dir.clone()),
            listing: Listing {
                dir,
                entries: Arc::default(),
                archive: None,
                resolved: false,
            },
            rows: Vec::new(),
            view: View::default(),
            selection: Selection::default(),
            load: LoadState::Loading {
                since: Instant::now(),
            },
            generation: 0,
            reproject_generation: 0,
            metadata_revision: 0,
            reproject_task: None,
            reproject_worker: Arc::default(),
            revision: 0,
            cancel: Arc::default(),
            size_pass: None,
            select_after_load: None,
            batch_selection: None,
            selection_revision: 0,
            batch_selection_revision: 0,
            counts: Counts::default(),
            in_flight: false,
            refresh_pending: false,
            watcher: None,
            rename_after_load: None,
            rename: None,
            locked: false,
            _load_task: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    pub fn dir(&self) -> &Path {
        self.history.current()
    }

    pub fn title(&self) -> String {
        let dir = self.dir();
        dir.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| dir.display().to_string())
    }

    pub fn entries(&self) -> &[Entry] {
        &self.listing.entries
    }

    pub fn rows(&self) -> &[u32] {
        &self.rows
    }

    pub fn selection(&self) -> &Selection {
        &self.selection
    }

    pub(crate) fn selection_revision(&self) -> u64 {
        self.selection_revision
    }

    pub(crate) fn refresh_batch_selection_at_revision(
        &mut self,
        selection: BatchSelection,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        self.batch_selection_revision = revision;
        self.refresh_batch_selection(selection, cx);
    }

    pub fn counts(&self) -> Counts {
        Counts {
            selected: self.selection.len(),
            ..self.counts
        }
    }

    pub fn sort(&self) -> SortSpec {
        self.view.sort
    }

    pub fn load_state(&self) -> &LoadState {
        &self.load
    }

    /// A listing or its metadata pass is still running.
    pub fn is_loading(&self) -> bool {
        self.in_flight
    }

    pub fn show_hidden(&self) -> bool {
        self.view.show_hidden
    }

    pub fn can_go_back(&self) -> bool {
        self.history.can_go_back()
    }

    pub fn can_go_forward(&self) -> bool {
        self.history.can_go_forward()
    }

    pub fn history(&self) -> &History {
        &self.history
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    pub fn toggle_lock(&mut self, cx: &mut Context<Self>) {
        self.locked = !self.locked;
        self.changed(cx);
    }

    /// True when the visible list belongs to a folder other than the current one,
    /// which happens while the first load of a newly visited folder runs.
    pub fn is_showing_previous_folder(&self) -> bool {
        self.listing.dir != self.dir()
    }

    pub(crate) fn is_inside_archive(&self) -> bool {
        if self.is_showing_previous_folder() || !self.listing.resolved {
            could_be_archive(self.dir())
        } else {
            self.listing.archive.is_some()
        }
    }

    pub(crate) fn listing_is_archive(&self) -> bool {
        self.listing.archive.is_some()
    }

    pub(crate) fn archive_contains(&self, path: &Path) -> bool {
        self.listing
            .archive
            .as_ref()
            .is_some_and(|root| path.starts_with(root))
            || path.starts_with(self.dir()) && self.is_inside_archive()
    }

    pub(crate) fn archive_action_error(&self, action: &str, path: &Path) -> Option<String> {
        self.archive_contains(path)
            .then(|| archive_action_error(action, path))
    }

    pub fn entry_path(&self, entry: u32) -> PathBuf {
        self.listing
            .dir
            .join(&self.listing.entries[entry as usize].raw_name)
    }

    /// Empty while the rows on screen belong to the folder just left, so commands
    /// never act on entries of a folder the address bar no longer shows.
    pub fn selected_paths(&self) -> Vec<PathBuf> {
        if self.is_showing_previous_folder() {
            return Vec::new();
        }
        self.selection
            .selected_in(&self.rows)
            .into_iter()
            .map(|entry| self.entry_path(entry))
            .collect()
    }

    /// The single entry an inspector shows: the cursor row while it is visible.
    pub fn active_target_path(&self) -> Option<PathBuf> {
        let position = self.selection.cursor_position(&self.rows)?;
        Some(self.entry_path(self.rows[position]))
    }

    pub(crate) fn active_archive_entry(&self) -> Option<&Entry> {
        self.listing.archive.as_ref()?;
        let position = self.selection.cursor_position(&self.rows)?;
        Some(&self.listing.entries[self.rows[position] as usize])
    }

    /// Increases whenever anything this pane renders changes: listing, metadata,
    /// rows, selection, load state, or the rename editor. Observers compare it to skip
    /// work when nothing moved. Folder size results only notify.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Records an observable change and re-renders. Every state change that views
    /// can see goes through here, so `revision` stays exact.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.revision += 1;
        cx.notify();
    }

    // Navigation

    pub fn navigate(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.history.visit(dir);
        self.after_navigation(cx);
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        self.jump_history_back(1, cx);
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        self.jump_history_forward(1, cx);
    }

    /// Goes back `steps` folders in one navigation. Out-of-range steps do nothing.
    pub fn jump_history_back(&mut self, steps: usize, cx: &mut Context<Self>) {
        if self.history.jump_back(steps).is_some() {
            self.after_navigation(cx);
        }
    }

    /// Goes forward `steps` folders in one navigation. Out-of-range steps do nothing.
    pub fn jump_history_forward(&mut self, steps: usize, cx: &mut Context<Self>) {
        if self.history.jump_forward(steps).is_some() {
            self.after_navigation(cx);
        }
    }

    pub fn go_up(&mut self, cx: &mut Context<Self>) {
        let current = self.dir().to_path_buf();
        let Some(parent) = current.parent() else {
            return;
        };
        let child = current.file_name().map(OsStr::to_os_string);
        self.history.visit(parent.to_path_buf());
        self.after_navigation(cx);
        self.select_after_load = child;
    }

    fn after_navigation(&mut self, cx: &mut Context<Self>) {
        self.selection_revision += 1;
        self.cancel_folder_sizes();
        self.leave_rename(cx);
        self.view.filter.clear();
        self.select_after_load = None;
        self.batch_selection = None;
        self.rename_after_load = None;
        self.load(cx);
        cx.emit(PaneEvent::Navigated);
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load(cx);
    }

    /// Opens the entry at display position `position`: folders navigate, files go
    /// to the system default application. Rows of the folder just left do not open.
    pub fn open_row(&mut self, position: usize, cx: &mut Context<Self>) {
        if self.is_showing_previous_folder() {
            return;
        }
        let Some(&entry) = self.rows.get(position) else {
            return;
        };
        let path = self.entry_path(entry);
        let entry = &self.listing.entries[entry as usize];
        let archive_file = self.listing.archive.is_none()
            && matches!(entry.kind, EntryKind::File | EntryKind::Symlink)
            && is_archive_name(&entry.raw_name);
        if entry.kind.is_navigable() || archive_file {
            self.navigate(path, cx);
        } else if self.listing.archive.is_some() {
            cx.emit(PaneEvent::Failed(format!(
                "Opening files inside an archive is not supported yet: {}",
                path.display()
            )));
        } else {
            desktop_actions::launch(DesktopLaunch::Default(path), cx).detach_and_log_err(cx);
        }
    }

    /// The second press of a double click on the row rendered for `path`. Opens it
    /// only when the first press left the cursor on that same entry, so a listing
    /// that changed between the presses cannot open a different one. Otherwise the
    /// press selects like a single click, since its mouse-down did not. A row drawn
    /// for an entry no longer at `position` does nothing.
    pub fn open_double_clicked(
        &mut self,
        position: usize,
        path: &Path,
        control: bool,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(&entry) = self.rows.get(position) else {
            return;
        };
        if self.entry_path(entry) != path {
            return;
        }
        if self.selection.cursor() == Some(entry) {
            self.open_row(position, cx);
        } else {
            self.click_row(position, control, shift, cx);
        }
    }

    pub fn open_cursor(&mut self, cx: &mut Context<Self>) {
        if let Some(position) = self.selection.cursor_position(&self.rows) {
            self.open_row(position, cx);
        }
    }

    // Projection

    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        if self.view.filter == filter {
            return;
        }
        self.view.filter = filter.to_string();
        self.selection_revision += 1;
        self.request_reprojection(true, cx);
        self.changed(cx);
    }

    pub fn filter(&self) -> &str {
        &self.view.filter
    }

    pub fn sort_by(&mut self, field: SortField, cx: &mut Context<Self>) {
        self.view.sort = self.view.sort.clicked(field);
        self.request_reprojection(true, cx);
        self.changed(cx);
    }

    pub fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.view.show_hidden = !self.view.show_hidden;
        self.selection_revision += 1;
        self.request_reprojection(false, cx);
        self.changed(cx);
    }

    // Selection

    fn update_selection<R>(&mut self, update: impl FnOnce(&mut Self) -> R) -> R {
        let previous = self.selection.clone();
        let result = update(self);
        if self.selection != previous {
            self.selection_revision += 1;
        }
        result
    }

    pub fn move_cursor(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        if self
            .update_selection(|pane| pane.selection.move_by(&pane.rows, delta, extend))
            .is_some()
        {
            self.scroll_to_cursor();
            self.changed(cx);
        }
    }

    pub fn move_cursor_to(&mut self, position: usize, extend: bool, cx: &mut Context<Self>) {
        if self
            .update_selection(|pane| pane.selection.move_to(&pane.rows, position, extend))
            .is_some()
        {
            self.scroll_to_cursor();
            self.changed(cx);
        }
    }

    /// Right-click keeps an existing selection that contains the row, so the menu
    /// acts on all of it; otherwise the row becomes the selection. A row selected
    /// alone also takes the cursor, which is what Properties shows.
    pub fn select_for_context_menu(&mut self, position: usize, cx: &mut Context<Self>) {
        let Some(&entry) = self.rows.get(position) else {
            return;
        };
        let sole_without_cursor =
            self.selection.len() == 1 && self.selection.cursor() != Some(entry);
        if !self.selection.is_selected(entry) || sole_without_cursor {
            self.update_selection(|pane| pane.selection.select_only(entry));
            self.changed(cx);
        }
    }

    pub fn click_row(
        &mut self,
        position: usize,
        toggle: bool,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        self.update_selection(|pane| pane.selection.click(&pane.rows, position, toggle, extend));
        self.changed(cx);
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.update_selection(|pane| pane.selection.select_all(&pane.rows));
        self.changed(cx);
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selection_revision += 1;
        if self.selection != Selection::default() {
            self.selection.clear();
            self.changed(cx);
        }
    }

    /// Rows the viewport shows, for page up/down. Falls back to one row before the
    /// first layout.
    pub fn page_rows(&self, row_height: f32) -> usize {
        let viewport = self.scroll.0.borrow().base_handle.bounds().size.height;
        ((f32::from(viewport) / row_height).floor() as usize).max(1)
    }

    fn scroll_to_cursor(&mut self) {
        if let Some(position) = self.selection.cursor_position(&self.rows) {
            self.scroll
                .scroll_to_item(position, ScrollStrategy::Nearest);
        }
    }

    pub(crate) fn is_deferred(&self) -> bool {
        self.generation == 0
    }

    pub(crate) fn ensure_loaded(&mut self, cx: &mut Context<Self>) {
        if self.is_deferred() {
            self.load(cx);
        }
    }
}

pub(crate) fn archive_action_error(action: &str, path: &Path) -> String {
    format!(
        "{action} is not available inside an archive: {}",
        path.display()
    )
}
