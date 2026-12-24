//! Tests against the stand-in camera.
use crate::app::App;
use crate::camera::Camera;
use crate::dynamic::*;
use crate::lens::*;
use crate::mock::{self, Mock};
use crate::util::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(50);
    while !f() {
        assert!(Instant::now() < end, "never happened: {what}");
        std::thread::sleep(ms(20));
    }
}

fn trial() -> (Arc<Mock>, Arc<Camera>) {
    let m = Mock::new().unwrap();
    let c = Camera::new(m.config("CAM"), mock::USER, mock::PASS, Book::new(None), Moves::new(None), true);
    until("online", || c.snapshot(&[]).online);
    (m, c)
}
fn zoom(m: &Mock) -> (i32, f64) {
    let mut s = m.s.get();
    (s.zoom.now(), s.zoom.speed)
}

#[test]
fn commands() {
    let (m, c) = trial();
    for (id, v, cmd) in [("iris", 700, "ORV:2BC"), ("m_ped", 0x812, "OSJ:0F:812"), ("gain", 9, "OGU:11"), ("wb", 0, "OAW:0"), ("chroma", 0, "OSD:B0:00"), ("zoom", 50, "#Z50"), ("focus_pos", 0x900, "#AXF900")] {
        c.set(id, v).unwrap();
        assert!(m.saw(cmd), "{cmd}");
    }
    assert_eq!(c.cgi.read("kelvin").unwrap()["kelvin"], 0); // ATW
    assert!(c.set("iris", 2000).is_err() && c.set("nd", 1).is_err() && c.set("nonsense", 1).is_err());
    use crate::cgi::kelvin_reply as k;
    assert_eq!(k("QSI:20", "OSI:20:014640"), Ok(5220)); // what a real CX350 says
    assert_eq!(k("QSI:20", "OSI:20:01464:0"), Ok(5220));
    assert_eq!(k("QSI:20", "OSI:20:014641"), Ok(0));
    assert!(k("QSI:20", "OSI:20:0146").is_err());
    c.set("agc", 1).unwrap();
    c.set("gain_step", 1).unwrap(); // only takes over
    assert_eq!(c.snapshot(&[]).v["agc"], 0);
    until("shutter", || c.snapshot(&[]).p2.shutter == "1/60");
    c.shutter("", 1).unwrap();
    until("next speed", || c.snapshot(&[]).p2.shutter == "1/100");
    c.shutter("OFF", 0).unwrap();
    assert_eq!(c.snapshot(&[]).p2.mode, "OFF");
    // a held zoom ends by itself
    c.set("zoom", 60).unwrap();
    std::thread::sleep(ms(1700));
    assert_eq!(zoom(&m).1, 0.0);
}

#[test]
fn compatibility() {
    let (m, c) = trial();
    m.s.get().missing.extend(["QSF".to_string(), "QBR".into()]);
    until("check", || c.snapshot(&[]).left == 0);
    let r = c.report();
    assert_eq!((r.model.as_str(), r.version.as_str()), ("AG-CX350", "7.20-00-0.00"));
    let mut s = c.snapshot(&[]);
    s.no.sort();
    assert!(s.no.contains(&"f_no".to_string()), "{:?}", s.no);
    m.s.get().all404 = true; // remote control switched off: everything is refused, but nothing may vanish for good
    until("offline", || !c.snapshot(&[]).online);
    m.s.get().all404 = false;
    until("back", || c.snapshot(&[]).online);
}

fn presets(per: f64, dead: f64) {
    let (m, c) = trial();
    let put = |z: f64, f: f64| {
        let mut s = m.s.get();
        (s.zoom.per_speed, s.zoom.dead, s.zoom.pos, s.focus.pos) = (per, dead, z, f);
    };
    put(1792.0, 2066.0);
    c.set("preset_store", 1).unwrap();
    put(3616.0, 3072.0);
    c.set("preset_store", 2).unwrap();
    c.set("preset_speed", 3).unwrap();
    assert!(c.set("preset_recall", 5).is_err());
    for (n, z, f) in [(1, 1792, 2066), (2, 3616, 3072)] {
        c.set("preset_recall", n).unwrap();
        let (at, v) = zoom(&m);
        assert!((at - z).abs() <= 12 && v == 0.0, "zoom {at}, want {z}");
        assert_eq!(m.s.get().focus.pos as i32, f);
        assert_eq!(c.snapshot(&[]).lens.at, n as usize);
    }
    c.set("preset_clear", 1).unwrap();
    assert!(!c.snapshot(&[]).lens.stored[0]);
}
#[test]
fn presets_usual() {
    presets(20.0, 0.0)
}
#[test]
fn presets_fast_lens() {
    presets(60.0, 0.0)
}
#[test]
fn presets_sticky_lens() {
    presets(15.0, 5.0)
}

#[test]
fn slider() {
    let (m, c) = trial();
    c.set("preset_speed", 3).unwrap();
    c.set("zoom_to", 0xF00).unwrap();
    until("under way", || zoom(&m).0 > 0x900);
    c.set("zoom_to", 0x600).unwrap();
    until("redirected", || c.snapshot(&[]).lens.goal == 0);
    assert!((zoom(&m).0 - 0x600).abs() <= 12);
    c.set("zoom_to", 0xF00).unwrap();
    until("moving", || zoom(&m).1 > 0.0);
    c.set("lens_stop", 0).unwrap();
    std::thread::sleep(ms(500));
    assert_eq!(zoom(&m).1, 0.0);
}

#[test]
fn aperture() {
    assert!((f_number(1023, ZOOM_MIN, &[]) - 2.8).abs() < 0.01 && (f_number(1023, ZOOM_MAX, &[]) - 4.5).abs() < 0.01);
    let (_m, c) = trial();
    c.set("iris", 800).unwrap();
    c.set("f_point", 40).unwrap();
    c.set("iris", 500).unwrap();
    c.set("f_point", 80).unwrap();
    c.set("iris", 650).unwrap();
    let a = c.snapshot(&[]).aperture;
    assert_eq!((a.text.as_str(), a.sure), ("F5.7", true)); // half way between, in stops
}

#[test]
fn copying() {
    let a = App::new(None, 0);
    a.try_out(3).unwrap();
    let cams = a.cams();
    until("online", || cams.iter().all(|c| c.snapshot(&[]).online));
    let set = [("m_ped", 0x812), ("r_gain", 0x7F0), ("gain", 9), ("iris", 700)];
    for (id, v) in set {
        cams[0].set(id, v).unwrap();
    }
    for (m, k) in a.mocks().iter().zip([4300, 5600, 4300]) {
        m.s.get().kelvin = k;
    }
    let groups: Vec<String> = ["exposure", "wb", "level"].map(String::from).into();
    assert!(a.copy_settings(0, &[0], &groups).is_err() && a.copy_settings(0, &[], &groups).is_err() && a.copy_settings(0, &[1], &["x".into()]).is_err());
    a.copy_settings(0, &[1, 2], &groups).unwrap();
    until("copied", || !a.copier.state().running);
    let st = a.copier.state();
    assert_eq!((st.done, st.failed.len()), (st.total, 0), "{:?}", st.failed);
    for c in &cams[1..] {
        for (id, v) in set {
            assert_eq!(c.cgi.read(id).unwrap()[id], v);
        }
        assert_eq!(c.cgi.read("kelvin").unwrap()["kelvin"], 4300);
    }
    a.shutdown();
}

// ---- dynamic presets -------------------------------------------------

fn key(t: f64, v: &[(usize, i32)]) -> Key {
    let mut k = Key { t, smooth: true, ..Default::default() };
    for &(c, x) in v {
        k.v[c] = Some(x);
    }
    k
}

#[test]
fn curves() {
    let mv = Move { name: "x".into(), keys: vec![key(0.0, &[(ZOOM, 1500)]), key(4.0, &[(ZOOM, 3000), (IRIS, 500)]), key(6.0, &[(ZOOM, 3000)]), key(9.0, &[(ZOOM, 2000), (IRIS, 700)])] };
    let c = Curves::new(&mv, &[0.0, 0.0, 300.0, 0.0, 0.0, 0.0, 0.0]);
    for (ch, t, want) in [(ZOOM, 0.0, 1500.0), (ZOOM, 2.0, 2250.0), (ZOOM, 4.0, 3000.0), (ZOOM, 5.0, 3000.0), (ZOOM, 6.0, 3000.0), (ZOOM, 7.5, 2500.0), (ZOOM, 20.0, 2000.0), (IRIS, 0.0, 300.0), (IRIS, 4.0, 500.0), (IRIS, 9.0, 700.0)] {
        assert!((c.at(ch, t) - want).abs() < 0.5, "{ch} at {t}: {}", c.at(ch, t));
    }
    // the iris is not named at 6 s, so it holds from 4 to 6; nothing swings past what was set
    assert!((c.at(IRIS, 5.0) - 500.0).abs() < 0.5);
    let mut last = 0.0;
    for i in 0..400 {
        let v = c.at(ZOOM, i as f64 / 100.0);
        assert!(v >= last && v <= 3000.0);
        last = v;
    }
    // smooth through a point on the way
    let mv = Move { name: "".into(), keys: vec![key(0.0, &[(ZOOM, 1500)]), key(2.0, &[(ZOOM, 2000)]), key(4.0, &[(ZOOM, 2500)])] };
    let c = Curves::new(&mv, &[0.0; CH]);
    assert!((c.at(ZOOM, 2.1) - c.at(ZOOM, 1.9)) / 0.2 > 150.0, "it must not rest on the way");
}

/// Runs a move twice, as a rehearsal teaches the app the speeds of the lens, and follows the second run.
fn follow(name: &str, per: f64, dead: f64, mv: Move, allowed: f64) {
    let (m, c) = trial();
    {
        let mut s = m.s.get();
        (s.zoom.per_speed, s.zoom.dead) = (per, dead);
    }
    c.moves.put(&c.key(), 1, Some(mv.clone()), false).unwrap();
    let cv = Curves::new(&mv, &[2000.0, 2000.0, 614.0, 0.0, 2048.0, 2048.0, 2048.0]);
    let (mut worst, mut sum, mut n, mut changes) = ([0.0f64; CH], 0.0, 0, 0);
    for run in 0..2 {
        c.set("dyn_play", 1).unwrap();
        until("started", || c.snapshot(&[]).play.is_some_and(|p| !p.cue));
        let begun = Instant::now();
        let mut was = 50.0;
        while c.snapshot(&[]).play.is_some() {
            let t = begun.elapsed().as_secs_f64();
            if run == 1 && t < cv.total() {
                let mut s = m.s.get();
                let z = s.zoom.now() as f64;
                let now = [z, s.focus.pos, i32::from_str_radix(&s.regs["ORV"], 16).unwrap() as f64, i32::from_str_radix(&s.regs["OGU"], 16).unwrap() as f64 - 8.0];
                for (i, v) in now.iter().enumerate().filter(|(i, _)| cv.uses[*i]) {
                    let off = (v - cv.at(i, t)).abs() / (CHANNELS[i].max - CHANNELS[i].min) as f64 * 100.0;
                    worst[i] = worst[i].max(off);
                    if i == ZOOM {
                        (sum, n) = (sum + off, n + 1);
                    }
                }
                changes += (s.zoom.speed != was) as i32;
                was = s.zoom.speed;
            }
            std::thread::sleep(ms(15));
        }
        assert!((begun.elapsed().as_secs_f64() - cv.total()) < if run == 0 { 5.0 } else { 2.5 }, "took {:?}", begun.elapsed());
    }
    let (z, v) = zoom(&m);
    let end = cv.at(ZOOM, 999.0);
    eprintln!("{name}: zoom off by {:.1}% on average, {:.1}% at worst, {changes} changes of speed; focus {:.1}%, iris {:.1}%, gain {:.1}%; ends {} off", sum / n as f64, worst[0], worst[1], worst[2], worst[3], z as f64 - end);
    assert!(v == 0.0 && (!cv.uses[ZOOM] || (z as f64 - end).abs() <= 14.0), "ended at {z}, want {end}");
    assert!(worst[0] < allowed && worst[1] < 6.0 && worst[2] < 8.0 && worst[3] < 8.0, "{worst:?}");
    assert_eq!(c.snapshot(&[]).lens.error, "");
}

/// In to the subject, hold, out again, with focus, iris and gain along the way.
fn scene() -> Move {
    Move {
        name: "Vào ra".into(),
        keys: vec![
            key(0.0, &[(ZOOM, 1600), (FOCUS, 2000), (IRIS, 800), (GAIN, 0)]),
            key(5.0, &[(ZOOM, 3400), (FOCUS, 3300), (IRIS, 500)]),
            key(8.0, &[(ZOOM, 3400), (GAIN, 6)]),
            key(13.0, &[(ZOOM, 2000), (FOCUS, 2400), (IRIS, 700), (GAIN, 0)]),
        ],
    }
}
#[test]
fn dynamic_usual() {
    follow("usual lens", 20.0, 0.0, scene(), 7.0)
}
#[test]
fn dynamic_fast_lens() {
    follow("fast lens", 45.0, 0.0, scene(), 9.0)
}
#[test]
fn dynamic_sticky_lens() {
    follow("sticky lens", 20.0, 4.0, scene(), 9.0)
}
#[test]
fn dynamic_slow_creep() {
    // slower than the slowest speed of the lens
    follow("creep", 40.0, 0.0, Move { name: "".into(), keys: vec![key(0.0, &[(ZOOM, 2000)]), key(20.0, &[(ZOOM, 2300)])] }, 3.0)
}
#[test]
fn dynamic_iris_only() {
    follow("iris only", 20.0, 0.0, Move { name: "".into(), keys: vec![key(0.0, &[(IRIS, 200)]), key(4.0, &[(IRIS, 900)])] }, 1.0)
}

#[test]
fn dynamic_taken_over() {
    let (m, c) = trial();
    {
        let mut s = m.s.get();
        s.regs.insert("OAF".into(), "1".into());
        s.regs.insert("ORS".into(), "1".into());
        s.agc = true;
    }
    assert!(c.set("dyn_play", 3).is_err() && c.set("dyn_play", 11).is_err());
    c.moves.put(&c.key(), 1, Some(scene()), false).unwrap();
    assert_eq!(c.snapshot(&[]).moves[0], "Vào ra");
    c.set("dyn_cue", 1).unwrap(); // only to the first point, with the automatics off
    until("cue", || c.snapshot(&[]).play.is_some());
    until("cued", || c.snapshot(&[]).play.is_none());
    assert!((zoom(&m).0 - 1600).abs() <= 12);
    assert_eq!(c.cgi.read("iris").unwrap()["iris"], 800);
    assert!(!m.s.get().agc && m.s.get().regs["OAF"] == "0" && m.s.get().regs["ORS"] == "0");
    for stop in ["lens_stop", "iris", "preset_clear"] {
        c.set("dyn_play", 1).unwrap();
        until("running", || zoom(&m).1 > 0.0 && c.snapshot(&[]).play.is_some_and(|p| !p.cue));
        let begun = Instant::now();
        c.set(stop, 3).unwrap();
        until("stopped", || zoom(&m).1 == 0.0);
        assert!(begun.elapsed() < ms(1200), "{stop} took {:?}", begun.elapsed());
        until("let go", || c.snapshot(&[]).play.is_none());
        std::thread::sleep(ms(500));
        assert_eq!(zoom(&m).1, 0.0, "it started again");
    }
    // a move whose first point is later than 0 sets off from where the camera is
    let from = zoom(&m).0;
    c.moves.put(&c.key(), 2, Some(Move { name: "".into(), keys: vec![key(3.0, &[(ZOOM, 3000)])] }), false).unwrap();
    c.set("dyn_play", 2).unwrap();
    until("half way", || c.snapshot(&[]).play.is_some_and(|p| p.t >= 1.5));
    let half = (from + 3000) / 2;
    assert!((zoom(&m).0 - half).abs() < 250, "{} is not half way to 3000 from {from}", zoom(&m).0);
    until("over", || c.snapshot(&[]).play.is_none());
    // the camera vanishes on the way
    c.set("dyn_play", 1).unwrap();
    until("running", || c.snapshot(&[]).play.is_some_and(|p| !p.cue));
    m.s.get().all404 = true;
    until("given up", || c.snapshot(&[]).play.is_none());
    assert_ne!(c.snapshot(&[]).lens.error, "");
}

#[test]
fn moves_are_kept() {
    let f = std::env::temp_dir().join(format!("cx350-{}.json", std::process::id()));
    Moves::new(Some(f.clone())).put("10.0.0.1", 4, Some(scene()), true).unwrap();
    let m = Moves::new(Some(f.clone()));
    assert_eq!(m.of("10.0.0.1", 4), Some(scene()));
    assert_eq!(m.names("10.0.0.1")[3], "Vào ra");
    assert!(m.of("10.0.0.2", 4).is_none());
    std::fs::write(&f, "rubbish").unwrap();
    assert!(Moves::new(Some(f.clone())).of("10.0.0.1", 4).is_none());
    assert!(std::fs::read(f.with_extension("json.loi")).is_ok(), "an unreadable file must be kept aside");
    let mut bad = scene();
    bad.keys[1].t = 99.0;
    assert!(bad.check().is_err());
    let _ = std::fs::remove_file(f.with_extension("json.loi"));
}

// ---- pictures ----------------------------------------------------------

/// Publishes a still picture with the installed NDI library and looks at it through the scopes.
#[test]
fn ndi() {
    use std::ffi::{CString, c_char, c_void};
    let Some(p) = crate::ndi::paths().into_iter().next() else {
        eprintln!("skipped: no NDI library");
        return;
    };
    #[repr(C)]
    struct Create {
        name: *const c_char,
        groups: *const c_char,
        clock_v: bool,
        clock_a: bool,
    }
    // left half: Y 180, Cb 90, Cr 200; right half: 100 % white
    let pix: Vec<u8> = (0..1080).flat_map(|_| (0..960).flat_map(|x| if x < 480 { [90, 180, 200, 180] } else { [128, 235, 128, 235] })).collect();
    let stop = Token::new();
    let end = stop.clone();
    spawn(move || unsafe {
        let l = Box::leak(Box::new(libloading::Library::new(p).unwrap()));
        let start: libloading::Symbol<unsafe extern "C" fn() -> bool> = l.get(b"NDIlib_initialize").unwrap();
        start();
        let make: libloading::Symbol<unsafe extern "C" fn(*const Create) -> *mut c_void> = l.get(b"NDIlib_send_create").unwrap();
        let send: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *const crate::ndi::Video)> = l.get(b"NDIlib_send_send_video_v2").unwrap();
        let name = CString::new("RUST TEST").unwrap();
        let s = make(&Create { name: name.as_ptr(), groups: std::ptr::null(), clock_v: true, clock_a: false });
        while !end.off() {
            send(s, &crate::ndi::Video { xres: 1920, yres: 1080, four: crate::ndi::four(b"UYVY"), rate_n: 60000, rate_d: 1001, format: 1, timecode: i64::MAX, data: pix.as_ptr(), stride: 3840, ..Default::default() });
        }
    });
    let s: Arc<crate::scope::Scopes> = Arc::default();
    let mut name = String::new();
    until("source", || {
        let st = s.ndi(false);
        name = st.names.iter().find(|n| n.contains("RUST TEST")).cloned().unwrap_or_default();
        !name.is_empty()
    });
    let f = s.open(&format!("ndi:{name}")).unwrap();
    let mut fr = None;
    until("picture", || {
        fr = f.next(0).unwrap();
        fr.is_some()
    });
    let fr = fr.unwrap();
    assert!((fr.w, fr.h, fr.src_h) == (480, 270, 1080) && fr.info.starts_with("1920×1080 59.94"), "{}", fr.info);
    for (x, want) in [(100, [180, 90, 200]), (380, [235, 128, 128])] {
        for (k, want) in want.into_iter().enumerate() {
            let got = fr.data[k * fr.w * fr.h + 135 * fr.w + x] as i32;
            assert!((got - want).abs() <= 1, "x {x} plane {k}: {got}");
        }
    }
    let l = crate::native_scope::Levels::yuv(&fr);
    assert!((l.y[380] - 100.0).abs() < 0.5 && (l.r[380] - 100.0).abs() < 0.5);
    let again = f.next(fr.seq).unwrap().unwrap();
    assert!(again.seq > fr.seq);
    stop.cancel();
    s.configure(&Default::default());
}

/// A TriCaster that wants a login, first with its socket and then with single images only.
#[test]
fn tricaster() {
    use std::io::{Read, Write};
    let m = Mock::new().unwrap(); // lends its picture
    let jpeg = Camera::new(m.config("x"), mock::USER, mock::PASS, Book::new(None), Moves::new(None), true).preview().unwrap();
    for socket in [true, false] {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let jpeg = jpeg.clone();
        spawn(move || {
            for mut c in l.incoming().flatten() {
                let jpeg = jpeg.clone();
                spawn(move || {
                    let mut b = [0; 4096];
                    let n = c.peek(&mut b).unwrap_or(0);
                    let head = String::from_utf8_lossy(&b[..n]).to_string();
                    let ok = head.contains("Basic YWRtaW46Zm9v"); // admin:foo
                    if ok && socket && head.contains("/v1/video_notifications?name=output1&") {
                        let mut ws = tungstenite::accept(c).unwrap();
                        while ws.send(tungstenite::Message::Binary(jpeg.to_vec().into())).is_ok() {
                            std::thread::sleep(ms(30));
                        }
                        return;
                    }
                    let _ = c.read(&mut b);
                    let _ = if !ok {
                        c.write_all(b"HTTP/1.1 401 No\r\nWWW-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\n\r\n")
                    } else if head.contains("/v1/image?name=output1") {
                        c.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
                        c.write_all(format!("{:x}\r\n", jpeg.len()).as_bytes()).unwrap();
                        c.write_all(&jpeg).unwrap();
                        c.write_all(b"\r\n0\r\n\r\n")
                    } else {
                        c.write_all(b"HTTP/1.1 404 No\r\nContent-Length: 0\r\n\r\n")
                    };
                });
            }
        });
        let mut cfg = crate::config::Config::default();
        cfg.tricaster = crate::config::TriConfig { host: "127.0.0.1".into(), username: "admin".into(), password: "foo".into(), port, ..Default::default() };
        let s: Arc<crate::scope::Scopes> = Arc::default();
        s.configure(&cfg);
        let f = s.open("tri:output1").unwrap();
        let mut last = 0;
        until("three pictures", || {
            if let Some(p) = f.next(last).unwrap() {
                assert_eq!(p.data, *jpeg_of(&m));
                last = p.seq;
            }
            last >= 3
        });
        assert!(s.open("tri:output99").is_err());
        s.configure(&Default::default());
    }
}
fn jpeg_of(m: &Arc<Mock>) -> Arc<Vec<u8>> {
    use std::sync::LazyLock;
    static ONE: LazyLock<std::sync::Mutex<Option<Arc<Vec<u8>>>>> = LazyLock::new(Default::default);
    ONE.get().get_or_insert_with(|| Camera::new(m.config("x"), mock::USER, mock::PASS, Book::new(None), Moves::new(None), true).preview().unwrap()).clone()
}

#[test]
fn finding() {
    use crate::discover::*;
    let ip = |s: &str| s.parse::<std::net::Ipv4Addr>().unwrap();
    assert_eq!(from_ndi("AG-CX350 (Channel 1, 172.20.2.1)", "10.0.0.7:5961").unwrap().host, "172.20.2.1");
    assert_eq!(from_ndi("AG-CX350 (Channel 1)", "10.0.0.7:5961").unwrap().host, "10.0.0.7");
    assert!(from_ndi("TRICASTER (Output 1)", "10.0.0.7").is_none());
    let n = neighbours(&[(ip("172.20.1.254"), ip("255.255.255.0")), (ip("10.0.1.108"), ip("255.255.0.0")), (ip("8.8.8.8"), ip("255.0.0.0"))]);
    assert!(n.len() == 506 && n.contains(&ip("10.0.1.1")) && !n.contains(&ip("172.20.1.254")) && !n.contains(&ip("10.0.2.1")));
    let m = Mock::new().unwrap();
    assert!(!ask("127.0.0.1", m.web_port).unwrap().sure, "one that wants a login is only a maybe");
}

// ---- AUTO and MATCH ------------------------------------------------------

/// A room: grey walls, a white board, dark corners and some coloured things.
fn room() -> Arc<image::RgbImage> {
    Arc::new(image::RgbImage::from_fn(416, 240, |x, y| {
        image::Rgb(match (x, y) {
            (0..60, _) => [6, 6, 6],
            (300..360, 40..110) => [200, 200, 200],
            (100..150, 120..200) => [150, 40, 30],
            (170..220, 130..190) => [30, 90, 160],
            (_, 210..) => [70, 50, 30],
            _ => [105 + (x / 12) as u8, 105 + (x / 12) as u8, 105 + (x / 12) as u8],
        })
    }))
}
/// People. The picture is black and white; skin of a natural colour is laid over it.
fn people(skin: [f32; 3]) -> Arc<image::RgbImage> {
    let g = image::load_from_memory(include_bytes!("../assets/test-faces.png")).unwrap().resize_to_fill(416, 240, image::imageops::FilterType::Triangle).to_luma8();
    Arc::new(image::RgbImage::from_fn(416, 240, |x, y| image::Rgb(skin.map(|s| (g[(x, y)][0] as f32 * s) as u8))))
}
fn sees(c: &Camera) -> crate::auto::Look {
    crate::auto::study(&crate::native_scope::Levels::rgb(&crate::gfx::Pic::decode(&c.cgi.snapshot().unwrap()).unwrap()))
}
fn finish(c: &Camera) -> String {
    until("begun", || c.snapshot(&[]).auto.running);
    until("done", || !c.snapshot(&[]).auto.running);
    c.snapshot(&[]).auto.text
}

#[test]
fn auto_without_people() {
    let (m, c) = trial();
    let s: Arc<crate::scope::Scopes> = Arc::default();
    {
        let mut m = m.s.get();
        (m.scene, m.light, m.tint, m.haze) = (Some(room()), 0.5, [1.15, 1.0, 0.8], [0.05, 0.02, 0.0]);
        m.agc = true;
        m.regs.insert("ORS".into(), "1".into());
    }
    c.auto(s.clone()).unwrap();
    let t = finish(&c);
    let k = sees(&c);
    eprintln!("room: {t} {k:?}");
    let w = crate::auto::tint(k.neutral.unwrap());
    assert!(k.skin.is_none() && w[0].abs() < 0.025 && w[1].abs() < 0.025, "white {w:?}");
    assert!((80.0..95.0).contains(&k.white), "{}", k.white);
    assert!((k.black[0] - k.black[1]).abs() < 1.0 && (k.black[2] - k.black[1]).abs() < 1.0, "{:?}", k.black);
    // everything can be taken back
    assert!(c.snapshot(&[]).auto.undo);
    c.set("auto_undo", 0).unwrap();
    finish(&c);
    let r = &m.s.get();
    assert!(r.agc && r.regs["ORS"] == "1" && r.regs["OSG:39"] == "800" && r.regs["OSJ:0F"] == "800" && r.kelvin == 5600, "{} {}", r.kelvin, r.regs["OSG:39"]);
}

fn auto_people(skin: [f32; 3], tint: [f64; 3], light: f64) {
    let (m, c) = trial();
    {
        let mut m = m.s.get();
        (m.scene, m.light, m.tint) = (Some(people(skin)), light, tint);
    }
    let was = sees(&c).skin.expect("a face is found before anything is corrected");
    c.auto(Arc::default()).unwrap();
    let t = finish(&c);
    let s = sees(&c).skin.unwrap();
    eprintln!("people: {t} from {was:?} to {s:?}, off the line by {:.3}", crate::auto::off_skin_line(s));
    assert!(t.contains("khuôn mặt") && crate::auto::off_skin_line(s) < 0.03);
    assert!((46.0..64.0).contains(&crate::auto::brightness(s)));
}
#[test]
fn auto_light_skin_blue_light() {
    auto_people([1.0, 0.78, 0.66], [0.85, 1.0, 1.2], 0.6)
}
#[test]
fn auto_dark_skin_warm_light() {
    auto_people([0.62, 0.42, 0.32], [1.15, 1.0, 0.8], 1.3)
}

#[test]
fn matching() {
    let ms: Vec<_> = (0..2).map(|_| trial()).collect();
    {
        let (mut a, mut b) = (ms[0].0.s.get(), ms[1].0.s.get());
        (a.scene, b.scene) = (Some(room()), Some(room()));
        (b.light, b.tint, b.haze) = (0.7, [1.1, 1.0, 0.88], [0.0, 0.01, 0.04]);
        a.regs.insert("OSE:72".into(), "6".into()); // the look of the example goes along
        a.regs.insert("OSA:30".into(), "85".into());
    }
    let (a, b) = (ms[0].1.clone(), ms[1].1.clone());
    b.match_to(a.clone(), true, Arc::default()).unwrap();
    let t = finish(&b);
    let (x, y) = (sees(&a), sees(&b));
    eprintln!("match: {t} {x:?} {y:?}");
    for i in 0..3 {
        assert!((x.mean[i] - y.mean[i]).abs() < 2.0 && (x.black[i] - y.black[i]).abs() < 1.2, "{i}");
    }
    assert_eq!((b.cgi.read("gamma_type").unwrap()["gamma_type"], b.cgi.read("m_detail").unwrap()["m_detail"]), (6, 0x85));
    b.set("auto_undo", 0).unwrap();
    finish(&b);
    assert_eq!((b.cgi.read("gamma_type").unwrap()["gamma_type"], b.cgi.read("m_detail").unwrap()["m_detail"]), (0, 0x80));
    // whoever touches the camera takes over
    b.match_to(a, false, Arc::default()).unwrap();
    until("begun", || b.snapshot(&[]).auto.running);
    b.set("m_ped", 0x810).unwrap();
    until("stopped", || !b.snapshot(&[]).auto.running);
    assert!(b.snapshot(&[]).auto.text.starts_with("Đã dừng"));
}

#[test]
fn matching_people() {
    let ms: Vec<_> = (0..2).map(|_| trial()).collect();
    {
        let (mut a, mut b) = (ms[0].0.s.get(), ms[1].0.s.get());
        (a.scene, b.scene) = (Some(people([1.0, 0.76, 0.62])), Some(people([1.0, 0.76, 0.62])));
        (b.light, b.tint) = (0.6, [0.9, 1.0, 1.15]);
    }
    ms[1].1.match_to(ms[0].1.clone(), false, Arc::default()).unwrap();
    let t = finish(&ms[1].1);
    let (x, y) = (sees(&ms[0].1).skin.unwrap(), sees(&ms[1].1).skin.unwrap());
    eprintln!("match people: {t} {x:?} {y:?}");
    assert!(t.contains("màu da") && (0..3).all(|i| (x[i] - y[i]).abs() < 2.5));
}
