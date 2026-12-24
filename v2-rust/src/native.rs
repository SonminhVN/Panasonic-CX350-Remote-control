//! The app's window: it draws the panels itself and works on the cameras directly.
use crate::app::App;
use crate::camera::{CamState, Camera};
use crate::copy::CopyState;
use crate::discover::Found;
use crate::gfx::*;
use crate::lens::*;
use crate::params::*;
use crate::ui::*;
use crate::util::*;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const STRIP_W: f32 = 324.0;

/// What background work has to tell the window.
pub enum Msg {
    Wake,
    Trouble(u32, usize, String), // generation of the cameras, camera, text
    Let(String, Arc<Feeder>),    // a moving control may show the camera's own answer again
    Changed(Result<(), String>), // the setup dialog's change of cameras
    Setup(Box<crate::config::Config>),
    Found(Vec<Found>),
    View(u32, usize, u32, Option<Pic>), // a preview picture for a panel
    Shot(u32, Option<Pic>),             // and for the dynamic preset editor
    Sent(String),
    Column(usize, String, Box<crate::native_scope::Column>),
    Sources(crate::scope::NdiState, bool),
}

/// Sends a moving control's newest position, one request at a time.
#[derive(Default)]
pub struct Feeder(Mutex<(Option<i32>, bool)>); // next value; busy

#[derive(Default)]
pub struct Strip {
    pub menu: &'static str,
    pub page: usize,
    pub iris: bool, // locks
    pub mped: bool,
    pub paint: bool,
    pub asleep: bool, // PANEL ACTIVE switched off
    pub view: u32,    // 0: off, else which run of the preview
    pub live: Option<Live>,
    pub open: bool,   // the drawer with zoom, focus and presets
    pub arm: &'static str, // the next preset key stores, clears or edits
    pub pic: Option<Pic>,
    pub trouble: String,
    pub until: Option<Instant>,
    pub h: f32,
}

type Yes = Box<dyn FnOnce(&mut Native)>;
pub struct Question {
    pub text: String,
    pub yes: Yes,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Dlg {
    None,
    Setup,
    Copy,
    Full,
    Dyn,
    Match,
}

pub struct Native {
    pub app: Arc<App>,
    pub ui: Ui,
    pub dpi: f32,
    pub tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub cams: Vec<Arc<Camera>>,
    pub turn_no: u32, // counts the changes of cameras
    pub st: Vec<Arc<CamState>>,
    pub strips: Vec<Strip>,
    pub demo: bool,
    lan: Vec<String>,
    pub held: HashMap<String, i32>, // values being turned, shown instead of what the camera last said
    feeds: HashMap<String, Arc<Feeder>>,
    pub dirty: bool,
    big: bool,
    pub sx: f32, // scroll of the rack
    sy: f32,
    split: f32, // width the user has given the rack beside the scope; 0 for automatic
    pub dlg: Dlg,
    pub ask: Option<Question>,
    pub full: crate::native_dialogs::Full,
    pub setup: crate::native_dialogs::Setup,
    pub scope: crate::native_scope::Scope,
    pub copying: crate::native_dialogs::Copying,
    pub edit: crate::native_dyn::Edit,
    pub matching: crate::native_dialogs::Matching,
    pub copy: CopyState,
    pub driving: Option<(usize, &'static str, i32, Instant)>,
    pub quit: Option<Box<dyn Fn()>>,
    pub copy_to: Option<Box<dyn Fn(&str)>>,
    greeted: bool,
    pub hover_knob: bool, // the pointer is over the knob that has the keyboard, which then takes the wheel
    views: u32,
}

pub fn hk(cam: usize, id: &str) -> String {
    format!("{cam}/{id}")
}
pub fn minus(v: i32) -> String {
    v.to_string().replace('-', "−")
}

struct Menu {
    id: &'static str,
    key: &'static str,
    title: &'static str,
    groups: &'static [&'static str],
}
const MENUS: &[Menu] = &[
    Menu { id: "lens", key: "LENS", title: "LENS / EXPOSURE", groups: &["lens", "exposure"] },
    Menu { id: "chroma", key: "MATRIX", title: "MATRIX", groups: &["chroma"] },
    Menu { id: "cc", key: "COLOR", title: "COLOR CORRECTION", groups: &["cc"] },
    Menu { id: "detail", key: "DETAIL", title: "DETAIL", groups: &["detail"] },
    Menu { id: "gamma", key: "GAMMA", title: "GAMMA", groups: &["gamma"] },
    Menu { id: "knee", key: "KNEE", title: "KNEE / CLIP", groups: &["knee"] },
    Menu { id: "wb", key: "W.BAL", title: "WHITE BALANCE", groups: &["wb", "level"] },
];
const HOME_KNOBS: &[&str] = &["gamma", "black_gamma", "knee_point", "clip_level"];
const ND: &[&str] = &["CLEAR", "1/4", "1/16", "1/64"];
const WB: &[&str] = &["ATW", "A", "B", "VAR", "3200K", "5600K"];
pub fn pick(list: &[&str], v: Option<i32>) -> String {
    v.and_then(|v| list.get(v as usize)).unwrap_or(&"–").to_string()
}

impl Native {
    pub fn new(app: Arc<App>) -> Native {
        let (tx, rx) = channel();
        Native {
            app, ui: Ui::new(), dpi: 1.0, tx, rx, cams: vec![], turn_no: 0, st: vec![], strips: vec![], demo: false, lan: vec![], held: HashMap::new(),
            feeds: HashMap::new(), dirty: true, big: false, sx: 0.0, sy: 0.0, split: 0.0, dlg: Dlg::None, ask: None, full: Default::default(),
            setup: Default::default(), scope: Default::default(), copying: Default::default(), edit: Default::default(), matching: Default::default(), copy: CopyState::default(),
            driving: None, quit: None, copy_to: None, greeted: false, hover_knob: false, views: 0,
        }
    }

    /// Runs a command in the background; a failure is shown on the panel it belongs to.
    pub fn run(&self, cam: usize, f: impl FnOnce(&Arc<Camera>) -> Res<()> + Send + 'static) {
        let Some(c) = self.cams.get(cam).cloned() else { return };
        let (tx, n) = (self.tx.clone(), self.turn_no);
        spawn(move || {
            let _ = tx.send(match f(&c) {
                Err(e) if e != Fail::Stopped => Msg::Trouble(n, cam, e.to_string()),
                _ => Msg::Wake,
            });
        });
    }
    pub fn set(&self, cam: usize, id: &str, v: i32) {
        let id = id.to_string();
        self.run(cam, move |c| c.set(&id, v));
    }

    /// Sends a moving control's newest position, one request at a time. The camera stores settings in memory with
    /// limited write cycles, so an unchanged value is never repeated.
    pub fn turn(&mut self, cam: usize, id: &str, v: i32) {
        let k = hk(cam, id);
        if self.held.insert(k.clone(), v) == Some(v) {
            return;
        }
        let f = self.feeds.entry(k.clone()).or_default().clone();
        {
            let mut g = f.0.get();
            g.0 = Some(v);
            if std::mem::replace(&mut g.1, true) {
                return;
            }
        }
        let (c, id, tx, n) = (self.cams[cam].clone(), id.to_string(), self.tx.clone(), self.turn_no);
        spawn(move || {
            let mut sent = None;
            loop {
                let next = {
                    let mut g = f.0.get();
                    g.1 = g.0.is_some();
                    g.0.take()
                };
                let Some(v) = next else { break };
                if sent != Some(v) {
                    if let Err(e) = c.set(&id, v) && e != Fail::Stopped {
                        let _ = tx.send(Msg::Trouble(n, cam, e.to_string()));
                    }
                    sent = Some(v);
                    std::thread::sleep(ms(100));
                }
            }
            std::thread::sleep(ms(400));
            let _ = tx.send(Msg::Let(k, f));
        });
    }

    /// A setting as shown: the position of a moving control first, then the camera's own answer.
    pub fn val(&self, cam: usize, id: &str) -> Option<i32> {
        self.held.get(&hk(cam, id)).copied().or_else(|| self.st[cam].online.then(|| self.st[cam].v.get(id).copied()).flatten())
    }
    pub fn is(&self, cam: usize, id: &str, want: i32) -> bool {
        self.val(cam, id) == Some(want)
    }
    pub fn lacks(&self, cam: usize, id: &str) -> bool {
        self.st.get(cam).is_some_and(|s| s.no.iter().any(|n| n == id) || s.ndi && ["rec", "record", "rtmp", "srt"].contains(&id))
    }
    pub fn read_only(&self, cam: usize, id: &str) -> bool {
        self.st[cam].ro.iter().any(|n| n == id)
    }
    fn hide(&self, cam: usize, id: &str) -> bool {
        self.lacks(cam, id) || self.read_only(cam, id)
    }

    fn hear(&mut self) -> bool {
        let mut any = false;
        while let Ok(m) = self.rx.try_recv() {
            any = true;
            match m {
                Msg::Wake => {}
                Msg::Trouble(n, cam, t) if n == self.turn_no => self.complain(cam, t),
                Msg::Let(k, f) => {
                    let g = f.0.get();
                    if !g.1 && g.0.is_none() && self.feeds.get(&k).is_some_and(|x| Arc::ptr_eq(x, &f)) {
                        self.held.remove(&k);
                        self.feeds.remove(&k);
                    }
                }
                Msg::Changed(r) => {
                    self.setup.busy = false;
                    match r {
                        Ok(()) => self.dlg = Dlg::None,
                        Err(e) => self.setup.err = e,
                    }
                }
                Msg::Setup(c) => {
                    self.setup = crate::native_dialogs::Setup::from(*c);
                    self.dlg = Dlg::Setup;
                    self.ui.focus.clear();
                }
                Msg::Found(f) => self.setup.found(f),
                Msg::View(n, cam, run, p) if n == self.turn_no && self.strips[cam].view == run => match p {
                    Some(p) => self.strips[cam].pic = Some(p),
                    None => {
                        self.strips[cam].unview();
                        self.complain(cam, "Camera không gửi hình xem trước. Chức năng này cần firmware 7.00 trở lên.".into());
                    }
                },
                Msg::Shot(run, p) if run == self.edit.run => self.edit.pic = p,
                Msg::Sent(kind) => self.full.said = kind,
                Msg::Column(i, src, c) => self.scope.take(i, src, *c),
                Msg::Sources(ndi, tri) => (self.scope.ndi, self.scope.tri) = (ndi, tri),
                _ => {}
            }
        }
        any
    }
    pub fn complain(&mut self, cam: usize, t: String) {
        if let Some(s) = self.strips.get_mut(cam) {
            (s.trouble, s.until) = (t, Some(Instant::now() + ms(7000)));
        }
    }

    /// Takes the cameras' state; it reports whether anything on the panels changed.
    fn refresh(&mut self) -> bool {
        let (cams, demo, lan) = (self.app.cams(), self.app.demo(), self.app.lan());
        let mut changed = demo != self.demo || lan != self.lan;
        (self.demo, self.lan) = (demo, lan);
        if cams.len() != self.cams.len() || cams.iter().zip(&self.cams).any(|(a, b)| !Arc::ptr_eq(a, b)) {
            self.strips = cams.iter().map(|_| Strip { h: 1040.0, ..Default::default() }).collect();
            self.cams = cams;
            self.turn_no += 1;
            self.held.clear();
            self.feeds.clear();
            self.driving = None;
            (self.sx, self.sy) = (0.0, 0.0);
            if matches!(self.dlg, Dlg::Full | Dlg::Copy | Dlg::Dyn | Dlg::Match) {
                self.dlg = Dlg::None;
            }
            self.scope.cams_changed(self.cams.len());
            self.st = self.cams.iter().map(|c| Arc::new(c.snapshot(&[]))).collect();
            changed = true;
        }
        for i in 0..self.cams.len() {
            let mut ids = vec![];
            if !self.strips[i].menu.is_empty() && self.strips[i].view == 0 {
                ids = self.menu_page(i);
            }
            if self.strips[i].open {
                ids.extend(["zoom_pos", "focus_pos", "af"].map(String::from));
            }
            if self.dlg == Dlg::Full && self.full.cam == i {
                ids.extend(self.full.ids());
            }
            if self.dlg == Dlg::Dyn && self.edit.cam == i {
                ids.extend(crate::dynamic::CHANNELS.iter().map(|c| c.id.to_string()));
            }
            let s = self.cams[i].snapshot(&ids);
            if s != *self.st[i] {
                self.st[i] = Arc::new(s);
                changed = true;
            }
        }
        let p = self.app.copier.state();
        if p != self.copy {
            self.copy = p;
            changed = true;
        }
        for s in &mut self.strips {
            if s.until.is_some_and(|t| t < Instant::now()) {
                (s.trouble, s.until) = (String::new(), None);
                changed = true;
            }
        }
        changed
    }

    /// Called about thirty times a second. True if a new picture was drawn.
    pub fn tick(&mut self, w: usize, h: usize, input: bool) -> bool {
        self.dirty |= self.hear();
        let old = self.ui.now.elapsed();
        if old > ms(90) || input || !self.greeted {
            self.dirty |= self.refresh();
        }
        if !self.greeted {
            self.greeted = true;
            if self.cams.is_empty() {
                self.open_setup();
            }
        }
        let typing = matches!(self.dlg, Dlg::Setup | Dlg::Dyn) && old > ms(250);
        let dragging = self.ui.down && !self.ui.active.is_empty() && old > ms(100); // a held zoom button repeats
        if (self.ui.c.p.w, self.ui.c.p.h) != (w.max(1), h.max(1)) {
            self.ui.c.resize(w, h);
            self.dirty = true;
        }
        if !input && !self.dirty && !typing && !dragging {
            return false;
        }
        self.dirty = false;
        self.frame();
        true
    }

    fn frame(&mut self) {
        let u = &mut self.ui;
        u.now = Instant::now();
        u.places.clear();
        u.order.clear();
        (u.ox, u.oy, u.z) = (0.0, 0.0, self.dpi);
        u.c.clip = u.c.bounds();
        let (w, h) = (u.c.p.w as f32 / u.z, u.c.p.h as f32 / u.z);
        u.bx(0.0, 0.0, w, h, 0.0, DESK);
        let pop = u.pop.is_some();
        u.blocked = self.dlg != Dlg::None || self.ask.is_some() || pop;
        let events = (u.pressed, u.released, u.wheel);
        self.draw_rack(w, h);
        self.draw_top(w);
        let dlg = self.dlg;
        if dlg != Dlg::None {
            let u = &mut self.ui;
            (u.pressed, u.released, u.wheel) = events;
            u.bx(0.0, 0.0, w, h, 0.0, BLACK.fade(0.7));
            u.blocked = self.ask.is_some() || pop;
            match dlg {
                Dlg::Setup => self.draw_setup(w, h),
                Dlg::Copy => self.draw_copy(w, h),
                Dlg::Dyn => self.draw_dyn(w, h),
                Dlg::Match => self.draw_match(w, h),
                _ => self.draw_full(w, h),
            }
        }
        if let Some(q) = self.ask.take() {
            let u = &mut self.ui;
            (u.pressed, u.released, u.wheel) = events;
            u.bx(0.0, 0.0, w, h, 0.0, BLACK.fade(0.6));
            u.blocked = false;
            self.draw_question(w, h, q);
        }
        let u = &mut self.ui;
        if u.pop.is_some() {
            (u.pressed, u.released, u.wheel) = events;
            u.draw_popup();
            self.dirty |= u.pop.is_none();
        }
        u.tab();
        if u.released {
            u.active.clear();
        }
        (u.pressed, u.released, u.dbl, u.wheel) = (false, false, false, 0.0);
        u.keys.clear();
        u.chars.clear();
    }

    fn draw_top(&mut self, w: f32) {
        self.ui.bx(0.0, 0.0, w, 48.0, 0.0, BODY);
        self.ui.text(20.0, 0.0, 200.0, 48.0, "CX350 RCP", 17.0, true, INK, Al::L);
        let mut x = w - 16.0;
        let mut put = |n: &mut Native, id: &str, label: &str, on: bool| {
            let bw = n.ui.button_w(label);
            x -= bw + 8.0;
            (n.ui.button(id, x + 8.0, 7.0, bw, 33.0, label, on, false), x)
        };
        if put(self, "top.quit", "Tắt ứng dụng", false).0 {
            self.question("Tắt ứng dụng? Các máy khác đang mở trang này cũng mất điều khiển. Thông số trên camera giữ nguyên.", |n| {
                if let Some(q) = &n.quit {
                    q();
                }
            });
        }
        if put(self, "top.setup", "Thiết lập camera", false).0 {
            self.open_setup();
        }
        if self.demo && put(self, "top.demo", "Thoát chạy thử", false).0 {
            let (a, tx) = (self.app.clone(), self.tx.clone());
            spawn(move || {
                let _ = a.try_out(0);
                let _ = tx.send(Msg::Wake);
            });
        }
        if !self.cams.is_empty() {
            if put(self, "top.big", "Phóng to", self.big).0 {
                self.big = !self.big;
                (self.sx, self.sy, self.split) = (0.0, 0.0, 0.0);
            }
            if put(self, "top.scope", "Scope", self.scope.on()).0 {
                self.toggle_scope();
            }
        }
        if !self.lan.is_empty() {
            let t = format!("Từ máy khác: {}", self.lan.join(" hoặc "));
            self.ui.text(130.0, 0.0, x - 140.0, 48.0, &t, 13.0, false, SOFT, Al::L);
        }
    }

    /// Asks first when the camera is on air, as the picture is going to change.
    pub fn on_air(&mut self, cam: usize, what: &str, f: impl FnOnce(&mut Native) + 'static) {
        if self.is(cam, "tally_r", 1) {
            self.question(format!("{} đang lên hình. {what} sẽ làm hình thay đổi ngay trên sóng. Tiếp tục?", self.st[cam].name), f);
        } else {
            f(self);
        }
    }
    pub fn question(&mut self, text: impl Into<String>, yes: impl FnOnce(&mut Native) + 'static) {
        self.ask = Some(Question { text: text.into(), yes: Box::new(yes) });
    }
    fn draw_question(&mut self, sw: f32, sh: f32, q: Question) {
        let u = &mut self.ui;
        let w = 440.0;
        let h = u.wrap(&q.text, w - 48.0, 15.0).len() as f32 * 21.0 + 104.0;
        let (x, y) = ((sw - w) / 2.0, (sh - h) / 2.0);
        u.bx(x, y, w, h, 8.0, SHEET);
        u.para(x + 24.0, y + 22.0, w - 48.0, &q.text, 15.0, INK);
        let yes = u.button("ask.yes", x + 24.0, y + h - 54.0, 120.0, 34.0, "Đồng ý", true, false) || u.key(ENTER);
        let no = u.button("ask.no", x + 154.0, y + h - 54.0, 100.0, 34.0, "Hủy", false, false) || u.key(ESC);
        if yes || no {
            self.dirty = true;
            if yes {
                (q.yes)(self);
            }
        } else {
            self.ask = Some(q);
        }
    }

    /// Lays the strips side by side, scaled so that a whole one fits the window.
    fn draw_rack(&mut self, w: f32, h: f32) {
        if self.cams.is_empty() {
            return;
        }
        let tallest = self.strips.iter().fold(0.0f32, |a, s| a.max(s.h));
        let room = h - 48.0;
        let z = (room - 26.0) / tallest;
        let z = if self.big { z.max(1.15) } else { z.clamp(0.62, 1.35) };
        let need = self.cams.len() as f32 * (STRIP_W + 12.0) * z + 16.0;
        let mut view = w;
        if self.scope.on() {
            // The panels come first; the scope takes what is left, and never less than it needs to be readable.
            let (least, most) = (STRIP_W * z + 24.0, w - 380.0);
            view = need.min(most.max(least));
            if self.split > 0.0 {
                view = self.split.min(need).min(most).max(least);
            }
            self.divider(view, room);
        }
        let old = self.ui.clip_to(0.0, 48.0, view, room);
        let deep = tallest * z + 22.0;
        if self.ui.inside(0.0, 48.0, view, room) && self.ui.wheel != 0.0 && !self.hover_knob {
            if deep > room && !self.ui.shift { self.sy -= self.ui.wheel * 60.0 } else { self.sx -= self.ui.wheel * 80.0 }
        }
        self.sx = self.sx.min(need - view).max(0.0);
        self.sy = self.sy.min(deep - room).max(0.0);
        self.hover_knob = false;
        for i in 0..self.cams.len() {
            let x = 12.0 + i as f32 * (STRIP_W + 12.0) * z - self.sx;
            if x > view || x + STRIP_W * z < 0.0 {
                continue;
            }
            let u = &mut self.ui;
            let was = (u.ox, u.oy, u.z);
            (u.ox, u.oy, u.z) = (u.x(x), u.y(59.0 - self.sy), u.z * z);
            self.draw_strip(i);
            (self.ui.ox, self.ui.oy, self.ui.z) = was;
        }
        let u = &mut self.ui;
        if need > view {
            // more to the side: a bar to drag
            if let Some((dx, _)) = u.drag("rack.bar", 0.0, h - 14.0, view, 14.0, false, self.sx) {
                self.sx = (u.grab_v + dx * need / view).clamp(0.0, need - view);
            }
            u.bx(0.0, h - 10.0, view, 8.0, 4.0, rgb(0x232528));
            u.bx(view * self.sx / need, h - 10.0, view * view / need, 8.0, 4.0, rgb(0x8b8f94));
        }
        if deep > room {
            u.bx(view - 6.0, 48.0 + room * self.sy / deep, 4.0, room * room / deep, 2.0, EDGE);
        }
        u.c.clip = old;
        if self.scope.on() {
            self.draw_scope(view + 6.0, 48.0, w - view - 6.0, room);
        }
    }

    /// The bar between the panels and the scope: drag it, or double-click it for the automatic place.
    fn divider(&mut self, x: f32, room: f32) {
        let u = &mut self.ui;
        let d = u.drag("divider", x - 3.0, 48.0, 12.0, room, false, x);
        let over = u.inside(x - 3.0, 48.0, 12.0, room);
        if let Some((dx, _)) = d && dx != 0.0 {
            self.split = u.grab_v + dx;
        }
        if over && u.dbl {
            self.split = 0.0;
        }
        u.bx(x + 2.0, 56.0, 3.0, room - 16.0, 1.5, if over || d.is_some() { ORANGE } else { EDGE });
    }

    pub fn menu_ids(&self, cam: usize, menu: &str) -> Vec<String> {
        let Some(m) = MENUS.iter().find(|m| m.id == menu) else { return vec![] };
        let fits = |p: &&Param| m.groups.contains(&p.group) && !p.read && !["wb", "iris", "iris_auto"].contains(&p.id.as_str()) && !self.lacks(cam, &p.id);
        PARAMS.iter().filter(fits).map(|p| p.id.clone()).collect()
    }
    fn menu_page(&mut self, cam: usize) -> Vec<String> {
        let menu = self.strips[cam].menu;
        if menu.is_empty() {
            return HOME_KNOBS.iter().filter(|id| !self.lacks(cam, id)).map(|s| s.to_string()).collect();
        }
        let ids = self.menu_ids(cam, menu);
        if self.strips[cam].page * 4 >= ids.len() {
            self.strips[cam].page = 0;
        }
        ids.into_iter().skip(self.strips[cam].page * 4).take(4).collect()
    }

    /// A rotary control for one setting: drag up or down, arrow keys, or the wheel once it has been clicked.
    #[allow(clippy::too_many_arguments)]
    fn knob(&mut self, cam: usize, place: &str, id: &str, cx: f32, cy: f32, r: f32, off: bool, ring: C) {
        let p = param(id).unwrap();
        let name = hk(cam, place);
        let v = self.val(cam, id);
        let known = p.known(v);
        let off = off || v.is_none();
        let cur = if !known || p.off && v == Some(0) { p.zero } else { v.unwrap() };
        let (x, y, d) = (cx - r, cy - r, 2.0 * r);
        if self.ui.drag(&name, x, y, d, d, off, cur as f32).is_some() {
            let u = &self.ui;
            let steps = (p.max - p.min) as f32 / p.step as f32;
            let px = (220.0 / steps).clamp(1.0, 22.0) * if u.shift { 4.0 } else { 1.0 };
            let (dx, dy) = ((u.mx - u.grab.0) / self.dpi, (u.my - u.grab.1) / self.dpi);
            let to = p.snap(u.grab_v as f64 + ((dx - dy) / px) as f64 * p.step as f64);
            if to != cur && (dx != 0.0 || dy != 0.0) {
                self.turn(cam, id, to);
            }
        }
        let hover = self.ui.inside(x, y, d, d);
        self.hover_knob |= hover && self.ui.focus == name;
        if hover && self.ui.dbl && !off && p.min < p.zero {
            self.turn(cam, id, p.zero);
        } else {
            let n = self.ui.steps(&name, off, hover);
            if n != 0 {
                self.turn(cam, id, p.snap((cur + n * p.step) as f64));
            }
        }
        let v = self.val(cam, id).unwrap_or(0);
        let u = &mut self.ui;
        u.draw_knob(cx, cy, r, (v - p.min) as f32 / (p.max - p.min) as f32, known, off, ring);
        if u.focus == name && !u.blocked && !off {
            let (x, y, z) = (u.x(cx), u.y(cy), u.z);
            u.c.ring(x, y, (r + 2.5) * z, (1.4 * z).max(1.0), WHITE.fade(0.75));
        }
    }

    /// A display with its own name in the corner.
    fn readout(&mut self, x: f32, y: f32, w: f32, h: f32, name: &str, value: &str) {
        let u = &mut self.ui;
        u.bx(x - 1.0, y - 1.0, w + 2.0, h + 2.0, 4.0, rgb(0x3b3d40));
        u.bx(x, y, w, h, 3.0, WELL);
        u.text(x + 3.0, y + 2.0, w - 6.0, 12.0, name, 9.5, true, SOFT, Al::C);
        u.text(x + 4.0, y + 12.0, w - 8.0, h - 13.0, value, 17.0, true, SEG, Al::C);
    }
    /// − display +. It returns the direction pressed.
    #[allow(clippy::too_many_arguments)]
    fn stepper(&mut self, id: &str, x: f32, y: f32, w: f32, name: &str, value: &str, off: bool) -> i32 {
        let a = self.ui.cap(&format!("{id}.-"), x, y, 30.0, 42.0, "−", 18.0, false, off, ORANGE);
        self.readout(x + 34.0, y, w - 68.0, 42.0, name, value);
        let b = self.ui.cap(&format!("{id}.+"), x + w - 30.0, y, 30.0, 42.0, "+", 18.0, false, off, ORANGE);
        b as i32 - a as i32
    }
    pub fn gain_text(&self, cam: usize) -> String {
        if self.is(cam, "agc", 1) { "AGC".into() } else { self.val(cam, "gain").map_or("–".into(), |g| minus(g) + " dB") }
    }
    fn kelvin_text(&self, cam: usize) -> String {
        match self.val(cam, "kelvin") {
            Some(v) if v > 0 => format!("{v} K"),
            Some(_) => "AUTO".into(),
            None => "–".into(),
        }
    }

    /// The F-number for an iris position, also while it is being moved.
    pub fn f_number(&self, cam: usize, iris: Option<i32>) -> String {
        let c = &self.st[cam];
        let Some(v) = iris else { return "–".into() };
        if !self.held.contains_key(&hk(cam, "iris")) {
            if !c.p2.f.is_empty() {
                return c.p2.f.clone();
            }
            if !c.aperture.text.is_empty() {
                return c.aperture.text.clone();
            }
        }
        self.f_at(cam, v)
    }
    pub fn f_at(&self, cam: usize, v: i32) -> String {
        let a = &self.st[cam].aperture;
        if a.table.len() != 17 || v <= 0 {
            return "CLOSE".into();
        }
        let i = (v / 64).min(15) as usize;
        let lo = if i == 0 { 2f64.powf(IRIS_CLOSED / 2000.0) } else { a.table[i].max(1.0) }; // the table has 0 for closed
        f_text(lo * (a.table[i + 1].max(1.0) / lo).powf((v - i as i32 * 64) as f64 / 64.0), a.taken >= 2)
    }

    fn draw_strip(&mut self, cam: usize) {
        let c = self.st[cam].clone();
        let (on, p2) = (c.online, c.p2.link == "ok");
        let (asleep, sh) = (self.strips[cam].asleep, self.strips[cam].h);
        let idle = !on || asleep;
        let paint = idle || self.strips[cam].paint;
        let k = |id: &str| hk(cam, id);
        let w = STRIP_W;
        // the place of key i in a row of n keys
        let cell = |i: usize, n: usize, x: f32, w: f32| {
            let kw = (w - 4.0 * (n - 1) as f32) / n as f32;
            (x + (i % n) as f32 * (kw + 4.0), kw)
        };
        let u = &mut self.ui;
        u.bx(-1.0, -1.0, w + 2.0, sh + 2.0, 6.0, rgb(0x3a3c3f));
        u.bx(0.0, 0.0, w, sh, 5.0, BODY);
        u.bx(w / 2.0 - 11.0, 4.0, 22.0, 7.0, 3.5, DESK);
        let mut y = 14.0;

        // name and lamps
        let mut x = w - 12.0;
        for (text, id, col) in [("PVW", "tally_g", GREEN), ("ON AIR", "tally_r", RED), ("REC", "rec", RED)] {
            if self.lacks(cam, id) {
                continue;
            }
            let lit = self.is(cam, id, 1);
            let u = &mut self.ui;
            let tw = u.width(text, 11.0, true) + 14.0;
            x -= tw;
            u.bx(x, y + 4.0, tw, 19.0, 3.0, if lit { col } else { rgb(0x2b2d30) });
            u.text(x, y + 4.0, tw, 19.0, text, 11.0, true, if lit { WHITE } else { rgb(0x777b80) }, Al::C);
            x -= 6.0;
        }
        self.ui.text(12.0, y, x - 16.0, 27.0, &c.name, 16.0, true, INK, Al::L);
        y += 31.0;

        // function keys
        let menu = self.strips[cam].menu;
        let mut keys: Vec<(String, &str, bool, bool, C)> = vec![]; // id, label, on, off, lamp
        for (id, label, off, lamp) in [("bars", "BARS", idle, ORANGE), ("tally_r", "TALLY R", !on, RED), ("tally_g", "TALLY G", !on, GREEN), ("af", "AF", idle, GREEN)] {
            if !self.hide(cam, id) {
                keys.push((id.into(), label, self.is(cam, id, 1), off, lamp));
            }
        }
        keys.push(("full".into(), "SET UP", false, false, ORANGE));
        for (id, label) in [("awb", "WHITE"), ("abb", "BLACK")] {
            if !self.hide(cam, id) {
                keys.push((id.into(), label, false, paint, ORANGE));
            }
        }
        for m in MENUS {
            if !self.menu_ids(cam, m.id).is_empty() {
                keys.push((format!("menu.{}", m.id), m.key, menu == m.id, false, GREEN));
            }
        }
        if !self.lacks(cam, "preview") {
            keys.push(("view".into(), "PREVIEW", self.strips[cam].view != 0, false, GREEN));
        }
        let h = keys.len().div_ceil(5) as f32 * 32.0 + 9.0;
        self.ui.shade(0.0, y, w, h, 0.0, METAL1, METAL2);
        for (i, (id, label, lit, off, lamp)) in keys.iter().enumerate() {
            let (kx, kw) = cell(i, 5, 10.0, w - 20.0);
            if !self.ui.cap(&k(id), kx, y + 7.0 + (i / 5) as f32 * 32.0, kw, 27.0, label, 11.0, *lit, *off, *lamp) {
                continue;
            }
            match id.as_str() {
                "full" => self.open_full(cam, "lens"),
                "awb" => self.set(cam, "awb", 0),
                "abb" => self.ask_abb(cam),
                "view" => self.preview(cam),
                m if m.starts_with("menu.") => {
                    let s = &mut self.strips[cam];
                    (s.menu, s.page) = (MENUS.iter().find(|x| x.id == &m[5..]).unwrap().id, 0);
                    s.unview();
                }
                id => self.set(cam, id, !*lit as i32),
            }
        }
        y += h;

        // correcting by the picture
        self.ui.shade(0.0, y, w, 35.0, 0.0, METAL2, METAL2);
        let busy = c.auto.running;
        let blind = idle || self.lacks(cam, "preview") && !c.ndi;
        for (i, (id, label, lit, off, lamp)) in [("auto", "AUTO", busy, blind || busy, GREEN), ("match", "AUTO MATCH", false, blind || busy || self.cams.len() < 2, GREEN), if busy { ("auto.stop", "STOP", true, false, RED) } else { ("auto.undo", "UNDO", false, idle || !c.auto.undo, ORANGE) }].into_iter().enumerate() {
            let (kx, kw) = cell(i, 3, 10.0, w - 20.0);
            if self.ui.cap(&k(id), kx, y + 1.0, kw, 27.0, label, 11.0, lit, off, lamp) {
                match id {
                    "auto" => {
                        let s = self.app.scopes.clone();
                        self.on_air(cam, "Chạy AUTO", move |n| n.run(cam, move |c| c.auto(s)));
                    }
                    "match" => self.open_match(cam),
                    "auto.stop" => self.set(cam, "lens_stop", 0),
                    _ => self.on_air(cam, "Hoàn tác", move |n| n.set(cam, "auto_undo", 0)),
                }
            }
        }
        y += 35.0;

        // screen and its four knobs
        let ids = self.menu_page(cam);
        self.draw_lcd(cam, 10.0, y + 8.0, w - 20.0, 156.0, &ids);
        y += 172.0;
        for (i, id) in ids.iter().enumerate() {
            if !self.hide(cam, id) {
                let cw = (w - 28.0) / 4.0;
                self.knob(cam, &format!("lcd{i}"), id, 14.0 + cw * (i as f32 + 0.5), y + 23.0, 22.0, paint, PLATE);
            }
        }
        y += 51.0;
        let (menu, page) = (self.strips[cam].menu, self.strips[cam].page);
        let pages = if menu.is_empty() { 1 } else { self.menu_ids(cam, menu).len().div_ceil(4) };
        for (i, (id, label, off)) in [("exit", "EXIT", false), ("page-", "PAGE −", page == 0), ("page+", "PAGE +", page + 1 >= pages)].into_iter().enumerate() {
            let (kx, kw) = cell(i, 3, 10.0, w - 20.0);
            if self.ui.cap(&k(id), kx, y, kw, 27.0, label, 11.0, false, off, ORANGE) {
                let s = &mut self.strips[cam];
                match i {
                    0 => {
                        (s.menu, s.page) = ("", 0);
                        s.unview();
                    }
                    1 => s.page -= 1,
                    _ => s.page += 1,
                }
            }
        }
        y += 35.0;

        // scene files
        if !self.hide(cam, "scene") {
            self.ui.shade(0.0, y, w, 41.0, 0.0, METAL1, METAL2);
            self.ui.text(10.0, y + 7.0, 42.0, 27.0, "SCENE", 10.5, true, INK, Al::L);
            for i in 0..6 {
                let (kx, kw) = cell(i, 6, 54.0, w - 64.0);
                let lit = self.is(cam, "scene", i as i32);
                if self.ui.cap(&k(&format!("scene{i}")), kx, y + 7.0, kw, 27.0, &(i + 1).to_string(), 11.0, lit, paint, ORANGE) {
                    self.set(cam, "scene", i as i32);
                }
            }
            y += 41.0;
        }

        // paint knobs
        self.ui.shade(0.0, y, w, 150.0, 0.0, METAL1, METAL2);
        self.ui.bx(247.0, y + 8.0, 1.0, 134.0, 0.0, WHITE.fade(0.4));
        let pots = [("GAIN", ["r_gain", "", "b_gain", "m_detail"], ["R", "", "B", "DTL"]), ("BLACK", ["r_ped", "g_ped", "b_ped", "chroma"], ["R", "G", "B", "CHR"])];
        for (row, (name, ids, labels)) in pots.into_iter().enumerate() {
            let ry = y + 6.0 + row as f32 * 70.0;
            self.ui.text(10.0, ry, 40.0, 48.0, name, 10.5, true, INK, Al::L);
            for (i, id) in ids.into_iter().enumerate() {
                let cx = [80.0, 146.0, 212.0, 285.0][i];
                if id.is_empty() {
                    if self.ui.cap(&k("zero"), cx - 17.0, ry + 11.0, 34.0, 27.0, "0", 11.0, false, paint, ORANGE) {
                        self.run(cam, |c| c.set("r_gain", 0x800).and_then(|_| c.set("b_gain", 0x800)));
                    }
                } else if !self.hide(cam, id) {
                    self.knob(cam, id, id, cx, ry + 24.0, 22.0, paint, [RED, GREEN, BLUE, PLATE][i]);
                    self.pot_value(cam, id, labels[i], cx, ry + 49.0);
                }
            }
        }
        y += 150.0;

        // gain
        let mut gx = 10.0;
        if !self.lacks(cam, "nd") {
            let nd = pick(ND, self.val(cam, "nd"));
            self.readout(10.0, y + 8.0, 78.0, 42.0, "ND", &nd);
            gx = 96.0;
        }
        let gain = self.gain_text(cam);
        let d = self.stepper(&k("gain"), gx, y + 8.0, w - 10.0 - gx, "M.GAIN", &gain, idle);
        if d != 0 {
            self.set(cam, "gain_step", d);
        }
        y += 57.0;
        let agc = self.is(cam, "agc", 1);
        for (i, db) in [-3, 0, 6, 12, 18].into_iter().enumerate() {
            let (kx, kw) = cell(i, 6, 10.0, w - 20.0);
            let lit = !agc && self.is(cam, "gain", db);
            if self.ui.cap(&k(&format!("gain{db}")), kx, y, kw, 27.0, &(minus(db) + " dB"), 11.0, lit, idle, ORANGE) {
                self.set(cam, "gain", db);
            }
        }
        let (kx, kw) = cell(5, 6, 10.0, w - 20.0);
        if self.ui.cap(&k("agc"), kx, y, kw, 27.0, "AGC", 11.0, agc, idle, GREEN) {
            self.set(cam, "agc", !agc as i32);
        }
        y += 35.0;

        // shutter and white balance
        let h = if c.ndi { 90.0 } else { 122.0 };
        self.ui.shade(0.0, y, w, h, 0.0, METAL1, METAL2);
        let (mut wx, mut ww) = (10.0, w - 20.0);
        if !c.ndi {
            let t = if p2 && !c.p2.shutter.is_empty() { &c.p2.shutter } else { "–" };
            let d = self.stepper(&k("shutter"), 10.0, y + 7.0, 148.0, "SHUTTER", t, !p2 || asleep);
            if d != 0 {
                self.run(cam, move |c| c.shutter("", d));
            }
            (wx, ww) = (166.0, 148.0);
        }
        let (t, off) = (self.kelvin_text(cam), paint || !self.is(cam, "wb", 3));
        let d = self.stepper(&k("kelvin"), wx, y + 7.0, ww, "W.BAL", &t, off);
        if d != 0 {
            self.set(cam, "kelvin_step", d);
        }
        let mut ky = y + 56.0;
        if !c.ndi {
            self.ui.text(10.0, ky, 42.0, 27.0, "SHUT", 10.5, true, INK, Al::L);
            for (i, (label, mode)) in [("OFF", "OFF"), ("FIX", "FIX"), ("SYNC", "SyncScan"), ("SLOW", "SLOW"), ("AUTO", "AUTO")].into_iter().enumerate() {
                let (kx, kw) = cell(i, 5, 54.0, w - 64.0);
                if !c.p2.no_modes.iter().any(|m| m == mode) && self.ui.cap(&k(&format!("mode.{mode}")), kx, ky, kw, 27.0, label, 11.0, p2 && c.p2.mode == mode, !p2 || asleep, ORANGE) {
                    self.run(cam, move |c| c.shutter(mode, 0));
                }
            }
            ky += 32.0;
        }
        self.ui.text(10.0, ky, 42.0, 27.0, "W.BAL", 10.5, true, INK, Al::L);
        for (i, l) in ["ATW", "A", "B", "VAR", "3.2K", "5.6K"].into_iter().enumerate() {
            let (kx, kw) = cell(i, 6, 54.0, w - 64.0);
            let lit = self.is(cam, "wb", i as i32);
            if self.ui.cap(&k(&format!("wb{i}")), kx, ky, kw, 27.0, l, 11.0, lit, paint, ORANGE) {
                self.set(cam, "wb", i as i32);
            }
        }
        y += h;

        // iris
        let iris = self.val(cam, "iris");
        let locked = self.strips[cam].iris;
        let no_iris = idle || locked || iris.is_none() || !self.is(cam, "iris_auto", 0);
        let t = self.f_number(cam, iris);
        let d = self.stepper(&k("iris"), 10.0, y + 9.0, 178.0, "IRIS", &t, no_iris);
        if d != 0 {
            self.turn(cam, "iris", (iris.unwrap_or(0) + d * 10).clamp(0, 1023));
        }
        if !self.hide(cam, "m_ped") {
            let off = idle || self.strips[cam].mped;
            self.knob(cam, "m_ped", "m_ped", 53.0, y + 83.0, 22.0, off, PLATE);
            self.pot_value(cam, "m_ped", "M.PED", 53.0, y + 108.0);
        }
        let auto = self.is(cam, "iris_auto", 1);
        if self.ui.cap(&k("iris_auto"), 102.0, y + 64.0, 86.0, 44.0, "AUTO\nIRIS", 11.0, auto, idle || locked, GREEN) {
            self.set(cam, "iris_auto", !auto as i32);
        }
        self.ui.bx(10.0, y + 139.0, 70.0, 1.0, 0.0, WHITE.fade(0.5));
        self.ui.bx(118.0, y + 139.0, 70.0, 1.0, 0.0, WHITE.fade(0.5));
        self.ui.text(80.0, y + 130.0, 38.0, 18.0, "LOCK", 10.5, true, INK, Al::C);
        let s = &mut self.strips[cam];
        for (i, (name, v)) in [("IRIS", &mut s.iris), ("M.PED", &mut s.mped), ("PAINT", &mut s.paint)].into_iter().enumerate() {
            let (kx, kw) = cell(i, 3, 10.0, 178.0);
            *v ^= self.ui.cap(&k(&format!("lock.{name}")), kx, y + 152.0, kw, 27.0, name, 11.0, *v, false, RED);
        }
        s.asleep ^= self.ui.cap(&k("active"), 10.0, y + 189.0, 178.0, 29.0, "PANEL ACTIVE", 11.0, !asleep, false, GREEN);
        self.draw_stick(cam, 198.0, y + 9.0, 116.0, 209.0, iris, no_iris);
        y += 228.0;
        y = self.draw_drawer(cam, y);
        self.ui.bx(w / 2.0 - 11.0, y + 3.0, 22.0, 7.0, 3.5, DESK);
        y += 14.0;
        if self.strips[cam].h != y {
            self.strips[cam].h = y;
            self.dirty = true;
        }
    }

    fn pot_value(&mut self, cam: usize, id: &str, name: &str, cx: f32, y: f32) {
        let t = param(id).unwrap().show(self.val(cam, id));
        let u = &mut self.ui;
        u.bx(cx - 29.0, y, 58.0, 17.0, 2.0, WELL);
        let nw = u.width(name, 10.0, true);
        u.text(cx - 25.0, y, nw, 17.0, name, 10.0, true, SOFT, Al::L);
        u.text(cx - 22.0 + nw, y, 47.0 - nw, 17.0, &t, 12.0, false, SEG, Al::R);
    }

    /// The iris lever: a bolted plate with a round head between open and closed.
    #[allow(clippy::too_many_arguments)]
    fn draw_stick(&mut self, cam: usize, x: f32, y: f32, w: f32, h: f32, v: Option<i32>, off: bool) {
        let u = &mut self.ui;
        u.bx(x - 1.0, y - 1.0, w + 2.0, h + 2.0, 6.0, rgb(0x54575b));
        u.shade(x, y, w, h, 5.0, rgb(0x2c2e31), DARK);
        for (px, py) in [(9.0, 9.0), (w - 9.0, 9.0), (9.0, h - 9.0), (w - 9.0, h - 9.0)] {
            let (a, b, z) = (u.x(x + px), u.y(y + py), u.z);
            u.c.disc(a, b, 4.0 * z, rgb(0x8c9094), rgb(0x3b3d40));
        }
        u.text(x, y + 2.0, w, 14.0, "OPEN", 11.0, true, INK, Al::C);
        u.text(x, y + h - 16.0, w, 14.0, "CLOSE", 11.0, true, INK, Al::C);
        u.bx(x + w / 2.0 - 8.0, y + 19.0, 16.0, h - 38.0, 3.0, BLACK);
        let r = 32.0;
        let (top, span) = (y + 20.0 + r, h - 40.0 - 2.0 * r);
        let id = hk(cam, "stick");
        let cur = v.unwrap_or(0) as f32;
        let (bx, by, bw, bh) = (x + 8.0, y + 18.0, w - 16.0, h - 36.0);
        if let Some((_, dy)) = u.drag(&id, bx, by, bw, bh, off, cur) {
            if u.pressed && ((u.my - u.y(top + span * (1.0 - cur / 1023.0))) / u.z).abs() > r {
                u.active.clear(); // a press beside the head does not make the iris jump
            }
            if u.active == id && dy != 0.0 {
                let to = (u.grab_v - dy / span * 1023.0 + 0.5) as i32;
                self.turn(cam, "iris", to.clamp(0, 1023));
            }
        }
        let hover = self.ui.inside(bx, by, bw, bh);
        self.hover_knob |= hover && self.ui.focus == id;
        let d = self.ui.steps(&id, off, hover);
        if d != 0 {
            self.turn(cam, "iris", (cur as i32 + d * 5).clamp(0, 1023));
        }
        let v = self.val(cam, "iris").unwrap_or(512) as f32;
        let u = &mut self.ui;
        let (cx, cy, z) = (u.x(x + w / 2.0), u.y(top + span * (1.0 - v / 1023.0)), u.z);
        let c = &mut u.c;
        c.disc(cx, cy + 5.0 * z, (r + 2.0) * z, BLACK.fade(0.55), BLACK.fade(0.55));
        for (r, a, b) in [(r, 0x2a2b2e, 0x0b0b0c), (20.0, 0xe4e6e8, 0xb4b8bc), (18.0, 0x4a4d51, 0x34363a), (9.0, 0xb5b9bd, 0x8f9397)] {
            c.disc(cx, cy, r * z, dim(rgb(a), off), dim(rgb(b), off));
        }
        c.disc(cx, cy, 6.0 * z, rgb(0x0c0c0d), rgb(0x0c0c0d));
    }

    fn draw_lcd(&mut self, cam: usize, x: f32, y: f32, w: f32, h: f32, ids: &[String]) {
        let c = self.st[cam].clone();
        let u = &mut self.ui;
        u.bx(x - 3.0, y - 4.0, w + 6.0, h + 8.0, 6.0, rgb(0x45484c));
        u.bx(x - 2.0, y - 3.0, w + 4.0, h + 6.0, 5.0, BLACK);
        let (x, w) = (x + 3.0, w - 6.0);
        u.bx(x, y, w, h, 2.0, LCD);
        let old = u.clip_to(x, y, w, h);
        u.bx(x, y, w, 22.0, 0.0, rgb(0x15313d));
        let (menu, page) = (self.strips[cam].menu, self.strips[cam].page);
        let (mut title, mut info) = ("STATUS", c.host.clone());
        if !menu.is_empty() {
            title = MENUS.iter().find(|m| m.id == menu).unwrap().title;
            info = format!("{}/{}", page + 1, self.menu_ids(cam, menu).len().div_ceil(4));
        } else if !c.online {
            info += if c.error.is_empty() { " đang kết nối" } else { " mất kết nối" };
        } else if c.left > 0 {
            info += &format!(" kiểm tra {}/{}", ALL.len() - c.left, ALL.len());
        } else if c.ndi {
            info += " NDI|HX";
        }
        let u = &mut self.ui;
        let tw = u.width(title, 12.0, true);
        u.text(x + 8.0, y, tw, 22.0, title, 12.0, true, LCD_INK, Al::L);
        u.text(x + 16.0 + tw, y, w - 24.0 - tw, 22.0, &info, 11.5, false, LCD_DIM, Al::R);
        let (mut qy, mut qh) = (y + 24.0, h - 24.0);
        if menu.is_empty() {
            let mut cells = vec![("IRIS", self.f_number(cam, self.val(cam, "iris"))), ("GAIN", self.gain_text(cam))];
            if !c.ndi {
                cells.push(("SHUTTER", if c.p2.link == "ok" && !c.p2.shutter.is_empty() { c.p2.shutter.clone() } else { "–".into() }));
            }
            cells.push(("WB", pick(WB, self.val(cam, "wb"))));
            if !self.lacks(cam, "nd") {
                cells.push(("ND", pick(ND, self.val(cam, "nd"))));
            }
            cells.push(("TEMP", self.kelvin_text(cam)));
            for (i, (name, v)) in cells.iter().enumerate() {
                let (cx, cy) = (x + 8.0 + (i % 2) as f32 * (w / 2.0), y + 26.0 + (i / 2) as f32 * 24.0);
                self.ui.text(cx, cy, 58.0, 22.0, name, 11.5, false, LCD_DIM, Al::L);
                self.ui.text(cx + 50.0, cy, w / 2.0 - 66.0, 22.0, v, 16.0, true, LCD_INK, Al::R);
            }
            (qy, qh) = (y + h - 54.0, 54.0);
        }
        let edge = rgb(0x24485a);
        self.ui.bx(x, qy, w, 1.0, 0.0, edge);
        let cw = w / 4.0;
        for (i, id) in ids.iter().enumerate() {
            let cx = x + cw * i as f32;
            let p = param(id).unwrap();
            let v = self.val(cam, id);
            let u = &mut self.ui;
            if i > 0 {
                u.bx(cx, qy, 1.0, qh, 0.0, edge);
            }
            for (j, l) in u.wrap(&p.label, cw - 6.0, 10.5).iter().take(if menu.is_empty() { 2 } else { 4 }).enumerate() {
                u.text(cx + 2.0, qy + 2.0 + j as f32 * 12.5, cw - 4.0, 13.0, l, 10.5, false, LCD_DIM, Al::C);
            }
            let (size, vy) = if menu.is_empty() { (14.0, qy + qh - 24.0) } else { (17.0, qy + qh - 52.0) };
            u.text(cx + 2.0, vy, cw - 4.0, size * 1.2, &p.show(v), size, true, LCD_INK, Al::C);
            if p.known(v) {
                let t = ((v.unwrap() - p.min) as f32 / (p.max - p.min) as f32).max(0.0);
                u.bx(cx + 5.0, qy + qh - 6.0, cw - 10.0, 3.0, 0.0, edge);
                u.bx(cx + 5.0, qy + qh - 6.0, (cw - 10.0) * t, 3.0, 0.0, ORANGE);
            }
        }
        let s = &self.strips[cam];
        let u = &mut self.ui;
        if s.view != 0 {
            u.bx(x, y, w, h, 0.0, BLACK);
            if let Some(p) = &s.pic {
                let (px, py, z) = (u.x(x), u.y(y), u.z);
                u.c.picture(p, px, py, w * z, h * z);
            }
        }
        let good = s.trouble.is_empty() && !c.auto.text.is_empty();
        if let Some(t) = [&s.trouble, &c.auto.text, &c.lens.error, &c.error, &c.p2.error].into_iter().find(|t| !t.is_empty()) {
            let ls = u.wrap(t, w - 16.0, 11.5);
            let n = ls.len().min(5);
            let mh = n as f32 * 15.0 + 8.0;
            u.bx(x, y + h - mh, w, mh, 0.0, rgb(if good { 0x14506b } else { 0x7c2119 }).fade(0.95));
            for (i, l) in ls[..n].iter().enumerate() {
                u.text(x + 8.0, y + h - mh + 4.0 + i as f32 * 15.0, w - 16.0, 15.0, l, 11.5, false, WHITE, Al::L);
            }
        }
        u.c.clip = old;
    }

    pub fn ask_abb(&mut self, cam: usize) {
        let t = format!("Chạy ABB trên {}? Iris sẽ đóng trong lúc chạy nên hình tối đi. Không bấm khi đang lên hình.", self.st[cam].name);
        self.question(t, move |n| n.set(cam, "abb", 0));
    }

    /// Switches the camera's still pictures on the panel's screen on or off.
    fn preview(&mut self, cam: usize) {
        if self.strips[cam].view != 0 {
            return self.strips[cam].unview();
        }
        self.views += 1;
        let (run, n) = (self.views, self.turn_no);
        let l = pictures(self.cams[cam].clone(), self.tx.clone(), move |p| Msg::View(n, cam, run, p));
        (self.strips[cam].view, self.strips[cam].live) = (run, Some(l));
    }

    /// Keeps the zoom or focus running while a button is held; the camera's side stops by itself if this ceases.
    pub fn drive(&mut self, cam: usize, axis: &'static str, speed: i32) {
        match self.driving {
            Some((c, a, s, t)) if (c, a, s) == (cam, axis, speed) && t.elapsed() < ms(500) => return,
            Some((c, a, ..)) if (c, a) != (cam, axis) => self.set(c, a, 50),
            _ => {}
        }
        self.driving = Some((cam, axis, speed, Instant::now()));
        self.set(cam, axis, speed);
    }
    /// Ends a drive of this camera.
    pub fn stop_driving(&mut self, cam: usize) {
        if let Some((c, a, ..)) = self.driving && c == cam {
            self.driving = None;
            self.set(c, a, 50);
        }
    }

    fn draw_drawer(&mut self, cam: usize, y: f32) -> f32 {
        let c = self.st[cam].clone();
        let k = |id: &str| hk(cam, id);
        let w = STRIP_W;
        let hit = self.ui.click(&k("drawer"), 10.0, y, w - 20.0, 24.0, false);
        let col = if self.ui.inside(10.0, y, w - 20.0, 24.0) { BTN } else { rgb(0x2b2d30) };
        self.ui.bx(10.0, y, w - 20.0, 24.0, 3.0, col);
        self.ui.text(34.0, y, w - 68.0, 24.0, "ZOOM · FOCUS · PRESET · DYNAMIC", 11.0, true, INK, Al::C);
        let d = if self.strips[cam].open { -4.0 } else { 4.0 };
        for x in [24.0, w - 24.0] {
            self.ui.tri([(x - 6.0, y + 12.0 - d / 1.3), (x + 6.0, y + 12.0 - d / 1.3), (x, y + 12.0 + d)], SEG);
        }
        if hit {
            let s = &mut self.strips[cam];
            (s.open, s.arm) = (!s.open, "");
        }
        let mut y = y + 31.0;
        if !self.strips[cam].open {
            return y;
        }
        let idle = !c.online || self.strips[cam].asleep;
        self.ui.shade(0.0, y, w, 338.0, 0.0, METAL1, METAL2);
        y += 8.0;
        let share = |v: i32, hi: i32| ((v - ZOOM_MIN) as f32 / (hi - ZOOM_MIN) as f32).clamp(0.0, 1.0);
        let pct = |v: Option<i32>, hi: i32| v.map_or("–".to_string(), |v| format!("{:.0}%", share(v, hi) * 100.0));
        let speed = TOP[c.lens.speed.clamp(1, 3)];
        let mut driving = false;
        let mut hold = |n: &mut Native, axis: &'static str, name: &str, text: &str, x: f32, y: f32, speed: i32, off: bool| {
            let id = k(name);
            let on = n.ui.held(&id);
            n.ui.cap(&id, x, y, 30.0, 34.0, text, 13.0, on, off, ORANGE);
            if n.ui.held(&id) && !off {
                driving = true;
                n.drive(cam, axis, speed);
            }
        };

        // zoom
        let zoom = self.val(cam, "zoom_pos");
        let z = zoom.unwrap_or(ZOOM_MIN);
        let want = self.held.get(&k("zoom_to")).copied().unwrap_or(if c.lens.goal > 0 { c.lens.goal } else { z });
        let off = idle || zoom.is_none() || self.lacks(cam, "zoom_pos") || self.lacks(cam, "zoom");
        self.ui.text(10.0, y, 42.0, 17.0, "ZOOM", 10.5, true, INK, Al::L);
        self.ui.text(10.0, y + 15.0, 42.0, 19.0, &pct(zoom, ZOOM_MAX), 13.5, true, SEG, Al::L);
        hold(self, "zoom", "wide", "W", 54.0, y, 50 - speed, off);
        if let Some(t) = self.ui.slider(&k("zoom"), 86.0, y, 194.0, 34.0, share(want, ZOOM_MAX), off, 0.01) {
            self.turn(cam, "zoom_to", ZOOM_MIN + (t * (ZOOM_MAX - ZOOM_MIN) as f32 + 0.5) as i32);
        }
        if !off && (want - z).abs() > 40 {
            // where the lens is while it follows
            self.ui.bx(94.0 + 178.0 * share(z, ZOOM_MAX) - 1.5, y + 7.0, 3.0, 20.0, 1.0, SEG);
        }
        hold(self, "zoom", "tele", "T", 284.0, y, 50 + speed, off);
        y += 40.0;

        // focus
        let focus = self.val(cam, "focus_pos");
        let auto = self.is(cam, "af", 1);
        let off = idle || focus.is_none() || auto;
        self.ui.text(10.0, y, 42.0, 17.0, "FOCUS", 10.5, true, INK, Al::L);
        self.ui.text(10.0, y + 15.0, 42.0, 19.0, &if auto { "AF".into() } else { pct(focus, FOCUS_MAX) }, 13.5, true, SEG, Al::L);
        hold(self, "focus", "near", "N", 54.0, y, 50 - speed, off);
        if let Some(t) = self.ui.slider(&k("focus"), 86.0, y, 194.0, 34.0, share(focus.unwrap_or(ZOOM_MIN), FOCUS_MAX), off, 0.005) {
            self.turn(cam, "focus_pos", ZOOM_MIN + (t * (FOCUS_MAX - ZOOM_MIN) as f32 + 0.5) as i32);
        }
        hold(self, "focus", "far", "F", 284.0, y, 50 + speed, off);
        if !driving {
            self.stop_driving(cam);
        }
        y += 42.0;

        let key = |u: &mut Ui, i: usize, of: usize, y: f32, id: &str, text: &str, on: bool, off: bool, lamp: C| {
            let kw = (w - 20.0 - 4.0 * (of - 1) as f32) / of as f32;
            u.cap(&k(id), 10.0 + (i % of) as f32 * (kw + 4.0), y, kw, 27.0, text, 11.0, on, off, lamp)
        };
        if key(&mut self.ui, 0, 5, y, "d.af", "AF", auto, idle, GREEN) {
            self.set(cam, "af", !auto as i32);
        }
        let no_push = idle || self.lacks(cam, "push_af");
        if key(&mut self.ui, 1, 5, y, "d.push", "ONE AF", false, no_push, ORANGE) {
            self.set(cam, "push_af", 0);
        }
        for (i, t) in ["SLOW", "MED", "FAST"].into_iter().enumerate() {
            if key(&mut self.ui, i + 2, 5, y, &format!("speed{}", i + 1), t, c.lens.speed == i + 1, !c.online, ORANGE) {
                self.set(cam, "preset_speed", i as i32 + 1);
            }
        }
        y += 37.0;

        let arm = self.strips[cam].arm;
        let hint = match arm {
            "store" => "Bấm số để lưu vị trí hiện tại".into(),
            "clear" => "Bấm số cần xóa".into(),
            _ if c.lens.moving > 0 => format!("Đang chạy tới preset {}", c.lens.moving),
            _ if c.lens.at > 0 => format!("Đang ở preset {}", c.lens.at),
            _ => "PRESET".into(),
        };
        self.ui.text(10.0, y, w - 20.0, 16.0, &hint, 11.0, true, INK, Al::L);
        y += 19.0;
        for i in 0..PRESETS {
            let (n, stored) = (i + 1, c.lens.stored[i]);
            let off = idle || !stored && arm != "store";
            let lamp = if c.lens.moving == n { ORANGE } else { GREEN };
            if key(&mut self.ui, i, 5, y, &format!("preset{n}"), &n.to_string(), c.lens.at == n || c.lens.moving == n, off, lamp) {
                let v = n as i32;
                self.strips[cam].arm = "";
                match arm {
                    "store" if stored => self.question(format!("Ghi đè preset {n} của {} bằng vị trí zoom và nét hiện tại?", c.name), move |s| s.set(cam, "preset_store", v)),
                    "store" => self.set(cam, "preset_store", v),
                    "clear" => self.question(format!("Xóa preset {n} của {}?", c.name), move |s| s.set(cam, "preset_clear", v)),
                    _ => self.set(cam, "preset_recall", v),
                }
            }
            if i % 5 == 4 {
                y += 32.0;
            }
        }
        for (i, (id, text, off, lamp)) in [("store", "STORE", idle || zoom.is_none(), RED), ("clear", "CLEAR", idle, RED), ("stop", "STOP", !c.online, ORANGE), ("copy", "COPY", idle || self.cams.len() < 2, ORANGE)].into_iter().enumerate() {
            if key(&mut self.ui, i, 4, y, &format!("d.{id}"), text, arm == id, off, lamp) {
                match id {
                    "stop" => self.set(cam, "lens_stop", 0),
                    "copy" => self.open_copy(cam),
                    _ => self.strips[cam].arm = if arm == id { "" } else { id },
                }
            }
        }
        y += 38.0;

        // dynamic presets
        let (hint, part) = match &c.play {
            Some(p) if p.cue => (format!("D{} đang về điểm đầu", p.n), 0.0),
            Some(p) => (format!("D{} đang chạy {:.1} / {:.1} giây", p.n, p.t, p.total), p.t / p.total.max(0.1)),
            None if arm == "edit" => ("Bấm số để tạo hoặc sửa".into(), 0.0),
            None => ("DYNAMIC PRESET".into(), 0.0),
        };
        self.ui.text(10.0, y, w - 90.0, 16.0, &hint, 11.0, true, if c.play.is_some() { SEG } else { INK }, Al::L);
        if part > 0.0 {
            self.ui.bx(10.0, y + 17.0, (w - 20.0) * part as f32, 2.5, 1.0, ORANGE);
        }
        y += 22.0;
        for i in 0..PRESETS {
            let n = i + 1;
            let there = !c.moves[i].is_empty();
            let on = c.play.as_ref().is_some_and(|p| p.n == n);
            let off = arm != "edit" && (idle || !there);
            if key(&mut self.ui, i, 6, y, &format!("dyn{n}"), &format!("D{n}"), on || arm == "edit" && there, off, if on { ORANGE } else { GREEN }) {
                self.strips[cam].arm = "";
                if arm == "edit" { self.open_dyn(cam, n) } else { self.set(cam, "dyn_play", n as i32) }
            }
            if i == 5 {
                y += 32.0;
            }
        }
        let kw = (w - 20.0 - 20.0) / 6.0;
        if self.ui.cap(&k("d.edit"), 10.0 + 4.0 * (kw + 4.0), y, 2.0 * kw + 4.0, 27.0, "EDIT", 11.0, arm == "edit", false, RED) {
            self.strips[cam].arm = if arm == "edit" { "" } else { "edit" };
        }
        y + 38.0
    }
}

/// Work that ends when this is dropped.
pub struct Live(pub Arc<Token>);
impl Drop for Live {
    fn drop(&mut self) {
        self.0.cancel();
    }
}
impl Strip {
    fn unview(&mut self) {
        (self.view, self.live, self.pic) = (0, None, None);
    }
}

/// Fetches a camera's pictures, one a second.
pub fn pictures(c: Arc<Camera>, tx: Sender<Msg>, wrap: impl Fn(Option<Pic>) -> Msg + Send + 'static) -> Live {
    let t = Token::new();
    let tok = t.clone();
    spawn(move || {
        while !tok.off() {
            let p = c.preview().ok().and_then(|b| Pic::decode(&b));
            let end = p.is_none();
            if tx.send(wrap(p)).is_err() || tok.wait(ms(if end { 3000 } else { 1000 })) {
                return;
            }
        }
    });
    Live(t)
}
