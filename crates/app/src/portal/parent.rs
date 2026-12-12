//! Attach to the exported requesting window when the compositor supports
//! xdg-foreign v2. An unsupported parent leaves an independent picker window.
use gpui_kit::Window;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::xdg::foreign::zv2::client::{
    zxdg_imported_v2::ZxdgImportedV2, zxdg_importer_v2::ZxdgImporterV2,
};

struct Events;
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Events {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(Events:ignore ZxdgImporterV2);
delegate_noop!(Events:ignore ZxdgImportedV2);

pub(super) struct Parent {
    imported: ZxdgImportedV2,
    connection: Connection,
}
impl Drop for Parent {
    fn drop(&mut self) {
        self.imported.destroy();
        let _ = self.connection.flush();
    }
}

pub(super) fn attach(window: &Window, identifier: &str) -> Option<Parent> {
    let handle = identifier
        .strip_prefix("wayland:")
        .filter(|h| !h.is_empty() && h.len() <= 4096)?;
    let RawDisplayHandle::Wayland(display) = window.display_handle().ok()?.as_raw() else {
        return None;
    };
    let RawWindowHandle::Wayland(child) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    // SAFETY: GPUI owns this libwayland display for the lifetime of the portal
    // application. Its guest connection is private to the picker entity, which
    // is destroyed with its window, before the application display is dropped.
    let backend = unsafe { Backend::from_foreign_display(display.display.as_ptr().cast()) };
    let conn = Connection::from_backend(backend);
    let (globals, queue) = registry_queue_init::<Events>(&conn).ok()?;
    // SAFETY: both handles came from this still-borrowed GPUI window. Neither
    // the surface proxy nor its object ID escapes the call.
    let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), child.surface.as_ptr().cast()) }
        .ok()?;
    let surface = WlSurface::from_id(&conn, id).ok()?;
    let importer: ZxdgImporterV2 = globals.bind(&queue.handle(), 1..=1, ()).ok()?;
    let imported = importer.import_toplevel(handle.to_owned(), &queue.handle(), ());
    importer.destroy();
    imported.set_parent_of(&surface);
    let _ = conn.flush();
    Some(Parent {
        imported,
        connection: conn,
    })
}
