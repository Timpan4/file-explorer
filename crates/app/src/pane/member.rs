use super::*;
use file_explorer_fs::archive::OpenCopy;
use std::collections::VecDeque;

const MAX_COPIES: usize = 16;
const MIN_RETENTION: Duration = Duration::from_secs(60);
const FULL: &str = "16 archive copies are in use. Try again in a minute.";

// A successful desktop dispatch can return before the receiving application
// has opened the file. Keep launched copies independent of tab lifetime.
struct Retained {
    copy: Arc<OpenCopy>,
    launched: Option<Instant>,
    pending: usize,
}

#[derive(Default)]
struct Copies(VecDeque<Retained>, Arc<std::sync::atomic::AtomicUsize>);

struct Extraction(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Extraction {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Release);
    }
}
impl gpui_kit::Global for Copies {}

impl Copies {
    fn evictable(&self) -> Option<usize> {
        self.0.iter().position(|entry| {
            entry.pending == 0
                && Arc::strong_count(&entry.copy) == 1
                && entry
                    .launched
                    .is_some_and(|at| at.elapsed() >= MIN_RETENTION)
        })
    }

    fn make_room(&mut self) -> Result<Option<Arc<OpenCopy>>, &'static str> {
        if self.0.len() + self.1.load(std::sync::atomic::Ordering::Acquire) < MAX_COPIES {
            return Ok(None);
        }
        Ok(self
            .0
            .remove(self.evictable().ok_or(FULL)?)
            .map(|entry| entry.copy))
    }

    fn begin(&mut self) -> Result<(Extraction, Option<Arc<OpenCopy>>), &'static str> {
        let stale = self.make_room()?;
        self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok((Extraction(self.1.clone()), stale))
    }

    fn reserve(&mut self, copy: Arc<OpenCopy>) -> Result<Option<Arc<OpenCopy>>, &'static str> {
        if let Some(entry) = self.0.iter_mut().find(|e| Arc::ptr_eq(&e.copy, &copy)) {
            entry.pending += 1;
            return Ok(None);
        }
        let evicted = self.make_room()?;
        self.0.push_back(Retained {
            copy,
            launched: None,
            pending: 1,
        });
        Ok(evicted)
    }

    fn finish(&mut self, copy: &Arc<OpenCopy>, success: bool) {
        let Some(index) = self.0.iter().position(|e| Arc::ptr_eq(&e.copy, copy)) else {
            return;
        };
        let Some(mut entry) = self.0.remove(index) else {
            return;
        };
        entry.pending -= 1;
        if success {
            entry.launched = Some(Instant::now());
            self.0.push_back(entry);
        } else if entry.pending != 0 || entry.launched.is_some() {
            self.0.insert(index, entry);
        }
    }
}

#[cfg(test)]
#[derive(Default)]
struct ExtractionGate(Option<futures::channel::oneshot::Receiver<()>>);
#[cfg(test)]
impl gpui_kit::Global for ExtractionGate {}

impl Pane {
    pub(super) fn open_member(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.member_task.is_some() {
            cx.emit(PaneEvent::Failed(
                "An archive member is already opening. Try again shortly.".into(),
            ));
            return;
        }
        let copies = cx.default_global::<Copies>();
        let prior = copies
            .0
            .iter()
            .rev()
            .find(|entry| entry.copy.source == path)
            .map(|entry| entry.copy.clone());
        let cancel = self.cancel.clone();
        let generation = self.generation;
        let isolated = self.isolate_reads(cx);
        #[cfg(test)]
        let gate = cx.default_global::<ExtractionGate>().0.take();
        self.member_task = Some(cx.spawn(async move |this, cx| {
            let result = async {
                if let Some(prior) = prior
                    && let Some(copy) = cx
                        .background_spawn(read_location(isolated, move || {
                            Ok(prior.current().then_some(prior))
                        }))
                        .await?
                {
                    return Ok((copy, None));
                }
                let (ticket, evicted) = cx
                    .update(|cx| cx.default_global::<Copies>().begin())
                    .map_err(file_explorer_fs::FsError::InvalidName)?;
                cx.background_spawn(async move {
                    drop(evicted);
                    #[cfg(test)]
                    if let Some(gate) = gate {
                        let _ = gate.await;
                    }
                    read_location(isolated, move || {
                        file_explorer_fs::archive::open_member(&path, &cancel)
                            .map(|copy| (Arc::new(copy), Some(ticket)))
                    })
                    .await
                })
                .await
            }
            .await;
            let mut result = Some(result);
            this.update(cx, |pane, cx| {
                if generation != pane.generation {
                    return;
                }
                pane.member_task = None;
                let (copy, ticket) = match result.take().expect("single update") {
                    Ok(copy) => copy,
                    Err(error) => {
                        cx.emit(PaneEvent::Failed(format!(
                            "Cannot open archive member. {error}"
                        )));
                        return;
                    }
                };
                // Convert the reservation to a retained copy in this UI update.
                drop(ticket);
                match cx.default_global::<Copies>().reserve(copy.clone()) {
                    Ok(Some(stale)) => cx.background_spawn(async move { drop(stale) }).detach(),
                    Ok(None) => {}
                    Err(message) => {
                        cx.background_spawn(async move { drop(copy) }).detach();
                        cx.emit(PaneEvent::Failed(message.into()));
                        return;
                    }
                }
                let launch = desktop_actions::launch_copy(copy.path.clone(), cx);
                cx.spawn(async move |this, cx| {
                    let result = launch.await;
                    cx.update(|cx| cx.default_global::<Copies>().finish(&copy, result.is_ok()));
                    if let Err(error) = result {
                        this.update(cx, |pane, cx| {
                            if pane.generation == generation {
                                cx.emit(PaneEvent::Failed(format!(
                                    "Cannot open archive member {}. {error}",
                                    copy.source.display()
                                )));
                            }
                        })
                        .ok();
                    }
                    cx.background_spawn(async move { drop(copy) }).detach();
                })
                .detach();
            })
            .ok();
            if let Some(orphan) = result {
                cx.background_spawn(async move { drop(orphan) }).detach();
            }
        }));
    }
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../tests/common/archive_fixture.rs"]
mod archive_fixture;

#[cfg(test)]
mod tests {
    use super::{Copies, ExtractionGate, archive_fixture::Format};
    use crate::{LaunchRecorder, Workspace, pane::LiveRefresh};
    use gpui_kit::{AppContext as _, TestAppContext, base::Root};

    #[test]
    fn in_flight_extractions_use_capacity_until_cancelled() {
        let mut copies = Copies::default();
        let mut slots: Vec<_> = (0..super::MAX_COPIES)
            .map(|_| copies.begin().unwrap())
            .collect();
        assert!(copies.begin().is_err());
        slots.pop();
        assert!(copies.begin().is_ok());
    }

    #[gpui_kit::test]
    fn failed_dispatch_frees_the_copy_and_closing_a_tab_cancels_pending_extraction(
        cx: &mut TestAppContext,
    ) {
        let home = tempfile::tempdir().unwrap();
        Format::Zip.write(home.path());
        let archive = home.path().join(Format::Zip.name());
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(LiveRefresh(false));
        });
        let mut ws = None;
        let (_, cx) = cx.add_window_view(|w, cx| {
            let view = cx.new(|cx| Workspace::new(archive, w, cx));
            ws = Some(view.clone());
            Root::new(view, w, cx)
        });
        let ws = ws.unwrap();
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        cx.simulate_keystrokes("end enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(cx.global::<Copies>().0.is_empty());
            let panel = ws.read(cx).active_panel().read(cx);
            let error = panel.action_error().unwrap();
            assert!(
                error.contains("license.txt") && error.contains("Cannot open archive member"),
                "{error}"
            );
        });

        cx.simulate_keystrokes("ctrl-t");
        cx.run_until_parked();
        let (release, gate) = futures::channel::oneshot::channel();
        let (pane, recorder) = cx.update(|_, cx| {
            cx.set_global(ExtractionGate(Some(gate)));
            (
                ws.read(cx).active_pane(cx).downgrade(),
                LaunchRecorder::install(cx),
            )
        });
        cx.simulate_keystrokes("end enter");
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert!(cx.global::<ExtractionGate>().0.is_none());
            assert!(pane.upgrade().unwrap().read(cx).member_task.is_some());
        });
        cx.simulate_keystrokes("ctrl-w");
        cx.run_until_parked();
        assert!(pane.upgrade().is_none());
        let _ = release.send(());
        cx.run_until_parked();
        assert!(recorder.take().is_empty());
        cx.update(|_, cx| {
            assert_eq!(
                cx.global::<Copies>()
                    .1
                    .load(std::sync::atomic::Ordering::Acquire),
                0
            )
        });
        cx.simulate_keystrokes("end enter");
        cx.run_until_parked();
        assert_eq!(recorder.take().len(), 1);
    }
}
