//! Dynamic presets: a recorded camera action. Points in time hold what the zoom, focus, iris, gain and so on should be
//! then, and the camera is taken smoothly from each point to the next.
//!
//! The camera accepts one command about every 130 ms, for everything together. Focus, iris and gain are sent as
//! positions, as often as there is room. The zoom only knows speeds, so it is steered: its position is read again and
//! again, and the speed corrected.
use crate::camera::Camera;
use crate::lens::*;
use crate::util::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Channel {
    pub id: &'static str,
    pub name: &'static str,
    pub min: i32,
    pub max: i32,
}
pub const ZOOM: usize = 0;
pub const FOCUS: usize = 1;
pub const IRIS: usize = 2;
pub const GAIN: usize = 3;
pub const CHANNELS: &[Channel] = &[
    Channel { id: "zoom_pos", name: "ZOOM", min: ZOOM_MIN, max: ZOOM_MAX },
    Channel { id: "focus_pos", name: "FOCUS", min: ZOOM_MIN, max: FOCUS_MAX },
    Channel { id: "iris", name: "IRIS", min: 0, max: 1023 },
    Channel { id: "gain", name: "GAIN", min: -6, max: 42 },
    Channel { id: "m_ped", name: "M.PED", min: 0x800 - 200, max: 0x800 + 200 },
    Channel { id: "r_gain", name: "R GAIN", min: 0x800 - 200, max: 0x800 + 200 },
    Channel { id: "b_gain", name: "B GAIN", min: 0x800 - 200, max: 0x800 + 200 },
];
pub const CH: usize = 7;
pub const MAX_KEYS: usize = 200;
pub const MAX_TIME: f64 = 600.0;

fn yes() -> bool {
    true
}

/// A point in time. A channel without a value stays as it was at the point before.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Debug)]
pub struct Key {
    pub t: f64, // seconds
    #[serde(default)]
    pub v: [Option<i32>; CH],
    #[serde(default = "yes")]
    pub smooth: bool, // the way to this point starts and ends gently rather than at an even speed
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Debug)]
pub struct Move {
    pub name: String,
    pub keys: Vec<Key>,
}

impl Move {
    pub fn total(&self) -> f64 {
        self.keys.last().map_or(0.0, |k| k.t)
    }
    pub fn uses(&self, c: usize) -> bool {
        self.keys.iter().any(|k| k.v[c].is_some())
    }
    pub fn check(&self) -> Res<()> {
        if self.keys.is_empty() || (0..CH).all(|c| !self.uses(c)) {
            return err("Dynamic preset chưa có điểm nào.");
        }
        let fits = |k: &Key| k.t.is_finite() && (0.0..=MAX_TIME).contains(&k.t) && k.v.iter().zip(CHANNELS).all(|(v, c)| v.is_none_or(|v| (c.min..=c.max).contains(&v)));
        if self.keys.len() > MAX_KEYS || !self.keys.iter().all(fits) || self.keys.windows(2).any(|w| w[1].t < w[0].t) {
            return err("Dynamic preset có điểm không hợp lệ.");
        }
        Ok(())
    }
}

/// A move with every value filled in, ready to be asked for any moment.
pub struct Curves {
    t: Vec<f64>,
    smooth: Vec<bool>,
    v: [Vec<f64>; CH],
    m: [Vec<f64>; CH], // slopes at the points
    pub uses: [bool; CH],
}

impl Curves {
    /// start is where the camera is now. It counts where the move does not say, and for a move whose first point is
    /// later than 0 it is where the move begins.
    pub fn new(mv: &Move, start: &[f64; CH]) -> Curves {
        let lead = mv.keys.first().is_some_and(|k| k.t > 0.0);
        let mut c = Curves { t: vec![], smooth: vec![], v: Default::default(), m: Default::default(), uses: std::array::from_fn(|i| mv.uses(i)) };
        if lead {
            c.t.push(0.0);
            c.smooth.push(true);
        }
        c.t.extend(mv.keys.iter().map(|k| k.t));
        c.smooth.extend(mv.keys.iter().map(|k| k.smooth));
        for i in 0..CH {
            let mut now = start[i];
            if lead {
                c.v[i].push(now);
            }
            for k in &mv.keys {
                now = k.v[i].map_or(now, |v| v as f64);
                c.v[i].push(now);
            }
            // Slopes after Fritsch and Carlson: the way is smooth through a point, but rests at a turn or a hold and
            // never swings past a value that was set.
            let n = c.t.len();
            let d: Vec<f64> = (1..n).map(|k| (c.v[i][k] - c.v[i][k - 1]) / (c.t[k] - c.t[k - 1]).max(1e-6)).collect();
            c.m[i] = vec![0.0; n];
            for k in 1..n.saturating_sub(1) {
                if d[k - 1] * d[k] > 0.0 {
                    let (h0, h1) = (c.t[k] - c.t[k - 1], c.t[k + 1] - c.t[k]);
                    let (w0, w1) = (2.0 * h1 + h0, h1 + 2.0 * h0);
                    c.m[i][k] = (w0 + w1) / (w0 / d[k - 1] + w1 / d[k]);
                }
            }
        }
        c
    }
    pub fn at(&self, c: usize, t: f64) -> f64 {
        let v = &self.v[c];
        if t <= self.t[0] {
            return v[0];
        }
        let Some(k) = self.t.iter().position(|&x| x > t) else { return v[v.len() - 1] };
        let (a, b, h) = (v[k - 1], v[k], self.t[k] - self.t[k - 1]);
        let x = (t - self.t[k - 1]) / h;
        if !self.smooth[k] {
            return a + (b - a) * x;
        }
        let (x2, x3) = (x * x, x * x * x);
        (2.0 * x3 - 3.0 * x2 + 1.0) * a + (x3 - 2.0 * x2 + x) * h * self.m[c][k - 1] + (3.0 * x2 - 2.0 * x3) * b + (x3 - x2) * h * self.m[c][k]
    }
    pub fn total(&self) -> f64 {
        self.t[self.t.len() - 1]
    }
}

/// How fast each zoom speed of a lens really is, in positions a second, as far as it has been seen.
#[derive(Clone, Default, Serialize, Deserialize, Debug)]
pub struct Rates(BTreeMap<i32, f64>);

impl Rates {
    pub fn of(&self, speed: i32) -> f64 {
        let s = speed.abs();
        if s == 0 {
            return 0.0;
        }
        let below = self.0.range(..=s).next_back().map(|(k, v)| (*k as f64, *v)).unwrap_or((0.0, 0.0));
        let above = self.0.range(s..).next().map(|(k, v)| (*k as f64, *v));
        let x = s as f64;
        match above {
            Some((k, v)) if k > below.0 => below.1 + (v - below.1) * (x - below.0) / (k - below.0),
            Some((_, v)) => v,
            None if below.1 > 0.0 => below.1 * x / below.0,
            None => 20.0 * (x - below.0).max(0.0), // nothing known: a guess that the first readings put right
        }
    }
    /// The speed that comes nearest to a velocity, of those that move the lens at all.
    pub fn speed(&self, v: f64) -> i32 {
        (1..=49).filter(|&s| self.of(s) > 0.5).min_by(|&a, &b| (self.of(a) - v).abs().total_cmp(&(self.of(b) - v).abs())).unwrap_or(49)
    }
    fn saw(&mut self, speed: i32, v: f64) {
        let v = v.clamp(0.0, 20000.0);
        let e = self.0.entry(speed.abs()).or_insert(v);
        *e = if *e == 0.0 { v } else { 0.6 * *e + 0.4 * v };
    }
    /// The highest velocity, once it has been measured.
    pub fn top(&self) -> Option<f64> {
        self.0.keys().next_back().filter(|k| **k >= 15).map(|_| self.of(49))
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Shelf {
    moves: Vec<Option<Move>>,
    rates: Rates,
}

/// Keeps the dynamic presets of every camera, by address, in a file beside the settings.
pub struct Moves {
    path: Option<PathBuf>,
    all: Mutex<BTreeMap<String, Shelf>>,
}

impl Moves {
    pub fn new(path: Option<PathBuf>) -> Arc<Moves> {
        Arc::new(Moves { all: Mutex::new(path.as_deref().map(load).unwrap_or_default()), path })
    }
    pub fn of(&self, key: &str, n: usize) -> Option<Move> {
        self.all.get().get(key).and_then(|s| s.moves.get(n - 1).cloned().flatten())
    }
    pub fn names(&self, key: &str) -> Vec<String> {
        let all = self.all.get();
        let m = all.get(key).map(|s| s.moves.as_slice()).unwrap_or(&[]);
        (0..PRESETS).map(|i| m.get(i).and_then(|m| m.as_ref()).map_or(String::new(), |m| if m.name.is_empty() { format!("D{}", i + 1) } else { m.name.clone() })).collect()
    }
    pub fn rates(&self, key: &str) -> Rates {
        self.all.get().get(key).map(|s| s.rates.clone()).unwrap_or_default()
    }
    pub fn put(&self, key: &str, n: usize, m: Option<Move>, keep: bool) -> Res<()> {
        self.change(key, keep, |s| {
            s.moves.resize(PRESETS, None);
            s.moves[n - 1] = m;
        })
    }
    fn change(&self, key: &str, keep: bool, f: impl FnOnce(&mut Shelf)) -> Res<()> {
        let mut all = self.all.get();
        f(all.entry(key.into()).or_default());
        if let (Some(p), true) = (&self.path, keep) {
            save(p, &serde_json::to_vec_pretty(&*all).unwrap()).map_err(|e| Fail::Other(format!("Không lưu được dynamic preset: {e}")))?;
        }
        Ok(())
    }
}

/// How far a dynamic preset has come.
#[derive(Clone, Serialize, PartialEq, Debug)]
pub struct Progress {
    pub n: usize,
    pub cue: bool, // still going to the first point
    pub t: f64,
    pub total: f64,
}

impl Camera {
    /// Runs a dynamic preset in the background, or only goes to its first point.
    pub fn play(self: &Arc<Self>, n: usize, cue: bool) -> Res<()> {
        let Some(mv) = self.moves.of(&self.key(), n) else {
            return err(format!("D{n} chưa có gì. Bấm EDIT để tạo dynamic preset."));
        };
        self.play_move(n, mv, cue)
    }

    pub fn play_move(self: &Arc<Self>, n: usize, mv: Move, cue: bool) -> Res<()> {
        mv.check()?;
        if !self.online() {
            return err("Camera đang mất kết nối.");
        }
        let c = self.clone();
        spawn(move || {
            let Ok((tok, _g)) = c.begin(Duration::from_secs(MAX_TIME as u64 + 120)) else { return };
            {
                let mut s = c.s.get();
                s.play = Some(Progress { n, cue: true, t: 0.0, total: mv.total() });
                s.at_preset = 0;
                s.busy += 1; // the usual reading pauses: the move needs all the room there is
            }
            let r = Player { c: &c, tok: &tok, rates: c.moves.rates(&c.key()), sent: [i32::MIN; CH] }.run(&mv, cue);
            let mut s = c.s.get();
            s.busy -= 1;
            s.epoch += 1;
            s.play = None;
            drop(s);
            match r {
                Err(e) => c.grumble(&e),
                Ok(Some(note)) => c.grumble(&Fail::Other(note)),
                Ok(None) => {}
            }
        });
        Ok(())
    }
}

struct Player<'a> {
    c: &'a Arc<Camera>,
    tok: &'a Token,
    rates: Rates,
    sent: [i32; CH], // what the camera has been told last
}

/// A zoom drive under way.
struct Zoom {
    speed: i32,                        // signed
    set_at: Instant,                   // when that speed took effect
    stop_at: Option<Instant>,          // when a push of known length has to end
    last: Option<(f64, Instant)>,      // the last reading
    push: Option<(i32, f64, f64)>,     // a push just made: speed, position before, seconds
}

/// From sending a command to its effect, roughly; also the pause between commands.
const DELAY: f64 = 0.16;
/// Positions are sent this much ahead: a command takes time, and then holds until the next one.
const LEAD: f64 = 0.28;

impl Player<'_> {
    fn run(&mut self, mv: &Move, cue: bool) -> Res<Option<String>> {
        let cgi = &self.c.cgi;
        // Hand over from the camera's own automatics, which would fight against the move.
        if mv.uses(FOCUS) && cgi.read("af").is_ok_and(|v| v["af"] == 1) {
            self.c.learn(&cgi.write("af", 0)?);
        }
        if mv.uses(IRIS) && cgi.read("iris_auto").is_ok_and(|v| v["iris_auto"] == 1) {
            self.c.learn(&cgi.write("iris_auto", 0)?);
        }
        if mv.uses(GAIN) && cgi.read("gain")?.get("agc") == Some(&1) {
            self.c.learn(&cgi.write("agc", 0)?);
        }
        let mut start = [0.0; CH];
        for (i, ch) in CHANNELS.iter().enumerate().filter(|(i, _)| mv.uses(*i)) {
            self.tok.check()?;
            let got = cgi.read(ch.id)?;
            self.c.learn(&got);
            let v = got.get(ch.id).copied().unwrap_or(ch.min);
            start[i] = v as f64;
            self.sent[i] = v;
        }
        let curves = Curves::new(mv, &start);
        let own = mv.keys[0].t <= 0.0;
        if own {
            for i in (FOCUS..CH).filter(|&i| curves.uses[i]) {
                self.send(i, curves.at(i, 0.0))?;
            }
            if curves.uses[ZOOM] {
                let z = curves.at(ZOOM, 0.0).round() as i32;
                if (z - start[ZOOM] as i32).abs() > CLOSE {
                    self.c.zoom_to(self.tok, &|| z, 49)?;
                }
            }
        }
        if cue {
            return Ok(None);
        }
        let r = self.steer(&curves);
        if curves.uses[ZOOM] {
            self.c.stop_zoom();
            let rates = self.rates.clone();
            let _ = self.c.moves.change(&self.c.key(), !self.c.trial, |s| s.rates = rates);
        }
        r
    }

    fn send(&mut self, i: usize, v: f64) -> Res<()> {
        let ch = &CHANNELS[i];
        let v = (v.round() as i32).clamp(ch.min, ch.max);
        if v == self.sent[i] {
            return Ok(());
        }
        self.tok.check()?;
        if i == GAIN {
            self.c.cgi.cam(&format!("OGU:{:02X}", v + 8))?; // without reading it back, to save time
        } else {
            self.c.cgi.write(ch.id, v)?;
        }
        self.sent[i] = v;
        self.c.learn(&values(ch.id, v));
        Ok(())
    }

    fn steer(&mut self, cv: &Curves) -> Res<Option<String>> {
        let total = cv.total();
        let begun = Instant::now();
        let clock = |t: Instant| t.saturating_duration_since(begun).as_secs_f64();
        let others = (FOCUS..CH).any(|i| cv.uses[i]);
        let mut z = Zoom { speed: 0, set_at: begun, stop_at: None, last: None, push: None };
        let (mut look_at, mut lag, mut arrived, mut failed) = (begun, 0.0f64, !cv.uses[ZOOM], 0);
        loop {
            self.tok.check()?;
            let now = Instant::now();
            let t = clock(now);
            if let Some(p) = &mut self.c.s.get().play {
                (p.cue, p.t) = (false, (t.min(total) * 10.0).round() / 10.0);
            }
            // The most urgent thing first: ending a push in time.
            let r = if let Some(end) = z.stop_at.filter(|e| *e <= now + ms(190)) {
                self.tok.wait(end.saturating_duration_since(now));
                z.stop_at = None;
                look_at = Instant::now() + ms(40);
                self.zoom(&mut z, 0)
            } else if cv.uses[ZOOM] && z.stop_at.is_none() && now >= look_at {
                let r = self.zoom_step(&mut z, cv, &clock, &mut lag);
                look_at = Instant::now() + if others { ms(300) } else { ms(120) };
                r.map(|a| arrived = a)
            } else if let Some(i) = self.behind(cv, t + LEAD) {
                self.send(i, cv.at(i, t + LEAD))
            } else if t > total && (arrived || t > total + 5.0) {
                break;
            } else {
                self.tok.wait(ms(15));
                Ok(())
            };
            match r {
                Ok(()) => failed = 0,
                Err(Fail::Stopped) => return Err(Fail::Stopped),
                Err(e) => {
                    failed += 1; // one lost command must not end the move
                    if failed >= 3 {
                        return Err(e);
                    }
                }
            }
        }
        let range = (ZOOM_MAX - ZOOM_MIN) as f64;
        Ok((lag > 0.06 * range).then(|| format!("Đã chạy xong, nhưng zoom có lúc chậm hơn kịch bản {:.0}%. Hãy cho đoạn zoom đó thêm thời gian.", lag / range * 100.0)))
    }

    /// The channel furthest from where it should be, measured against its range.
    fn behind(&self, cv: &Curves, t: f64) -> Option<usize> {
        let off = |i: usize| (cv.at(i, t).round() - self.sent[i] as f64).abs() / (CHANNELS[i].max - CHANNELS[i].min) as f64;
        (FOCUS..CH).filter(|&i| cv.uses[i] && off(i) > 1e-9).max_by(|&a, &b| off(a).total_cmp(&off(b)))
    }

    fn zoom(&self, z: &mut Zoom, speed: i32) -> Res<()> {
        if speed == z.speed {
            return Ok(());
        }
        if speed != 0 {
            self.tok.check()?;
        }
        self.c.cgi.write("zoom", 50 + speed)?;
        (z.speed, z.set_at) = (speed, Instant::now());
        Ok(())
    }

    /// Reads the zoom and corrects its speed. True once it rests where the move ends.
    fn zoom_step(&mut self, z: &mut Zoom, cv: &Curves, clock: &dyn Fn(Instant) -> f64, lag: &mut f64) -> Res<bool> {
        let got = self.c.cgi.read("zoom_pos")?;
        self.c.learn(&got);
        let at = Instant::now();
        let (p, t) = (got["zoom_pos"] as f64, clock(at));
        // What does this lens make of the speeds?
        let inside = p > (ZOOM_MIN + 8) as f64 && p < (ZOOM_MAX - 8) as f64;
        if let Some((speed, from, secs)) = z.push.take() {
            self.rates.saw(speed, (p - from) * speed.signum() as f64 / secs);
        } else if let Some((q, then)) = z.last
            && z.speed != 0
            && inside
            && then >= z.set_at + ms(60)
        {
            self.rates.saw(z.speed, (p - q) * z.speed.signum() as f64 / (at - then).as_secs_f64());
        }
        z.last = Some((p, at));
        *lag = lag.max((cv.at(ZOOM, t) - p).abs());

        let soon = p + z.speed.signum() as f64 * self.rates.of(z.speed) * DELAY; // where it will be when a command takes effect
        let t = t + DELAY;
        let (here, next, later) = (cv.at(ZOOM, t), cv.at(ZOOM, t + 0.4), cv.at(ZOOM, t + 1.0));
        let slowest = self.rates.of(self.rates.speed(0.0));
        if (later - here).abs() < 1.0 && (next - here).abs() < 1.0 {
            // At rest there: go to the spot, with the last bit as a push of known length.
            let off = later - soon;
            if off.abs() <= CLOSE as f64 {
                self.zoom(z, 0)?;
                return Ok(t > cv.total());
            }
            let s = self.rates.speed((off.abs() / 0.5).max(slowest));
            let secs = off.abs() / self.rates.of(s);
            if secs < 0.09 {
                self.zoom(z, 0)?; // the lens cannot be moved by so little
                return Ok(t > cv.total());
            }
            return self.push(z, s * off.signum() as i32, soon, secs).map(|_| false);
        }
        let off = here - soon;
        let v = (next - here) / 0.4 + off / 1.2;
        if v.abs() < 0.6 * slowest {
            // Slower than the lens can go: short pushes that keep up on average.
            if off.abs() > (0.2 * slowest).max(8.0) {
                return self.push(z, self.rates.speed(0.0) * off.signum() as i32, soon, off.abs() / slowest).map(|_| false);
            }
            return self.zoom(z, 0).map(|_| false);
        }
        let s = self.rates.speed(v.abs()) * v.signum() as i32;
        if (s - z.speed).abs() == 1 && off.abs() < 20.0 && s * z.speed > 0 {
            return Ok(false); // steady is better on air than exact
        }
        self.zoom(z, s).map(|_| false)
    }

    fn push(&self, z: &mut Zoom, speed: i32, from: f64, secs: f64) -> Res<()> {
        let turned = z.speed == 0;
        self.zoom(z, speed)?;
        let secs = secs.min(1.0);
        z.stop_at = Some(Instant::now() + Duration::from_secs_f64(secs));
        if turned && secs < 0.99 {
            z.push = Some((speed, from, secs));
        }
        Ok(())
    }
}
