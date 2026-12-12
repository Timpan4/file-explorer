//! Attach to the exported requesting window when the compositor supports
//! xdg-foreign v2. An unsupported parent leaves an independent picker window.
use gpui_kit::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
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
    importer: Option<ZxdgImporterV2>,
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
            name, interface, ..
        } = event
            && interface == ZxdgImporterV2::interface().name
            && state.importer.is_none()
        {
            state.importer = Some(registry.bind(name, 1, queue, ()));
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

pub(super) struct Parent {
    imported: Option<ZxdgImportedV2>,
    queue: wayland_client::EventQueue<Events>,
    events: Events,
    connection: Connection,
    handle: String,
    started: std::time::Instant,
}

impl Drop for Parent {
    fn drop(&mut self) {
        if let Some(imported) = &self.imported {
            imported.destroy();
        }
        if let Some(importer) = &self.events.importer {
            importer.destroy();
        }
        let _ = self.connection.flush();
    }
}

pub(super) fn discover(window: &Window, identifier: &str) -> Option<Parent> {
    let handle = identifier
        .strip_prefix("wayland:")
        .filter(|h| !h.is_empty() && h.len() <= 4096)?;
    let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: GPUI owns the display. This guest queue lives only in the picker
    // and is dispatched on the owning thread while the window is alive.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let connection = Connection::from_backend(backend);
    let queue = connection.new_event_queue();
    let display = connection.display();
    display.get_registry(&queue.handle(), ());
    display.sync(&queue.handle(), ());
    connection.flush().ok()?;
    Some(Parent {
        imported: None,
        queue,
        events: Events::default(),
        connection,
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
        self.queue.dispatch_pending(&mut self.events).ok()?;
        if !self.events.done {
            return (self.started.elapsed() < std::time::Duration::from_secs(1)).then_some(false);
        }
        let importer = self.events.importer.as_ref()?;
        let RawWindowHandle::Wayland(child) = HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        // SAFETY: the display and surface belong to this same live GPUI window.
        // Neither the surface proxy nor its object ID escapes the call.
        let id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), child.surface.as_ptr().cast()) }
                .ok()?;
        let surface = WlSurface::from_id(&self.connection, id).ok()?;
        let imported = importer.import_toplevel(self.handle.clone(), &self.queue.handle(), ());
        imported.set_parent_of(&surface);
        self.imported = Some(imported);
        self.connection.flush().ok()?;
        Some(true)
    }
}
