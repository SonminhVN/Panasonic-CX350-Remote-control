//! The setup form, every setting of one camera, and copying between cameras.
use crate::cgi::Stream;
use crate::config::*;
use crate::copy::{COPY_GROUPS, name_of};
use crate::discover::Found;
use crate::gfx::*;
use crate::native::*;
use crate::params::*;
use crate::ui::*;
use crate::util::*;
use std::time::Instant;

// ---- setup ---------------------------------------------------------

#[derive(Default)]
pub struct Setup {
    c: Config,
    ports: Vec<(String, String)>, // the P2 and HTTP ports as typed
    more: Vec<bool>,
    pub err: String,
    pub busy: bool,
    scroll: f32,
    seeking: bool,
    sought: String, // the outcome of looking for cameras
    maybe: Vec<Found>,
}

impl From<Config> for Setup {
    fn from(c: Config) -> Setup {
        let mut s = Setup { ports: c.cams.iter().map(|k| (k.p2_port.to_string(), k.http_port.to_string())).collect(), more: vec![false; c.cams.len()], c, ..Default::default() };
        if s.c.cams.is_empty() {
            s.add();
        }
        s
    }
}

impl Setup {
    fn add(&mut self) {
        self.c.cams.push(CamConfig { name: format!("CAM {}", self.c.cams.len() + 1), p2: true, ..Default::default() });
        self.ports.push(("49154".into(), "80".into()));
        self.more.push(false);
    }
    fn less(&mut self) {
        self.c.cams.pop();
        self.ports.pop();
        self.more.pop();
    }
    /// Enters a camera that was found: into the first empty line, or a new one.
    pub fn place(&mut self, f: &Found) -> bool {
        if let Some(d) = self.c.cams.iter_mut().find(|d| d.host.trim() == f.host) {
            d.ndi |= f.ndi;
            return false;
        }
        if !self.c.cams.iter().any(|d| d.host.trim().is_empty()) {
            if self.c.cams.len() >= MAX_CAMS {
                return false;
            }
            self.add();
        }
        let d = self.c.cams.iter_mut().find(|d| d.host.trim().is_empty()).unwrap();
        (d.host, d.ndi) = (f.host.clone(), f.ndi);
        true
    }
    pub fn found(&mut self, all: Vec<Found>) {
        self.seeking = false;
        let (sure, maybe): (Vec<Found>, Vec<Found>) = all.into_iter().partition(|f| f.sure);
        let added = sure.iter().filter(|f| self.place(f)).count();
        let names: Vec<&str> = sure.iter().map(|f| f.host.as_str()).collect();
        let mut t = if !sure.is_empty() {
            let more = if added > 0 { format!("Đã điền thêm {added}.") } else { "Tất cả đã có trong danh sách.".into() };
            format!("Tìm thấy {} camera: {}. {more}", sure.len(), names.join(", "))
        } else if !maybe.is_empty() {
            "Không thấy camera nào chắc chắn.".into()
        } else {
            "Không tìm thấy camera. Kiểm tra camera đã bật, đang phát NDI|HX hoặc IP REMOTE là ENABLE(HOLD), và cùng mạng với máy tính.".into()
        };
        if !maybe.is_empty() {
            t += " Các địa chỉ dưới đây đòi đăng nhập, có thể là camera; bấm để thêm:";
        }
        (self.sought, self.maybe) = (t, maybe);
    }
    fn config(&self) -> Config {
        let mut c = self.c.clone();
        if !c.tricaster.host.is_empty() && c.tricaster.username.is_empty() {
            c.tricaster.username = "admin".into();
        }
        for (k, p) in c.cams.iter_mut().zip(&self.ports) {
            (k.p2_port, k.http_port) = (p.0.trim().parse().unwrap_or(0), p.1.trim().parse().unwrap_or(0));
        }
        c
    }
}

const KEEP: &str = "Giữ như đã lưu";

impl Native {
    pub fn open_setup(&mut self) {
        let _ = self.tx.send(Msg::Setup(Box::new(self.app.config())));
        self.dirty = true;
    }

    /// Runs a change of cameras in the background, as closing connections can take a moment.
    fn finish(&mut self, f: impl FnOnce(&std::sync::Arc<crate::app::App>) -> Res<()> + Send + 'static) {
        (self.setup.busy, self.setup.err) = (true, String::new());
        let (a, tx) = (self.app.clone(), self.tx.clone());
        spawn(move || {
            let _ = tx.send(Msg::Changed(f(&a).map_err(|e| e.to_string())));
        });
    }

    pub fn draw_setup(&mut self, sw: f32, sh: f32) {
        let (u, s) = (&mut self.ui, &mut self.setup);
        let w = (sw - 24.0).min(860.0);
        let mut total = 330.0 + s.more.iter().map(|m| if *m { 154.0 } else { 92.0 }).sum::<f32>();
        if !s.sought.is_empty() {
            total += 46.0 + s.maybe.len().min(12).div_ceil(5) as f32 * 40.0;
        }
        let foot = if s.err.is_empty() { 66.0 } else { 92.0 };
        let h = (sh - 32.0).min(total + foot + 58.0);
        let (x, y) = ((sw - w) / 2.0, (sh - h) / 2.0);
        u.bx(x, y, w, h, 8.0, SHEET);
        u.text(x + 22.0, y + 12.0, w - 44.0, 34.0, "Thiết lập camera", 18.0, true, INK, Al::L);
        let body = h - 52.0 - foot;
        let old = u.clip_to(x, y + 52.0, w, body);
        if u.pop.is_none() && self.ask.is_none() {
            s.scroll -= u.wheel * 60.0;
        }
        s.scroll = s.scroll.min(total - body).max(0.0);
        let (x0, w0) = (x + 22.0, w - 44.0);
        let mut cy = y + 52.0 - s.scroll;
        let cap = |u: &mut Ui, x: f32, y: f32, w: f32, t: &str| u.text(x, y, w, 18.0, t, 12.5, false, SOFT, Al::L);
        u.para(x0, cy, w0, "Trên mỗi camera: phát NDI|HX, hoặc đặt IP REMOTE là ENABLE(HOLD). Tạo USER ACCOUNT và gạt công tắc Auto/Manual sang Auto.", 13.0, SOFT);
        cy += 44.0;
        u.text(x0, cy, 90.0, 34.0, "Số camera", 14.0, false, INK, Al::L);
        if u.button("setup.less", x0 + 92.0, cy, 36.0, 34.0, "−", false, s.c.cams.len() <= 1) {
            s.less();
        }
        u.bx(x0 + 134.0, cy, 52.0, 34.0, 3.0, WELL);
        u.text(x0 + 134.0, cy, 52.0, 34.0, &s.c.cams.len().to_string(), 18.0, true, SEG, Al::C);
        if u.button("setup.more", x0 + 192.0, cy, 36.0, 34.0, "+", false, s.c.cams.len() >= MAX_CAMS) {
            s.add();
        }
        if u.button("setup.seek", x0 + 244.0, cy, 150.0, 34.0, if s.seeking { "Đang dò..." } else { "Tự dò camera" }, false, s.seeking) {
            (s.seeking, s.sought) = (true, String::new());
            s.maybe.clear();
            let (a, tx) = (self.app.clone(), self.tx.clone());
            spawn(move || {
                let _ = tx.send(Msg::Found(a.discover()));
            });
        }
        cy += 46.0;
        if !s.sought.is_empty() {
            cy += u.para(x0, cy, w0, &s.sought, 13.0, SEG) + 6.0;
            let mut hit = None;
            for (i, f) in s.maybe.iter().take(12).enumerate() {
                if u.button(&format!("setup.maybe.{}", f.host), x0 + (i % 5) as f32 * 140.0, cy + (i / 5) as f32 * 38.0, 132.0, 30.0, &f.host, false, false) {
                    hit = Some(i);
                }
            }
            cy += s.maybe.len().min(12).div_ceil(5) as f32 * 40.0;
            if let Some(i) = hit {
                let f = s.maybe.remove(i);
                s.place(&f);
            }
        }
        let half = (w0 - 12.0) / 2.0;
        cap(u, x0, cy, half, "Tên đăng nhập chung");
        cap(u, x0 + half + 12.0, cy, half, "Mật khẩu chung");
        u.field("setup.user", x0, cy + 20.0, half, 34.0, &mut s.c.username, "", false, 31);
        u.field("setup.pass", x0 + half + 12.0, cy + 20.0, half, 34.0, &mut s.c.password, if s.c.has_password { KEEP } else { "" }, true, 64);
        cy += 68.0;
        for (i, d) in s.c.cams.iter_mut().enumerate() {
            let id = |n: &str| format!("setup.{i}.{n}");
            let ch = if s.more[i] { 144.0 } else { 82.0 };
            u.bx(x0, cy, w0, ch, 6.0, PLATE);
            let (c1, c2) = (w0 * 0.24, w0 * 0.27);
            let c3 = w0 - c1 - c2 - 176.0;
            cap(u, x0 + 12.0, cy + 6.0, c1, "Tên");
            cap(u, x0 + 24.0 + c1, cy + 6.0, c2, "Địa chỉ IP");
            cap(u, x0 + 36.0 + c1 + c2, cy + 6.0, c3, "Chế độ mạng của camera");
            u.field(&id("name"), x0 + 12.0, cy + 27.0, c1, 34.0, &mut d.name, "", false, 24);
            u.field(&id("host"), x0 + 24.0 + c1, cy + 27.0, c2, 34.0, &mut d.host, "192.168.0.10", false, 64);
            let mx = x0 + 36.0 + c1 + c2;
            if u.button(&id("lan"), mx, cy + 27.0, c3 / 2.0 - 3.0, 34.0, "IP REMOTE", !d.ndi, false) {
                d.ndi = false;
            }
            if u.button(&id("ndi"), mx + c3 / 2.0 + 3.0, cy + 27.0, c3 / 2.0 - 3.0, 34.0, "NDI|HX", d.ndi, false) {
                d.ndi = true;
            }
            s.more[i] ^= u.button(&id("more"), x0 + w0 - 136.0, cy + 27.0, 124.0, 34.0, "Cổng, tài khoản", s.more[i], false);
            if ch > 100.0 {
                let q = (w0 - 64.0) / 5.0;
                let at = |k: usize| x0 + 12.0 + k as f32 * (q + 10.0);
                d.p2 ^= u.check(&id("p2"), at(0), cy + 92.0, q, "Có shutter", d.p2);
                let p = &mut s.ports[i];
                let hint = if d.has_password { KEEP } else { "" };
                for (k, (label, n, hint, v, secret)) in [("Cổng P2", "p2port", "", &mut p.0, false), ("Cổng HTTP", "http", "", &mut p.1, false), ("Tên riêng", "user", "Dùng chung", &mut d.username, false), ("Mật khẩu riêng", "pass", hint, &mut d.password, true)].into_iter().enumerate() {
                    cap(u, at(k + 1), cy + 68.0, q, label);
                    u.field(&id(n), at(k + 1), cy + 88.0, q, 34.0, v, hint, secret, 64);
                }
            }
            cy += ch + 10.0;
        }
        let third = (w0 - 24.0) / 3.0;
        let t = &mut s.c.tricaster;
        let hint = if t.has_password { KEEP } else { "" };
        for (k, (label, n, hint, v, secret)) in [("Địa chỉ IP TriCaster (để đo scope)", "tri", "Bỏ trống nếu không dùng", &mut t.host, false), ("Tên đăng nhập TriCaster", "triuser", "admin", &mut t.username, false), ("Mật khẩu LivePanel", "tripass", hint, &mut t.password, true)].into_iter().enumerate() {
            let tx = x0 + k as f32 * (third + 12.0);
            cap(u, tx, cy, third, label);
            u.field(&format!("setup.{n}"), tx, cy + 20.0, third, 34.0, v, hint, secret, 64);
        }
        cy += 68.0;
        s.c.lan ^= u.check("setup.lan", x0, cy, w0, "Cho điện thoại, máy khác trong mạng điều khiển qua trình duyệt (không có mật khẩu, chỉ bật trong mạng tin cậy)", s.c.lan);
        u.c.clip = old;

        let mut fy = y + h - foot;
        u.bx(x + 16.0, fy, w - 32.0, 1.0, 0.0, EDGE);
        if !s.err.is_empty() {
            u.text(x0, fy + 6.0, w0, 24.0, &s.err, 14.0, false, BAD, Al::L);
            fy += 26.0;
        }
        let save = u.button("setup.save", x0, fy + 16.0, 150.0, 36.0, if s.busy { "Đang mở..." } else { "Lưu và mở RCP" }, true, s.busy);
        let demo = u.button("setup.demo", x0 + w0 - 220.0, fy + 16.0, 220.0, 36.0, "Chạy thử không cần camera", false, s.busy);
        if !self.cams.is_empty() && (u.button("setup.cancel", x0 + 162.0, fy + 16.0, 90.0, 36.0, "Hủy", false, s.busy) || u.key(ESC) && u.pop.is_none() && self.ask.is_none()) {
            self.dlg = Dlg::None;
        }
        if save {
            let c = s.config();
            self.finish(move |a| a.configure(c));
        } else if demo {
            let n = s.c.cams.len();
            self.finish(move |a| a.try_out(n));
        }
    }
}

// ---- every setting of one camera -----------------------------------

#[derive(Default)]
pub struct Full {
    pub cam: usize,
    group: &'static str,
    scroll: f32,
    tall: f32,
    copied: Option<Instant>,
    form: Stream,
    port: String,
    pub said: String,
}
impl Full {
    pub fn ids(&self) -> Vec<String> {
        let extra: &[&str] = match self.group {
            "lens" => &["focus_pos", "zoom_pos"],
            "wb" => &["awb_kelvin"],
            "system" => &["freq"],
            _ => &[],
        };
        extra.iter().map(|s| s.to_string()).chain(PARAMS.iter().filter(|p| p.group == self.group).map(|p| p.id.clone())).collect()
    }
}

/// Places buttons one after another inside a row, breaking the line where needed.
struct Flow {
    x0: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}
impl Flow {
    fn button(&mut self, u: &mut Ui, id: &str, label: &str, on: bool, off: bool) -> bool {
        let w = u.button_w(label).max(38.0);
        if self.x > self.x0 && self.x + w > self.x0 + self.w {
            (self.x, self.y, self.h) = (self.x0, self.y + 42.0, self.h + 42.0);
        }
        let hit = u.button(&format!("full.{id}"), self.x, self.y, w, 34.0, label, on, off);
        self.x += w + 8.0;
        hit
    }
    fn value(&mut self, u: &mut Ui, s: &str, w: f32) {
        u.text(self.x, self.y, w, 34.0, s, 15.0, true, INK, Al::C);
        self.x += w + 8.0;
    }
}

/// Where rows go: left edge, width and the running height.
struct Rows {
    x: f32,
    y: f32,
    w: f32,
}

impl Native {
    pub fn open_full(&mut self, cam: usize, group: &'static str) {
        let f = &mut self.full;
        (f.cam, f.group, f.scroll, f.said) = (cam, group, 0.0, String::new());
        self.dlg = Dlg::Full;
    }

    pub fn draw_full(&mut self, sw: f32, sh: f32) {
        let (w, h) = ((sw - 24.0).min(1000.0), (sh - 24.0).min(780.0));
        let (x, y) = ((sw - w) / 2.0, (sh - h) / 2.0);
        let cam = self.full.cam;
        let st = self.st[cam].clone();
        let u = &mut self.ui;
        u.bx(x, y, w, h, 8.0, SHEET);
        u.bx(x, y, w, 52.0, 8.0, BODY);
        u.text(x + 20.0, y, w - 140.0, 52.0, &st.name, 18.0, true, INK, Al::L);
        if u.button("full.close", x + w - 90.0, y + 9.0, 74.0, 34.0, "Đóng", false, false) || u.key(ESC) && self.ask.is_none() {
            self.dlg = Dlg::None;
            self.stop_driving(cam);
        }
        let u = &mut self.ui;
        u.bx(x, y + 52.0, 218.0, h - 52.0, 0.0, rgb(0x2a2c2f));
        let mut ny = y + 62.0;
        for (id, label) in GROUPS.iter().map(|g| (g.id, g.label)).chain([("report", "Kiểm tra tương thích")]) {
            if id == "stream" && st.ndi {
                continue;
            }
            if u.button(&format!("nav.{id}"), x + 12.0, ny, 194.0, 36.0, label, self.full.group == id, false) {
                (self.full.group, self.full.scroll) = (id, 0.0);
            }
            ny += 44.0;
        }
        let room = h - 52.0;
        let old = u.clip_to(x + 218.0, y + 52.0, w - 218.0, room);
        if u.inside(x + 218.0, y + 52.0, w - 218.0, room) {
            self.full.scroll -= u.wheel * 60.0;
        }
        self.full.scroll = self.full.scroll.min(self.full.tall - room).max(0.0);
        let top = y + 64.0 - self.full.scroll;
        let mut r = Rows { x: x + 238.0, y: top, w: w - 258.0 };
        let t = if self.strips[cam].trouble.is_empty() { &st.error } else { &self.strips[cam].trouble };
        if !t.is_empty() {
            r.y += u.para(r.x, r.y, r.w, t, 14.0, BAD) + 6.0;
        }
        let group = self.full.group;
        if group == "report" {
            self.draw_report(&mut r);
        } else {
            if let Some(g) = GROUPS.iter().find(|g| g.id == group && !g.note.is_empty()) {
                r.y += u.para(r.x, r.y, r.w, g.note, 13.0, SOFT) + 6.0;
            }
            self.draw_extras(&mut r);
            for p in PARAMS.iter().filter(|p| p.group == group) {
                if !self.lacks(cam, &p.id) {
                    self.row(&mut r, &p.label, p.note, |n, l| n.control(l, p));
                }
            }
        }
        let t = r.y - top + 24.0;
        self.full.tall = t;
        if t > room {
            self.ui.bx(x + w - 7.0, y + 52.0 + room * self.full.scroll / t, 4.0, room * room / t, 2.0, EDGE);
        }
        self.ui.c.clip = old;
    }

    fn row(&mut self, r: &mut Rows, label: &str, note: &str, draw: impl FnOnce(&mut Native, &mut Flow)) {
        let mut l = Flow { x0: r.x + 190.0, x: r.x + 190.0, y: r.y + 10.0, w: r.w - 190.0, h: 34.0 };
        self.ui.text(r.x, r.y + 10.0, 180.0, 34.0, label, 14.0, false, INK, Al::L);
        draw(self, &mut l);
        r.y += l.h + 20.0;
        if !note.is_empty() {
            r.y += self.ui.para(r.x + 190.0, r.y - 8.0, r.w - 190.0, note, 12.5, SOFT);
        }
        self.ui.bx(r.x, r.y, r.w, 1.0, 0.0, EDGE);
        r.y += 1.0;
    }

    /// Draws whatever suits a setting: a choice of buttons, or a slider with fine steps.
    fn control(&mut self, l: &mut Flow, p: &'static Param) {
        let cam = self.full.cam;
        let v = self.val(cam, &p.id);
        let off = !self.st[cam].online || self.read_only(cam, &p.id);
        if p.read {
            return self.ui.text(l.x, l.y, 200.0, 34.0, &p.show(v), 15.0, true, INK, Al::L);
        }
        if p.kind != "range" {
            let opts: Vec<(i32, &str)> = if p.kind == "toggle" { vec![(0, "Tắt"), (1, "Bật")] } else { p.opts.iter().map(|o| (o.v, o.label.as_str())).collect() };
            for (o, label) in opts {
                if l.button(&mut self.ui, &format!("{}={o}", p.id), label, v == Some(o), off) {
                    self.set(cam, &p.id, o);
                }
            }
            return;
        }
        let cur = if !p.known(v) || p.off && v == Some(0) { p.zero } else { v.unwrap() };
        let off = off || v.is_none() || p.id == "iris" && !self.is(cam, "iris_auto", 0);
        let zero = p.min < p.zero;
        let mut tail = 0.0;
        if zero {
            tail += self.ui.button_w("Về 0") + 8.0;
        }
        if p.off {
            tail += self.ui.button_w("Tắt") + 8.0;
        }
        let mut to = None;
        if l.button(&mut self.ui, &format!("{}.-", p.id), "−", false, off) {
            to = Some(p.snap((cur - p.step) as f64));
        }
        let sw = l.x0 + l.w - l.x - 120.0 - tail;
        let span = (p.max - p.min) as f32;
        if let Some(t) = self.ui.slider(&format!("full.{}", p.id), l.x, l.y, sw, 34.0, (cur.max(p.min) - p.min) as f32 / span, off, p.step as f32 / span) {
            to = Some(p.snap(p.min as f64 + (t * span) as f64)).filter(|t| *t != cur);
        }
        l.x += sw + 8.0;
        if l.button(&mut self.ui, &format!("{}.+", p.id), "+", false, off) {
            to = Some(p.snap((cur + p.step) as f64));
        }
        l.value(&mut self.ui, &p.show(to.or(v)), 62.0);
        if zero && l.button(&mut self.ui, &format!("{}.0", p.id), "Về 0", false, off) {
            to = Some(p.zero);
        }
        if let Some(t) = to {
            self.turn(cam, &p.id, t);
        }
        if p.off && l.button(&mut self.ui, &format!("{}.x", p.id), "Tắt", false, off) {
            self.set(cam, &p.id, 0);
        }
    }

    fn act(&mut self, l: &mut Flow, id: &str, label: &str, v: i32, off: bool) {
        if l.button(&mut self.ui, &format!("{id}{v}"), label, false, off) {
            self.set(self.full.cam, id, v);
        }
    }
    fn kelvin(&mut self, r: &mut Rows, label: &str, step: &str, id: &str, off: bool) {
        self.row(r, label, "", |n, l| {
            n.act(l, step, "−10", -10, off);
            n.act(l, step, "−1", -1, off);
            let t = match n.val(n.full.cam, id) {
                Some(v) if v > 0 => format!("{v} K"),
                Some(_) => "Tự động".into(),
                None => "–".into(),
            };
            l.value(&mut n.ui, &t, 90.0);
            n.act(l, step, "+1", 1, off);
            n.act(l, step, "+10", 10, off);
        });
    }
    fn start_stop(&mut self, r: &mut Rows, label: &str, id: &'static str, start: &str, stop: &str, off: bool) {
        self.row(r, label, "", |n, l| {
            n.act(l, id, start, 1, off);
            if l.button(&mut n.ui, &format!("{id}.0"), stop, false, off) {
                let cam = n.full.cam;
                n.question(format!("{stop} trên {}?", n.st[cam].name), move |n| n.set(cam, id, 0));
            }
        });
    }
    fn typed(&mut self, r: &mut Rows, id: &str, label: &str, secret: bool, at: fn(&mut Full) -> &mut String) {
        self.row(r, label, "", |n, l| {
            n.ui.field(&format!("full.{id}"), l.x, l.y, l.w - 4.0, 34.0, at(&mut n.full), "", secret, 200);
        });
    }
    fn send_stream(&mut self, r: &mut Rows, kind: &'static str, off: bool) {
        self.row(r, "", "", |n, l| {
            if l.button(&mut n.ui, &format!("send.{kind}"), "Gửi vào camera", false, off) {
                let form = Stream { kind: kind.into(), port: n.full.port.trim().parse().unwrap_or(0), ..n.full.form.clone() };
                let tx = n.tx.clone();
                n.run(n.full.cam, move |c| {
                    c.cgi.set_stream(&form)?;
                    let _ = tx.send(Msg::Sent(kind.into()));
                    Ok(())
                });
            }
            if n.full.said == kind {
                l.value(&mut n.ui, "Đã gửi.", 80.0);
            }
        });
    }

    /// Adds what is not a plain setting.
    fn draw_extras(&mut self, r: &mut Rows) {
        let cam = self.full.cam;
        let off = !self.st[cam].online;
        match self.full.group {
            "lens" => {
                if !self.lacks(cam, "push_af") {
                    self.row(r, "Lấy nét nhanh", "", |n, l| n.act(l, "push_af", "One-push AF", 0, off));
                }
                let mut driving = false;
                for (axis, label, a, b) in [("zoom", "Zoom", "Giữ: Wide", "Giữ: Tele"), ("focus", "Nét", "Giữ: Gần", "Giữ: Xa")] {
                    if self.lacks(cam, axis) {
                        continue;
                    }
                    self.row(r, label, "", |n, l| {
                        for (label, speed) in [(a, 30), (b, 70)] {
                            let id = format!("{axis}{speed}");
                            let full = format!("full.{id}");
                            let on = n.ui.held(&full);
                            l.button(&mut n.ui, &id, label, on, off);
                            if n.ui.held(&full) && !off {
                                driving = true;
                                n.drive(cam, axis, speed);
                            }
                        }
                    });
                }
                if !driving {
                    self.stop_driving(cam);
                }
            }
            "exposure" => {
                self.row(r, "Gain", "", |n, l| {
                    n.act(l, "gain_step", "−", -1, off);
                    let (t, agc) = (n.gain_text(cam), n.is(cam, "agc", 1));
                    l.value(&mut n.ui, &t, 70.0);
                    n.act(l, "gain_step", "+", 1, off);
                    if l.button(&mut n.ui, "agc", "AGC", agc, off) {
                        n.set(cam, "agc", !agc as i32);
                    }
                });
                let a = self.st[cam].aperture.clone();
                let note = if a.sure && a.taken == 0 { "Camera tự báo số khẩu, không cần chỉnh." } else { "Bấm đúng số khẩu đang hiện trên màn hình camera. Làm ở hai độ mở khác nhau thì số khẩu trên ROP khớp với máy." };
                self.row(r, &format!("Khẩu thật: {}", a.text), note, |n, l| {
                    for f in [28, 32, 34, 40, 45, 48, 56, 68, 80, 96, 110] {
                        n.act(l, "f_point", &(f as f64 / 10.0).to_string(), f, off);
                    }
                    n.act(l, "f_reset", "Xóa chỉnh", 0, off || a.taken == 0);
                });
            }
            "wb" => {
                for (label, step, id) in [("Nhiệt màu VAR", "kelvin_step", "kelvin"), ("Nhiệt màu AWB", "awb_kelvin_step", "awb_kelvin")] {
                    if !self.lacks(cam, id) {
                        self.kelvin(r, label, step, id, off);
                    }
                }
                self.row(r, "Cân bằng tự động", "", |n, l| {
                    n.act(l, "awb", "Chạy AWB", 0, off);
                    if l.button(&mut n.ui, "abb", "Chạy ABB", false, off) {
                        n.ask_abb(cam);
                    }
                });
            }
            "system" if !self.lacks(cam, "freq") => self.row(r, "Tần số hệ thống", "", |n, l| {
                let t = pick(&["59.94 Hz", "50 Hz"], n.val(cam, "freq"));
                n.ui.text(l.x, l.y, 160.0, 34.0, &t, 15.0, true, INK, Al::L);
            }),
            "stream" => {
                self.start_stop(r, "Ghi vào thẻ", "record", "Bắt đầu ghi", "Dừng ghi", off);
                self.start_stop(r, "RTMP", "rtmp", "Bắt đầu", "Dừng RTMP", off);
                self.typed(r, "url", "Máy chủ RTMP", false, |f| &mut f.form.url);
                self.typed(r, "key", "Stream key", true, |f| &mut f.form.key);
                self.send_stream(r, "rtmp", off);
                self.start_stop(r, "SRT", "srt", "Bắt đầu", "Dừng SRT", off);
                self.typed(r, "addr", "Địa chỉ IP nhận SRT", false, |f| &mut f.form.addr);
                self.typed(r, "port", "Cổng SRT", false, |f| &mut f.port);
                self.typed(r, "streamid", "Stream ID", false, |f| &mut f.form.streamid);
                self.row(r, "Mã hóa SRT", "", |n, l| {
                    for (v, label) in [(0, "Không"), (1, "AES-128"), (3, "AES-192"), (2, "AES-256")] {
                        if l.button(&mut n.ui, &format!("enc{v}"), label, n.full.form.encryption == v, false) {
                            n.full.form.encryption = v;
                        }
                    }
                });
                self.typed(r, "passphrase", "Passphrase", true, |f| &mut f.form.passphrase);
                self.send_stream(r, "srt", off);
            }
            _ => {}
        }
    }

    /// Shows what the camera itself said about every setting.
    fn draw_report(&mut self, r: &mut Rows) {
        let cam = self.full.cam;
        let (st, rep) = (self.st[cam].clone(), self.cams[cam].report());
        let by = |s: &str| rep.items.iter().filter(|i| i.state == s).collect::<Vec<_>>();
        let or = |s: &str, o: &str| if s.is_empty() { o.to_string() } else { s.to_string() };
        let mode = if st.ndi { "chế độ NDI|HX" } else { "chế độ IP REMOTE" };
        let shutter = match st.p2.link {
            _ if st.ndi => "không dùng được khi phát NDI|HX",
            "ok" => "đã kết nối",
            "off" => "đang tắt trong Thiết lập",
            "connecting" => "đang kết nối",
            _ => &st.p2.error,
        };
        let mut lines = vec![format!("{}, firmware {}, {mode}", or(&rep.model, "Chưa nhận dạng"), or(&rep.version, "không rõ"))];
        lines.push(if !st.online {
            format!("Chưa kết nối được camera: {}", st.error)
        } else if rep.left > 0 {
            format!("Đang kiểm tra {}/{}", rep.total - rep.left, rep.total)
        } else {
            format!("Đã kiểm tra {} mục, {} mục hoạt động", rep.total, by("ok").len())
        });
        lines.push(format!("Shutter: {shutter}"));
        if !st.p2.no_modes.is_empty() {
            lines.push(format!("Chế độ shutter không có: {}", st.p2.no_modes.join(", ")));
        }
        let u = &mut self.ui;
        r.y += u.para(r.x, r.y, r.w, "Ứng dụng tự hỏi camera từng chức năng khi vừa kết nối. Chức năng camera không có sẽ được bỏ khỏi bàn điều khiển.", 13.0, SOFT) + 8.0;
        for l in &lines {
            r.y += u.para(r.x, r.y, r.w, l, 14.5, INK);
        }
        r.y += 8.0;
        let again = u.button("full.again", r.x, r.y, 120.0, 34.0, "Kiểm tra lại", false, !st.online);
        let label = if self.full.copied.is_some_and(|t| t.elapsed() < ms(2000)) { "Đã sao chép" } else { "Sao chép báo cáo" };
        if u.button("full.copy", r.x + 130.0, r.y, 160.0, 34.0, label, false, self.copy_to.is_none())
            && let Some(f) = &self.copy_to
        {
            let mut t = lines.join("\r\n");
            for i in ["no", "ro", "busy"].iter().flat_map(|s| by(s)) {
                t += &format!("\r\n{} {}: {}", i.state, i.id, i.error);
            }
            f(&t);
            self.full.copied = Some(Instant::now());
        }
        r.y += 50.0;
        for (state, title) in [("no", "Không có trên camera"), ("ro", "Chỉ đọc được"), ("busy", "Đang bị camera từ chối")] {
            let items = by(state);
            if items.is_empty() {
                continue;
            }
            u.text(r.x, r.y, r.w, 24.0, &format!("{title} ({})", items.len()), 14.0, true, INK, Al::L);
            r.y += 26.0;
            for i in items {
                let t = if state == "busy" { format!("{} – {}", name_of(&i.id), i.error) } else { name_of(&i.id) };
                r.y += u.para(r.x + 12.0, r.y, r.w - 12.0, &t, 13.0, SOFT);
            }
            r.y += 10.0;
        }
        if again {
            self.run(cam, |c| c.check_again());
        }
    }
}

// ---- copying settings ------------------------------------------------

#[derive(Default)]
pub struct Copying {
    from: usize,
    to: Vec<bool>,
    groups: Vec<bool>,
    err: String,
    id: u32, // of the copy started from this dialog
}

impl Native {
    pub fn open_copy(&mut self, cam: usize) {
        let v = &mut self.copying;
        v.groups.resize(COPY_GROUPS.len(), true);
        v.to = self.st.iter().enumerate().map(|(i, s)| i != cam && s.online).collect();
        (v.from, v.err, v.id) = (cam, String::new(), if self.copy.running { self.copy.id } else { 0 });
        self.dlg = Dlg::Copy;
    }

    pub fn draw_copy(&mut self, sw: f32, sh: f32) {
        let (from, st, busy) = (self.copying.from, self.copy.clone(), self.copy.running);
        let w = 640.0;
        let lines = (self.st.len() - 1).div_ceil(4) as f32;
        let h = 420.0 + (lines - 1.0) * 44.0;
        let (x, top) = ((sw - w) / 2.0, ((sh - h) / 2.0).max(8.0));
        let (u, v) = (&mut self.ui, &mut self.copying);
        u.bx(x, top, w, h, 8.0, SHEET);
        u.text(x + 22.0, top + 14.0, w - 44.0, 32.0, &format!("Sao chép thông số từ {}", self.st[from].name), 18.0, true, INK, Al::L);
        let mut y = top + 58.0;
        u.text(x + 22.0, y, 300.0, 22.0, "Dán vào", 14.0, false, SOFT, Al::L);
        y += 26.0;
        let bw = (w - 68.0) / 4.0;
        let at = |k: usize, y: f32| (x + 22.0 + (k % 4) as f32 * (bw + 8.0), y + (k / 4) as f32 * 44.0);
        for (k, (i, c)) in self.st.iter().enumerate().filter(|(i, _)| *i != from).enumerate() {
            let (bx, by) = at(k, y);
            v.to[i] ^= u.button(&format!("copy.to{i}"), bx, by, bw, 36.0, &c.name, v.to[i], busy || !c.online);
        }
        let to: Vec<usize> = (0..self.st.len()).filter(|&i| v.to[i] && self.st[i].online).collect();
        let air: Vec<&str> = to.iter().filter(|&&i| self.st[i].v.get("tally_r") == Some(&1)).map(|&i| self.st[i].name.as_str()).collect();
        y += lines * 44.0 + 10.0;
        u.text(x + 22.0, y, 300.0, 22.0, "Nhóm thông số", 14.0, false, SOFT, Al::L);
        y += 26.0;
        for (i, g) in COPY_GROUPS.iter().enumerate() {
            let (bx, by) = at(i, y);
            v.groups[i] ^= u.button(&format!("copy.g.{}", g.id), bx, by, bw, 36.0, g.label, v.groups[i], busy);
        }
        let chosen: Vec<String> = COPY_GROUPS.iter().zip(&v.groups).filter(|g| *g.1).map(|g| g.0.id.to_string()).collect();
        y += 98.0;
        let mine = v.id != 0 && v.id == st.id;
        let (tx, tw) = (x + 22.0, w - 44.0);
        if !v.err.is_empty() {
            u.para(tx, y, tw, &v.err, 14.0, BAD);
        } else if mine && busy {
            u.text(tx, y, tw, 22.0, &format!("Đang sao chép: {}/{}", st.done, st.total), 14.0, false, INK, Al::L);
            u.bx(tx, y + 30.0, tw, 8.0, 4.0, WELL);
            u.bx(tx, y + 30.0, tw * st.done as f32 / st.total.max(1) as f32, 8.0, 4.0, ORANGE);
        } else if mine {
            let mut t = st.text.clone();
            if !st.failed.is_empty() {
                let n = st.failed.len();
                t += &format!(" Camera từ chối {n} mục: {}{}", st.failed[..n.min(4)].join("; "), if n > 4 { "..." } else { "" });
            }
            u.para(tx, y, tw, &t, 14.0, INK);
        } else if !air.is_empty() {
            u.para(tx, y, tw, &format!("{} đang lên hình. Hình sẽ thay đổi ngay khi dán.", air.join(", ")), 14.0, BAD);
        } else {
            u.para(tx, y, tw, "Không sao chép zoom, nét, ND, tally, scene file và shutter. Mất khoảng nửa phút nếu chọn tất cả.", 13.0, SOFT);
        }
        let y = top + h - 54.0;
        if u.button("copy.go", tx, y, 130.0, 36.0, "Sao chép", true, busy || to.is_empty() || chosen.is_empty()) {
            v.err.clear();
            match self.app.copy_settings(from, &to, &chosen) {
                Ok(()) => v.id = self.app.copier.state().id,
                Err(e) => v.err = e.to_string(),
            }
            self.dirty = true;
        }
        if busy && u.button("copy.stop", x + 162.0, y, 90.0, 36.0, "Dừng", false, false) {
            self.app.copier.cancel();
        }
        if u.button("copy.close", x + w - 112.0, y, 90.0, 36.0, "Đóng", false, false) || u.key(ESC) && self.ask.is_none() {
            self.dlg = Dlg::None;
        }
    }
}

// ---- matching to another camera ----------------------------------------

#[derive(Default)]
pub struct Matching {
    cam: usize,
    with: Vec<usize>, // the example last chosen for each camera
    plain: bool,      // by the picture alone, without taking over settings
}

impl Native {
    pub fn open_match(&mut self, cam: usize) {
        let m = &mut self.matching;
        m.with.resize(self.cams.len(), usize::MAX);
        m.cam = cam;
        if m.with[cam] == cam || !self.st.get(m.with[cam]).is_some_and(|s| s.online) {
            m.with[cam] = (0..self.st.len()).find(|&i| i != cam && self.st[i].online).unwrap_or(usize::MAX);
        }
        self.dlg = Dlg::Match;
    }

    pub fn draw_match(&mut self, sw: f32, sh: f32) {
        let cam = self.matching.cam;
        let w = 560.0;
        let lines = (self.st.len() - 1).div_ceil(3) as f32;
        let h = 300.0 + (lines - 1.0) * 44.0;
        let (x, top) = ((sw - w) / 2.0, ((sh - h) / 2.0).max(8.0));
        let (u, m) = (&mut self.ui, &mut self.matching);
        u.bx(x, top, w, h, 8.0, SHEET);
        u.text(x + 22.0, top + 14.0, w - 44.0, 32.0, &format!("Auto match: chỉnh {} cho giống", self.st[cam].name), 18.0, true, INK, Al::L);
        let mut y = top + 58.0;
        let bw = (w - 60.0) / 3.0;
        for (k, (i, s)) in self.st.iter().enumerate().filter(|(i, _)| *i != cam).enumerate() {
            if u.button(&format!("match.{i}"), x + 22.0 + (k % 3) as f32 * (bw + 8.0), y + (k / 3) as f32 * 44.0, bw, 36.0, &s.name, m.with[cam] == i, !s.online) {
                m.with[cam] = i;
            }
        }
        y += lines * 44.0 + 6.0;
        m.plain ^= u.check("match.copy", x + 22.0, y, w - 44.0, "Lấy cả gamma, matrix, knee, detail của camera mẫu (thêm khoảng 15 giây)", !m.plain);
        y += 36.0;
        u.para(x + 22.0, y, w - 44.0, "Cho hai camera quay cùng một cảnh hoặc cùng một người, dưới cùng ánh sáng. Có khuôn mặt ở cả hai thì khớp theo màu da, không thì khớp theo toàn cảnh. Zoom, nét và shutter giữ nguyên.", 13.0, SOFT);
        let (with, copy) = (m.with[cam], !m.plain);
        let y = top + h - 54.0;
        let go = u.button("match.go", x + 22.0, y, 130.0, 36.0, "Bắt đầu", true, with >= self.cams.len());
        if go || u.button("match.close", x + w - 112.0, y, 90.0, 36.0, "Đóng", false, false) || u.key(ESC) && self.ask.is_none() {
            self.dlg = Dlg::None;
        }
        if go {
            let (r, s) = (self.cams[with].clone(), self.app.scopes.clone());
            self.on_air(cam, "Auto match", move |n| n.run(cam, move |c| c.match_to(r, copy, s)));
        }
    }
}
