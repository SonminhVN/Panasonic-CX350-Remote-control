//! A stand-in for a camera, for the trial mode and the tests. It is written from the same documents as the client,
//! so it proves that the two agree, not that a real CX350 does.
use crate::cgi::{auth_fields, md5hex};
use crate::config::CamConfig;
use crate::lens::{ZOOM_MAX, ZOOM_MIN};
use crate::params::PARAMS;
use crate::util::*;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const USER: &str = "demo";
pub const PASS: &str = "demo-pass";
const SPEEDS: &[u16] = &[50, 60, 100, 120, 250, 500, 1000, 2000];

/// Moves at a speed, as the camera's zoom and focus do.
pub struct Axis {
    pub pos: f64,
    pub speed: f64,
    at: Instant,
    pub per_speed: f64, // positions a second for each step of speed
    pub dead: f64,      // speeds up to this do not move it
}
impl Axis {
    fn new(pos: f64) -> Axis {
        Axis { pos, speed: 0.0, at: Instant::now(), per_speed: 20.0, dead: 0.0 }
    }
    pub fn now(&mut self) -> i32 {
        let t = Instant::now();
        if self.speed.abs() > self.dead {
            self.pos = (self.pos + self.speed * self.per_speed * (t - self.at).as_secs_f64()).clamp(ZOOM_MIN as f64, ZOOM_MAX as f64);
        }
        self.at = t;
        self.pos as i32
    }
}

pub struct Inner {
    pub regs: HashMap<String, String>, // control command name -> data
    pub missing: HashSet<String>,      // commands to answer with 404
    pub all404: bool,
    pub agc: bool,
    pub rec: bool,
    pub kelvin: i32,
    pub tells_f: bool,
    pub zoom: Axis,
    pub focus: Axis,
    pub log: Vec<String>,
    pub scene: Option<Arc<image::RgbImage>>, // colour bars without one
    pub light: f64,
    pub tint: [f64; 3], // of the light on the scene
    pub haze: [f64; 3], // of the blacks
    mode: String,
    speed: usize,
    peer: Option<SocketAddr>,
    conns: Vec<TcpStream>,
}

pub struct Mock {
    pub s: Mutex<Inner>,
    web: Arc<tiny_http::Server>,
    pub web_port: u16,
    p2_port: u16,
    udp: UdpSocket,
    stop: Arc<Token>,
}

impl Mock {
    pub fn new() -> std::io::Result<Arc<Mock>> {
        let mut regs: HashMap<String, String> = PARAMS.iter().map(|p| (p.set.clone(), format!("{:0w$X}", p.zero.max(p.min), w = p.width))).collect();
        for (k, v) in [("OGU", "08"), ("ORV", "266"), ("OAW", "3")] {
            regs.insert(k.into(), v.into());
        }
        let (web, tcp, udp) = (TcpListener::bind("127.0.0.1:0")?, TcpListener::bind("127.0.0.1:0")?, UdpSocket::bind("127.0.0.1:0")?);
        udp.set_read_timeout(Some(ms(300)))?;
        let (web_port, p2_port) = (web.local_addr()?.port(), tcp.local_addr()?.port());
        let web = Arc::new(tiny_http::Server::from_listener(web, None).map_err(std::io::Error::other)?);
        let m = Arc::new(Mock {
            s: Mutex::new(Inner {
                regs, missing: HashSet::new(), all404: false, agc: false, rec: false, kelvin: 5600, tells_f: false,
                zoom: Axis::new(2048.0), focus: Axis::new(2304.0), log: vec![], scene: None, light: 1.0, tint: [1.0; 3], haze: [0.0; 3], mode: "FIX".into(), speed: 1, peer: None, conns: vec![],
            }),
            web, web_port, p2_port, udp, stop: Token::new(),
        });
        let a = m.clone();
        spawn(move || while let Ok(rq) = a.web.recv() { a.answer(rq) });
        let a = m.clone();
        spawn(move || {
            for c in tcp.incoming() {
                if a.stop.off() {
                    return;
                }
                if let Ok(c) = c {
                    if let Ok(k) = c.try_clone() {
                        a.s.get().conns.push(k);
                    }
                    let a = a.clone();
                    spawn(move || a.session(c));
                }
            }
        });
        let a = m.clone();
        spawn(move || {
            let mut b = [0; 64];
            while !a.stop.off() {
                if let Ok((3, from)) = a.udp.recv_from(&mut b) && b[..3] == [0xff, 1, 0xff] {
                    a.s.get().peer = Some(from);
                    a.push();
                }
            }
        });
        Ok(m)
    }
    pub fn config(&self, name: &str) -> CamConfig {
        CamConfig { name: name.into(), host: "127.0.0.1".into(), http_port: self.web_port as i32, p2: true, p2_port: self.p2_port as i32, ..Default::default() }
    }
    pub fn close(&self) {
        self.stop.cancel();
        self.web.unblock();
        let _ = TcpStream::connect(("127.0.0.1", self.p2_port));
        for c in self.s.get().conns.drain(..) {
            let _ = c.shutdown(std::net::Shutdown::Both);
        }
    }
    #[cfg(test)]
    pub fn saw(&self, cmd: &str) -> bool {
        self.s.get().log.iter().any(|l| l == cmd)
    }

    fn answer(&self, rq: tiny_http::Request) {
        let url = rq.url().to_string();
        let header = |k: &str| rq.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(k)).map(|h| h.value.as_str().to_string()).unwrap_or_default();
        let got: HashMap<String, String> = auth_fields(&header("Authorization")).into_iter().collect();
        let g = |k: &str| got.get(k).cloned().unwrap_or_default();
        let want = md5hex(&format!("{}:n1:{}:{}:auth:{}", md5hex(&format!("{USER}:Control:{PASS}")), g("nc"), g("cnonce"), md5hex(&format!("GET:{url}"))));
        if g("response") != want {
            let h = tiny_http::Header::from_bytes("WWW-Authenticate", r#"Digest realm="Control", nonce="n1", qop="auth""#).unwrap();
            let _ = rq.respond(tiny_http::Response::empty(401).with_header(h));
            return;
        }
        let r = self.reply(&url);
        let _ = match r {
            Some(b) => rq.respond(tiny_http::Response::from_data(b)),
            None => rq.respond(tiny_http::Response::empty(404)),
        };
    }

    fn reply(&self, url: &str) -> Option<Vec<u8>> {
        let mut s = self.s.get();
        let path = url.trim_start_matches("/cgi-bin/").to_string();
        let (name, q) = path.split_once('?').unwrap_or((&path, ""));
        let field = |k: &str| q.split('&').filter_map(|p| p.split_once('=')).find(|p| p.0 == k).map(|p| p.1.replace("%23", "#")).unwrap_or_default();
        let cmd = field("cmd");
        if s.all404 || s.missing.contains(name) {
            s.log.push(cmd);
            return None;
        }
        match name {
            "aw_cam" => {
                s.log.push(cmd.clone());
                let head = cmd.rsplit_once(':').map_or(cmd.clone(), |p| p.0.to_string() + ":");
                if s.missing.contains(&cmd) || s.missing.contains(&head) {
                    return None;
                }
                s.cam(&cmd).map(String::into_bytes)
            }
            "aw_ptz" => {
                s.log.push(cmd.clone());
                Some(s.ptz(&cmd).into_bytes())
            }
            "getinfo" => Some(b"MAC=00-00-00-00-00-00\r\nVERSION=7.20-00-0.00\r\nNAME=AG-CX350\r\n".to_vec()),
            "get_state" => Some(format!("rec: {}\r\nrec_counter: 00:00:00\r\n", if s.rec { "on" } else { "off" }).into_bytes()),
            "view.cgi" => Some(s.picture()),
            "sdctrl" => {
                s.rec = field("save") == "start";
                Some(vec![])
            }
            _ => {
                s.log.push(path.clone());
                Some(vec![])
            }
        }
    }

    fn session(&self, mut c: TcpStream) {
        let token = md5hex(&format!("{}:n2", md5hex(&format!("{USER}:MovieRemote:{PASS}"))));
        let (mut buf, mut b) = (String::new(), [0; 4096]);
        loop {
            let Ok(n @ 1..) = c.read(&mut b) else { return };
            buf += &String::from_utf8_lossy(&b[..n]);
            while let Some((msg, rest)) = buf.split_once("</P2Control>") {
                let (msg, rest) = (msg.to_string(), rest.to_string());
                buf = rest;
                let out = if msg.contains("<Login>") {
                    "<Response><Realm>MovieRemote</Realm><Nonce>n2</Nonce></Response>".into()
                } else if !msg.contains(&format!("<Auth>{token}</Auth>")) {
                    "<Error>Authentication failed</Error>".into()
                } else if msg.contains("<Query") {
                    let port = self.udp.local_addr().map_or(0, |a| a.port());
                    format!("<Response><Version>2.0</Version><RTInfo><Port>{port}/udp</Port></RTInfo></Response>")
                } else {
                    let cmds = msg.split("<CamCtl>").skip(1).filter_map(|p| p.split_once("</CamCtl>"));
                    cmds.map(|p| format!(r#"<CamCtl SessionID="7">{}</CamCtl>"#, self.s.get().p2(p.0))).collect()
                };
                // Two writes, because a real reply may also arrive in pieces.
                let _ = c.write_all(format!("<P2Control>{out}</P2Con").as_bytes());
                let _ = c.write_all(b"trol>");
                self.push();
            }
        }
    }

    fn push(&self) {
        let s = self.s.get();
        let Some(peer) = s.peer else { return };
        let mut p = [0u8; 65];
        (p[0], p[9], p[57]) = (6, 28, 4);
        p[46..48].copy_from_slice(&SPEEDS[s.speed].to_be_bytes());
        p[48] = match s.mode.as_str() {
            "OFF" => 0,
            "SyncScan" => 3,
            _ => 1,
        };
        let _ = self.udp.send_to(&p, peer);
    }
}

fn hex(s: &str) -> i32 {
    i32::from_str_radix(s, 16).unwrap_or(0)
}

impl Inner {
    fn ptz(&mut self, cmd: &str) -> String {
        match cmd {
            "#GZ" => return format!("gz{:03X}", self.zoom.now()),
            "#AXF" => return format!("axf{:03X}", self.focus.now()),
            _ => {}
        }
        if let Some(v) = cmd.strip_prefix("#AXF") {
            if self.regs["OAF"] == "1" {
                return "eR3:axf".into();
            }
            self.focus.now();
            self.focus.pos = hex(v) as f64;
        } else if cmd.starts_with("#Z") || cmd.starts_with("#F") {
            let a = if cmd.starts_with("#Z") { &mut self.zoom } else { &mut self.focus };
            a.now();
            a.speed = cmd[2..].parse::<f64>().unwrap_or(50.0) - 50.0;
            return format!("{}S{}", cmd[1..2].to_lowercase(), &cmd[2..]);
        }
        cmd[1..].to_lowercase()
    }

    fn cam(&mut self, cmd: &str) -> Option<String> {
        let same = Some(cmd.to_string());
        match cmd {
            "OWS" | "OAS" => return Some(String::new()),
            "QIF" => return self.tells_f.then(|| "OIF:28".into()),
            "QGU" => return Some(format!("OGU:{}", if self.agc { "80" } else { &self.regs["OGU"] })),
            "QID" => return Some("OID:AG-CX350".into()),
            "QSE:77" => return Some("OSE:77:1".into()),
            "QSI:20" | "QSJ:4A" => return Some(format!("O{}:{:05X}{}", &cmd[1..], self.kelvin, (self.regs["OAW"] == "0") as i32)),
            "OSE:69:1" => return same,
            _ => {}
        }
        if let Some(v) = cmd.strip_prefix("OGU:") {
            match hex(v) {
                0x80 => self.agc = true,
                v if self.agc || v == 0x81 => self.agc = false,
                _ => {
                    self.regs.insert("OGU".into(), v.into());
                }
            }
            return same;
        }
        let (name, data) = cmd.rsplit_once(':').unwrap_or((cmd, ""));
        if ["OSI:1E", "OSI:1F", "OSJ:48", "OSJ:49"].contains(&name) && (1..=10).contains(&hex(data)) {
            self.kelvin += hex(data) * if name.ends_with("1F") || name.ends_with("49") { -50 } else { 50 };
            return same;
        }
        if cmd.starts_with('Q') {
            return PARAMS.iter().find(|p| p.query == cmd).map(|p| format!("O{}:{}", &cmd[1..], self.regs[&p.set]));
        }
        if !self.regs.contains_key(name) {
            return None;
        }
        if name == "ORV" && self.regs["ORS"] == "1" {
            return Some("ER3:ORV".into());
        }
        self.regs.insert(name.into(), data.into());
        same
    }

    /// The scene as this camera would show it: every setting that AUTO works with acts on it.
    fn picture(&self) -> Vec<u8> {
        let raw = |k: &str| hex(&self.regs[k]) as f64;
        let ped = |k: &str| (raw(k) - 150.0) / 100.0 * 0.07;
        let iris = raw("ORV");
        let stops = if iris < 1.0 { -9.0 } else { -2.0 * crate::lens::f_number(iris as i32, 0, &[]).log2() + 2.0 * 6.2f64.log2() };
        let light = self.light * 2f64.powf((stops + (raw("OGU") - 8.0) / 6.0) * 0.45);
        let warm = (self.kelvin as f64 / 5600.0).powf(0.45);
        let gain = [light * self.tint[0] * warm * (1.0 + (raw("OSG:39") - 2048.0) / 200.0 * 0.3), light * self.tint[1], light * self.tint[2] / warm * (1.0 + (raw("OSG:3A") - 2048.0) / 200.0 * 0.3)];
        let base = (raw("OSJ:0F") - 2048.0) / 200.0 * 0.12;
        let lift = [base + ped("ORP") + self.haze[0], base + ped("OSJ:10") + self.haze[1], base + ped("OBP") + self.haze[2]];
        let mut img = match &self.scene {
            Some(s) => (**s).clone(),
            None => image::RgbImage::from_fn(416, 240, |x, _| {
                let bar = 7 - x * 8 / 416;
                let on = |i: u32| if bar >> i & 1 == 1 { 128 } else { 0 };
                image::Rgb([on(1), on(2), on(0)])
            }),
        };
        for p in img.pixels_mut() {
            for k in 0..3 {
                p.0[k] = ((p.0[k] as f64 / 255.0 * gain[k] + lift[k]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            }
        }
        let mut out = std::io::Cursor::new(vec![]);
        let _ = img.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90));
        out.into_inner()
    }

    fn p2(&mut self, cmd: &str) -> String {
        self.log.push(cmd.into());
        let (name, arg) = cmd.split_once(':').unwrap_or((cmd, ""));
        match name {
            "$ShtSel" => {
                if arg == "=SLOW" && self.missing.contains("SLOW") {
                    return "Not Supported".into();
                }
                if let Some(m) = arg.strip_prefix('=') {
                    self.mode = m.into();
                }
                format!("$ShtSel:s{}", self.mode)
            }
            "$ShtFix" | "$ShtSync" => {
                self.speed = (self.speed as i32 + arg.parse::<i32>().unwrap_or(0)).clamp(0, SPEEDS.len() as i32 - 1) as usize;
                format!("{name}:#")
            }
            "$KpAlive" => "$KpAlive:sOk".into(),
            _ => cmd.into(),
        }
    }
}
