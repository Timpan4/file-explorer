use super::*;
use file_explorer_fs::index::{Index, Results};
use gpui_kit::Global;

pub(crate) enum IndexAction {
    Refresh(PathBuf),
    Forget(PathBuf),
    ForgetUnavailable(file_explorer_fs::index::UnavailableIndex),
}

struct Installed(Entity<IndexManager>);
impl Global for Installed {}

pub fn install_index(cache: &Path, cx: &mut App) {
    let manager = cx.new(|_| IndexManager {
        index: Index::new(cache),
        job: None,
        status: String::new(),
        revision: 0,
        failed: false,
    });
    cx.set_global(Installed(manager));
}

struct Job {
    stoppable: bool,
    cancel: Arc<CancelFlag>,
    _task: Task<()>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// One job per application, independent of how many search overlays are open.
pub(crate) struct IndexManager {
    pub index: Index,
    job: Option<Job>,
    pub status: String,
    pub(super) failed: bool,
    revision: u64,
}

impl IndexManager {
    pub fn get(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<Installed>().map(|v| v.0.clone())
    }
    pub fn running(&self) -> bool {
        self.job.is_some()
    }
    pub fn running_token(&self) -> Option<Arc<CancelFlag>> {
        self.job
            .as_ref()
            .filter(|j| j.stoppable)
            .map(|job| job.cancel.clone())
    }
    pub fn stop_if_current(&mut self, token: &Arc<CancelFlag>, cx: &mut Context<Self>) {
        if self
            .job
            .as_ref()
            .is_some_and(|job| Arc::ptr_eq(&job.cancel, token))
        {
            self.stop(cx);
        }
    }
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = &self.job
            && job.stoppable
        {
            job.cancel.store(true, Ordering::Relaxed);
            self.status = "Stopping index update…".into();
            cx.notify();
        }
    }

    pub fn start(&mut self, action: IndexAction, cx: &mut Context<Self>) -> bool {
        if self.running() {
            return false;
        }
        let index = self.index.clone();
        let cancel = Arc::<CancelFlag>::default();
        let stop = cancel.clone();
        self.failed = false;
        let stoppable = matches!(action, IndexAction::Refresh(_));
        self.status = if !stoppable {
            "Removing index…"
        } else {
            "Indexing… "
        }
        .to_owned();
        let (sender, mut receiver) = futures::channel::mpsc::unbounded();
        let label = match &action {
            IndexAction::Refresh(root) | IndexAction::Forget(root) => root.display().to_string(),
            IndexAction::ForgetUnavailable(file) => format!("index {}", &file.id()[..12]),
        };
        let worker = cx.background_spawn(async move {
            let result = match action {
                IndexAction::Forget(root) => index.forget(&root).map(|_| None),
                IndexAction::ForgetUnavailable(snapshot) => {
                    index.forget_unavailable(&snapshot).map(|_| None)
                }
                IndexAction::Refresh(root) => index
                    .rebuild(&root, stop, |count| {
                        let _ = sender.unbounded_send(count);
                    })
                    .map(Some),
            };
            drop(sender);
            result
        });
        let task = cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(count) = receiver.next().await {
                if this
                    .update(cx, |this, cx| {
                        if this
                            .running_token()
                            .is_some_and(|stop| !stop.load(Ordering::Relaxed))
                        {
                            this.status = format!("Indexing… {count}");
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let result = worker.await;
            this.update(cx, |this, cx| {
                this.failed = result.is_err() && !matches!(&result, Err(FsError::Cancelled));
                this.status = match result {
                    Ok(Some(summary)) => {
                        format!("{} indexed · {} skipped", summary.count, summary.skipped)
                    }
                    Ok(None) => "Index removed".into(),
                    Err(FsError::Cancelled) => "Index update stopped".into(),
                    Err(error) => format!("Cannot update {label}. {error}"),
                };
                this.job = None;
                this.revision += 1;
                cx.notify();
            })
            .ok();
        });
        self.job = Some(Job {
            stoppable,
            cancel,
            _task: task,
        });
        cx.notify();
        true
    }
}

pub(super) struct Session {
    pub manager: Entity<IndexManager>,
    pub empty: bool,
    pub status: String,
    revision: u64,
    _watch: Subscription,
}

impl Session {
    pub fn new(manager: Entity<IndexManager>, cx: &mut Context<Search>) -> Self {
        let revision = manager.read(cx).revision;
        let watch = cx.observe(&manager, |search, manager, cx| {
            let state = manager.read(cx);
            if let Some(session) = &mut search.indexed {
                if session.revision != state.revision {
                    session.revision = state.revision;
                    search.query_index(cx);
                }
                cx.notify();
            }
        });
        Self {
            manager,
            empty: false,
            status: String::new(),
            revision,
            _watch: watch,
        }
    }
}

impl Search {
    pub(super) fn refresh_index(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.indexed else {
            return;
        };
        session.manager.update(cx, |manager, cx| {
            if manager.running() {
                manager.stop(cx);
            } else if self.can_index_here {
                manager.start(IndexAction::Refresh(self.root.clone()), cx);
            }
        });
    }

    pub(super) fn query_index(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.indexed else {
            return;
        };
        self.cancel.store(true, Ordering::Relaxed);
        if self.ranking {
            // Keep the worker until it completes. Edits replace one pending
            // query and cannot fill the pool with obsolete SQLite readers.
            self.rank_again = true;
            return;
        }
        session.status = "Searching…".into();
        self.rank_again = false;
        self.cancel = Arc::default();
        self.generation += 1;
        let generation = self.generation;
        let index = session.manager.read(cx).index.clone();
        let query = self.query(cx);
        let text = query.clone();
        let cancel = self.cancel.clone();
        let options = SearchOptions {
            include_hidden: self.include_hidden,
            include_ignored: self.include_ignored,
            max_results: Some(500),
        };
        let work = cx.background_spawn(async move { index.query(&text, options, cancel) });
        self.walk = Walk::Scanning;
        self.ranking = true;
        self._rank_task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |search, cx| {
                if search.generation != generation {
                    return;
                }
                if search.rank_again {
                    search.ranking = false;
                    search.query_index(cx);
                    return;
                }
                let Some(session) = &mut search.indexed else {
                    return;
                };
                let manager = session.manager.read(cx);
                let mut hits = Vec::new();
                match result {
                    Ok(Results {
                        roots,
                        hits: found,
                        failed,
                        limited,
                        ..
                    }) => {
                        let count = roots.iter().map(|s| s.count).sum::<usize>();
                        session.empty = roots.is_empty();
                        session.status = if failed > 0 {
                            if failed == 1 {
                                "1 index unavailable".into()
                            } else {
                                format!("{failed} indexes unavailable")
                            }
                        } else if query.is_empty()
                            && !manager.running()
                            && !manager.failed
                            && !manager.status.is_empty()
                        {
                            manager.status.clone()
                        } else {
                            format!("{count} indexed · {}", match_count(found.len(), limited))
                        };
                        search.walk = Walk::Done {
                            unreadable_dirs: failed,
                        };
                        hits = found;
                    }
                    Err(error) => {
                        session.empty = false;
                        session.status = format!("Cannot search index. {error}");
                        search.walk = Walk::Failed(session.status.clone());
                    }
                }
                search.apply_rank(generation, query, hits, cx);
            })
            .ok();
        }));
        cx.notify();
    }
}
