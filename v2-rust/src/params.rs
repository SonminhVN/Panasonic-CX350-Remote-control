//! Every camera setting. The entries come from "CX350/CX4000 Control Using PTZ Control Protocol" Rev. 3.00, chapter 4.2.
use crate::util::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

pub type Values = BTreeMap<String, i32>;

/// One choice of an enumerated setting.
#[derive(Clone, Serialize)]
pub struct Opt {
    pub v: i32,
    pub label: String,
}

/// One camera setting. Values travel as the raw number the camera uses; people see base + (raw - zero) * scale.
#[derive(Clone, Serialize)]
pub struct Param {
    pub id: String,
    pub group: &'static str,
    pub label: String,
    pub kind: &'static str, // toggle, enum, range
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub zero: i32,
    pub scale: f64,
    pub base: f64,
    pub dec: usize,
    pub unit: &'static str,
    pub off: bool, // raw 0 means switched off, outside min..max
    pub opts: Vec<Opt>,
    pub note: &'static str,
    pub read: bool, // shown, never set
    #[serde(skip)]
    pub set: String,
    #[serde(skip)]
    pub query: String,
    #[serde(skip)]
    pub width: usize,
}

/// One page of the full settings view.
#[derive(Clone, Serialize)]
pub struct Group {
    pub id: &'static str,
    pub label: &'static str,
    pub note: &'static str,
}

const VLOG: &str = "Camera không cho chỉnh nhóm này khi đang dùng V-Log.";
pub const GROUPS: &[Group] = &[
    Group { id: "lens", label: "Ống kính", note: "" },
    Group { id: "exposure", label: "Phơi sáng", note: "" },
    Group { id: "wb", label: "White balance", note: "" },
    Group { id: "level", label: "Gain và pedestal màu", note: "Camera không cho chỉnh pedestal khi đang dùng V-Log." },
    Group { id: "chroma", label: "Chroma và matrix", note: VLOG },
    Group { id: "cc", label: "Color correction", note: VLOG },
    Group { id: "detail", label: "Detail và da", note: VLOG },
    Group { id: "gamma", label: "Gamma", note: VLOG },
    Group { id: "knee", label: "Knee và white clip", note: VLOG },
    Group { id: "system", label: "Hệ thống", note: "" },
    Group { id: "stream", label: "Ghi hình và stream", note: "Camera chỉ nhận lệnh của giao thức stream đang được chọn trong menu." },
];

fn toggle(group: &'static str, id: &str, label: &str, set: &str) -> Param {
    Param { id: id.into(), group, label: label.into(), kind: "toggle", min: 0, max: 1, step: 1, zero: 0, scale: 1.0, base: 0.0, dec: 0,
        unit: "", off: false, opts: vec![], note: "", read: false, set: set.into(), query: format!("Q{}", &set[1..]), width: 1 }
}
fn choice(group: &'static str, id: &str, label: &str, set: &str, first: i32, labels: &[&str]) -> Param {
    let opts: Vec<Opt> = labels.iter().zip(first..).map(|(l, v)| Opt { v, label: l.to_string() }).collect();
    Param { kind: "enum", min: first, max: first + opts.len() as i32 - 1, opts, ..toggle(group, id, label, set) }
}
/// A range centred on zero.
fn signed(group: &'static str, id: &str, label: &str, set: &str, width: usize, zero: i32, limit: i32) -> Param {
    Param { kind: "range", min: zero - limit, max: zero + limit, zero, width, ..toggle(group, id, label, set) }
}
/// A range whose lowest raw value reads as base.
#[allow(clippy::too_many_arguments)]
fn scaled(group: &'static str, id: &str, label: &str, set: &str, width: usize, min: i32, max: i32, step: i32, scale: f64, base: f64, dec: usize, unit: &'static str) -> Param {
    Param { kind: "range", min, max, zero: min, step, scale, base, dec, unit, width, ..toggle(group, id, label, set) }
}

impl Param {
    fn read_only(self) -> Param {
        Param { read: true, ..self }
    }
    fn note(self, note: &'static str) -> Param {
        Param { note, ..self }
    }
    fn ask(self, q: &str) -> Param {
        Param { query: q.into(), ..self }
    }
    /// The control command, once the value has been checked against the documented range.
    pub fn encode(&self, raw: i32) -> Res<String> {
        if self.read {
            return err(format!("{} chỉ xem được, không chỉnh từ xa.", self.label));
        }
        if !(self.off && raw == 0) && (raw < self.min || raw > self.max) {
            return err(format!("{} nằm ngoài khoảng cho phép.", self.label));
        }
        Ok(format!("{}:{:0w$X}", self.set, raw, w = self.width))
    }
    pub fn known(&self, v: Option<i32>) -> bool {
        v.is_some_and(|v| v >= self.min && v <= self.max || self.off && v == 0)
    }
    /// A raw value the way the operator knows it.
    pub fn show(&self, v: Option<i32>) -> String {
        if !self.known(v) {
            return "–".into();
        }
        let v = v.unwrap();
        match self.kind {
            "toggle" => return ["Tắt", "Bật"][v as usize].into(),
            "enum" => return self.opts.iter().find(|o| o.v == v).map_or("–".into(), |o| o.label.clone()),
            _ if self.off && v == 0 => return "Tắt".into(),
            _ => {}
        }
        let x = self.base + (v - self.zero) as f64 * self.scale;
        let sign = if x < 0.0 { "−" } else if x > 0.0 && self.min < self.zero { "+" } else { "" };
        format!("{sign}{:.d$}{}", x.abs(), self.unit, d = self.dec)
    }
    pub fn snap(&self, v: f64) -> i32 {
        (self.min + ((v - self.min as f64) / self.step as f64).round() as i32 * self.step).clamp(self.min, self.max)
    }
}

pub static PARAMS: LazyLock<Vec<Param>> = LazyLock::new(build);
static BY_ID: LazyLock<HashMap<String, usize>> = LazyLock::new(|| PARAMS.iter().enumerate().map(|(i, p)| (p.id.clone(), i)).collect());

pub fn param(id: &str) -> Option<&'static Param> {
    BY_ID.get(id).map(|&i| &PARAMS[i])
}

/// The settings on the RCP itself, read continuously. "gain", "kelvin" and "rec" are read specially.
pub const MAIN: &[&str] = &["gain", "iris_auto", "iris", "wb", "kelvin", "r_gain", "b_gain", "m_ped", "tally_r", "tally_g", "rec"];
/// These are on the RCP too but change rarely, so they are read less often.
pub const SLOW: &[&str] = &["f_no", "zoom_pos", "bars", "scene", "nd", "af", "r_ped", "g_ped", "b_ped", "chroma", "m_detail", "gamma", "black_gamma", "knee_point", "clip_level"];
/// These are read by hand in cgi.rs rather than from the table.
pub const SPECIAL: &[&str] = &["gain", "kelvin", "awb_kelvin", "zoom_pos", "focus_pos", "rec", "freq", "f_no"];

/// Everything the compatibility check asks about, what the panel shows first.
pub static ALL: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut ids: Vec<String> = MAIN.iter().chain(SLOW).chain(&["preview", "awb_kelvin", "focus_pos", "freq"]).map(|s| s.to_string()).collect();
    for p in PARAMS.iter() {
        if !ids.contains(&p.id) {
            ids.push(p.id.clone());
        }
    }
    ids
});

fn build() -> Vec<Param> {
    let mut ps = vec![
		toggle("lens", "af", "Auto focus", "OAF"),
		choice("lens", "nd", "ND filter", "OFT", 0, &["Clear", "1/4", "1/16", "1/64"]).read_only().note("Đổi ND bằng công tắc trên thân máy."),
		toggle("lens", "ois", "Chống rung (OIS)", "OIS"),
		toggle("lens", "izoom", "iZoom", "OSD:B3"),

		toggle("exposure", "iris_auto", "Auto iris", "ORS"),
		scaled("exposure", "iris", "Iris", "ORV", 3, 0, 0x3FF, 1, 100.0 / 1023.0, 0.0, 0, "%"),
		signed("exposure", "iris_level", "Mức auto iris", "OSD:48", 2, 0x32, 50),
		choice("exposure", "iris_speed", "Tốc độ auto iris", "OSJ:01", 0, &["Chậm", "Vừa", "Nhanh"]),
		choice("exposure", "iris_window", "Vùng đo auto iris", "OSJ:02", 0, &["Normal 1", "Normal 2", "Giữa"]),
		choice("exposure", "agc_limit", "Trần AGC", "OSD:69", 0, &["3 dB", "6 dB", "12 dB", "18 dB"]),
		choice("exposure", "shutter_limit", "Giới hạn auto shutter", "OSD:BF", 2, &["1/100", "1/120", "1/250"]),

		choice("wb", "wb", "Chế độ", "OAW", 0, &["ATW", "A", "B", "VAR", "3200K", "5600K"]),
		choice("wb", "atw_speed", "Tốc độ ATW", "OSI:25", 0, &["Vừa", "Chậm", "Nhanh"]),
		signed("wb", "atw_r", "ATW target R", "OSJ:0D", 2, 0x80, 10),
		signed("wb", "atw_b", "ATW target B", "OSJ:0E", 2, 0x80, 10),
		toggle("wb", "awb_offset", "AWB gain offset", "OSJ:0C"),
		signed("wb", "awb_r", "AWB R gain", "OSJ:4B", 3, 0x800, 400).note("Không chỉnh được khi WB là 3200K hoặc 5600K."),
		signed("wb", "awb_b", "AWB B gain", "OSJ:4C", 3, 0x800, 400).note("Không chỉnh được khi WB là 3200K hoặc 5600K."),
		signed("wb", "awb_g", "AWB G axis", "OSJ:4D", 3, 0x800, 400).note("Không chỉnh được khi WB là 3200K hoặc 5600K."),

		signed("level", "r_gain", "R gain", "OSG:39", 3, 0x800, 200),
		signed("level", "b_gain", "B gain", "OSG:3A", 3, 0x800, 200),
		signed("level", "m_ped", "Master pedestal", "OSJ:0F", 3, 0x800, 200),
		signed("level", "r_ped", "R pedestal", "ORP", 3, 0x96, 100),
		signed("level", "g_ped", "G pedestal", "OSJ:10", 3, 0x96, 100),
		signed("level", "b_ped", "B pedestal", "OBP", 3, 0x96, 100),
		toggle("level", "ped_offset", "Pedestal offset", "OSJ:11"),
        Param { unit: "%", off: true, ..signed("chroma", "chroma", "Chroma level", "OSD:B0", 2, 0x80, 99) },
		signed("chroma", "chroma_phase", "Chroma phase", "OSJ:0B", 2, 0x80, 31),
		choice("chroma", "matrix", "Matrix", "OSE:31", 0, &["Normal 1", "Normal 2", "Fluo", "Cinelike"]),
		toggle("chroma", "adaptive", "Adaptive matrix", "OSJ:4F"),
    ];
    for (i, axis) in ["R-G", "R-B", "G-R", "G-B", "B-R", "B-G"].iter().enumerate() {
        ps.push(signed("chroma", &format!("lm{i}"), &format!("Linear matrix {axis}"), &format!("OSD:A{}", 4 + i), 2, 0x80, 63));
    }
    for (name, sat, phase) in [
        ("R", "OSD:86", "OSD:87"),
        ("R-R-Yl", "OSD:9C", "OSD:9D"),
        ("R-Yl", "OSD:88", "OSD:89"),
        ("R-Yl-Yl", "OSD:9E", "OSD:9F"),
        ("Yl", "OSD:8A", "OSD:8B"),
        ("Yl-Yl-G", "OSJ:1C", "OSJ:1D"),
        ("Yl-G", "OSD:8C", "OSD:8D"),
        ("G", "OSD:8E", "OSD:8F"),
        ("G-Cy", "OSD:90", "OSD:91"),
        ("Cy", "OSD:92", "OSD:93"),
        ("Cy-B", "OSD:94", "OSD:95"),
        ("B", "OSD:96", "OSD:97"),
        ("B-Mg", "OSD:80", "OSD:81"),
        ("Mg", "OSD:82", "OSD:83"),
        ("Mg-R", "OSD:84", "OSD:85"),
        ("Mg-R-R", "OSD:9A", "OSD:9B"),
    ] {
        let id = format!("cc_{}", name.to_lowercase().replace('-', "_"));
        ps.push(signed("cc", &format!("{id}_sat"), &format!("{name} độ bão hòa"), sat, 2, 0x80, 63));
        ps.push(signed("cc", &format!("{id}_phase"), &format!("{name} phase"), phase, 2, 0x80, 63));
    }
    ps.extend([
		toggle("detail", "detail", "Detail", "ODT"),
		signed("detail", "m_detail", "Master detail", "OSA:30", 2, 0x80, 31),
		signed("detail", "v_detail", "V detail level", "OSD:A1", 2, 0x80, 7),
		signed("detail", "detail_freq", "Detail frequency", "OSD:A2", 2, 0x80, 7),
		signed("detail", "detail_plus", "Detail gain (+)", "OSA:38", 2, 0x80, 31),
		signed("detail", "detail_minus", "Detail gain (−)", "OSA:39", 2, 0x80, 31),
		scaled("detail", "coring", "Detail coring", "OSJ:12", 2, 0, 60, 1, 1.0, 0.0, 0, ""),
		scaled("detail", "level_depend", "Level depend", "OSJ:13", 2, 0, 60, 1, 1.0, 0.0, 0, ""),
		scaled("detail", "knee_aperture", "Knee aperture", "OSG:3F", 2, 0, 5, 1, 1.0, 0.0, 0, ""),
		toggle("detail", "skin", "Skin tone detail", "OSA:40"),
		scaled("detail", "skin_effect", "Mức skin detail", "OSD:A3", 2, 0x80, 0x9F, 1, 1.0, 0.0, 0, ""),

		choice("gamma", "gamma_type", "Kiểu gamma", "OSE:72", 0, &["HD", "SD", "Filmlike 1", "Filmlike 2", "Filmlike 3", "Film-Rec", "Video-Rec", "HLG"]),
		scaled("gamma", "gamma", "Master gamma", "OSA:6A", 2, 0x67, 0x94, 1, 0.01, 0.30, 2, ""),
		signed("gamma", "black_gamma", "Black gamma", "OSA:07", 2, 0x80, 8),
		choice("gamma", "black_range", "Vùng black gamma", "OSJ:1B", 1, &["1", "2", "3"]),
		choice("gamma", "frec_dyn", "F-Rec dynamic level", "OSA:10", 0, &["200%", "300%", "400%", "500%", "600%"]).note("Chỉ chỉnh được khi gamma là Film-Rec."),
		scaled("gamma", "frec_black", "F-Rec black stretch", "OSA:0F", 2, 0, 30, 1, 1.0, 0.0, 0, "").note("Chỉ chỉnh được khi gamma là Film-Rec."),
		scaled("gamma", "vrec_slope", "V-Rec knee slope", "OSA:25", 2, 0x7C, 0x83, 1, 50.0, 150.0, 0, "%").note("Chỉ chỉnh được khi gamma là Video-Rec."),
		scaled("gamma", "vrec_point", "V-Rec knee point", "OSA:21", 2, 0x62, 0xAF, 1, 1.0, 30.0, 0, "%").note("Chỉ chỉnh được khi gamma là Video-Rec."),

		choice("knee", "knee", "Knee", "OSA:2D", 0, &["Tắt", "Manual", "Auto"]),
		scaled("knee", "knee_point", "Knee point", "OSA:20", 2, 0x22, 0xB6, 2, 0.25, 70.0, 1, "%"),
		scaled("knee", "knee_slope", "Knee slope", "OSA:24", 2, 0, 99, 1, 1.0, 0.0, 0, ""),
		scaled("knee", "knee_response", "Auto knee response", "OSG:97", 1, 1, 8, 1, 1.0, 1.0, 0, ""),
		toggle("knee", "hlg_knee", "HLG knee", "OSI:40"),
		scaled("knee", "hlg_point", "HLG knee point", "OSI:41", 2, 0x1C, 0xD0, 4, 0.25, 55.0, 0, "%"),
		scaled("knee", "hlg_slope", "HLG knee slope", "OSI:42", 2, 0, 100, 1, 1.0, 0.0, 0, ""),
		toggle("knee", "clip", "White clip", "OSA:2E"),
		scaled("knee", "clip_level", "Mức white clip", "OSA:2A", 2, 0, 0x13, 1, 1.0, 90.0, 0, "%").note("Khi Knee là Auto, đổi mức này cũng đổi knee."),

		choice("system", "scene", "Scene file", "XSF", 0, &["1", "2", "3", "4", "5", "6"]).ask("QSF"),
		toggle("system", "bars", "Color bars", "DCB").ask("QBR"),
		toggle("system", "tally_r", "Tally đỏ", "TLR").ask("QLR"),
		toggle("system", "tally_g", "Tally xanh", "TLG").ask("QLG"),
    ]);
    ps
}
