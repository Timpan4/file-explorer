use super::*;
use file_explorer_fs::archive::OpenCopy;
use std::collections::VecDeque;

const MAX_COPIES: usize = 16;
const MIN_RETENTION: Duration = Duration::from_secs(60);
const FULL: &str = "16 archive copies are in use. Try again in a minute.";

// A successful desktop dispatch can return before the receiving application
// has opened the file. Keep launched copies independent of tab lifetime.
#[derive(Default)]
struct Copies(VecDeque<(Instant, Arc<OpenCopy>)>);
impl gpui_kit::Global for Copies {}

impl Copies {
    fn full(&self) -> bool {
        self.0.len() >= MAX_COPIES
            && self
                .0
                .front()
                .is_some_and(|(at, _)| at.elapsed() < MIN_RETENTION)
    }

    fn retain(&mut self, copy: Arc<OpenCopy>) -> Result<Option<Arc<OpenCopy>>, &'static str> {
        self.0.retain(|(_, entry)| !Arc::ptr_eq(entry, &copy));
        if self.full() {
            return Err(FULL);
        }
        let evicted = if self.0.len() >= MAX_COPIES {
            self.0.pop_front().map(|(_, entry)| entry)
        } else {
            None
        };
        self.0.push_back((Instant::now(), copy));
        Ok(evicted)
    }
}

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
            .find(|(_, copy)| copy.source == path)
            .map(|(_, copy)| copy.clone());
        let full = copies.full();
        let cancel = self.cancel.clone();
        let generation = self.generation;
        let task = cx.background_spawn(read_location(self.isolate_reads(cx), move || {
            if let Some(prior) = prior
                && prior.current()
            {
                return Ok(prior);
            }
            if full {
                return Err(file_explorer_fs::FsError::InvalidName(FULL));
            }
            file_explorer_fs::archive::open_member(&path, &cancel).map(Arc::new)
        }));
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
                match cx.default_global::<Copies>().retain(copy.clone()) {
                    Ok(Some(stale)) => cx.background_spawn(async move { drop(stale) }).detach(),
                    Ok(None) => {}
                    Err(message) => {
                        cx.background_spawn(async move { drop(copy) }).detach();
                        cx.emit(PaneEvent::Failed(message.into()));
                        return;
                    }
                }
                desktop_actions::launch(DesktopLaunch::Default(copy.path.clone()), cx)
                    .detach_and_log_err(cx);
            })
            .ok();
        }));
    }
}
