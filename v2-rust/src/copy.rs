//! Carrying settings from one camera to others.
use crate::app::App;
use crate::camera::Camera;
use crate::params::*;
use crate::util::*;
use serde::Serialize;
use std::sync::{Arc, Mutex};

pub const COPY_GROUPS: &[Group] = &[
    Group { id: "exposure", label: "Iris và gain", note: "" },
    Group { id: "wb", label: "White balance", note: "" },
    Group { id: "level", label: "Gain R/B và pedestal", note: "" },
    Group { id: "chroma", label: "Chroma và matrix", note: "" },
    Group { id: "cc", label: "Color correction", note: "" },
    Group { id: "detail", label: "Detail và da", note: "" },
    Group { id: "gamma", label: "Gamma", note: "" },
    Group { id: "knee", label: "Knee và white clip", note: "" },
];

/// The progress of a copy; the last one stays until the next begins.
#[derive(Clone, Default, Serialize, PartialEq)]
pub struct CopyState {
    pub id: u32, // counts the copies made, 0 before the first
    pub running: bool,
    pub from: String,
    pub to: Vec<String>,
    pub done: usize,
    pub total: usize,
    pub changed: usize,
    pub text: String,        // the outcome in words
    pub failed: Vec<String>, // what a camera would not take
}

#[derive(Default)]
pub struct Copier {
    st: Mutex<CopyState>,
    stop: Mutex<Option<Arc<Token>>>,
}
impl Copier {
    pub fn state(&self) -> CopyState {
        self.st.get().clone()
    }
    pub fn cancel(&self) {
        if let Some(t) = &*self.stop.get() {
            t.cancel();
        }
    }
}

/// The settings of the chosen groups in the order in which a camera accepts them: modes before what depends on them.
pub fn copy_ids(chosen: &[String]) -> Vec<String> {
    let mut ids: Vec<String> = vec![];
    for g in COPY_GROUPS.iter().filter(|g| chosen.iter().any(|c| c == g.id)) {
        if g.id == "exposure" {
            ids.push("gain".into());
        }
        for p in PARAMS.iter().filter(|p| p.group == g.id && !p.read && p.id != "iris") {
            ids.push(p.id.clone());
            if p.id == "wb" {
                ids.push("kelvin".into());
            }
        }
        if g.id == "exposure" {
            ids.push("iris".into());
        }
    }
    ids
}

impl App {
    /// Starts carrying settings from one camera to others.
    pub fn copy_settings(self: &Arc<Self>, from: usize, to: &[usize], chosen: &[String]) -> Res<()> {
        let cams = self.cams();
        let ids = copy_ids(chosen);
        let Some(src) = cams.get(from).cloned() else { return Err(bad()) };
        if to.is_empty() {
            return err("Chọn ít nhất một camera để dán.");
        }
        if ids.is_empty() {
            return err("Chọn ít nhất một nhóm thông số.");
        }
        if !src.online() {
            return err(format!("{} đang mất kết nối nên chưa sao chép được.", src.cfg.name));
        }
        let mut dst: Vec<Arc<Camera>> = vec![];
        for (k, &i) in to.iter().enumerate() {
            if i >= cams.len() || i == from || to[..k].contains(&i) {
                return Err(bad());
            }
            if !cams[i].online() {
                return err(format!("{} đang mất kết nối. Bỏ chọn camera này hoặc kết nối lại.", cams[i].cfg.name));
            }
            dst.push(cams[i].clone());
        }
        let tok = Token::new();
        {
            let mut s = self.copier.st.get();
            if s.running {
                return err("Đang sao chép. Đợi xong hoặc bấm Dừng.");
            }
            *s = CopyState { id: s.id + 1, running: true, from: src.cfg.name.clone(), to: dst.iter().map(|c| c.cfg.name.clone()).collect(),
                total: ids.len() * (1 + dst.len()), ..Default::default() };
            *self.copier.stop.get() = Some(tok.clone());
        }
        let app = self.clone();
        spawn(move || app.copier.run(&tok, &src, &dst, &ids));
        Ok(())
    }
}

impl Copier {
    fn run(&self, tok: &Token, src: &Camera, dst: &[Arc<Camera>], ids: &[String]) {
        // Read everything first, so that all cameras get the same moment.
        let mut want = Values::new();
        for id in ids {
            if tok.off() {
                break;
            }
            if src.has(id) && let Ok(v) = src.cgi.read(id) {
                want.extend(v);
            }
            self.st.get().done += 1;
        }
        std::thread::scope(|s| {
            for c in dst {
                s.spawn(|| {
                    for id in ids {
                        if tok.off() {
                            return;
                        }
                        let r = c.take(tok, id, &want);
                        let mut st = self.st.get();
                        st.done += 1;
                        match r {
                            Ok(changed) => st.changed += changed as usize,
                            Err(_) => st.failed.push(format!("{}: {}", c.cfg.name, name_of(id))),
                        }
                    }
                });
            }
        });
        let mut s = self.st.get();
        s.failed.sort();
        let to = s.to.join(", ");
        s.text = if tok.off() {
            format!("Đã dừng. {} thông số đã thay đổi.", s.changed)
        } else if s.changed == 0 && s.failed.is_empty() {
            format!("{to} đã giống {}, không có gì thay đổi.", s.from)
        } else {
            format!("Đã sao chép từ {} sang {to}: {} thông số thay đổi.", s.from, s.changed)
        };
        s.running = false;
    }
}

impl Camera {
    /// Gives the camera one of the wanted values, if it differs. Settings are kept in a memory with limited write
    /// cycles, so nothing is written needlessly.
    pub fn take(self: &Arc<Self>, tok: &Token, id: &str, want: &Values) -> Res<bool> {
        let get = |k: &str| want.get(k).copied();
        let (mut id, mut v) = (id, get(id));
        match id {
            "gain" if get("agc") == Some(1) => (id, v) = ("agc", Some(1)),
            "kelvin" => {
                return match v {
                    Some(k) if k > 0 && get("wb") == Some(3) => self.kelvin_to(tok, k), // only the VAR temperature can be set
                    _ => Ok(false),
                };
            }
            "awb_r" | "awb_b" | "awb_g" if !matches!(get("wb"), Some(1 | 2)) => return Ok(false), // these belong to the A and B memories
            "iris" if get("iris_auto") != Some(0) => return Ok(false),
            _ => {}
        }
        let Some(v) = v else { return Ok(false) }; // the first camera does not have it, or would not tell
        if id != "agc" && !self.has(id) {
            return Ok(false);
        }
        let now = self.cgi.read(if id == "agc" { "gain" } else { id })?;
        self.learn(&now);
        if now.get(id) == Some(&v) {
            return Ok(false);
        }
        self.note_taken(now.get(id).copied());
        self.set(id, v).map(|_| true)
    }

    /// Steps the colour temperature to a value, as the camera takes only steps of a size that it does not tell.
    pub fn kelvin_to(self: &Arc<Self>, tok: &Token, target: i32) -> Res<bool> {
        let (mut per, mut best, mut changed) = (0.0f64, i32::MAX, false);
        for _ in 0..80 {
            if tok.off() {
                break;
            }
            let got = self.cgi.read("kelvin")?;
            self.learn(&got);
            let now = got["kelvin"];
            if now == 0 {
                return err("Camera chưa báo nhiệt màu.");
            }
            let off = target - now;
            let far = off.abs() as f64;
            if off == 0 || off.abs() >= best && per > 0.0 && far <= per || per > 0.0 && far < per / 2.0 {
                break; // as near as the camera's own steps allow
            }
            best = best.min(off.abs());
            let n = if per > 0.0 { ((far / per + 0.5) as i32).clamp(1, 10) } else { 1 };
            self.set("kelvin_step", n * off.signum())?;
            changed = true;
            let mut after = self.s.get().vals.get("kelvin").copied().unwrap_or(now);
            if after == now {
                tok.wait(ms(200)); // the camera may take a moment to report it
                after = self.cgi.read("kelvin")?["kelvin"];
            }
            if after == now {
                return err("Camera không đổi nhiệt màu.");
            }
            per = (after - now).abs() as f64 / n as f64;
        }
        Ok(changed)
    }
}

pub fn name_of(id: &str) -> String {
    let s = match id {
        "gain" => "Gain", "kelvin" => "Nhiệt màu", "awb_kelvin" => "Nhiệt màu AWB", "zoom_pos" => "Vị trí zoom", "focus_pos" => "Vị trí nét",
        "f_no" => "Số khẩu (F)", "rec" => "Trạng thái ghi", "freq" => "Tần số hệ thống", "preview" => "Hình xem trước", "awb" => "Chạy AWB",
        "abb" => "Chạy ABB", "push_af" => "One-push AF", "zoom" => "Zoom", "focus" => "Chỉnh nét", "record" => "Ghi hình", "rtmp" => "RTMP",
        "srt" => "SRT", "agc" => "AGC", "gain_step" => "Gain từng nấc", "kelvin_step" => "Chỉnh nhiệt màu", "awb_kelvin_step" => "Chỉnh nhiệt màu AWB",
        _ => return param(id).map_or(id.into(), |p| p.label.clone()),
    };
    s.into()
}
