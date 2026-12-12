use super::options::{Dict, Mode, Options};
use async_channel::{Receiver, Sender};
use futures::{
    StreamExt as _,
    channel::oneshot,
    future::{Either, select},
};
use std::collections::HashMap;
use std::sync::{
    Arc,
    atomic::{AtomicU8, AtomicUsize, Ordering},
};
use zbus::{
    Connection, OwnedObjectPath, OwnedVariant, connection::Builder, message::Header,
    names::OwnedUniqueName, object_server::SignalEmitter,
};

pub(super) const NAME: &str = "org.freedesktop.impl.portal.desktop.fileexplorer";
const FRONTEND: &str = "org.freedesktop.portal.Desktop";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
pub(super) type Reply = (u32, Dict);

// The close handler and folder worker race on the same state transition.
// Once creation commits, dismissal must not claim that it was cancelled.
#[derive(Default)]
pub(super) struct Lifetime(AtomicU8);

impl Lifetime {
    const CLOSED: u8 = 1;
    const CREATING: u8 = 2;

    pub fn close(&self) {
        self.0.fetch_or(Self::CLOSED, Ordering::AcqRel);
    }

    pub fn begin_create(&self) -> bool {
        self.0
            .compare_exchange(0, Self::CREATING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// The chooser protocol distinguishes user cancellation (1) from an
    /// interaction ended another way (2). Never return a selected URI here.
    pub fn finish_validation(&self) -> Option<u32> {
        let state = self.0.fetch_and(Self::CLOSED, Ordering::AcqRel);
        (state & Self::CLOSED != 0).then_some(if state & Self::CREATING != 0 { 2 } else { 1 })
    }
}

const CAPACITY: usize = 16;
#[derive(Default)]
struct Active(AtomicUsize);
struct Permit<'a>(&'a Active);

impl Active {
    fn admit(&self) -> Option<Permit<'_>> {
        self.0
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < CAPACITY).then_some(n + 1)
            })
            .ok()?;
        Some(Permit(self))
    }
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Ordering::Release);
    }
}

pub(super) struct Request {
    pub options: Options,
    pub ready: oneshot::Sender<()>,
    pub reply: oneshot::Sender<Reply>,
    pub closed: Arc<Lifetime>,
    pub cancel: Receiver<()>,
}

#[derive(Clone)]
struct Handle {
    owner: OwnedUniqueName,
    closed: Arc<Lifetime>,
    cancel: Sender<()>,
}

impl Handle {
    fn request_close(&self) {
        self.closed.close();
        let _ = self.cancel.try_send(());
    }
}

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl Handle {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        2
    }
    #[zbus(signal)]
    async fn created(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    #[zbus(signal)]
    async fn ready(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    fn close(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        if header.sender().map(|name| name.as_str()) != Some(self.owner.as_str()) {
            return Err(zbus::fdo::Error::AccessDenied(
                "Only the requesting portal can close this picker".into(),
            ));
        }
        self.request_close();
        Ok(())
    }
}

struct Backend {
    requests: Sender<Request>,
    active: Active,
}

async fn portal_owner(
    bus: &zbus::fdo::DBusProxy<'_>,
    header: &Header<'_>,
) -> Option<OwnedUniqueName> {
    let caller = header.sender()?;
    let owner = bus.get_name_owner(FRONTEND.try_into().ok()?).await.ok()?;
    (caller.as_str() == owner.as_str()).then_some(owner)
}

impl Backend {
    async fn choose(
        &self,
        connection: &Connection,
        header: Header<'_>,
        handle: OwnedObjectPath,
        parse: impl FnOnce() -> Result<Options, ()>,
    ) -> Reply {
        let failure = || (2, Dict::new());
        let Ok(bus) = zbus::fdo::DBusProxy::new(connection).await else {
            return failure();
        };
        let Some(caller) = header.sender() else {
            return failure();
        };
        // Subscribe first so a disconnect during owner validation or handle
        // registration cannot strand an orphan dialog.
        let Ok(mut lost) = bus
            .receive_name_owner_changed_with_args(&[(0, FRONTEND), (1, caller.as_str())])
            .await
        else {
            return failure();
        };
        let Some(owner) = portal_owner(&bus, &header).await else {
            return failure();
        };
        let Some(_permit) = self.active.admit() else {
            return failure();
        };
        let server = connection.object_server();
        let Ok(options) = parse() else {
            return failure();
        };
        if !handle
            .as_str()
            .starts_with("/org/freedesktop/portal/desktop/request/")
        {
            return failure();
        }
        let (sender, cancel) = async_channel::bounded(1);
        let closed = Arc::new(Lifetime::default());
        let request = Handle {
            owner,
            closed: closed.clone(),
            cancel: sender,
        };
        if !matches!(server.at(&handle, request.clone()).await, Ok(None)) {
            return failure();
        }
        if let Ok(interface) = server.interface::<_, Handle>(&handle).await {
            let _ = Handle::created(interface.signal_emitter()).await;
        }
        let (ready, painted) = oneshot::channel();
        let (reply, receiver) = oneshot::channel();
        let result = if self
            .requests
            .try_send(Request {
                options,
                ready,
                closed,
                reply,
                cancel,
            })
            .is_ok()
        {
            let response = Box::pin(async {
                match select(receiver, painted).await {
                    Either::Left((result, _)) => result,
                    Either::Right((ready, receiver)) => {
                        if ready.is_ok()
                            && let Ok(interface) = server.interface::<_, Handle>(&handle).await
                        {
                            let _ = Handle::ready(interface.signal_emitter()).await;
                        }
                        receiver.await
                    }
                }
                .unwrap_or_else(|_| failure())
            });
            match select(response, lost.next()).await {
                Either::Left((result, _)) => result,
                Either::Right((_, pending)) => {
                    request.request_close();
                    pending.await
                }
            }
        } else {
            failure()
        };
        let _ = server.remove::<Handle, _>(&handle).await;
        result
    }
}

// The five wire arguments are fixed by FileChooser. zbus injects the caller and connection.
#[allow(clippy::too_many_arguments)]
#[zbus::interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl Backend {
    #[zbus(out_args("response", "results"))]
    async fn open_file(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: Dict,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> (u32, HashMap<String, OwnedVariant>) {
        self.choose(connection, header, handle, || {
            Options::parse(Mode::Open, app_id, parent_window, title, options)
        })
        .await
    }

    #[zbus(out_args("response", "results"))]
    async fn save_file(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: Dict,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> (u32, HashMap<String, OwnedVariant>) {
        self.choose(connection, header, handle, || {
            Options::parse(Mode::Save, app_id, parent_window, title, options)
        })
        .await
    }

    #[zbus(out_args("response", "results"))]
    async fn save_files(
        &self,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: Dict,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
    ) -> (u32, HashMap<String, OwnedVariant>) {
        self.choose(connection, header, handle, || {
            Options::parse(Mode::SaveMany, app_id, parent_window, title, options)
        })
        .await
    }
}

pub(super) fn listen() -> zbus::Result<(Connection, Receiver<Request>)> {
    let (sender, requests) = async_channel::bounded(CAPACITY);
    zbus::block_on(async {
        let connection = Builder::session()
            .serve_at(
                DESKTOP,
                Backend {
                    requests: sender,
                    active: Active::default(),
                },
            )
            .name(NAME)
            .build()
            .await?;
        Ok((connection, requests))
    })
}

#[test]
fn active_picker_admission_is_held_until_cleanup() {
    let active = Active::default();
    let mut requests = (0..CAPACITY)
        .map(|_| active.admit().unwrap())
        .collect::<Vec<_>>();
    assert!(active.admit().is_none());
    requests.pop();
    let _next = active.admit().unwrap();
    assert!(active.admit().is_none());
}
