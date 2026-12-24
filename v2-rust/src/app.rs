//! The cameras and the web page.
use crate::camera::Camera;
use crate::cgi::{Stream, picture_kind};
use crate::config::*;
use crate::copy::*;
use crate::dynamic::Moves;
use crate::lens::Book;
use crate::mock::{self, Mock};
use crate::params::*;
use crate::scope::Scopes;
use crate::util::*;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::io::Read;
use std::net::{Ipv4Addr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tiny_http::{Header, Method, Request, Response, Server};

pub const APP: &str = "cx350-rcp";
pub const VERSION: &str = "2.1";
const PAGE: &str = include_str!("../static/index.html");

#[derive(Default)]
struct Inner {
    cfg: Config,
    cams: Vec<Arc<Camera>>,
    mocks: Vec<Arc<Mock>>,
    lan: Vec<(String, Arc<Server>)>,
}

pub struct App {
    s: RwLock<Inner>,
    setup: Mutex<()>, // one change of cameras at a time
    path: Option<PathBuf>, // none: do not save
    port: u16,
    pub scopes: Arc<Scopes>,
    book: Arc<Book>,
    moves: Arc<Moves>,
    pub copier: Copier,
    pub quit: Arc<Token>,
    pub show: Mutex<Option<Box<dyn Fn() + Send>>>, // brings the window to the front
    pub saw_page: AtomicBool, // this computer has fetched the page
}

impl App {
    pub fn new(path: Option<PathBuf>, port: u16) -> Arc<App> {
        let beside = |n: &str| path.as_ref().and_then(|p| p.parent()).map(|d| d.join(n));
        Arc::new(App {
            s: RwLock::default(), setup: Mutex::new(()), port, scopes: Arc::default(), book: Book::new(beside("preset-ong-kinh.json")),
            moves: Moves::new(beside("dynamic-preset.json")), copier: Copier::default(), quit: Token::new(), show: Mutex::new(None),
            saw_page: AtomicBool::new(false), path,
        })
    }
    fn r(&self) -> std::sync::RwLockReadGuard<'_, Inner> {
        self.s.read().unwrap_or_else(|e| e.into_inner())
    }
    fn w(&self) -> std::sync::RwLockWriteGuard<'_, Inner> {
        self.s.write().unwrap_or_else(|e| e.into_inner())
    }
    pub fn cams(&self) -> Vec<Arc<Camera>> {
        self.r().cams.clone()
    }
    pub fn config(&self) -> Config {
        self.r().cfg.public()
    }
    pub fn demo(&self) -> bool {
        !self.r().mocks.is_empty()
    }
    pub fn lan(&self) -> Vec<String> {
        self.r().lan.iter().map(|l| l.0.clone()).collect()
    }
    #[cfg(test)]
    pub fn mocks(&self) -> Vec<Arc<Mock>> {
        self.r().mocks.clone()
    }

    fn open(&self, cfg: &Config, mocks: Vec<Arc<Mock>>) {
        self.copier.cancel();
        let trial = !mocks.is_empty();
        let cams = cfg.cams.iter().map(|c| Camera::new(c.clone(), &cfg.username, &cfg.password, self.book.clone(), self.moves.clone(), trial)).collect();
        let (old, gone) = {
            let mut s = self.w();
            (std::mem::replace(&mut s.cams, cams), std::mem::replace(&mut s.mocks, mocks))
        };
        for c in old {
            spawn(move || c.close()); // saying goodbye to a camera can take a moment
        }
        for m in gone {
            m.close();
        }
    }

    /// Starts using a configuration.
    pub fn apply(self: &Arc<Self>, cfg: Config) {
        self.open(&cfg, vec![]);
        self.scopes.configure(&cfg);
        let mut lan = vec![];
        for (_, l) in std::mem::take(&mut self.w().lan) {
            l.unblock();
        }
        if cfg.lan {
            std::thread::sleep(ms(50)); // the ports closed just now are needed again
            for (ip, _) in crate::discover::own_addresses().into_iter().filter(|a| a.0.is_private()) {
                let l = (0..20).find_map(|_| {
                    TcpListener::bind((ip, self.port)).map_err(|_| std::thread::sleep(ms(50))).ok()
                });
                if let Some(s) = l.and_then(|l| self.serve(l)) {
                    lan.push((format!("http://{ip}:{}", self.port), s));
                }
            }
        }
        let mut s = self.w();
        (s.cfg, s.lan) = (cfg, lan);
    }

    /// Checks, saves and starts using a configuration.
    pub fn configure(self: &Arc<Self>, mut cfg: Config) -> Res<()> {
        let _g = self.setup.get();
        cfg.accept(&self.r().cfg)?;
        if let Some(p) = &self.path {
            save(p, &serde_json::to_vec_pretty(&cfg).unwrap()).map_err(|e| Fail::Other(format!("Không ghi được tệp thiết lập: {e}")))?;
        }
        self.apply(cfg);
        Ok(())
    }

    /// Switches to trial cameras, or back to the real ones for zero.
    pub fn try_out(&self, n: usize) -> Res<()> {
        let _g = self.setup.get();
        if n == 0 {
            let cfg = self.r().cfg.clone();
            self.open(&cfg, vec![]);
            return Ok(());
        }
        let mut cfg = Config { username: mock::USER.into(), password: mock::PASS.into(), ..Default::default() };
        let mut mocks = vec![];
        for i in 0..n.min(MAX_CAMS) {
            let m = Mock::new().map_err(|e| Fail::Other(format!("Không chạy thử được: {e}")))?;
            cfg.cams.push(m.config(&format!("CAM {}", i + 1)));
            mocks.push(m);
        }
        self.open(&cfg, mocks);
        Ok(())
    }

    pub fn shutdown(&self) {
        let cams = self.cams();
        std::thread::scope(|s| {
            for c in &cams {
                s.spawn(|| c.close());
            }
        });
        self.scopes.configure(&Config::default());
    }

    pub fn serve(self: &Arc<Self>, l: TcpListener) -> Option<Arc<Server>> {
        let s = Arc::new(Server::from_listener(l, None).ok()?);
        let (me, k) = (self.clone(), s.clone());
        spawn(move || {
            while let Ok(rq) = k.recv() {
                let me = me.clone();
                spawn(move || me.answer(rq));
            }
        });
        Some(s)
    }

    fn answer(self: &Arc<Self>, mut rq: Request) {
        let local = rq.remote_addr().is_some_and(|a| a.ip().is_loopback());
        let mut body = vec![];
        let r = self.route(&mut rq, local, &mut body);
        let head = |k: &str, v: &str| Header::from_bytes(k, v).unwrap();
        let out = match r {
            Ok(o) => o,
            Err((code, text)) => Out { code, kind: JSON.into(), body: json!({ "error": text }).to_string().into_bytes(), extra: vec![] },
        };
        let mut resp = Response::from_data(out.body).with_status_code(out.code);
        for (k, v) in [("Cache-Control", "no-store"), ("X-Frame-Options", "DENY"), ("X-Content-Type-Options", "nosniff"), ("Content-Type", &out.kind)] {
            resp.add_header(head(k, v));
        }
        for (k, v) in &out.extra {
            resp.add_header(head(k, v));
        }
        let _ = rq.respond(resp);
    }

    fn route(self: &Arc<Self>, rq: &mut Request, local: bool, body: &mut Vec<u8>) -> Result<Out, (u16, String)> {
        let header = |rq: &Request, k: &str| rq.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(k)).map(|h| h.value.as_str().to_string()).unwrap_or_default();
        let host = header(rq, "Host");
        // Addresses and localhost only, which defeats DNS rebinding.
        let name = host.rsplit_once(':').map_or(host.as_str(), |h| h.0);
        if name != "localhost" && name.parse::<Ipv4Addr>().is_err() {
            return Err((403, "Mở trang bằng địa chỉ IP hoặc localhost.".into()));
        }
        let url = rq.url().to_string();
        let (path, q) = url.split_once('?').unwrap_or((&url, ""));
        let q: Vec<(String, String)> = q.split('&').filter_map(|p| p.split_once('=')).map(|(k, v)| (k.into(), unescape(v))).collect();
        let field = |k: &str| q.iter().find(|f| f.0 == k).map(|f| f.1.clone()).unwrap_or_default();
        let post = *rq.method() == Method::Post;
        if post {
            // A JSON content type cannot be sent by another site without a CORS preflight.
            let origin = header(rq, "Origin");
            if !header(rq, "Content-Type").to_lowercase().starts_with("application/json") || !origin.is_empty() && origin.split_once("://").is_none_or(|o| o.1 != host) {
                return Err((403, "Yêu cầu bị từ chối vì đến từ trang khác.".into()));
            }
            let _ = rq.as_reader().take(64 << 10).read_to_end(body);
        } else if *rq.method() != Method::Get {
            return Err((405, "Không hỗ trợ.".into()));
        }
        let own = |f: &dyn Fn() -> Result<Out, (u16, String)>| if local { f() } else { Err((403, "Chỉ thiết lập được trên máy đang chạy ứng dụng.".into())) };
        let yes = || json_out(&true);
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match (post, parts.as_slice()) {
            (false, [""]) => {
                if local {
                    self.saw_page.store(true, Ordering::SeqCst);
                }
                Ok(Out { code: 200, kind: "text/html; charset=utf-8".into(), body: PAGE.into(), extra: vec![] })
            }
            (false, ["api", "hello"]) => json_out(&json!({ "app": APP, "version": VERSION })),
            (false, ["api", "spec"]) => json_out(&json!({ "groups": GROUPS, "params": *PARAMS, "max_cams": MAX_CAMS, "copy_groups": COPY_GROUPS, "total": ALL.len() })),
            (false, ["api", "state"]) => {
                let mut want: Vec<Vec<String>> = vec![];
                for (_, w) in q.iter().filter(|f| f.0 == "w") {
                    // ?w=2:gamma,knee also asks to keep those settings of camera 2 fresh
                    if let Some((i, ids)) = w.split_once(':') && let Ok(i) = i.parse::<usize>() && i < MAX_CAMS {
                        want.resize(want.len().max(i + 1), vec![]);
                        want[i].extend(ids.split(',').filter(|id| param(id).is_some() || SPECIAL.contains(id)).take(64).map(String::from));
                    }
                }
                let cams: Vec<_> = self.cams().iter().enumerate().map(|(i, c)| c.snapshot(want.get(i).map_or(&[], |w| w))).collect();
                json_out(&json!({ "cams": cams, "demo": self.demo(), "copy": self.copier.state(), "local": local, "lan": self.lan() }))
            }
            (false, ["api", "scope", "sources"]) => json_out(&json!({ "ndi": self.scopes.ndi(!field("retry").is_empty()), "tricaster": self.scopes.has_tri() })),
            (false, ["api", "scope", "frame"]) => {
                let f = self.scopes.open(&field("src")).map_err(|e| (404, e.to_string()))?;
                let Some(fr) = f.within(field("after").parse().unwrap_or(0), ms(field("wait").parse().unwrap_or(1500).min(1500))).map_err(|e| (502, e.to_string()))? else {
                    return Ok(Out { code: 204, kind: JSON.into(), body: vec![], extra: vec![] });
                };
                let mut extra = vec![("X-Seq", fr.seq.to_string()), ("X-Info", crate::cgi::escape(&fr.info))];
                let kind = if fr.yuv {
                    extra.push(("X-Size", format!("{},{},{}", fr.w, fr.h, fr.src_h)));
                    "application/octet-stream"
                } else {
                    picture_kind(&fr.data)
                };
                Ok(Out { code: 200, kind: kind.into(), body: fr.data.clone(), extra })
            }
            (false, ["api", "config"]) => own(&|| json_out(&self.config())),
            (true, ["api", "config"]) => own(&|| {
                self.configure(parse(body)?).map_err(|e| (400, e.to_string()))?;
                yes()
            }),
            (true, ["api", "discover"]) => own(&|| json_out(&self.discover())),
            (true, ["api", "demo"]) => own(&|| {
                #[derive(Deserialize)]
                struct In {
                    count: usize,
                }
                let n = parse::<In>(body)?.count;
                if !(1..=MAX_CAMS).contains(&n) {
                    return Err((400, format!("Số camera phải từ 1 đến {MAX_CAMS}.")));
                }
                self.try_out(n).map_err(|e| (500, e.to_string()))?;
                yes()
            }),
            (true, ["api", "demo", "end"]) => own(&|| {
                let _ = self.try_out(0);
                yes()
            }),
            (true, ["api", "show"]) => own(&|| {
                if let Some(f) = &*self.show.get() {
                    f();
                }
                yes()
            }),
            (true, ["api", "quit"]) => own(&|| {
                let q = self.quit.clone();
                spawn(move || {
                    std::thread::sleep(ms(200));
                    q.cancel();
                });
                yes()
            }),
            (true, ["api", "copy"]) => {
                #[derive(Deserialize)]
                struct In {
                    from: usize,
                    to: Vec<usize>,
                    groups: Vec<String>,
                }
                let i: In = parse(body)?;
                self.copy_settings(i.from, &i.to, &i.groups).map_err(|e| (400, e.to_string()))?;
                json_out(&self.copier.state())
            }
            (true, ["api", "copy", "stop"]) => {
                self.copier.cancel();
                yes()
            }
            (_, ["api", "cam", i, what]) => {
                let c = i.parse::<usize>().ok().and_then(|i| self.cams().get(i).cloned()).ok_or((404, "Không có camera này.".to_string()))?;
                let done = |r: Res<()>| r.map_err(|e| (502, e.to_string())).and_then(|_| json_out(&c.snapshot(&[])));
                match (post, *what) {
                    (true, "set") => {
                        #[derive(Deserialize)]
                        struct In {
                            id: String,
                            #[serde(default)]
                            v: i32,
                            #[serde(default)]
                            mode: String,
                        }
                        let i: In = parse(body)?;
                        done(match i.id.as_str() {
                            "shutter_mode" if i.mode.is_empty() => Err(bad()),
                            "shutter_mode" => c.shutter(&i.mode, 0),
                            "shutter_step" => c.shutter("", i.v),
                            id => c.set(id, i.v),
                        })
                    }
                    (true, "stream") => done(c.cgi.set_stream(&parse::<Stream>(body)?)),
                    (true, "auto") => done(c.auto(self.scopes.clone())),
                    (true, "match") => {
                        #[derive(Deserialize)]
                        struct In {
                            with: usize,
                            #[serde(default)]
                            copy: bool,
                        }
                        let i: In = parse(body)?;
                        let r = self.cams().get(i.with).cloned().filter(|r| !Arc::ptr_eq(r, &c)).ok_or((400, bad().to_string()))?;
                        done(c.match_to(r, i.copy, self.scopes.clone()))
                    }
                    (true, "check") => done(c.check_again()),
                    (false, "report") => json_out(&c.report()),
                    (false, "preview") => {
                        let b = c.preview().map_err(|e| (502, e.to_string()))?;
                        Ok(Out { code: 200, kind: "image/jpeg".into(), body: b.to_vec(), extra: vec![] })
                    }
                    _ => Err((404, "Không có trang này.".into())),
                }
            }
            _ => Err((404, "Không có trang này.".into())),
        }
    }
}

const JSON: &str = "application/json; charset=utf-8";
struct Out {
    code: u16,
    kind: String,
    body: Vec<u8>,
    extra: Vec<(&'static str, String)>,
}
fn json_out(v: &impl serde::Serialize) -> Result<Out, (u16, String)> {
    Ok(Out { code: 200, kind: JSON.into(), body: serde_json::to_vec(v).unwrap(), extra: vec![] })
}
fn parse<T: DeserializeOwned>(b: &[u8]) -> Result<T, (u16, String)> {
    serde_json::from_slice(b).map_err(|_| (400, bad().to_string()))
}
fn unescape(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        match (b[i], b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 2;
            }
            (b'+', _) => out.push(b' '),
            (c, _) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
