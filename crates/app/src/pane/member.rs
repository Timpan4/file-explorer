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
struct Copies(VecDeque<Retained>);
impl gpui_kit::Global for Copies {}

impl Copies {
    fn evictable(&self) -> Option<usize> {
        self.0.iter().position(|entry| {
            entry.pending == 0
                && entry
                    .launched
                    .is_some_and(|at| at.elapsed() >= MIN_RETENTION)
        })
    }

    fn full(&self) -> bool {
        self.0.len() >= MAX_COPIES && self.evictable().is_none()
    }

    fn reserve(&mut self, copy: Arc<OpenCopy>) -> Result<Option<Arc<OpenCopy>>, &'static str> {
        if let Some(entry) = self.0.iter_mut().find(|e| Arc::ptr_eq(&e.copy, &copy)) {
            entry.pending += 1;
            return Ok(None);
        }
        let evicted = if self.0.len() >= MAX_COPIES {
            self.0
                .remove(self.evictable().ok_or(FULL)?)
                .map(|entry| entry.copy)
        } else {
            None
        };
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
        let full = copies.full();
        let cancel = self.cancel.clone();
        let generation = self.generation;
        let isolated = self.isolate_reads(cx);
        #[cfg(test)]
        let gate = cx.default_global::<ExtractionGate>().0.take();
        let task = cx.background_spawn(async move {
            #[cfg(test)]
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            read_location(isolated, move || {
                if let Some(prior) = prior
                    && prior.current()
                {
                    return Ok(prior);
                }
                if full {
                    return Err(file_explorer_fs::FsError::InvalidName(FULL));
                }
                file_explorer_fs::archive::open_member(&path, &cancel).map(Arc::new)
            })
            .await
        });
        self.member_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |pane, cx| {
                if generation != pane.generation {
                    return;
                }
                pane.member_task = None;
                let copy = match result {
                    Ok(copy) => copy,
                    Err(error) => {
                        cx.emit(PaneEvent::Failed(format!(
                            "Cannot open archive member. {error}"
                        )));
                        return;
                    }
                };
                // Another window may have launched a copy during extraction.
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
        cx.simulate_keystrokes("end enter");
        cx.run_until_parked();
        assert_eq!(recorder.take().len(), 1);
    }
}
