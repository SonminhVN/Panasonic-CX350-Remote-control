//! Waveform, parade, vectorscope and histogram beside the panels.
//!
//! Levels are in percent: 0 is black, 100 is reference white. NDI arrives as the real Y, Cb, Cr codes, so levels below 0
//! and above 100 can be seen; JPEG pictures have already been cut to 0..100.
use crate::camera::Camera;
use crate::gfx::*;
use crate::native::*;
use crate::scope::{Frame, NdiState, Scopes, TRI};
use crate::ui::*;
use crate::util::*;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub struct Levels {
    pub w: usize,
    pub h: usize,
    pub y: Vec<f32>,
    cb: Vec<f32>, // chroma as -0.5..0.5
    cr: Vec<f32>,
    pub r: Vec<f32>,
    pub g: Vec<f32>,
    pub b: Vec<f32>,
    pic: Pic,
    wide: bool, // may go beyond 0..100
}

#[derive(Clone, Copy)]
pub struct Means {
    pub y: f32,
    pub r: f32,
    pub g: f32,
    pub b: f32,
    hot: f32,
    dark: f32,
}

fn pack(r: f32, g: f32, b: f32) -> u32 {
    let f = |v: f32| (v * 2.55 + 0.5).clamp(0.0, 255.0) as u32;
    f(r) << 16 | f(g) << 8 | f(b)
}

impl Levels {
    fn new(w: usize, h: usize, wide: bool) -> Levels {
        let v = || Vec::with_capacity(w * h);
        Levels { w, h, y: v(), cb: v(), cr: v(), r: v(), g: v(), b: v(), pic: Pic { w, h, px: Vec::with_capacity(w * h) }, wide }
    }
    fn add(&mut self, y: f32, cb: f32, cr: f32, r: f32, g: f32, b: f32) {
        self.y.push(y * 100.0);
        self.cb.push(cb);
        self.cr.push(cr);
        self.r.push(r * 100.0);
        self.g.push(g * 100.0);
        self.b.push(b * 100.0);
        self.pic.px.push(pack(r * 100.0, g * 100.0, b * 100.0));
    }
    /// Reads planar video-range Y, Cb, Cr.
    pub fn yuv(f: &Frame) -> Levels {
        let mut l = Levels::new(f.w, f.h, true);
        let (kr, kb) = if f.src_h < 720 { (0.299, 0.114) } else { (0.2126, 0.0722) };
        let n = f.w * f.h;
        for i in 0..n {
            let d = |k: usize| f.data[k * n + i] as f32;
            let (y, cb, cr) = ((d(0) - 16.0) / 219.0, (d(1) - 128.0) / 224.0, (d(2) - 128.0) / 224.0);
            let (r, b) = (y + 2.0 * (1.0 - kr) * cr, y + 2.0 * (1.0 - kb) * cb);
            l.add(y, cb, cr, r, (y - kr * r - kb * b) / (1.0 - kr - kb), b);
        }
        l
    }
    /// Reads a decoded picture, picking pixels so that levels stay true.
    pub fn rgb(p: &Pic) -> Levels {
        let step = p.w.div_ceil(480).max(p.h.div_ceil(270)).max(1);
        let mut l = Levels::new((p.w / step).max(1), (p.h / step).max(1), false);
        let (kr, kb) = (0.2126, 0.0722);
        for y in 0..l.h {
            for x in 0..l.w {
                let v = p.px[y * step * p.w + x * step];
                let f = |s: u32| (v >> s & 255) as f32 / 255.0;
                let (r, g, b) = (f(16), f(8), f(0));
                let y = kr * r + (1.0 - kr - kb) * g + kb * b;
                l.add(y, (b - y) / (2.0 * (1.0 - kb)), (r - y) / (2.0 * (1.0 - kr)), r, g, b);
            }
        }
        l
    }
    pub fn means(&self) -> Means {
        let (top, bottom) = if self.wide { (100.3, -0.3) } else { (99.5, 0.5) };
        let n = self.y.len() as f64;
        let avg = |v: &[f32]| (v.iter().map(|x| *x as f64).sum::<f64>() / n) as f32;
        let share = |f: &dyn Fn(usize) -> bool| (0..self.y.len()).filter(|i| f(*i)).count() as f32 / n as f32 * 100.0;
        Means { y: avg(&self.y), r: avg(&self.r), g: avg(&self.g), b: avg(&self.b), hot: share(&|i| self.r[i].max(self.g[i]).max(self.b[i]) > top), dark: share(&|i| self.r[i].min(self.g[i]).min(self.b[i]) < bottom) }
    }
}

const TW: usize = 480;
const TH: usize = 270;
const LOW: f32 = -8.0;
const HIGH: f32 = 110.0;
const VEC: f32 = TH as f32 / 2.0 / 0.62;
const LINE: C = rgb(0x3a3320);
const LINE_END: C = rgb(0x8a6a24);
const MARK: C = rgb(0xb89a5a);

fn level_y(p: f32) -> i32 {
    ((HIGH - p) / (HIGH - LOW) * (TH - 1) as f32).round() as i32
}

/// Brightens a tile by how many samples fell on each pixel, on a logarithmic curve so that faint detail stays visible.
fn light(p: &mut Pic, counts: &[u32], col: [f32; 3], peak: f32) {
    let k = 255.0 / (1.0 + peak).ln();
    for (d, &c) in p.px.iter_mut().zip(counts).filter(|x| *x.1 > 0) {
        let v = (50.0 + (1.0 + c as f32).ln() * k).min(255.0);
        let f = |s: u32, m: f32| (((*d >> s & 255) as f32 + v * m).min(255.0) as u32) << s;
        *d = f(16, col[0]) | f(8, col[1]) | f(0, col[2]);
    }
}

fn level_lines(c: &mut Canvas) {
    c.fill(0.0, 0.0, TW as f32, TH as f32, BLACK, BLACK);
    for p in [0, 25, 50, 75, 100] {
        let col = if p % 100 == 0 { LINE_END } else { LINE };
        let y = level_y(p as f32) as f32;
        c.fill(28.0, y, TW as f32 - 28.0, 1.0, col, col);
        c.text(3.0, y + 4.0, &p.to_string(), 11.0, false, MARK);
    }
}
fn trace(c: &mut Canvas, l: &Levels, a: &[f32], x0: usize, w: usize, col: [f32; 3]) {
    let mut n = vec![0; TW * TH];
    for (i, v) in a.iter().enumerate() {
        let row = level_y(*v);
        if (0..TH as i32).contains(&row) {
            n[row as usize * TW + x0 + i % l.w * w / l.w] += 1;
        }
    }
    light(&mut c.p, &n, col, l.h as f32 / 5.0);
}
fn wave(c: &mut Canvas, l: &Levels) {
    level_lines(c);
    trace(c, l, &l.y, 30, TW - 30, [0.75, 1.0, 0.8]);
}
fn parade(c: &mut Canvas, l: &Levels) {
    level_lines(c);
    let w = (TW - 30) / 3;
    trace(c, l, &l.r, 30, w - 5, [1.0, 0.25, 0.2]);
    trace(c, l, &l.g, 30 + w, w - 5, [0.2, 1.0, 0.3]);
    trace(c, l, &l.b, 30 + 2 * w, w - 5, [0.3, 0.5, 1.0]);
}
fn vector(c: &mut Canvas, l: &Levels) {
    c.fill(0.0, 0.0, TW as f32, TH as f32, BLACK, BLACK);
    let (cx, cy, kr, kb) = (TW as f32 / 2.0, TH as f32 / 2.0, 0.2126, 0.0722);
    let (ring, r) = (rgb(0x57461f), 0.6 * VEC);
    c.ring(cx, cy, r, 1.0, ring);
    c.fill(cx - r, cy, 2.0 * r, 1.0, ring, ring);
    c.fill(cx, cy - r, 1.0, 2.0 * r, ring, ring);
    let skin = rgb(0xc98a5a);
    c.line(cx, cy, cx - 0.545 * r, cy - 0.839 * r, 1.2, skin);
    c.text(cx - 0.545 * r - 18.0, cy - 0.839 * r + 4.0, "Da", 11.0, false, skin);
    for (name, r, g, b) in [("R", 1.0, 0.0, 0.0), ("Mg", 1.0, 0.0, 1.0), ("B", 0.0, 0.0, 1.0), ("Cy", 0.0, 1.0, 1.0), ("G", 0.0, 1.0, 0.0), ("Yl", 1.0, 1.0, 0.0f32)] {
        let y = 0.75 * (kr * r + (1.0 - kr - kb) * g + kb * b);
        let (px, py) = (cx + (0.75 * b - y) / (2.0 * (1.0 - kb)) * VEC, cy - (0.75 * r - y) / (2.0 * (1.0 - kr)) * VEC);
        let f = |v: f32| (90.0 + 150.0 * v) as u8;
        let col = C { r: f(r), g: f(g), b: f(b), a: 255 };
        for (x, y, w, h) in [(-6.0, -6.0, 12.0, 1.0), (-6.0, 5.0, 12.0, 1.0), (-6.0, -6.0, 1.0, 12.0), (5.0, -6.0, 1.0, 12.0)] {
            c.fill(px + x, py + y, w, h, col, col);
        }
        c.text(px + 10.0, py + 4.0, name, 11.0, false, col);
    }
    let mut n = vec![0; TW * TH];
    for (cb, cr) in l.cb.iter().zip(&l.cr) {
        let (x, y) = ((cx + cb * VEC) as i32, (cy - cr * VEC) as i32);
        if x >= 0 && x < TW as i32 - 1 && y >= 0 && y < TH as i32 - 1 {
            let i = y as usize * TW + x as usize;
            for o in [0, 1, TW, TW + 1] {
                n[i + o] += 1;
            }
        }
    }
    light(&mut c.p, &n, [0.8, 1.0, 0.85], l.cb.len() as f32 / 400.0);
}
fn hist(c: &mut Canvas, l: &Levels) {
    c.fill(0.0, 0.0, TW as f32, TH as f32, BLACK, BLACK);
    let floor = TH - 15;
    for p in [0, 25, 50, 75, 100] {
        let col = if p % 100 == 0 { LINE_END } else { LINE };
        let x = (p as f32 - LOW) / (HIGH - LOW) * TW as f32;
        c.fill(x, 0.0, 1.0, floor as f32, col, col);
        c.text(x - 6.0, TH as f32 - 3.0, &p.to_string(), 11.0, false, MARK);
    }
    const BINS: usize = 160;
    let mut n = [[0f32; BINS]; 4];
    for (n, a) in n.iter_mut().zip([&l.r, &l.g, &l.b, &l.y]) {
        for v in a {
            let i = ((v - LOW) / (HIGH - LOW) * BINS as f32) as i32;
            if (0..BINS as i32).contains(&i) {
                n[i as usize] += 1.0;
            }
        }
        n.iter_mut().for_each(|v| *v = v.sqrt());
    }
    let top = n.iter().flatten().fold(1f32, |a, b| a.max(*b));
    for i in 0..TW {
        let hs = n.map(|n| (n[i / (TW / BINS)] / top * (floor - 10) as f32) as usize);
        for y in 0..*hs.iter().max().unwrap() {
            let d = &mut c.p.px[(floor - 1 - y) * TW + i];
            if y < hs[3] && y + 2 >= hs[3] {
                *d = 0xFFFFFF;
                continue;
            }
            for (k, s, on) in [(0, 16, 0xC0), (1, 8, 0x9D), (2, 0, 0xC8u32)] {
                if y < hs[k] {
                    *d = *d & !(255 << s) | (*d >> s & 255).max(on) << s;
                }
            }
        }
    }
}

type Draw = fn(&mut Canvas, &Levels);
const TILES: &[(&str, &str, Option<Draw>)] = &[("pic", "Hình", None), ("wave", "Waveform", Some(wave)), ("parade", "RGB parade", Some(parade)), ("vec", "Vectorscope", Some(vector)), ("hist", "Histogram", Some(hist))];

/// What one source looks like now.
#[derive(Default)]
pub struct Column {
    tiles: HashMap<&'static str, Pic>,
    pub m: Option<Means>,
    pub say: String,
    bad: bool,
}

/// What the background work of a column needs to know.
#[derive(Clone, Default)]
struct Order {
    src: String,
    cam: Option<Arc<Camera>>,
    idle: bool,
    tiles: [bool; 5],
    rest: u64, // a pause after each picture, longer when there are many, to spare the computer
}

/// As many sources as there can be cameras.
pub const MAX: usize = crate::config::MAX_CAMS;

/// The pane beside the panels.
pub struct Scope {
    live: Option<Live>,
    orders: Vec<Arc<Mutex<Order>>>,
    running: usize, // how many sources have somebody following them
    frozen: bool,
    pub n: usize, // sources on show
    tiles: [bool; 5],
    solo: Vec<Option<usize>>, // the one tool a source shows large
    pub src: Vec<String>,
    pub col: Vec<Column>,
    pub ndi: NdiState,
    pub tri: bool,
    scroll: f32,
    tall: f32,
}
impl Default for Scope {
    fn default() -> Scope {
        Scope { live: None, orders: (0..MAX).map(|_| Default::default()).collect(), running: 0, frozen: false, n: 1, tiles: [true, true, true, true, false], solo: vec![None; MAX], src: vec![String::new(); MAX], col: (0..MAX).map(|_| Column::default()).collect(), ndi: Default::default(), tri: false, scroll: 0.0, tall: 0.0 }
    }
}

impl Scope {
    pub fn on(&self) -> bool {
        self.live.is_some()
    }
    /// One source for each camera, to begin with.
    pub fn cams_changed(&mut self, n: usize) {
        self.n = n.clamp(1, MAX);
        for i in 0..MAX {
            if self.src[i].starts_with("cam:") {
                (self.src[i], self.col[i]) = (String::new(), Column::default());
            }
            if self.src[i].is_empty() && i < n {
                self.src[i] = format!("cam:{i}");
            }
        }
    }
    pub fn take(&mut self, i: usize, src: String, mut c: Column) {
        if self.src[i] != src || self.frozen {
            return;
        }
        if c.bad && !self.col[i].tiles.is_empty() {
            (c.tiles, c.m) = (std::mem::take(&mut self.col[i].tiles), self.col[i].m); // keep the last picture beside the message
        }
        self.col[i] = c;
    }
}

fn sources(s: &Arc<Scopes>, retry: bool) -> Msg {
    Msg::Sources(s.ndi(retry), s.has_tri())
}

/// Follows one column's source and computes its tiles away from the window's own thread.
fn follow(i: usize, order: Arc<Mutex<Order>>, scopes: Arc<Scopes>, tx: std::sync::mpsc::Sender<Msg>, tok: Arc<Token>) {
    let mut c = Canvas::new(TW, TH);
    let (mut seq, mut last) = (0, String::from("?"));
    while !tok.off() {
        let o = order.get().clone();
        let send = |c: Column| tx.send(Msg::Column(i, o.src.clone(), Box::new(c)));
        if o.src != last {
            (last, seq) = (o.src.clone(), 0);
            let _ = send(Column { say: if o.src.is_empty() { "Chọn nguồn hình ở trên." } else { "Đang chờ hình." }.into(), ..Default::default() });
        }
        if o.src.is_empty() || o.idle {
            tok.wait(ms(150));
            continue;
        }
        let mut pause = o.rest;
        let got: Res<Option<(Levels, String)>> = (|| {
            if o.src.starts_with("cam:") {
                pause = 1000;
                let c = o.cam.as_ref().ok_or(bad())?;
                if !c.online() {
                    return err("Camera đang mất kết nối.");
                }
                let b = c.preview()?;
                let p = Pic::decode(&b).ok_or(Fail::Other("Camera không trả về ảnh.".into()))?;
                let say = format!("{}×{}, ảnh xem trước của camera. Chỉ dùng để so tương đối.", p.w, p.h);
                return Ok(Some((Levels::rgb(&p), say)));
            }
            let Some(f) = scopes.open(&o.src)?.next(seq)? else { return Ok(None) };
            seq = f.seq;
            if f.yuv {
                return Ok(Some((Levels::yuv(&f), format!("{}, mức tín hiệu gốc 8 bit.", f.info))));
            }
            let p = Pic::decode(&f.data).ok_or(Fail::Other("TriCaster gửi hình không đọc được.".into()))?;
            Ok(Some((Levels::rgb(&p), format!("{}×{}, ảnh JPEG từ TriCaster. Chỉ dùng để so tương đối.", p.w, p.h))))
        })();
        let r = match got {
            Ok(None) => continue,
            Ok(Some((l, say))) => {
                let mut col = Column { m: Some(l.means()), say, ..Default::default() };
                for (k, (id, _, draw)) in TILES.iter().enumerate() {
                    if let (true, Some(f)) = (o.tiles[k], draw) {
                        c.resize(TW, TH);
                        f(&mut c, &l);
                        col.tiles.insert(id, c.p.clone());
                    }
                }
                col.tiles.insert("pic", l.pic);
                send(col)
            }
            Err(e) => {
                pause = 2000;
                send(Column { say: e.to_string(), bad: true, ..Default::default() })
            }
        };
        if r.is_err() {
            return;
        }
        tok.wait(ms(pause));
    }
}

const GAP: f32 = 16.0;
const HEAD: f32 = 118.0; // of a source: its name above the tiles, its numbers below

/// How the tools of one source lie: two by two, so that a source is always one rectangle.
fn across(tools: usize) -> usize {
    match tools {
        0 | 1 => 1,
        2..=4 => 2,
        _ => 3,
    }
}

/// Finds how many sources to put beside each other for the largest tiles, and how wide a tile is then. Everything fits
/// the height, unless the tiles would become too small to read; then it scrolls.
fn arrange(w: f32, h: f32, n: usize, tools: usize) -> (usize, f32) {
    let (a, rows) = (across(tools), tools.max(1).div_ceil(across(tools)));
    let wide = |cols: usize| ((w - GAP * (cols - 1) as f32) / cols as f32 - 8.0 * (a - 1) as f32) / a as f32;
    let mut best = (1, 0.0);
    for cols in 1..=n {
        let high = ((h / n.div_ceil(cols) as f32 - HEAD) / rows as f32 - 8.0) * TW as f32 / TH as f32;
        if wide(cols).min(high) > best.1 + 0.5 {
            best = (cols, wide(cols).min(high));
        }
    }
    if best.1 < 120.0 {
        // as many beside each other as can still be read
        let cols = (1..=n).rev().find(|&c| wide(c) >= 140.0).unwrap_or(1);
        best = (cols, wide(cols).min(340.0));
    }
    best
}

fn signed(v: f32) -> String {
    let s = format!("{:.1}", v.abs());
    if s == "0.0" { s } else { format!("{}{s}", if v < 0.0 { "−" } else { "+" }) }
}

impl Native {
    pub fn toggle_scope(&mut self) {
        if self.scope.on() {
            self.scope.live = None;
            return;
        }
        self.scope.frozen = false;
        let tok = Token::new();
        self.scope.running = 0;
        let (s, tx, t) = (self.app.scopes.clone(), self.tx.clone(), tok.clone());
        spawn(move || loop {
            let m = sources(&s, false);
            let found = matches!(&m, Msg::Sources(n, _) if !n.names.is_empty());
            if tx.send(m).is_err() || t.wait(ms(if found { 4000 } else { 1500 })) {
                return;
            }
        });
        self.scope.live = Some(Live(tok));
        self.brief_scope();
    }
    /// Tells the background work what is on show, and starts it for sources that are new.
    fn brief_scope(&mut self) {
        let s = &mut self.scope;
        if let Some(l) = &s.live {
            while s.running < s.n {
                let (i, o, a, tx, t) = (s.running, s.orders[s.running].clone(), self.app.scopes.clone(), self.tx.clone(), l.0.clone());
                spawn(move || follow(i, o, a, tx, t));
                s.running += 1;
            }
        }
        for i in 0..MAX {
            let cam = s.src[i].strip_prefix("cam:").and_then(|k| k.parse::<usize>().ok()).and_then(|k| self.cams.get(k).cloned());
            *s.orders[i].get() = Order { src: s.src[i].clone(), cam, idle: s.frozen || i >= s.n, tiles: s.tiles, rest: 50 * (s.n as u64 - 1) };
        }
    }

    fn scope_options(&self) -> Vec<(String, String)> {
        let head = |t: &str| (String::new(), t.to_string());
        let mut out = vec![head("Ảnh xem trước của camera")];
        out.extend(self.st.iter().enumerate().filter(|(i, _)| !self.lacks(*i, "preview")).map(|(i, c)| (format!("cam:{i}"), c.name.clone())));
        if !self.scope.ndi.names.is_empty() {
            out.push(head("NDI"));
            out.extend(self.scope.ndi.names.iter().map(|n| (format!("ndi:{n}"), n.clone())));
        }
        if self.scope.tri {
            out.extend([head("TriCaster"), ("tri:preview".into(), "Preview".into())]);
            out.extend(TRI.iter().flat_map(|(id, name, n)| (1..=*n).map(move |i| (format!("tri:{id}{i}"), format!("{name} {i}")))));
        }
        out
    }

    pub fn draw_scope(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let options = self.scope_options();
        let (u, s) = (&mut self.ui, &mut self.scope);
        let old = u.clip_to(x, y, w, h);
        if u.inside(x, y, w, h) {
            s.scroll -= u.wheel * 60.0;
        }
        s.scroll = s.scroll.min(s.tall - h).max(0.0);
        let (x, w) = (x + 8.0, w - 24.0);
        let top = y + 10.0 - s.scroll;
        let (mut cy, mut bx) = (top, x);
        let mut btn = |u: &mut Ui, id: &str, label: &str, on: bool, gap: f32| {
            let bw = u.button_w(label);
            bx += gap;
            if bx > x && bx + bw > x + w {
                (bx, cy) = (x, cy + 38.0);
            }
            let hit = u.button(&format!("scope.{id}"), bx, cy, bw, 31.0, label, on, false);
            bx += bw + 6.0;
            (hit, cy)
        };
        let mut n = s.n;
        n -= btn(u, "less", "−", false, 0.0).0 as usize;
        btn(u, "count", &format!("{} ô", s.n), false, 0.0);
        n += btn(u, "more", "+", false, 0.0).0 as usize;
        let cams = self.st.len().max(1);
        if btn(u, "all", "Đủ các cam", s.n == cams && (0..cams).all(|i| s.src[i] == format!("cam:{i}")), 0.0).0 {
            n = cams;
            for i in 0..cams {
                if s.src[i] != format!("cam:{i}") {
                    (s.src[i], s.col[i]) = (format!("cam:{i}"), Column::default());
                }
            }
        }
        s.n = n.clamp(1, MAX);
        for (k, (id, name, _)) in TILES.iter().enumerate() {
            s.tiles[k] ^= btn(u, id, name, s.tiles[k], if k == 0 { 10.0 } else { 0.0 }).0;
        }
        s.frozen ^= btn(u, "freeze", "Giữ hình", s.frozen, 10.0).0;
        let (again, last) = btn(u, "rescan", "Tìm lại nguồn", false, 0.0);
        if again {
            let (a, tx) = (self.app.scopes.clone(), self.tx.clone());
            spawn(move || {
                let _ = tx.send(sources(&a, true));
            });
        }
        let cy = last + 42.0;
        let show: Vec<usize> = (0..TILES.len()).filter(|&k| s.tiles[k]).collect();
        let across = across(show.len());
        let (cols, tw) = arrange(w, y + h - 34.0 - (cy + s.scroll), s.n, show.len());
        let cw = (w - GAP * (cols - 1) as f32) / cols as f32;
        let th = tw * TH as f32 / TW as f32;
        let block = HEAD + show.len().div_ceil(across) as f32 * (th + 8.0);
        let first = s.col[0].m;
        let mut flip = None;
        for i in 0..s.n {
            let (kx, mut ky) = (x + (i % cols) as f32 * (cw + GAP), cy + (i / cols) as f32 * block);
            if let Some(v) = u.choice(&format!("scope.src{i}"), kx + 1.0, ky + 1.0, cw - 2.0, 30.0, &s.src[i], &options) {
                s.src[i] = v;
                s.col[i] = Column::default();
            }
            ky += 38.0;
            let c = &s.col[i];
            for (k, &t) in show.iter().enumerate() {
                let (mut tx, mut ty) = (kx + (k % across) as f32 * (tw + 8.0), ky + (k / across) as f32 * (th + 8.0));
                let (mut tw, mut th) = (tw, th);
                if let Some(one) = s.solo[i].filter(|o| show.contains(o)) {
                    if t != one {
                        continue;
                    }
                    // a double click has given it the whole rectangle
                    let (aw, ah) = (across as f32 * (tw + 8.0) - 8.0, block - HEAD - 8.0);
                    tw = aw.min(ah * TW as f32 / TH as f32);
                    th = tw * TH as f32 / TW as f32;
                    (tx, ty) = (kx + (aw - tw) / 2.0, ky);
                }
                u.click(&format!("scope.tile{i}.{}", TILES[t].0), tx, ty, tw, th, false);
                if u.dbl && u.inside(tx, ty, tw, th) {
                    flip = Some((i, t));
                }
                u.bx(tx - 1.0, ty - 1.0, tw + 2.0, th + 2.0, 2.0, rgb(0x33363a));
                u.bx(tx, ty, tw, th, 0.0, BLACK);
                if let Some(p) = c.tiles.get(TILES[t].0) {
                    let (px, py, z) = (u.x(tx), u.y(ty), u.z);
                    u.c.picture(p, px, py, tw * z, th * z);
                }
                u.text(tx, ty + 3.0, tw - 6.0, 14.0, TILES[t].1, 11.0, false, rgb(0xaeb3b8), Al::R);
            }
            ky += block - HEAD;
            if let Some(m) = c.m {
                let kw = cw / 6.0;
                for (k, (name, v)) in [("Y", m.y), ("R", m.r), ("G", m.g), ("B", m.b), ("Cháy", m.hot), ("Bệt", m.dark)].into_iter().enumerate() {
                    let vx = kx + kw * k as f32;
                    u.text(vx, ky, kw, 18.0, &format!("{v:.1}%"), 14.0, true, INK, Al::C);
                    u.text(vx, ky + 17.0, kw, 14.0, name, 11.5, false, SOFT, Al::C);
                }
                if let (true, Some(a)) = (i > 0, first) {
                    let t = format!("So với ô 1:  Y {}  R {}  G {}  B {}", signed(m.y - a.y), signed(m.r - a.r), signed(m.g - a.g), signed(m.b - a.b));
                    u.text(kx, ky + 33.0, cw, 16.0, &t, 12.5, true, SEG, Al::L);
                }
            }
            u.text(kx, ky + 50.0, cw, 16.0, &c.say, 12.0, false, if c.bad { BAD } else { SOFT }, Al::L);
        }
        if let Some((i, t)) = flip {
            s.solo[i] = if s.solo[i] == Some(t) { None } else { Some(t) };
            self.dirty = true;
        }
        let mut bottom = cy + s.n.div_ceil(cols) as f32 * block;
        let mut note = if !s.ndi.error.is_empty() {
            s.ndi.error.clone() + " "
        } else if s.ndi.names.is_empty() {
            "Chưa thấy nguồn NDI nào trong mạng. ".into()
        } else {
            String::new()
        };
        if !s.tri {
            note += "Muốn lấy hình từ TriCaster, nhập địa chỉ của nó trong Thiết lập camera. ";
        }
        bottom += 6.0 + u.para(x, bottom + 6.0, w, &(note + "NDI® (ndi.video) is a registered trademark of Vizrt NDI AB."), 12.5, SOFT);
        s.tall = bottom - top + 24.0;
        u.c.clip = old;
        self.brief_scope();
    }
}
