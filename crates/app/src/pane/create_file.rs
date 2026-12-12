use super::Pane;
use file_explorer_fs::{self as fs, FsError};
use gpui_kit::{AppContext as _, Context, Task, Window};
use std::ffi::OsString;
use std::path::Path;

impl Pane {
    /// Creates an empty file, selects it once listed, and starts inline rename.
    pub fn create_file(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<String, FsError>> {
        self.create_entry(fs::create_file, window, cx)
    }

    pub(super) fn create_entry(
        &mut self,
        create: fn(&Path) -> Result<String, FsError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<String, FsError>> {
        if self.is_showing_previous_folder() {
            let reason = if self.is_loading() {
                "wait for the destination to finish loading"
            } else {
                "destination unavailable, retry with F5"
            };
            return Task::ready(Err(std::io::Error::other(format!(
                "Cannot create in {}. {reason}",
                self.dir().display()
            ))
            .into()));
        }
        // The new entry must be visible for its inline rename to show.
        self.set_filter("", cx);
        let dir = self.dir().to_path_buf();
        let window = window.window_handle();
        let queue = crate::Workspace::shared_queue(cx);
        cx.spawn(async move |this, cx| {
            let (name, edit) = {
                let dir = dir.clone();
                cx.background_spawn(async move {
                    let name = create(&dir)?;
                    let edit = fs::recovery::EntryEdit::record(&dir.join(&name), None);
                    Ok::<_, FsError>((name, edit))
                })
                .await?
            };
            if let Some(queue) = queue {
                queue.update(cx, |queue, cx| queue.record_edit(edit, cx));
            }
            this.update(cx, |pane, cx| {
                if pane.dir() == dir {
                    let raw_name = OsString::from(&name);
                    pane.select_after_load = Some(raw_name.clone());
                    pane.rename_after_load = Some((raw_name, window));
                    pane.refresh(cx);
                }
            })
            .ok();
            Ok(name)
        })
    }
}
