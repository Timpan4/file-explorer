use super::{
    sheet::{Answer, Content},
    *,
};
use crate::devices::{self, Action, Device, Event, Field, Response};
use file_explorer_core::clipboard_formats::decode_uri;

struct Prompt {
    serial: u64,
    executor: gpui_kit::BackgroundExecutor,
    message: String,
    commands: Option<async_channel::Sender<Action>>,
    fields: std::vec::IntoIter<Field>,
    values: Response,
}

fn deliver(
    sender: async_channel::Sender<Action>,
    action: Action,
    executor: &gpui_kit::BackgroundExecutor,
) {
    // The device helper waits for this response before completing. Wait for
    // space asynchronously, including when a dismissed prompt is being dropped.
    if let Err(async_channel::TrySendError::Full(action)) = sender.try_send(action) {
        executor
            .spawn(async move {
                let _ = sender.send(action).await;
            })
            .detach();
    }
}

impl Prompt {
    fn reply(&mut self, values: Option<Response>) {
        if let Some(sender) = self.commands.take() {
            deliver(
                sender,
                Action::Respond {
                    serial: self.serial,
                    values,
                },
                &self.executor,
            );
        }
    }
}

impl Drop for Prompt {
    fn drop(&mut self) {
        self.reply(None);
    }
}

#[derive(Default)]
pub(super) struct Volumes {
    commands: Option<async_channel::Sender<Action>>,
    drives: Vec<Device>,
    challenge: Option<(u64, gpui_kit::EntityId)>,
    pub(super) mounts: Option<Vec<file_explorer_core::state::MountHint>>,
    pub(super) generation: u64,
    pub(super) pending: Option<gpui_kit::WeakEntity<Panel>>,
    task: Option<Task<()>>,
    refresh: Option<Task<()>>,
}

impl Workspace {
    pub(super) fn start_volumes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload_places(cx);
        if cx.try_global::<devices::Enabled>().is_none() {
            return;
        }
        let (commands, events) = devices::start();
        self.volumes.commands = Some(commands);
        self.volumes.task = Some(cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this
                    .update_in(cx, |this, window, cx| this.device_event(event, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn reload_places(&mut self, cx: &mut Context<Self>) {
        self.volumes.generation += 1;
        let isolate = cx.has_global::<devices::Enabled>();
        let task = cx.background_spawn(crate::pane::read_location(isolate, || Ok(places())));
        self.volumes.refresh = Some(cx.spawn(async move |this, cx| {
            let Ok(mut rows) = task.await else { return };
            this.update(cx, |this, cx| {
                for drive in &this.volumes.drives {
                    if let Some(path) = drive
                        .location
                        .as_ref()
                        .and_then(|s| decode_uri(s.as_bytes()))
                        && !rows.iter().any(|r| r.path == path)
                    {
                        rows.push(Place {
                            label: drive.label.clone(),
                            path,
                            kind: PlaceKind::Mount,
                        });
                    }
                }
                this.places = rows;
                this.read_usage(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    fn set_drives(&mut self, drives: Vec<Device>, cx: &mut Context<Self>) {
        devices::Drives::update(&drives, cx);
        let mounts: Vec<_> = drives
            .iter()
            .filter_map(|drive| {
                let root = decode_uri(drive.location.as_ref()?.as_bytes())?;
                if !root.is_absolute() || root.parent().is_none() {
                    return None;
                }
                Some(file_explorer_core::state::MountHint {
                    root,
                    uuid: drive.uuid.clone().filter(|id| !id.trim().is_empty()),
                })
            })
            .collect();
        for slot in &self.panels {
            let panes = slot.panel.read(cx).panes().cloned().collect::<Vec<_>>();
            for pane in panes {
                pane.update(cx, |pane, cx| pane.sync_mount(&mounts, cx));
            }
        }
        // A mount point can be immediately reused. Only a known matching
        // volume may inherit the previous reading while the next probe runs.
        self.usage.retain(|path, _| {
            let previous = self
                .volumes
                .mounts
                .as_deref()
                .unwrap_or_default()
                .iter()
                .find(|m| m.root == *path);
            let current = mounts.iter().find(|m| m.root == *path);
            match (previous, current) {
                (Some(a), Some(b)) => a.uuid.is_some() && a.uuid == b.uuid,
                _ => false,
            }
        });
        self.volumes.mounts = Some(mounts);
        self.volumes.drives = drives;
        self.remember_session(cx);
        self.refresh_bookmarks(cx);
        self.reload_places(cx);
    }

    fn device_event(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::List(drives) => {
                self.set_drives(drives, cx);
            }
            Event::Withdraw(serial) => self.dismiss_challenge(Some(serial), window, cx),
            Event::Complete(result) => {
                self.dismiss_challenge(None, window, cx);
                let origin = self.volumes.pending.take();
                match result {
                    Ok(Some(uri)) => {
                        if let Some(path) = decode_uri(uri.as_bytes())
                            && let Some(panel) = origin.and_then(|panel| panel.upgrade())
                            && self.panels.iter().any(|slot| slot.panel == panel)
                        {
                            if self.active_panel() == &panel {
                                panel.update(cx, |panel, cx| panel.open_tab(path, window, cx));
                            } else {
                                let pane = cx.new(|cx| Pane::new_deferred(path, cx));
                                if let Some(mounts) = &self.volumes.mounts {
                                    pane.update(cx, |p, cx| p.sync_mount(mounts, cx));
                                }
                                panel.update(cx, |panel, cx| {
                                    panel.append_background(pane, window, cx);
                                });
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        self.device_error(format!("Cannot open or change drive. {error}"), cx)
                    }
                }
            }
            Event::Stopped(error) => {
                self.dismiss_challenge(None, window, cx);
                self.volumes.pending = None;
                self.volumes.commands = None;
                self.set_drives(Vec::new(), cx);
                self.device_error(format!("Cannot monitor drives. {error}"), cx);
            }
            Event::Prompt {
                serial,
                message,
                fields,
            } => {
                if let Some(commands) = self.volumes.commands.clone() {
                    let pending = Prompt {
                        serial,
                        executor: cx.background_executor().clone(),
                        message,
                        commands: Some(commands),
                        fields: fields.into_iter(),
                        values: Response::default(),
                    };
                    if !self.overlay_open() {
                        self.prompt_device(pending, window, cx);
                    }
                }
            }
        }
        cx.notify();
    }

    fn dismiss_challenge(
        &mut self,
        serial: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((active, id)) = self.volumes.challenge else {
            return;
        };
        if serial.is_some_and(|serial| serial != active) {
            return;
        }
        self.volumes.challenge = None;
        if self
            .overlay
            .as_ref()
            .is_some_and(|overlay| overlay.view.entity_id() == id)
        {
            self.overlay = None;
            self.focus_list(window, cx);
        }
    }

    fn prompt_device(&mut self, mut prompt: Prompt, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = prompt.fields.next() else {
            let values = std::mem::take(&mut prompt.values);
            prompt.reply(Some(values));
            return;
        };
        let input = |hint: &str, value: String, masked| Content::Input {
            placeholder: hint.to_owned(),
            initial: value,
            masked,
        };
        let (label, content) = match &field {
            Field::Access { registered } => {
                let mut options = vec!["Cancel".to_owned(), "Guest".to_owned()];
                if *registered {
                    options.push("Registered user".to_owned());
                }
                ("Connect as", Content::Choices(options))
            }
            Field::User(value) => ("Username", input("Username", value.clone(), false)),
            Field::Domain(value) => ("Domain", input("Domain", value.clone(), false)),
            Field::Password => ("Password", input("Password", String::new(), true)),
            Field::Question(choices) => {
                // Never preselect an answer supplied by the remote service.
                let mut labels = vec!["Cancel".to_owned()];
                labels.extend(choices.iter().cloned());
                ("Confirm", Content::Choices(labels))
            }
        };
        let title = format!("{label}    ·    {}", prompt.message);
        let serial = prompt.serial;
        self.sheet(title, content, window, cx, move |this, answer, w, cx| {
            this.volumes.challenge = None;
            match (answer, field) {
                (Answer::Row(1), Field::Access { .. }) => {
                    prompt.values.guest = true;
                    let values = std::mem::take(&mut prompt.values);
                    prompt.reply(Some(values));
                    return;
                }
                (Answer::Row(2), Field::Access { registered: true }) => {}
                (Answer::Text(value), Field::User(_)) => prompt.values.user = Some(value.clone()),
                (Answer::Text(value), Field::Domain(_)) => {
                    prompt.values.domain = Some(value.clone())
                }
                (Answer::Text(value), Field::Password) => {
                    prompt.values.password = Some(value.clone())
                }
                (Answer::Row(index), Field::Question(choices))
                    if *index > 0 && *index <= choices.len() =>
                {
                    prompt.values.choice = Some((*index - 1) as i32)
                }
                _ => return,
            }
            this.prompt_device(prompt, w, cx);
        });
        self.volumes.challenge = self
            .overlay
            .as_ref()
            .map(|overlay| (serial, overlay.view.entity_id()));
    }

    fn device_error(&self, message: String, cx: &mut Context<Self>) {
        self.active_panel()
            .update(cx, |p, cx| p.show_action_error(message, cx));
    }

    fn request_drive(&mut self, origin: &Entity<Panel>, action: Action, cx: &mut Context<Self>) {
        if self.volumes.pending.is_some()
            || self.file_ops.read(cx).is_busy()
                && matches!(action, Action::Eject(_) | Action::Unmount(_))
        {
            self.device_error("Wait for the current operation to finish first".into(), cx);
        } else if self
            .volumes
            .commands
            .as_ref()
            .is_some_and(|tx| tx.try_send(action).is_ok())
        {
            self.volumes.pending = Some(origin.downgrade());
            cx.notify();
        } else {
            self.device_error("Drive service unavailable".into(), cx);
        }
    }

    pub(super) fn connect(&mut self, origin: &Entity<Panel>, uri: String, cx: &mut Context<Self>) {
        if let Err(message) = devices::validate_remote(&uri) {
            self.device_error(message, cx);
            return;
        }
        self.request_drive(origin, Action::Connect(uri), cx);
    }

    pub(super) fn ask_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sheet(
            "Connect to server",
            Content::Input {
                placeholder: "sftp://user@host/path or smb://host/share".into(),
                initial: String::new(),
                masked: false,
            },
            window,
            cx,
            |this, answer, _, cx| {
                if let Answer::Text(uri) = answer {
                    this.connect(&this.active_panel().clone(), uri.trim().to_owned(), cx)
                }
            },
        );
    }

    pub(super) fn manage_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.volumes.pending.is_some() {
            self.sheet(
                "Drive operation in progress",
                Content::Choices(vec!["Keep waiting".into(), "Cancel operation".into()]),
                window,
                cx,
                |this, answer, _, cx| {
                    if matches!(answer, Answer::Row(1))
                        && let Some(commands) = &this.volumes.commands
                    {
                        deliver(commands.clone(), Action::Cancel, cx.background_executor());
                    }
                },
            );
            return;
        }
        let mut rows = vec!["Connect to server…".to_string()];
        let mut actions = Vec::new();
        for drive in &self.volumes.drives {
            for (supported, label, action) in [
                (drive.mount, "Mount", Action::Mount(drive.id.clone())),
                (drive.unmount, "Unmount", Action::Unmount(drive.id.clone())),
                (drive.eject, "Eject", Action::Eject(drive.id.clone())),
            ] {
                if supported {
                    rows.push(format!("{label}    {}", drive.label));
                    actions.push(action);
                }
            }
        }
        self.sheet(
            "Drives and servers",
            Content::Choices(rows),
            window,
            cx,
            move |this, answer, window, cx| match answer {
                Answer::Row(0) => this.ask_server(window, cx),
                Answer::Row(i) => {
                    if let Some(action) = actions.into_iter().nth(i - 1) {
                        this.request_drive(&this.active_panel().clone(), action, cx);
                    }
                }
                _ => {}
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, base::Root};
    #[gpui_kit::test]
    fn only_the_original_drive_revives_an_offline_tab(cx: &mut TestAppContext) {
        use file_explorer_core::clipboard_formats::file_uri;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::write(root.join("old"), b"data").unwrap();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let (ws, cx) = cx.add_window_view(|window, cx| Workspace::new(root.to_owned(), window, cx));
        cx.run_until_parked();
        let pane = cx.update(|_, cx| ws.read(cx).active_pane(cx));
        let drives = |id: Option<&str>, cx: &mut gpui_kit::VisualTestContext| {
            let list = id
                .into_iter()
                .map(|uuid| Device {
                    id: "local".into(),
                    uuid: Some(uuid.into()),
                    label: "Drive".into(),
                    identity: None,
                    location: Some(file_uri(root).unwrap()),
                    mount: false,
                    unmount: true,
                    eject: true,
                })
                .collect();
            cx.update(|window, cx| {
                ws.update(cx, |ws, cx| ws.device_event(Event::List(list), window, cx))
            });
            cx.run_until_parked();
        };
        drives(Some("first"), cx);
        cx.update(|_, cx| pane.update(cx, |p, cx| p.select_all(cx)));
        cx.update(|_, cx| assert_eq!(pane.read(cx).selected_paths(), [root.join("old")]));
        cx.update(|window, cx| {
            ws.update(cx, |ws, cx| {
                ws.device_event(Event::Stopped("lost monitor".into()), window, cx)
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            let p = pane.read(cx);
            assert!(p.is_showing_previous_folder());
            assert!(p.selected_paths().is_empty());
        });
        std::fs::write(root.join("replacement"), b"").unwrap();
        drives(Some("second"), cx);
        cx.update(|_, cx| pane.update(cx, Pane::refresh));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let p = pane.read(cx);
            assert!(p.is_showing_previous_folder());
            assert!(p.warning().unwrap().contains("reconnect"));
            assert!(p.selected_paths().is_empty());
            assert!(p.archive_action_error("New folder", root).is_some());
            assert_eq!(p.entries().len(), 1);
        });
        std::fs::write(root.join("old"), b"replaced while offline").unwrap();
        drives(Some("first"), cx);
        cx.update(|_, cx| {
            let p = pane.read(cx);
            assert!(!p.is_showing_previous_folder());
            assert_eq!(p.entries().len(), 2);
            assert!(p.selected_paths().is_empty());
        });
    }

    #[gpui_kit::test]
    fn capacity_is_retained_only_for_the_same_volume(cx: &mut TestAppContext) {
        use file_explorer_core::clipboard_formats::file_uri;
        let temp = tempfile::tempdir().unwrap();
        let mount = temp.path().join("disk");
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let (ws, cx) =
            cx.add_window_view(|window, cx| Workspace::new(temp.path().into(), window, cx));
        let drive = |id: &str| Device {
            id: "same".into(),
            label: "Drive".into(),
            identity: None,
            location: Some(file_uri(&mount).unwrap()),
            uuid: Some(id.into()),
            mount: false,
            unmount: true,
            eject: false,
        };
        ws.update(cx, |ws, cx| {
            ws.set_drives(vec![drive("first")], cx);
            ws.usage.insert(mount.clone(), Usage { total: 10, free: 7 });
            ws.set_drives(vec![drive("first")], cx);
            assert_eq!(ws.usage[&mount].free, 7);
            ws.set_drives(vec![drive("next")], cx);
            assert!(!ws.usage.contains_key(&mount));
        });
    }

    #[gpui_kit::test]
    fn a_connection_returns_to_its_original_split_without_stealing_focus(cx: &mut TestAppContext) {
        use file_explorer_core::clipboard_formats::file_uri;
        let temp = tempfile::tempdir().unwrap();
        let mounted = temp.path().join("remote");
        std::fs::create_dir(&mounted).unwrap();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let (ws, cx) = cx.add_window_view(|w, cx| Workspace::new(temp.path().to_owned(), w, cx));
        cx.update(|w, _| w.activate_window());
        cx.run_until_parked();
        let (tx, rx) = async_channel::bounded(2);
        let origin = cx.update(|_, cx| {
            ws.update(cx, |ws, cx| {
                let origin = ws.active_panel().clone();
                ws.volumes.commands = Some(tx);
                ws.connect(&origin, "sftp://test.invalid/folder".into(), cx);
                origin
            })
        });
        assert!(matches!(rx.try_recv(), Ok(Action::Connect(_))));
        cx.simulate_keystrokes("ctrl-alt-right");
        cx.run_until_parked();
        let active = cx.update(|_, cx| ws.read(cx).active_panel().clone());
        assert_ne!(active, origin);
        cx.update(|w, cx| {
            ws.update(cx, |ws, cx| {
                ws.device_event(
                    Event::Complete(Ok(Some(file_uri(&mounted).unwrap()))),
                    w,
                    cx,
                )
            })
        });
        cx.run_until_parked();
        cx.update(|_, cx| {
            assert_eq!(ws.read(cx).active_panel(), &active);
            assert_eq!(active.read(cx).tab_count(), 1);
            assert_eq!(origin.read(cx).tab_count(), 2);
            assert_eq!(
                origin.read(cx).panes().last().unwrap().read(cx).dir(),
                mounted
            );
        });
    }

    #[gpui_kit::test]
    fn full_command_queue_does_not_drop_challenge_answers_or_cancellation(cx: &mut TestAppContext) {
        for submit in [false, true] {
            let (send, receive) = async_channel::bounded(1);
            send.try_send(Action::Refresh).ok().unwrap();
            let mut prompt = Prompt {
                serial: 7,
                executor: cx.executor().clone(),
                message: String::new(),
                commands: Some(send),
                fields: vec![].into_iter(),
                values: Response::default(),
            };
            if submit {
                prompt.reply(Some(Response::default()));
            }
            drop(prompt);
            cx.run_until_parked();
            assert!(matches!(receive.try_recv(), Ok(Action::Refresh)));
            cx.run_until_parked();
            assert!(
                matches!(receive.try_recv(), Ok(Action::Respond {serial:7,values}) if values.is_some()==submit)
            );
            assert!(receive.try_recv().is_err());
        }
    }

    #[gpui_kit::test]
    fn only_a_matching_withdrawal_closes_the_drive_sheet(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let mut ws = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Workspace::new(dir.path().to_owned(), window, cx));
            ws = Some(view.clone());
            Root::new(view, window, cx)
        });
        let (tx, _rx) = async_channel::bounded(4);
        cx.update(|window, cx| {
            ws.unwrap().update(cx, |ws, cx| {
                ws.volumes.commands = Some(tx);
                ws.device_event(
                    Event::Prompt {
                        serial: 9,
                        message: "Test".into(),
                        fields: vec![Field::Access { registered: false }],
                    },
                    window,
                    cx,
                );
                ws.device_event(Event::Withdraw(8), window, cx);
                assert!(ws.sheet_open());
                ws.device_event(Event::Withdraw(9), window, cx);
                assert!(!ws.sheet_open());
            })
        });
    }

    #[gpui_kit::test]
    fn closing_a_challenge_cannot_submit_or_strand_the_mount(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        cx.update(|cx| {
            crate::init(cx);
            cx.set_global(crate::pane::LiveRefresh(false));
        });
        let mut ws = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| Workspace::new(dir.path().to_owned(), window, cx));
            ws = Some(view.clone());
            Root::new(view, window, cx)
        });
        let ws = ws.unwrap();
        cx.update(|window, _| window.activate_window());
        let (tx, rx) = async_channel::bounded(4);
        cx.update(|window, cx| {
            ws.update(cx, |workspace, cx| {
                workspace.volumes.commands = Some(tx);
                workspace.device_event(
                    Event::Prompt {
                        serial: 1,
                        message: "Connect".into(),
                        fields: vec![Field::User(String::new()), Field::Password],
                    },
                    window,
                    cx,
                );
            })
        });
        cx.run_until_parked();
        cx.simulate_input("test user");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(rx.try_recv().is_err());
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(matches!(
            rx.try_recv(),
            Ok(Action::Respond {
                serial: 1,
                values: None
            })
        ));
        cx.update(|window, cx| {
            ws.update(cx, |workspace, cx| {
                workspace.device_event(
                    Event::Prompt {
                        serial: 2,
                        message: "Confirm".into(),
                        fields: vec![Field::Question(vec!["Yes".into(), "No".into()])],
                    },
                    window,
                    cx,
                );
            })
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(matches!(
            rx.try_recv(),
            Ok(Action::Respond {
                serial: 2,
                values: None
            })
        ));
    }
}
