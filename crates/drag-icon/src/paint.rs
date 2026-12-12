//! Rasterize once at the output's scale. Cairo ARGB32 and wl_shm ARGB8888
//! both use premultiplied components in native byte order.
use super::Style;
use pangocairo::{cairo, functions, pango};
use std::f64::consts::FRAC_PI_2;

const MAX_WIDTH: i32 = 320;
const MAX_HEIGHT: i32 = 48;
// Leave room for the pointer, including compositors that ignore icon offsets.
const LEFT: i32 = 12;
const TOP: i32 = 16;

fn color(ctx: &cairo::Context, [r, g, b, a]: [f32; 4]) {
    ctx.set_source_rgba(r.into(), g.into(), b.into(), a.into());
}

pub(super) fn render(text: &str, style: &Style) -> Option<(cairo::ImageSurface, i32)> {
    let scale = style.scale.ceil().clamp(1., 4.) as i32;
    if scale == 0 || text.is_empty() || text.contains('\0') || !style.font_size.is_finite() {
        return None;
    }
    let mut font = pango::FontDescription::new();
    let family = match style.font_family.as_str() {
        "" | ".SystemUIFont" => "Sans",
        name => name,
    };
    font.set_family(family);
    font.set_absolute_size(
        f64::from(style.font_size.clamp(9., 24.)) * f64::from(scale * pango::SCALE),
    );
    let measure = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1).ok()?;
    let layout = functions::create_layout(&cairo::Context::new(&measure).ok()?);
    layout.set_font_description(Some(&font));
    layout.set_single_paragraph_mode(true);
    layout.set_text(text);
    let limit = (MAX_WIDTH - 18) * scale;
    if layout.pixel_size().0 > limit {
        layout.set_width(limit * pango::SCALE);
        layout.set_ellipsize(pango::EllipsizeMode::Middle);
    }
    let (w, h) = layout.pixel_size();
    let width = ((w + scale - 1) / scale + 18).clamp(24, MAX_WIDTH);
    let height = ((h + scale - 1) / scale + 10).clamp(26, MAX_HEIGHT);
    let image = cairo::ImageSurface::create(
        cairo::Format::ARgb32,
        (width + LEFT) * scale,
        (height + TOP) * scale,
    )
    .ok()?;
    let ctx = cairo::Context::new(&image).ok()?;
    ctx.translate(f64::from(LEFT * scale), f64::from(TOP * scale));
    let s = f64::from(scale);
    let right = f64::from(width * scale) - s / 2.;
    let bottom = f64::from(height * scale) - s / 2.;
    let r = 4. * s;
    let start = r + s / 2.;
    for (i, (x, y)) in [
        (right - r, start),
        (right - r, bottom - r),
        (start, bottom - r),
        (start, start),
    ]
    .into_iter()
    .enumerate()
    {
        let end = i as f64 * FRAC_PI_2;
        ctx.arc(x, y, r, end - FRAC_PI_2, end);
    }
    ctx.close_path();
    color(&ctx, style.surface);
    ctx.fill_preserve().ok()?;
    ctx.set_line_width(s);
    color(&ctx, style.border);
    ctx.stroke().ok()?;
    color(&ctx, style.text);
    ctx.move_to(9. * s, f64::from((height * scale - h) / 2));
    functions::show_layout(&ctx, &layout);
    ctx.status().ok()?;
    Some((image, scale))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub fn style(scale: f32) -> Style {
        Style {
            font_family: "Sans".into(),
            font_size: 12.,
            scale,
            surface: [0., 0., 0., 1.],
            border: [0.3, 0.3, 0.3, 1.],
            text: [1.; 4],
        }
    }

    #[test]
    fn visible_text_clear_hotspot_and_bounded_scaled_image() {
        for (factor, expected) in [(1., 1), (1.25, 2), (2., 2), (8., 4)] {
            let (mut image, scale) =
                render(&format!("模型 å {}.stl", "W".repeat(220)), &style(factor)).unwrap();
            assert_eq!(scale, expected);
            assert_eq!(image.width(), (MAX_WIDTH + LEFT) * scale);
            assert!(image.height() <= (MAX_HEIGHT + TOP) * scale);
            assert_eq!(image.height() % scale, 0);
            let stride = image.stride() as usize;
            let data = image.data().unwrap();
            assert!(
                data[..stride * (TOP * scale) as usize]
                    .iter()
                    .all(|b| *b == 0)
            );
            assert!(
                data.as_chunks::<4>()
                    .0
                    .iter()
                    .filter(|pixel| pixel.iter().all(|b| *b > 160))
                    .count()
                    > 25
            );
        }
    }
}
