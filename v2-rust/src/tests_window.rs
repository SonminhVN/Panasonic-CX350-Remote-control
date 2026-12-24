//! Tests that work the window like a person would, and write pictures of it where SHOTS says.
use crate::app::App;
use crate::dynamic::*;
use crate::gfx::Rect;
use crate::lens::*;
use crate::native::*;
use crate::tests::until;
use crate::util::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Robot {
    a: Arc<App>,
    n: Native,
    w: usize,
    h: usize,
}

impl Robot {
    fn new(w: usize, h: usize, cams: usize) -> Robot {
        let a = App::new(None, 0);
        if cams > 0 {
            a.try_out(cams).unwrap();
        }
        let mut r = Robot { n: Native::new(a.clone()), a, w, h };
        if cams > 0 {
            r.until("online", |r| r.n.st.len() == cams && r.n.st.iter().all(|s| s.online));
        }
        r
    }
    fn tick(&mut self) {
        self.n.tick(self.w, self.h, true);
    }
    fn until(&mut self, what: &str, mut f: impl FnMut(&mut Robot) -> bool) {
        let end = Instant::now() + Duration::from_secs(40);
        loop {
            self.n.tick(self.w, self.h, false);
            if f(self) {
                return;
            }
            assert!(Instant::now() < end, "never happened: {what}");
            std::thread::sleep(ms(10));
        }
    }
    fn at(&mut self, id: &str) -> Rect {
        self.tick();
        self.n.ui.places.get(id).copied().filter(|r| !r.empty()).unwrap_or_else(|| panic!("{id} is not to be seen"))
    }
    fn press(&mut self, x: i32, y: i32) {
        let u = &mut self.n.ui;
        (u.mx, u.my, u.down, u.pressed) = (x as f32, y as f32, true, true);
        self.tick();
    }
    fn release(&mut self) {
        (self.n.ui.down, self.n.ui.released) = (false, true);
        self.tick();
        self.tick();
    }
    fn click(&mut self, id: &str) {
        let r = self.at(id);
        self.press((r.x0 + r.x1) / 2, (r.y0 + r.y1) / 2);
        self.release();
    }
    fn drag(&mut self, id: &str, dx: i32, dy: i32) {
        let r = self.at(id);
        let (x, y) = ((r.x0 + r.x1) / 2, (r.y0 + r.y1) / 2);
        self.press(x, y);
        for i in 1..=5 {
            (self.n.ui.mx, self.n.ui.my) = ((x + dx * i / 5) as f32, (y + dy * i / 5) as f32);
            self.tick();
        }
        self.release();
    }
    fn write(&mut self, id: &str, t: &str) {
        self.click(id);
        self.n.ui.chars.push('\u{1}');
        self.tick();
        self.n.ui.chars.extend(t.chars());
        self.tick();
    }
    fn shot(&mut self, name: &str) {
        let Some(d) = std::env::var_os("SHOTS") else { return };
        self.tick();
        let p = &self.n.ui.c.p;
        let img = image::RgbImage::from_fn(p.w as u32, p.h as u32, |x, y| {
            let v = p.px[y as usize * p.w + x as usize];
            image::Rgb([(v >> 16) as u8, (v >> 8) as u8, v as u8])
        });
        img.save(std::path::Path::new(&d).join(format!("rust-{name}.png"))).unwrap();
    }
    fn read(&self, cam: usize, id: &str) -> i32 {
        self.n.cams[cam].cgi.read(id).unwrap()[id]
    }
}
impl Drop for Robot {
    fn drop(&mut self) {
        self.a.shutdown();
    }
}

#[test]
fn panels() {
    let mut r = Robot::new(1920, 1010, 3);
    r.until("values", |r| r.n.st.iter().all(|s| s.v.contains_key("gamma") && s.v.contains_key("nd")));
    r.shot("panels");
    r.click("0/gain6");
    r.until("gain", |r| r.n.is(0, "gain", 6));
    r.click("1/wb0");
    r.until("white balance", |r| r.n.is(1, "wb", 0));
    r.drag("0/r_gain", 0, -30);
    r.until("knob", |r| r.a.mocks()[0].s.get().regs["OSG:39"] != "800");
    r.drag("0/stick", 0, 25);
    r.until("lever", |r| r.read(0, "iris") < 0x266);
    r.click("0/lock.IRIS");
    let was = r.read(0, "iris");
    r.drag("0/stick", 0, -40);
    std::thread::sleep(ms(300));
    assert_eq!(r.read(0, "iris"), was, "locked");
    r.click("0/menu.gamma");
    r.until("menu", |r| r.n.val(0, "gamma_type").is_some());
    r.click("0/view");
    r.until("preview", |r| r.n.strips[0].pic.is_some());
    r.shot("menu");
    r.click("0/exit");
    r.click("2/full");
    for g in ["exposure", "wb", "cc", "system", "stream", "report"] {
        r.click(&format!("nav.{g}"));
    }
    r.shot("full");
    r.click("nav.gamma");
    r.until("shown", |r| r.n.val(2, "gamma_type").is_some());
    r.click("full.gamma_type=2");
    r.until("full view", |r| r.read(2, "gamma_type") == 2);
    r.click("full.close");
    r.click("0/abb");
    r.click("ask.yes");
    r.until("ABB", |r| r.a.mocks()[0].saw("OAS"));
}

#[test]
fn auto_and_match() {
    let mut r = Robot::new(1920, 1010, 3);
    r.a.mocks()[1].s.get().light = 0.6;
    r.click("1/match");
    r.click("match.2");
    r.click("match.0");
    r.click("match.copy"); // by the picture alone
    r.shot("match");
    r.click("match.go");
    r.until("at work", |r| r.n.st[1].auto.running);
    r.until("under way", |r| r.n.st[1].auto.text.contains("căn sáng"));
    r.shot("match-run");
    r.until("done", |r| !r.n.st[1].auto.running);
    assert!(r.n.st[1].auto.text.contains("MATCH với CAM 1") && r.n.st[1].auto.undo, "{}", r.n.st[1].auto.text);
    r.shot("match-done");
    assert!(r.read(1, "iris") > r.read(0, "iris"));
    r.n.set(1, "tally_r", 1);
    r.until("on air", |r| r.n.is(1, "tally_r", 1));
    r.click("1/auto.undo");
    r.click("ask.yes"); // it asks first on air
    r.until("back", |r| r.n.st[1].auto.text.contains("Đã trả về"));
    assert_eq!(r.read(1, "iris"), 0x266);
    r.click("0/auto");
    r.until("auto", |r| r.n.st[0].auto.running);
    r.click("0/auto.stop");
    r.until("stopped", |r| !r.n.st[0].auto.running);
}

#[test]
fn setup() {
    let mut r = Robot::new(1400, 900, 0);
    r.until("form", |r| r.n.dlg == Dlg::Setup);
    let f = |h: &str, sure| crate::discover::Found { host: h.into(), model: "AG-CX350".into(), ndi: true, sure };
    r.n.setup.found(vec![f("172.20.1.1", true), f("172.20.2.1", true), f("172.20.3.1", false)]);
    r.click("setup.maybe.172.20.3.1");
    r.at("setup.2.host");
    r.write("setup.0.name", "Trái");
    r.write("setup.2.host", "sai địa chỉ");
    r.shot("setup");
    r.click("setup.save");
    r.until("complaint", |r| r.n.setup.err.contains("camera 3"));
    r.write("setup.2.host", "192.0.2.9");
    r.click("setup.2.more");
    r.click("setup.save");
    r.until("saved", |r| r.n.dlg == Dlg::None && r.n.cams.len() == 3);
    let c = r.a.config();
    assert_eq!((c.cams[0].name.as_str(), c.cams[2].host.as_str(), c.cams[1].ndi, c.cams[0].http_port), ("Trái", "192.0.2.9", true, 80));
}

#[test]
fn scope_beside_panels() {
    for (w, h, cams) in [(1920, 1010, 3), (1920, 1010, 5), (1366, 700, 3), (1920, 1010, 8)] {
        let mut r = Robot::new(w, h, cams);
        r.click("top.scope");
        let all = |r: &mut Robot, i: usize| {
            r.tick();
            let p = r.n.ui.places.get(&format!("{i}/stick")).copied().unwrap_or_default();
            p.w() >= r.n.ui.places["1/stick"].w() - 1 && p.w() > 25
        };
        if cams < 8 {
            assert!((0..cams).all(|i| all(&mut r, i)), "a panel is covered with {cams} cameras at {w}");
        } else {
            assert!(!all(&mut r, 7));
            r.drag("rack.bar", 1200, 0);
            assert!(r.at("7/stick").w() > 25);
        }
        let s = r.at("scope.src0");
        assert!(s.x1 <= w as i32 && s.w() > 120);
        r.shot(&format!("scope-{w}-{cams}"));
        if cams == 3 && w == 1920 {
            r.until("tiles", |r| r.n.scope.col[..3].iter().all(|c| c.m.is_some()));
            assert_eq!(r.n.scope.n, 3, "one source for each camera");
            r.shot("scope");
            // a double click gives one tool the whole rectangle of its source, another brings the rest back
            let small = r.at("scope.tile1.vec");
            for one in [true, false] {
                let p = r.at("scope.tile1.vec");
                r.n.ui.dbl = true;
                r.press(p.x0 + 20, p.y0 + 20);
                r.release();
                let now = r.at("scope.tile1.vec");
                assert_eq!(now.w() > small.w() * 3 / 2, one, "{now:?} {small:?}");
                assert_eq!(r.n.ui.places.contains_key("scope.tile1.wave"), !one);
                assert!(r.n.ui.places.contains_key("scope.tile0.wave"), "the others stay as they are");
                if one {
                    r.shot("scope-solo");
                }
            }
            r.click("scope.more");
            r.click("scope.more");
            let last = r.at("scope.src4");
            assert!(last.x1 <= w as i32 && last.y1 < h as i32);
            r.click("scope.src4");
            r.click("scope.src4=cam:0");
            r.until("fifth", |r| r.n.scope.col[4].m.is_some());
            r.shot("scope5");
            r.click("scope.less");
            assert!(!r.n.ui.places.contains_key("scope.src4"));
            r.click("scope.all");
            assert_eq!(r.n.scope.n, 3);
            let was = r.at("divider").x0;
            r.drag("divider", -150, 0);
            assert!((was - r.at("divider").x0 - 150).abs() < 8);
            r.click("scope.src1");
            r.click("scope.src1=cam:2");
            r.until("source", |r| r.n.scope.src[1] == "cam:2");
        }
    }
}

#[test]
fn drawer() {
    let mut r = Robot::new(1920, 1010, 2);
    r.click("0/drawer");
    r.until("positions", |r| r.n.val(0, "zoom_pos").is_some() && r.n.val(0, "focus_pos").is_some());
    r.click("0/speed3");
    r.until("fast", |r| r.n.st[0].lens.speed == 3);
    r.click("0/d.store");
    r.click("0/preset1");
    r.until("stored", |r| r.n.st[0].lens.at == 1);
    let was = r.a.mocks()[0].s.get().zoom.now();
    r.drag("0/zoom", 50, 0);
    r.until("follows", |r| r.a.mocks()[0].s.get().zoom.now() > was + 300 && r.n.st[0].lens.goal == 0);
    r.click("0/preset1");
    r.until("back", |r| r.n.st[0].lens.at == 1);
    assert!((r.a.mocks()[0].s.get().zoom.now() - was).abs() <= 12);
    let p = r.at("0/tele");
    r.press(p.x0 + 4, p.y0 + 4);
    r.until("held", |r| r.a.mocks()[0].s.get().zoom.speed > 0.0);
    r.release();
    r.until("let go", |r| r.a.mocks()[0].s.get().zoom.speed == 0.0);
    r.n.set(0, "m_ped", 0x830);
    r.until("pedestal", |r| r.n.is(0, "m_ped", 0x830));
    r.click("0/d.copy");
    for g in ["exposure", "wb", "chroma", "cc", "detail", "gamma", "knee"] {
        r.click(&format!("copy.g.{g}"));
    }
    r.click("copy.go");
    r.until("copied", |r| r.n.copy.id == 1 && !r.n.copy.running);
    assert_eq!(r.read(1, "m_ped"), 0x830);
    r.shot("copy");
}

/// Makes the move of the request by hand: in, hold, out, with focus, iris and gain; then runs it from the panel.
#[test]
fn dynamic_editor() {
    let mut r = Robot::new(1920, 1010, 2);
    r.click("0/drawer");
    r.click("0/d.edit");
    r.click("0/dyn1");
    r.until("the camera's place", |r| r.n.dlg == Dlg::Dyn && r.n.val(0, "zoom_pos").is_some() && r.n.val(0, "focus_pos").is_some() && r.n.val(0, "gain").is_some());
    r.shot("dyn-empty");
    r.write("dyn.name", "Vào ca sĩ");
    r.click("dyn.add");
    r.click("dyn.add");
    assert_eq!(r.n.edit.mv.keys.len(), 2);
    assert_eq!(r.n.edit.mv.keys[1].t, 3.0);
    r.drag("dyn.v0", 250, 0); // zoom in at the second point
    r.drag("dyn.v1", 60, 0);
    r.drag("dyn.v2", -40, 0);
    r.write("dyn.gap", "4,5");
    assert_eq!(r.n.edit.mv.keys[1].t, 4.5);
    r.click("dyn.hold");
    assert_eq!((r.n.edit.mv.keys.len(), r.n.edit.mv.keys[2].t), (3, 6.5));
    r.click("dyn.more3"); // gain up during the hold
    r.click("dyn.add");
    r.drag("dyn.v0", -150, 0);
    r.click("dyn.on1"); // focus stays as it was
    assert!(r.n.edit.mv.keys[3].v[FOCUS].is_none() && r.n.edit.mv.uses(GAIN));
    let (z1, z3) = (r.n.edit.mv.keys[1].v[ZOOM].unwrap(), r.n.edit.mv.keys[3].v[ZOOM].unwrap());
    assert!(z1 > 2700 && z3 < z1);
    r.drag("dyn.key3", -60, 0);
    let t = r.n.edit.mv.keys[3].t;
    assert!(t < 9.5 && t > 6.6, "{t}");
    r.click("dyn.undo");
    assert_eq!(r.n.edit.mv.keys[3].t, 9.5);
    r.drag("dyn.dot2.0", 0, 0);
    assert_eq!(r.n.edit.sel, 2);
    r.until("picture", |r| r.n.edit.pic.is_some());
    r.shot("dyn");
    let kept = r.n.cams[0].moves.of(&r.n.cams[0].key(), 1).unwrap();
    assert_eq!((kept.name.as_str(), kept.keys.len()), ("Vào ca sĩ", 4));
    // the camera goes along with a slider when asked to
    r.click("dyn.follow");
    r.drag("dyn.v4", 40, 0);
    r.until("follows", |r| r.read(0, "m_ped") > 0x800);
    r.click("dyn.follow");
    r.click("dyn.play");
    r.until("running", |r| r.n.st[0].play.as_ref().is_some_and(|p| !p.cue && p.t > 2.0));
    r.shot("dyn-run");
    r.click("dyn.stop");
    r.until("stopped", |r| r.n.st[0].play.is_none() && r.a.mocks()[0].s.get().zoom.speed == 0.0);
    r.click("dyn.close");
    r.click("0/dyn1");
    r.until("running from the panel", |r| r.n.st[0].play.as_ref().is_some_and(|p| !p.cue && p.t > 0.5));
    r.shot("dyn-panel");
    r.until("done", |r| r.n.st[0].play.is_none());
    let z = r.a.mocks()[0].s.get().zoom.now();
    assert!((z - z3).abs() <= 14, "{z} {z3}");
    // points can be taken away again; an empty one frees its place
    r.click("0/d.edit");
    r.click("0/dyn1");
    for _ in 0..4 {
        r.click("dyn.del");
    }
    r.click("dyn.close");
    r.until("gone", |r| r.n.st[0].moves[0].is_empty());
    assert_eq!(CLOSE, 4);
    until("nothing", || true);
}
