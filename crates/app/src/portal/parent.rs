//! Attach to the exported requesting window when the compositor supports
//! xdg-foreign v2. An unsupported parent leaves an independent picker window.
use gpui_kit::{App, Global, Task, Window};
use raw_window_handle::HasWindowHandle;
use std::{cell::RefCell, rc::Rc};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::ObjectId,
    delegate_noop,
    protocol::{wl_callback, wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::xdg::foreign::zv2::client::{
    zxdg_imported_v2::ZxdgImportedV2, zxdg_importer_v2::ZxdgImporterV2,
};

#[derive(Default)]
struct Events {
    importer: Option<(u32, ZxdgImporterV2)>,
    done: bool,
}

impl Dispatch<wl_registry::WlRegistry, ()> for Events {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        queue: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            ref interface,
            ..
        } = event
            && interface == ZxdgImporterV2::interface().name
            && state.importer.is_none()
        {
            state.importer = Some((name, registry.bind(name, 1, queue, ())));
        } else if let wl_registry::Event::GlobalRemove { name } = event
            && state.importer.as_ref().is_some_and(|(id, _)| *id == name)
            && let Some((_, importer)) = state.importer.take()
        {
            importer.destroy();
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for Events {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.done = true;
    }
}

delegate_noop!(Events:ignore ZxdgImporterV2);
impl Dispatch<ZxdgImportedV2, ()> for Events {
    fn event(
        _: &mut Self,
        imported: &ZxdgImportedV2,
        _: <ZxdgImportedV2 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The only event is destroyed. Its server-side export was revoked.
        if imported.is_alive() {
            imported.destroy();
        }
    }
}

// wl_display.get_registry allocates resources until the display disconnects.
// All picker windows on this GPUI display share one registry and importer.
struct Registry {
    queue: wayland_client::EventQueue<Events>,
    events: Events,
    connection: Connection,
}
struct DisplayRegistry {
    display: ObjectId,
    _events: Task<()>,
    shared: Rc<RefCell<Registry>>,
}
impl Global for DisplayRegistry {}

pub(super) struct Parent {
    imported: Option<ZxdgImportedV2>,
    surface: WlSurface,
    registry: Rc<RefCell<Registry>>,
    handle: String,
    started: std::time::Instant,
}

impl Drop for Parent {
    fn drop(&mut self) {
        if let Some(imported) = &self.imported
            && imported.is_alive()
        {
            imported.destroy();
        }
        let _ = self.registry.borrow().connection.flush();
    }
}

fn usable_handle(identifier: &str) -> Option<&str> {
    identifier
        .strip_prefix("wayland:")
        .filter(|h| !h.is_empty() && h.len() <= 4096 && !h.contains('\0'))
}

// GPUI owns the display and will flush outstanding requests on its event
// loop. A full nonblocking socket leaves the queued requests intact.
fn queued(result: Result<(), wayland_client::backend::WaylandError>) -> Option<()> {
    match result {
        Ok(()) => Some(()),
        Err(wayland_client::backend::WaylandError::Io(e))
            if e.kind() == std::io::ErrorKind::WouldBlock =>
        {
            Some(())
        }
        _ => None,
    }
}

pub(super) fn discover(window: &Window, identifier: &str, cx: &mut App) -> Option<Parent> {
    let handle = usable_handle(identifier)?;
    let surface = file_explorer_drag_icon::capture_surface(|| {
        let _ = HasWindowHandle::window_handle(window);
    })?;
    let connection = Connection::from_backend(surface.backend().upgrade()?);
    let key = connection.display().id();
    let registry = if let Some(previous) = cx
        .try_global::<DisplayRegistry>()
        .filter(|v| v.display == key)
    {
        previous.shared.clone()
    } else {
        let queue = connection.new_event_queue();
        let display = connection.display();
        display.get_registry(&queue.handle(), ());
        display.sync(&queue.handle(), ());
        queued(connection.flush())?;
        let shared = Rc::new(RefCell::new(Registry {
            queue,
            events: Events::default(),
            connection,
        }));
        let dispatch = shared.clone();
        let events = cx.spawn(async move |_| {
            let _ = futures::future::poll_fn(|cx| {
                let mut registry = dispatch.borrow_mut();
                let Registry { queue, events, .. } = &mut *registry;
                queue.poll_dispatch_pending(cx, events)
            })
            .await;
        });
        cx.set_global(DisplayRegistry {
            display: key,
            _events: events,
            shared: shared.clone(),
        });
        shared
    };
    Some(Parent {
        imported: None,
        surface,
        registry,
        handle: handle.to_owned(),
        started: std::time::Instant::now(),
    })
}

impl Parent {
    pub(super) fn advance(&mut self) -> Option<bool> {
        if self.started.elapsed() >= std::time::Duration::from_secs(1) {
            return None;
        }
        let mut registry = self.registry.borrow_mut();
        let Registry {
            queue,
            events,
            connection,
        } = &mut *registry;
        if !events.done {
            return Some(false);
        }
        let (_, importer) = events.importer.as_ref()?;
        let imported = importer.import_toplevel(self.handle.clone(), &queue.handle(), ());
        imported.set_parent_of(&self.surface);
        self.imported = Some(imported);
        queued(connection.flush())?;
        Some(true)
    }
}

#[test]
fn malformed_handles_and_transient_flush_errors_are_distinct() {
    use wayland_client::backend::WaylandError;
    assert!(usable_handle("wayland:a\0b").is_none());
    assert_eq!(usable_handle("wayland:abc"), Some("abc"));
    assert!(queued(Err(WaylandError::Io(std::io::ErrorKind::WouldBlock.into()))).is_some());
    assert!(queued(Err(WaylandError::Io(std::io::ErrorKind::BrokenPipe.into()))).is_none());
}
