use super::bus::{Reply, Request};
use super::options::{Matcher, Mode, Options};
use file_explorer_core::{Entry, Selection, View};
use file_explorer_fs::{
    CancelFlag, Place,
    chooser::{self, Selection as Outcome},
    list_directory,
};
use futures::channel::oneshot;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, atomic::Ordering};

pub(super) struct Picker {
    pub options: Options,
    pub directory: PathBuf,
    pub entries: Arc<[Entry]>,
    pub rows: Vec<u32>,
    pub places: Vec<Place>,
    pub bookmarks: Vec<file_explorer_core::Bookmark>,
    #[cfg(target_os = "linux")]
    parent: Option<super::parent::Parent>,
    pub ready: Option<oneshot::Sender<()>>,
    closed: Arc<super::bus::Lifetime>,
    native_name: Option<OsString>,
    pub selection: Selection,
    pub focus: FocusHandle,
    pub scroll: UniformListScrollHandle,
    pub address: Entity<InputState>,
    pub name: Entity<InputState>,
    pub search: Entity<InputState>,
    pub folder: Entity<InputState>,
    pub creating: bool,
    pub hidden: bool,
    pub choice: usize,
    pub message: String,
    pub confirm: Option<chooser::Overwrite>,
    pub loading: bool,
    pub validating: bool,
    cancel: Arc<CancelFlag>,
    reply: Option<oneshot::Sender<Reply>>,
    _subscriptions: Vec<Subscription>,
    _cancel: Task<()>,
    _load: Option<Task<()>>,
    projection: Option<Task<()>>,
    pub(super) revision: u64,
    _validation: Option<Task<()>>,
}

impl Drop for Picker {
    fn drop(&mut self) {
        self.closed.close();
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(reply) = self.reply.take() {
            let _ = reply.send((
                self.closed.finish_validation().unwrap_or(1),
                Default::default(),
            ));
        }
    }
}

impl Picker {
    pub fn new(request: Request, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Request {
            options,
            closed,
            ready,
            reply,
            cancel,
        } = request;
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut field =
            |hint: &'static str| cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        let address = field("Folder path");
        let name = field("File name");
        let search = field("Filter");
        let folder = field("New folder name");
        if options.mode == Mode::Save {
            name.update(cx, |field, cx| {
                let display = options.name.to_string_lossy().into_owned();
                field.set_value(display.clone(), window, cx);
                field.focus(window, cx);
                let name = std::path::Path::new(&display)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                if !name.is_empty() {
                    field.set_selected_range(0..name.len(), cx);
                }
            });
        }
        let subscriptions = vec![
            cx.observe_window_activation(window, |_, _, cx| cx.notify()),
            cx.subscribe(&name, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.native_name = None;
                    this.clear_message();
                    cx.notify();
                }
            }),
            cx.subscribe(&search, |this, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.project(cx);
                }
            }),
        ];
        let cancellation = cx.spawn_in(window, async move |this, cx| {
            if cancel.recv().await.is_ok() {
                this.update_in(cx, |this, window, _| {
                    this.close((1, Default::default()), window)
                })
                .ok();
            }
        });
        let view = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            view.update(cx, |this, _| !this.defer_close())
                .unwrap_or(true)
        });
        let mut picker = Self {
            #[cfg(target_os = "linux")]
            parent: options
                .parent
                .as_deref()
                .and_then(|handle| super::parent::discover(window, handle, cx)),
            ready: Some(ready),
            closed,
            native_name: options
                .name
                .to_str()
                .is_none()
                .then(|| options.name.clone()),
            options,
            bookmarks: Vec::new(),
            reply: Some(reply),
            focus,
            scroll: UniformListScrollHandle::new(),
            address,
            name,
            search,
            folder,
            creating: false,
            entries: Arc::default(),
            rows: Vec::new(),
            selection: Selection::default(),
            places: Vec::new(),
            directory: PathBuf::new(),
            hidden: false,
            loading: true,
            validating: false,
            message: String::new(),
            choice: 0,
            confirm: None,
            cancel: Arc::default(),
            _subscriptions: subscriptions,
            _cancel: cancellation,
            _load: None,
            projection: None,
            revision: 0,
            _validation: None,
        };
        #[cfg(target_os = "linux")]
        if picker.parent.is_some() {
            cx.spawn(async move |this, cx| {
                loop {
                    let pending = this.update(cx, |picker, _| {
                        match picker.parent.as_mut().and_then(|parent| parent.advance()) {
                            Some(false) => true,
                            Some(true) => false,
                            None => {
                                picker.parent = None;
                                false
                            }
                        }
                    });
                    if !matches!(pending, Ok(true)) {
                        break;
                    }
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(16))
                        .await;
                }
            })
            .detach();
        }
        let suggested = picker.options.folder.take();
        cx.spawn_in(window, async move |this, cx| {
            let (dir, places, bookmarks) = cx
                .background_spawn(async move {
                    use file_explorer_fs::state_store::{Locations, load_bookmarks};
                    let bookmarks = Locations::from_environment()
                        .map(|loc| load_bookmarks(&loc).value)
                        .unwrap_or_default();
                    (
                        chooser::initial_dir(suggested),
                        file_explorer_fs::places(),
                        bookmarks,
                    )
                })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.places = places;
                this.bookmarks = bookmarks;
                if this.directory.as_os_str().is_empty() {
                    this.load(dir, window, cx);
                }
            })
            .ok();
        })
        .detach();
        picker
    }

    pub fn clear_message(&mut self) {
        self.confirm = None;
        self.message.clear();
    }

    pub fn navigate(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.validating || !dir.is_absolute() {
            return;
        }
        self.creating = false;
        if dir != self.directory {
            self.search
                .update(cx, |field, cx| field.set_value("", window, cx));
        }
        window.focus(&self.focus, cx);
        self.load(dir, window, cx);
    }

    fn load(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        let cancel = self.cancel.clone();
        let filter = self
            .options
            .filters
            .get(self.options.selected_filter)
            .cloned();
        let folders = self.options.directory;
        let location = dir.clone();
        let work = cx.background_spawn(async move {
            let mut entries = list_directory(&location, &cancel)?;
            let matcher = filter.map(Matcher::new);
            entries.retain(|entry| {
                entry.kind.is_navigable()
                    || (!folders
                        && !cancel.load(Ordering::Relaxed)
                        && matcher.as_ref().is_none_or(|f| f.matches(&entry.raw_name)))
            });
            Ok::<_, file_explorer_fs::FsError>(Arc::<[Entry]>::from(entries))
        });
        self.loading = true;
        self.directory = dir.clone();
        self.address.update(cx, |field, cx| {
            field.set_value(dir.to_string_lossy().into_owned(), window, cx)
        });
        self.revision += 1;
        self.projection = None;
        self.entries = Arc::default();
        self.selection.clear();
        self.rows.clear();
        self.clear_message();
        self._load = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                if this.directory != dir {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(entries) => {
                        this.entries = entries;
                        this.project(cx);
                    }
                    Err(error) => this.message = format!("Cannot list {}. {error}", dir.display()),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn updating(&self) -> bool {
        self.loading || self.projection.is_some()
    }

    pub fn project(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.revision += 1;
        let revision = self.revision;
        let view = View {
            filter: self.search.read(cx).value().to_string(),
            show_hidden: self.hidden,
            ..View::default()
        };
        let entries = self.entries.clone();
        let projection = cx.background_spawn(async move { view.project(&entries) });
        self.projection = Some(cx.spawn(async move |this, cx| {
            let rows = projection.await;
            let _ = this.update(cx, |this, cx| {
                if this.revision != revision {
                    return;
                }
                this.projection = None;
                this.rows = rows;
                this.selection.retain_visible(&this.rows);
                if !this.rows.is_empty() {
                    this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn step(
        &mut self,
        delta: isize,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.validating || self.updating() {
            return;
        }
        if let Some(pos) =
            self.selection
                .move_by(&self.rows, delta, extend && self.options.multiple)
        {
            self.scroll.scroll_to_item(pos, ScrollStrategy::Nearest);
            self.selected(window, cx);
        }
    }

    pub fn selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        self.clear_message();
        if self.options.mode == Mode::Save
            && let Some(i) = self.selection.cursor()
        {
            let entry = &self.entries[i as usize];
            if !entry.kind.is_navigable() {
                self.native_name = entry
                    .raw_name
                    .to_str()
                    .is_none()
                    .then(|| entry.raw_name.clone());
                let name = entry.raw_name.to_string_lossy().into_owned();
                self.name
                    .update(cx, |field, cx| field.set_value(name, window, cx));
            }
        }
        cx.notify();
    }

    pub fn submit_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.address.focus_handle(cx).is_focused(window) {
            if self.creating || self.validating {
                return;
            }
            let text = self.address.read(cx).value();
            let path = if text.as_str() == "~" {
                file_explorer_fs::home_dir()
            } else if let Some(rest) = text.strip_prefix("~/") {
                file_explorer_fs::home_dir().join(rest)
            } else if text.as_str() == self.directory.to_string_lossy() {
                self.directory.clone()
            } else {
                self.directory.join(text.as_str())
            };
            if self.options.mode == Mode::Open
                && !self.options.directory
                && !self.validating
                && path.is_absolute()
            {
                let check = cx.background_spawn(async move { chooser::open(vec![path], false) });
                self.validate(check, window, cx);
            } else {
                self.navigate(path, window, cx);
            }
        } else if self.search.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        } else {
            self.accept(false, window, cx);
        }
    }

    pub fn up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(parent) = self.directory.parent() {
            self.navigate(parent.to_owned(), window, cx);
        }
    }

    fn defer_close(&self) -> bool {
        if self.creating && self.validating {
            self.closed.close();
            return true;
        }
        false
    }

    pub fn close(&mut self, response: Reply, window: &mut Window) {
        if self.defer_close() {
            return;
        }
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(response);
        }
        window.remove_window();
    }

    pub fn accept(&mut self, enter: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.updating() || self.validating {
            return;
        }
        let dir = self.directory.clone();
        let selected = self.selection.selected_in(&self.rows);
        if !self.creating && enter && selected.len() == 1 {
            let entry = &self.entries[selected[0] as usize];
            if entry.kind.is_navigable() {
                self.navigate(dir.join(&entry.raw_name), window, cx);
                return;
            }
        }
        let mut paths = selected
            .into_iter()
            .map(|idx| dir.join(&self.entries[idx as usize].raw_name))
            .collect::<Vec<_>>();
        let directory = self.options.directory;
        if paths.is_empty() && directory {
            paths.push(dir.clone());
        }
        let input = if self.creating {
            &self.folder
        } else {
            &self.name
        };
        let display = input.read(cx).value();
        let name = self
            .native_name
            .as_ref()
            .filter(|raw| !self.creating && raw.to_string_lossy() == display.as_str())
            .cloned()
            .unwrap_or_else(|| OsString::from(display.as_str()));
        let creating = self.creating;
        let mode = self.options.mode;
        let files = self.options.files.clone();
        let confirm = self.confirm.take();
        let closed = self.closed.clone();
        let check = cx.background_spawn(async move {
            if creating {
                if !closed.begin_create() {
                    return Err(std::io::ErrorKind::Interrupted.into());
                }
                return chooser::new_folder(&dir, &name);
            }
            match mode {
                Mode::Open => chooser::open(paths, directory),
                Mode::Save => chooser::save(&dir, &name, confirm.as_ref()),
                Mode::SaveMany => chooser::save_files(&paths[0], &files),
            }
        });
        self.validate(check, window, cx);
    }

    fn validate(
        &mut self,
        check: Task<std::io::Result<Outcome>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let captured =
            (self.options.mode == Mode::Save && !self.creating).then(|| self.name.read(cx).value());
        self.validating = true;
        self._validation = Some(cx.spawn_in(window, async move |this, cx| {
            let result = check.await;
            this.update_in(cx, |this, window, cx| {
                this.validating = false;
                if let Some(status) = this.closed.finish_validation() {
                    this.close((status, Default::default()), window);
                    return;
                }
                if captured.is_some_and(|name| this.name.read(cx).value() != name) {
                    this.clear_message();
                    cx.notify();
                    return;
                }
                match result {
                    Ok(Outcome::Navigate(path)) => this.navigate(path, window, cx),
                    Ok(Outcome::Overwrite(path)) => {
                        this.message = format!(
                            "Replace {}? The existing file will be overwritten.",
                            path.path.display()
                        );
                        this.confirm = Some(path);
                    }
                    Ok(Outcome::Ready(paths)) => {
                        let response = this
                            .options
                            .finish(&paths)
                            .map(|d| (0, d))
                            .unwrap_or_else(|_| (2, Default::default()));
                        this.close(response, window);
                    }
                    Err(error) => this.message = error.to_string(),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}
