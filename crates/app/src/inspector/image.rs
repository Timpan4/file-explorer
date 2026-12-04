//! Image previews, from decoded pixels to the fitted and zoomed views.

use super::{Inspector, WIDTH};
use crate::glass::Glass;
use crate::motion::{self, Enter, Speed};
use gpui_kit::component::button::Button;
use gpui_kit::component::label::Label;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _,
};
use gpui_kit::{
    AnyElement, App, Context, ElementId, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, RenderImage, SharedString, Styled, StyledImage as _, div, img, px,
};
use image::{Frame, ImageBuffer};
use std::path::Path;
use std::sync::Arc;

// Keep the image's existing 8 px inset. The dock has a 1 px left border.
const INSET: f32 = 8.0;
const PREVIEW_WIDTH: f32 = WIDTH - 1.0 - 2.0 * INSET;

// Wave 6B's manual zoom levels are 100%, 150%, and 200%. Fit is a separate
// mode below the first manual step.
const ACTUAL_SIZE: u16 = 100;
const MAX_ZOOM: u16 = 200;
const ZOOM_STEP: u16 = 50;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Zoom {
    Fit,
    Percent(u16),
}

impl Zoom {
    fn increase(self) -> Self {
        match self {
            Self::Fit => Self::Percent(ACTUAL_SIZE),
            Self::Percent(percent) => Self::Percent((percent + ZOOM_STEP).min(MAX_ZOOM)),
        }
    }

    fn decrease(self) -> Self {
        match self {
            Self::Fit | Self::Percent(ACTUAL_SIZE) => Self::Fit,
            Self::Percent(percent) => Self::Percent(percent - ZOOM_STEP),
        }
    }

    fn label(self) -> SharedString {
        match self {
            Self::Fit => "Fit".into(),
            Self::Percent(percent) => format!("{percent}%").into(),
        }
    }
}

impl Inspector {
    pub(super) fn render_image_preview(
        &self,
        path: &Path,
        image: &Arc<RenderImage>,
        width: u32,
        height: u32,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let zoom = self.image_zoom;
        // Keyed by path, and placed directly under the frame in both zoom modes:
        // a reload of the same file and a zoom change keep the state, so the
        // picture fades in once per file.
        let fade_id = ElementId::from(Arc::<Path>::from(path));
        // The dock's inner width also caps the height, giving portraits a square
        // viewport at most. A short window can shrink the viewport further.
        let aspect_ratio = width as f32 / height as f32;
        let frame_height = (PREVIEW_WIDTH / aspect_ratio).min(PREVIEW_WIDTH);
        let picture = img(image.clone())
            .debug_selector(|| "inspector-image".into())
            .object_fit(ObjectFit::Contain);
        let picture = match zoom {
            Zoom::Fit => fade_in(
                div().size_full().flex().justify_center().child(
                    div()
                        .h_full()
                        .max_w_full()
                        .aspect_ratio(aspect_ratio)
                        .child(picture.size_full()),
                ),
                fade_id,
                cx,
            ),
            Zoom::Percent(percent) => {
                let scale = f32::from(percent) / f32::from(ACTUAL_SIZE);
                fade_in(
                    div()
                        .size_full()
                        .flex()
                        // Stretching the scroll content to the viewport would hide
                        // the image's vertical overflow from the scroll area.
                        .self_start()
                        .items_center()
                        .justify_center()
                        .child(
                            picture
                                .flex_none()
                                .w(px(width as f32 * scale))
                                .h(px(height as f32 * scale)),
                        )
                        .overflow_scrollbar()
                        .id(("inspector-image-scroll", image.id.0)),
                    fade_id,
                    cx,
                )
            }
        };
        div()
            .flex()
            .flex_col()
            .min_h_0()
            .px(px(INSET))
            .pb(px(INSET))
            .child(self.render_zoom_controls(cx))
            .child(
                div()
                    .debug_selector(|| "inspector-image-frame".into())
                    .w_full()
                    .h(px(frame_height))
                    .min_h_0()
                    .overflow_hidden()
                    // The dock has no fill of its own, so without this a
                    // transparent image would show the window sheet.
                    .bg(Glass::of(cx).content)
                    .child(picture),
            )
            .child(
                div()
                    .debug_selector(|| "inspector-image-caption".into())
                    .flex_none()
                    .pt_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{width} × {height}")),
            )
    }

    fn render_zoom_controls(&self, cx: &Context<Self>) -> impl IntoElement {
        let zoom = self.image_zoom;
        let fit = zoom == Zoom::Fit;
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .gap_1()
            .py_1()
            .child(
                Self::zoom_button("inspector-zoom-out", "Zoom out", zoom.decrease(), cx)
                    .label("−")
                    .disabled(fit),
            )
            .child(
                Label::new(zoom.label())
                    .id("inspector-zoom-label")
                    .min_w_8()
                    .text_center()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                Self::zoom_button("inspector-zoom-in", "Zoom in", zoom.increase(), cx)
                    .label("+")
                    .disabled(zoom == Zoom::Percent(MAX_ZOOM)),
            )
            .child(
                // An icon, because the level label beside it already reads "Fit".
                Self::zoom_button("inspector-zoom-fit", "Fit image", Zoom::Fit, cx)
                    .icon(IconName::Maximize)
                    .selected(fit)
                    .toggled(fit),
            )
    }

    fn zoom_button(
        id: &'static str,
        description: &'static str,
        next: Zoom,
        cx: &Context<Self>,
    ) -> Button {
        Button::new(id)
            .debug_selector(move || id.into())
            .xsmall()
            .outline()
            .accessibility_label(description)
            .tooltip(description)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.image_zoom = next;
                cx.notify();
            }))
    }
}

fn fade_in<E>(picture: E, id: ElementId, cx: &App) -> AnyElement
where
    E: IntoElement + Styled + 'static,
{
    motion::enter(picture, id, Enter::Fade, Speed::Fast, cx)
}

/// Wraps `[b, g, r, a]` pixels as one GPUI frame. GPUI's own decoder stores BGRA in
/// an `RgbaImage` the same way, so the bytes go in unchanged. `None` when the buffer
/// length does not match `width * height * 4`.
pub fn render_image(width: u32, height: u32, bgra_pixels: Vec<u8>) -> Option<Arc<RenderImage>> {
    // `from_raw` accepts a longer buffer too.
    let expected = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(4)?;
    if bgra_pixels.len() != expected {
        return None;
    }
    let buffer = ImageBuffer::from_raw(width, height, bgra_pixels)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}

#[cfg(test)]
mod tests {
    use super::render_image;

    #[test]
    fn wraps_matching_pixels_and_rejects_other_lengths() {
        let image = render_image(2, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]).expect("2x1 image");
        assert_eq!(image.as_bytes(0), Some(&[1, 2, 3, 4, 5, 6, 7, 8][..]));
        assert!(render_image(2, 2, vec![0; 8]).is_none());
        assert!(render_image(1, 1, vec![0; 8]).is_none());
        assert!(render_image(u32::MAX, u32::MAX, vec![0; 8]).is_none());
    }
}
