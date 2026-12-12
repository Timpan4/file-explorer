use super::{
    sheet::{Answer, Content},
    *,
};
use crate::search::{IndexAction, IndexManager};

fn presets(current: PathBuf, home: PathBuf) -> Vec<PathBuf> {
    let mut actions = Vec::new();
    for dir in [current, home, PathBuf::from("/")] {
        if !actions.contains(&dir) {
            actions.push(dir);
        }
    }
    actions
}

impl Workspace {
    pub(super) fn open_index(&mut self, manage: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.index_lookup = None;
        let Some(manager) = IndexManager::get(cx) else {
            self.active_panel().update(cx, |panel, cx| {
                panel.show_action_error("Search needs a cache directory".into(), cx)
            });
            return;
        };
        if !manage {
            self.toggle_search_mode(Some(manager), window, cx);
            return;
        }
        // The empty search view links here. Drop it before the asynchronous
        // catalog lookup, but leave any dialog opened during that lookup alone.
        if self.overlay.take().is_some() {
            self.focus_list(window, cx);
            cx.notify();
        }
        let state = manager.read(cx);
        if let Some(token) = state.running_token() {
            self.sheet(
                state.status.clone(),
                Content::Choices(vec!["Keep indexing".into(), "Stop indexing".into()]),
                window,
                cx,
                move |_, answer, _, cx| {
                    if matches!(answer, Answer::Row(1)) {
                        manager.update(cx, |index, cx| index.stop_if_current(&token, cx));
                    }
                },
            );
            return;
        }
        let index = state.index.clone();
        let folder = self.active_pane(cx).read(cx).dir().to_path_buf();
        let listing =
            cx.background_spawn(async move { index.query("", Default::default(), Arc::default()) });
        self.index_lookup = Some(cx.spawn_in(window, async move |this, cx| {
            let catalog = listing.await;
            this.update_in(cx, |this, window, cx| {
                if this.overlay.is_some() || this.active_pane(cx).read(cx).dir() != folder {
                    return;
                }
                let roots = presets(folder, file_explorer_fs::home_dir());
                let mut labels = roots
                    .iter()
                    .map(|root| {
                        if root == Path::new("/") {
                            "Index or refresh    /    ·    Index other mounts separately"
                                .to_string()
                        } else {
                            format!("Index or refresh    {}", root.display())
                        }
                    })
                    .collect::<Vec<_>>();
                let mut actions: Vec<_> = roots
                    .iter()
                    .map(|root| IndexAction::Refresh(root.clone()))
                    .collect();
                let mut title = "Search indexes    ·    Names and paths on one mount".to_owned();
                match catalog {
                    Ok(catalog) => {
                        if let Some(reason) = catalog.errors.first() {
                            title = format!("{} unavailable · {reason}", catalog.failed);
                        }
                        for info in catalog.roots {
                            if !roots.contains(&info.root) {
                                labels.push(format!("Refresh    {}", info.root.display()));
                                actions.push(IndexAction::Refresh(info.root.clone()));
                            }
                            labels.push(format!(
                                "Forget    {}    ·    {} entries",
                                info.root.display(),
                                info.count
                            ));
                            actions.push(IndexAction::Forget(info.root));
                        }
                        for snapshot in catalog.unavailable {
                            labels.push(format!(
                                "Forget unavailable index    {}",
                                &snapshot.id()[..12]
                            ));
                            actions.push(IndexAction::ForgetUnavailable(snapshot));
                        }
                    }
                    Err(error) => title = format!("Cannot list indexes. {error}"),
                }
                this.sheet(
                    title,
                    Content::Choices(labels),
                    window,
                    cx,
                    move |this, answer, window, cx| {
                        if let Answer::Row(i) = answer
                            && let Some(action) = actions.into_iter().nth(*i)
                        {
                            if manager.update(cx, |m, cx| m.start(action, cx)) {
                                this.toggle_search_mode(Some(manager), window, cx);
                            } else {
                                this.active_panel().update(cx, |panel, cx| {
                                    panel.show_action_error(
                                        "Another index update is running. Wait for it to finish."
                                            .into(),
                                        cx,
                                    )
                                });
                            }
                        }
                    },
                );
            })
            .ok();
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn current_root_is_listed_once_even_when_home_is_elsewhere() {
        assert_eq!(
            presets("/".into(), "/home/user".into()),
            [PathBuf::from("/"), PathBuf::from("/home/user")]
        );
    }
}
