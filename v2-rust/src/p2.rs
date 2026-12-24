//! P2 Control: XML over TCP with status over UDP. It is here for the shutter, which the CGI protocol lacks.
//!
//! The handshake and status layout follow elianterelle/p2-camera-connection (MIT, tested on the AG-CX350).
//! The $Sht* commands follow magichao326/panasonic-hc-x2-control (MIT, tested on the HC-X2 only).
use crate::cgi::md5hex;
use crate::util::*;
use serde::Serialize;
use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::{Arc, LazyLock, Mutex};

const END: &str = "</P2Control>";
const MODES: &[&str] = &["OFF", "FIX", "SyncScan", "SLOW", "AUTO"];

/// What the panels show about the P2 link.
#[derive(Clone, Default, Serialize, PartialEq, Debug)]
pub struct P2State {
    pub link: &'static str, // off, connecting, ok, error
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub shutter: String,
    pub mode: String,
    pub f: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub no_modes: Vec<String>, // shutter modes this camera has turned down
}

#[derive(Default)]
struct Link {
    conn: Option<TcpStream>,
    buf: Vec<u8>,
    auth: String,
    session: String,
    status_port: u16,
}

pub struct P2 {
    host: String,
    port: u16,
    user: String,
    pass: String,
    state: Arc<Mutex<P2State>>,
    link: Mutex<Link>, // one request and its reply at a time
    stop: Arc<Token>,
}

enum Refused {
    NotThere(String),
    No(String),
    Broken(String),
}
impl From<Refused> for Fail {
    fn from(r: Refused) -> Fail {
        match r {
            Refused::NotThere(s) | Refused::No(s) | Refused::Broken(s) => Fail::Other(s),
        }
    }
}

fn tag<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let (_, rest) = s.split_once(&format!("<{name}>"))?;
    rest.split_once(&format!("</{name}>")).map(|p| p.0)
}

impl Link {
    fn drop_conn(&mut self) {
        if let Some(c) = self.conn.take() {
            let _ = c.shutdown(Shutdown::Both);
        }
        *self = Link::default();
    }
    fn send(&mut self, inner: &str) -> Result<(), String> {
        let text = format!("<P2Control><Auth>{}</Auth><SessionID>{}</SessionID>{inner}</P2Control>", self.auth, self.session);
        self.raw(&text)
    }
    fn raw(&mut self, text: &str) -> Result<(), String> {
        let c = self.conn.as_mut().ok_or("Chưa kết nối P2.")?;
        c.write_all(text.as_bytes()).map_err(|_| "Mất kết nối P2 tới camera.".to_string())
    }
    fn receive(&mut self) -> Result<String, String> {
        loop {
            if let Some(i) = self.buf.windows(END.len()).position(|w| w == END.as_bytes()) {
                let msg = String::from_utf8_lossy(&self.buf[..i]).into_owned();
                self.buf.drain(..i + END.len());
                return Ok(msg);
            }
            if self.buf.len() > 65536 {
                return Err("Camera gửi trả lời P2 quá dài.".into());
            }
            let mut b = [0; 8192];
            match self.conn.as_mut().ok_or("Chưa kết nối P2.")?.read(&mut b) {
                Ok(0) => return Err("Camera đã đóng kết nối P2.".into()),
                Ok(n) => self.buf.extend_from_slice(&b[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return Err("Camera không trả lời qua P2.".into()),
            }
        }
    }
}

impl P2 {
    pub fn new(host: &str, port: u16, user: &str, pass: &str) -> Arc<P2> {
        let p = Arc::new(P2 {
            host: host.into(),
            port,
            user: user.into(),
            pass: pass.into(),
            state: Arc::new(Mutex::new(P2State { link: "connecting", ..Default::default() })),
            link: Mutex::default(),
            stop: Token::new(),
        });
        let q = p.clone();
        spawn(move || q.run());
        p
    }
    pub fn get(&self) -> P2State {
        self.state.get().clone()
    }
    pub fn close(&self) {
        self.stop.cancel();
        let mut l = self.link.get();
        if l.conn.is_some() && !l.session.is_empty() {
            let _ = l.send("<CamCtl>$Connect:=Off</CamCtl>");
        }
        l.drop_conn();
    }

    fn run(&self) {
        while !self.stop.off() {
            let r = self.connect().and_then(|ip| {
                let mut s = self.state.get();
                (s.link, s.error) = ("ok", String::new());
                drop(s);
                self.serve(ip)
            });
            self.link.get().drop_conn();
            if let Err(e) = r {
                *self.state.get() = P2State { link: "error", error: e, ..Default::default() };
            }
            if self.stop.wait(ms(5000)) {
                return;
            }
        }
    }

    fn serve(&self, ip: IpAddr) -> Result<(), String> {
        let state = self.state.clone();
        let port = self.link.get().status_port;
        let joined = join(port, ip, Box::new(move |b| {
            if let Some((shutter, f)) = optical(b) {
                let mut s = state.get();
                (s.shutter, s.f) = (shutter, f);
            }
        }));
        if joined.is_none() {
            self.state.get().error = "Máy tính không mở được cổng UDP nên không hiện được tốc độ shutter. Nút shutter vẫn dùng được.".into();
        }
        loop {
            self.read_mode()?;
            if self.stop.wait(ms(5000)) {
                return Ok(());
            }
            if let Err(Refused::Broken(e)) = self.command("$KpAlive:?") {
                return Err(e);
            }
        }
    }

    fn connect(&self) -> Result<IpAddr, String> {
        let mut l = self.link.get();
        l.drop_conn();
        let no = || format!("Không kết nối được cổng P2 {}. Kiểm tra số cổng trong menu NETWORK.", self.port);
        let addr = (self.host.as_str(), self.port).to_socket_addrs().ok().and_then(|mut a| a.next()).ok_or_else(no)?;
        let c = TcpStream::connect_timeout(&addr, ms(3000)).map_err(|_| no())?;
        let _ = c.set_read_timeout(Some(ms(3000)));
        let _ = c.set_write_timeout(Some(ms(3000)));
        l.conn = Some(c);
        let name = self.user.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        l.raw(&format!("<P2Control><Login>{name}</Login></P2Control>"))?;
        let reply = l.receive()?;
        let (Some(realm), Some(nonce)) = (tag(&reply, "Realm"), tag(&reply, "Nonce")) else {
            return Err("Camera không chấp nhận đăng nhập P2. Kiểm tra USER ACCOUNT và IP REMOTE.".into());
        };
        l.auth = md5hex(&format!("{}:{nonce}", md5hex(&format!("{}:{realm}:{}", self.user, self.pass))));
        l.send(r#"<Query Type="env"/>"#)?;
        let reply = l.receive()?;
        if tag(&reply, "Version").is_none() {
            return Err("Camera từ chối đăng nhập P2. Kiểm tra lại tên và mật khẩu.".into());
        }
        let digits = |s: &str| s.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok();
        l.status_port = reply.split_once("<RTInfo>").and_then(|r| r.1.split_once("<Port>")).and_then(|r| digits(r.1)).unwrap_or(self.port.wrapping_add(1));
        l.send("<CamCtl>$Connect:=On</CamCtl><CamCtl>$MyName:sRC_AllianceApp</CamCtl>")?;
        let reply = l.receive()?;
        match reply.split_once("SessionID=\"").and_then(|r| r.1.split_once('"')) {
            Some((id, _)) if !id.is_empty() => l.session = id.into(),
            _ => return Err("Camera không mở phiên P2. Có thể bộ điều khiển khác đang giữ kết nối.".into()),
        }
        Ok(addr.ip())
    }

    fn command(&self, text: &str) -> Result<String, Refused> {
        let name = text.split(':').next().unwrap_or("");
        let mut l = self.link.get();
        if l.conn.is_none() || l.session.is_empty() {
            return Err(Refused::Broken("Chưa kết nối P2 nên chưa chỉnh được shutter.".into()));
        }
        let mut sent = l.send(&format!("<CamCtl>{text}</CamCtl>"));
        for _ in 0..10 {
            let Ok(()) = sent else { break };
            match l.receive() {
                Ok(r) => {
                    if r.contains("Not Support") || r.contains(&format!("{name}:!")) {
                        return Err(Refused::NotThere(format!("Camera từ chối lệnh {text}: không hỗ trợ")));
                    }
                    if let Some(e) = tag(&r, "Error") {
                        return Err(Refused::No(format!("Camera từ chối lệnh {text}: {}", e.trim())));
                    }
                    if r.contains(&format!("{name}:")) {
                        return Ok(r); // Anything else is unsolicited.
                    }
                }
                Err(e) => sent = Err(e),
            }
        }
        // A late reply would be mistaken for the next command's, so the session starts afresh.
        l.drop_conn();
        Err(Refused::Broken(format!("Camera không trả lời lệnh {text}. Đang kết nối lại P2.")))
    }

    fn read_mode(&self) -> Result<(), String> {
        let mode = match self.command("$ShtSel:?") {
            Ok(r) => r.split_once("$ShtSel:s").map(|r| r.1.chars().take_while(|c| c.is_alphanumeric() || *c == '.' || *c == '_').collect()).unwrap_or_default(),
            Err(Refused::Broken(e)) => return Err(e),
            Err(_) => String::new(),
        };
        self.state.get().mode = mode;
        Ok(())
    }

    pub fn set_mode(&self, mode: &str) -> Res<()> {
        if !MODES.contains(&mode) {
            return err("Chế độ shutter không hợp lệ.");
        }
        if let Err(e) = self.command(&format!("$ShtSel:={mode}")) {
            if let Refused::NotThere(_) = e {
                self.state.get().no_modes.push(mode.into());
            }
            return Err(e.into());
        }
        self.read_mode().map_err(Fail::Other)
    }

    pub fn step(&self, d: i32) -> Res<()> {
        if d.abs() != 1 {
            return err("Shutter chỉ chỉnh từng nấc một.");
        }
        let name = if self.get().mode == "SyncScan" { "$ShtSync" } else { "$ShtFix" };
        self.command(&format!("{name}:{d:+}"))?;
        Ok(())
    }
}

/// Reads the shutter and F-number from a type 0x06 status packet.
pub fn optical(b: &[u8]) -> Option<(String, String)> {
    if b.len() < 58 || b[0] != 6 {
        return None;
    }
    let f = match u16::from_be_bytes([b[8], b[9]]) {
        0 => "OPEN".into(),
        0xFFFF => "CLOSE".into(),
        n => format!("{}{}", if b[57] & 4 != 0 { "F" } else { "T" }, n as f64 / 10.0),
    };
    let speed = u16::from_be_bytes([b[46], b[47]]);
    let shutter = match b[48] & 15 {
        0 => "OFF".into(),
        1 => format!("1/{speed}"),
        3 | 6 | 8 => format!("1/{speed}.{}", b[49]),
        4 => "HALF".into(),
        5 => format!("{speed}.{}°", b[49]),
        _ => String::new(),
    };
    Some((shutter, f))
}

/// One UDP socket per port is shared between cameras, told apart by address, so that several cameras may keep the
/// same factory port.
type Heard = Box<dyn Fn(&[u8]) + Send>;
struct Port {
    sock: UdpSocket,
    peers: HashMap<IpAddr, Heard>,
    stop: Arc<Token>,
}
static PORTS: LazyLock<Mutex<HashMap<u16, Port>>> = LazyLock::new(Mutex::default);

struct Joined {
    port: u16,
    ip: IpAddr,
    stop: Arc<Token>,
}
impl Drop for Joined {
    fn drop(&mut self) {
        self.stop.cancel();
        let mut all = PORTS.get();
        if let Some(p) = all.get_mut(&self.port) {
            p.peers.remove(&self.ip);
            if p.peers.is_empty() {
                p.stop.cancel();
                all.remove(&self.port);
            }
        }
    }
}

fn join(port: u16, ip: IpAddr, f: Heard) -> Option<Joined> {
    let mut all = PORTS.get();
    if !all.contains_key(&port) {
        // A camera on this very computer (the trial mode) already owns the port. Windows would let both have it and
        // then deliver everything to the camera, so take a free one.
        let own = if ip.is_loopback() { 0 } else { port };
        // Port taken: the camera answers whichever port the heartbeat came from.
        let sock = UdpSocket::bind(("0.0.0.0", own)).or_else(|_| UdpSocket::bind(("0.0.0.0", 0))).ok()?;
        sock.set_read_timeout(Some(ms(500))).ok()?;
        let (ear, stop) = (sock.try_clone().ok()?, Token::new());
        let end = stop.clone();
        spawn(move || {
            let mut b = [0; 2048];
            while !end.off() {
                match ear.recv_from(&mut b) {
                    Ok((n, from)) => {
                        if let Some(f) = PORTS.get().get(&port).and_then(|p| p.peers.get(&from.ip())) {
                            f(&b[..n]);
                        }
                    }
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                    Err(_) => std::thread::sleep(ms(50)), // Windows reports an unreachable peer here; the socket is still good.
                }
            }
        });
        all.insert(port, Port { sock, peers: HashMap::new(), stop });
    }
    let p = all.get_mut(&port)?;
    p.peers.insert(ip, f);
    let (sock, stop) = (p.sock.try_clone().ok()?, Token::new());
    let end = stop.clone();
    spawn(move || loop {
        let _ = sock.send_to(&[0xff, 1, 0xff], SocketAddr::new(ip, port));
        if end.wait(ms(5000)) {
            return;
        }
    });
    Some(Joined { port, ip, stop })
}
