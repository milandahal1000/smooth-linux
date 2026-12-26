//! Decode through GdkPixbuf. The shared bitmap format is premultiplied BGRA.
pub use crate::records::image::Pixels;
use gdk_pixbuf::Pixbuf;
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

const MAX_SIDE: i32 = 16384;
const MAX_PIXELS: i64 = 64 * 1024 * 1024;

fn check(w: i32, h: i32) -> Result<()> {
    if w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE || w as i64 * h as i64 > MAX_PIXELS {
        return Err(Error::new(ErrorKind::InvalidData, "unsupported image dimensions"));
    }
    Ok(())
}

fn pixels(p: Pixbuf) -> Result<Pixels> {
    let (w, h) = (p.width(), p.height());
    check(w, h)?;
    let stride = p.rowstride() as usize;
    let channels = p.n_channels() as usize;
    let bytes = p.read_pixel_bytes();
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for row in bytes.chunks(stride).take(h as usize) {
        for pixel in row.chunks_exact(channels).take(w as usize) {
            let a = *pixel.get(3).unwrap_or(&255);
            let scale = |v: u8| ((v as u16 * a as u16 + 127) / 255) as u8;
            bgra.extend_from_slice(&[scale(pixel[2]), scale(pixel[1]), scale(pixel[0]), a]);
        }
    }
    if bgra.len() != (w * h * 4) as usize {
        return Err(Error::new(ErrorKind::InvalidData, "incomplete image"));
    }
    Ok(Pixels { w: w as u32, h: h as u32, bgra })
}

pub fn load(path: &str, max: u32) -> Result<Pixels> {
    let (_, w, h) = Pixbuf::file_info(path).ok_or_else(|| Error::new(ErrorKind::InvalidData, "unknown image format"))?;
    check(w, h)?;
    let max = max.min(MAX_SIDE as u32) as i32;
    let img = if max > 0 && w.max(h) > max { Pixbuf::from_file_at_scale(path, max, max, true) } else { Pixbuf::from_file(path) };
    pixels(img.map_err(Error::other)?)
}

pub fn decode(bytes: &[u8], max: u32) -> Result<Pixels> {
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(bytes));
    let max = max.min(MAX_SIDE as u32) as i32;
    let img = if max > 0 { Pixbuf::from_stream_at_scale(&stream, max, max, true, gio::Cancellable::NONE) } else { Pixbuf::from_stream(&stream, gio::Cancellable::NONE) };
    pixels(img.map_err(Error::other)?)
}

pub fn save_png(path: &Path, p: &Pixels) -> Result<()> {
    check(p.w as i32, p.h as i32)?;
    if p.bgra.len() != p.w as usize * p.h as usize * 4 {
        return Err(Error::new(ErrorKind::InvalidData, "incomplete image"));
    }
    let surface = cairo::ImageSurface::create_for_data(p.bgra.clone(), cairo::Format::ARgb32, p.w as i32, p.h as i32, p.w as i32 * 4).map_err(Error::other)?;
    let mut file = std::fs::File::create(path)?;
    surface.write_to_png(&mut file).map_err(Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn png_alpha_and_row_padding() {
        let data = vec![0, 0, 255, 255, 32, 128, 0, 128, 0, 0, 0, 0];
        let s = cairo::ImageSurface::create_for_data(data.clone(), cairo::Format::ARgb32, 1, 3, 4).unwrap();
        let mut png = vec![];
        s.write_to_png(&mut png).unwrap();
        assert_eq!(decode(&png, 0).unwrap().bgra, data);
        assert!(decode(&[0, 1, 2], 0).is_err());
    }
}
