package main

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"unsafe"

	"github.com/ebitengine/purego"
)

// The NDI library is not part of this app: it is loaded at run time from the NDI Tools or runtime that the
// user has installed. Struct layouts follow the 64-bit C headers of the NDI SDK.

type ndiSource struct{ name, url *byte }

type ndiFindCreate struct {
	local    bool
	groups   *byte
	extraIPs *byte
}

type ndiRecvCreate struct {
	source      ndiSource
	colorFormat int32
	bandwidth   int32
	fields      bool
	name        *byte
}

type ndiVideo struct {
	xres, yres   int32
	fourCC       uint32
	rateN, rateD int32
	aspect       float32
	format       int32
	timecode     int64
	data         unsafe.Pointer
	stride       int32
	metadata     unsafe.Pointer
	timestamp    int64
}

const (
	ndiUYVY           = 1   // colour format: UYVY, or BGRA when the source has alpha
	ndiHighest        = 100 // bandwidth: the full stream rather than the preview one
	ndiFrameVideo     = 1
	ndiFrameError     = 4
	fourUYVY, fourBGR = uint32('U') | 'Y'<<8 | 'V'<<16 | 'Y'<<24, uint32('B') | 'G'<<8 | 'R'<<16 // BGRA or BGRX
	fourUYVA          = uint32('U') | 'Y'<<8 | 'V'<<16 | 'A'<<24
)

type ndiLib struct {
	initialize  func() bool
	version     func() string
	findCreate  func(*ndiFindCreate) unsafe.Pointer
	findDestroy func(unsafe.Pointer)
	findSources func(unsafe.Pointer, *uint32) *ndiSource
	recvCreate  func(*ndiRecvCreate) unsafe.Pointer
	recvDestroy func(unsafe.Pointer)
	recvCapture func(recv unsafe.Pointer, video *ndiVideo, audio, metadata unsafe.Pointer, timeoutMs uint32) int32
	recvFree    func(unsafe.Pointer, *ndiVideo)
}

var errNoNDI = errors.New("Chưa có NDI trên máy tính chạy ứng dụng này. Cài NDI Tools miễn phí từ ndi.video/tools, rồi bấm Tìm lại.")

// ndiPaths lists where the library may be, the newest version first.
func ndiPaths() []string {
	name := map[string][]string{"windows": {"Processing.NDI.Lib.x64.dll"}, "darwin": {"libndi.dylib"}}[runtime.GOOS]
	if name == nil {
		name = []string{"libndi.so.6", "libndi.so.5", "libndi.so"}
	}
	var dirs []string
	for v := 9; v >= 4; v-- {
		if d := os.Getenv(fmt.Sprintf("NDI_RUNTIME_DIR_V%d", v)); d != "" {
			dirs = append(dirs, d)
		}
	}
	if exe, err := os.Executable(); err == nil {
		dirs = append(dirs, filepath.Dir(exe))
	}
	switch runtime.GOOS {
	case "windows":
		for _, d := range []string{"NDI 6 Tools", "NDI 6 Runtime", "NDI 5 Tools", "NDI 5 Runtime"} {
			for _, sub := range []string{"Runtime", "v6", "v5"} {
				dirs = append(dirs, filepath.Join(os.Getenv("ProgramFiles"), "NDI", d, sub))
			}
		}
	case "darwin":
		dirs = append(dirs, "/usr/local/lib", "/opt/homebrew/lib", "/Library/NDI SDK for Apple/lib/macOS")
		// NDI Tools for Mac keeps a copy inside each of its apps.
		found, _ := filepath.Glob("/Applications/NDI*.app/Contents/Frameworks/libndi*.dylib")
		more, _ := filepath.Glob("/Applications/NDI*/*.app/Contents/Frameworks/libndi*.dylib")
		for _, f := range append(found, more...) {
			dirs = append(dirs, filepath.Dir(f))
			name = append(name, filepath.Base(f))
		}
	default:
		dirs = append(dirs, "/usr/local/lib", "/usr/lib", "/usr/lib/x86_64-linux-gnu")
	}
	var out []string
	for _, d := range dirs {
		for _, n := range name {
			if f := filepath.Join(d, n); fileExists(f) {
				out = append(out, f)
			}
		}
	}
	return out
}

func fileExists(f string) bool {
	s, err := os.Stat(f)
	return err == nil && !s.IsDir()
}

func loadNDI() (lib *ndiLib, err error) {
	paths := ndiPaths()
	if len(paths) == 0 {
		return nil, errNoNDI
	}
	for _, path := range paths {
		if lib, err = openNDI(path); err == nil {
			return lib, nil
		}
	}
	return nil, fmt.Errorf("Không dùng được thư viện NDI đã cài: %v", err)
}

func openNDI(path string) (lib *ndiLib, err error) {
	h, err := openLibrary(path)
	if err != nil {
		return nil, err
	}
	defer func() { // purego panics when a function is missing, as it would be in a very old library.
		if r := recover(); r != nil {
			lib, err = nil, fmt.Errorf("%v", r)
		}
	}()
	lib = &ndiLib{}
	for name, f := range map[string]any{
		"NDIlib_initialize": &lib.initialize, "NDIlib_version": &lib.version,
		"NDIlib_find_create_v2": &lib.findCreate, "NDIlib_find_destroy": &lib.findDestroy,
		"NDIlib_find_get_current_sources": &lib.findSources,
		"NDIlib_recv_create_v3":           &lib.recvCreate, "NDIlib_recv_destroy": &lib.recvDestroy,
		"NDIlib_recv_capture_v2": &lib.recvCapture, "NDIlib_recv_free_video_v2": &lib.recvFree,
	} {
		purego.RegisterLibFunc(f, h, name)
	}
	if !lib.initialize() {
		return nil, errors.New("bộ xử lý của máy không được NDI hỗ trợ")
	}
	return lib, nil
}

func cstr(s string) *byte {
	if s == "" {
		return nil
	}
	b := append([]byte(strings.ReplaceAll(s, "\x00", "")), 0)
	return &b[0]
}

func gostr(p *byte) string {
	if p == nil {
		return ""
	}
	n := 0
	for *(*byte)(unsafe.Add(unsafe.Pointer(p), n)) != 0 {
		n++
	}
	return string(unsafe.Slice(p, n))
}

func (l *ndiLib) finder(extraIPs string) unsafe.Pointer {
	return l.findCreate(&ndiFindCreate{local: true, extraIPs: cstr(extraIPs)})
}

func (l *ndiLib) sources(find unsafe.Pointer) map[string]string {
	var n uint32
	out := map[string]string{}
	if p := l.findSources(find, &n); p != nil {
		for _, s := range unsafe.Slice(p, n) {
			out[gostr(s.name)] = gostr(s.url)
		}
	}
	return out
}

func (l *ndiLib) receiver(name, url string) unsafe.Pointer {
	return l.recvCreate(&ndiRecvCreate{source: ndiSource{cstr(name), cstr(url)}, colorFormat: ndiUYVY, bandwidth: ndiHighest,
		name: cstr("CX350 RCP scope")})
}

// sample reduces a frame to at most 480x270 by picking pixels, never averaging, so that levels stay true.
// The result is planar Y, Cb, Cr in the 8-bit video range.
func (v *ndiVideo) sample() (Frame, error) {
	w, h, stride := int(v.xres), int(v.yres), int(v.stride)
	four := v.fourCC
	rgb := four&0xFFFFFF == fourBGR
	size := 2
	if rgb {
		size = 4
	}
	if w < 2 || h < 2 || w > 16384 || h > 16384 || v.data == nil || stride < w*size {
		return Frame{}, errors.New("Khung hình NDI không hợp lệ.")
	}
	if !rgb && four != fourUYVY && four != fourUYVA {
		return Frame{}, fmt.Errorf("Chưa hỗ trợ định dạng màu %q của nguồn NDI này.", string([]byte{byte(four), byte(four >> 8), byte(four >> 16), byte(four >> 24)}))
	}
	step := max(1, (w+479)/480, (h+269)/270)
	ow, oh := w/step, h/step
	n := ow * oh
	out := make([]byte, 3*n)
	src := unsafe.Slice((*byte)(v.data), stride*h)
	// Rec. 709 above standard definition, Rec. 601 below; only for sources that arrive as RGB.
	kr, kb := 0.2126, 0.0722
	if h < 720 {
		kr, kb = 0.299, 0.114
	}
	i := 0
	for y := range oh {
		row := src[y*step*stride:]
		for x := range ow {
			px := x * step
			if rgb {
				b, g, r := float64(row[px*4])/255, float64(row[px*4+1])/255, float64(row[px*4+2])/255
				l := kr*r + (1-kr-kb)*g + kb*b
				out[i] = byte(16 + 219*l + 0.5)
				out[n+i] = byte(128 + 112*(b-l)/(1-kb) + 0.5)
				out[2*n+i] = byte(128 + 112*(r-l)/(1-kr) + 0.5)
			} else {
				p := px &^ 1 * 2
				out[i], out[n+i], out[2*n+i] = row[px*2+1], row[p], row[p+2]
			}
			i++
		}
	}
	rate := ""
	if v.rateD > 0 {
		rate = fmt.Sprintf(" %.4g", float64(v.rateN)/float64(v.rateD))
	}
	return Frame{W: ow, H: oh, YUV: true, Data: out, SrcH: h, Info: fmt.Sprintf("%d×%d%s, NDI", w, h, rate)}, nil
}
