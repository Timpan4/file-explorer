//! One tab's folder view: what is listed, how it is projected, what is selected, and
//! the background load that keeps it current.

use file_explorer_core::{Entry, History, Selection, SortField, SortSpec, View};
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    ScrollStrategy, Subscription, Task, UniformListScrollHandle, Window,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    entries: Arc<Vec<Entry>>,
}

/// An inline rename in progress. Keyed by entry name, not row, so a refresh that
/// reorders rows keeps the editor on the same entry.
struct Rename {
    /// Folder the entry lives in. Commits use it, not the pane's current folder,
    /// because a blur can arrive after the pane navigated away.
    dir: PathBuf,
    name: String,
    input: Entity<InputState>,
    window: AnyWindowHandle,
    /// The filesystem rename is running. Enter is followed by the blur its own
    /// focus change causes; that blur must not start a second rename.
    committing: bool,
    _subscription: Subscription,
}

/// One filesystem rename started from the editor `input`.
struct RenameRequest {
    dir: PathBuf,
    old_name: String,
    new_name: String,
    input: Entity<InputState>,
}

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
    cancel: Arc<AtomicBool>,
    /// Name to select once the next listing arrives (the folder we came up from, a
    /// newly created folder).
    select_after_load: Option<String>,
    /// Folder and file totals, recomputed with the rows.
    counts: Counts,
    /// A load (listing or metadata pass) is running.
    in_flight: bool,
    /// The folder changed on disk while a load was running; refresh once it ends.
    refresh_pending: bool,
    /// Live updates for `listing.dir`. `None` when the folder cannot be watched;
    /// manual refresh still works.
    watcher: Option<Watch>,
    /// Entry to start renaming once the next listing arrives (a newly created folder).
    rename_after_load: Option<(String, AnyWindowHandle)>,
    rename: Option<Rename>,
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

struct Watch {
    dir: PathBuf,
    /// Owns the `DirWatcher` once registered; dropping it stops watching.
    _task: Task<()>,
}

impl EventEmitter<PaneEvent> for Pane {}

impl Pane {
    pub fn new(dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut pane = Self {
            history: History::new(dir.clone()),
            listing: Listing {
                dir,
                entries: Arc::default(),
            },
            rows: Vec::new(),
            view: View::default(),
            selection: Selection::default(),
            load: LoadState::Loading {
                since: Instant::now(),
            },
            generation: 0,
            cancel: Arc::default(),
            select_after_load: None,
            counts: Counts::default(),
            in_flight: false,
            refresh_pending: false,
            watcher: None,
            rename_after_load: None,
            rename: None,
            _load_task: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
        };
        pane.load(cx);
        pane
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

    pub fn show_hidden(&self) -> bool {
        self.view.show_hidden
    }

    pub fn can_go_back(&self) -> bool {
        self.history.can_go_back()
    }

    pub fn can_go_forward(&self) -> bool {
        self.history.can_go_forward()
    }

    /// True when the visible list belongs to a folder other than the current one,
    /// which happens while the first load of a newly visited folder runs.
    pub fn is_showing_previous_folder(&self) -> bool {
        self.listing.dir != self.dir()
    }

    pub fn entry_path(&self, entry: u32) -> PathBuf {
        self.listing
            .dir
            .join(&self.listing.entries[entry as usize].name)
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.selection
            .selected_in(&self.rows)
            .into_iter()
            .map(|entry| self.entry_path(entry))
            .collect()
    }

    // Navigation

    pub fn navigate(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        self.history.visit(dir);
        self.after_navigation(cx);
    }

    pub fn go_back(&mut self, cx: &mut Context<Self>) {
        if self.history.back().is_some() {
            self.after_navigation(cx);
        }
    }

    pub fn go_forward(&mut self, cx: &mut Context<Self>) {
        if self.history.forward().is_some() {
            self.after_navigation(cx);
        }
    }

    pub fn go_up(&mut self, cx: &mut Context<Self>) {
        let current = self.dir().to_path_buf();
        let Some(parent) = current.parent() else {
            return;
        };
        let child = current
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        self.history.visit(parent.to_path_buf());
        self.after_navigation(cx);
        self.select_after_load = child;
    }

    fn after_navigation(&mut self, cx: &mut Context<Self>) {
        self.leave_rename(cx);
        self.view.filter.clear();
        self.select_after_load = None;
        self.rename_after_load = None;
        self.load(cx);
        cx.emit(PaneEvent::Navigated);
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.load(cx);
    }

    /// Opens the entry at display position `position`: folders navigate, files go
    /// to the system default application.
    pub fn open_row(&mut self, position: usize, cx: &mut Context<Self>) {
        let Some(&entry) = self.rows.get(position) else {
            return;
        };
        let path = self.entry_path(entry);
        if self.listing.entries[entry as usize].kind.is_navigable() {
            self.navigate(path, cx);
        } else {
            cx.open_with_system(&path);
        }
    }

    pub fn open_cursor(&mut self, cx: &mut Context<Self>) {
        if let Some(position) = self.selection.cursor_position(&self.rows) {
            self.open_row(position, cx);
        }
    }

    // Loading

    /// Reads the current folder in two passes: names first so rows paint
    /// immediately, then sizes and dates.
    fn load(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.generation += 1;
        self.load = LoadState::Loading {
            since: Instant::now(),
        };

        let generation = self.generation;
        let cancel = self.cancel.clone();
        let dir = self.dir().to_path_buf();
        let previous = (self.listing.dir == dir).then(|| self.listing.entries.clone());
        let view = self.view.clone();
        self.in_flight = true;
        self.refresh_pending = false;
        cx.notify();

        // Sorting a large folder takes tens of milliseconds, so rows are projected
        // here with the listing and with the metadata, never on the UI thread.
        self._load_task = Some(cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let listing = {
                let (dir, cancel) = (dir.clone(), cancel.clone());
                cx.background_spawn(async move {
                    let mut entries = fs::list_directory(&dir, &cancel)?;
                    if let Some(previous) = previous {
                        Entry::carry_metadata(&previous, &mut entries);
                    }
                    let rows = view.project(&entries);
                    Ok::<_, FsError>((entries, (view, rows)))
                })
                .await
            };
            let (entries, projected) = match listing {
                Ok((entries, projected)) => (Arc::new(entries), projected),
                Err(FsError::Cancelled) => return,
                Err(error) => {
                    this.update(cx, |pane, cx| pane.fail_load(generation, &error, cx))
                        .ok();
                    return;
                }
            };
            let applied = this.update(cx, |pane, cx| {
                pane.apply_listing(
                    generation,
                    dir.clone(),
                    entries.clone(),
                    projected,
                    started,
                    cx,
                )
            });
            if !matches!(applied, Ok(true)) {
                return;
            }
            let pending_rename = this
                .update(cx, |pane, _| pane.rename_after_load.take())
                .ok()
                .flatten();
            if let Some((name, window)) = pending_rename {
                window
                    .update(cx, |_, window, cx| {
                        this.update(cx, |pane, cx| pane.begin_rename(name, window, cx))
                    })
                    .ok();
            }
            let Ok(view) = this.update(cx, |pane, _| pane.view.clone()) else {
                return;
            };
            let enriched = cx
                .background_spawn(async move {
                    let metadata = fs::read_metadata(&dir, &entries, &cancel)?;
                    let mut entries = Vec::clone(&entries);
                    for (entry, metadata) in entries.iter_mut().zip(metadata) {
                        entry.metadata = metadata;
                    }
                    let projected = view.orders_by_metadata().then(|| {
                        let rows = view.project(&entries);
                        (view, rows)
                    });
                    Ok::<_, FsError>((Arc::new(entries), projected))
                })
                .await;
            if let Ok((entries, projected)) = enriched {
                this.update(cx, |pane, cx| {
                    pane.apply_metadata(generation, entries, projected, cx)
                })
                .ok();
            }
        }));
    }

    fn apply_listing(
        &mut self,
        generation: u64,
        dir: PathBuf,
        entries: Arc<Vec<Entry>>,
        projected: (View, Vec<u32>),
        started: Instant,
        cx: &mut Context<Self>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let same_folder = self.listing.dir == dir;
        self.selection = if same_folder {
            self.selection.remap(&self.listing.entries, &entries)
        } else {
            Selection::default()
        };
        if !same_folder || self.watcher.is_none() {
            self.watch(&dir, cx);
        }
        self.listing = Listing { dir, entries };
        let selected_by_name = self
            .select_after_load
            .take()
            .is_some_and(|name| self.selection.select_name(&self.listing.entries, &name));
        if let Some(rename) = &self.rename
            && !rename.committing
            && !self.listing.entries.iter().any(|e| e.name == rename.name)
        {
            // The entry vanished underneath the editor.
            self.abandon_rename(cx);
        }
        self.apply_rows(projected);
        if !same_folder {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        // A background refresh must not yank the view back to the cursor.
        if !same_folder || selected_by_name {
            self.scroll_to_cursor();
        }
        self.load = LoadState::Ready {
            took: started.elapsed(),
        };
        cx.notify();
        true
    }

    fn apply_metadata(
        &mut self,
        generation: u64,
        entries: Arc<Vec<Entry>>,
        projected: Option<(View, Vec<u32>)>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        // Same entries in the same order, now with metadata, so selection indices hold.
        self.listing.entries = entries;
        match projected {
            Some(projected) => self.apply_rows(projected),
            // The sort changed to size or date while metadata loaded.
            None if self.view.orders_by_metadata() => self.reproject(),
            None => {}
        }
        self.finish_load(cx);
    }

    fn finish_load(&mut self, cx: &mut Context<Self>) {
        self.in_flight = false;
        if self.refresh_pending {
            self.load(cx);
        } else {
            cx.notify();
        }
    }

    /// Replaces the watcher with one for `dir`. Change signals coalesce: the watcher
    /// thread sends one wake-up and stays quiet until this side re-arms it, so an
    /// event storm (an archive extracting) costs one refresh per completed load.
    ///
    /// Registering the watch blocks for longer in larger folders, so it runs on the
    /// background executor; the watcher then lives in this task.
    fn watch(&mut self, dir: &Path, cx: &mut Context<Self>) {
        self.watcher = None;
        if cx.try_global::<LiveRefresh>().is_some_and(|live| !live.0) {
            return;
        }
        let (sender, mut receiver) = futures::channel::mpsc::unbounded::<()>();
        let armed = Arc::new(AtomicBool::new(true));
        let on_change = {
            let armed = armed.clone();
            move || {
                if armed.swap(false, Ordering::AcqRel) {
                    sender.unbounded_send(()).ok();
                }
            }
        };
        let watched = dir.to_path_buf();
        let task = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let watcher = cx
                .background_spawn(async move { fs::watch_directory(&watched, on_change) })
                .await;
            let Ok(_watcher) = watcher else {
                // Unwatched; the next refresh of this folder tries again.
                this.update(cx, |pane, _| pane.watcher = None).ok();
                return;
            };
            while receiver.next().await.is_some() {
                armed.store(true, Ordering::Release);
                let alive = this.update(cx, |pane, cx| pane.on_disk_change(cx));
                if alive.is_err() {
                    break;
                }
            }
        });
        self.watcher = Some(Watch {
            dir: dir.to_path_buf(),
            _task: task,
        });
    }

    fn on_disk_change(&mut self, cx: &mut Context<Self>) {
        let watching_current = self
            .watcher
            .as_ref()
            .is_some_and(|watch| watch.dir == self.dir());
        if !watching_current {
            return;
        }
        if self.in_flight {
            self.refresh_pending = true;
        } else {
            self.load(cx);
        }
    }

    fn fail_load(&mut self, generation: u64, error: &FsError, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        let message = format!("Cannot open {}: {error}", self.dir().display());
        self.listing = Listing {
            dir: self.dir().to_path_buf(),
            entries: Arc::default(),
        };
        self.rows.clear();
        self.counts = Counts::default();
        self.selection.clear();
        self.watcher = None;
        self.load = LoadState::Failed(message);
        self.refresh_pending = false;
        self.finish_load(cx);
    }

    // Projection

    pub fn set_filter(&mut self, filter: &str, cx: &mut Context<Self>) {
        if self.view.filter == filter {
            return;
        }
        self.view.filter = filter.to_string();
        self.reproject();
        self.scroll_to_cursor();
        cx.notify();
    }

    pub fn filter(&self) -> &str {
        &self.view.filter
    }

    pub fn sort_by(&mut self, field: SortField, cx: &mut Context<Self>) {
        self.view.sort = self.view.sort.clicked(field);
        self.reproject();
        self.scroll_to_cursor();
        cx.notify();
    }

    pub fn toggle_hidden(&mut self, cx: &mut Context<Self>) {
        self.view.show_hidden = !self.view.show_hidden;
        self.reproject();
        cx.notify();
    }

    fn reproject(&mut self) {
        let rows = self.view.project(&self.listing.entries);
        self.set_rows(rows);
    }

    /// Takes rows a background task projected for `view`, or projects again here
    /// when the filter, sort, or hidden setting changed while that task ran.
    fn apply_rows(&mut self, (view, rows): (View, Vec<u32>)) {
        if view == self.view {
            self.set_rows(rows);
        } else {
            self.reproject();
        }
    }

    fn set_rows(&mut self, rows: Vec<u32>) {
        self.rows = rows;
        self.selection.retain_visible(&self.rows);

        let entries = &self.listing.entries;
        let folders = entries.iter().filter(|e| e.kind.is_navigable()).count();
        let visible_folders = self
            .rows
            .iter()
            .filter(|&&row| entries[row as usize].kind.is_navigable())
            .count();
        self.counts = Counts {
            folders,
            files: entries.len() - folders,
            visible_folders,
            visible_files: self.rows.len() - visible_folders,
            selected: 0,
        };
    }

    // Selection

    pub fn move_cursor(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        if self.selection.move_by(&self.rows, delta, extend).is_some() {
            self.scroll_to_cursor();
            cx.notify();
        }
    }

    pub fn move_cursor_to(&mut self, position: usize, extend: bool, cx: &mut Context<Self>) {
        if self
            .selection
            .move_to(&self.rows, position, extend)
            .is_some()
        {
            self.scroll_to_cursor();
            cx.notify();
        }
    }

    /// Right-click keeps an existing selection that contains the row, so the menu
    /// acts on all of it; otherwise the row becomes the selection.
    pub fn select_for_context_menu(&mut self, position: usize, cx: &mut Context<Self>) {
        let Some(&entry) = self.rows.get(position) else {
            return;
        };
        if !self.selection.is_selected(entry) {
            self.selection.select_only(entry);
            cx.notify();
        }
    }

    pub fn click_row(
        &mut self,
        position: usize,
        toggle: bool,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        self.selection.click(&self.rows, position, toggle, extend);
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selection.select_all(&self.rows);
        cx.notify();
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if !self.selection.is_empty() || self.selection.cursor().is_some() {
            self.selection.clear();
            cx.notify();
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

    // File operations

    /// Creates a folder in the current folder, selects it once listed, and starts
    /// renaming it.
    pub fn new_folder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<String, FsError>> {
        let dir = self.dir().to_path_buf();
        let window = window.window_handle();
        cx.spawn(async move |this, cx| {
            let name = {
                let dir = dir.clone();
                cx.background_spawn(async move { fs::create_folder(&dir) })
                    .await?
            };
            this.update(cx, |pane, cx| {
                if pane.dir() == dir {
                    pane.select_after_load = Some(name.clone());
                    pane.rename_after_load = Some((name.clone(), window));
                    pane.refresh(cx);
                }
            })
            .ok();
            Ok(name)
        })
    }

    // Inline rename

    /// The editor for entry `name`, when that entry is being renamed.
    pub fn rename_input(&self, name: &str) -> Option<&Entity<InputState>> {
        self.rename
            .as_ref()
            .filter(|rename| rename.name == name)
            .map(|rename| &rename.input)
    }

    /// Name of the entry being renamed.
    pub fn renaming(&self) -> Option<&str> {
        self.rename.as_ref().map(|rename| rename.name.as_str())
    }

    /// Starts renaming the cursor row, or refocuses its editor when it is already
    /// being renamed.
    pub fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(position) = self.selection.cursor_position(&self.rows) else {
            return;
        };
        let name = self.listing.entries[self.rows[position] as usize]
            .name
            .clone();
        self.begin_rename(name, window, cx);
    }

    fn begin_rename(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_showing_previous_folder() {
            return;
        }
        let Some(entry) = self.listing.entries.iter().find(|e| e.name == name) else {
            return;
        };
        let selection = entry.rename_selection();
        if let Some(rename) = &self.rename {
            if rename.name == name {
                let input = rename.input.clone();
                input.update(cx, |input, cx| input.focus(window, cx));
                return;
            }
            self.submit_rename(cx);
            self.rename = None;
        }
        self.scroll_to_cursor();

        let input = cx.new(|cx| InputState::new(window, cx));
        input.update(cx, |input, cx| {
            input.set_value(name.clone(), window, cx);
            input.focus(window, cx);
            input.set_selected_range(selection, cx);
        });
        let subscription =
            cx.subscribe_in(&input, window, |pane, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } | InputEvent::Blur => pane.commit_rename(window, cx),
                _ => {}
            });
        self.rename = Some(Rename {
            dir: self.listing.dir.clone(),
            name,
            input,
            window: window.window_handle(),
            committing: false,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Applies the typed name (Enter, or focus leaving the editor). Empty or
    /// unchanged names close the editor without touching the filesystem.
    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.submit_rename(cx) {
            self.cancel_rename(window, cx);
        }
    }

    /// Closes the editor without renaming. The list takes focus back if the
    /// editor had it.
    pub fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        if rename.input.read(cx).focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Starts the filesystem rename for the typed name. Returns false when there is
    /// nothing to apply.
    fn submit_rename(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(rename) = &mut self.rename else {
            return false;
        };
        if rename.committing {
            return true;
        }
        let typed = rename.input.read(cx).value();
        // Compare untrimmed first: an existing name with edge whitespace is unchanged
        // when left as is, though the filesystem layer would trim it.
        let new_name = typed.trim().to_string();
        if typed.as_ref() == rename.name || new_name.is_empty() || new_name == rename.name {
            return false;
        }
        rename.committing = true;
        let request = RenameRequest {
            dir: rename.dir.clone(),
            old_name: rename.name.clone(),
            new_name,
            input: rename.input.clone(),
        };
        let window = rename.window;
        cx.spawn(async move |this, cx| {
            let result = {
                let (dir, old_name, new_name) = (
                    request.dir.clone(),
                    request.old_name.clone(),
                    request.new_name.clone(),
                );
                cx.background_spawn(async move { fs::rename(&dir, &old_name, &new_name) })
                    .await
            };
            window
                .update(cx, |_, window, cx| {
                    this.update(cx, |pane, cx| {
                        pane.finish_rename(request, result, window, cx)
                    })
                })
                .ok();
        })
        .detach();
        true
    }

    fn finish_rename(
        &mut self,
        request: RenameRequest,
        result: Result<PathBuf, FsError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The editor may have been replaced or closed while the rename ran.
        let current = self
            .rename
            .as_ref()
            .is_some_and(|rename| rename.input == request.input);
        match result {
            Ok(target) => {
                if current {
                    self.cancel_rename(window, cx);
                }
                if self.dir() == request.dir {
                    // Follow the entry to its new name unless the user moved on, for
                    // example by clicking another row, which is what committed it.
                    let cursor_on_entry = self
                        .selection
                        .cursor()
                        .and_then(|entry| self.listing.entries.get(entry as usize))
                        .is_some_and(|entry| entry.name == request.old_name);
                    if cursor_on_entry {
                        self.select_after_load = target
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned());
                    }
                    self.refresh(cx);
                }
            }
            Err(error) => {
                cx.emit(PaneEvent::Failed(format!(
                    "Cannot rename {} to \"{}\": {error}",
                    request.dir.join(&request.old_name).display(),
                    request.new_name
                )));
                if let Some(rename) = self.rename.as_mut().filter(|_| current) {
                    rename.committing = false;
                    // Keep the typed text so it can be fixed. Take focus back only when
                    // it is still in this pane, not after a click into another control.
                    if self.focus.contains_focused(window, cx) {
                        let input = rename.input.clone();
                        input.update(cx, |input, cx| input.focus(window, cx));
                    }
                }
                cx.notify();
            }
        }
    }

    /// Applies a pending rename and closes the editor without a window, when the
    /// pane leaves the folder.
    fn leave_rename(&mut self, cx: &mut Context<Self>) {
        self.submit_rename(cx);
        self.abandon_rename(cx);
    }

    /// Drops the editor. Its input may hold focus and no longer renders, so the
    /// list takes focus back on the next turn, when the window can be borrowed.
    fn abandon_rename(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = self.rename.take() else {
            return;
        };
        let input_focus = rename.input.read(cx).focus_handle(cx).clone();
        let list_focus = self.focus.clone();
        let window = rename.window;
        cx.spawn(async move |_, cx| {
            window
                .update(cx, |_, window, cx| {
                    if input_focus.is_focused(window) {
                        window.focus(&list_focus, cx);
                    }
                })
                .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn trash_selected(&mut self, cx: &mut Context<Self>) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        // Keep the cursor near where the deleted rows were.
        let next = self
            .selection
            .cursor_position(&self.rows)
            .and_then(|position| {
                self.rows[position..]
                    .iter()
                    .find(|entry| !self.selection.is_selected(**entry))
            })
            .map(|&entry| self.listing.entries[entry as usize].name.clone());
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { fs::trash(&paths) }).await;
            this.update(cx, |pane, cx| {
                if let Err(error) = result {
                    cx.emit(PaneEvent::Failed(error.to_string()));
                }
                pane.select_after_load = next;
                pane.refresh(cx);
            })
            .ok();
        })
        .detach();
    }
}
