//! Adapts decoded preview pixels into a GPUI image.

use gpui_kit::RenderImage;
use image::{Frame, ImageBuffer};
use std::sync::Arc;

/// Wraps `[b, g, r, a]` pixels as one GPUI frame. GPUI's own decoder stores BGRA in
/// an `RgbaImage` the same way, so the bytes go in unchanged. `None` when the buffer
/// length does not match `width * height * 4`.
pub fn render_image(width: u32, height: u32, bgra_pixels: Vec<u8>) -> Option<Arc<RenderImage>> {
    let buffer = ImageBuffer::from_raw(width, height, bgra_pixels)?;
    Some(Arc::new(RenderImage::new(vec![Frame::new(buffer)])))
}

#[cfg(test)]
mod tests {
    use super::render_image;

    #[test]
    fn wraps_matching_pixels_and_rejects_short_buffers() {
        let image = render_image(2, 1, vec![1, 2, 3, 4, 5, 6, 7, 8]).expect("2x1 image");
        assert_eq!(image.as_bytes(0), Some(&[1, 2, 3, 4, 5, 6, 7, 8][..]));
        assert!(render_image(2, 2, vec![0; 8]).is_none());
    }
}
