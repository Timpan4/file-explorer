use super::{Mime, MimeTypes, State, pipe_io};
use file_explorer_core::clipboard_formats::{
    ClipboardMode, ClipboardPayloads, GNOME_FILES, KDE_CUT_SELECTION, URI_LIST, encode,
};
use std::io;
use std::os::fd::BorrowedFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use wayland_client::globals::Global;
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child,
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1 as ext_device, ext_data_control_manager_v1 as ext_manager,
    ext_data_control_offer_v1 as ext_offer, ext_data_control_source_v1 as ext_source,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1 as wlr_device, zwlr_data_control_manager_v1 as wlr_manager,
    zwlr_data_control_offer_v1 as wlr_offer, zwlr_data_control_source_v1 as wlr_source,
};

delegate_noop!(State: ignore ext_manager::ExtDataControlManagerV1);
delegate_noop!(State: ignore wlr_manager::ZwlrDataControlManagerV1);

pub(super) enum Device {
    Ext(
        ext_manager::ExtDataControlManagerV1,
        ext_device::ExtDataControlDeviceV1,
    ),
    Wlr(
        wlr_manager::ZwlrDataControlManagerV1,
        wlr_device::ZwlrDataControlDeviceV1,
    ),
}

impl Device {
    pub(super) fn bind(
        registry: &wl_registry::WlRegistry,
        globals: &[Global],
        handle: &QueueHandle<State>,
    ) -> io::Result<Self> {
        let find = |name| globals.iter().find(|global| global.interface == name);
        let seat = find(wl_seat::WlSeat::interface().name)
            .ok_or_else(|| io::Error::other("no Wayland seat"))?;
        let seat = registry.bind(seat.name, 1, handle, ());
        if let Some(ext) = find(ext_manager::ExtDataControlManagerV1::interface().name) {
            let manager: ext_manager::ExtDataControlManagerV1 =
                registry.bind(ext.name, 1, handle, ());
            let device = manager.get_data_device(&seat, handle, ());
            return Ok(Self::Ext(manager, device));
        }
        if let Some(wlr) = find(wlr_manager::ZwlrDataControlManagerV1::interface().name) {
            let manager: wlr_manager::ZwlrDataControlManagerV1 =
                registry.bind(wlr.name, wlr.version.min(2), handle, ());
            let device = manager.get_data_device(&seat, handle, ());
            return Ok(Self::Wlr(manager, device));
        }
        Err(io::Error::other(
            "the compositor exposes no clipboard data-control protocol",
        ))
    }

    pub(super) fn offer(
        &self,
        mode: ClipboardMode,
        paths: &[PathBuf],
        generation: u64,
        handle: &QueueHandle<State>,
    ) {
        let data = SourceData {
            generation,
            payloads: Arc::new(encode(mode, paths)),
        };
        let payloads = data.payloads.clone();
        let mimes = payloads.mime_types();
        match self {
            Self::Ext(manager, device) => {
                let source = manager.create_data_source(handle, data);
                for mime in mimes {
                    source.offer(mime.into());
                }
                device.set_selection(Some(&source));
            }
            Self::Wlr(manager, device) => {
                let source = manager.create_data_source(handle, data);
                for mime in mimes {
                    source.offer(mime.into());
                }
                device.set_selection(Some(&source));
            }
        }
    }

    pub(super) fn clear_selection(&self) {
        match self {
            Self::Ext(_, device) => device.set_selection(None),
            Self::Wlr(_, device) => device.set_selection(None),
        }
    }
}

pub(super) enum Offer {
    Ext(ext_offer::ExtDataControlOfferV1),
    Wlr(wlr_offer::ZwlrDataControlOfferV1),
}

#[derive(Default)]
struct OfferMimes(AtomicU8);

impl Offer {
    pub(super) fn mimes(&self) -> MimeTypes {
        let data = match self {
            Self::Ext(offer) => offer.data::<OfferMimes>(),
            Self::Wlr(offer) => offer.data::<OfferMimes>(),
        };
        MimeTypes(data.map_or(0, |mimes| mimes.0.load(Ordering::Relaxed)))
    }

    pub(super) fn receive(&self, mime: Mime, fd: BorrowedFd<'_>) {
        let name = mime.name().into();
        match self {
            Self::Ext(offer) => offer.receive(name, fd),
            Self::Wlr(offer) => offer.receive(name, fd),
        }
    }

    pub(super) fn destroy(self) {
        match self {
            Self::Ext(offer) => offer.destroy(),
            Self::Wlr(offer) => offer.destroy(),
        }
    }
}

struct SourceData {
    generation: u64,
    payloads: Arc<ClipboardPayloads>,
}

// Both protocols use the same event sequence and object lifetimes.
macro_rules! data_control_dispatch {
    ($variant:ident, $device:ident::$device_ty:ident, $offer:ident::$offer_ty:ident, $source:ident::$source_ty:ident) => {
        impl Dispatch<$device::$device_ty, ()> for State {
            fn event(state: &mut Self, device: &$device::$device_ty, event: $device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
                match event {
                    $device::Event::Selection { id } => state.select(id.map(Offer::$variant)),
                    $device::Event::PrimarySelection { id: Some(offer) } => offer.destroy(),
                    $device::Event::Finished => {
                        device.destroy();
                        state.finished = true;
                    }
                    _ => {}
                }
            }

            event_created_child!(State, $device::$device_ty, [
                $device::EVT_DATA_OFFER_OPCODE => ($offer::$offer_ty, OfferMimes::default()),
            ]);
        }

        impl Dispatch<$offer::$offer_ty, OfferMimes> for State {
            fn event(_: &mut Self, _: &$offer::$offer_ty, event: $offer::Event, mimes: &OfferMimes, _: &Connection, _: &QueueHandle<Self>) {
                if let $offer::Event::Offer { mime_type } = event {
                    let mime = match mime_type.as_str() {
                        GNOME_FILES => Mime::Gnome,
                        URI_LIST => Mime::UriList,
                        KDE_CUT_SELECTION => Mime::KdeCut,
                        _ => return,
                    };
                    mimes.0.fetch_or(mime as u8, Ordering::Relaxed);
                }
            }
        }

        impl Dispatch<$source::$source_ty, SourceData> for State {
            fn event(state: &mut Self, source: &$source::$source_ty, event: $source::Event, data: &SourceData, _: &Connection, _: &QueueHandle<Self>) {
                match event {
                    $source::Event::Send { mime_type, fd }
                        if state.current_source == Some(data.generation) && state.pending_cut.is_none() =>
                    {
                        pipe_io::serve(fd, data.payloads.clone(), mime_type, &state.writers);
                    }
                    $source::Event::Cancelled => {
                        source.destroy();
                        state.cancelled(data.generation);
                    }
                    _ => {}
                }
            }
        }
    };
}

data_control_dispatch!(
    Ext,
    ext_device::ExtDataControlDeviceV1,
    ext_offer::ExtDataControlOfferV1,
    ext_source::ExtDataControlSourceV1
);
data_control_dispatch!(
    Wlr,
    wlr_device::ZwlrDataControlDeviceV1,
    wlr_offer::ZwlrDataControlOfferV1,
    wlr_source::ZwlrDataControlSourceV1
);
