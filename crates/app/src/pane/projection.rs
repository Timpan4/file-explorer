//! One cancellable reprojection at a time for each pane.
use super::{Counts, Pane};
use file_explorer_core::{Entry, Selection, View};
use gpui_kit::{AppContext as _, Context};

pub(super) struct Projection {
    pub(super) view: View,
    target: Option<u32>,
    rows: Vec<u32>,
    counts: Counts,
}

impl Projection {
    pub(super) fn new(view: View, entries: &[Entry]) -> Self {
        let rows = view.project(entries);
        let folders = entries.iter().filter(|e| e.kind.is_navigable()).count();
        let visible_folders = rows
            .iter()
            .filter(|&&row| entries[row as usize].kind.is_navigable())
            .count();
        let counts = Counts {
            folders,
            files: entries.len() - folders,
            visible_folders,
            visible_files: rows.len() - visible_folders,
            selected: 0,
        };
        Self {
            view,
            rows,
            counts,
            target: None,
        }
    }
}

impl Pane {
    pub(super) fn cancel_reprojection(&mut self) {
        self.reproject_generation += 1;
        self.reproject_task = None;
    }

    pub(super) fn request_reprojection(&mut self, scroll: bool, cx: &mut Context<Self>) {
        let scroll = scroll || (self.reproject_task.is_some() && self.reproject_scroll);
        self.cancel_reprojection();
        if self.is_showing_previous_folder() {
            return;
        }
        self.spawn_reprojection(scroll, cx);
    }

    fn spawn_reprojection(&mut self, scroll: bool, cx: &mut Context<Self>) {
        self.reproject_scroll = scroll;
        let entries = self.listing.entries.clone();
        let target = self.pending_reveal.as_ref().map(|(name, _)| name.clone());
        let metadata_revision = self.metadata_revision;
        let worker = self.reproject_worker.clone();
        let view = self.view.clone();
        let listing_generation = self.generation;
        let reproject_generation = self.reproject_generation;
        self.reproject_task = Some(cx.spawn(async move |this, cx| {
            let projected = cx
                .background_spawn(async move {
                    // Dropping a task cancels queued work. Let a projection already
                    // computing finish before starting the next one for this pane.
                    let _working = worker.lock().await;
                    let mut projection = Projection::new(view, &entries);
                    if let Some(name) = target {
                        projection.target = projection
                            .rows
                            .iter()
                            .copied()
                            .find(|&index| entries[index as usize].raw_name == name);
                    }
                    projection
                })
                .await;
            this.update(cx, |pane, cx| {
                pane.apply_reprojection(
                    listing_generation,
                    reproject_generation,
                    metadata_revision,
                    projected,
                    scroll,
                    cx,
                );
            })
            .ok();
        }));
    }

    fn apply_reprojection(
        &mut self,
        listing_generation: u64,
        reproject_generation: u64,
        metadata_revision: u64,
        projected: Projection,
        scroll: bool,
        cx: &mut Context<Self>,
    ) {
        if listing_generation != self.generation
            || reproject_generation != self.reproject_generation
            || projected.view != self.view
        {
            return;
        }
        self.reproject_task = None;
        // Metadata can land during a sort. Folder size batches, on the other
        // hand, deliberately wait until their pass finishes to change the order.
        if self.view.orders_by_metadata() && metadata_revision != self.metadata_revision {
            self.spawn_reprojection(scroll, cx);
            return;
        }
        let selected = projected.target;
        self.set_projection(projected);
        if let Some((name, revision)) = self.pending_reveal.take()
            && revision == self.selection_revision
        {
            if let Some(index) = selected {
                self.update_selection(|pane| pane.selection.select_only(index));
                self.scroll_to_cursor();
                self.changed(cx);
                return;
            } else {
                // A download can finish between the listing and the reveal.
                self.pending_reveal = Some((name, revision));
                self.load(cx);
                return;
            }
        }
        if scroll {
            self.scroll_to_cursor();
        }
        self.changed(cx);
    }

    pub(super) fn set_projection(&mut self, projected: Projection) {
        // A drag can start after a sort was requested but before it commits.
        self.reproject_generation += 1;
        self.rows = projected.rows;
        self.counts = projected.counts;
        if self.selection != Selection::default() && self.rows.len() != self.listing.entries.len() {
            self.selection.retain_visible(&self.rows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pane::LiveRefresh;
    use file_explorer_core::SortField;
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn stale_reprojections_cannot_publish_rows(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file"), b"").unwrap();
        let pane = cx.update(|cx| {
            cx.set_global(LiveRefresh(false));
            cx.new(|cx| Pane::new(dir.path().to_path_buf(), cx))
        });
        cx.run_until_parked();

        cx.update(|cx| {
            pane.update(cx, |pane, cx| {
                let revision = pane.revision();
                let counts = pane.counts();
                assert_eq!(pane.rows(), [0]);

                for (listing_generation, reproject_generation, view, stale) in [
                    (
                        pane.generation - 1,
                        pane.reproject_generation,
                        pane.view.clone(),
                        "listing generation",
                    ),
                    (
                        pane.generation,
                        pane.reproject_generation - 1,
                        pane.view.clone(),
                        "reprojection generation",
                    ),
                    (
                        pane.generation,
                        pane.reproject_generation,
                        View {
                            filter: "absent".into(),
                            ..pane.view.clone()
                        },
                        "view",
                    ),
                ] {
                    pane.apply_reprojection(
                        listing_generation,
                        reproject_generation,
                        pane.metadata_revision,
                        Projection {
                            view,
                            rows: Vec::new(),
                            counts: Counts::default(),
                            target: None,
                        },
                        false,
                        cx,
                    );
                    assert_eq!(pane.rows(), [0], "stale {stale} replaced rows");
                    assert_eq!(pane.counts(), counts, "stale {stale} replaced counts");
                    assert_eq!(
                        pane.revision(),
                        revision,
                        "stale {stale} notified observers"
                    );
                }
            });
        });
    }

    #[gpui_kit::test]
    fn publication_invalidates_a_drag_started_while_sorting(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a", "b"] {
            std::fs::write(dir.path().join(name), b"").unwrap();
        }
        let pane = cx.update(|cx| {
            cx.set_global(LiveRefresh(false));
            cx.new(|cx| Pane::new(dir.path().to_path_buf(), cx))
        });
        cx.run_until_parked();
        let pending = pane.update(cx, |p, cx| {
            p.sort_by(SortField::Name, cx);
            assert!(p.projection_pending());
            (p.selection_scope(), p.rows[0])
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let p = pane.read(cx);
            assert_ne!(p.rows[0], pending.1);
            assert_ne!(p.selection_scope(), pending.0);
        });
    }

    #[gpui_kit::test]
    fn pending_size_sort_uses_the_new_metadata_snapshot(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), b"1").unwrap();
        std::fs::write(dir.path().join("b"), b"12").unwrap();
        let pane = cx.update(|cx| {
            cx.set_global(LiveRefresh(false));
            cx.new(|cx| Pane::new(dir.path().to_path_buf(), cx))
        });
        cx.run_until_parked();

        cx.update(|cx| {
            pane.update(cx, |pane, cx| {
                pane.sort_by(SortField::Size, cx);
                let mut entries = pane.entries().to_vec();
                for entry in &mut entries {
                    let metadata = entry.metadata.as_mut().unwrap();
                    metadata.size = 3 - metadata.size;
                }
                pane.apply_metadata(pane.generation, entries.into(), None, cx);
            });
        });
        cx.run_until_parked();

        cx.update(|cx| {
            let pane = pane.read(cx);
            let names: Vec<_> = pane
                .rows()
                .iter()
                .map(|&row| pane.entries()[row as usize].name.as_str())
                .collect();
            assert_eq!(names, ["b", "a"]);
        });
    }
}
