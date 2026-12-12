//! Attach to the exported requesting window when the compositor supports
//! xdg-foreign v2. An unsupported parent leaves an independent picker window.
use gpui_kit::{App, Global, Window};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use std::{cell::RefCell, rc::Rc};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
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
delegate_noop!(Events:ignore ZxdgImportedV2);

// wl_display.get_registry allocates resources until the display disconnects.
// All picker windows on this GPUI display share one registry and importer.
struct Registry {
    queue: wayland_client::EventQueue<Events>,
    events: Events,
    connection: Connection,
}
struct DisplayRegistry {
    display: usize,
    shared: Rc<RefCell<Registry>>,
}
impl Global for DisplayRegistry {}

pub(super) struct Parent {
    imported: Option<ZxdgImportedV2>,
    registry: Rc<RefCell<Registry>>,
    handle: String,
    started: std::time::Instant,
}

impl Drop for Parent {
    fn drop(&mut self) {
        if let Some(imported) = &self.imported {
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
    let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
        return None;
    };
    let key = display.display.as_ptr() as usize;
    let registry = if let Some(previous) = cx
        .try_global::<DisplayRegistry>()
        .filter(|v| v.display == key)
    {
        previous.shared.clone()
    } else {
        // SAFETY: the display is owned by GPUI for this application. The
        // shared guest queue is accessed only on its foreground thread.
        let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
        let connection = Connection::from_backend(backend);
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
        cx.set_global(DisplayRegistry {
            display: key,
            shared: shared.clone(),
        });
        shared
    };
    Some(Parent {
        imported: None,
        registry,
        handle: handle.to_owned(),
        started: std::time::Instant::now(),
    })
}

impl Parent {
    /// GPUI reads the socket. Drain only events already queued on this frame.
    pub(super) fn advance(&mut self, window: &Window) -> Option<bool> {
        if self.imported.is_some() {
            return Some(true);
        }
        let mut registry = self.registry.borrow_mut();
        let Registry {
            queue,
            events,
            connection,
        } = &mut *registry;
        queue.dispatch_pending(events).ok()?;
        if !events.done {
            return (self.started.elapsed() < std::time::Duration::from_secs(1)).then_some(false);
        }
        let (_, importer) = events.importer.as_ref()?;
        let RawWindowHandle::Wayland(child) = HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        // SAFETY: the display and surface belong to this same live GPUI window.
        // Neither the surface proxy nor its object ID escapes the call.
        let id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), child.surface.as_ptr().cast()) }
                .ok()?;
        let surface = WlSurface::from_id(connection, id).ok()?;
        let imported = importer.import_toplevel(self.handle.clone(), &queue.handle(), ());
        imported.set_parent_of(&surface);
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
