//! App startup and the background writers for ADR 0005.

use file_explorer_core::state::{Bookmark, Preferences, SessionSnapshot};
use file_explorer_fs::state_store::{
    Locations, load_bookmarks, load_preferences, load_windows, save_bookmarks, save_preferences,
    save_windows_if_enabled,
};
use file_explorer_fs::{FsError, WritePermit};
use futures::FutureExt as _;
use futures::future::Shared;
use gpui_kit::{App, AppContext as _, Context, Entity, Global, Task};
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// Match the input debounce in GPUI Kit's gpui-component 0.13.0 highlighter.
/// The quiet period before publishing a changed session.
pub const SESSION_SAVE_DELAY: Duration = Duration::from_millis(150);

/// The only opt-in to filesystem persistence.
pub struct AppLocations(pub Locations);

impl Global for AppLocations {}

/// The inputs and restored state for opening a workspace.
pub struct StartupState {
    pub(crate) locations: Option<Locations>,
    pub(crate) home: PathBuf,
    pub(crate) cli_dir: Option<PathBuf>,
    pub(crate) session: Option<SessionSnapshot>,
    pub(crate) additional: Vec<SessionSnapshot>,
    pub(crate) preferences: Preferences,
    pub(crate) bookmarks: Vec<Bookmark>,
    pub(crate) unavailable: HashSet<OsString>,
    pub(crate) warnings: Vec<String>,
}

impl StartupState {
    /// Seed the first pane only when there is no layout to preserve.
    pub fn start_in(&mut self, dir: Option<PathBuf>) {
        if self.session.is_none() {
            self.cli_dir = dir;
        }
    }

    pub(crate) fn at(home: PathBuf) -> Self {
        Self {
            locations: None,
            home,
            cli_dir: None,
            session: None,
            additional: Vec::new(),
            preferences: Preferences::default(),
            bookmarks: Vec::new(),
            unavailable: HashSet::new(),
            warnings: Vec::new(),
        }
    }

    /// Read only the stores here. Even one unavailable tab or bookmark could stall startup.
    pub fn load(home: PathBuf, cli_dir: Option<PathBuf>, cx: &App) -> Task<Self> {
        let mut startup = Self::at(home);
        startup.cli_dir = cli_dir;
        let Some(locations) = cx
            .try_global::<AppLocations>()
            .map(|global| global.0.clone())
        else {
            return Task::ready(startup);
        };
        cx.background_spawn(async move {
            let preferences = load_preferences(&locations);
            startup.preferences = preferences.value;
            startup.warnings.extend(preferences.warning);
            let bookmarks = load_bookmarks(&locations);
            let saved = if startup.preferences.restore_session {
                let windows = load_windows(&locations);
                startup.warnings.extend(windows.warning);
                windows.value
            } else {
                Vec::new()
            };
            startup.bookmarks = bookmarks.value;
            let mut windows = saved.into_iter();
            startup.session = windows.next();
            startup.additional = windows.collect();
            startup.warnings.extend(bookmarks.warning);
            startup.locations = Some(locations);
            startup
        })
    }
}

pub(crate) fn bookmark_available(path: &Path) -> bool {
    path.is_dir()
}

struct AppWriters(Entity<Persistence>);

impl Global for AppWriters {}

/// Shared only by the UI and its debounce timer. The worker always gets
/// an immutable owned copy, including the final scroll before window close.
pub(crate) type WindowSnapshot = std::rc::Rc<std::cell::RefCell<SessionSnapshot>>;

struct PendingSession {
    windows: Vec<WindowSnapshot>,
    due: Instant,
}

pub(crate) struct Persistence {
    locations: Locations,
    preferences: Writer<Preferences>,
    bookmarks: Writer<Vec<Bookmark>>,
    session: Writer<(Vec<SessionSnapshot>, WritePermit)>,
    session_permit: WritePermit,
    pending_session: Option<PendingSession>,
    debounce: Option<Task<()>>,
}

impl Persistence {
    pub(crate) fn attach(locations: Locations, cx: &mut App) -> Entity<Self> {
        if let Some(writers) = cx.try_global::<AppWriters>() {
            return writers.0.clone();
        }
        let writers = cx.new(|_| Self {
            locations,
            preferences: Writer::default(),
            bookmarks: Writer::default(),
            session: Writer::default(),
            session_permit: WritePermit::default(),
            pending_session: None,
            debounce: None,
        });
        cx.set_global(AppWriters(writers.clone()));
        cx.on_app_quit({
            let writers = writers.clone();
            move |cx| {
                let (bookmarks, session, preferences) = writers.update(cx, |this, cx| {
                    this.flush_session(cx);
                    (
                        finish_and_report(&this.bookmarks),
                        finish_and_report(&this.session),
                        finish_and_report(&this.preferences),
                    )
                });
                async move {
                    futures::join!(bookmarks, session, preferences);
                }
            }
        })
        .detach();
        writers
    }

    pub(crate) fn warnings(&self) -> impl Iterator<Item = String> + '_ {
        [
            self.bookmarks.warning(),
            self.session.warning(),
            self.preferences.warning(),
        ]
        .into_iter()
        .flatten()
    }

    pub(crate) fn pause_session(&mut self, cx: &mut Context<Self>) {
        let permit = std::mem::take(&mut self.session_permit);
        permit.stop();
        cx.background_spawn(async move { permit.revoke() }).detach();
        self.debounce = None;
        self.pending_session = None;
        self.session.discard_pending();
    }

    pub(crate) fn defer_scroll(
        &mut self,
        snapshot: &WindowSnapshot,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(pending) = self.pending_session.as_mut()
            && pending
                .windows
                .iter()
                .any(|s| std::rc::Rc::ptr_eq(s, snapshot))
        {
            pending.due = cx.background_executor().now() + SESSION_SAVE_DELAY;
            return true;
        }
        false
    }

    pub(crate) fn schedule_session(
        &mut self,
        snapshot: Vec<WindowSnapshot>,
        cx: &mut Context<Self>,
    ) {
        self.pending_session = Some(PendingSession {
            windows: snapshot,
            due: cx.background_executor().now() + SESSION_SAVE_DELAY,
        });
        // Scrolling can update this hundreds of times per second. Advance
        // the deadline and reuse the outstanding timer until it wakes.
        if self.debounce.is_none() {
            self.session.discard_pending();
            self.wait_for_quiet(cx);
        }
    }

    fn wait_for_quiet(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = &self.pending_session else {
            return;
        };
        let executor = cx.background_executor();
        let remaining = pending.due.saturating_duration_since(executor.now());
        if remaining.is_zero() {
            self.flush_session(cx);
            return;
        }
        let timer = executor.timer(remaining);
        self.debounce = Some(cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, Self::wait_for_quiet).ok();
        }));
    }

    fn flush_session(&mut self, cx: &mut Context<Self>) {
        self.debounce = None;
        if let Some(pending) = self.pending_session.take() {
            let snapshot = pending
                .windows
                .into_iter()
                .map(|window| window.borrow().clone())
                .collect();
            let locations = self.locations.clone();
            if let Some(task) = self.session.enqueue(
                (snapshot, self.session_permit.clone()),
                move |(session, permit)| save_windows_if_enabled(&locations, session, permit),
                cx,
            ) {
                Self::observe_write(task, cx);
            }
        }
    }

    pub(crate) fn write_preferences(&mut self, value: Preferences, cx: &mut Context<Self>) {
        let locations = self.locations.clone();
        if let Some(task) =
            self.preferences
                .enqueue(value, move |value| save_preferences(&locations, value), cx)
        {
            Self::observe_write(task, cx);
        }
    }

    pub(crate) fn write_bookmarks(&mut self, bookmarks: Vec<Bookmark>, cx: &mut Context<Self>) {
        let locations = self.locations.clone();
        if let Some(task) = self.bookmarks.enqueue(
            bookmarks,
            move |bookmarks| save_bookmarks(&locations, bookmarks),
            cx,
        ) {
            Self::observe_write(task, cx);
        }
    }

    fn observe_write(task: WriteTask, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            task.await;
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }
}

type WriteTask = Shared<Task<()>>;

/// The error of the last save, if it failed.
fn last_warning<T>(queue: &Mutex<Queue<T>>) -> Option<String> {
    queue.lock().expect("writer queue lock").warning.clone()
}

/// Waits for `writer`'s final save and prints its failure, since no window may be
/// left to show it. Each writer reports on its own, so one that outlives the quit
/// timeout cannot silence the other.
fn finish_and_report<T>(writer: &Writer<T>) -> impl Future<Output = ()> + use<T> {
    let task = writer.task.clone();
    let queue = writer.queue.clone();
    async move {
        if let Some(task) = task {
            task.await;
        }
        if let Some(warning) = last_warning(&queue) {
            eprintln!("file-explorer: {warning}");
        }
    }
}

struct Writer<T> {
    queue: Arc<Mutex<Queue<T>>>,
    task: Option<WriteTask>,
}

struct Queue<T> {
    pending: Option<T>,
    running: bool,
    warning: Option<String>,
}

impl<T> Default for Writer<T> {
    fn default() -> Self {
        Self {
            queue: Arc::new(Mutex::new(Queue {
                pending: None,
                running: false,
                warning: None,
            })),
            task: None,
        }
    }
}

impl<T: Send + 'static> Writer<T> {
    fn discard_pending(&self) {
        self.queue.lock().expect("writer queue lock").pending = None;
    }

    fn warning(&self) -> Option<String> {
        last_warning(&self.queue)
    }

    fn enqueue(
        &mut self,
        snapshot: T,
        save: impl Fn(&T) -> Result<(), FsError> + Send + 'static,
        cx: &App,
    ) -> Option<WriteTask> {
        {
            let mut queue = self.queue.lock().expect("writer queue lock");
            queue.pending = Some(snapshot);
            if queue.running {
                return None;
            }
            queue.running = true;
        }
        let queue = self.queue.clone();
        let task = cx
            .background_spawn(async move {
                loop {
                    let snapshot = {
                        let mut queue = queue.lock().expect("writer queue lock");
                        let Some(snapshot) = queue.pending.take() else {
                            queue.running = false;
                            return;
                        };
                        snapshot
                    };
                    let warning = save(&snapshot).err().map(|error| error.to_string());
                    queue.lock().expect("writer queue lock").warning = warning;
                }
            })
            .shared();
        self.task = Some(task.clone());
        Some(task)
    }
}
