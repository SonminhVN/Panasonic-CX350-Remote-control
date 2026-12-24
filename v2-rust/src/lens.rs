//! Zoom, focus, presets and the F-number.
use crate::camera::{Camera, Inner};
use crate::params::Values;
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const PRESETS: usize = 10;
pub const ZOOM_MIN: i32 = 0x555;
pub const ZOOM_MAX: i32 = 0xFFF;
pub const FOCUS_MAX: i32 = 0xF93; // the furthest position that can be asked for
pub const CLOSE: i32 = 4; // positions this near the target count as reached
/// The highest zoom speed for slow, medium and fast.
pub const TOP: [i32; 4] = [0, 10, 24, 49];

/// A stored lens position. Zero zoom means an empty place.
#[derive(Clone, Copy, Default, Serialize, Deserialize, Debug)]
pub struct Preset {
    pub zoom: i32,
    pub focus: i32,
    pub af: bool,
}

/// Ties an iris position to the F-number that the camera showed there.
#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
pub struct FPoint {
    pub iris: i32,
    pub f: f64,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    pub presets: [Preset; PRESETS],
    pub speed: usize, // 1 slow, 2 medium, 3 fast
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub f_points: Vec<FPoint>,
}
impl Default for Memory {
    fn default() -> Memory {
        Memory { presets: Default::default(), speed: 2, f_points: vec![] }
    }
}

/// Keeps the presets of every camera, by address, in a file beside the settings.
pub struct Book {
    path: Option<PathBuf>,
    all: Mutex<BTreeMap<String, Memory>>,
}

impl Book {
    pub fn new(path: Option<PathBuf>) -> Arc<Book> {
        Arc::new(Book { all: Mutex::new(path.as_deref().map(load).unwrap_or_default()), path })
    }
    pub fn of(&self, key: &str) -> Memory {
        let mut m = self.all.get().get(key).cloned().unwrap_or_default();
        m.speed = m.speed.clamp(1, 3);
        m
    }
    pub fn change(&self, key: &str, keep: bool, f: impl FnOnce(&mut Memory)) -> Res<()> {
        let mut all = self.all.get();
        f(all.entry(key.into()).or_default());
        if let (Some(p), true) = (&self.path, keep) {
            save(p, &serde_json::to_vec_pretty(&*all).unwrap()).map_err(|e| Fail::Other(format!("Không lưu được preset: {e}")))?;
        }
        Ok(())
    }
}

/// What the panels show of the presets.
#[derive(Clone, Serialize, PartialEq, Debug)]
pub struct LensState {
    pub stored: [bool; PRESETS],
    pub speed: usize,
    pub moving: usize, // preset being recalled, from 1; 0 for none
    pub at: usize,     // preset last reached and not left since
    pub goal: i32,     // where the zoom is being sent, 0 when it is not
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// What the panels need to show the F-number, also while the iris is being moved.
#[derive(Clone, Serialize, PartialEq, Debug)]
pub struct Aperture {
    pub text: String,    // for the present position
    pub sure: bool,      // told by the camera or taken from its display
    pub table: Vec<f64>, // F-numbers at iris positions 0, 64, ... 1023
    pub taken: usize,    // points taken from the camera's display
}

// The lens of the CX350 opens to F2.8 at wide and F4.5 at tele. Its iris control counts 2000 for each doubling of the
// F-number, from the open position to 8174 when closed (measured by the authors of p2-camera-connection).
pub const IRIS_CLOSED: f64 = 8174.0;

/// Turns an iris position (0 closed, 1023 open) into an F-number: through the points that the user has taken from the
/// camera's own display, or else from what is known of the lens. It is 0 for closed.
pub fn f_number(iris: i32, zoom: i32, points: &[FPoint]) -> f64 {
    if iris <= 0 {
        return 0.0;
    }
    let part = (zoom.clamp(ZOOM_MIN, ZOOM_MAX) - ZOOM_MIN) as f64 / (ZOOM_MAX - ZOOM_MIN) as f64;
    let open = 2.8 * (4.5f64 / 2.8).powf(part);
    let code = |f: f64| 2000.0 * f.log2();
    let mut line = vec![(0.0, IRIS_CLOSED), (1023.0, code(open))];
    if !points.is_empty() {
        line = points.iter().map(|p| (p.iris as f64, code(p.f))).collect();
        line.sort_by(|a, b| a.0.total_cmp(&b.0));
        if line[0].0 > 0.0 {
            line.insert(0, (0.0, IRIS_CLOSED));
        }
        let l = line[line.len() - 1];
        if l.0 < 1023.0 {
            line.push((1023.0, l.1.min(code(open))));
        }
    }
    let x = iris as f64;
    for w in line.windows(2) {
        let (a, b) = (w[0], w[1]);
        if x <= b.0 {
            return 2f64.powf((a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0).max(1.0)) / 2000.0);
        }
    }
    2f64.powf(line[line.len() - 1].1 / 2000.0)
}

pub fn f_text(f: f64, sure: bool) -> String {
    if f <= 0.0 || f >= 16.5 { "CLOSE".into() } else { format!("{}F{f:.1}", if sure { "" } else { "≈" }) }
}

pub fn values(id: &str, v: i32) -> Values {
    Values::from([(id.to_string(), v)])
}

impl Camera {
    pub fn lens(&self, s: &Inner) -> LensState {
        let m = self.book.of(&self.key());
        LensState {
            speed: m.speed,
            moving: s.moving,
            at: s.at_preset,
            goal: if s.sliding { self.goal() } else if s.moving > 0 { m.presets[s.moving - 1].zoom } else { 0 },
            error: if s.lens_err_at.is_some_and(|t| t.elapsed() < ms(7000)) { s.lens_err.clone() } else { String::new() },
            stored: m.presets.map(|p| p.zoom != 0),
        }
    }

    pub fn aperture(&self, s: &Inner) -> Aperture {
        let p = self.book.of(&self.key()).f_points;
        let zoom = s.vals.get("zoom_pos").copied().unwrap_or(0);
        let mut a = Aperture {
            taken: p.len(),
            sure: p.len() >= 2,
            table: (0..17).map(|i| (f_number((i * 64).min(1023), zoom, &p) * 100.0).round() / 100.0).collect(),
            text: String::new(),
        };
        if let Some(&iris) = s.vals.get("iris") {
            a.text = f_text(f_number(iris, zoom, &p), a.sure);
        }
        if let Some(&v) = s.vals.get("f_no") {
            a.sure = true; // the camera's own word
            a.text = if v < 0xFF { format!("F{:.1}", v as f64 / 10.0) } else { "CLOSE".into() };
        }
        a
    }

    /// Handles the controls that belong to the presets; None for any other control.
    pub fn preset(self: &Arc<Self>, id: &str, v: i32) -> Option<Res<()>> {
        let n = v as usize;
        Some(match id {
            "preset_store" | "preset_recall" | "preset_clear" | "dyn_play" | "dyn_cue" | "dyn_clear" if !(1..=PRESETS as i32).contains(&v) => Err(bad()),
            "preset_speed" if !(1..=3).contains(&v) => Err(bad()),
            "zoom_to" if !(ZOOM_MIN..=ZOOM_MAX).contains(&v) => Err(bad()),
            "f_point" if !(10..=220).contains(&v) => Err(bad()),
            "preset_speed" => self.keep(|m| m.speed = n),
            "zoom_to" => {
                if !self.online() {
                    return Some(err("Camera đang mất kết nối."));
                }
                self.slide_to(v);
                Ok(())
            }
            "f_point" => self.cgi.read("iris").and_then(|got| {
                // the F-number, times ten, that the camera shows at this moment
                self.learn(&got);
                let p = FPoint { iris: got["iris"], f: v as f64 / 10.0 };
                self.keep(|m| {
                    // a new point replaces those that contradict it
                    m.f_points.retain(|o| o.iris > p.iris + 10 && o.f < p.f || o.iris < p.iris - 10 && o.f > p.f);
                    m.f_points.push(p);
                })
            }),
            "f_reset" => self.keep(|m| m.f_points.clear()),
            "lens_stop" => {
                self.halt();
                let a = self.cgi.write("zoom", 50).map(|_| ());
                a.and(self.stop_focus())
            }
            "preset_clear" => {
                self.halt();
                let mut s = self.s.get();
                if s.at_preset == n {
                    s.at_preset = 0;
                }
                drop(s);
                self.keep(|m| m.presets[n - 1] = Preset::default())
            }
            "preset_store" => {
                self.halt();
                self.position().and_then(|p| self.keep(|m| m.presets[n - 1] = p)).map(|_| self.s.get().at_preset = n)
            }
            "preset_recall" => match self.recall(n) {
                Err(Fail::Stopped) => Ok(()), // the operator took over
                r => r,
            },
            "auto_undo" => self.auto_undo(),
            "dyn_play" => self.play(n, false),
            "dyn_cue" => self.play(n, true),
            "dyn_clear" => {
                self.halt();
                self.moves.put(&self.key(), n, None, !self.trial)
            }
            _ => return None,
        })
    }

    fn keep(&self, f: impl FnOnce(&mut Memory)) -> Res<()> {
        self.book.change(&self.key(), !self.trial, f)
    }

    /// Reads where the lens is now.
    pub fn position(&self) -> Res<Preset> {
        let zoom = self.cgi.read("zoom_pos")?["zoom_pos"];
        if zoom < ZOOM_MIN {
            return err("Camera chưa báo vị trí zoom nên chưa lưu được preset.");
        }
        Ok(Preset {
            zoom,
            focus: self.cgi.read("focus_pos").map_or(0, |v| v["focus_pos"]),
            af: self.cgi.read("af").is_ok_and(|v| v["af"] == 1),
        })
    }

    /// Brings the lens to a stored position. The focus is set at once, as the camera can be told a position. It cannot
    /// for the zoom, which is driven there: see zoom_to.
    fn recall(self: &Arc<Self>, n: usize) -> Res<()> {
        let p = self.book.of(&self.key()).presets[n - 1];
        if p.zoom == 0 {
            return err(format!("Preset {n} chưa lưu gì. Bấm STORE rồi bấm số {n} để lưu."));
        }
        let (tok, _g) = self.begin(Duration::from_secs(40))?;
        {
            let mut s = self.s.get();
            (s.moving, s.at_preset) = (n, 0);
            s.busy += 1; // the usual reading pauses, so that the zoom is watched closely
        }
        let go = || -> Res<()> {
            if !p.af && p.focus != 0 && self.cgi.read("af").is_ok_and(|a| a["af"] == 1) {
                self.learn(&self.cgi.write("af", 0)?);
            }
            self.zoom_to(&tok, &|| p.zoom, TOP[self.book.of(&self.key()).speed])?;
            if p.af {
                self.learn(&self.cgi.write("af", 1)?);
            } else if p.focus != 0 {
                tok.check()?;
                self.learn(&self.cgi.write("focus_pos", p.focus.clamp(ZOOM_MIN, FOCUS_MAX))?);
            }
            Ok(())
        };
        let r = go();
        let mut s = self.s.get();
        s.busy -= 1;
        s.epoch += 1;
        s.moving = 0;
        if r.is_ok() && !tok.off() {
            s.at_preset = n;
        }
        r
    }

    /// Sends the zoom to a position in the background; a newer position redirects it on the way.
    fn slide_to(self: &Arc<Self>, v: i32) {
        self.zoom_goal.store(v, Ordering::SeqCst);
        {
            let mut s = self.s.get();
            s.at_preset = 0;
            if s.sliding {
                return;
            }
            s.sliding = true;
        }
        let c = self.clone();
        spawn(move || {
            let mut r = Ok(());
            if let Ok((tok, _g)) = c.begin(Duration::from_secs(60)) {
                c.s.get().busy += 1;
                loop {
                    let goal = c.goal();
                    r = c.zoom_to(&tok, &|| c.goal(), TOP[c.book.of(&c.key()).speed]);
                    let mut s = c.s.get();
                    if r.is_err() || c.goal() == goal || (c.goal() - s.vals.get("zoom_pos").copied().unwrap_or(0)).abs() <= 3 * CLOSE {
                        s.busy -= 1;
                        s.epoch += 1;
                        s.sliding = false;
                        break;
                    } // else redirected at the last moment
                }
            } else {
                c.s.get().sliding = false;
            }
            if let Err(e) = r {
                c.grumble(&e);
            }
        });
    }

    /// Whatever happens, the zoom must not run on.
    pub fn stop_zoom(&self) {
        for _ in 0..3 {
            if self.cgi.write("zoom", 50).is_ok() {
                return;
            }
        }
    }

    /// Drives the zoom to a position, which may change on the way. The camera only knows speeds, and how fast a speed
    /// is depends on the lens, so that is measured as it goes. The zoom slows down as it comes near, stops, and is
    /// then nudged into place with short pushes of known length.
    pub fn zoom_to(&self, tok: &Token, target: &dyn Fn() -> i32, top: i32) -> Res<()> {
        let r = self.drive_zoom(tok, target, top);
        self.stop_zoom();
        r
    }

    fn drive_zoom(&self, tok: &Token, target: &dyn Fn() -> i32, top: i32) -> Res<()> {
        const STUCK: &str = "Zoom không chạy. Kiểm tra camera có cho zoom từ xa không.";
        let drive = |last: &mut i32, speed: i32| -> Res<()> {
            if speed == *last {
                return Ok(());
            }
            if speed != 0 {
                tok.check()?; // never start again after a stop
            }
            *last = speed;
            self.cgi.write("zoom", 50 + speed).map(|_| ())
        };
        let look = || -> Res<(i32, Instant)> {
            tok.check()?;
            let v = self.cgi.read("zoom_pos")?;
            self.learn(&v);
            Ok((v["zoom_pos"], Instant::now()))
        };
        let settle = || -> Res<i32> {
            let mut p = look()?.0; // the position once the lens has come to rest
            for _ in 0..6 {
                let q = look()?.0;
                if q == p {
                    break;
                }
                p = q;
            }
            Ok(p)
        };
        let mut last = 0; // the speed now set, negative for wide
        let mut rate = 20.0; // positions a second for each step of speed, as last measured
        let mut floor = 1; // the lowest speed that moves this lens
        let measure = |rate: &mut f64, moved: i32, seconds: f64, speed: f64| {
            let r = moved as f64 / seconds / speed;
            if r > 0.0 {
                *rate = (0.4 * *rate + 0.6 * r).clamp(1.0, 400.0);
            }
        };
        loop {
            // the long way
            let (mut pos, mut at) = look()?;
            let (mut goal, mut side, mut still) = (target(), 0, 0);
            loop {
                let t = target();
                if t != goal {
                    (goal, side) = (t, 0);
                }
                let off = goal - pos;
                let speed = top.min((off.abs() as f64 / (rate * 0.7)) as i32);
                if speed < floor || side * off < 0 {
                    break; // near enough for short pushes
                }
                side = off.signum();
                let before = last;
                drive(&mut last, speed * side)?;
                let (p, t) = look()?;
                if p != pos {
                    still = 0;
                    measure(&mut rate, (p - pos).abs(), (t - at).as_secs_f64(), (before.abs() + speed) as f64 / 2.0);
                } else {
                    still += 1;
                    if still > 2 {
                        (floor, still) = (speed + 2, 0);
                        if floor > 25 {
                            return err(STUCK);
                        }
                    }
                }
                (pos, at) = (p, t);
            }
            drive(&mut last, 0)?;
            pos = settle()?;
            let (mut moved, mut tries) = (false, 0);
            while target() == goal {
                let off = goal - pos;
                // some lenses cannot be driven finer; under half a percent of the range is not seen
                if off.abs() <= if tries > 8 { 3 * CLOSE } else { CLOSE } {
                    return Ok(());
                }
                if tries > 16 {
                    return err("Zoom không dừng đúng vị trí. Thử lại hoặc chọn tốc độ chậm hơn.");
                }
                tries += 1;
                let far = off.abs() as f64;
                let speed = floor.max(top.min((far / (rate * 0.3) + 0.5) as i32));
                let long = (far / (rate * speed as f64)).clamp(0.12, 1.2);
                let begun = Instant::now();
                drive(&mut last, speed * off.signum())?;
                let begun = begun + begun.elapsed() / 2;
                tok.wait((begun + Duration::from_secs_f64(long)).saturating_duration_since(Instant::now()));
                drive(&mut last, 0)?;
                let ran = begun.elapsed().as_secs_f64();
                let p = settle()?;
                let d = (p - pos) * off.signum();
                if d > 0 {
                    moved = true;
                    measure(&mut rate, d, ran, speed as f64);
                } else {
                    floor += 2;
                    if floor > 30 && !moved {
                        return err(STUCK);
                    }
                }
                pos = p;
            }
        }
    }
}
