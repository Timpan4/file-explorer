use super::options::{Dict, Mode, Options};
use async_channel::{Receiver, Sender};
use futures::channel::oneshot;
use std::collections::HashMap;
use zbus::{
    Connection, ObjectServer, OwnedObjectPath, OwnedVariant, connection::Builder,
    object_server::SignalEmitter,
};

pub(super) const NAME: &str = "org.freedesktop.impl.portal.desktop.fileexplorer";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
pub(super) type Reply = (u32, Dict);

pub(super) struct Request {
    pub options: Options,
    pub reply: oneshot::Sender<Reply>,
    pub cancel: Receiver<()>,
}

struct Handle(Sender<()>);

#[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
impl Handle {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        2
    }
    #[zbus(signal)]
    async fn created(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
    fn close(&self) {
        let _ = self.0.try_send(());
    }
}

struct Backend(Sender<Request>);

impl Backend {
    async fn choose(
        &self,
        server: &ObjectServer,
        handle: OwnedObjectPath,
        options: Result<Options, ()>,
    ) -> Reply {
        let failure = || (2, Dict::new());
        let Ok(options) = options else {
            return failure();
        };
        if !handle
            .as_str()
            .starts_with("/org/freedesktop/portal/desktop/request/")
        {
            return failure();
        }
        let (sender, cancel) = async_channel::bounded(1);
        if !matches!(server.at(&handle, Handle(sender)).await, Ok(None)) {
            return failure();
        }
        if let Ok(interface) = server.interface::<_, Handle>(&handle).await {
            let _ = Handle::created(interface.signal_emitter()).await;
        }
        let (reply, receiver) = oneshot::channel();
        let result = if self
            .0
            .try_send(Request {
                options,
                reply,
                cancel,
            })
            .is_ok()
        {
            receiver.await.unwrap_or_else(|_| failure())
        } else {
            failure()
        };
        let _ = server.remove::<Handle, _>(&handle).await;
        result
    }
}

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
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, HashMap<String, OwnedVariant>) {
        self.choose(
            server,
            handle,
            Options::parse(Mode::Open, app_id, parent_window, title, options),
        )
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
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, HashMap<String, OwnedVariant>) {
        self.choose(
            server,
            handle,
            Options::parse(Mode::Save, app_id, parent_window, title, options),
        )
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
        #[zbus(object_server)] server: &ObjectServer,
    ) -> (u32, HashMap<String, OwnedVariant>) {
        self.choose(
            server,
            handle,
            Options::parse(Mode::SaveMany, app_id, parent_window, title, options),
        )
        .await
    }
}

pub(super) fn listen() -> zbus::Result<(Connection, Receiver<Request>)> {
    let (sender, requests) = async_channel::bounded(16);
    zbus::block_on(async {
        let connection = Builder::session()
            .serve_at(DESKTOP, Backend(sender))
            .name(NAME)
            .build()
            .await?;
        Ok((connection, requests))
    })
}
