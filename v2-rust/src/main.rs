//! CX350 RCP: control panels for one or more Panasonic AG-CX350 cameras.
#![cfg_attr(not(windows), allow(dead_code))]
#![windows_subsystem = "windows"]
mod app;
mod auto;
mod browser;
mod camera;
mod cgi;
mod config;
mod copy;
mod discover;
mod dynamic;
mod gfx;
mod lens;
mod mock;
mod native;
mod native_dialogs;
mod native_dyn;
mod native_scope;
mod ndi;
mod p2;
mod params;
mod scope;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_window;
mod ui;
mod util;
#[cfg_attr(windows, path = "window_win.rs")]
#[cfg_attr(not(windows), path = "window_other.rs")]
mod window;

use app::App;
use std::net::TcpListener;
use std::sync::Arc;
use util::*;

/// Asks a copy of the app on this computer to do something.
fn tell(port: u16, what: &str) -> bool {
    use std::io::{Read, Write};
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), ms(1000)) else { return false };
    let _ = s.set_read_timeout(Some(ms(2000)));
    let _ = write!(s, "POST /api/{what} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
    let mut b = [0; 12];
    s.read_exact(&mut b).is_ok() && b.ends_with(b"200")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).map(|a| a.trim_start_matches('-').to_string()).collect();
    let has = |n: &str| args.iter().any(|a| a == n);
    let get = |n: &str| args.iter().position(|a| a == n).and_then(|i| args.get(i + 1).cloned());
    let first: u16 = get("port").and_then(|p| p.parse().ok()).unwrap_or(8350);
    let path = get("config").map_or_else(config::config_path, Into::into);
    let log = Arc::new(browser::Log(path.with_file_name("nhat-ky.txt")));
    let l2 = log.clone();
    std::panic::set_hook(Box::new(move |i| {
        l2.note(&format!("Lỗi trong chương trình: {i}"));
        eprintln!("{i}");
    }));

    let mut listener = None;
    for p in first..first.saturating_add(10) {
        let bind = || TcpListener::bind(("127.0.0.1", p)).ok();
        listener = bind().map(|l| (l, p));
        if listener.is_some() {
            break;
        }
        let hello = scope::local_get(p, "/api/hello").and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let Some(h) = hello.filter(|h| h["app"] == app::APP) else { continue };
        if h["version"] == app::VERSION {
            // A second double-click just brings the window back.
            window::allow_foreground();
            if has("browser") || !tell(p, "show") {
                browser::browse(&format!("http://localhost:{p}"));
            }
            return;
        }
        tell(p, "quit"); // another version makes way
        listener = (0..50).find_map(|_| {
            std::thread::sleep(ms(100));
            bind().map(|l| (l, p))
        });
        if listener.is_some() {
            break;
        }
    }
    let port = listener.as_ref().map_or(first, |l| l.1);
    let cfg: config::Config = load(&path);
    let app = App::new(Some(path), port);
    app.apply(cfg);
    let url = format!("http://localhost:{port}");
    let served = listener.is_some_and(|(l, _)| app.serve(l).is_some());
    let (a, u, l) = (app.clone(), url.clone(), log.clone());
    let page: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let (a, u, l) = (a.clone(), u.clone(), l.clone());
        spawn(move || browser::open(&a, &u, &l));
    });
    let front = page.clone();
    *app.show.get() = Some(Box::new(move || front()));

    let quit = app.quit.clone();
    if has("no-browser") {
        println!("{url}");
    } else if has("browser") && served {
        page();
    } else {
        let (a, broken, q) = (app.clone(), page.clone(), quit.clone());
        let ready = move |show: Box<dyn Fn() + Send>| *a.show.get() = Some(show);
        let native = native::Native::new(app.clone());
        let way = get("draw").and_then(|d| d.parse().ok()).unwrap_or(0);
        let watch = app.quit.clone();
        let a = app.clone();
        spawn(move || {
            // told to quit from the page or by a newer version, while the window is in its own loop
            while !watch.wait(ms(3_600_000)) {}
            a.shutdown();
            std::process::exit(0);
        });
        match window::run(native, way, log.clone(), Box::new(move || broken()), Box::new(ready)) {
            Ok(()) => q.cancel(),
            Err(e) => {
                log.note(&format!("Không mở được cửa sổ riêng: {e}"));
                page();
            }
        }
    }
    while !quit.wait(ms(3_600_000)) {}
    let a = app.clone();
    let done = Token::new();
    let d = done.clone();
    spawn(move || {
        a.shutdown();
        d.cancel();
    });
    done.wait(ms(1500)); // a camera that does not answer must not hold up the end
}
