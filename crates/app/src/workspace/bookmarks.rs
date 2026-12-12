use super::*;

impl Workspace {
    pub(super) fn toggle_bookmark(
        &mut self,
        _: &ToggleBookmark,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self.active_pane(cx).read(cx).dir().to_path_buf();
        self.toggle_bookmark_path(path, cx);
    }

    pub(super) fn toggle_bookmark_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !remove_bookmark(&mut self.bookmarks, &path) {
            let label = path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            add_bookmark(&mut self.bookmarks, Bookmark { path, label });
            self.bookmarks_open = true;
        }
        self.save_bookmarks(cx);
        cx.notify();
    }

    pub(super) fn save_bookmarks(&mut self, cx: &mut Context<Self>) {
        self.sync_window_bookmarks(cx);
        if let Some(persistence) = &self.persistence {
            persistence.update(cx, |persistence, cx| {
                persistence.write_bookmarks(self.bookmarks.clone(), cx)
            });
        }
        self.refresh_bookmarks(cx);
        cx.notify();
    }

    pub(super) fn reorder_bookmark(&mut self, path: &Path, offset: isize, cx: &mut Context<Self>) {
        let Some(index) = self
            .bookmarks
            .iter()
            .position(|bookmark| bookmark.path.as_os_str() == path.as_os_str())
        else {
            return;
        };
        if let Some(to) = index.checked_add_signed(offset)
            && move_bookmark(&mut self.bookmarks, index, to)
        {
            self.save_bookmarks(cx);
        }
    }

    pub(super) fn refresh_bookmarks(&mut self, cx: &mut Context<Self>) {
        self.bookmark_overrides.clear();
        if self.bookmarks.is_empty() {
            self.bookmark_probe = None;
            self.bookmark_refresh_error = None;
            self.unavailable_bookmarks.clear();
            return;
        }
        let bookmarks = self.bookmarks.clone();
        let isolate = cx.has_global::<crate::devices::Enabled>();
        let executor = cx.background_executor().clone();
        self.bookmark_refresh_error = None;
        let present: HashSet<_> = bookmarks.iter().map(|b| b.path.as_os_str()).collect();
        self.unavailable_bookmarks
            .retain(|p| present.contains(p.as_os_str()));
        self.bookmark_probe = Some(cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let mut probes = futures::stream::iter(bookmarks)
                .map(|bookmark| {
                    let name = bookmark.path.as_os_str().to_owned();
                    let check = executor.spawn(crate::pane::read_location(isolate, move || {
                        Ok(persistence::bookmark_available(&bookmark.path))
                    }));
                    async move { (name, check.await) }
                })
                .buffer_unordered(4);
            while let Some((path, result)) = probes.next().await {
                if this
                    .update(cx, |ws, cx| {
                        if ws.bookmark_overrides.contains(&path) {
                            return;
                        }
                        match result {
                            Ok(available) => ws.apply_bookmark_probe(path, available),
                            Err(error) => {
                                ws.bookmark_refresh_error =
                                    Some(format!("Cannot check bookmarks. {error}"))
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    // An explicit open may finish while another bookmark stalls the bulk scan.
    pub(super) fn apply_bookmark_probe(&mut self, path: OsString, available: bool) {
        if self.bookmark_overrides.contains(&path) {
            return;
        }
        if available {
            self.unavailable_bookmarks.remove(&path);
        } else {
            self.unavailable_bookmarks.insert(path);
        }
    }

    pub(super) fn open_bookmark(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_list(window, cx);
        let pane = self.active_pane(cx);
        let dir = pane.read(cx).dir().to_path_buf();
        let isolate = cx.has_global::<crate::devices::Enabled>();
        let task = cx.background_spawn(crate::pane::read_location(isolate, {
            let path = path.clone();
            move || Ok(persistence::bookmark_available(&path))
        }));
        self.bookmark_error = None;
        self.bookmark_navigation = Some((
            pane.entity_id(),
            cx.spawn_in(window, async move |this, cx| {
                let result = task.await;
                this.update_in(cx, |this, _, cx| {
                    let active = this.active_pane(cx);
                    if active != pane
                        || active.read(cx).dir() != dir
                        || !this
                            .bookmarks
                            .iter()
                            .any(|bookmark| bookmark.path.as_os_str() == path.as_os_str())
                    {
                        return;
                    }
                    let available = match result {
                        Ok(value) => value,
                        Err(error) => {
                            this.bookmark_error =
                                Some(format!("Cannot check bookmark {}. {error}", path.display()));
                            cx.notify();
                            return;
                        }
                    };
                    this.bookmark_overrides
                        .insert(path.as_os_str().to_os_string());
                    if available {
                        this.unavailable_bookmarks.remove(path.as_os_str());
                        pane.update(cx, |pane, cx| pane.navigate(path, cx));
                    } else {
                        this.unavailable_bookmarks
                            .insert(path.as_os_str().to_os_string());
                        this.bookmark_error = Some(format!(
                            "Could not open bookmark {}: folder unavailable",
                            path.display()
                        ));
                        cx.notify();
                    }
                })
                .ok();
            }),
        ));
    }
}
