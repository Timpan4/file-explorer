use super::*;
use file_explorer_fs::properties::Identity;
use gpui_kit as gpui;

/// An inspector button acts on what the user saw, including its identity.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = file_list, no_register, no_json)]
pub(crate) struct EditDisplayedMode {
    pub path: PathBuf,
    pub identity: Identity,
    pub executable: bool,
}
use file_explorer_fs::properties::sha256;
use gpui_kit::ClipboardItem;

#[derive(Default)]
pub(super) struct ChecksumState {
    pub(super) requested: bool,
    pub(super) copy: Option<Identity>,
    expected: Option<Identity>,
    task: Option<Task<()>>,
    result: Option<Result<String, String>>,
}

impl ChecksumState {
    pub(super) fn restart(&self) -> Self {
        Self {
            requested: self.requested || self.task.is_some(),
            copy: self.copy,
            expected: self.expected,
            ..Default::default()
        }
    }
}

impl Inspector {
    pub fn checksum(&self) -> Option<&str> {
        self.checksum.result.as_ref()?.as_deref().ok()
    }

    pub(super) fn hash_displayed(
        &mut self,
        path: &Path,
        identity: Identity,
        cx: &mut Context<Self>,
    ) {
        if self.checksum.task.is_some()
            || !matches!(&self.target,Target::One(request) if request.path==path)
        {
            return;
        }
        self.checksum.expected = Some(identity);
        self.request_hash(cx);
    }

    pub(crate) fn request_hash(&mut self, cx: &mut Context<Self>) {
        if self.checksum.task.is_some() {
            return;
        }
        let copy = self.checksum.copy.take().or_else(|| {
            self.checksum()?;
            self.snapshot.as_ref()?.details.as_ref()?.identity
        });
        if self.loading {
            self.checksum.copy = copy;
            self.checksum.requested = true;
            return;
        }
        let expected = self.checksum.expected.take();
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let Some(details) = &snapshot.details else {
            return;
        };
        let Some(identity) = details.identity else {
            return;
        };
        if details.kind != InspectKind::File {
            return;
        }
        if expected.is_some_and(|old| old != identity) {
            self.checksum.result = Some(Err(format!(
                "Cannot hash {}. The displayed file changed. Try again.",
                snapshot.path.display()
            )));
            cx.notify();
            return;
        }
        self.checksum.expected = expected;
        let copy = copy.filter(|original| *original == identity);
        let path = snapshot.path.clone();
        let cancel = self.cancel.clone();
        let work = cx.background_spawn(async move {
            sha256(&path, identity, &cancel)
                .map_err(|e| format!("Cannot hash {}. {e}", path.display()))
        });
        self.checksum.copy = copy;
        self.checksum.result = None;
        self.checksum.task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                this.checksum.task = None;
                this.checksum.copy = None;
                this.checksum.expected = None;
                if copy.is_some()
                    && let Ok(value) = &result
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                }
                this.checksum.result = Some(result);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub(super) fn property_actions(
        &self,
        path: &Path,
        identity: Identity,
        details: &Details,
        cx: &Context<Self>,
    ) -> Div {
        let edit = EditDisplayedMode {
            path: path.to_owned(),
            identity,
            executable: false,
        };
        let toggle = EditDisplayedMode {
            executable: true,
            ..edit.clone()
        };
        let displayed = path.to_owned();
        let hash_label = if self.checksum.task.is_some() {
            "Hashing…"
        } else if self.checksum().is_some() {
            "Copy hash"
        } else {
            "SHA-256"
        };
        let row = div()
            .flex()
            .gap_1()
            .items_center()
            .child(
                Button::new("edit-permissions")
                    .xsmall()
                    .ghost()
                    .label("Permissions")
                    .on_click(move |_, window, cx| window.dispatch_action(edit.boxed_clone(), cx)),
            )
            .when(details.kind == InspectKind::File, |row| {
                row.child(
                    div()
                        .debug_selector(|| "toggle-owner-execute".into())
                        .child(
                            Button::new("toggle-owner-execute")
                                .xsmall()
                                .ghost()
                                .label(if details.mode.is_some_and(|m| m & 0o100 != 0) {
                                    "Remove +x"
                                } else {
                                    "Add +x"
                                })
                                .tooltip("Toggle execute permission for the owner")
                                .on_click(move |_, window, cx| {
                                    window.dispatch_action(toggle.boxed_clone(), cx)
                                }),
                        ),
                )
                .child(
                    Button::new("checksum")
                        .xsmall()
                        .ghost()
                        .label(hash_label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hash_displayed(&displayed, identity, cx)
                        })),
                )
            });
        div().flex().flex_col().mt_1().child(row).when_some(
            self.checksum.result.as_ref(),
            |div, result| {
                let value = match result {
                    Ok(hash) => format!("{}\n{}", &hash[..32], &hash[32..]),
                    Err(message) => message.clone(),
                };
                div.child(
                    gpui_kit::div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(value),
                )
            },
        )
    }
}
