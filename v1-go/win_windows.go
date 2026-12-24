package main

import (
	"errors"
	"fmt"
	"image"
	"runtime"
	"syscall"
	"time"
	"unsafe"
)

var (
	user32, gdi32, kernel32, dwmapi = syscall.NewLazyDLL("user32.dll"), syscall.NewLazyDLL("gdi32.dll"), syscall.NewLazyDLL("kernel32.dll"), syscall.NewLazyDLL("dwmapi.dll")
)

// call runs a Windows function. The directive keeps whatever the arguments point to alive and in place meanwhile.
//
//go:uintptrescapes
func call(dll *syscall.LazyDLL, name string, a ...uintptr) uintptr {
	p := dll.NewProc(name)
	if p.Find() != nil { // missing on an older Windows
		return 0
	}
	r, _, _ := p.Call(a...)
	return r
}

var texts = map[string]*uint16{} // kept for good, as Windows may hold on to them

func utf16(s string) uintptr {
	if texts[s] == nil {
		texts[s], _ = syscall.UTF16PtrFromString(s)
	}
	return uintptr(unsafe.Pointer(texts[s]))
}

type wndClass struct {
	size, style                        uint32
	proc                               uintptr
	clsExtra, wndExtra                 int32
	instance, icon, cursor, background uintptr
	menu, name                         uintptr
	iconSmall                          uintptr
}

type winMsg struct {
	hwnd    uintptr
	message uint32
	w, l    uintptr
	time    uint32
	x, y    int32
}

type winRect struct{ l, t, r, b int32 }

type paintStruct struct {
	hdc     uintptr
	erase   int32
	r       winRect
	restore int32
	update  int32
	rest    [32]byte
}

type bitmapHeader struct {
	size         uint32
	w, h         int32
	planes, bits uint16
	compression  uint32
	imageSize    uint32
	xppm, yppm   int32
	used, needed uint32
}

const (
	wmDestroy, wmSize, wmPaint, wmErase, wmTimer            = 0x2, 0x5, 0xF, 0x14, 0x113
	wmKeyDown, wmChar, wmMove, wmDown, wmUp, wmDbl, wmWheel = 0x100, 0x102, 0x200, 0x201, 0x202, 0x203, 0x20A
	wmCaptureLost, wmHWheel, wmDPI, wmShow, wmSetCursor     = 0x215, 0x20E, 0x2E0, 0x8001, 0x20
	wmAgain, wmQuitApp                                      = 0x8003, 0x8002
)

// gdiWindow is a plain Windows window showing the picture that Native draws. It uses nothing beyond GDI, so it
// needs neither a browser nor a graphics card.
type gdiWindow struct {
	n    *Native
	hwnd uintptr
	bgra []byte
	w, h int
	utf  uint16 // first half of a surrogate pair
	move bool   // the mouse has moved since the last picture

	draw    int  // the way of putting the picture on the screen; see blit
	checked bool // the picture has been seen on the screen
	failed  int
	memDC   uintptr
	bits    []byte // of the bitmap in memDC
	bitsW   int
	bitsH   int
	shown   chan struct{} // closed when the first picture is on the screen
	log     func(string)
}

var theWindow *gdiWindow // the window procedure has no other way to find it

func lo(v uintptr) int { return int(int16(v)) }
func hi(v uintptr) int { return int(int16(v >> 16)) }

// runNative opens the window and returns when it has been closed.
func runNative(n *Native, draw int, log func(string), broken func(), ready func(show func())) error {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	if call(user32, "SetProcessDpiAwarenessContext", ^uintptr(3)) == 0 { // per monitor, version 2
		call(user32, "SetProcessDPIAware")
	}
	inst := call(kernel32, "GetModuleHandleW", 0)
	w := &gdiWindow{n: n, draw: draw, log: log, shown: make(chan struct{})}
	log("Mở cửa sổ. Windows " + windowsVersion())
	theWindow = w
	icon := func(size uintptr) uintptr { return call(user32, "LoadImageW", inst, 1, 1, size, size, 0) }
	class := wndClass{style: 0x8, proc: syscall.NewCallback(wndProc), instance: inst, icon: icon(32), iconSmall: icon(16),
		cursor: call(user32, "LoadCursorW", 0, 32512), name: utf16("CX350RCP")}
	class.size = uint32(unsafe.Sizeof(class))
	if call(user32, "RegisterClassExW", uintptr(unsafe.Pointer(&class))) == 0 {
		return errors.New("Windows không đăng ký được cửa sổ")
	}
	const overlapped, useDefault = 0xCF0000, 0x80000000
	w.hwnd = call(user32, "CreateWindowExW", 0, class.name, utf16("CX350 RCP "+appVersion), overlapped, useDefault, useDefault, 1440, 900, 0, 0, inst, 0)
	if w.hwnd == 0 {
		return errors.New("Windows không tạo được cửa sổ")
	}
	if dpi := call(user32, "GetDpiForWindow", w.hwnd); dpi >= 96 {
		n.dpi = float32(dpi) / 96
	}
	dark := int32(1)
	call(dwmapi, "DwmSetWindowAttribute", w.hwnd, 20, uintptr(unsafe.Pointer(&dark)), 4)
	n.quit = func() { call(user32, "PostMessageW", w.hwnd, wmQuitApp, 0, 0) }
	n.copyTo = w.copy
	n.ui.paste = w.paste
	go w.watch(broken)
	call(user32, "SetTimer", w.hwnd, 1, 30, 0)
	call(user32, "ShowWindow", w.hwnd, 3) // maximised
	ready(func() { call(user32, "PostMessageW", w.hwnd, wmShow, 0, 0) })
	var m winMsg
	for {
		if r := int32(call(user32, "GetMessageW", uintptr(unsafe.Pointer(&m)), 0, 0, 0)); r <= 0 {
			return nil
		}
		call(user32, "TranslateMessage", uintptr(unsafe.Pointer(&m)))
		call(user32, "DispatchMessageW", uintptr(unsafe.Pointer(&m)))
	}
}

func wndProc(hwnd, msg, wp, lp uintptr) uintptr {
	w := theWindow
	if w.hwnd == 0 {
		w.hwnd = hwnd
	}
	u := &w.n.ui
	mouse := func() {
		u.mx, u.my = float32(lo(lp)), float32(hi(lp))
	}
	switch msg {
	case wmDestroy:
		call(user32, "PostQuitMessage", 0)
		return 0
	case wmQuitApp:
		call(user32, "DestroyWindow", hwnd)
		return 0
	case wmErase:
		if !w.checked {
			w.cover(wp)
		}
		return 1
	case wmSize:
		w.w, w.h = lo(lp), hi(lp)
		w.frame(true)
		return 0
	case wmDPI:
		w.n.mu.Lock()
		w.n.dpi, w.n.dirty = float32(lo(wp))/96, true
		w.n.mu.Unlock()
		r := (*winRect)(unsafe.Pointer(lp))
		call(user32, "SetWindowPos", hwnd, 0, uintptr(r.l), uintptr(r.t), uintptr(r.r-r.l), uintptr(r.b-r.t), 0x14)
		return 0
	case wmPaint:
		var ps paintStruct
		dc := call(user32, "BeginPaint", hwnd, uintptr(unsafe.Pointer(&ps)))
		w.blit(dc)
		call(user32, "EndPaint", hwnd, uintptr(unsafe.Pointer(&ps)))
		return 0
	case wmTimer:
		w.frame(w.move)
		return 0
	case wmMove: // drawn with the next timer tick, thirty times a second
		mouse()
		u.shift, w.move = wp&4 != 0, true
		return 0
	case wmDown, wmDbl:
		mouse()
		call(user32, "SetCapture", hwnd)
		u.down, u.pressed, u.dbl, u.shift = true, true, msg == wmDbl, wp&4 != 0
		w.frame(true)
		return 0
	case wmUp:
		mouse()
		u.down, u.released = false, true
		call(user32, "ReleaseCapture")
		w.frame(true)
		return 0
	case wmCaptureLost:
		if u.down { // another window took the mouse: let go without completing a click
			u.down, u.active = false, ""
			w.frame(true)
		}
		return 0
	case wmWheel, wmHWheel:
		u.wheel = float32(hi(wp)) / 120
		u.shift = wp&4 != 0
		if msg == wmHWheel {
			u.wheel, u.shift = -u.wheel, true
		}
		w.frame(true)
		return 0
	case wmKeyDown:
		u.shift = call(user32, "GetKeyState", 0x10)&0x8000 != 0
		u.keys = append(u.keys, int(wp))
		w.frame(true)
		return 0
	case wmChar:
		c := uint16(wp)
		if c >= 0xD800 && c < 0xDC00 {
			w.utf = c
			return 0
		}
		if r := rune(c); r != keyTab && r != keyEnter && r != keyEsc {
			u.chars = append(u.chars, r)
			w.frame(true)
		}
		return 0
	case wmAgain:
		call(user32, "InvalidateRect", hwnd, 0, 0)
		return 0
	case wmShow:
		if call(user32, "IsIconic", hwnd) != 0 {
			call(user32, "ShowWindow", hwnd, 9)
		}
		call(user32, "SetForegroundWindow", hwnd)
		return 0
	}
	return call(user32, "DefWindowProcW", hwnd, msg, wp, lp)
}

func (w *gdiWindow) frame(input bool) {
	if w.w < 1 || w.h < 1 { // minimised
		return
	}
	w.move = false
	if img := w.n.tick(w.w, w.h, input); img != nil {
		w.take(img)
		call(user32, "InvalidateRect", w.hwnd, 0, 0)
		call(user32, "UpdateWindow", w.hwnd)
	}
}

// take converts the picture to the byte order of Windows.
func (w *gdiWindow) take(img *image.RGBA) {
	if len(w.bgra) != len(img.Pix) {
		w.bgra = make([]byte, len(img.Pix))
	}
	src := unsafe.Slice((*uint32)(unsafe.Pointer(&img.Pix[0])), len(img.Pix)/4)
	dst := unsafe.Slice((*uint32)(unsafe.Pointer(&w.bgra[0])), len(w.bgra)/4)
	for i, v := range src {
		dst[i] = v&0xFF00FF00 | v>>16&0xFF | v&0xFF<<16
	}
}

// cover fills the window with plain Windows drawing until the first picture is there.
func (w *gdiWindow) cover(dc uintptr) {
	var r winRect
	call(user32, "GetClientRect", w.hwnd, uintptr(unsafe.Pointer(&r)))
	brush := call(gdi32, "CreateSolidBrush", 0x0E0D0C)
	call(user32, "FillRect", dc, uintptr(unsafe.Pointer(&r)), brush)
	call(gdi32, "DeleteObject", brush)
	call(gdi32, "SetBkMode", dc, 1)
	call(gdi32, "SetTextColor", dc, 0xE0E0E0)
	s, _ := syscall.UTF16FromString("CX350 RCP " + appVersion + ": đang mở...")
	call(gdi32, "TextOutW", dc, 24, 24, uintptr(unsafe.Pointer(&s[0])), uintptr(len(s)-1))
}

// watch steps in when nothing has appeared: it writes down what the program was doing and opens the page instead.
func (w *gdiWindow) watch(broken func()) {
	select {
	case <-w.shown:
	case <-time.After(8 * time.Second):
		b := make([]byte, 128<<10)
		w.log("Cửa sổ không vẽ được sau 8 giây.\n" + string(b[:runtime.Stack(b, true)]))
		broken()
	}
}

const drawWays = 3

// blit puts the picture on the screen. Until it has been seen there, the next way is tried after each failure.
func (w *gdiWindow) blit(dc uintptr) {
	if len(w.bgra) != w.w*w.h*4 || len(w.bgra) == 0 {
		w.cover(dc)
		return
	}
	ok := w.send(dc)
	if w.checked {
		return
	}
	if ok && w.onScreen(dc) {
		w.checked = true
		w.log(fmt.Sprintf("Đã vẽ lên màn hình, cách %d, %d×%d, tỉ lệ %g", w.draw, w.w, w.h, w.n.dpi))
		close(w.shown)
		return
	}
	w.failed++
	if w.failed <= 2*drawWays {
		w.log(fmt.Sprintf("Cách vẽ %d không lên hình (kết quả %v), %d×%d", w.draw, ok, w.w, w.h))
	}
	w.draw = (w.draw + 1) % drawWays
	call(user32, "PostMessageW", w.hwnd, wmAgain, 0, 0)
}

// onScreen compares a few points of the window with the picture.
func (w *gdiWindow) onScreen(dc uintptr) bool {
	same, seen := 0, 0
	for i := 1; i < 8; i++ {
		x, y := w.w*i/8, 24+(w.h-48)*i/8
		if y < 0 || y >= w.h {
			continue
		}
		c := uint32(call(gdi32, "GetPixel", dc, uintptr(x), uintptr(y)))
		if c == 0xFFFFFFFF { // covered by something else
			continue
		}
		seen++
		p := w.bgra[(y*w.w+x)*4:]
		near := func(a, b byte) bool { d := int(a) - int(b); return d > -12 && d < 12 }
		if near(p[2], byte(c)) && near(p[1], byte(c>>8)) && near(p[0], byte(c>>16)) {
			same++
		}
	}
	return seen == 0 || same*2 > seen
}

func (w *gdiWindow) send(dc uintptr) bool {
	h := bitmapHeader{w: int32(w.w), h: -int32(w.h), planes: 1, bits: 32}
	h.size = uint32(unsafe.Sizeof(h))
	W, H := uintptr(w.w), uintptr(w.h)
	const copyPixels = 0xCC0020
	switch w.draw {
	case 1: // through a bitmap of our own
		if w.memDC == 0 {
			w.memDC = call(gdi32, "CreateCompatibleDC", dc)
		}
		if w.bitsW != w.w || w.bitsH != w.h {
			var p unsafe.Pointer
			b := call(gdi32, "CreateDIBSection", dc, uintptr(unsafe.Pointer(&h)), 0, uintptr(unsafe.Pointer(&p)), 0, 0)
			if b == 0 || p == nil {
				return false
			}
			if old := call(gdi32, "SelectObject", w.memDC, b); w.bits != nil {
				call(gdi32, "DeleteObject", old)
			}
			w.bits, w.bitsW, w.bitsH = unsafe.Slice((*byte)(p), len(w.bgra)), w.w, w.h
		}
		call(gdi32, "GdiFlush")
		copy(w.bits, w.bgra)
		return call(gdi32, "BitBlt", dc, 0, 0, W, H, w.memDC, 0, 0, copyPixels) != 0
	case 2:
		return int32(call(gdi32, "StretchDIBits", dc, 0, 0, W, H, 0, 0, W, H, uintptr(unsafe.Pointer(&w.bgra[0])), uintptr(unsafe.Pointer(&h)), 0, copyPixels)) > 0
	}
	return call(gdi32, "SetDIBitsToDevice", dc, 0, 0, W, H, 0, 0, 0, H, uintptr(unsafe.Pointer(&w.bgra[0])), uintptr(unsafe.Pointer(&h)), 0) != 0
}

const unicodeText = 13

func (w *gdiWindow) copy(s string) {
	t, err := syscall.UTF16FromString(s)
	if err != nil || call(user32, "OpenClipboard", w.hwnd) == 0 {
		return
	}
	defer call(user32, "CloseClipboard")
	call(user32, "EmptyClipboard")
	mem := call(kernel32, "GlobalAlloc", 2, uintptr(len(t)*2))
	if p := call(kernel32, "GlobalLock", mem); p != 0 {
		call(kernel32, "RtlMoveMemory", p, uintptr(unsafe.Pointer(&t[0])), uintptr(len(t)*2))
		call(kernel32, "GlobalUnlock", mem)
		call(user32, "SetClipboardData", unicodeText, mem)
	}
}

func (w *gdiWindow) paste() string {
	if call(user32, "OpenClipboard", w.hwnd) == 0 {
		return ""
	}
	defer call(user32, "CloseClipboard")
	mem := call(user32, "GetClipboardData", unicodeText)
	p := call(kernel32, "GlobalLock", mem)
	if p == 0 {
		return ""
	}
	defer call(kernel32, "GlobalUnlock", mem)
	n := min(call(kernel32, "GlobalSize", mem)/2, 4096)
	t := make([]uint16, n+1)
	call(kernel32, "RtlMoveMemory", uintptr(unsafe.Pointer(&t[0])), p, n*2)
	return syscall.UTF16ToString(t)
}

func windowsVersion() string {
	var v struct {
		size, major, minor, build, platform uint32
		pack                                [128]uint16
	}
	v.size = uint32(unsafe.Sizeof(v))
	call(syscall.NewLazyDLL("ntdll.dll"), "RtlGetVersion", uintptr(unsafe.Pointer(&v)))
	return fmt.Sprintf("%d.%d.%d", v.major, v.minor, v.build)
}

// allowForeground lets the running copy come to the front on behalf of this one, which the user has just started.
func allowForeground() { call(user32, "AllowSetForegroundWindow", ^uintptr(0)) }

// warn shows a message box.
func warn(text string) {
	const warning, foreground = 0x30, 0x10000
	call(user32, "MessageBoxW", 0, utf16(text), utf16("CX350 RCP"), warning|foreground)
}
