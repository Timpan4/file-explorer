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

fn operation(challenge: &Challenge, serial: &Rc<Cell<u64>>) -> MountOperation {
    let op = MountOperation::new();
    let pending = challenge.clone();
    let next = serial.clone();
    op.connect_ask_password(move |op, message, user, domain, flags| {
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
        op.set_password_save(gio::PasswordSave::Never);
        prompt(op, &pending, &next, message, fields);
    });
    let pending = challenge.clone();
    let next = serial.clone();
    // gio-rs does not generate a typed helper for the GStrv question signal.
    op.connect_local("ask-question", false, move |args| {
        let operation = args.first()?.get::<MountOperation>().ok()?;
        let message = args.get(1)?.get::<String>().ok()?;
        let choices = args.get(2)?.get::<Vec<String>>().ok()?;
        if choices.is_empty() {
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

async fn perform(
    command: Action,
    monitor: &VolumeMonitor,
    op: &MountOperation,
) -> Result<Option<String>, String> {
    let missing = || "This device is no longer available".to_owned();
    match command {
        Action::Mount(id) => {
            let v = monitor
                .volumes()
                .into_iter()
                .find(|v| volume_id(v).as_ref() == Some(&id))
                .ok_or_else(missing)?;
            v.mount_future(gio::MountMountFlags::NONE, Some(op))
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
                    m.eject_with_operation_future(flags, Some(op)).await
                } else {
                    m.unmount_with_operation_future(flags, Some(op)).await
                }
            } else if matches!(command, Action::Eject(_)) {
                let v = monitor
                    .volumes()
                    .into_iter()
                    .find(|v| volume_id(v).as_ref() == Some(id))
                    .ok_or_else(missing)?;
                v.eject_with_operation_future(flags, Some(op)).await
            } else {
                return Err(missing());
            }
            .map_err(|e| e.to_string())?;
            Ok(None)
        }
        Action::Connect(uri) => {
            validate_remote(&uri)?;
            let file = gio::File::for_uri(&uri);
            match file
                .mount_enclosing_volume_future(gio::MountMountFlags::NONE, Some(op))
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
        let busy = Rc::new(RefCell::new(None::<futures::future::AbortHandle>));
        while let Ok(command) = recv.recv().await {
            if let Action::Respond { serial, values } = command {
                respond(&challenge, serial, values);
                continue;
            }
            if matches!(command, Action::Cancel) {
                if let Some(handle) = busy.borrow().as_ref() {
                    handle.abort();
                }
                if let Some((_, op)) = challenge.borrow_mut().take() {
                    op.reply(MountOperationResult::Aborted);
                }
                continue;
            }
            if matches!(command, Action::Refresh) {
                list(&monitor);
                continue;
            }
            if busy.borrow().is_some() {
                continue;
            }
            let (handle, registration) = futures::future::AbortHandle::new_pair();
            *busy.borrow_mut() = Some(handle);
            let monitor = monitor.clone();
            let busy = busy.clone();
            let challenge = challenge.clone();
            let op = operation(&challenge, &serial);
            glib::MainContext::default().spawn_local(async move {
                let result =
                    futures::future::Abortable::new(perform(command, &monitor, &op), registration)
                        .await
                        .unwrap_or(Ok(None));
                challenge.borrow_mut().take();
                busy.borrow_mut().take();
                list(&monitor);
                send(Event::Complete(result));
            });
        }
        quit.quit();
    });
    main.run();
    ExitCode::SUCCESS
}
