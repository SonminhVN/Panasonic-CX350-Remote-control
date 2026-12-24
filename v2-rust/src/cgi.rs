//! The PTZ Control Protocol over HTTP.
use crate::params::*;
use crate::util::*;
use md5::{Digest, Md5};
use serde::Deserialize;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The pause the PTZ interface specification asks for between commands.
const GAP: Duration = Duration::from_millis(130);

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// One plain GET. The specification rules out Keep-Alive, and a camera is never behind a proxy.
pub fn http_get(host: &str, port: u16, path: &str, extra: &[(String, String)], patience: Duration) -> io::Result<Reply> {
    let end = Instant::now() + patience;
    let odd = || io::Error::new(io::ErrorKind::InvalidData, "odd reply");
    let addr = (host, port).to_socket_addrs()?.next().ok_or_else(odd)?;
    let mut s = TcpStream::connect_timeout(&addr, patience)?;
    s.set_nodelay(true)?;
    s.set_write_timeout(Some(patience))?;
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\nAccept: */*\r\n");
    for (k, v) in extra {
        req += &format!("{k}: {v}\r\n");
    }
    s.write_all((req + "\r\n").as_bytes())?;
    let mut buf = Vec::new();
    let mut more = |buf: &mut Vec<u8>| -> io::Result<bool> {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() || buf.len() > 8 << 20 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        s.set_read_timeout(Some(left))?;
        let mut b = [0; 16384];
        let n = match s.read(&mut b) {
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset && !buf.is_empty() => 0,
            r => r?,
        };
        buf.extend_from_slice(&b[..n]);
        Ok(n > 0)
    };
    let find = |b: &[u8], what: &[u8]| b.windows(what.len()).position(|w| w == what);
    let head = loop {
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            break i;
        }
        if !more(&mut buf)? {
            return Err(odd());
        }
    };
    let text = String::from_utf8_lossy(&buf[..head]).into_owned();
    let mut body = buf.split_off(head + 4);
    let mut lines = text.split("\r\n");
    let status = lines.next().and_then(|l| l.split(' ').nth(1)).and_then(|s| s.parse().ok()).ok_or_else(odd)?;
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.to_lowercase(), v.trim().to_string())).collect();
    let field = |k: &str| headers.iter().find(|h| h.0 == k).map(|h| h.1.clone());
    if status == 204 || status == 304 {
        body.clear();
    } else if field("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        let mut out = Vec::new();
        let mut at = 0;
        loop {
            let Some(i) = find(&body[at..], b"\r\n") else {
                if !more(&mut body)? {
                    return Err(odd());
                }
                continue;
            };
            let line = String::from_utf8_lossy(&body[at..at + i]).into_owned();
            let n = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16).map_err(|_| odd())?;
            if n > 8 << 20 {
                return Err(odd());
            }
            while body.len() < at + i + 2 + n + 2 {
                if !more(&mut body)? {
                    return Err(odd());
                }
            }
            if n == 0 {
                break;
            }
            out.extend_from_slice(&body[at + i + 2..at + i + 2 + n]);
            at += i + 2 + n + 2;
        }
        body = out;
    } else if let Some(n) = field("content-length").and_then(|v| v.parse::<usize>().ok()) {
        while body.len() < n {
            if !more(&mut body)? {
                return Err(odd());
            }
        }
        body.truncate(n);
    } else {
        while more(&mut body)? {}
    }
    Ok(Reply { status, headers, body })
}

pub fn md5hex(s: &str) -> String {
    Md5::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Splits name=value and name="value" pairs.
pub fn auth_fields(s: &str) -> Vec<(String, String)> {
    let mut out = vec![];
    let mut rest = s;
    while let Some(eq) = rest.find('=') {
        let name = rest[..eq].rsplit(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or("").to_lowercase();
        rest = &rest[eq + 1..];
        let value;
        if let Some(q) = rest.strip_prefix('"') {
            let end = q.find('"').unwrap_or(q.len());
            value = &q[..end];
            rest = q.get(end + 1..).unwrap_or("");
        } else {
            let end = rest.find([',', ' ']).unwrap_or(rest.len());
            value = &rest[..end];
            rest = &rest[end..];
        }
        out.push((name, value.to_string()));
    }
    out
}

#[derive(Default)]
struct Login {
    last: Option<Instant>,
    digest: Option<Vec<(String, String)>>, // the camera's challenge
    basic: bool,
    nc: u32,
}

pub struct Cgi {
    pub host: String,
    pub port: u16,
    user: String,
    pass: String,
    gap: Duration,
    s: Mutex<Login>,
}

impl Login {
    /// Picks a login scheme from the challenge, digest before basic.
    fn learn(&mut self, headers: &[(String, String)]) -> bool {
        (self.digest, self.basic, self.nc) = (None, false, 0);
        for (_, v) in headers.iter().filter(|h| h.0 == "www-authenticate") {
            let low = v.to_lowercase();
            if let Some(at) = low.find("digest ") {
                let end = low[at..].find("basic realm").map_or(v.len(), |i| at + i);
                self.digest = Some(auth_fields(&v[at + 7..end]));
                self.basic = false;
                return true;
            }
            self.basic |= low.contains("basic realm") || low.starts_with("basic");
        }
        self.basic
    }
}

impl Cgi {
    pub fn new(host: &str, port: u16, user: &str, pass: &str) -> Cgi {
        Cgi { host: host.into(), port, user: user.into(), pass: pass.into(), gap: GAP, s: Mutex::default() }
    }
    /// For servers other than a camera, which need no pause between requests.
    pub fn hurried(self) -> Cgi {
        Cgi { gap: Duration::ZERO, ..self }
    }

    pub fn cam(&self, cmd: &str) -> Res<String> {
        let res = if cmd == "OWS" || cmd == "OAS" { 0 } else { 1 };
        self.text(&format!("/cgi-bin/aw_cam?cmd={cmd}&res={res}"), cmd)
    }
    pub fn ptz(&self, cmd: &str) -> Res<String> {
        self.text(&format!("/cgi-bin/aw_ptz?cmd=%23{cmd}&res=1"), &format!("#{cmd}"))
    }
    pub fn text(&self, path: &str, name: &str) -> Res<String> {
        let b = self.fetch(path, name)?;
        let body = String::from_utf8_lossy(&b).trim().to_string();
        let low = body.to_lowercase();
        let r = low.strip_prefix('e').unwrap_or(&low).as_bytes();
        if r.len() >= 2 && r[0] == b'r' && (b'1'..=b'3').contains(&r[1]) && (r.len() == 2 || r[2] == b':') {
            return err(format!("Camera từ chối lệnh {name} ({body})."));
        }
        Ok(body)
    }

    pub fn fetch(&self, path: &str, name: &str) -> Res<Vec<u8>> {
        let mut s = self.s.get();
        let mut r = self.once(&mut s, path);
        if let Ok(a) = &r
            && a.status == 401
            && !self.user.is_empty()
            && s.learn(&a.headers)
        {
            r = self.once(&mut s, path);
        }
        let Ok(r) = r else { return Err(Fail::Gone("Không kết nối được camera. Kiểm tra IP và dây mạng.".into())) };
        match r.status {
            200 | 204 => Ok(r.body),
            401 => {
                (s.digest, s.basic) = (None, false);
                Err(Fail::Gone("Camera từ chối đăng nhập. Kiểm tra lại tên và mật khẩu USER ACCOUNT.".into()))
            }
            404 => Err(Fail::Missing(format!(
                "Camera không hỗ trợ lệnh {name} (404). Nếu lệnh nào cũng lỗi, đặt IP REMOTE thành ENABLE(HOLD) hoặc bật chế độ NDI|HX."
            ))),
            400 => err(format!("Camera không nhận lệnh {name} ở chế độ hiện tại.")),
            n => err(format!("Camera trả về HTTP {n} cho lệnh {name}.")),
        }
    }

    fn once(&self, s: &mut Login, path: &str) -> io::Result<Reply> {
        if let Some(l) = s.last {
            std::thread::sleep((l + self.gap).saturating_duration_since(Instant::now()));
        }
        let h = self.header(s, path);
        let r = http_get(&self.host, self.port, path, &h, ms(2500));
        s.last = Some(Instant::now());
        r
    }

    /// The login for one GET request, once the other side has asked for one.
    pub fn login(&self, uri: &str) -> Vec<(String, String)> {
        self.header(&mut self.s.get(), uri)
    }
    fn header(&self, s: &mut Login, uri: &str) -> Vec<(String, String)> {
        let v = if let Some(d) = s.digest.clone() {
            s.nc += 1;
            digest(&d, &self.user, &self.pass, uri, s.nc)
        } else if s.basic {
            format!("Basic {}", base64(format!("{}:{}", self.user, self.pass).as_bytes()))
        } else {
            return vec![];
        };
        vec![("Authorization".into(), v)]
    }

    // ---- reading -------------------------------------------------------

    /// Asks for one setting and returns what it learned.
    pub fn read(&self, id: &str) -> Res<Values> {
        let one = |v: i32| Ok(Values::from([(id.to_string(), v)]));
        match id {
            "gain" => {
                let v = self.number("QGU", "OGU")?;
                Ok(if v == 0x80 { Values::from([("agc".into(), 1)]) } else { Values::from([("agc".into(), 0), ("gain".into(), v - 8)]) })
            }
            "kelvin" | "awb_kelvin" => {
                let q = if id == "kelvin" { "QSI:20" } else { "QSJ:4A" };
                one(kelvin_reply(q, &self.cam(q)?)?)
            }
            "zoom_pos" | "focus_pos" => {
                let cmd = if id == "zoom_pos" { "GZ" } else { "AXF" };
                let body = self.ptz(cmd)?;
                let v = body.get(..cmd.len()).filter(|n| n.eq_ignore_ascii_case(cmd)).and_then(|_| body.get(cmd.len()..cmd.len() + 3));
                match v.and_then(|v| i32::from_str_radix(v, 16).ok()) {
                    Some(v) => one(v),
                    None => Err(strange(&format!("#{cmd}"), &body)),
                }
            }
            "rec" => {
                let body = self.text("/cgi-bin/get_state", "get_state")?;
                for l in body.lines() {
                    if let Some((k, v)) = l.split_once([':', '='])
                        && k.trim().eq_ignore_ascii_case("rec")
                    {
                        return one(v.trim().to_lowercase().starts_with("on") as i32);
                    }
                }
                Err(strange("get_state", &body))
            }
            "preview" => self.snapshot().map(|_| Values::new()),
            // Documented for other Panasonic cameras only; a CX350 without it answers 404.
            "f_no" => one(self.number("QIF", "OIF")?),
            "freq" => one(self.number("QSE:77", "OSE:77")?),
            _ => {
                let p = param(id).ok_or_else(|| Fail::Other("Không có thông số này.".into()))?;
                one(self.number(&p.query, &p.set)?)
            }
        }
    }

    /// Reads a "XXX:hex" reply. It starts with the control command or with the query's name after O; the
    /// specification uses both.
    fn number(&self, q: &str, set: &str) -> Res<i32> {
        let body = self.cam(q)?;
        let v = body.rsplit_once(':').filter(|(n, _)| n.eq_ignore_ascii_case(set) || n.eq_ignore_ascii_case(&format!("O{}", &q[1..])));
        v.and_then(|(_, d)| i32::from_str_radix(d.trim_start_matches("0x"), 16).ok()).ok_or_else(|| strange(q, &body))
    }

    // ---- writing -------------------------------------------------------

    fn then(&self, id: &str, cmds: &[String]) -> Res<Values> {
        for c in cmds {
            self.cam(c)?;
        }
        if id.is_empty() { Ok(Values::new()) } else { self.read(id) }
    }

    /// Runs one control and returns the values that changed.
    pub fn write(&self, id: &str, v: i32) -> Res<Values> {
        let none = Ok(Values::new());
        match id {
            "agc" => self.then("gain", &[if v == 1 { "OGU:80" } else { "OGU:81" }.into()]),
            "gain" | "gain_step" => {
                let now = self.read("gain")?;
                let agc = now.get("agc") == Some(&1);
                let mut v = v;
                if id == "gain_step" {
                    limit(v, -12, 12, "Bước gain")?;
                    if agc {
                        return self.then("gain", &["OGU:81".into()]); // The first press only takes over, without a jump.
                    }
                    v = (now.get("gain").unwrap_or(&0) + v).clamp(-6, 42);
                }
                limit(v, -6, 42, "Gain")?;
                let set = format!("OGU:{:02X}", v + 8);
                if agc { self.then("gain", &["OGU:81".into(), set]) } else { self.then("gain", &[set]) }
            }
            "kelvin_step" | "awb_kelvin_step" => {
                limit(v, -10, 10, "Bước nhiệt màu")?;
                if v == 0 {
                    return none;
                }
                let (up, down, read) = if id == "kelvin_step" { ("OSI:1E", "OSI:1F", "kelvin") } else { ("OSJ:48", "OSJ:49", "awb_kelvin") };
                self.then(read, &[format!("{}:{:X}", if v < 0 { down } else { up }, v.abs())])
            }
            "awb" => self.then("", &["OWS".into()]),
            "abb" => self.then("", &["OAS".into()]),
            "push_af" => self.then("", &["OSE:69:1".into()]),
            "zoom" | "focus" => {
                limit(v, 1, 99, "Tốc độ")?;
                self.ptz(&format!("{}{v:02}", if id == "zoom" { "Z" } else { "F" }))?;
                none
            }
            "focus_pos" => {
                limit(v, 0x555, 0xF93, "Vị trí nét")?;
                self.ptz(&format!("AXF{v:03X}"))?;
                Ok(Values::from([(id.into(), v)]))
            }
            "record" => self.text(&format!("/cgi-bin/sdctrl?save={}", if v == 1 { "start" } else { "end" }), "sdctrl").and(none),
            "rtmp" | "srt" => self.text(&format!("/cgi-bin/{id}_ctrl?cmd={}", if v == 1 { "start" } else { "stop" }), &format!("{id}_ctrl")).and(none),
            _ => {
                let p = param(id).ok_or_else(|| Fail::Other("Không có thông số này.".into()))?;
                self.cam(&p.encode(v)?)?;
                let mut out = Values::from([(id.to_string(), v)]);
                if id == "wb"
                    && let Ok(k) = self.read("kelvin")
                {
                    out.extend(k);
                }
                Ok(out)
            }
        }
    }

    pub fn set_stream(&self, s: &Stream) -> Res<()> {
        let mut q: Vec<(&str, String)> = vec![];
        let path = match s.kind.as_str() {
            "rtmp" => {
                if s.url.is_empty() {
                    return err("Nhập địa chỉ máy chủ RTMP.");
                }
                q.extend([("url", s.url.clone()), ("type", if s.key.is_empty() { "0" } else { "1" }.into())]);
                if !s.key.is_empty() {
                    q.push(("key", s.key.clone()));
                }
                "set_rtmp_param"
            }
            "srt" => {
                if s.addr.is_empty() || !(1..=65535).contains(&s.port) || !(0..=3).contains(&s.encryption) {
                    return err("Nhập địa chỉ IP và cổng SRT hợp lệ.");
                }
                // The CX series only supports client mode.
                q.extend([("mode", "0".into()), ("dip_addr", s.addr.clone()), ("dport", s.port.to_string()), ("encryption", s.encryption.to_string()),
                    ("passphrase", s.passphrase.clone()), ("streamid", s.streamid.clone())]);
                "set_srt_info"
            }
            _ => return err("Loại stream không hợp lệ."),
        };
        q.sort();
        let q: Vec<String> = q.iter().map(|(k, v)| format!("{k}={}", escape(v))).collect();
        self.text(&format!("/cgi-bin/{path}?{}", q.join("&")), path).map(|_| ())
    }

    /// The camera's model and firmware version, as far as it tells them.
    pub fn identify(&self) -> (String, String) {
        let mut model = self.cam("QID").map(|b| b.trim_start_matches("OID:").to_string()).unwrap_or_default();
        let mut version = String::new();
        for l in self.text("/cgi-bin/getinfo?FILE=1", "getinfo").unwrap_or_default().lines() {
            match l.trim().split_once('=') {
                Some(("VERSION", v)) => version = v.trim_matches([' ', '"']).into(),
                Some(("NAME", v)) if model.is_empty() => model = v.trim_matches([' ', '"']).into(),
                _ => {}
            }
        }
        (model, version)
    }

    pub fn snapshot(&self) -> Res<Vec<u8>> {
        let b = self.fetch("/cgi-bin/view.cgi?action=snapshot", "view.cgi")?;
        if picture_kind(&b) != "image/jpeg" {
            return err("Camera không trả về ảnh.");
        }
        Ok(b)
    }
}

/// The RTMP or SRT destination.
#[derive(Clone, Default, Deserialize)]
#[serde(default)]
pub struct Stream {
    pub kind: String,
    pub url: String,
    pub key: String,
    pub addr: String,
    pub port: i32,
    pub encryption: i32,
    pub passphrase: String,
    pub streamid: String,
}

fn digest(d: &[(String, String)], user: &str, pass: &str, uri: &str, nc: u32) -> String {
    let get = |k: &str| d.iter().find(|f| f.0 == k).map_or("", |f| f.1.as_str());
    let (realm, nonce) = (get("realm"), get("nonce"));
    let (ha1, ha2) = (md5hex(&format!("{user}:{realm}:{pass}")), md5hex(&format!("GET:{uri}")));
    let mut out = format!(r#"Digest username="{user}", realm="{realm}", nonce="{nonce}", uri="{uri}""#);
    let mut response = md5hex(&format!("{ha1}:{nonce}:{ha2}"));
    if get("qop").split(',').any(|q| q.trim() == "auth") {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let cnonce = &md5hex(&format!("{now}{nc}{response}"))[..16];
        response = md5hex(&format!("{ha1}:{nonce}:{nc:08x}:{cnonce}:auth:{ha2}"));
        out += &format!(r#", qop=auth, nc={nc:08x}, cnonce="{cnonce}""#);
    }
    if d.iter().any(|f| f.0 == "opaque") {
        out += &format!(r#", opaque="{}""#, get("opaque"));
    }
    out + &format!(r#", response="{response}""#)
}

fn base64(b: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

pub fn escape(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

pub fn picture_kind(b: &[u8]) -> &'static str {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if b.starts_with(b"\x89PNG") {
        "image/png"
    } else {
        ""
    }
}

/// Reads "OSI:20:" and five hexadecimal digits of kelvin, then one digit that is 1 while the value is not valid
/// (ATW). The specification puts a colon before that last digit; a real CX350 leaves it out ("OSI:20:014640" is
/// 5220 K). It returns 0 for a value that is not valid.
pub fn kelvin_reply(q: &str, body: &str) -> Res<i32> {
    let up = body.to_uppercase();
    let data = up.strip_prefix(&format!("O{}:", &q[1..])).map(|d| d.replace(':', "")).filter(|d| d.len() == 6 && d.is_ascii());
    let k = data.as_ref().and_then(|d| i32::from_str_radix(&d[..5], 16).ok());
    match (k, data.as_ref().map(|d| d.as_bytes()[5])) {
        (Some(k), Some(b'0')) => Ok(k),
        (Some(_), Some(b'1')) => Ok(0),
        _ => Err(strange(q, body)),
    }
}

fn strange(cmd: &str, body: &str) -> Fail {
    Fail::Other(format!("Camera trả lời lạ cho {cmd}: {:?}", body.chars().take(40).collect::<String>()))
}

fn limit(v: i32, lo: i32, hi: i32, label: &str) -> Res<()> {
    if v < lo || v > hi { err(format!("{label} phải từ {lo} đến {hi}.")) } else { Ok(()) }
}
