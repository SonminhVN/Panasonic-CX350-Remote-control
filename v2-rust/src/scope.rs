//! Pictures from the network for the scopes: NDI sources and the TriCaster.
use crate::cgi::{Cgi, escape, http_get, picture_kind};
use crate::config::{Config, TriConfig};
use crate::ndi::{Got, Handle, Lib, open_lib};
use crate::util::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// One picture: a JPEG, or planar 8-bit Y, Cb, Cr in the video range.
#[derive(Clone, Default, Debug)]
pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub src_h: usize,
    pub yuv: bool,
    pub data: Vec<u8>,
    pub info: String,
    pub seq: u32,
}

const EVERY: Duration = Duration::from_millis(90); // at most eleven pictures a second

/// The picture names of the TriCaster's web interface.
pub const TRI: &[(&str, &str, usize)] = &[("output", "Output", 8), ("input", "Input", 32), ("ddr", "DDR", 4), ("bfr", "Buffer", 15)];

/// One running source.
pub struct Feed {
    s: Mutex<FeedState>,
    news: Condvar,
    stop: Arc<Token>,
}
struct FeedState {
    frame: Arc<Frame>,
    error: Option<Fail>,
    used: Instant,
}

impl Feed {
    fn put(&self, r: Res<Frame>) {
        let mut s = self.s.get();
        s.error = match r {
            Ok(mut f) => {
                f.seq = s.frame.seq + 1;
                s.frame = Arc::new(f);
                None
            }
            Err(e) => Some(e),
        };
        self.news.notify_all();
    }
    /// Waits for a picture newer than after; None if there is none within a moment.
    pub fn next(&self, after: u32) -> Res<Option<Arc<Frame>>> {
        self.within(after, ms(1500))
    }
    pub fn within(&self, after: u32, patience: Duration) -> Res<Option<Arc<Frame>>> {
        let end = Instant::now() + patience;
        let mut s = self.s.get();
        loop {
            s.used = Instant::now();
            if let Some(e) = &s.error {
                return Err(e.clone());
            }
            if s.frame.seq > 0 && s.frame.seq != after {
                return Ok(Some(s.frame.clone()));
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            s = self.news.wait_timeout(s, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

/// What the source list says about NDI.
#[derive(Clone, Default, Serialize, PartialEq, Debug)]
pub struct NdiState {
    pub ready: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub names: Vec<String>,
}

#[derive(Default)]
struct Inner {
    feeds: HashMap<String, Arc<Feed>>,
    tri: TriConfig,
    extra: String, // addresses to ask for NDI sources beyond the local subnet
    lib: Option<Arc<Lib>>,
    lib_err: Option<Fail>,
    opening: bool, // the library or its finder is being opened, which must never hold up the rest
    find: Option<Handle>,
    find_used: Option<Instant>,
    known: BTreeMap<String, String>, // NDI sources: name to address
}

#[derive(Default)]
pub struct Scopes(Mutex<Inner>);

impl Inner {
    fn close_finder(&mut self) {
        if let (Some(h), Some(l)) = (self.find.take(), self.lib.clone()) {
            spawn(move || l.end_finder(h)); // may take a while; nothing waits for it
        }
    }
}

impl Scopes {
    /// Applies the TriCaster settings and restarts everything that depends on them.
    pub fn configure(&self, cfg: &Config) {
        let mut hosts: Vec<&str> = vec![];
        for h in std::iter::once(&cfg.tricaster.host).chain(cfg.cams.iter().map(|c| &c.host)) {
            if !h.is_empty() && !hosts.contains(&h.as_str()) {
                hosts.push(h);
            }
        }
        let mut s = self.0.get();
        for (_, f) in s.feeds.drain() {
            f.stop.cancel();
        }
        (s.tri, s.extra) = (cfg.tricaster.clone(), hosts.join(","));
        s.close_finder();
    }
    pub fn has_tri(&self) -> bool {
        !self.0.get().tri.host.is_empty()
    }
    pub fn known(&self) -> BTreeMap<String, String> {
        self.0.get().known.clone()
    }
    /// There is no NDI library to wait for.
    pub fn missing(&self) -> bool {
        self.0.get().lib_err.is_some()
    }

    /// Lists the NDI sources seen so far. The library is looked for again when retry is set.
    pub fn ndi(self: &Arc<Self>, retry: bool) -> NdiState {
        let mut s = self.0.get();
        s.find_used = Some(Instant::now());
        if retry {
            s.lib_err = None;
        }
        if let Some(e) = &s.lib_err {
            return NdiState { error: e.to_string(), ..Default::default() };
        }
        let (Some(h), Some(l)) = (s.find, s.lib.clone()) else {
            if !s.opening {
                s.opening = true;
                let (me, lib, extra) = (self.clone(), s.lib.clone(), s.extra.clone());
                spawn(move || me.open_ndi(lib, extra));
            }
            return NdiState { error: "Đang mở NDI.".into(), ..Default::default() };
        };
        s.known = l.sources(h);
        NdiState { ready: true, error: String::new(), names: s.known.keys().cloned().collect() }
    }

    fn open_ndi(self: Arc<Self>, lib: Option<Arc<Lib>>, extra: String) {
        let r = lib.map_or_else(|| open_lib().map(Arc::new), Ok).and_then(|l| match l.finder(&extra) {
            Some(h) => Ok((l, h)),
            None => err("NDI không mở được chức năng tìm nguồn."),
        });
        let mut s = self.0.get();
        s.opening = false;
        match r {
            Err(e) => s.lib_err = Some(e),
            Ok((l, h)) => {
                s.lib = Some(l.clone());
                if extra != s.extra {
                    spawn(move || l.end_finder(h)); // The settings changed meanwhile; the next request opens a fresh finder.
                    return;
                }
                s.find = Some(h);
                drop(s);
                spawn(move || loop {
                    std::thread::sleep(ms(10_000));
                    let mut s = self.0.get();
                    if s.find.is_none() || s.find_used.is_none_or(|t| t.elapsed() > ms(30_000)) {
                        s.close_finder();
                        return;
                    }
                });
            }
        }
    }

    /// The running feed of a source, started if needed.
    pub fn open(self: &Arc<Self>, src: &str) -> Res<Arc<Feed>> {
        let mut s = self.0.get();
        if let Some(f) = s.feeds.get(src) {
            return Ok(f.clone());
        }
        let (kind, name) = src.split_once(':').unwrap_or((src, ""));
        let name = name.to_string();
        let f = Arc::new(Feed { s: Mutex::new(FeedState { frame: Arc::default(), error: None, used: Instant::now() }), news: Condvar::new(), stop: Token::new() });
        let g = f.clone();
        match kind {
            "tri" => {
                if s.tri.host.is_empty() {
                    return err("Chưa nhập địa chỉ TriCaster. Mở Thiết lập camera để nhập.");
                }
                let known = name == "preview" || TRI.iter().any(|(p, _, n)| name.strip_prefix(p).and_then(|k| k.parse().ok()).is_some_and(|k: usize| (1..=*n).contains(&k)));
                if !known {
                    return err("TriCaster không có nguồn này.");
                }
                let t = s.tri.clone();
                spawn(move || run_tri(&g, &t, &name));
            }
            "ndi" => {
                let (Some(l), Some(a)) = (s.lib.clone(), s.known.get(&name).cloned()) else {
                    return err("Không thấy nguồn NDI này trong mạng. Kiểm tra nguồn đang phát rồi bấm Tìm lại.");
                };
                spawn(move || run_ndi(&g, &l, &name, &a));
            }
            _ => return Err(bad()),
        }
        s.feeds.insert(src.into(), f.clone());
        let (me, g, src) = (self.clone(), f.clone(), src.to_string());
        spawn(move || {
            // A feed nobody looks at is closed.
            while !g.stop.wait(ms(1000)) && g.s.get().used.elapsed() < ms(6000) {}
            g.stop.cancel();
            let mut s = me.0.get();
            if s.feeds.get(&src).is_some_and(|f| Arc::ptr_eq(f, &g)) {
                s.feeds.remove(&src);
            }
        });
        Ok(f)
    }
}

fn run_ndi(f: &Feed, lib: &Lib, name: &str, address: &str) {
    let Some(h) = lib.receiver(name, address) else {
        f.put(err("NDI không mở được nguồn này."));
        return;
    };
    let (mut last, mut seen) = (None::<Instant>, Instant::now());
    while !f.stop.off() {
        match lib.capture(h, || last.is_none_or(|t| t.elapsed() >= EVERY)) {
            Got::Video(r) => {
                seen = Instant::now();
                if r != Err(Fail::Stopped) {
                    last = Some(seen);
                    f.put(r);
                }
            }
            Got::Lost => {
                f.put(err("Mất kết nối tới nguồn NDI."));
                f.stop.wait(ms(1000));
            }
            Got::Nothing if seen.elapsed() > ms(5000) => {
                f.put(err("Nguồn NDI không gửi hình. Đang chờ."));
                seen = Instant::now();
            }
            Got::Nothing => {}
        }
    }
    lib.end_receiver(h);
}
impl PartialEq for Frame {
    fn eq(&self, o: &Frame) -> bool {
        self.seq == o.seq && self.data == o.data
    }
}

/// Follows a TriCaster picture over the socket its own web panel uses, or as single images where that socket is not
/// available.
fn run_tri(f: &Feed, t: &TriConfig, name: &str) {
    let port = if t.port == 0 { 80 } else { t.port };
    let web = Cgi::new(&t.host, port, &t.username, &t.password).hurried();
    while !f.stop.off() {
        if tri_socket(f, &web, name) {
            f.stop.wait(ms(1000));
            continue;
        }
        let until = Instant::now() + ms(10_000);
        while Instant::now() < until && !f.stop.off() {
            f.put(tri_frame(web.fetch(&format!("/v1/image?name={}", escape(name)), "image")));
            f.stop.wait(ms(300));
        }
    }
}

fn tri_frame(r: Res<Vec<u8>>) -> Res<Frame> {
    match r {
        Err(Fail::Gone(e)) if e.contains("đăng nhập") => err("TriCaster từ chối đăng nhập. Kiểm tra tài khoản LivePanel trong Thiết lập camera."),
        Err(Fail::Gone(_)) => err("Không kết nối được TriCaster. Kiểm tra địa chỉ IP trong Thiết lập camera."),
        Err(_) => err("TriCaster không gửi hình của nguồn này."),
        Ok(b) if picture_kind(&b).is_empty() => err("TriCaster gửi dữ liệu không phải hình."),
        Ok(b) => Ok(Frame { data: b, info: "TriCaster".into(), ..Default::default() }),
    }
}

/// Returns whether the socket could be opened at all.
fn tri_socket(f: &Feed, web: &Cgi, name: &str) -> bool {
    use tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};
    // A plain request first, to learn whether and how the TriCaster wants a login.
    if let Err(e @ Fail::Gone(_)) = web.fetch("/v1/version", "version") {
        f.put(tri_frame(Err(e)));
        return false;
    }
    let path = format!("/v1/video_notifications?name={}&xres=960&yres=540&q=95", escape(name));
    let Ok(mut rq) = format!("ws://{}:{}{path}", web.host, web.port).into_client_request() else { return false };
    for (_, v) in web.login(&path) {
        if let Ok(v) = HeaderValue::from_str(&v) {
            rq.headers_mut().insert("Authorization", v);
        }
    }
    let Some(addr) = (web.host.as_str(), web.port).to_socket_addrs().ok().and_then(|mut a| a.next()) else { return false };
    let Ok(s) = TcpStream::connect_timeout(&addr, ms(4000)) else { return false };
    let _ = s.set_read_timeout(Some(ms(4000)));
    let Ok((mut ws, _)) = tungstenite::client(rq, s) else { return false };
    let _ = ws.get_ref().set_read_timeout(Some(ms(500)));
    let mut last = None::<Instant>;
    while !f.stop.off() {
        match ws.read() {
            Ok(Message::Binary(b)) if last.is_none_or(|t| t.elapsed() >= EVERY) => {
                last = Some(Instant::now());
                f.put(tri_frame(Ok(b.to_vec())));
            }
            Ok(Message::Close(_)) => return true,
            Ok(_) => {}
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => return true,
        }
    }
    true
}

/// Asks another copy of the app on this computer something.
pub fn local_get(port: u16, path: &str) -> Option<Vec<u8>> {
    http_get("127.0.0.1", port, path, &[], ms(1000)).ok().filter(|r| r.status == 200).map(|r| r.body)
}
