//! A single drag image connecting the Explorer view to GPUI's Wayland handoff.
#![cfg(target_os = "linux")]

mod paint;

// Ask the Linux window adapter for the typed proxy during a synchronous
// handle lookup. No window is retained between lookups.
thread_local! {
    static LOOKUP: Cell<Option<Option<wl_surface::WlSurface>>> = const { Cell::new(None) };
}

pub fn capture_surface(request: impl FnOnce()) -> Option<wl_surface::WlSurface> {
    LOOKUP.set(Some(None));
    request();
    LOOKUP.take().flatten()
}

pub fn report_surface(surface: &wl_surface::WlSurface) {
    if LOOKUP.take().is_some() {
        LOOKUP.set(Some(Some(surface.clone())));
    }
}

#[cfg(feature = "benchmark")]
pub mod submission;

#[inline]
pub fn report_draw(surface: &wl_surface::WlSurface, submitted: bool) {
    #[cfg(feature = "benchmark")]
    submission::record(wayland_client::Proxy::id(surface).protocol_id(), submitted);
    #[cfg(not(feature = "benchmark"))]
    let _ = (surface, submitted);
}

use rustix::fs::{MemfdFlags, memfd_create};
use std::cell::Cell;
use std::fs::File;
use std::io::Write;
use std::os::fd::AsFd;
use std::rc::{Rc, Weak};
use wayland_client::{
    Dispatch, QueueHandle,
    protocol::{wl_buffer, wl_compositor, wl_shm, wl_shm_pool, wl_surface},
};

/// Resolved theme tokens in logical pixels and sRGB.
pub struct Style {
    pub scale: f32,
    pub font_family: String,
    pub font_size: f32,
    pub surface: [f32; 4],
    pub text: [f32; 4],
    pub border: [f32; 4],
}

thread_local! {
    // GPUI has one active drag per UI thread. A drag completed locally
    // drops its view before the next gesture, so it leaves no live payload.
    static PENDING: Cell<Weak<Label>> = const { Cell::new(Weak::new()) };
    static TAB: Cell<Weak<TabSession>> = const { Cell::new(Weak::new()) };
}

/// Binds the tab preview to one native Wayland offer. The session is only
/// actionable while a destination is handling that exact offer.
pub struct TabSession {
    mime: String,
    entered: Cell<bool>,
}

impl TabSession {
    pub fn prepare() -> Rc<Self> {
        use std::hash::{BuildHasher as _, RandomState};
        let nonce = RandomState::new().hash_one(());
        let session = Rc::new(Self {
            mime: format!("application/x-file-explorer-tab-{nonce:016x}"),
            entered: Cell::new(false),
        });
        TAB.set(Rc::downgrade(&session));
        session
    }

    pub fn take() -> Option<Rc<Self>> {
        TAB.take().upgrade()
    }

    pub fn mime(&self) -> &str {
        &self.mime
    }

    pub fn set_entered(&self, entered: bool) {
        self.entered.set(entered);
    }

    pub fn entered(&self) -> bool {
        self.entered.get()
    }
}

/// Held by the ordinary GPUI drag view. No native resources until handoff.
pub struct Label {
    text: String,
    style: Style,
    native: Cell<bool>,
}

impl Label {
    pub fn prepare(mut text: String, style: Style) -> Rc<Self> {
        if text.len() > 4096 {
            text.truncate(text.floor_char_boundary(4096));
            text.push('…');
        }
        let label = Rc::new(Self {
            text,
            style,
            native: Cell::new(false),
        });
        PENDING.set(Rc::downgrade(&label));
        label
    }

    /// The compositor keeps drawing the surface when returning to the
    /// source window, where GPUI restores its internal drag view.
    pub fn is_native(&self) -> bool {
        self.native.get()
    }
}

/// Owned by the same data source as the URI list, through finish or cancel.
pub struct DragIcon {
    surface: wl_surface::WlSurface,
    buffer: wl_buffer::WlBuffer,
    label: Rc<Label>,
}

impl DragIcon {
    /// Prepare a buffer before starting a drag. A missing label, unavailable
    /// font or allocation failure must never prevent dragging the files.
    pub fn take<State>(
        compositor: &wl_compositor::WlCompositor,
        shm: &wl_shm::WlShm,
        queue: &QueueHandle<State>,
    ) -> Option<Self>
    where
        State: Dispatch<wl_surface::WlSurface, ()>
            + Dispatch<wl_shm_pool::WlShmPool, ()>
            + Dispatch<wl_buffer::WlBuffer, ()>
            + 'static,
    {
        let label = PENDING.take().upgrade()?;
        if wayland_client::Proxy::version(compositor) < 3 {
            return None;
        }
        let (mut image, scale) = paint::render(&label.text, &label.style).or_else(|| {
            eprintln!("Could not render the drag preview");
            None
        })?;
        let mut file = File::from(
            memfd_create(c"explorer-drag-icon", MemfdFlags::CLOEXEC)
                .inspect_err(|error| eprintln!("Cannot allocate drag preview. {error}"))
                .ok()?,
        );
        file.write_all(
            &image
                .data()
                .inspect_err(|error| eprintln!("Cannot read drag preview. {error}"))
                .ok()?,
        )
        .inspect_err(|error| eprintln!("Cannot write drag preview. {error}"))
        .ok()?;
        let length = image.stride().checked_mul(image.height())?;
        let pool = shm.create_pool(file.as_fd(), length, queue, ());
        let buffer = pool.create_buffer(
            0,
            image.width(),
            image.height(),
            image.stride(),
            wl_shm::Format::Argb8888,
            queue,
            (),
        );
        pool.destroy();
        let surface = compositor.create_surface(queue, ());
        // GPUI requires wl_compositor v3 or newer.
        surface.set_buffer_scale(scale);
        Some(Self {
            surface,
            buffer,
            label,
        })
    }

    pub fn surface(&self) -> &wl_surface::WlSurface {
        &self.surface
    }

    /// Assign the drag role in start_drag before committing the first buffer.
    pub fn show(&self) {
        self.surface.attach(Some(&self.buffer), 0, 0);
        self.surface.damage(0, 0, i32::MAX, i32::MAX);
        self.surface.commit();
        self.label.native.set(true);
    }
}

impl Drop for DragIcon {
    fn drop(&mut self) {
        self.label.native.set(false);
        self.surface.destroy();
        self.buffer.destroy();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_native_offer_can_move_the_tab() {
        let session = TabSession::prepare();
        assert!(!session.entered());
        let native = TabSession::take().unwrap();
        assert!(TabSession::take().is_none());
        let other = TabSession::prepare();
        native.set_entered(native.mime() == other.mime());
        assert!(!session.entered());
        native.set_entered(native.mime() == session.mime());
        assert!(session.entered());
        assert!(!other.entered());
    }

    #[test]
    fn cancelled_local_drag_does_not_leak_its_label() {
        let a = Label::prepare("first".into(), paint::tests::style(1.));
        let b = Label::prepare("second".into(), paint::tests::style(1.));
        let latest = PENDING.take().upgrade().unwrap();
        assert!(Rc::ptr_eq(&latest, &b));
        assert!(PENDING.take().upgrade().is_none());
        assert!(!a.is_native());
        drop(Label::prepare("local only".into(), paint::tests::style(1.)));
        assert!(PENDING.take().upgrade().is_none());
    }
}
