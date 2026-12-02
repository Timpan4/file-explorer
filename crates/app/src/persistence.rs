//! App startup and the background writers for ADR 0005.

use file_explorer_core::state::{Bookmark, SessionSnapshot};
use file_explorer_fs::FsError;
use file_explorer_fs::archive::containing_archive;
use file_explorer_fs::state_store::{
    Locations, load_bookmarks, load_session, resolve_existing_ancestor, save_bookmarks,
    save_session,
};
use futures::FutureExt as _;
use futures::future::Shared;
use gpui_kit::{App, AppContext as _, Context, Entity, Global, Task};
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// Match the input debounce in GPUI Kit's gpui-component 0.12.0 highlighter.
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
    pub(crate) bookmarks: Vec<Bookmark>,
    pub(crate) unavailable: HashSet<OsString>,
    pub(crate) warnings: Vec<String>,
}

impl StartupState {
    pub(crate) fn at(home: PathBuf) -> Self {
        Self {
            locations: None,
            home,
            cli_dir: None,
            session: None,
            bookmarks: Vec::new(),
            unavailable: HashSet::new(),
            warnings: Vec::new(),
        }
    }

    /// Reads the two stores and resolves saved tab paths before opening the window.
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
            let bookmarks = load_bookmarks(&locations);
            let mut session = load_session(&locations);
            if let Some(session) = &mut session.value {
                for tab in session.panels.iter_mut().flat_map(|panel| &mut panel.tabs) {
                    if containing_archive(&tab.dir).is_none() {
                        tab.dir = resolve_existing_ancestor(&tab.dir, &startup.home);
                    }
                }
            }
            startup.unavailable = unavailable_bookmarks(&bookmarks.value);
            startup.bookmarks = bookmarks.value;
            startup.session = session.value;
            startup.warnings.extend(bookmarks.warning);
            startup.warnings.extend(session.warning);
            startup.locations = Some(locations);
            startup
        })
    }
}

pub(crate) fn bookmark_available(path: &Path) -> bool {
    path.is_dir()
}

pub(crate) fn unavailable_bookmarks(bookmarks: &[Bookmark]) -> HashSet<OsString> {
    bookmarks
        .iter()
        .filter(|bookmark| !bookmark_available(&bookmark.path))
        .map(|bookmark| bookmark.path.as_os_str().to_os_string())
        .collect()
}

struct AppWriters(Entity<Persistence>);

impl Global for AppWriters {}

pub(crate) struct Persistence {
    locations: Locations,
    bookmarks: Writer<Vec<Bookmark>>,
    session: Writer<SessionSnapshot>,
    pending_session: Option<SessionSnapshot>,
    debounce: Option<Task<()>>,
}

impl Persistence {
    pub(crate) fn attach(locations: Locations, cx: &mut App) -> Entity<Self> {
        if let Some(writers) = cx.try_global::<AppWriters>() {
            return writers.0.clone();
        }
        let writers = cx.new(|_| Self {
            locations,
            bookmarks: Writer::default(),
            session: Writer::default(),
            pending_session: None,
            debounce: None,
        });
        cx.set_global(AppWriters(writers.clone()));
        cx.on_app_quit({
            let writers = writers.clone();
            move |cx| {
                let (bookmarks, session, warnings) = writers.update(cx, |this, cx| {
                    this.flush_session(cx);
                    let bookmarks = this.bookmarks.queue.clone();
                    let session = this.session.queue.clone();
                    // No window may be left to show a failed final save.
                    let warnings = move || {
                        for warning in [last_warning(&bookmarks), last_warning(&session)]
                            .into_iter()
                            .flatten()
                        {
                            eprintln!("file-explorer: {warning}");
                        }
                    };
                    (
                        this.bookmarks.task.clone(),
                        this.session.task.clone(),
                        warnings,
                    )
                });
                async move {
                    futures::join!(
                        async {
                            if let Some(task) = bookmarks {
                                task.await;
                            }
                        },
                        async {
                            if let Some(task) = session {
                                task.await;
                            }
                        },
                    );
                    warnings();
                }
            }
        })
        .detach();
        writers
    }

    pub(crate) fn warnings(&self) -> impl Iterator<Item = String> + '_ {
        [self.bookmarks.warning(), self.session.warning()]
            .into_iter()
            .flatten()
    }

    pub(crate) fn schedule_session(&mut self, snapshot: SessionSnapshot, cx: &mut Context<Self>) {
        self.session.discard_pending();
        self.pending_session = Some(snapshot);
        let timer = cx.background_executor().timer(SESSION_SAVE_DELAY);
        self.debounce = Some(cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, Self::flush_session).ok();
        }));
    }

    fn flush_session(&mut self, cx: &mut Context<Self>) {
        self.debounce = None;
        if let Some(snapshot) = self.pending_session.take() {
            let locations = self.locations.clone();
            if let Some(task) = self.session.enqueue(
                snapshot,
                move |session| save_session(&locations, session),
                cx,
            ) {
                Self::observe_write(task, cx);
            }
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
