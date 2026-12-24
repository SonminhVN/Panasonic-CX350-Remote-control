//! Anti-aliased shapes, text and pictures, drawn by the program itself: no graphics card is needed.
use ab_glyph::{Font, FontRef, GlyphId, PxScale, ScaleFont};
use ab_glyph_rasterizer::{Point, Rasterizer, point};
use std::collections::HashMap;
use std::sync::LazyLock;

// Be Vietnam Pro, under the SIL Open Font License (fonts/OFL.txt).
static FONTS: LazyLock<[FontRef<'static>; 2]> = LazyLock::new(|| {
    [FontRef::try_from_slice(include_bytes!("../fonts/Regular.ttf")).unwrap(), FontRef::try_from_slice(include_bytes!("../fonts/SemiBold.ttf")).unwrap()]
});

/// A colour, premultiplied.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct C {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}
pub const fn rgb(v: u32) -> C {
    C { r: (v >> 16) as u8, g: (v >> 8) as u8, b: v as u8, a: 255 }
}
impl C {
    /// Makes a colour translucent.
    pub fn fade(self, a: f32) -> C {
        let m = |x: u8| (x as f32 * a) as u8;
        C { r: m(self.r), g: m(self.g), b: m(self.b), a: m(self.a) }
    }
    pub fn mix(self, o: C, t: f32) -> C {
        let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t) as u8;
        C { r: m(self.r, o.r), g: m(self.g, o.g), b: m(self.b, o.b), a: m(self.a, o.a) }
    }
    fn px(self) -> u32 {
        (self.r as u32) << 16 | (self.g as u32) << 8 | self.b as u32
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}
impl Rect {
    pub fn cut(self, o: Rect) -> Rect {
        let r = Rect { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) };
        if r.x0 >= r.x1 || r.y0 >= r.y1 { Rect::default() } else { r }
    }
    pub fn empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }
    pub fn has(self, x: i32, y: i32) -> bool {
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }
    pub fn w(self) -> i32 {
        self.x1 - self.x0
    }
    pub fn h(self) -> i32 {
        self.y1 - self.y0
    }
}

/// Pixels as 0x00RRGGBB, which is also what Windows takes.
#[derive(Clone, Default)]
pub struct Pic {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
}
impl Pic {
    pub fn new(w: usize, h: usize) -> Pic {
        let (w, h) = (w.max(1), h.max(1));
        Pic { w, h, px: vec![0; w * h] }
    }
    pub fn decode(b: &[u8]) -> Option<Pic> {
        let i = image::load_from_memory(b).ok()?.to_rgb8();
        Some(Pic { w: i.width() as usize, h: i.height() as usize, px: i.pixels().map(|p| (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32).collect() })
    }
}

type FaceKey = (bool, i32); // bold, quarter pixels
struct Glyph {
    alpha: Vec<u8>,
    w: i32,
    h: i32,
    x: i32, // from the pen on the base line
    y: i32,
}

pub struct Canvas {
    pub p: Pic,
    pub clip: Rect,
    glyphs: HashMap<(FaceKey, GlyphId, u8), Glyph>,
    widths: HashMap<(FaceKey, String), f32>,
}

fn round(v: f32) -> i32 {
    (v + 0.5).floor() as i32
}

fn over(d: &mut u32, s: C, m: u32) {
    let k = 255 - s.a as u32 * m / 255;
    let f = |c: u8, sh: u32| (c as u32 * m / 255 + (*d >> sh & 255) * k / 255) << sh;
    *d = f(s.r, 16) | f(s.g, 8) | f(s.b, 0);
}

fn face(k: FaceKey) -> ab_glyph::PxScaleFont<&'static FontRef<'static>> {
    let f = &FONTS[k.0 as usize];
    // sizes are given for the em square
    f.as_scaled(PxScale::from(k.1 as f32 / 4.0 * f.height_unscaled() / f.units_per_em().unwrap_or(1000.0)))
}
fn key(size: f32, bold: bool) -> FaceKey {
    (bold, round(size * 4.0).max(16))
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Canvas {
        let mut c = Canvas { p: Pic::new(w, h), clip: Rect::default(), glyphs: HashMap::new(), widths: HashMap::new() };
        c.clip = c.bounds();
        c
    }
    pub fn resize(&mut self, w: usize, h: usize) {
        self.p = Pic::new(w, h);
        self.clip = self.bounds();
    }
    pub fn bounds(&self) -> Rect {
        Rect { x0: 0, y0: 0, x1: self.p.w as i32, y1: self.p.h as i32 }
    }
    fn row(&mut self, y: i32, x0: i32, x1: i32) -> &mut [u32] {
        let o = y as usize * self.p.w;
        &mut self.p.px[o + x0 as usize..o + x1 as usize]
    }

    /// Paints whole pixels, shading from top to bottom.
    pub fn fill(&mut self, x: f32, y: f32, w: f32, h: f32, top: C, bottom: C) {
        // a thin line is never lost between two pixels
        let end = |a: f32, l: f32| if l > 0.0 { round(a + l).max(round(a) + 1) } else { round(a) };
        let r = Rect { x0: round(x), y0: round(y), x1: end(x, w), y1: end(y, h) };
        let i = r.cut(self.clip);
        for yy in i.y0..i.y1 {
            let s = if top == bottom { top } else { top.mix(bottom, (yy - r.y0) as f32 / r.h() as f32) };
            let row = self.row(yy, i.x0, i.x1);
            if s.a == 255 {
                row.fill(s.px());
            } else {
                row.iter_mut().for_each(|d| over(d, s, 255));
            }
        }
    }

    /// Paints the inside of a path within the given bounds.
    fn shape(&mut self, b: [f32; 4], top: C, bottom: C, build: impl FnOnce(&mut Rasterizer, f32, f32)) {
        let r = Rect { x0: b[0].floor() as i32, y0: b[1].floor() as i32, x1: b[2].ceil() as i32 + 1, y1: b[3].ceil() as i32 + 1 };
        let i = r.cut(self.clip);
        if i.empty() {
            return;
        }
        let mut ras = Rasterizer::new(r.w() as usize, r.h() as usize);
        build(&mut ras, r.x0 as f32, r.y0 as f32);
        let w = self.p.w;
        let px = &mut self.p.px;
        ras.for_each_pixel_2d(|x, y, a| {
            let (x, y) = (r.x0 + x as i32, r.y0 + y as i32);
            if a > 0.002 && i.has(x, y) {
                let s = if top == bottom { top } else { top.mix(bottom, ((y as f32 - b[1]) / (b[3] - b[1])).clamp(0.0, 1.0)) };
                over(&mut px[y as usize * w + x as usize], s, (a.min(1.0) * 255.0) as u32);
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn round(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, top: C, bottom: C) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let r = r.min(w / 2.0).min(h / 2.0);
        self.shape([x, y, x + w, y + h], top, bottom, |p, ox, oy| {
            let (x, y) = (x - ox, y - oy);
            let k = r * (1.0 - 0.5523);
            let (l, t, rr, b) = (x, y, x + w, y + h);
            p.draw_line(point(l + r, t), point(rr - r, t));
            p.draw_cubic(point(rr - r, t), point(rr - k, t), point(rr, t + k), point(rr, t + r));
            p.draw_line(point(rr, t + r), point(rr, b - r));
            p.draw_cubic(point(rr, b - r), point(rr, b - k), point(rr - k, b), point(rr - r, b));
            p.draw_line(point(rr - r, b), point(l + r, b));
            p.draw_cubic(point(l + r, b), point(l + k, b), point(l, b - k), point(l, b - r));
            p.draw_line(point(l, b - r), point(l, t + r));
            p.draw_cubic(point(l, t + r), point(l, t + k), point(l + k, t), point(l + r, t));
        });
    }
    pub fn disc(&mut self, cx: f32, cy: f32, r: f32, top: C, bottom: C) {
        self.round(cx - r, cy - r, 2.0 * r, 2.0 * r, r, top, bottom);
    }
    pub fn poly(&mut self, pts: &[(f32, f32)], col: C) {
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for p in pts {
            b = [b[0].min(p.0), b[1].min(p.1), b[2].max(p.0), b[3].max(p.1)];
        }
        self.shape(b, col, col, |r, ox, oy| {
            let at = |i: usize| -> Point { point(pts[i % pts.len()].0 - ox, pts[i % pts.len()].1 - oy) };
            for i in 0..pts.len() {
                r.draw_line(at(i), at(i + 1));
            }
        });
    }
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, col: C) {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let n = dx.hypot(dy);
        if n > 0.0 {
            let (nx, ny) = (-dy / n * w / 2.0, dx / n * w / 2.0);
            self.poly(&[(x0 + nx, y0 + ny), (x1 + nx, y1 + ny), (x1 - nx, y1 - ny), (x0 - nx, y0 - ny)], col);
        }
    }
    pub fn ring(&mut self, x: f32, y: f32, r: f32, w: f32, col: C) {
        let at = |i: i32, r: f32| {
            let (s, k) = (i as f32 * std::f32::consts::TAU / 48.0).sin_cos();
            (x + r * s, y - r * k)
        };
        let pts: Vec<_> = (0..=48).map(|i| at(i, r)).chain((0..=48).rev().map(|i| at(i, r - w))).collect();
        self.poly(&pts, col);
    }

    /// Draws a picture stretched into a box, keeping its proportions.
    pub fn picture(&mut self, src: &Pic, x: f32, y: f32, w: f32, h: f32) {
        let s = (w / src.w as f32).min(h / src.h as f32);
        let (pw, ph) = (src.w as f32 * s, src.h as f32 * s);
        let (x, y) = (x + (w - pw) / 2.0, y + (h - ph) / 2.0);
        let r = Rect { x0: round(x), y0: round(y), x1: round(x + pw), y1: round(y + ph) };
        let i = r.cut(self.clip);
        if i.empty() {
            return;
        }
        // where each column and row falls, in 1/256 of a pixel
        let map = |n: i32, size: usize, i: i32| ((((i as f32 + 0.5) * size as f32 / n as f32 - 0.5).max(0.0) * 256.0) as usize).min((size - 1) * 256);
        let xs: Vec<usize> = (i.x0..i.x1).map(|v| map(r.w(), src.w, v - r.x0)).collect();
        for yy in i.y0..i.y1 {
            let v = map(r.h(), src.h, yy - r.y0);
            let (y0, fy) = (v >> 8, (v & 255) as u32);
            let y1 = (y0 + 1).min(src.h - 1);
            let row = self.row(yy, i.x0, i.x1);
            for (d, &u) in row.iter_mut().zip(&xs) {
                let (x0, fx) = (u >> 8, (u & 255) as u32);
                let x1 = (x0 + 1).min(src.w - 1);
                let q = [src.px[y0 * src.w + x0], src.px[y0 * src.w + x1], src.px[y1 * src.w + x0], src.px[y1 * src.w + x1]];
                let f = |sh: u32| {
                    let c = |i: usize| q[i] >> sh & 255;
                    ((c(0) * (256 - fx) + c(1) * fx) * (256 - fy) + (c(2) * (256 - fx) + c(3) * fx) * fy) >> 16
                };
                *d = f(16) << 16 | f(8) << 8 | f(0);
            }
        }
    }

    pub fn width(&mut self, s: &str, size: f32, bold: bool) -> f32 {
        let k = key(size, bold);
        if self.widths.len() > 6000 {
            self.widths.clear();
        }
        if let Some(w) = self.widths.get(&(k, s.to_string())) {
            return *w;
        }
        let f = face(k);
        let (mut w, mut last) = (0.0, None);
        for ch in s.chars() {
            let g = f.glyph_id(ch);
            w += last.map_or(0.0, |l| f.kern(l, g)) + f.h_advance(g);
            last = Some(g);
        }
        self.widths.insert((k, s.into()), w);
        w
    }

    /// Writes with the pen starting at x on the base line y.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&mut self, x: f32, y: f32, s: &str, size: f32, bold: bool, col: C) {
        let k = key(size, bold);
        let f = face(k);
        let (mut pen, base, mut last) = (x, round(y), None);
        if self.glyphs.len() > 8000 {
            self.glyphs.clear(); // sizes change while a window is being resized
        }
        for ch in s.chars() {
            let g = f.glyph_id(ch);
            pen += last.map_or(0.0, |l| f.kern(l, g));
            last = Some(g);
            let sub = ((pen - pen.floor()) * 4.0) as u8 & 3;
            let gl = self.glyphs.entry((k, g, sub)).or_insert_with(|| {
                let o = f.outline_glyph(g.with_scale_and_position(f.scale(), point(sub as f32 / 4.0, 0.0)));
                let Some(o) = o else { return Glyph { alpha: vec![], w: 0, h: 0, x: 0, y: 0 } };
                let b = o.px_bounds();
                let (w, h) = (b.width() as i32, b.height() as i32);
                let mut alpha = vec![0; (w * h) as usize];
                o.draw(|x, y, c| {
                    if let Some(a) = alpha.get_mut((y as i32 * w + x as i32) as usize) {
                        *a = (c.min(1.0) * 255.0) as u8;
                    }
                });
                Glyph { alpha, w, h, x: b.min.x as i32, y: b.min.y as i32 }
            });
            let (px, py) = (pen.floor() as i32 + gl.x, base + gl.y);
            let i = Rect { x0: px, y0: py, x1: px + gl.w, y1: py + gl.h }.cut(self.clip);
            for yy in i.y0..i.y1 {
                let a = &gl.alpha[((yy - py) * gl.w + i.x0 - px) as usize..];
                let o = yy as usize * self.p.w;
                for (d, &a) in self.p.px[o + i.x0 as usize..o + i.x1 as usize].iter_mut().zip(a) {
                    if a != 0 {
                        over(d, col, a as u32);
                    }
                }
            }
            pen += f.h_advance(g);
        }
    }
}
