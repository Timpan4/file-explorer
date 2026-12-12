use super::{Action, Device, Event, Field, Response, validate_remote};
use file_explorer_core::clipboard_formats::file_uri;
use gio::{MountOperation, MountOperationResult, VolumeMonitor, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    io::{self, BufRead, Write},
    process::ExitCode,
    rc::Rc,
};

type Challenge = Rc<RefCell<Option<(u64, MountOperation)>>>;

fn send(event: Event) {
    let mut out = io::stdout().lock();
    if serde_json::to_writer(&mut out, &event).is_ok() {
        let _ = out.write_all(b"\n");
        let _ = out.flush();
    }
}

fn volume_id(volume: &gio::Volume) -> Option<String> {
    volume
        .uuid()
        .or_else(|| volume.identifier("unix-device"))
        .map(|v| format!("volume:{v}"))
}

fn list(monitor: &VolumeMonitor) {
    let mut devices = Vec::new();
    for volume in monitor.volumes() {
        if volume.get_mount().is_some() || !volume.can_mount() {
            continue;
        }
        if let Some(id) = volume_id(&volume) {
            devices.push(Device {
                id,
                label: volume.name().into(),
                location: None,
                identity: None,
                uuid: None,
                mount: true,
                unmount: false,
                eject: volume.can_eject(),
            });
        }
    }
    for mount in monitor.mounts() {
        if mount.is_shadowed() {
            continue;
        }
        let root = mount.root();
        devices.push(Device {
            id: root.uri().into(),
            label: mount.name().into(),
            location: root.path().and_then(|p| file_uri(&p).ok()),
            identity: root.path().and_then(|p| {
                file_explorer_fs::mount::MountIdentity::observe(&p, root.is_native()).ok()
            }),
            uuid: mount
                .uuid()
                .or_else(|| mount.volume()?.uuid())
                .map(Into::into),
            mount: false,
            unmount: mount.can_unmount(),
            eject: mount.can_eject(),
        });
    }
    devices.sort_by(|a, b| a.label.cmp(&b.label));
    send(Event::List(devices));
}

fn prompt(
    op: &MountOperation,
    challenge: &Challenge,
    serial: &Cell<u64>,
    message: &str,
    fields: Vec<Field>,
) {
    if fields.is_empty() || challenge.borrow().is_some() {
        op.reply(MountOperationResult::Aborted);
        return;
    }
    let id = serial.get().wrapping_add(1);
    serial.set(id);
    *challenge.borrow_mut() = Some((id, op.clone()));
    send(Event::Prompt {
        serial: id,
        message: message.chars().take(400).collect(),
        fields,
    });
}

fn respond(challenge: &Challenge, serial: u64, response: Option<Response>) {
    let mut pending = challenge.borrow_mut();
    if !pending.as_ref().is_some_and(|(id, _)| *id == serial) {
        return;
    }
    let Some((_, op)) = pending.take() else {
        return;
    };
    drop(pending);
    let Some(response) = response else {
        op.reply(MountOperationResult::Aborted);
        return;
    };
    if response.guest {
        op.set_anonymous(true);
        op.reply(MountOperationResult::Handled);
        return;
    }
    if let Some(user) = response.user {
        op.set_username(Some(&user));
    }
    if let Some(domain) = response.domain {
        op.set_domain(Some(&domain));
    }
    if let Some(value) = response.password {
        op.set_password(Some(&value));
    }
    if let Some(choice) = response.choice {
        op.set_choice(choice);
    }
    op.reply(MountOperationResult::Handled);
}

fn operation(
    challenge: &Challenge,
    serial: &Rc<Cell<u64>>,
    cancel: &gio::Cancellable,
) -> MountOperation {
    let op = MountOperation::new();
    let pending = challenge.clone();
    op.connect_aborted(move |op| {
        let mut current = pending.borrow_mut();
        if current.as_ref().is_some_and(|(_, active)| active == op)
            && let Some((id, _)) = current.take()
        {
            send(Event::Withdraw(id));
        }
    });
    let pending = challenge.clone();
    let next = serial.clone();
    let cancelled = cancel.clone();
    op.connect_ask_password(move |op, message, user, domain, flags| {
        if cancelled.is_cancelled() {
            op.reply(MountOperationResult::Aborted);
            return;
        }
        let mut fields = Vec::new();
        if flags.contains(gio::AskPasswordFlags::NEED_USERNAME) {
            fields.push(Field::User(user.into()));
        }
        if flags.contains(gio::AskPasswordFlags::NEED_DOMAIN) {
            fields.push(Field::Domain(domain.into()));
        }
        if flags.contains(gio::AskPasswordFlags::NEED_PASSWORD) {
            fields.push(Field::Password);
        }
        if flags.contains(gio::AskPasswordFlags::ANONYMOUS_SUPPORTED) {
            fields.insert(
                0,
                Field::Access {
                    registered: !fields.is_empty(),
                },
            );
        }
        op.set_password_save(gio::PasswordSave::Never);
        prompt(op, &pending, &next, message, fields);
    });
    let pending = challenge.clone();
    let next = serial.clone();
    // gio-rs does not generate a typed helper for the GStrv question signal.
    let cancelled = cancel.clone();
    op.connect_local("ask-question", false, move |args| {
        let operation = args.first()?.get::<MountOperation>().ok()?;
        let message = args.get(1)?.get::<String>().ok()?;
        let choices = args.get(2)?.get::<Vec<String>>().ok()?;
        if choices.is_empty() || cancelled.is_cancelled() {
            operation.reply(MountOperationResult::Aborted);
        } else {
            prompt(
                &operation,
                &pending,
                &next,
                &message,
                vec![Field::Question(choices)],
            );
        }
        None
    });
    op
}

fn location(file: gio::File) -> Result<Option<String>, String> {
    file.path()
        .and_then(|path| file_uri(&path).ok().map(Some))
        .ok_or_else(|| "Mounted, but no local path is available. Enable GVfs FUSE.".into())
}

// A cancellation request starts cleanup. Only the GIO completion callback
// releases the device for a subsequent operation.
type Completion = Box<dyn FnOnce(Result<(), glib::Error>)>;
async fn completion(start: impl FnOnce(Completion)) -> Result<(), glib::Error> {
    let (sender, receiver) = futures::channel::oneshot::channel();
    start(Box::new(move |result| {
        let _ = sender.send(result);
    }));
    receiver.await.unwrap_or_else(|_| {
        Err(glib::Error::new(
            gio::IOErrorEnum::Failed,
            "Drive operation stopped without a reply",
        ))
    })
}

async fn perform(
    command: Action,
    monitor: &VolumeMonitor,
    op: &MountOperation,
    cancel: &gio::Cancellable,
) -> Result<Option<String>, String> {
    if cancel.is_cancelled() {
        return Ok(None);
    }
    let missing = || "This device is no longer available".to_owned();
    match command {
        Action::Mount(id) => {
            let v = monitor
                .volumes()
                .into_iter()
                .find(|v| volume_id(v).as_ref() == Some(&id))
                .ok_or_else(missing)?;
            completion(|done| v.mount(gio::MountMountFlags::NONE, Some(op), Some(cancel), done))
                .await
                .map_err(|e| e.to_string())?;
            location(v.get_mount().ok_or_else(missing)?.root())
        }
        Action::Eject(ref id) | Action::Unmount(ref id) => {
            let flags = gio::MountUnmountFlags::NONE;
            if let Some(m) = monitor
                .mounts()
                .into_iter()
                .find(|m| m.root().uri().as_str() == id)
            {
                if matches!(command, Action::Eject(_)) {
                    completion(|done| m.eject_with_operation(flags, Some(op), Some(cancel), done))
                        .await
                } else {
                    completion(|done| m.unmount_with_operation(flags, Some(op), Some(cancel), done))
                        .await
                }
            } else if matches!(command, Action::Eject(_)) {
                let v = monitor
                    .volumes()
                    .into_iter()
                    .find(|v| volume_id(v).as_ref() == Some(id))
                    .ok_or_else(missing)?;
                completion(|done| v.eject_with_operation(flags, Some(op), Some(cancel), done)).await
            } else {
                return Err(missing());
            }
            .map_err(|e| e.to_string())?;
            Ok(None)
        }
        Action::Connect(uri) => {
            validate_remote(&uri)?;
            let file = gio::File::for_uri(&uri);
            match completion(|done| {
                file.mount_enclosing_volume(
                    gio::MountMountFlags::NONE,
                    Some(op),
                    Some(cancel),
                    done,
                )
            })
            .await
            {
                Ok(()) => {}
                Err(error) if error.matches(gio::IOErrorEnum::AlreadyMounted) => {}
                Err(error) => return Err(format!("Cannot connect to server. {error}")),
            }
            location(file)
        }
        _ => Err("Unknown volume request".into()),
    }
}

fn cancel_operation(busy: &RefCell<Option<gio::Cancellable>>, challenge: &Challenge) {
    let active = busy.borrow().clone();
    if let Some(handle) = active {
        handle.cancel();
    }
    let pending = challenge.borrow_mut().take();
    if let Some((serial, op)) = pending {
        send(Event::Withdraw(serial));
        op.reply(MountOperationResult::Aborted);
    }
}

pub fn serve() -> ExitCode {
    let context = glib::MainContext::default();
    let main = glib::MainLoop::new(Some(&context), false);
    let monitor = VolumeMonitor::get();
    monitor.connect_mount_added(|m, _| list(m));
    monitor.connect_mount_removed(|m, _| list(m));
    monitor.connect_mount_changed(|m, _| list(m));
    monitor.connect_volume_added(|m, _| list(m));
    monitor.connect_volume_removed(|m, _| list(m));
    monitor.connect_volume_changed(|m, _| list(m));
    list(&monitor);
    let (send_cmd, recv) = async_channel::bounded::<Action>(8);
    if std::thread::Builder::new()
        .name("volume-pipe".into())
        .spawn(move || {
            for line in io::stdin().lock().lines().map_while(Result::ok) {
                let Ok(command) = serde_json::from_str(&line) else {
                    break;
                };
                if send_cmd.send_blocking(command).is_err() {
                    break;
                }
            }
        })
        .is_err()
    {
        return ExitCode::FAILURE;
    }
    let quit = main.clone();
    context.spawn_local(async move {
        let challenge = Challenge::default();
        let serial = Rc::new(Cell::new(0));
        let busy = Rc::new(RefCell::new(None::<gio::Cancellable>));
        while let Ok(command) = recv.recv().await {
            if let Action::Respond { serial, values } = command {
                respond(&challenge, serial, values);
                continue;
            }
            if matches!(command, Action::Cancel) {
                cancel_operation(&busy, &challenge);
                continue;
            }
            if matches!(command, Action::Refresh) {
                list(&monitor);
                continue;
            }
            if busy.borrow().is_some() {
                continue;
            }
            let cancel = gio::Cancellable::new();
            *busy.borrow_mut() = Some(cancel.clone());
            let monitor = monitor.clone();
            let busy = busy.clone();
            let challenge = challenge.clone();
            let op = operation(&challenge, &serial, &cancel);
            glib::MainContext::default().spawn_local(async move {
                let result = perform(command, &monitor, &op, &cancel).await;
                let result = if cancel.is_cancelled() {
                    Ok(None)
                } else {
                    result
                };
                challenge.borrow_mut().take();
                busy.borrow_mut().take();
                list(&monitor);
                send(Event::Complete(result));
            });
        }
        cancel_operation(&busy, &challenge);
        quit.quit();
    });
    main.run();
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_keeps_waiting_for_the_gio_callback() {
        futures::executor::block_on(async {
            let cancel = gio::Cancellable::new();
            let callback = RefCell::new(None);
            let work = completion(|done| *callback.borrow_mut() = Some(done));
            futures::pin_mut!(work);
            assert!(futures::poll!(&mut work).is_pending());
            cancel.cancel();
            assert!(cancel.is_cancelled());
            assert!(futures::poll!(&mut work).is_pending());
            callback.borrow_mut().take().unwrap()(Err(glib::Error::new(
                gio::IOErrorEnum::Cancelled,
                "cancelled",
            )));
            assert!(work.await.unwrap_err().matches(gio::IOErrorEnum::Cancelled));
        });
    }
}
