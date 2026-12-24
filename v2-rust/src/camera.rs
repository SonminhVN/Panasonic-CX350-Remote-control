//! One camera: its connections, last known values and what it turned out to support.
use crate::auto::{Auto, AutoState};
use crate::cgi::Cgi;
use crate::config::CamConfig;
use crate::dynamic::{Moves, Progress};
use crate::lens::{Aperture, Book, LensState};
use crate::p2::{P2, P2State};
use crate::params::*;
use crate::util::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Polling stops once no page has asked for this long.
const IDLE: Duration = Duration::from_secs(10);

/// How one setting fared when the camera was asked about it.
#[derive(Clone, Serialize, Debug)]
pub struct Support {
    pub id: String,
    pub state: &'static str, // ok, ro (reads but cannot be set), no (not on this camera), busy (refused for now)
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Default)]
pub struct Inner {
    pub vals: Values,
    pub online: bool,
    pub error: String,
    pub epoch: u32,
    pub busy: i32,
    seen: Option<Instant>,
    watch: Vec<String>,
    watch_at: Option<Instant>,
    stops: HashMap<String, u32>, // zoom and focus drives that end by themselves unless renewed
    stop_count: u32,
    support: BTreeMap<String, Support>,
    todo: VecDeque<String>, // settings not asked about yet since the camera came online
    model: String,
    version: String,

    pub job: Option<Arc<Token>>, // a preset, slide or dynamic preset under way
    pub moving: usize,
    pub at_preset: usize,
    pub sliding: bool, // the zoom is on its way to zoom_goal
    pub lens_err: String,
    pub lens_err_at: Option<Instant>,
    pub play: Option<Progress>,
    pub auto: Auto,
    pub taken: Option<i32>, // the value that a copied setting has just replaced
}

thread_local! {
    /// Set on the thread of a job, whose own commands are not somebody taking over.
    pub static OWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub struct Camera {
    pub cfg: CamConfig,
    pub cgi: Cgi,
    p2: Option<Arc<P2>>,
    pub s: Mutex<Inner>,
    pub book: Arc<Book>,
    pub moves: Arc<Moves>,
    pub trial: bool, // a trial camera, whose presets are not saved
    done: Arc<Token>,
    pub zoom_goal: AtomicI32,
    turn: Mutex<()>, // held by whichever job moves the lens
    pic: Mutex<Option<(Instant, Arc<Vec<u8>>)>>,
}

/// One camera in the page's state answer.
#[derive(Clone, Serialize, PartialEq)]
pub struct CamState {
    pub name: String,
    pub host: String,
    pub ndi: bool,
    pub online: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub v: Values,
    pub p2: P2State,
    pub no: Vec<String>, // not on this camera: the panels leave these out
    pub ro: Vec<String>,
    pub lens: LensState,
    pub aperture: Aperture,
    pub left: usize, // settings the compatibility check still has to ask about
    pub moves: Vec<String>, // names of the dynamic presets, empty where there is none
    pub play: Option<Progress>,
    pub auto: AutoState,
}

/// The outcome of the compatibility check.
#[derive(Serialize)]
pub struct Report {
    pub model: String,
    pub version: String,
    pub total: usize,
    pub left: usize,
    pub items: Vec<Support>,
}

impl Camera {
    pub fn new(cfg: CamConfig, user: &str, pass: &str, book: Arc<Book>, moves: Arc<Moves>, trial: bool) -> Arc<Camera> {
        let (user, pass) = if cfg.username.is_empty() { (user, pass) } else { (cfg.username.as_str(), cfg.password.as_str()) };
        let c = Arc::new(Camera {
            cgi: Cgi::new(&cfg.host, cfg.http_port as u16, user, pass),
            p2: (cfg.p2 && !cfg.ndi).then(|| P2::new(&cfg.host, cfg.p2_port as u16, user, pass)),
            s: Mutex::default(),
            book, moves, trial,
            done: Token::new(),
            zoom_goal: AtomicI32::new(0),
            turn: Mutex::new(()),
            pic: Mutex::new(None),
            cfg,
        });
        let p = c.clone();
        spawn(move || p.poll());
        c
    }
    pub fn close(&self) {
        self.done.cancel();
        self.halt();
        if let Some(p) = &self.p2 {
            p.close();
        }
    }
    /// Names the camera in the preset files.
    pub fn key(&self) -> String {
        if self.cfg.http_port == 80 { self.cfg.host.clone() } else { format!("{}:{}", self.cfg.host, self.cfg.http_port) }
    }
    pub fn online(&self) -> bool {
        self.s.get().online
    }
    pub fn has(&self, id: &str) -> bool {
        self.s.get().support.get(id).is_none_or(|s| s.state != "no" && s.state != "ro")
    }
    pub fn learn(&self, v: &Values) {
        self.s.get().vals.extend(v.clone());
    }

    /// Reports the camera; ids are extra settings on show, to be kept fresh.
    pub fn snapshot(&self, ids: &[String]) -> CamState {
        let p2 = self.p2.as_ref().map_or(P2State { link: "off", ..Default::default() }, |p| p.get());
        let mut s = self.s.get();
        let now = Instant::now();
        s.seen = Some(now);
        if !ids.is_empty() {
            (s.watch, s.watch_at) = (ids.to_vec(), Some(now));
        }
        let pick = |st: &str| s.support.values().filter(|x| x.state == st).map(|x| x.id.clone()).collect();
        CamState {
            name: self.cfg.name.clone(), host: self.cfg.host.clone(), ndi: self.cfg.ndi, online: s.online, error: s.error.clone(), v: s.vals.clone(),
            p2, no: pick("no"), ro: pick("ro"), left: s.todo.len(), lens: self.lens(&s), aperture: self.aperture(&s),
            moves: self.moves.names(&self.key()), play: s.play.clone(), auto: s.auto.state(),
        }
    }

    pub fn report(&self) -> Report {
        let s = self.s.get();
        Report { model: s.model.clone(), version: s.version.clone(), total: ALL.len(), left: s.todo.len(), items: s.support.values().cloned().collect() }
    }
    /// Starts the compatibility check over.
    pub fn check_again(&self) -> Res<()> {
        let mut s = self.s.get();
        if !s.online {
            return err("Chưa kết nối được camera nên chưa kiểm tra được.");
        }
        s.recheck();
        Ok(())
    }

    fn poll(&self) {
        let (mut m, mut w, mut x, mut turn, mut failed) = (0usize, 0usize, 0usize, 0usize, 0usize);
        while !self.done.wait(ms(40)) {
            let (id, epoch, name);
            {
                let mut s = self.s.get();
                if s.busy > 0 || s.seen.is_none_or(|t| t.elapsed() >= IDLE) {
                    continue;
                }
                let watch = if s.watch_at.is_some_and(|t| t.elapsed() < ms(3000)) { s.watch.len() } else { 0 };
                turn += 1;
                if s.online && !s.todo.is_empty() && turn % 4 != 0 {
                    id = s.todo.pop_front().unwrap();
                } else if s.online && watch > 0 && (turn % 2 == 0 || watch > 8 && turn % 4 != 0) {
                    // Half the reads go to what the page has open, more if it is long.
                    w = (w + 1) % watch;
                    id = s.watch[w].clone();
                } else if s.online && turn % 3 == 0 {
                    x = (x + 1) % SLOW.len();
                    id = SLOW[x].into();
                } else {
                    m = (m + 1) % MAIN.len();
                    id = MAIN[m].into();
                }
                if s.support.get(&id).is_some_and(|k| k.state == "no") {
                    continue;
                }
                epoch = s.epoch;
                name = s.online && s.model.is_empty() && s.todo.len() < ALL.len();
            }
            if name {
                let (model, version) = self.cgi.identify();
                let mut s = self.s.get();
                s.model = if model.is_empty() { "không rõ".into() } else { model };
                s.version = version;
            }
            let got = self.cgi.read(&id);
            let mut s = self.s.get();
            let mut pause = false;
            match got {
                Ok(v) => {
                    failed = 0;
                    if !s.online {
                        s.recheck();
                    }
                    (s.online, s.error) = (true, String::new());
                    if epoch == s.epoch {
                        s.vals.extend(v); // Otherwise a control has overtaken this answer.
                    }
                    s.judge(&id, None);
                }
                Err(Fail::Gone(e)) => (s.online, s.error, pause) = (false, e, true),
                Err(e) => {
                    failed += 1;
                    if failed >= MAIN.len() {
                        (s.online, s.error, pause) = (false, e.to_string(), true); // A full round of refusals is a fault, not a missing function.
                    } else if s.online {
                        s.judge(&id, Some(&e));
                        if epoch == s.epoch {
                            s.vals.remove(&id);
                        }
                    }
                }
            }
            drop(s);
            if pause && self.done.wait(ms(1000)) {
                return;
            }
        }
    }

    /// Runs one control. Touching anything that a dynamic preset may be moving stops it: the operator takes over.
    pub fn set(self: &Arc<Self>, id: &str, v: i32) -> Res<()> {
        if let Some(r) = self.preset(id, v) {
            return r;
        }
        let lens = ["zoom", "focus", "focus_pos", "push_af"].contains(&id);
        let s = self.s.get();
        let (playing, auto) = (s.play.is_some(), s.auto.running());
        drop(s);
        if OWN.get() {
            // a job at work
        } else if auto && !id.starts_with("tally") && !["bars", "record", "rtmp", "srt"].contains(&id) || lens || playing && ["af", "iris", "iris_auto", "gain", "gain_step", "agc", "m_ped", "r_gain", "b_gain", "scene"].contains(&id) {
            self.halt();
        }
        if lens {
            self.s.get().at_preset = 0;
        }
        self.s.get().busy += 1;
        let got = self.cgi.write(id, v);
        if id == "zoom" || id == "focus" {
            self.guard(id, v);
        }
        let mut s = self.s.get();
        s.busy -= 1;
        s.epoch += 1;
        match got {
            Ok(v) => {
                s.vals.extend(v);
                Ok(())
            }
            Err(e) => {
                if let (true, Fail::Missing(t)) = (s.online, &e) {
                    let state = if s.support.get(id).is_some_and(|x| x.state == "ok" || x.state == "ro") { "ro" } else { "no" };
                    s.support.insert(id.into(), Support { id: id.into(), state, error: t.clone() });
                }
                Err(e)
            }
        }
    }

    /// Stops a zoom or focus drive if the page falls silent while the button is held.
    fn guard(self: &Arc<Self>, id: &str, v: i32) {
        let mut s = self.s.get();
        s.stops.remove(id);
        if v == 50 {
            return;
        }
        s.stop_count += 1;
        let n = s.stop_count;
        s.stops.insert(id.into(), n);
        let (c, id) = (self.clone(), id.to_string());
        spawn(move || {
            std::thread::sleep(ms(1200));
            if c.s.get().stops.get(&id) == Some(&n) {
                c.s.get().stops.remove(&id);
                let _ = c.cgi.write(&id, 50);
            }
        });
    }
    pub fn stop_focus(&self) -> Res<()> {
        if self.s.get().stops.remove("focus").is_some() {
            self.cgi.write("focus", 50)?;
        }
        Ok(())
    }

    /// Ends whatever is moving the lens.
    pub fn halt(&self) {
        if let Some(t) = self.s.get().job.take() {
            t.cancel();
        }
    }
    /// Starts a job that moves the lens, once the one before it has let go.
    pub fn begin(&self, limit: Duration) -> Res<(Arc<Token>, MutexGuard<'_, ()>)> {
        self.halt();
        let t = Token::lasting(limit);
        self.s.get().job = Some(t.clone());
        let g = self.turn.get();
        t.check()?; // a later job may have come meanwhile
        Ok((t, g))
    }
    pub fn grumble(&self, e: &Fail) {
        if *e != Fail::Stopped {
            let mut s = self.s.get();
            (s.lens_err, s.lens_err_at) = (e.to_string(), Some(Instant::now()));
        }
    }
    pub fn goal(&self) -> i32 {
        self.zoom_goal.load(Ordering::SeqCst)
    }

    /// One picture is shared between the panel, the scopes and every page that is open.
    pub fn preview(&self) -> Res<Arc<Vec<u8>>> {
        let mut p = self.pic.get();
        if let Some((t, b)) = &*p
            && t.elapsed() < ms(700)
        {
            return Ok(b.clone());
        }
        let b = Arc::new(self.cgi.snapshot()?);
        *p = Some((Instant::now(), b.clone()));
        Ok(b)
    }

    pub fn shutter(&self, mode: &str, step: i32) -> Res<()> {
        if self.cfg.ndi {
            return err("Camera ở chế độ NDI|HX không cho chỉnh shutter từ xa.");
        }
        let Some(p) = &self.p2 else { return err("Shutter cần giao thức P2. Bật P2 cho camera này trong phần Thiết lập.") };
        if mode.is_empty() { p.step(step) } else { p.set_mode(mode) }
    }
}

impl Inner {
    fn recheck(&mut self) {
        self.support.clear();
        self.todo = ALL.iter().cloned().collect();
        self.model.clear();
        self.version.clear();
    }
    /// Records how a read went.
    fn judge(&mut self, id: &str, e: Option<&Fail>) {
        let old = self.support.get(id).map_or("", |s| s.state);
        let good = old == "ok" || old == "ro";
        let (state, error) = match e {
            None if old == "ro" => return,
            None => ("ok", String::new()),
            // A setting that has answered before is on the camera; a 404 now means remote control was switched off.
            Some(_) if good => return,
            Some(Fail::Missing(t)) => {
                self.vals.remove(id);
                ("no", t.clone())
            }
            Some(e) => ("busy", e.to_string()),
        };
        self.support.insert(id.into(), Support { id: id.into(), state, error });
    }
}
