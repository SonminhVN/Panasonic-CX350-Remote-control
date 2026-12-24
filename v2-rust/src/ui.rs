//! An immediate-mode toolkit: every frame draws the controls and answers whether they were used. Positions are in
//! design units, placed on the canvas by ox, oy and the zoom z.
use crate::gfx::*;
use std::collections::HashMap;
use std::time::Instant;

// Colours follow the camera maker's hardware ROP, as on the web page.
pub const DESK: C = rgb(0x0c0d0e);
pub const BODY: C = rgb(0x1b1c1e);
pub const METAL1: C = rgb(0x686b6f);
pub const METAL2: C = rgb(0x57595d);
pub const WELL: C = rgb(0x08090a);
pub const INK: C = rgb(0xf4f4f2);
pub const SOFT: C = rgb(0xc2c5c8);
pub const BLACK: C = rgb(0);
pub const WHITE: C = rgb(0xffffff);
pub const ORANGE: C = rgb(0xff7a26);
pub const GREEN: C = rgb(0x3ccb7c);
pub const RED: C = rgb(0xd5301f);
pub const BLUE: C = rgb(0x2f8be0);
pub const LCD: C = rgb(0x0b1a22);
pub const LCD_INK: C = rgb(0xd9f1f5);
pub const LCD_DIM: C = rgb(0x86a9b3);
pub const SEG: C = rgb(0xffb14a);
const CAP1: C = rgb(0xe6e8ea);
const CAP2: C = rgb(0xb4b8bc);
pub const DARK: C = rgb(0x17181a);
pub const SHEET: C = rgb(0x35383b);
pub const BTN: C = rgb(0x44474b);
pub const EDGE: C = rgb(0x505357);
pub const BAD: C = rgb(0xffb1a8);
pub const PLATE: C = rgb(0x26282b);

// Keys with a meaning of their own, by their Windows codes.
pub const PG_UP: u32 = 0x21;
pub const PG_DN: u32 = 0x22;
pub const END: u32 = 0x23;
pub const HOME: u32 = 0x24;
pub const LEFT: u32 = 0x25;
pub const UP: u32 = 0x26;
pub const RIGHT: u32 = 0x27;
pub const DOWN: u32 = 0x28;
pub const DELETE: u32 = 0x2E;
pub const TAB: u32 = 9;
pub const ENTER: u32 = 13;
pub const ESC: u32 = 27;

#[derive(Clone, Copy, PartialEq)]
pub enum Al {
    L,
    C,
    R,
}

pub type Paste = Box<dyn Fn() -> String>;

pub struct Popup {
    id: String,
    r: Rect,
    z: f32,
    items: Vec<(String, String)>, // value and label; an empty value is a heading
    scroll: f32,
    fresh: bool,
}

pub struct Ui {
    pub c: Canvas,
    pub ox: f32,
    pub oy: f32,
    pub z: f32,
    pub mx: f32, // mouse, in pixels
    pub my: f32,
    pub down: bool,
    pub pressed: bool, // events of this frame
    pub released: bool,
    pub dbl: bool,
    pub wheel: f32,
    pub shift: bool,
    pub keys: Vec<u32>,
    pub chars: Vec<char>,
    pub active: String,  // control being dragged
    pub focus: String,   // control with the keyboard
    pub blocked: bool,   // a dialog above takes all input
    pub grab: (f32, f32),
    pub grab_v: f32,
    caret: usize,
    all: bool, // the whole text is selected
    pub places: HashMap<String, Rect>,
    pub order: Vec<String>, // text fields, for the Tab key
    pub paste: Option<Paste>,
    pub pop: Option<Popup>,
    picked: Option<(String, String)>, // from an open list: its id and the value
    pub now: Instant,
    pub start: Instant,
}

pub fn dim(c: C, off: bool) -> C {
    if off { c.mix(rgb(0x2c2e31), 0.62) } else { c }
}

impl Ui {
    pub fn new() -> Ui {
        let t = Instant::now();
        Ui {
            c: Canvas::new(1, 1), ox: 0.0, oy: 0.0, z: 1.0, mx: -1.0, my: -1.0, down: false, pressed: false, released: false, dbl: false, wheel: 0.0,
            shift: false, keys: vec![], chars: vec![], active: String::new(), focus: String::new(), blocked: false, grab: (0.0, 0.0), grab_v: 0.0,
            caret: 0, all: false, places: HashMap::new(), order: vec![], paste: None, pop: None, picked: None, now: t, start: t,
        }
    }
    pub fn x(&self, x: f32) -> f32 {
        self.ox + x * self.z
    }
    pub fn y(&self, y: f32) -> f32 {
        self.oy + y * self.z
    }
    pub fn key(&self, k: u32) -> bool {
        self.keys.contains(&k)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn shade(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, top: C, bottom: C) {
        let (px, py, z) = (self.x(x), self.y(y), self.z);
        if r == 0.0 { self.c.fill(px, py, w * z, h * z, top, bottom) } else { self.c.round(px, py, w * z, h * z, r * z, top, bottom) }
    }
    pub fn bx(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, c: C) {
        self.shade(x, y, w, h, r, c, c);
    }
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, w: f32, col: C) {
        let (a, b, c, d) = (self.x(x0), self.y(y0), self.x(x1), self.y(y1));
        self.c.line(a, b, c, d, (w * self.z).max(1.0), col);
    }
    pub fn tri(&mut self, p: [(f32, f32); 3], col: C) {
        let p = p.map(|(x, y)| (self.x(x), self.y(y)));
        self.c.poly(&p, col);
    }
    pub fn width(&mut self, s: &str, size: f32, bold: bool) -> f32 {
        self.c.width(s, size * self.z, bold) / self.z
    }

    /// Writes one line centred vertically in a box, shrinking it if it does not fit.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&mut self, x: f32, y: f32, w: f32, h: f32, s: &str, size: f32, bold: bool, col: C, al: Al) {
        let mut size = size;
        let mut tw = self.width(s, size, bold);
        if tw > w && w > 0.0 {
            size = (size * 0.6).max(size * w / tw);
            tw = self.width(s, size, bold);
        }
        let x = match al {
            Al::L => x,
            Al::C => x + (w - tw) / 2.0,
            Al::R => x + w - tw,
        };
        let (px, py) = (self.x(x), self.y(y + h / 2.0 + size * 0.36));
        self.c.text(px, py, s, size * self.z, bold, col);
    }

    /// Breaks a text into lines no wider than w.
    pub fn wrap(&mut self, s: &str, w: f32, size: f32) -> Vec<String> {
        let mut out = vec![];
        for para in s.split('\n') {
            let mut line = String::new();
            for word in para.split_whitespace() {
                let next = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if !line.is_empty() && self.width(&next, size, false) > w {
                    out.push(std::mem::replace(&mut line, word.to_string()));
                } else {
                    line = next;
                }
            }
            out.push(line);
        }
        out
    }
    /// Writes a wrapped text and returns its height.
    pub fn para(&mut self, x: f32, y: f32, w: f32, s: &str, size: f32, col: C) -> f32 {
        let lines = self.wrap(s, w, size);
        for (i, l) in lines.iter().enumerate() {
            self.text(x, y + i as f32 * size * 1.4, w, size * 1.4, l, size, false, col, Al::L);
        }
        lines.len() as f32 * size * 1.4
    }

    pub fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        let r = |v: f32| (v + 0.5).floor() as i32;
        Rect { x0: r(self.x(x)), y0: r(self.y(y)), x1: r(self.x(x + w)), y1: r(self.y(y + h)) }
    }
    /// Limits drawing and input to a box; the caller puts the returned clip back.
    pub fn clip_to(&mut self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        let old = self.c.clip;
        self.c.clip = old.cut(self.rect(x, y, w, h));
        old
    }
    pub fn inside(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        !self.blocked && self.rect(x, y, w, h).cut(self.c.clip).has(self.mx as i32, self.my as i32)
    }
    fn place(&mut self, id: &str, x: f32, y: f32, w: f32, h: f32) {
        let r = self.rect(x, y, w, h).cut(self.c.clip);
        self.places.insert(id.into(), r);
    }

    /// Handles the mouse for a button and reports a completed click.
    pub fn click(&mut self, id: &str, x: f32, y: f32, w: f32, h: f32, off: bool) -> bool {
        self.place(id, x, y, w, h);
        if off {
            if self.active == id {
                self.active.clear();
            }
            return false;
        }
        let hit = self.inside(x, y, w, h);
        if hit && self.pressed {
            (self.active, self.focus) = (id.into(), id.into());
        }
        hit && self.released && self.active == id
    }
    /// A button that is being held down.
    pub fn held(&self, id: &str) -> bool {
        self.down && self.active == id
    }

    /// A panel key: one cap with its name on it, lit as a whole. lamp is the colour when on.
    #[allow(clippy::too_many_arguments)]
    pub fn cap(&mut self, id: &str, x: f32, y: f32, w: f32, h: f32, label: &str, size: f32, on: bool, off: bool, lamp: C) -> bool {
        let hit = self.click(id, x, y, w, h, off);
        let (mut top, mut bottom, mut ink) = (CAP1, CAP2, DARK);
        if on {
            (top, bottom, ink) = (lamp.mix(WHITE, 0.18), lamp, if lamp == RED { WHITE } else { rgb(0x1c0b00) });
            self.bx(x - 2.5, y - 2.5, w + 5.0, h + 5.0, 5.0, lamp.fade(0.35));
        }
        if self.held(id) {
            std::mem::swap(&mut top, &mut bottom);
        } else if !off && self.inside(x, y, w, h) {
            top = top.mix(WHITE, 0.5);
        }
        self.bx(x - 1.2, y - 1.2, w + 2.4, h + 2.4, 4.0, BLACK);
        self.shade(x, y, w, h, 3.0, dim(top, off), dim(bottom, off));
        let lines: Vec<&str> = label.split('\n').collect();
        let lh = size * 1.15;
        for (i, l) in lines.iter().enumerate() {
            self.text(x + 2.0, y + (h - lh * lines.len() as f32) / 2.0 + lh * i as f32, w - 4.0, lh, l, size, true, dim(ink, off), Al::C);
        }
        hit
    }

    /// The plain button of the dialogs and the top bar.
    #[allow(clippy::too_many_arguments)]
    pub fn button(&mut self, id: &str, x: f32, y: f32, w: f32, h: f32, label: &str, on: bool, off: bool) -> bool {
        let hit = self.click(id, x, y, w, h, off);
        let (mut col, mut ink) = if on { (ORANGE, rgb(0x1c0b00)) } else { (BTN, INK) };
        if !off && self.inside(x, y, w, h) {
            col = col.mix(WHITE, 0.1);
        }
        if off {
            (col, ink) = (col.mix(SHEET, 0.6), ink.mix(SHEET, 0.6));
        }
        self.bx(x, y + 1.5, w, h, 4.0, BLACK);
        self.shade(x, y, w, h, 4.0, col.mix(WHITE, 0.08), col);
        self.text(x + 6.0, y, w - 12.0, h, label, 14.0, on, ink, Al::C);
        hit
    }
    pub fn button_w(&mut self, label: &str) -> f32 {
        self.width(label, 14.0, true) + 26.0
    }

    /// Follows the mouse from where a control was pressed. It reports the movement in design units.
    #[allow(clippy::too_many_arguments)]
    pub fn drag(&mut self, id: &str, x: f32, y: f32, w: f32, h: f32, off: bool, start: f32) -> Option<(f32, f32)> {
        self.place(id, x, y, w, h);
        if off {
            if self.active == id {
                self.active.clear();
            }
            return None;
        }
        if self.pressed && self.inside(x, y, w, h) {
            (self.active, self.focus) = (id.into(), id.into());
            (self.grab, self.grab_v) = ((self.mx, self.my), start);
        }
        self.held(id).then(|| ((self.mx - self.grab.0) / self.z, (self.my - self.grab.1) / self.z))
    }

    /// Counts arrow keys and wheel turns for the control that has the keyboard.
    pub fn steps(&mut self, id: &str, off: bool, hover: bool) -> i32 {
        if off || self.blocked || self.focus != id {
            return 0;
        }
        let mut n = 0;
        for k in &self.keys {
            n += match *k {
                UP | RIGHT => 1,
                DOWN | LEFT => -1,
                PG_UP => 10,
                PG_DN => -10,
                _ => 0,
            };
        }
        if hover && self.wheel != 0.0 {
            n += self.wheel.abs().ceil() as i32 * self.wheel.signum() as i32;
            self.wheel = 0.0;
        }
        n
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_knob(&mut self, cx: f32, cy: f32, r: f32, turn: f32, known: bool, off: bool, ring: C) {
        let (x, y, r) = (self.x(cx), self.y(cy), r * self.z);
        let c = &mut self.c;
        c.disc(x, y + r * 0.1, r * 1.02, BLACK.fade(0.6), BLACK.fade(0.6));
        c.disc(x, y, r, dim(rgb(0x2e3033), off), dim(rgb(0x121314), off));
        for i in 0..24 {
            // the knurled edge
            let (s, k) = (i as f32 * std::f32::consts::PI / 12.0).sin_cos();
            c.line(x + s * r * 0.84, y - k * r * 0.84, x + s * r * 0.98, y - k * r * 0.98, (r * 0.07).max(1.0), WELL);
        }
        c.disc(x, y, r * 0.8, dim(ring, off), dim(ring, off));
        c.disc(x, y, r * 0.72, dim(rgb(0x5a5d62), off), dim(rgb(0x1d1e20), off));
        let (s, k) = if known { (-135.0 + 270.0 * turn).to_radians().sin_cos() } else { (0.0, 1.0) };
        c.line(x + s * r * 0.22, y - k * r * 0.22, x + s * r * 0.92, y - k * r * 0.92, (r * 0.12).max(1.5), dim(WHITE, off));
    }

    /// A horizontal control over 0..1; it reports the new position while it is moved.
    #[allow(clippy::too_many_arguments)]
    pub fn slider(&mut self, id: &str, x: f32, y: f32, w: f32, h: f32, v: f32, off: bool, step: f32) -> Option<f32> {
        let (x0, span) = (x + 8.0, w - 16.0);
        let d = self.drag(id, x, y, w, h, off, v);
        let mut out = None;
        if let Some((dx, _)) = d {
            if self.pressed {
                // a press beside the handle moves it there
                let p = (self.mx - self.x(x0)) / self.z / span;
                if (p - v).abs() * span > 9.0 {
                    self.grab_v = p.clamp(0.0, 1.0);
                }
            }
            out = Some((self.grab_v + dx / span).clamp(0.0, 1.0));
        }
        let hover = self.inside(x, y, w, h);
        let n = self.steps(id, off, hover);
        if n != 0 {
            out = Some((v + n as f32 * step).clamp(0.0, 1.0));
        }
        let nv = out.unwrap_or(v);
        let cy = y + h / 2.0;
        self.bx(x0, cy - 2.5, span, 5.0, 2.5, WELL);
        self.bx(x0, cy - 2.5, span * nv, 5.0, 2.5, dim(ORANGE, off));
        let (px, py, z) = (self.x(x0 + span * nv), self.y(cy), self.z);
        self.c.disc(px, py, 8.0 * z, dim(WHITE, off), dim(CAP2, off));
        out
    }

    /// Edits a line of text; true when it changed.
    #[allow(clippy::too_many_arguments)]
    pub fn field(&mut self, id: &str, x: f32, y: f32, w: f32, h: f32, s: &mut String, hint: &str, secret: bool, limit: usize) -> bool {
        self.place(id, x, y, w, h);
        self.order.push(id.into());
        if self.pressed && self.inside(x, y, w, h) {
            (self.active, self.focus) = (id.into(), id.into());
            (self.caret, self.all) = (s.chars().count(), self.dbl);
        }
        let on = self.focus == id && !self.blocked;
        let before = s.clone();
        if on {
            let mut t: Vec<char> = s.chars().collect();
            self.caret = self.caret.min(t.len());
            for k in self.keys.clone() {
                match k {
                    LEFT => (self.caret, self.all) = (self.caret.saturating_sub(1), false),
                    RIGHT => (self.caret, self.all) = ((self.caret + 1).min(t.len()), false),
                    HOME => (self.caret, self.all) = (0, false),
                    END => (self.caret, self.all) = (t.len(), false),
                    DELETE if self.all => self.put(&mut t, vec![], limit),
                    DELETE if self.caret < t.len() => {
                        t.remove(self.caret);
                    }
                    _ => {}
                }
            }
            for c in std::mem::take(&mut self.chars) {
                match c {
                    '\u{8}' if self.all => self.put(&mut t, vec![], limit),
                    '\u{8}' if self.caret > 0 => {
                        self.caret -= 1;
                        t.remove(self.caret);
                    }
                    '\u{1}' => self.all = !t.is_empty(),
                    '\u{16}' => {
                        if let Some(p) = &self.paste {
                            let v = p().chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().collect();
                            self.put(&mut t, v, limit);
                        }
                    }
                    c if !c.is_control() => self.put(&mut t, vec![c], limit),
                    _ => {}
                }
            }
            *s = t.iter().collect();
        }
        self.bx(x - 1.0, y - 1.0, w + 2.0, h + 2.0, 5.0, if on { WHITE } else { rgb(0x85898d) });
        self.bx(x, y, w, h, 4.0, WELL);
        let old = self.clip_to(x + 4.0, y, w - 8.0, h);
        let show = if secret { "•".repeat(s.chars().count()) } else { s.clone() };
        let size = 14.0;
        let head: String = show.chars().take(self.caret).collect();
        let hw = self.width(&head, size, false);
        let shift = if on && !s.is_empty() { (hw - (w - 24.0)).max(0.0) } else { 0.0 };
        if on && self.all && !s.is_empty() {
            let tw = self.width(&show, size, false);
            self.bx(x + 9.0, y + 5.0, tw + 2.0, h - 10.0, 2.0, BLUE);
        }
        let (px, py, z) = (self.x(x + 10.0 - shift), self.y(y + h / 2.0 + size * 0.36), self.z);
        if show.is_empty() { self.c.text(px, py, hint, size * z, false, rgb(0x7d8287)) } else { self.c.text(px, py, &show, size * z, false, INK) }
        if on && !self.all && (self.now - self.start).as_millis() / 500 % 2 == 0 {
            let cx = x + 10.5 - shift + if s.is_empty() { 0.0 } else { hw };
            self.line(cx, y + 7.0, cx, y + h - 7.0, 1.2, INK);
        }
        self.c.clip = old;
        *s != before
    }
    fn put(&mut self, t: &mut Vec<char>, mut r: Vec<char>, limit: usize) {
        if self.all {
            t.clear();
            (self.caret, self.all) = (0, false);
        }
        r.truncate(limit.saturating_sub(t.len()));
        let n = r.len();
        t.splice(self.caret..self.caret, r);
        self.caret += n;
    }

    pub fn check(&mut self, id: &str, x: f32, y: f32, w: f32, label: &str, on: bool) -> bool {
        let hit = self.click(id, x, y, w, 26.0, false);
        self.bx(x, y + 3.0, 20.0, 20.0, 4.0, if on { ORANGE } else { WHITE });
        if on {
            self.line(x + 5.0, y + 13.0, x + 9.0, y + 18.0, 2.4, DARK);
            self.line(x + 9.0, y + 18.0, x + 16.0, y + 8.0, 2.4, DARK);
        }
        self.text(x + 30.0, y, w - 30.0, 26.0, label, 14.0, false, INK, Al::L);
        hit
    }

    /// A box that opens a list; returns the value picked from it.
    #[allow(clippy::too_many_arguments)]
    pub fn choice(&mut self, id: &str, x: f32, y: f32, w: f32, h: f32, current: &str, items: &[(String, String)]) -> Option<String> {
        let label = items.iter().find(|o| o.0 == current && !current.is_empty()).map_or("Chọn nguồn", |o| &o.1);
        self.bx(x - 1.0, y - 1.0, w + 2.0, h + 2.0, 5.0, rgb(0x85898d));
        self.bx(x, y, w, h, 4.0, WELL);
        self.text(x + 10.0, y, w - 36.0, h, label, 14.0, false, INK, Al::L);
        self.tri([(x + w - 20.0, y + h / 2.0 - 3.0), (x + w - 8.0, y + h / 2.0 - 3.0), (x + w - 14.0, y + h / 2.0 + 4.0)], INK);
        if self.click(id, x, y, w, h, false) {
            let mut r = self.rect(x, y + h + 2.0, w, items.len() as f32 * 28.0 + 4.0);
            let (top, limit) = (self.rect(x, y, w, h).y0, self.c.p.h as i32 - 8);
            if r.y1 > limit {
                if top - 8 > limit - r.y0 {
                    r = Rect { y0: (top - r.h()).max(8), y1: top - 2, ..r }; // more space above
                } else {
                    r.y1 = limit;
                }
            }
            self.pop = Some(Popup { id: id.into(), r, z: self.z, items: items.to_vec(), scroll: 0.0, fresh: true });
        }
        self.picked.take_if(|p| p.0 == id).map(|p| p.1)
    }

    /// Shows an open list above everything else.
    pub fn draw_popup(&mut self) {
        let Some(mut p) = self.pop.take() else { return };
        self.blocked = false;
        let (ox, oy, z, clip) = (self.ox, self.oy, self.z, self.c.clip);
        (self.ox, self.oy, self.z) = (p.r.x0 as f32, p.r.y0 as f32, p.z);
        let (w, h) = (p.r.w() as f32 / p.z, p.r.h() as f32 / p.z);
        self.bx(-1.0, -1.0, w + 2.0, h + 2.0, 4.0, rgb(0x85898d));
        self.bx(0.0, 0.0, w, h, 3.0, PLATE);
        self.clip_to(0.0, 0.0, w, h);
        p.scroll = (p.scroll - std::mem::take(&mut self.wheel) * 56.0).min(p.items.len() as f32 * 28.0 + 4.0 - h).max(0.0);
        let mut open = !(self.key(ESC) || self.pressed && !self.inside(0.0, 0.0, w, h));
        for (i, (value, label)) in p.items.iter().enumerate() {
            let y = 2.0 + i as f32 * 28.0 - p.scroll;
            if y < -28.0 || y > h {
                continue;
            }
            if value.is_empty() {
                self.text(10.0, y, w - 20.0, 28.0, label, 12.0, true, LCD_DIM, Al::L);
                continue;
            }
            self.place(&format!("{}={value}", p.id), 0.0, y, w, 28.0);
            if self.inside(0.0, y, w, 28.0) {
                self.bx(0.0, y, w, 28.0, 0.0, BTN);
                if self.released && !p.fresh {
                    self.picked = Some((p.id.clone(), value.clone()));
                    open = false;
                }
            }
            self.text(20.0, y, w - 30.0, 28.0, label, 14.0, false, INK, Al::L);
        }
        p.fresh = false;
        (self.ox, self.oy, self.z, self.c.clip) = (ox, oy, z, clip);
        if open {
            self.pop = Some(p);
        } else {
            self.pressed = false;
        }
    }

    /// Moves the keyboard to the next text field.
    pub fn tab(&mut self) {
        for _ in self.keys.clone().iter().filter(|k| **k == TAB) {
            let n = self.order.len();
            if n == 0 {
                return;
            }
            let at = self.order.iter().position(|i| *i == self.focus);
            let next = match at {
                Some(i) if self.shift => (i + n - 1) % n,
                Some(i) => (i + 1) % n,
                None => 0,
            };
            self.focus = self.order[next].clone();
            (self.caret, self.all) = (usize::MAX / 2, true);
        }
    }
}
