use super::{
    sheet::{Answer, Content},
    *,
};
use crate::file_ops::Work;
use file_explorer_fs::properties::Permissions;

impl Workspace {
    pub(super) fn edit_mode(
        &mut self,
        executable: bool,
        displayed: Option<&crate::inspector::EditDisplayedMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.permission_read.is_some() || self.file_ops.read(cx).is_busy() {
            return;
        }
        let pane = self.active_pane(cx);
        let state = pane.read(cx);
        if state.selection().len() > 1 || state.active_archive_entry().is_some() {
            return;
        }
        let Some(path) = state.active_target_path() else {
            return;
        };
        if displayed.is_some_and(|entry| entry.path != path) {
            return;
        }
        let source = path.clone();
        let expected = displayed.map(|entry| entry.identity);
        let read = cx.background_spawn(async move { Permissions::read_expected(source, expected) });
        self.permission_read = Some(cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            this.update_in(cx, |this, window, cx| {
                this.permission_read = None;
                if this.overlay.is_some()
                    || this.active_pane(cx) != pane
                    || pane.read(cx).selection().len() > 1
                    || pane.read(cx).active_archive_entry().is_some()
                    || pane.read(cx).active_target_path().as_ref() != Some(&path)
                {
                    return;
                }
                let entry = match result {
                    Ok(entry) => entry,
                    Err(error) => {
                        this.sheet(
                            format!("Cannot edit {}. {error}", path.display()),
                            Content::Choices(vec!["Dismiss".into()]),
                            window,
                            cx,
                            |_, _, _, _| {},
                        );
                        return;
                    }
                };
                if executable {
                    match entry.toggle_executable() {
                        Ok(mode) => this
                            .file_ops
                            .update(cx, |q, cx| q.work(Work::Permissions(entry, mode), cx)),
                        Err(error) => this.sheet(
                            error.to_string(),
                            Content::Choices(vec!["Dismiss".into()]),
                            window,
                            cx,
                            |_, _, _, _| {},
                        ),
                    }
                } else {
                    this.mode_sheet(entry, false, window, cx);
                }
            })
            .ok();
        }));
    }

    fn mode_sheet(
        &mut self,
        entry: Permissions,
        invalid: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = if invalid {
            "Enter three digits from 0 to 7 for"
        } else {
            "Permissions for"
        };
        self.sheet(
            format!("{label} {}", entry.path.display()),
            Content::Input {
                placeholder: "Three octal digits, e.g. 644".into(),
                initial: format!("{:03o}", entry.mode()),
                masked: false,
            },
            window,
            cx,
            move |this, answer, window, cx| {
                let Answer::Text(value) = answer else {
                    return;
                };
                if value.len() == 3
                    && value.bytes().all(|b| matches!(b, b'0'..=b'7'))
                    && let Ok(mode) = u32::from_str_radix(value, 8)
                {
                    this.file_ops
                        .update(cx, |q, cx| q.work(Work::Permissions(entry, mode), cx));
                } else {
                    this.mode_sheet(entry, true, window, cx);
                }
            },
        );
    }
}
