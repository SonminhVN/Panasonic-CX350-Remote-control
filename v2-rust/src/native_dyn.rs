//! The editor for dynamic presets: a time line with points, and what the camera should be doing at each.
use crate::dynamic::*;
use crate::gfx::*;
use crate::lens::*;
use crate::native::*;
use crate::params::param;
use crate::ui::*;

#[derive(Default)]
pub struct Edit {
    pub cam: usize,
    pub n: usize,
    pub mv: Move,
    pub sel: usize,
    kept: Option<Move>, // as last saved; None for an empty place
    undo: Vec<Move>,
    text: String, // of the time field while it is being typed in
    dragging: bool, // the drag under way has been remembered for undo
    follow: bool, // the camera goes along with the sliders
    live: Option<Live>,
    pub run: u32, // which opening of the editor the pictures are for
    pub pic: Option<Pic>,
    err: String,
}

const COLOURS: [C; CH] = [rgb(0xffb14a), rgb(0x4fb3ff), rgb(0x83d3b4), rgb(0xff7ab8), rgb(0xc9ccd0), rgb(0xff6a5a), rgb(0x7a8cff)];

/// The control that takes a channel's position from a slider.
fn control(i: usize) -> &'static str {
    if i == ZOOM { "zoom_to" } else { CHANNELS[i].id }
}

impl Native {
    pub fn channel_text(&self, cam: usize, i: usize, v: i32) -> String {
        let c = &CHANNELS[i];
        match i {
            ZOOM | FOCUS => format!("{:.0}%", (v - c.min) as f64 / (c.max - c.min) as f64 * 100.0),
            IRIS => self.f_at(cam, v),
            GAIN => minus(v) + " dB",
            _ => param(c.id).unwrap().show(Some(v)),
        }
    }

    pub fn open_dyn(&mut self, cam: usize, n: usize) {
        let kept = self.cams[cam].moves.of(&self.cams[cam].key(), n);
        let run = self.edit.run + 1;
        let tx = self.tx.clone();
        let live = (!self.lacks(cam, "preview")).then(|| pictures(self.cams[cam].clone(), tx, move |p| Msg::Shot(run, p)));
        self.edit = Edit { cam, n, mv: kept.clone().unwrap_or_default(), kept, follow: self.edit.follow, live, run, ..Default::default() };
        self.dlg = Dlg::Dyn;
        self.ui.focus.clear();
    }

    /// Where the camera is now, for the channels it has told.
    fn camera_now(&self, cam: usize) -> [Option<i32>; CH] {
        std::array::from_fn(|i| self.val(cam, CHANNELS[i].id).map(|v| v.clamp(CHANNELS[i].min, CHANNELS[i].max)))
    }

    fn close_dyn(&mut self) {
        self.edit.live = None;
        self.dlg = Dlg::None;
    }

    /// Remembers the move as it is, before a change. A whole drag counts as one.
    fn before(&mut self) {
        let e = &mut self.edit;
        if std::mem::replace(&mut e.dragging, self.ui.down) {
            return;
        }
        if e.undo.last() != Some(&e.mv) {
            e.undo.push(e.mv.clone());
            if e.undo.len() > 100 {
                e.undo.remove(0);
            }
        }
    }
    /// Every change is saved, once the mouse has let go.
    fn keep_dyn(&mut self) {
        let e = &mut self.edit;
        let new = (!e.mv.keys.is_empty()).then(|| e.mv.clone());
        if new == e.kept || self.ui.down {
            return;
        }
        let c = &self.cams[e.cam];
        match c.moves.put(&c.key(), e.n, new.clone(), !c.trial) {
            Ok(()) => (e.kept, e.err) = (new, String::new()),
            Err(x) => (e.kept, e.err) = (new, x.to_string()),
        }
        self.dirty = true;
    }

    /// Adds a point with what the camera is doing now.
    fn add_point(&mut self) {
        let now = self.camera_now(self.edit.cam);
        self.before();
        let mv = &mut self.edit.mv;
        let fresh = mv.keys.is_empty();
        // The first point holds the four that a move is usually made of; later ones what the move uses.
        let v = std::array::from_fn(|i| if fresh && i <= GAIN || mv.uses(i) { now[i] } else { None });
        let t = if fresh { 0.0 } else { (mv.total() + 3.0).min(MAX_TIME) };
        mv.keys.push(Key { t, v, smooth: true });
        self.edit.sel = self.edit.mv.keys.len() - 1;
    }

    pub fn draw_dyn(&mut self, sw: f32, sh: f32) {
        let (cam, n) = (self.edit.cam, self.edit.n);
        self.edit.dragging &= self.ui.down;
        let st = self.st[cam].clone();
        let (w, h) = ((sw - 24.0).min(1240.0), (sh - 16.0).min(850.0));
        let (x, y) = ((sw - w) / 2.0, (sh - h) / 2.0);
        self.edit.sel = self.edit.sel.min(self.edit.mv.keys.len().saturating_sub(1));

        // heading
        let u = &mut self.ui;
        u.bx(x, y, w, h, 8.0, SHEET);
        u.bx(x, y, w, 52.0, 8.0, BODY);
        let title = format!("Dynamic preset D{n} · {}", st.name);
        let tw = u.width(&title, 18.0, true);
        u.text(x + 20.0, y, tw, 52.0, &title, 18.0, true, INK, Al::L);
        u.text(x + 36.0 + tw, y, 30.0, 52.0, "Tên", 13.0, false, SOFT, Al::L);
        u.field("dyn.name", x + 68.0 + tw, y + 9.0, 210.0, 34.0, &mut self.edit.mv.name, &format!("D{n}"), false, 24);
        let said = if self.edit.err.is_empty() { "Tự lưu sau mỗi thay đổi" } else { &self.edit.err };
        u.text(x + 292.0 + tw, y, (w - 420.0 - tw).max(20.0), 52.0, said, 12.5, false, if self.edit.err.is_empty() { SOFT } else { BAD }, Al::L);
        let shut = u.button("dyn.close", x + w - 90.0, y + 9.0, 74.0, 34.0, "Đóng", false, false) || u.key(ESC) && self.ask.is_none();

        self.draw_line(x + 20.0, y + 66.0, w - 40.0, 236.0);
        self.draw_transport(x + 20.0, y + 314.0, w - 40.0);
        let by = y + 362.0;
        if self.edit.mv.keys.is_empty() {
            let t = "Đưa camera tới chỗ bắt đầu (zoom, nét, iris, gain) rồi bấm \"Thêm điểm từ camera\". Đưa camera tới chỗ kế tiếp và bấm lần nữa. \
                     Mỗi điểm là một mốc thời gian; khi chạy, camera đi êm từ điểm này sang điểm kia. Muốn camera đứng yên một lúc, bấm \"Thêm giữ yên\".";
            self.ui.para(x + 20.0, by + 12.0, w - 420.0, t, 14.5, INK);
        } else {
            self.draw_point(x + 20.0, by, w - 400.0, h - 362.0);
        }

        // the camera itself
        let (px, pw) = (x + w - 360.0, 340.0);
        let u = &mut self.ui;
        u.bx(px, by, pw, 196.0, 4.0, BLACK);
        if let Some(p) = &self.edit.pic {
            let (a, b, z) = (u.x(px), u.y(by), u.z);
            u.c.picture(p, a, b, pw * z, 196.0 * z);
        } else {
            u.text(px, by, pw, 196.0, "Chưa có hình xem trước", 13.0, false, SOFT, Al::C);
        }
        let now = self.camera_now(cam);
        let mut cy = by + 204.0;
        self.ui.text(px, cy, pw, 18.0, "Camera đang ở", 12.5, false, SOFT, Al::L);
        cy += 20.0;
        for i in 0..CH {
            let t = now[i].map_or("–".into(), |v| self.channel_text(cam, i, v));
            let (kx, ky) = (px + (i % 4) as f32 * 85.0, cy + (i / 4) as f32 * 40.0);
            self.ui.text(kx, ky, 80.0, 15.0, CHANNELS[i].name, 10.5, true, COLOURS[i], Al::L);
            self.ui.text(kx, ky + 15.0, 80.0, 20.0, &t, 14.0, true, INK, Al::L);
        }
        cy += 88.0;
        self.edit.follow ^= self.ui.check("dyn.follow", px, cy, pw, "Camera chạy theo khi kéo thanh trượt", self.edit.follow);
        cy += 32.0;
        let trouble = [&self.strips[cam].trouble, &st.lens.error, &st.error].into_iter().find(|t| !t.is_empty());
        if let Some(t) = trouble {
            self.ui.para(px, cy, pw, t, 13.0, BAD);
        } else if st.v.get("tally_r") == Some(&1) {
            self.ui.para(px, cy, pw, "Camera đang lên hình. Chạy thử sẽ thấy ngay trên sóng.", 13.0, BAD);
        }
        if shut {
            self.close_dyn();
        }
        self.keep_dyn();
    }

    /// The time line: a curve for every channel, a handle for every point.
    fn draw_line(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let cam = self.edit.cam;
        let n = self.edit.mv.keys.len();
        let total = self.edit.mv.total();
        let (gx, gy, gw, gh) = (x + 6.0, y + 30.0, w - 12.0, h - 52.0);
        // the scale stays put while a point is being dragged
        let span = ((total * 1.12).max(8.0) / 2.0).ceil() * 2.0;
        let span = if self.ui.down && self.ui.active.starts_with("dyn.key") { self.ui.grab_v as f64 } else { span };
        let at = |t: f64| gx + (t / span) as f32 * gw;
        let u = &mut self.ui;
        u.bx(x, y, w, h, 5.0, WELL);
        let step = [1.0, 2.0, 5.0, 10.0, 20.0, 60.0].into_iter().find(|s| span / s <= 16.0).unwrap_or(120.0);
        for i in 0..=(span / step) as usize {
            let t = i as f64 * step;
            u.bx(at(t), gy, 1.0, gh, 0.0, rgb(0x25282b));
            u.text(at(t) - 20.0, y + h - 20.0, 40.0, 16.0, &format!("{t:.0}s"), 11.0, false, LCD_DIM, Al::C);
        }
        if n == 0 {
            return;
        }
        let now = self.camera_now(cam);
        let start = std::array::from_fn(|i| now[i].unwrap_or(CHANNELS[i].min) as f64);
        let cv = Curves::new(&self.edit.mv, &start);
        let high = |i: usize, v: f64| gy + gh - 4.0 - ((v - CHANNELS[i].min as f64) / (CHANNELS[i].max - CHANNELS[i].min) as f64) as f32 * (gh - 8.0);
        let sel = self.edit.sel;
        let u = &mut self.ui;
        for (k, key) in self.edit.mv.keys.iter().enumerate() {
            u.bx(at(key.t) - 0.5, gy - 4.0, if k == sel { 2.0 } else { 1.0 }, gh + 4.0, 0.0, if k == sel { ORANGE } else { rgb(0x4a4e53) });
        }
        for i in (0..CH).rev().filter(|&i| cv.uses[i]) {
            let steps = 120;
            let mut last = None;
            for s in 0..=steps {
                let t = total * s as f64 / steps as f64;
                let p = (at(t), high(i, cv.at(i, t)));
                if let Some((a, b)) = last {
                    u.line(a, b, p.0, p.1, if i == ZOOM { 2.6 } else { 1.8 }, COLOURS[i]);
                }
                last = Some(p);
            }
        }
        // names of the curves
        let mut lx = gx + gw;
        for i in (0..CH).rev().filter(|&i| cv.uses[i]) {
            let tw = u.width(CHANNELS[i].name, 10.5, true);
            lx -= tw + 12.0;
            u.bx(lx - 12.0, y + h - 20.0, tw + 16.0, 16.0, 0.0, WELL);
            u.text(lx, y + h - 20.0, tw, 16.0, CHANNELS[i].name, 10.5, true, COLOURS[i], Al::L);
        }
        // values that were set can be dragged up and down
        let mut change = None;
        for k in 0..n {
            for i in (0..CH).rev() {
                let Some(v) = self.edit.mv.keys[k].v[i] else { continue };
                let (px, py) = (at(self.edit.mv.keys[k].t), high(i, v as f64));
                let u = &mut self.ui;
                let id = format!("dyn.dot{k}.{i}");
                let d = u.drag(&id, px - 6.0, py - 6.0, 12.0, 12.0, false, v as f32);
                let (a, b, z) = (u.x(px), u.y(py), u.z);
                u.c.disc(a, b, 5.0 * z, WELL, WELL);
                u.c.disc(a, b, 4.0 * z, COLOURS[i], COLOURS[i]);
                if let Some((_, dy)) = d {
                    let c = &CHANNELS[i];
                    let to = (u.grab_v - dy / (gh - 8.0) * (c.max - c.min) as f32).round() as i32;
                    change = Some((k, i, to.clamp(c.min, c.max), dy != 0.0));
                }
            }
        }
        if let Some((k, i, v, moved)) = change {
            self.edit.sel = k;
            if moved && self.edit.mv.keys[k].v[i] != Some(v) {
                self.before();
                self.set_value(k, i, v);
            }
        }
        // handles, to choose a point or to move it in time
        for k in 0..n {
            let t = self.edit.mv.keys[k].t;
            let px = at(t);
            let u = &mut self.ui;
            let id = format!("dyn.key{k}");
            let d = u.drag(&id, px - 12.0, y + 4.0, 24.0, 22.0, false, span as f32);
            let on = k == sel;
            u.bx(px - 11.0, y + 5.0, 22.0, 19.0, 4.0, if on { ORANGE } else { BTN });
            u.text(px - 11.0, y + 5.0, 22.0, 19.0, &(k + 1).to_string(), 12.0, true, if on { DARK } else { INK }, Al::C);
            if let Some((dx, _)) = d {
                self.edit.sel = k;
                if u.pressed {
                    self.edit.text = t.to_string(); // where the drag began
                } else if dx.abs() > 2.0 {
                    let from: f64 = self.edit.text.parse().unwrap_or(t);
                    let lo = if k == 0 { 0.0 } else { self.edit.mv.keys[k - 1].t + 0.1 };
                    let hi = if k + 1 < n { self.edit.mv.keys[k + 1].t - 0.1 } else { MAX_TIME };
                    let to = ((from + (dx / gw) as f64 * span) * 10.0).round() / 10.0;
                    let to = to.min(hi).max(lo);
                    if to != t {
                        self.before();
                        self.edit.mv.keys[k].t = to;
                    }
                }
            }
        }
        if let Some(p) = &self.st[cam].play
            && p.n == self.edit.n
        {
            let px = at(p.t);
            self.ui.bx(px - 1.0, gy - 6.0, 2.0, gh + 6.0, 0.0, WHITE);
        }
    }

    fn set_value(&mut self, k: usize, i: usize, v: i32) {
        self.edit.mv.keys[k].v[i] = Some(v);
        if self.edit.follow && self.st[self.edit.cam].online && self.st[self.edit.cam].play.is_none() {
            self.turn(self.edit.cam, control(i), v);
        }
    }

    fn draw_transport(&mut self, x: f32, y: f32, w: f32) {
        let (cam, n) = (self.edit.cam, self.edit.n);
        let st = self.st[cam].clone();
        let keys = self.edit.mv.keys.len();
        let (off, playing) = (!st.online, st.play.is_some());
        let mut bx = x;
        let mut btn = |s: &mut Native, id: &str, label: &str, on: bool, off: bool| {
            let bw = s.ui.button_w(label);
            let hit = s.ui.button(&format!("dyn.{id}"), bx, y, bw, 36.0, label, on, off);
            bx += bw + 8.0;
            hit
        };
        if btn(self, "add", "Thêm điểm từ camera", keys == 0, off || keys >= MAX_KEYS) {
            self.add_point();
        }
        if btn(self, "hold", "Thêm giữ yên 2 giây", false, keys == 0 || keys >= MAX_KEYS) {
            self.before();
            let sel = self.edit.sel;
            let e = &mut self.edit;
            // the same point again, later: nothing changes in between
            let k = Key { t: e.mv.keys[sel].t, v: std::array::from_fn(|i| (0..=sel).rev().find_map(|j| e.mv.keys[j].v[i])), smooth: true };
            e.mv.keys.insert(sel + 1, k);
            for k in &mut e.mv.keys[sel + 1..] {
                k.t = (k.t + 2.0).min(MAX_TIME);
            }
            e.sel += 1;
        }
        if btn(self, "del", "Xóa điểm", false, keys == 0) {
            self.before();
            let sel = self.edit.sel;
            self.edit.mv.keys.remove(sel);
        }
        if btn(self, "undo", "Hoàn tác", false, self.edit.undo.is_empty()) {
            self.edit.mv = self.edit.undo.pop().unwrap();
        }
        // to the right: running it
        let mut rx = x + w;
        let mut right = |s: &mut Native, id: &str, label: &str, on: bool, off: bool| {
            let bw = s.ui.button_w(label);
            rx -= bw;
            let hit = s.ui.button(&format!("dyn.{id}"), rx, y, bw, 36.0, label, on, off);
            rx -= 8.0;
            hit
        };
        if right(self, "stop", "DỪNG", playing, off) {
            self.set(cam, "lens_stop", 0);
        }
        let none = off || keys == 0;
        let (play, cue) = (right(self, "play", "CHẠY", !playing && keys > 0, none), right(self, "cue", "VỀ ĐIỂM ĐẦU", false, none));
        if play || cue {
            let mv = self.edit.mv.clone();
            self.run(cam, move |c| c.play_move(n, mv, cue));
        }
        if let Some(p) = &st.play {
            let t = if p.cue { "Đang về điểm đầu".into() } else { format!("{:.1} / {:.1} giây", p.t, p.total) };
            self.ui.text(rx - 160.0, y, 154.0, 36.0, &t, 14.0, true, SEG, Al::R);
        }
    }

    /// A number that can be typed or stepped. Returns the new value.
    #[allow(clippy::too_many_arguments)]
    fn number(&mut self, id: &str, label: &str, x: f32, y: f32, v: f64, off: bool) -> Option<f64> {
        let mut out = None;
        self.ui.text(x, y, 230.0, 18.0, label, 12.5, false, SOFT, Al::L);
        for (k, (t, d)) in [("−1", -1.0), ("−0.1", -0.1)].into_iter().enumerate() {
            if self.ui.button(&format!("{id}{d}"), x + k as f32 * 46.0, y + 21.0, 42.0, 34.0, t, false, off) {
                out = Some(v + d);
            }
        }
        let own = self.ui.focus == id;
        let mut s = if own { self.edit.text.clone() } else { format!("{v:.1}") };
        let was = own;
        if self.ui.field(id, x + 93.0, y + 22.0, 62.0, 32.0, &mut s, "", false, 6) && !off {
            out = s.trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite());
        }
        if self.ui.focus == id {
            self.edit.text = if was { s } else { format!("{v:.1}") };
        }
        for (k, (t, d)) in [("+0.1", 0.1), ("+1", 1.0)].into_iter().enumerate() {
            if self.ui.button(&format!("{id}+{d}"), x + 162.0 + k as f32 * 46.0, y + 21.0, 42.0, 34.0, t, false, off) {
                out = Some(v + d);
            }
        }
        out.map(|v| (v * 10.0).round() / 10.0).filter(|n| *n != v)
    }

    /// The chosen point: when it is, how the camera gets there, and every channel's value.
    fn draw_point(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let (cam, k) = (self.edit.cam, self.edit.sel);
        let keys = self.edit.mv.keys.clone();
        let key = &keys[k];
        let prev = if k == 0 { 0.0 } else { keys[k - 1].t };
        self.ui.text(x, y, 110.0, 24.0, &format!("Điểm {}/{}", k + 1, keys.len()), 17.0, true, SEG, Al::L);
        if self.ui.button("dyn.prev", x, y + 26.0, 42.0, 30.0, "‹", false, k == 0) {
            self.edit.sel = k - 1;
        }
        if self.ui.button("dyn.next", x + 48.0, y + 26.0, 42.0, 30.0, "›", false, k + 1 == keys.len()) {
            self.edit.sel = k + 1;
        }
        let first = if k == 0 { "Bắt đầu sau (giây)" } else { "Đi từ điểm trước trong (giây)" };
        // Taking longer to get here moves everything after it along.
        if let Some(v) = self.number("dyn.gap", first, x + 118.0, y, key.t - prev, false) {
            let d = v.clamp(if k == 0 { 0.0 } else { 0.1 }, MAX_TIME) - (key.t - prev);
            if keys[keys.len() - 1].t + d <= MAX_TIME {
                self.before();
                for q in &mut self.edit.mv.keys[k..] {
                    q.t = ((q.t + d) * 10.0).round() / 10.0;
                }
            }
        }
        self.ui.text(x + 384.0, y, 160.0, 18.0, &format!("Mốc thời gian: {:.1}s", key.t), 12.5, false, SOFT, Al::L);
        for (i, (label, smooth)) in [("Êm", true), ("Đều", false)].into_iter().enumerate() {
            if self.ui.button(&format!("dyn.smooth{i}"), x + 384.0 + i as f32 * 66.0, y + 21.0, 62.0, 34.0, label, key.smooth == smooth, k == 0 && key.t == 0.0) && key.smooth != smooth {
                self.before();
                self.edit.mv.keys[k].smooth = smooth;
            }
        }
        let off = !self.st[cam].online;
        if self.ui.button("dyn.take", x + 536.0, y + 21.0, 124.0, 34.0, "Lấy từ camera", false, off) {
            let now = self.camera_now(cam);
            self.before();
            let any = key.v.iter().any(|v| v.is_some());
            for i in 0..CH {
                if key.v[i].is_some() || !any && i <= GAIN {
                    self.edit.mv.keys[k].v[i] = now[i];
                }
            }
        }
        if self.ui.button("dyn.goto", x + 666.0, y + 21.0, 150.0, 34.0, "Đưa camera tới đây", false, off) {
            let full: Vec<Option<i32>> = (0..CH).map(|i| (0..=k).rev().find_map(|j| keys[j].v[i])).collect();
            let mv = Move { name: String::new(), keys: vec![Key { t: 0.0, v: std::array::from_fn(|i| full[i]), smooth: true }] };
            let n = self.edit.n;
            self.run(cam, move |c| c.play_move(n, mv, true));
        }

        // what the lens can do in the time given
        let mut cy = y + 68.0;
        let before = |i: usize| (0..k).rev().find_map(|j| keys[j].v[i]);
        if let (Some(top), Some(a), Some(b)) = (self.cams[cam].moves.rates(&self.cams[cam].key()).top(), before(ZOOM), key.v[ZOOM]) {
            let need = (b - a).abs() as f64 / top * if key.smooth { 1.5 } else { 1.0 } + 0.2;
            if need > key.t - prev && a != b {
                cy += self.ui.para(x, cy - 4.0, w, &format!("Đoạn zoom này quá nhanh so với ống kính: cần ít nhất {:.1} giây.", need.ceil().min(need + 0.05)), 13.0, BAD);
            }
        }
        let rh = ((h - (cy - y) - 14.0) / CH as f32).min(46.0);
        for i in 0..CH {
            let c = &CHANNELS[i];
            let ry = cy + i as f32 * rh;
            let set = key.v[i];
            let shown = set.or_else(|| before(i)).or_else(|| self.camera_now(cam)[i]).unwrap_or(c.min);
            if self.ui.check(&format!("dyn.on{i}"), x, ry + (rh - 26.0) / 2.0, 26.0, "", set.is_some()) {
                self.before();
                self.edit.mv.keys[k].v[i] = if set.is_some() { None } else { Some(shown) };
            }
            let col = if set.is_some() { COLOURS[i] } else { COLOURS[i].mix(SHEET, 0.5) };
            self.ui.text(x + 32.0, ry, 64.0, rh, c.name, 12.5, true, col, Al::L);
            let mut to = None;
            if self.ui.button(&format!("dyn.less{i}"), x + 98.0, ry + (rh - 30.0) / 2.0, 34.0, 30.0, "−", false, false) {
                to = Some(shown - self.fine(i));
            }
            let sw = w - 98.0 - 34.0 - 34.0 - 130.0;
            let span = (c.max - c.min) as f32;
            if let Some(t) = self.ui.slider(&format!("dyn.v{i}"), x + 136.0, ry, sw, rh, (shown - c.min) as f32 / span, false, self.fine(i) as f32 / span) {
                to = Some(c.min + (t * span + 0.5) as i32).filter(|v| *v != shown);
            }
            if self.ui.button(&format!("dyn.more{i}"), x + 140.0 + sw, ry + (rh - 30.0) / 2.0, 34.0, 30.0, "+", false, false) {
                to = Some(shown + self.fine(i));
            }
            let t = self.channel_text(cam, i, to.unwrap_or(shown).clamp(c.min, c.max));
            let t = if set.is_some() || to.is_some() { t } else { format!("giữ {t}") };
            self.ui.text(x + 182.0 + sw, ry, 78.0, rh, &t, 14.0, set.is_some(), if set.is_some() { INK } else { SOFT }, Al::L);
            if let Some(v) = to {
                self.before();
                self.set_value(k, i, v.clamp(c.min, c.max));
            }
        }
    }

    fn fine(&self, i: usize) -> i32 {
        [ (ZOOM_MAX - ZOOM_MIN) / 100, (FOCUS_MAX - ZOOM_MIN) / 200, 10, 1, 2, 2, 2][i]
    }
}
