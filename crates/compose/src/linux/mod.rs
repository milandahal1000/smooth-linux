//! Rasterise only the layers the shell has invalidated. Their backing pixels are
//! premultiplied BGRA, matching the offscreen output used by the Windows views.
mod icons;
pub mod painter;
pub use painter::{Align, Bitmap, Painter, TextStyle};

use cairo::{Context, Format, ImageSurface, LineCap, LineJoin};
use painter::Shared;
use std::io::{Error, ErrorKind, Result};
use std::rc::Rc;

pub struct Gfx {
    pub shared: Rc<Shared>,
}

impl Gfx {
    pub fn new() -> Result<Rc<Self>> {
        Ok(Rc::new(Self { shared: Rc::new(Self::fonts()?) }))
    }

    pub fn fonts() -> Result<Shared> {
        Shared::new()
    }

    pub fn offscreen(&self, w: u32, h: u32, scale: f32, draw: impl FnOnce(&mut Painter)) -> Result<Vec<u8>> {
        // Guard allocations against nonsensical scales supplied to --render.
        if !scale.is_finite() || scale <= 0.0 || w == 0 || h == 0 || u64::from(w) * u64::from(h) > 32 * 1024 * 1024 {
            return Err(Error::new(ErrorKind::InvalidInput, "invalid render dimensions or scale"));
        }
        let image = ImageSurface::create(Format::ARgb32, w as i32, h as i32).map_err(Error::other)?;
        {
            let dc = Context::new(&image).map_err(Error::other)?;
            dc.scale(scale.into(), scale.into());
            dc.set_line_cap(LineCap::Round);
            dc.set_line_join(LineJoin::Round);
            draw(&mut Painter::new(&dc, &self.shared, scale, (w as f32 / scale, h as f32 / scale)));
            // Cairo errors are sticky, including errors raised by the draw callback.
            dc.status().map_err(Error::other)?;
        }
        let data = image.take_data().map_err(Error::other)?;
        Ok(native_bgra(&data))
    }
}

// Cairo's ARgb32 is a native-endian u32, while Bitmap is always BGRA.
fn native_bgra(data: &[u8]) -> Vec<u8> {
    #[cfg(target_endian = "big")]
    return data.as_chunks::<4>().0.iter().flat_map(|v| v.iter().rev().copied()).collect();
    #[cfg(target_endian = "little")]
    data.to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use smooth_shapes::color::{rgb, Color};
    use smooth_shapes::rect;

    #[test]
    fn transparent_premultiplied_bgra_at_fractional_scale() {
        let gfx = Gfx::new().unwrap();
        let bytes = gfx
            .offscreen(10, 5, 1.25, |p| {
                assert_eq!(p.size, (8., 4.));
                p.clip(rect(4., 0., 4., 4.));
                p.inner(rect(4., 0., 4., 4.), |p| {
                    p.fill(rect(-4., 0., 8., 4.), 0., rgb(0xff0000).alpha(0.5));
                });
            })
            .unwrap();
        for row in bytes.as_chunks::<40>().0 {
            assert_eq!(row[..20], [0u8; 20]);
            assert!(row[20..].as_chunks::<4>().0.iter().all(|px| *px == [0, 0, 128, 128]));
        }
    }

    #[test]
    fn oversized_and_degenerate_renders_do_not_call_draw() {
        let gfx = Gfx::new().unwrap();
        for (w, h, scale) in [(u32::MAX, u32::MAX, 1.), (0, 10, 1.), (10, 10, f32::NAN), (10, 10, 0.)] {
            assert!(gfx.offscreen(w, h, scale, |_| unreachable!()).is_err());
        }
    }

    #[test]
    fn line_metrics_are_safe_for_non_ascii_window_titles() {
        let shared = Gfx::fonts().unwrap();
        let title = "Łódź • 東京";
        let (width, height) = shared.measure(title, 16., 400, None);
        assert!(width > 0. && height > 0.);
        assert_eq!(shared.char_at(title, 16., 400, width + 5.), title.chars().count());
        assert_eq!(shared.measure(&format!("{title}\0suffix"), 16., 400, None), (width, height));
        assert!(shared.measure(title, 16., 400, Some(width / 2.)).1 > height);
    }

    #[test]
    fn signal_and_battery_states_have_distinct_vector_drawings() {
        let gfx = Gfx::new().unwrap();
        let draw = |id| gfx.offscreen(24, 24, 1., |p| p.icon(char::from_u32(id).unwrap(), p.area(), 24., Color::WHITE)).unwrap();
        for ids in [&[0xeb5e, 0xe872, 0xe873, 0xe874, 0xe701][..], &[0xe992, 0xe993, 0xe994, 0xe995], &[0xe850, 0xe855, 0xe83f], &[0xe85a, 0xe85f, 0xea93]] {
            let mut prev = vec![0u8; 24 * 24 * 4];
            for &id in ids {
                let px = draw(id);
                assert_ne!(px, prev);
                prev = px;
            }
        }
    }
}
