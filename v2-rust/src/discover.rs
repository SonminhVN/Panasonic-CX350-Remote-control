//! Looking for cameras among the NDI sources and in the networks of this computer.
use crate::app::App;
use crate::cgi::http_get;
use crate::util::*;
use serde::Serialize;
use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// A camera seen in the network.
#[derive(Clone, Default, Serialize, Debug, PartialEq)]
pub struct Found {
    pub host: String,
    pub model: String,
    pub ndi: bool,  // it is sending NDI|HX
    pub sure: bool, // it has given its model, or its NDI name says it
}

/// Reads a camera from the name of its NDI source, such as "AG-CX350 (Channel 1, 172.20.2.1)", or from the address that
/// the source was found at.
pub fn from_ndi(name: &str, address: &str) -> Option<Found> {
    let up = name.to_uppercase();
    let model = up.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').find(|w| ["AG-CX", "AJ-CX", "AG-UPX", "AJ-UPX"].iter().any(|p| w.starts_with(p)))?;
    let ip = |s: &str| s.split(|c: char| !c.is_ascii_digit() && c != '.').find_map(|w| w.parse::<Ipv4Addr>().ok());
    let host = ip(name).or_else(|| ip(address))?;
    Some(Found { host: host.to_string(), model: model.into(), ndi: true, sure: true })
}

/// The addresses of the networks that this computer is connected to, except its own. Of a large network only the part
/// around the computer is taken.
pub fn neighbours(own: &[(Ipv4Addr, Ipv4Addr)]) -> Vec<Ipv4Addr> {
    let mut out: Vec<Ipv4Addr> = vec![];
    for (ip, mask) in own.iter().filter(|(ip, _)| ip.is_private() || ip.is_link_local()) {
        let mask = u32::from(*mask) | 0xFFFF_FF00;
        let first = u32::from(*ip) & mask;
        for i in first + 1..first | !mask {
            let a = Ipv4Addr::from(i);
            if !own.iter().any(|o| o.0 == a) && !out.contains(&a) {
                out.push(a);
            }
        }
        if out.len() > 4096 {
            break;
        }
    }
    out
}

pub fn own_addresses() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let all = if_addrs::get_if_addrs().unwrap_or_default();
    all.into_iter().filter_map(|i| if let if_addrs::IfAddr::V4(a) = i.addr { Some((a.ip, a.netmask)) } else { None }).collect()
}

/// Puts the harmless question for the model to an address. No login is ever sent to an unknown device.
pub fn ask(host: &str, port: u16) -> Option<Found> {
    let r = http_get(host, port, "/cgi-bin/aw_cam?cmd=QID&res=1", &[], ms(1200)).ok()?;
    let body = String::from_utf8_lossy(&r.body[..r.body.len().min(200)]).trim().to_string();
    if let (200, Some(m)) = (r.status, body.strip_prefix("OID:")) {
        return Some(Found { host: host.into(), model: m.into(), ndi: false, sure: true });
    }
    // Something that wants a login for this very address may be a camera; the user decides.
    (r.status == 401 && r.headers.iter().any(|h| h.0 == "www-authenticate")).then(|| Found { host: host.into(), ..Default::default() })
}

impl App {
    /// It takes a few seconds.
    pub fn discover(&self) -> Vec<Found> {
        let hosts: Vec<(String, u16)> = neighbours(&own_addresses()).iter().map(|a| (a.to_string(), 80)).collect();
        self.discover_at(&hosts)
    }

    pub fn discover_at(&self, hosts: &[(String, u16)]) -> Vec<Found> {
        let found: Mutex<BTreeMap<String, Found>> = Mutex::default();
        let add = |f: Found| {
            let mut all = found.get();
            let o = all.entry(f.host.clone()).or_insert_with(|| f.clone());
            if o.model.is_empty() {
                o.model = f.model;
            }
            (o.ndi, o.sure) = (o.ndi || f.ndi, o.sure || f.sure);
        };
        let end = Instant::now() + ms(25_000);
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            s.spawn(|| {
                // NDI announces itself within a few seconds.
                let until = Instant::now() + ms(4000);
                while Instant::now() < until {
                    self.scopes.ndi(false);
                    if self.scopes.missing() {
                        return;
                    }
                    std::thread::sleep(ms(400));
                }
                self.scopes.known().iter().filter_map(|(n, a)| from_ndi(n, a)).for_each(add);
            });
            for _ in 0..hosts.len().min(96) {
                s.spawn(|| {
                    while let Some((h, p)) = hosts.get(next.fetch_add(1, Ordering::SeqCst)) {
                        if Instant::now() > end {
                            return;
                        }
                        ask(h, *p).into_iter().for_each(add);
                    }
                });
            }
        });
        let mut out: Vec<Found> = found.into_inner().unwrap_or_default().into_values().collect();
        out.sort_by_key(|f| (!f.sure, f.host.parse::<Ipv4Addr>().map_or(0, u32::from)));
        out
    }
}
