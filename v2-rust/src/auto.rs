//! AUTO: exposure and colour from what the camera sees. MATCH: the same, with another camera as the example.
//!
//! How strongly a setting acts on the picture is not in the camera's documents. So every correction is made in steps:
//! change a little, look at the picture again, learn from it, go on until it fits.
use crate::camera::Camera;
use crate::copy::copy_ids;
use crate::discover::from_ndi;
use crate::gfx::Pic;
use crate::lens::f_number;
use crate::native_scope::Levels;
use crate::params::*;
use crate::scope::{Feed, Scopes};
use crate::util::*;
use serde::Serialize;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// What the panels show of it.
#[derive(Clone, Default, Serialize, PartialEq, Debug)]
pub struct AutoState {
    pub running: bool,
    pub text: String, // what it is doing, or how it ended; empty some time after the end
    pub undo: bool,   // there is something to take back
}

/// Kept with the camera.
#[derive(Default)]
pub struct Auto {
    running: bool,
    text: String,
    until: Option<Instant>,
    before: Values, // settings as they were before the last run
}
impl Auto {
    pub fn running(&self) -> bool {
        self.running
    }
    pub fn state(&self) -> AutoState {
        let old = !self.running && self.until.is_none_or(|t| t < Instant::now());
        AutoState { running: self.running, text: if old { String::new() } else { self.text.clone() }, undo: !self.running && !self.before.is_empty() }
    }
}

// ---- looking at a picture ----------------------------------------------

static FACES: LazyLock<Mutex<Box<dyn rustface::Detector>>> = LazyLock::new(|| {
    let model = rustface::read_model(include_bytes!("../assets/face.bin").as_slice()).expect("the face model is part of the program");
    let mut d = rustface::create_detector_with_model(model);
    d.set_min_face_size(24);
    d.set_score_thresh(3.0);
    d.set_pyramid_scale_factor(0.8);
    d.set_slide_window_step(3, 3);
    Mutex::new(d)
});

/// Where there are faces: x, y, width, height.
pub fn faces(l: &Levels) -> Vec<[usize; 4]> {
    // Stretched to the full range, so that dark and flat pictures work as well.
    let mut s: Vec<f32> = l.y.iter().step_by(7).copied().collect();
    s.sort_by(f32::total_cmp);
    let (lo, hi) = (s[s.len() / 50], s[s.len() - 1 - s.len() / 50]);
    let k = 255.0 / (hi - lo).max(8.0);
    let grey: Vec<u8> = l.y.iter().map(|v| ((v - lo) * k).clamp(0.0, 255.0) as u8).collect();
    let found = FACES.get().detect(&rustface::ImageData::new(&grey, l.w as u32, l.h as u32));
    found
        .iter()
        .map(|f| f.bbox())
        .filter_map(|b| {
            let (x, y) = (b.x().max(0) as usize, b.y().max(0) as usize);
            let (w, h) = ((b.width() as usize).min(l.w.saturating_sub(x)), (b.height() as usize).min(l.h.saturating_sub(y)));
            (w >= 12 && h >= 12).then_some([x, y, w, h])
        })
        .collect()
}

/// A colour in percent of each channel.
type Rgb = [f32; 3];

/// What matters of a picture.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    pub skin: Option<Rgb>,    // of the faces
    pub neutral: Option<Rgb>, // of what seems to be white or grey
    pub mean: Rgb,
    pub black: Rgb, // of the darkest parts
    pub white: f32, // the level that only the brightest hundredth exceeds
}

fn mean(l: &Levels, ids: &[usize]) -> Rgb {
    let n = ids.len().max(1) as f32;
    let f = |a: &[f32]| ids.iter().map(|&i| a[i]).sum::<f32>() / n;
    [f(&l.r), f(&l.g), f(&l.b)]
}
fn luma(c: Rgb) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}
/// The logarithm of red and of blue against green.
fn ratio(c: Rgb) -> [f32; 2] {
    let g = c[1].max(1.0);
    [(c[0].max(1.0) / g).ln(), (c[2].max(1.0) / g).ln()]
}

pub fn study(l: &Levels) -> Look {
    let n = l.y.len();
    let mut by: Vec<usize> = (0..n).collect();
    by.sort_by(|&a, &b| l.y[a].total_cmp(&l.y[b]));

    // Skin: cheeks and nose of every face, without the brightest and darkest parts, which are shine, eyes and shade.
    let mut skin = vec![];
    for [x, y, w, h] in faces(l) {
        let mut p: Vec<usize> = (y + h * 35 / 100..y + h * 75 / 100).flat_map(|v| (x + w * 25 / 100..x + w * 75 / 100).map(move |u| v * l.w + u)).collect();
        p.sort_by(|&a, &b| l.y[a].total_cmp(&l.y[b]));
        skin.extend_from_slice(&p[p.len() / 4..p.len() * 9 / 10]);
    }

    // Neutral: the largest group of colours near grey. It is looked for around grey, then around where it was found.
    let bright: Vec<(usize, [f32; 2])> = (0..n).filter(|&i| l.y[i] > 18.0 && l.r[i].max(l.g[i]).max(l.b[i]) < 98.0).map(|i| (i, ratio([l.r[i], l.g[i], l.b[i]]))).collect();
    let (mut at, mut near) = ([0.0f32; 2], vec![]);
    for reach in [0.38f32, 0.3, 0.22, 0.16, 0.12, 0.12] {
        near = bright.iter().filter(|(_, r)| (r[0] - at[0]).hypot(r[1] - at[1]) < reach).map(|x| x.0).collect::<Vec<_>>();
        if near.is_empty() {
            break;
        }
        at = ratio(mean(l, &near));
    }
    Look {
        skin: (skin.len() >= 40).then(|| mean(l, &skin)),
        neutral: (near.len() * 50 >= n).then(|| mean(l, &near)),
        mean: mean(l, &by),
        black: mean(l, &by[..n.div_ceil(50)]),
        white: l.y[by[n - 1 - n / 100]],
    }
}

/// The colour of the same strength on the skin line of the vectorscope, which skin of every complexion lies near.
fn on_skin_line(c: Rgb) -> Rgb {
    let y = luma(c);
    let (cb, cr) = ((c[2] - y) / 1.8556, (c[0] - y) / 1.5748);
    let size = (cb.hypot(cr) / y.max(5.0)).clamp(0.12, 0.42) * y;
    let (cb, cr) = (-0.545 * size, 0.839 * size);
    let (r, b) = (y + 1.5748 * cr, y + 1.8556 * cb);
    [r, (y - 0.2126 * r - 0.0722 * b) / 0.7152, b]
}

/// Takes pictures of one camera: straight from its NDI stream if that can be had, else its own preview.
struct Eye<'a> {
    c: &'a Camera,
    ndi: Option<Arc<Feed>>,
}
fn stream(c: &Camera, s: &Arc<Scopes>) -> Option<Arc<Feed>> {
    let end = Instant::now() + ms(2500);
    loop {
        s.ndi(false);
        if let Some((name, _)) = s.known().iter().find(|(n, a)| from_ndi(n, a).is_some_and(|f| f.host == c.cfg.host)) {
            return s.open(&format!("ndi:{name}")).ok();
        }
        if s.missing() || Instant::now() > end {
            return None;
        }
        std::thread::sleep(ms(200));
    }
}
impl Eye<'_> {
    /// A picture taken after everything that has been set so far.
    fn look(&self, tok: &Token) -> Res<Levels> {
        tok.check()?;
        let Some(f) = &self.ndi else {
            tok.wait(ms(1100)); // the camera renews its preview about once a second
            tok.check()?;
            let p = Pic::decode(&self.c.cgi.snapshot()?).ok_or(Fail::Other("Camera không trả về ảnh.".into()))?;
            return Ok(Levels::rgb(&p));
        };
        let from = Instant::now() + ms(650);
        let (mut seq, end) = (0, Instant::now() + ms(6000));
        loop {
            tok.check()?;
            if let Some(fr) = f.next(seq)? {
                seq = fr.seq;
                if Instant::now() > from {
                    return Ok(Levels::yuv(&fr));
                }
            }
            if Instant::now() > end {
                return err("Không nhận được hình NDI của camera.");
            }
        }
    }
}

// ---- correcting --------------------------------------------------------

/// What the picture should become.
#[derive(Clone, Copy)]
enum Aim {
    Good,            // AUTO
    Like(Look, bool), // MATCH, and whether by the faces
}

struct Job<'a> {
    c: &'a Arc<Camera>,
    tok: &'a Token,
    eye: Eye<'a>,
    notes: Vec<String>,
}

/// Learns how strongly a setting acts, from one step to the next.
struct Slope {
    k: f32,
    lo: f32,
    hi: f32,
    last: Option<(f32, f32)>, // setting, reading
}
impl Slope {
    fn new(k: f32, lo: f32, hi: f32) -> Slope {
        Slope { k, lo, hi, last: None }
    }
    /// Takes note of a reading, and gives the change of the setting that should bring the reading by off.
    fn step(&mut self, set: f32, reading: f32, off: f32) -> f32 {
        if let Some((s, r)) = self.last
            && (set - s).abs() > 0.5
        {
            let k = (reading - r) / (set - s);
            self.k = if k.is_finite() { (0.4 * self.k + 0.6 * k).clamp(self.lo, self.hi) } else { self.k };
        }
        self.last = Some((set, reading));
        off / self.k
    }
}

const PED: i32 = 100;
const GAINS: i32 = 200;

impl Job<'_> {
    fn say(&self, t: &str) {
        self.c.s.get().auto.text = t.into();
    }
    fn get(&self, id: &str) -> Res<i32> {
        let v = self.c.cgi.read(id)?;
        self.c.learn(&v);
        v.get(id).copied().ok_or(Fail::Other(format!("Camera chưa báo {}.", crate::copy::name_of(id))))
    }
    /// Writes a setting, remembering what it was before the run.
    fn put(&self, id: &str, was: i32, v: i32) -> Res<()> {
        self.tok.check()?;
        if v == was {
            return Ok(());
        }
        self.c.s.get().auto.before.entry(id.into()).or_insert(was);
        let got = self.c.cgi.write(id, v)?;
        let mut s = self.c.s.get();
        s.epoch += 1;
        s.vals.extend(got);
        Ok(())
    }

    fn see(&self, face: bool) -> Res<Look> {
        for i in 0..5 {
            let k = study(&self.eye.look(self.tok)?);
            if !face || k.skin.is_some() {
                return Ok(k);
            }
            if i == 0 {
                self.say("Đang chờ thấy lại khuôn mặt");
            }
        }
        err("Không còn thấy khuôn mặt nên đã dừng giữa chừng. Bấm lại khi người đã đứng yên.")
    }

    /// Brings the brightness where it should be, by the iris first and the gain after that.
    fn expose(&mut self, aim: Aim, face: bool) -> Res<Look> {
        if self.get("iris_auto")? == 1 {
            self.put("iris_auto", 1, 0)?;
        }
        let g = self.c.cgi.read("gain")?;
        if g.get("agc") == Some(&1) {
            self.put("agc", 1, 0)?;
        }
        let (mut iris, mut gain) = (self.get("iris")?, self.get("gain")?);
        let most = gain.max(12);
        let points = self.c.book.of(&self.c.key()).f_points;
        let zoom = self.c.cgi.read("zoom_pos").ok().and_then(|v| v.get("zoom_pos").copied()).unwrap_or(0);
        let stops = |v: i32| -2.0 * (f_number(v.max(1), zoom, &points) as f32).log2();
        let closed = (1..1023).find(|&v| stops(v) >= -2.0 * 11f32.log2()).unwrap_or(60);
        let mut how = Slope::new(0.32, 0.08, 0.8); // of the logarithm of a level, for each stop of light
        let mut k = self.see(face)?;
        for _ in 0..8 {
            let (now, off, close) = match aim {
                // Faces may be of any complexion: they are brought into a range, not to one level.
                Aim::Good if face => {
                    let y = luma(k.skin.unwrap());
                    (y, (y.clamp(48.0, 62.0) / y.max(2.0)).ln(), 0.02)
                }
                Aim::Good => (k.white, (k.white.clamp(82.0, 92.0) / k.white.max(2.0)).ln(), 0.02),
                Aim::Like(r, by) => {
                    let f = |l: &Look| if by { luma(l.skin.unwrap()) } else { luma(l.mean) };
                    (f(&k), (f(&r).max(2.0) / f(&k).max(2.0)).ln(), 0.025)
                }
            };
            if off.abs() <= close {
                break;
            }
            let light = stops(iris) + gain as f32 / 6.0;
            let mut d = how.step(light, now.max(2.0).ln(), off).clamp(-2.0, 2.0);
            // Too bright with gain on: that goes first, as it only adds noise.
            let (mut to_iris, mut to_gain) = (iris, gain);
            if d < 0.0 && gain > 0 {
                let take = ((-d * 6.0).round() as i32).min(gain);
                to_gain -= take;
                d += take as f32 / 6.0;
            }
            let want = stops(iris) + d;
            to_iris = if d.abs() < 0.04 { to_iris } else { (closed..=1023).min_by(|&a, &b| (stops(a) - want).abs().total_cmp(&(stops(b) - want).abs())).unwrap() };
            let left = want - stops(to_iris);
            if left > 0.15 {
                to_gain = (to_gain + (left * 6.0).round() as i32).min(most);
            }
            if (to_iris, to_gain) == (iris, gain) {
                self.notes.push(if off > 0.0 { "vẫn hơi tối, iris và gain đã hết mức, cần thêm ánh sáng" } else { "vẫn hơi sáng, hãy bật thêm ND" }.into());
                break;
            }
            self.put("iris", iris, to_iris)?;
            self.put("gain", gain, to_gain)?;
            (iris, gain) = (to_iris, to_gain);
            k = self.see(face)?;
        }
        Ok(k)
    }

    /// The colour to correct and what it should be.
    fn colour(aim: Aim, face: bool, k: &Look) -> Option<(Rgb, Rgb)> {
        match aim {
            Aim::Good if face => k.skin.map(|s| (s, on_skin_line(s))),
            Aim::Good => k.neutral.map(|n| (n, [n[1]; 3])),
            Aim::Like(r, true) => Some((k.skin?, r.skin?)),
            Aim::Like(r, false) => match (k.neutral, r.neutral) {
                (Some(a), Some(b)) => Some((a, b)),
                _ => Some((k.mean, r.mean)),
            },
        }
    }

    fn balance(&mut self, aim: Aim, face: bool, mut k: Look) -> Res<Look> {
        // A white balance that keeps moving by itself would undo everything.
        let mut wb = self.get("wb")?;
        if wb == 0 {
            self.put("wb", 0, 3)?;
            (wb, k) = (3, self.see(face)?);
            self.notes.push("đã chuyển WB từ ATW sang VAR".into());
        }
        // far off: the colour temperature first, where it can be set
        if wb == 3 && matches!(aim, Aim::Good) {
            let mut how = Slope::new(0.02, 0.002, 0.08);
            let mut done = 0.0;
            for _ in 0..7 {
                let Some((is, want)) = Self::colour(aim, face, &k) else { break };
                let (a, b) = (ratio(is), ratio(want));
                let (now, off) = (a[0] - a[1], (b[0] - b[1]) - (a[0] - a[1])); // red against blue: warm or cold
                if off.abs() < 0.07 {
                    break;
                }
                let n = (how.step(done, now, off).round() as i32).clamp(-10, 10);
                let was = self.get("kelvin")?;
                if n == 0 || was == 0 {
                    break;
                }
                self.tok.check()?;
                self.c.s.get().auto.before.entry("kelvin".into()).or_insert(was);
                self.c.learn(&self.c.cgi.write("kelvin_step", n)?);
                if self.get("kelvin")? == was {
                    break; // at the end of its range
                }
                done += n as f32;
                k = self.see(face)?;
            }
        }
        let (mut how, mut set) = ([Slope::new(0.0016, 0.0003, 0.008), Slope::new(0.0016, 0.0003, 0.008)], [self.get("r_gain")?, self.get("b_gain")?]);
        let mut full = false;
        for _ in 0..8 {
            let Some((is, want)) = Self::colour(aim, face, &k) else {
                self.notes.push("không thấy vùng trắng hoặc xám để cân trắng".into());
                return Ok(k);
            };
            let (a, b) = (ratio(is), ratio(want));
            let off = [b[0] - a[0], b[1] - a[1]];
            if off[0].abs() < 0.012 && off[1].abs() < 0.012 {
                full = false;
                break;
            }
            let mut moved = false;
            for i in 0..2 {
                if off[i].abs() < 0.006 {
                    continue;
                }
                let d = how[i].step(set[i] as f32, a[i], off[i]).clamp(-90.0, 90.0);
                let to = (set[i] + d.round() as i32).clamp(0x800 - GAINS, 0x800 + GAINS);
                full |= (to - 0x800).abs() == GAINS;
                if to != set[i] {
                    self.put(["r_gain", "b_gain"][i], set[i], to)?;
                    (set[i], moved) = (to, true);
                }
            }
            if !moved {
                break;
            }
            k = self.see(face)?;
        }
        if full {
            self.notes.push("R/B gain đã hết tầm, hãy đổi chế độ WB hoặc nhiệt màu rồi bấm lại".into());
        }
        Ok(k)
    }

    /// Brings the darkest parts to black without a tint, or to those of the example.
    fn blacks(&mut self, aim: Aim, face: bool, mut k: Look) -> Res<Look> {
        let (mut rb, mut m) = ([self.get("r_ped")?, self.get("b_ped")?], self.get("m_ped")?);
        let mut how = [Slope::new(0.08, 0.01, 0.4), Slope::new(0.08, 0.01, 0.4), Slope::new(0.05, 0.005, 0.3)];
        for _ in 0..6 {
            let b = k.black;
            if matches!(aim, Aim::Good) && (luma(b) > 16.0 || luma(b) < 0.3) {
                // Nothing in the picture is truly dark, or it has been cut off: there is nothing to measure.
                if luma(b) > 16.0 {
                    self.notes.push("không có vùng tối để cân đen".into());
                }
                break;
            }
            let want = if let Aim::Like(r, _) = aim { r.black } else { [2.5; 3] };
            let tint = [(want[0] - want[1]) - (b[0] - b[1]), (want[2] - want[1]) - (b[2] - b[1])];
            let level = if matches!(aim, Aim::Good) { b[1].clamp(1.0, 5.0) - b[1] } else { want[1] - b[1] };
            if tint[0].abs() < 0.5 && tint[1].abs() < 0.5 && level.abs() < 0.7 {
                break;
            }
            let mut moved = false;
            for i in 0..2 {
                if tint[i].abs() >= 0.5 {
                    let d = how[i].step(rb[i] as f32, [b[0], b[2]][i] - b[1], tint[i]).clamp(-40.0, 40.0);
                    let to = (rb[i] + d.round() as i32).clamp(0x96 - PED, 0x96 + PED);
                    self.put(["r_ped", "b_ped"][i], rb[i], to)?;
                    moved |= to != rb[i];
                    rb[i] = to;
                }
            }
            if level.abs() >= 0.7 {
                let d = how[2].step(m as f32, b[1], level).clamp(-60.0, 60.0);
                let to = (m + d.round() as i32).clamp(0x800 - GAINS, 0x800 + GAINS);
                self.put("m_ped", m, to)?;
                moved |= to != m;
                m = to;
            }
            if !moved {
                break;
            }
            k = self.see(face)?;
        }
        Ok(k)
    }

    fn correct(&mut self, aim: Aim, face: bool) -> Res<String> {
        self.say(if face { "Thấy khuôn mặt. Đang căn sáng" } else { "Đang căn sáng" });
        let mut k = self.expose(aim, face)?;
        if !(face && matches!(aim, Aim::Good)) {
            self.say("Đang cân đen");
            k = self.blacks(aim, face, k)?;
        }
        self.say(if face { "Đang căn màu da" } else { "Đang cân trắng" });
        self.balance(aim, face, k)?;
        self.say("Đang kiểm tra lại độ sáng");
        k = self.expose(aim, face)?; // the colour has moved the brightness a little
        Ok(match (aim, k.skin.filter(|_| face)) {
            (Aim::Good, Some(s)) => format!("AUTO xong theo khuôn mặt: da {:.0}%, nằm trên vạch màu da", luma(s)),
            (Aim::Good, None) => "AUTO xong, không thấy khuôn mặt nên đã cân trắng và cân đen theo toàn cảnh".into(),
            (_, Some(_)) => "đã khớp theo màu da của khuôn mặt".into(),
            _ => "đã khớp theo toàn cảnh".into(),
        })
    }
}

impl Camera {
    fn auto_job(self: &Arc<Self>, f: impl FnOnce(&Arc<Camera>, &Arc<Token>, &mut Vec<String>) -> Res<String> + Send + 'static) -> Res<()> {
        if !self.online() {
            return err("Camera đang mất kết nối.");
        }
        let c = self.clone();
        spawn(move || {
            let Ok((tok, _g)) = c.begin(Duration::from_secs(150)) else { return };
            {
                let mut s = c.s.get();
                s.auto = Auto { running: true, text: "Đang xem hình".into(), ..Default::default() };
                s.busy += 1;
            }
            crate::camera::OWN.set(true);
            let mut notes = vec![];
            let r = f(&c, &tok, &mut notes);
            let mut s = c.s.get();
            s.busy -= 1;
            s.epoch += 1;
            let bad = !matches!(r, Ok(_));
            s.auto.text = match r {
                Ok(t) if notes.is_empty() => t + ".",
                Ok(t) => format!("{t}. Lưu ý: {}.", notes.join("; ")),
                Err(Fail::Stopped) => "Đã dừng. Bấm UNDO nếu muốn về như trước.".into(),
                Err(e) => e.to_string(),
            };
            (s.auto.running, s.auto.until) = (false, Some(Instant::now() + ms(if bad || !notes.is_empty() { 15000 } else { 9000 })));
        });
        Ok(())
    }

    /// Exposure, and the skin tone if there is a face, else the white and black balance.
    pub fn auto(self: &Arc<Self>, scopes: Arc<Scopes>) -> Res<()> {
        self.auto_job(move |c, tok, notes| {
            let mut j = Job { c, tok, eye: Eye { c, ndi: stream(c, &scopes) }, notes: vec![] };
            let face = (0..2).any(|_| j.eye.look(tok).is_ok_and(|l| study(&l).skin.is_some()));
            let r = j.correct(Aim::Good, face);
            *notes = j.notes;
            r
        })
    }

    /// Makes this camera look like another.
    pub fn match_to(self: &Arc<Self>, r: Arc<Camera>, copy: bool, scopes: Arc<Scopes>) -> Res<()> {
        if !r.online() {
            return err(format!("{} đang mất kết nối nên chưa làm mẫu được.", r.cfg.name));
        }
        self.auto_job(move |c, tok, notes| {
            if copy {
                c.adopt(&r, tok)?;
            }
            c.s.get().auto.text = format!("Đang xem hình của {}", r.cfg.name);
            // Both through the same kind of picture, as the two kinds differ a little.
            let (a, b) = (stream(c, &scopes), stream(&r, &scopes));
            let (a, b) = if a.is_some() && b.is_some() { (a, b) } else { (None, None) };
            let eye = Eye { c: &r, ndi: b };
            let mut want = study(&eye.look(tok)?);
            let mut j = Job { c, tok, eye: Eye { c, ndi: a }, notes: vec![] };
            let mut face = false;
            for _ in 0..3 {
                face = want.skin.is_some() && study(&j.eye.look(tok)?).skin.is_some();
                if face {
                    break;
                }
                let again = study(&eye.look(tok)?);
                if again.skin.is_some() {
                    want = again;
                }
            }
            let r2 = j.correct(Aim::Like(want, face), face).map(|t| format!("MATCH với {}: {t}", r.cfg.name));
            *notes = j.notes;
            r2
        })
    }

    /// Takes over the settings that make up the look, reading the example ahead while this camera is being set.
    fn adopt(self: &Arc<Self>, r: &Arc<Camera>, tok: &Token) -> Res<()> {
        let groups = ["wb", "level", "chroma", "cc", "detail", "gamma", "knee"].map(String::from);
        let ids = copy_ids(&groups);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let ids = &ids;
            s.spawn(move || {
                for id in ids {
                    let v = if tok.off() || !r.has(id) { None } else { r.cgi.read(id).ok() };
                    if tx.send((id, v)).is_err() {
                        return;
                    }
                }
            });
            let mut want = Values::new();
            for (n, (id, v)) in rx.iter().enumerate() {
                tok.check()?;
                self.s.get().auto.text = format!("Đang lấy thông số của {}: {}/{}", r.cfg.name, n + 1, ids.len());
                want.extend(v.unwrap_or_default());
                let had = self.s.get().vals.clone();
                // A setting that the camera refuses in its present mode is left as it is.
                if let Ok(true) = self.take(tok, id, &want) {
                    let mut s = self.s.get();
                    if let Some(was) = s.taken.take().or_else(|| had.get(id).copied()) {
                        s.auto.before.entry(id.clone()).or_insert(was);
                    }
                }
            }
            Ok(())
        })
    }

    /// Puts everything back that the last run has changed.
    pub fn auto_undo(self: &Arc<Self>) -> Res<()> {
        let before = std::mem::take(&mut self.s.get().auto.before);
        if before.is_empty() {
            return err("Không có gì để hoàn tác.");
        }
        self.auto_job(move |c, tok, _| {
            c.s.get().auto.text = "Đang trả về như trước".into();
            // modes that take over by themselves come last, the white balance before its temperature
            let rank = |id: &str| match id {
                "wb" => 0,
                "kelvin" => 1,
                "gain" => 3,
                "iris_auto" | "agc" => 4,
                _ => 2,
            };
            let mut all: Vec<(&String, &i32)> = before.iter().collect();
            all.sort_by_key(|(id, _)| rank(id));
            for (id, v) in all {
                tok.check()?;
                if id == "kelvin" {
                    if before.get("wb").is_none_or(|w| *w == 3) {
                        c.kelvin_to(tok, *v)?;
                    }
                } else {
                    c.learn(&c.cgi.write(id, *v)?);
                }
            }
            Ok("Đã trả về như trước".into())
        })
    }

    /// The setting that take() has just replaced.
    pub fn note_taken(&self, v: Option<i32>) {
        self.s.get().taken = v;
    }
}

#[cfg(test)]
pub fn off_skin_line(c: Rgb) -> f32 {
    let (a, b) = (ratio(c), ratio(on_skin_line(c)));
    (a[0] - b[0]).abs().max((a[1] - b[1]).abs())
}
#[cfg(test)]
pub fn tint(c: Rgb) -> [f32; 2] {
    ratio(c)
}
#[cfg(test)]
pub fn brightness(c: Rgb) -> f32 {
    luma(c)
}
