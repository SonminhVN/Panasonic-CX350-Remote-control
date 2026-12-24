//! The NDI library is not part of this app: it is loaded at run time from the NDI Tools or runtime that the user has
//! installed. Struct layouts follow the 64-bit C headers of the NDI SDK.
use crate::scope::Frame;
use crate::util::*;
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::PathBuf;
use std::ptr::null;

#[repr(C)]
struct Source {
    name: *const c_char,
    url: *const c_char,
}
#[repr(C)]
struct FindCreate {
    local: bool,
    groups: *const c_char,
    extra: *const c_char,
}
#[repr(C)]
struct RecvCreate {
    source: Source,
    colour: i32,
    bandwidth: i32,
    fields: bool,
    name: *const c_char,
}
#[repr(C)]
pub struct Video {
    pub xres: i32,
    pub yres: i32,
    pub four: u32,
    pub rate_n: i32,
    pub rate_d: i32,
    pub aspect: f32,
    pub format: i32,
    pub timecode: i64,
    pub data: *const u8,
    pub stride: i32,
    pub metadata: *const c_char,
    pub timestamp: i64,
}
impl Default for Video {
    fn default() -> Video {
        Video { xres: 0, yres: 0, four: 0, rate_n: 0, rate_d: 0, aspect: 0.0, format: 0, timecode: 0, data: null(), stride: 0, metadata: null(), timestamp: 0 }
    }
}

pub const fn four(b: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*b)
}
const UYVY: u32 = four(b"UYVY");
const UYVA: u32 = four(b"UYVA");
const BGR: u32 = four(b"BGR\0"); // BGRA or BGRX

type P = *mut c_void;
pub struct Lib {
    find_create: unsafe extern "C" fn(*const FindCreate) -> P,
    find_destroy: unsafe extern "C" fn(P),
    find_sources: unsafe extern "C" fn(P, *mut u32) -> *const Source,
    recv_create: unsafe extern "C" fn(*const RecvCreate) -> P,
    recv_destroy: unsafe extern "C" fn(P),
    recv_capture: unsafe extern "C" fn(P, *mut Video, P, P, u32) -> i32,
    recv_free: unsafe extern "C" fn(P, *const Video),
}

/// A finder or receiver of the library, which may be used from any thread.
#[derive(Clone, Copy)]
pub struct Handle(P);
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

const NONE: &str = "Chưa có NDI trên máy tính chạy ứng dụng này. Cài NDI Tools miễn phí từ ndi.video/tools, rồi bấm Tìm lại.";

/// Where the library may be, the newest version first.
pub fn paths() -> Vec<PathBuf> {
    let names: &[&str] = if cfg!(windows) { &["Processing.NDI.Lib.x64.dll"] } else { &["libndi.so.6", "libndi.so.5", "libndi.so"] };
    let mut dirs: Vec<PathBuf> = (4..=9).rev().filter_map(|v| std::env::var_os(format!("NDI_RUNTIME_DIR_V{v}"))).filter(|d| !d.is_empty()).map(PathBuf::from).collect();
    dirs.extend(std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())));
    if cfg!(windows) {
        let base = PathBuf::from(std::env::var_os("ProgramFiles").unwrap_or_default()).join("NDI");
        for d in ["NDI 6 Tools", "NDI 6 Runtime", "NDI 5 Tools", "NDI 5 Runtime"] {
            dirs.extend(["Runtime", "v6", "v5"].iter().map(|s| base.join(d).join(s)));
        }
    } else {
        dirs.extend(["/usr/local/lib", "/usr/lib", "/usr/lib/x86_64-linux-gnu"].map(PathBuf::from));
    }
    dirs.iter().flat_map(|d| names.iter().map(move |n| d.join(n))).filter(|f| f.is_file()).collect()
}

pub fn open_lib() -> Res<Lib> {
    let mut last = NONE.to_string();
    for p in paths() {
        match unsafe { open(&p) } {
            Ok(l) => return Ok(l),
            Err(e) => last = format!("Không dùng được thư viện NDI đã cài: {e}"),
        }
    }
    err(last)
}

unsafe fn open(path: &std::path::Path) -> Result<Lib, String> {
    let lib = unsafe { libloading::Library::new(path) }.map_err(|e| e.to_string())?;
    let lib: &'static libloading::Library = Box::leak(Box::new(lib)); // stays for the life of the program
    macro_rules! get {
        ($n:literal) => {
            *unsafe { lib.get(concat!($n, "\0").as_bytes()) }.map_err(|e| e.to_string())?
        };
    }
    let start: unsafe extern "C" fn() -> bool = get!("NDIlib_initialize");
    if !unsafe { start() } {
        return Err("bộ xử lý của máy không được NDI hỗ trợ".into());
    }
    Ok(Lib {
        find_create: get!("NDIlib_find_create_v2"),
        find_destroy: get!("NDIlib_find_destroy"),
        find_sources: get!("NDIlib_find_get_current_sources"),
        recv_create: get!("NDIlib_recv_create_v3"),
        recv_destroy: get!("NDIlib_recv_destroy"),
        recv_capture: get!("NDIlib_recv_capture_v2"),
        recv_free: get!("NDIlib_recv_free_video_v2"),
    })
}

fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}
fn text(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

pub enum Got {
    Video(Res<Frame>),
    Lost,
    Nothing,
}

impl Lib {
    pub fn finder(&self, extra: &str) -> Option<Handle> {
        let e = cstr(extra);
        let h = unsafe { (self.find_create)(&FindCreate { local: true, groups: null(), extra: if extra.is_empty() { null() } else { e.as_ptr() } }) };
        (!h.is_null()).then_some(Handle(h))
    }
    pub fn end_finder(&self, h: Handle) {
        unsafe { (self.find_destroy)(h.0) }
    }
    pub fn sources(&self, h: Handle) -> BTreeMap<String, String> {
        let mut n = 0;
        let p = unsafe { (self.find_sources)(h.0, &mut n) };
        if p.is_null() {
            return BTreeMap::new();
        }
        unsafe { std::slice::from_raw_parts(p, n as usize) }.iter().map(|s| (text(s.name), text(s.url))).collect()
    }
    pub fn receiver(&self, name: &str, url: &str) -> Option<Handle> {
        let (n, u, me) = (cstr(name), cstr(url), cstr("CX350 RCP scope"));
        // UYVY, or BGRA when the source has alpha; the full stream rather than the preview one
        let c = RecvCreate { source: Source { name: n.as_ptr(), url: if url.is_empty() { null() } else { u.as_ptr() } }, colour: 1, bandwidth: 100, fields: false, name: me.as_ptr() };
        let h = unsafe { (self.recv_create)(&c) };
        (!h.is_null()).then_some(Handle(h))
    }
    pub fn end_receiver(&self, h: Handle) {
        unsafe { (self.recv_destroy)(h.0) }
    }
    /// Waits a moment for a picture; it is only looked at when wanted.
    pub fn capture(&self, h: Handle, wanted: impl FnOnce() -> bool) -> Got {
        let mut v = Video::default();
        match unsafe { (self.recv_capture)(h.0, &mut v, std::ptr::null_mut(), std::ptr::null_mut(), 500) } {
            1 => {
                let f = if wanted() { Got::Video(sample(&v)) } else { Got::Video(Err(Fail::Stopped)) };
                unsafe { (self.recv_free)(h.0, &v) };
                f
            }
            4 => Got::Lost,
            _ => Got::Nothing,
        }
    }
}

/// Reduces a frame to at most 480x270 by picking pixels, never averaging, so that levels stay true. The result is planar
/// Y, Cb, Cr in the 8-bit video range.
pub fn sample(v: &Video) -> Res<Frame> {
    let (w, h, stride) = (v.xres.max(0) as usize, v.yres.max(0) as usize, v.stride.max(0) as usize);
    let rgb = v.four & 0xFF_FFFF == BGR;
    if w < 2 || h < 2 || w > 16384 || h > 16384 || v.data.is_null() || stride < w * if rgb { 4 } else { 2 } {
        return err("Khung hình NDI không hợp lệ.");
    }
    if !rgb && v.four != UYVY && v.four != UYVA {
        return err(format!("Chưa hỗ trợ định dạng màu {:?} của nguồn NDI này.", String::from_utf8_lossy(&v.four.to_le_bytes())));
    }
    let step = w.div_ceil(480).max(h.div_ceil(270)).max(1);
    let (ow, oh) = (w / step, h / step);
    let n = ow * oh;
    let mut out = vec![0; 3 * n];
    let src = unsafe { std::slice::from_raw_parts(v.data, stride * h) };
    // Rec. 709 above standard definition, Rec. 601 below; only for sources that arrive as RGB.
    let (kr, kb) = if h < 720 { (0.299, 0.114) } else { (0.2126, 0.0722) };
    for y in 0..oh {
        let row = &src[y * step * stride..];
        for x in 0..ow {
            let (i, px) = (y * ow + x, x * step);
            if rgb {
                let c = |k: usize| row[px * 4 + k] as f64 / 255.0;
                let (b, g, r) = (c(0), c(1), c(2));
                let l = kr * r + (1.0 - kr - kb) * g + kb * b;
                out[i] = (16.5 + 219.0 * l) as u8;
                out[n + i] = (128.5 + 112.0 * (b - l) / (1.0 - kb)) as u8;
                out[2 * n + i] = (128.5 + 112.0 * (r - l) / (1.0 - kr)) as u8;
            } else {
                let p = (px & !1) * 2;
                (out[i], out[n + i], out[2 * n + i]) = (row[px * 2 + 1], row[p], row[p + 2]);
            }
        }
    }
    let rate = if v.rate_d > 0 { format!(" {}", (v.rate_n as f64 / v.rate_d as f64 * 100.0).round() / 100.0) } else { String::new() };
    Ok(Frame { w: ow, h: oh, src_h: h, yuv: true, data: out, info: format!("{w}×{h}{rate}, NDI"), seq: 0 })
}
