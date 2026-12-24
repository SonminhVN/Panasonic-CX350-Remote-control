//! A plain Windows window showing the picture that Native draws. It uses nothing beyond GDI, so it needs neither a
//! browser nor a graphics card.
use crate::app::VERSION;
use crate::browser::Log;
use crate::native::Native;
use crate::ui::{ENTER, ESC, TAB};
use crate::util::*;
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const APP_SHOW: u32 = 0x8001;
const APP_QUIT: u32 = 0x8002;
const APP_AGAIN: u32 = 0x8003;
const WAYS: usize = 3;

fn w16(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn lo(v: isize) -> i32 {
    v as i16 as i32
}
fn hi(v: isize) -> i32 {
    (v >> 16) as i16 as i32
}

struct Win {
    n: Native,
    hwnd: HWND,
    w: i32,
    h: i32,
    first: u16,    // half of a surrogate pair
    moved: bool,   // the mouse has moved since the last picture
    ready: bool,   // there is a picture
    way: usize,    // of putting the picture on the screen; see blit
    checked: bool, // the picture has been seen on the screen
    failed: usize,
    mem: Option<(HDC, HBITMAP, *mut u32, i32, i32)>, // a bitmap of our own
    shown: Arc<Token>,
    log: Arc<Log>,
}

thread_local!(static WIN: RefCell<Option<Win>> = const { RefCell::new(None) });

/// Opens the window and returns when it has been closed.
pub fn run(n: Native, way: usize, log: Arc<Log>, broken: Box<dyn Fn() + Send>, ready: Box<dyn FnOnce(Box<dyn Fn() + Send>)>) -> Result<(), String> {
    unsafe {
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
            SetProcessDPIAware();
        }
        let inst = GetModuleHandleW(null());
        log.note(&format!("Mở cửa sổ. Windows {}", version()));
        let icon = |size: i32| LoadImageW(inst, 1 as *const u16, IMAGE_ICON, size, size, 0);
        let name = w16("CX350RCP");
        let class = WNDCLASSEXW { cbSize: size_of::<WNDCLASSEXW>() as u32, style: CS_DBLCLKS, lpfnWndProc: Some(proc), hInstance: inst, hIcon: icon(32), hIconSm: icon(16), hCursor: LoadCursorW(null_mut(), IDC_ARROW), lpszClassName: name.as_ptr(), ..zeroed() };
        if RegisterClassExW(&class) == 0 {
            return Err("Windows không đăng ký được cửa sổ".into());
        }
        let shown = Token::new();
        WIN.with_borrow_mut(|w| *w = Some(Win { n, hwnd: null_mut(), w: 0, h: 0, first: 0, moved: false, ready: false, way: way % WAYS, checked: false, failed: 0, mem: None, shown: shown.clone(), log: log.clone() }));
        let title = w16(&format!("CX350 RCP {VERSION}"));
        let hwnd = CreateWindowExW(0, name.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 1440, 900, null_mut(), null_mut(), inst, null());
        if hwnd.is_null() {
            return Err("Windows không tạo được cửa sổ".into());
        }
        let at = hwnd as usize;
        WIN.with_borrow_mut(|w| {
            let w = w.as_mut().unwrap();
            w.hwnd = hwnd;
            let dpi = GetDpiForWindow(hwnd);
            if dpi >= 96 {
                w.n.dpi = dpi as f32 / 96.0;
            }
            w.n.quit = Some(Box::new(move || {
                PostMessageW(at as HWND, APP_QUIT, 0, 0);
            }));
            w.n.copy_to = Some(Box::new(move |t| copy(at as HWND, t)));
            w.n.ui.paste = Some(Box::new(move || paste(at as HWND)));
        });
        let dark: i32 = 1;
        DwmSetWindowAttribute(hwnd, 20, &dark as *const i32 as _, 4);
        spawn(move || {
            // Steps in when nothing has appeared: it writes that down and opens the page instead.
            if !shown.wait(ms(8000)) {
                log.note("Cửa sổ không vẽ được sau 8 giây.");
                broken();
            }
        });
        SetTimer(hwnd, 1, 30, None);
        ShowWindow(hwnd, SW_SHOWMAXIMIZED);
        ready(Box::new(move || {
            PostMessageW(at as HWND, APP_SHOW, 0, 0);
        }));
        let mut m: MSG = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        WIN.with_borrow_mut(|w| *w = None);
        Ok(())
    }
}

/// Runs with the window's state, unless Windows has called back while that is already in use.
fn with<R>(f: impl FnOnce(&mut Win) -> R) -> Option<R> {
    WIN.with(|w| w.try_borrow_mut().ok().and_then(|mut w| w.as_mut().map(f)))
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        // the picture goes on the screen after the state has been let go, as Windows may call back
        let frame = |f: &mut dyn FnMut(&mut Win)| {
            let new = with(|w| {
                w.hwnd = hwnd;
                f(w);
                w.frame(true)
            });
            if new == Some(true) {
                InvalidateRect(hwnd, null(), 0);
                UpdateWindow(hwnd);
            }
            0
        };
        let mouse = |w: &mut Win| (w.n.ui.mx, w.n.ui.my) = (lo(lp) as f32, hi(lp) as f32);
        match msg {
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            APP_QUIT => {
                DestroyWindow(hwnd);
                0
            }
            WM_ERASEBKGND => {
                if with(|w| !w.checked) == Some(true) {
                    cover(hwnd, wp as HDC);
                }
                1
            }
            WM_SIZE => frame(&mut |w| (w.w, w.h) = (lo(lp), hi(lp))),
            WM_DPICHANGED => {
                with(|w| (w.n.dpi, w.n.dirty) = (lo(wp as isize) as f32 / 96.0, true));
                let r = &*(lp as *const RECT);
                SetWindowPos(hwnd, null_mut(), r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                if with(|w| w.blit(dc)) != Some(true) {
                    cover(hwnd, dc);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_TIMER => {
                let new = with(|w| {
                    let m = w.moved;
                    w.frame(m)
                });
                if new == Some(true) {
                    InvalidateRect(hwnd, null(), 0);
                    UpdateWindow(hwnd);
                }
                0
            }
            WM_MOUSEMOVE => {
                // drawn with the next timer tick, thirty times a second
                with(|w| {
                    mouse(w);
                    (w.n.ui.shift, w.moved) = (wp & 4 != 0, true);
                });
                0
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                SetCapture(hwnd);
                frame(&mut |w| {
                    mouse(w);
                    let u = &mut w.n.ui;
                    (u.down, u.pressed, u.dbl, u.shift) = (true, true, msg == WM_LBUTTONDBLCLK, wp & 4 != 0);
                })
            }
            WM_LBUTTONUP => {
                frame(&mut |w| {
                    mouse(w);
                    (w.n.ui.down, w.n.ui.released) = (false, true);
                });
                ReleaseCapture();
                0
            }
            WM_CAPTURECHANGED => {
                if with(|w| w.n.ui.down) == Some(true) {
                    // another window took the mouse: let go without completing a click
                    frame(&mut |w| {
                        w.n.ui.down = false;
                        w.n.ui.active.clear();
                    });
                }
                0
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => frame(&mut |w| {
                let u = &mut w.n.ui;
                (u.wheel, u.shift) = (hi(wp as isize) as f32 / 120.0, wp & 4 != 0);
                if msg == WM_MOUSEHWHEEL {
                    (u.wheel, u.shift) = (-u.wheel, true);
                }
            }),
            WM_KEYDOWN => frame(&mut |w| {
                w.n.ui.shift = GetKeyState(VK_SHIFT as i32) < 0;
                w.n.ui.keys.push(wp as u32);
            }),
            WM_CHAR => {
                let c = wp as u16;
                if (0xD800..0xDC00).contains(&c) {
                    with(|w| w.first = c);
                    return 0;
                }
                if [TAB, ENTER, ESC].contains(&(c as u32)) {
                    return 0;
                }
                frame(&mut |w| {
                    let pair = [std::mem::take(&mut w.first), c];
                    let units = if (0xDC00..0xE000).contains(&c) { &pair[..] } else { &pair[1..] };
                    w.n.ui.chars.extend(char::decode_utf16(units.iter().copied()).filter_map(|c| c.ok()));
                })
            }
            APP_AGAIN => {
                InvalidateRect(hwnd, null(), 0);
                0
            }
            APP_SHOW => {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                SetForegroundWindow(hwnd);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Fills the window with plain Windows drawing until the first picture is there.
unsafe fn cover(hwnd: HWND, dc: HDC) {
    unsafe {
        let mut r: RECT = zeroed();
        GetClientRect(hwnd, &mut r);
        let b = CreateSolidBrush(0x0E0D0C);
        FillRect(dc, &r, b);
        DeleteObject(b);
        SetBkMode(dc, 1);
        SetTextColor(dc, 0xE0E0E0);
        let s = w16(&format!("CX350 RCP {VERSION}: đang mở..."));
        TextOutW(dc, 24, 24, s.as_ptr(), s.len() as i32 - 1);
    }
}

impl Win {
    fn frame(&mut self, input: bool) -> bool {
        if self.w < 1 || self.h < 1 {
            return false; // minimised
        }
        self.moved = false;
        let new = self.n.tick(self.w as usize, self.h as usize, input);
        self.ready |= new;
        new
    }

    /// Puts the picture on the screen. Until it has been seen there, the next way is tried after each failure.
    unsafe fn blit(&mut self, dc: HDC) -> bool {
        unsafe {
            let p = &self.n.ui.c.p;
            if !self.ready || (p.w as i32, p.h as i32) != (self.w, self.h) {
                return false;
            }
            let ok = self.send(dc);
            if self.checked {
                return true;
            }
            if ok && self.on_screen(dc) {
                self.checked = true;
                self.log.note(&format!("Đã vẽ lên màn hình, cách {}, {}×{}, tỉ lệ {}", self.way, self.w, self.h, self.n.dpi));
                self.shown.cancel();
                return true;
            }
            self.failed += 1;
            if self.failed <= 2 * WAYS {
                self.log.note(&format!("Cách vẽ {} không lên hình (kết quả {ok}), {}×{}", self.way, self.w, self.h));
            }
            self.way = (self.way + 1) % WAYS;
            PostMessageW(self.hwnd, APP_AGAIN, 0, 0);
            true
        }
    }

    /// Compares a few points of the window with the picture.
    unsafe fn on_screen(&self, dc: HDC) -> bool {
        let (mut same, mut seen) = (0, 0);
        for i in 1..8 {
            let (x, y) = (self.w * i / 8, 24 + (self.h - 48) * i / 8);
            if y < 0 || y >= self.h {
                continue;
            }
            let c = unsafe { GetPixel(dc, x, y) };
            if c == u32::MAX {
                continue; // covered by something else
            }
            seen += 1;
            let p = self.n.ui.c.p.px[(y * self.w + x) as usize];
            let near = |a: u32, b: u32| (a as i32 & 255).abs_diff(b as i32 & 255) < 12;
            same += (near(p >> 16, c) && near(p >> 8, c >> 8) && near(p, c >> 16)) as i32;
        }
        seen == 0 || same * 2 > seen
    }

    unsafe fn send(&mut self, dc: HDC) -> bool {
        unsafe {
            let (w, h) = (self.w, self.h);
            let mut i: BITMAPINFO = zeroed();
            i.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..zeroed() };
            let px = &self.n.ui.c.p.px;
            match self.way {
                1 => {
                    // through a bitmap of our own
                    if self.mem.is_none_or(|m| (m.3, m.4) != (w, h)) {
                        if let Some((d, b, ..)) = self.mem.take() {
                            DeleteDC(d);
                            DeleteObject(b);
                        }
                        let mut bits = null_mut();
                        let b = CreateDIBSection(dc, &i, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
                        if b.is_null() || bits.is_null() {
                            return false;
                        }
                        let d = CreateCompatibleDC(dc);
                        SelectObject(d, b);
                        self.mem = Some((d, b, bits as *mut u32, w, h));
                    }
                    let m = self.mem.unwrap();
                    GdiFlush();
                    std::ptr::copy_nonoverlapping(px.as_ptr(), m.2, px.len());
                    BitBlt(dc, 0, 0, w, h, m.0, 0, 0, SRCCOPY) != 0
                }
                2 => StretchDIBits(dc, 0, 0, w, h, 0, 0, w, h, px.as_ptr() as _, &i, DIB_RGB_COLORS, SRCCOPY) > 0,
                _ => SetDIBitsToDevice(dc, 0, 0, w as u32, h as u32, 0, 0, 0, h as u32, px.as_ptr() as _, &i, DIB_RGB_COLORS) > 0,
            }
        }
    }
}

const UNICODE_TEXT: u32 = 13;
fn copy(hwnd: HWND, t: &str) {
    let t = w16(t);
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return;
        }
        EmptyClipboard();
        let m = GlobalAlloc(GMEM_MOVEABLE, t.len() * 2);
        let p = GlobalLock(m) as *mut u16;
        if !p.is_null() {
            std::ptr::copy_nonoverlapping(t.as_ptr(), p, t.len());
            GlobalUnlock(m);
            SetClipboardData(UNICODE_TEXT, m);
        }
        CloseClipboard();
    }
}
fn paste(hwnd: HWND) -> String {
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return String::new();
        }
        let m = GetClipboardData(UNICODE_TEXT);
        let p = if m.is_null() { null_mut() } else { GlobalLock(m) as *mut u16 };
        let mut out = String::new();
        if !p.is_null() {
            let s = std::slice::from_raw_parts(p, (GlobalSize(m) / 2).min(4096));
            out = String::from_utf16_lossy(s.split(|c| *c == 0).next().unwrap_or(&[]));
            GlobalUnlock(m);
        }
        CloseClipboard();
        out
    }
}

fn version() -> String {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    unsafe {
        let mut v: windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW = zeroed();
        v.dwOSVersionInfoSize = size_of_val(&v) as u32;
        RtlGetVersion(&mut v);
        format!("{}.{}.{}", v.dwMajorVersion, v.dwMinorVersion, v.dwBuildNumber)
    }
}

/// Lets the running copy come to the front on behalf of this one, which the user has just started.
pub fn allow_foreground() {
    unsafe { AllowSetForegroundWindow(u32::MAX) };
}
pub fn warn(text: &str) {
    unsafe { MessageBoxW(null_mut(), w16(text).as_ptr(), w16("CX350 RCP").as_ptr(), MB_ICONWARNING | MB_SETFOREGROUND) };
}
