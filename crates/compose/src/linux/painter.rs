use cairo::{Context, Extend, Filter, Format, ImageSurface, LinearGradient};
use pango::{prelude::*, AttrFontFeatures, AttrList, FontDescription, Layout, Weight, SCALE};
use smooth_shapes::color::{Color, Palette};
use smooth_shapes::{rect, Rect};
use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::io::{Error, Result};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStyle {
    pub size: f32,
    pub weight: u16,
    pub align: Align,
    pub color: Color,
    pub wrap: bool,
}

type Widths = HashMap<(String, u32, u16), (f32, f32)>;

pub struct Shared {
    context: pango::Context,
    family: RefCell<String>,
    widths: RefCell<Widths>,
    features: AttrList,
}

fn units(v: f32) -> i32 {
    (v * SCALE as f32).round() as i32
}

impl Shared {
    pub(super) fn new() -> Result<Self> {
        let context = pangocairo::FontMap::new().create_context();
        let mut options = cairo::FontOptions::new().map_err(Error::other)?;
        options.set_antialias(cairo::Antialias::Gray);
        options.set_hint_metrics(cairo::HintMetrics::Off);
        pangocairo::functions::context_set_font_options(&context, Some(&options));
        let features = AttrList::new();
        features.insert(AttrFontFeatures::new("tnum=1"));
        Ok(Self { context, features, family: RefCell::new("Adwaita Sans, sans-serif".to_string()), widths: RefCell::default() })
    }

    pub fn has_family(&self, name: &str) -> bool {
        self.context.list_families().iter().any(|f| f.name().eq_ignore_ascii_case(name))
    }

    pub fn set_family(&self, name: &str) {
        *self.family.borrow_mut() = if self.has_family(name) { name } else { "Adwaita Sans, sans-serif" }.to_owned();
        self.widths.borrow_mut().clear();
    }

    fn layout(&self, s: &str, size: f32, weight: u16, wrap: Option<f32>) -> Layout {
        let mut desc = FontDescription::new();
        desc.set_family(&self.family.borrow());
        desc.set_absolute_size(size as f64 * SCALE as f64);
        desc.set_weight(match weight {
            ..=350 => Weight::Light,
            351..=449 => Weight::Normal,
            450..=549 => Weight::Medium,
            550..=649 => Weight::Semibold,
            650..=749 => Weight::Bold,
            _ => Weight::Ultrabold,
        });
        let l = Layout::new(&self.context);
        l.set_attributes(Some(&self.features));
        l.set_font_description(Some(&desc));
        if let Some(w) = wrap {
            l.set_width(units(w.max(1.0)));
            l.set_wrap(pango::WrapMode::WordChar);
        } else {
            l.set_single_paragraph_mode(true);
        }
        // Window titles, clipboard text and other external strings can contain NULs.
        l.set_text(s.split('\0').next().unwrap_or_default());
        l
    }

    pub fn measure(&self, s: &str, size: f32, weight: u16, wrap: Option<f32>) -> (f32, f32) {
        let key = (s.to_owned(), size.to_bits(), weight);
        if let Some(m) = self.widths.borrow().get(&key).filter(|_| wrap.is_none()) {
            return *m;
        }
        let (w, h) = self.layout(s, size, weight, wrap).size();
        let out = (w as f32 / SCALE as f32, h as f32 / SCALE as f32);
        if wrap.is_none() && s.len() <= 512 {
            let mut widths = self.widths.borrow_mut();
            if widths.len() >= 2000 {
                widths.clear();
            }
            widths.insert(key, out);
        }
        out
    }

    pub fn char_at(&self, text: &str, size: f32, weight: u16, x: f32) -> usize {
        let (_, index, trailing) = self.layout(text, size, weight, None).xy_to_index(units(x), 0);
        // Pango's index is a byte offset, 'trailing' counts Unicode scalars.
        text[..index as usize].chars().count() + trailing as usize
    }
}

pub struct Bitmap {
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
    image: OnceCell<Option<ImageSurface>>,
}

impl Bitmap {
    pub fn new(w: u32, h: u32, bgra: Vec<u8>) -> Rc<Self> {
        assert_eq!(bgra.len(), w as usize * h as usize * 4);
        Rc::new(Self { w, h, bgra, image: OnceCell::new() })
    }

    fn surface(&self) -> Option<&ImageSurface> {
        self.image.get_or_init(|| ImageSurface::create_for_data(super::native_bgra(&self.bgra), Format::ARgb32, self.w as i32, self.h as i32, self.w as i32 * 4).ok()).as_ref()
    }
}

pub struct Painter<'a> {
    dc: &'a Context,
    shared: &'a Shared,
    pub scale: f32,
    pub size: (f32, f32),
    seen: Rect,
    clips: Vec<Rect>,
}

impl<'a> Painter<'a> {
    pub(super) fn new(dc: &'a Context, shared: &'a Shared, scale: f32, size: (f32, f32)) -> Self {
        Self { dc, shared, scale, size, seen: rect(0.0, 0.0, size.0, size.1), clips: Vec::new() }
    }

    pub fn shared(&self) -> &'a Shared {
        self.shared
    }

    pub fn area(&self) -> Rect {
        rect(0.0, 0.0, self.size.0, self.size.1)
    }

    pub fn sees(&self, a: Rect) -> bool {
        a.x < self.seen.right() && a.right() > self.seen.x && a.y < self.seen.bottom() && a.bottom() > self.seen.y
    }

    fn color(&self, c: Color) {
        self.dc.set_source_rgba(c.r.into(), c.g.into(), c.b.into(), c.a.into());
    }

    fn gradient(&self, a: Rect, stops: &[(f32, Color)], horizontal: bool) {
        let end = if horizontal { (a.right(), a.y) } else { (a.x, a.bottom()) };
        let brush = LinearGradient::new(a.x.into(), a.y.into(), end.0.into(), end.1.into());
        for &(t, c) in stops {
            brush.add_color_stop_rgba(t.into(), c.r.into(), c.g.into(), c.b.into(), c.a.into());
        }
        let _ = self.dc.set_source(&brush);
    }

    fn rounded(&self, a: Rect, radius: f32) {
        let dc = self.dc;
        let r = radius.min(a.w * 0.5).min(a.h * 0.5).max(0.0);
        dc.new_path();
        if r == 0.0 {
            dc.rectangle(a.x.into(), a.y.into(), a.w.into(), a.h.into());
            return;
        }
        dc.arc((a.right() - r).into(), (a.y + r).into(), r.into(), -FRAC_PI_2, 0.0);
        dc.arc((a.right() - r).into(), (a.bottom() - r).into(), r.into(), 0.0, FRAC_PI_2);
        dc.arc((a.x + r).into(), (a.bottom() - r).into(), r.into(), FRAC_PI_2, PI);
        dc.arc((a.x + r).into(), (a.y + r).into(), r.into(), PI, PI + FRAC_PI_2);
        dc.close_path();
    }

    pub fn fill(&self, a: Rect, radius: f32, col: Color) {
        if col.a <= 0.0 || a.w <= 0.0 || a.h <= 0.0 || !self.sees(a) {
            return;
        }
        self.rounded(a, radius);
        self.color(col);
        let _ = self.dc.fill();
    }

    pub fn fill_gradient(&self, a: Rect, radius: f32, stops: &[(f32, Color)], horizontal: bool) {
        self.rounded(a, radius);
        self.gradient(a, stops, horizontal);
        let _ = self.dc.fill();
    }

    pub fn stroke(&self, a: Rect, radius: f32, width: f32, col: Color) {
        let half = width * 0.5;
        self.rounded(a.inset(half, half), radius - half);
        self.color(col);
        self.dc.set_line_width(width.into());
        let _ = self.dc.stroke();
    }

    pub fn circle(&self, x: f32, y: f32, radius: f32, col: Color) {
        self.dc.new_path();
        self.dc.arc(x.into(), y.into(), radius.into(), 0.0, TAU);
        self.color(col);
        let _ = self.dc.fill();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn arc(&self, x: f32, y: f32, radius: f32, width: f32, from: f32, to: f32, col: Color) {
        let len = (to - from).clamp(0.0, 1.0);
        if len <= 0.002 {
            return;
        }
        let start = from as f64 * TAU - FRAC_PI_2;
        self.dc.new_path();
        self.dc.arc(x.into(), y.into(), radius.into(), start, start + len as f64 * TAU);
        self.color(col);
        self.dc.set_line_width(width.into());
        let _ = self.dc.stroke();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ring(&self, x: f32, y: f32, radius: f32, width: f32, value: f32, col: Color, track: Color) {
        self.arc(x, y, radius, width, 0.0, 1.0, track);
        self.arc(x, y, radius, width, 0.0, value.clamp(0.0, 1.0), col);
    }

    pub fn chart(&self, a: Rect, values: &[f32], width: f32, col: Color, fill: bool) {
        if values.len() < 2 {
            return;
        }
        let dc = self.dc;
        let step = a.w as f64 / (values.len() - 1) as f64;
        let y = |i: usize| (a.bottom() - values[i].clamp(0.0, 1.0) * a.h) as f64;
        let curve = || {
            dc.new_path();
            dc.move_to(a.x.into(), y(0));
            for i in 1..values.len() {
                let x = a.x as f64 + i as f64 * step;
                let mid = x - step * 0.5;
                dc.curve_to(mid, y(i - 1), mid, y(i), x, y(i));
            }
        };
        if fill {
            curve();
            dc.line_to(a.right().into(), a.bottom().into());
            dc.line_to(a.x.into(), a.bottom().into());
            dc.close_path();
            self.gradient(a, &[(0.0, col.alpha(col.a * 0.35)), (1.0, col.alpha(0.0))], false);
            let _ = dc.fill();
        }
        curve();
        self.color(col);
        dc.set_line_width(width.into());
        let _ = dc.stroke();
    }

    pub fn text(&self, s: &str, a: Rect, t: TextStyle) {
        if s.is_empty() || a.w <= 0.0 || a.h <= 0.0 || !self.sees(a) {
            return;
        }
        let l = self.shared.layout(s, t.size, t.weight, t.wrap.then_some(a.w));
        l.set_width(units(a.w));
        if !t.wrap {
            l.set_ellipsize(pango::EllipsizeMode::End);
        }
        l.set_alignment(match t.align {
            Align::Left => pango::Alignment::Left,
            Align::Center => pango::Alignment::Center,
            Align::Right => pango::Alignment::Right,
        });
        let y = if t.wrap { a.y } else { a.cy() - l.size().1 as f32 / (2 * SCALE) as f32 };
        let dc = self.dc;
        let _ = dc.save();
        self.rounded(a, 0.0);
        dc.clip();
        dc.move_to(a.x.into(), y.into());
        self.color(t.color);
        pangocairo::functions::show_layout(dc, &l);
        dc.new_path();
        let _ = dc.restore();
    }

    pub fn measure(&self, s: &str, size: f32, weight: u16) -> f32 {
        self.shared.measure(s, size, weight, None).0
    }

    pub fn height(&self, s: &str, size: f32, weight: u16, w: f32) -> f32 {
        self.shared.measure(s, size, weight, Some(w)).1
    }

    pub fn icon(&self, glyph: char, a: Rect, size: f32, col: Color) {
        if !self.sees(a) || size <= 0.0 {
            return;
        }
        if ('\u{e000}'..='\u{f8ff}').contains(&glyph) {
            let _ = self.dc.save();
            self.color(col);
            self.dc.translate(a.cx().into(), a.cy().into());
            self.dc.scale(size as f64 / 24.0, size as f64 / 24.0);
            self.dc.translate(-12.0, -12.0);
            super::icons::draw(self.dc, glyph);
            let _ = self.dc.restore();
        } else {
            self.text(&glyph.to_string(), a, TextStyle { size, weight: 400, align: Align::Center, color: col, wrap: false });
        }
    }

    pub fn glass(&self, r: Rect, radius: f32, pal: &Palette, shadows: bool) {
        if shadows {
            for i in (1..=14).rev() {
                let g = i as f32 * 1.6;
                self.fill(rect(r.x - g, r.y - g + 5.0, r.w + 2.0 * g, r.h + 2.0 * g), radius + g, Color::BLACK.alpha(if pal.dark { 0.018 } else { 0.007 }));
            }
        }
        self.fill_gradient(r, radius, &[(0.0, pal.tint.0), (1.0, pal.tint.1)], false);
        self.stroke(r, radius, 1.0, pal.rim);
    }

    /// Each island samples the same monitor-wide texture in screen coordinates.
    pub fn wallpaper(&self, b: &Bitmap, monitor: Rect, area: Rect, radius: f32) {
        let _ = self.dc.save();
        self.rounded(area, radius);
        self.dc.clip();
        self.image(b, monitor, 0., 1.);
        let _ = self.dc.restore();
    }
    pub fn image(&self, b: &Bitmap, a: Rect, radius: f32, opacity: f32) {
        self.place(b, a, radius, opacity, true);
    }

    pub fn image_fit(&self, b: &Bitmap, a: Rect, opacity: f32) {
        self.place(b, a, 0.0, opacity, false);
    }

    fn place(&self, b: &Bitmap, a: Rect, radius: f32, opacity: f32, crop: bool) {
        if !self.sees(a) || a.w <= 0.0 || a.h <= 0.0 || b.w == 0 || b.h == 0 {
            return;
        }
        let Some(image) = b.surface() else {
            return;
        };
        let (sx, sy) = (a.w / b.w as f32, a.h / b.h as f32);
        let scale = if crop { sx.max(sy) } else { sx.min(sy) };
        let dest = a.center(b.w as f32 * scale, b.h as f32 * scale);
        let dc = self.dc;
        let _ = dc.save();
        self.rounded(if crop { a } else { dest }, radius);
        dc.clip();
        dc.translate(dest.x.into(), dest.y.into());
        dc.scale(scale.into(), scale.into());
        let _ = dc.set_source_surface(image, 0.0, 0.0);
        dc.source().set_extend(Extend::Pad);
        dc.source().set_filter(Filter::Good);
        let _ = dc.paint_with_alpha(opacity.into());
        let _ = dc.restore();
    }

    pub fn inner(&mut self, r: Rect, draw: impl FnOnce(&mut Painter)) {
        let _ = self.dc.save();
        self.dc.translate(r.x.into(), r.y.into());
        let mut p = Painter::new(self.dc, self.shared, self.scale, (r.w, r.h));
        p.seen = self.seen.offset(-r.x, -r.y);
        draw(&mut p);
        drop(p);
        let _ = self.dc.restore();
    }

    pub fn clip(&mut self, a: Rect) {
        let _ = self.dc.save();
        self.rounded(a, 0.0);
        self.dc.clip();
        self.clips.push(self.seen);
        let s = self.seen;
        let (x, y) = (s.x.max(a.x), s.y.max(a.y));
        self.seen = rect(x, y, (s.right().min(a.right()) - x).max(0.0), (s.bottom().min(a.bottom()) - y).max(0.0));
    }

    pub fn unclip(&mut self) {
        if let Some(seen) = self.clips.pop() {
            self.seen = seen;
            let _ = self.dc.restore();
        }
    }
}

impl Drop for Painter<'_> {
    fn drop(&mut self) {
        while !self.clips.is_empty() {
            self.unclip();
        }
    }
}
