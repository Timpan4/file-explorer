use super::{
    sheet::{Answer, Content},
    *,
};
use crate::search::IndexManager;

impl Workspace {
    pub(super) fn open_index(&mut self, manage: bool, window: &mut Window, cx: &mut Context<Self>) {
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
        if state.running() {
            self.sheet(
                state.status.clone(),
                Content::Choices(vec!["Keep indexing".into(), "Stop indexing".into()]),
                window,
                cx,
                move |_, answer, _, cx| {
                    if matches!(answer, Answer::Row(1)) {
                        manager.update(cx, IndexManager::stop);
                    }
                },
            );
            return;
        }
        let index = state.index.clone();
        let folder = self.active_pane(cx).read(cx).dir().to_path_buf();
        let listing =
            cx.background_spawn(async move { index.query("", Default::default(), Arc::default()) });
        cx.spawn_in(window, async move |this, cx| {
            let catalog = listing.await;
            this.update_in(cx, |this, window, cx| {
                if this.overlay.is_some() || this.active_pane(cx).read(cx).dir() != folder {
                    return;
                }
                let mut actions = vec![
                    (folder, false),
                    (file_explorer_fs::home_dir(), false),
                    (PathBuf::from("/"), false),
                ];
                actions.dedup();
                let mut labels = actions
                    .iter()
                    .map(|(root, _)| format!("Index or refresh    {}", root.display()))
                    .collect::<Vec<_>>();
                let mut title = "Search indexes    ·    Names and paths only".to_owned();
                match catalog {
                    Ok(catalog) => {
                        if catalog.failed != 0 {
                            title = format!("{} indexes unavailable", catalog.failed);
                        }
                        for info in catalog.roots {
                            if !actions.iter().any(|(path, _)| *path == info.root) {
                                labels.push(format!("Refresh    {}", info.root.display()));
                                actions.push((info.root.clone(), false));
                            }
                            labels.push(format!(
                                "Forget    {}    ·    {} entries",
                                info.root.display(),
                                info.count
                            ));
                            actions.push((info.root, true));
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
                            && let Some((root, forget)) = actions.get(*i)
                        {
                            if manager.update(cx, |m, cx| m.update_root(root.clone(), *forget, cx))
                            {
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
        })
        .detach();
    }
}
