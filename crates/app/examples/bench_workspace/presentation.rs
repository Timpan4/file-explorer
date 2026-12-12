//! Benchmark-only Wayland presentation timestamps. A GPUI draw or a frame
//! callback by itself does not say whether the compositor showed the update.
use anyhow::{Context as _, Result, ensure};
use file_explorer_drag_icon::submission;
use gpui_kit::Window;
use raw_window_handle::{
    HasDisplayHandle as _, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use std::time::Duration;
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy as _, QueueHandle,
    backend::{Backend, ObjectId},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::WpPresentation,
    wp_presentation_feedback::{self, WpPresentationFeedback},
};

#[derive(Clone, Copy, Debug)]
enum Sample {
    Pending,
    Discarded,
    Shown(Duration),
}

#[derive(Default)]
struct Events {
    frames: Vec<Sample>,
    hardware_completions: usize,
    pending: usize,
}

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
delegate_noop!(Events:ignore WpPresentation);

impl Dispatch<WpPresentationFeedback, usize> for Events {
    fn event(
        state: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        index: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wp_presentation_feedback::Event;
        match event {
            Event::Presented {
                tv_sec_hi,
                tv_sec_lo,
                tv_nsec,
                flags,
                ..
            } => {
                let flags = wp_presentation_feedback::Kind::from_bits_retain(u32::from(flags));
                if flags.contains(wp_presentation_feedback::Kind::HwCompletion) {
                    state.hardware_completions += 1;
                }
                let seconds = (u64::from(tv_sec_hi) << 32) | u64::from(tv_sec_lo);
                state.pending -= 1;
                state.frames[*index] = Sample::Shown(Duration::new(seconds, tv_nsec));
            }
            Event::Discarded => {
                state.pending -= 1;
                state.frames[*index] = Sample::Discarded;
            }
            _ => {}
        }
    }
}

pub(super) struct Recorder {
    conn: Connection,
    queue: EventQueue<Events>,
    protocol: WpPresentation,
    events: Events,
}

impl Recorder {
    pub(super) fn new(window: &Window) -> Result<Self> {
        let RawDisplayHandle::Wayland(raw) = window.display_handle()?.as_raw() else {
            anyhow::bail!("presentation timing requires a Wayland display");
        };
        // SAFETY: this is GPUI's live libwayland display. The sole owner of
        // this guest queue is the benchmark window's Probe. It drops before
        // GPUI tears down the display. No other thread reads the connection.
        let backend = unsafe { Backend::from_foreign_display(raw.display.as_ptr().cast()) };
        let conn = Connection::from_backend(backend);
        let (globals, queue) = registry_queue_init::<Events>(&conn)?;
        let protocol = globals
            .bind(&queue.handle(), 1..=1, ())
            .context("compositor does not advertise wp_presentation")?;
        Ok(Self {
            conn,
            queue,
            protocol,
            events: Events::default(),
        })
    }

    /// Called once per requested offset, before the corresponding commit.
    pub(super) fn request(&mut self, window: &Window) -> Result<()> {
        self.queue.dispatch_pending(&mut self.events)?;
        let RawWindowHandle::Wayland(raw) = HasWindowHandle::window_handle(window)?.as_raw() else {
            anyhow::bail!("no Wayland surface for this window");
        };
        // SAFETY: the same borrowed GPUI window supplies the wl_surface
        // for its display. Neither this foreign ID nor the proxy escapes.
        let id =
            unsafe { ObjectId::from_ptr(WlSurface::interface(), raw.surface.as_ptr().cast()) }?;
        let surface = WlSurface::from_id(&self.conn, id)?;
        submission::arm(surface.id().protocol_id());
        let index = self.events.frames.len();
        self.events.frames.push(Sample::Pending);
        self.events.pending += 1;
        self.protocol
            .feedback(&surface, &self.queue.handle(), index);
        Ok(())
    }

    // The host event loop reads the display. Only drain our guest queue here.
    pub(super) fn pending(&mut self) -> Result<usize> {
        self.queue.dispatch_pending(&mut self.events)?;
        Ok(self.events.pending)
    }

    pub(super) fn finish(self, count: usize) -> Result<Report> {
        ensure!(
            self.events.frames.len() == count,
            "missing feedback requests"
        );
        println!(
            "presentation_feedback requests {count} hardware_completion {}",
            self.events.hardware_completions
        );
        summarize(&self.events.frames)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.protocol.destroy();
    }
}

pub(super) struct Report {
    pub intervals: Vec<Duration>,
    pub discarded: usize,
    pub coalesced: usize,
}

fn summarize(samples: &[Sample]) -> Result<Report> {
    let mut previous = None;
    let mut discarded = 0;
    let mut coalesced = 0;
    let mut intervals = Vec::new();
    for &sample in samples {
        match sample {
            Sample::Pending => anyhow::bail!("compositor did not return every presentation result"),
            Sample::Discarded => discarded += 1,
            Sample::Shown(now) => {
                if let Some(last) = previous {
                    let dt = now
                        .checked_sub(last)
                        .context("out-of-order presentation timestamps")?;
                    if dt.is_zero() {
                        coalesced += 1;
                    } else {
                        intervals.push(dt);
                    }
                }
                previous = Some(now);
            }
        }
    }
    ensure!(!intervals.is_empty(), "need two distinct presented frames");
    Ok(Report {
        intervals,
        discarded,
        coalesced,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Sample::*;

    #[test]
    fn only_distinct_presentations_count_and_gaps_are_included() {
        let first = Shown(Duration::from_millis(100));
        let report = summarize(&[
            first,
            first,
            Discarded,
            Shown(Duration::from_millis(116)),
            Shown(Duration::from_millis(124)),
        ])
        .unwrap();
        assert_eq!((report.coalesced, report.discarded), (1, 1));
        assert_eq!(
            report.intervals,
            [Duration::from_millis(16), Duration::from_millis(8)]
        );
        assert!(summarize(&[Pending, first]).is_err());
        assert!(summarize(&[first, first, Discarded]).is_err());
        assert!(summarize(&[first, Shown(Duration::ZERO)]).is_err());
    }
}
