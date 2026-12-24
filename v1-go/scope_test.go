package main

import (
	"fmt"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"strings"
	"testing"
	"time"
	"unsafe"

	"github.com/coder/websocket"
	"github.com/ebitengine/purego"
)

// ndiSend publishes a still picture as an NDI source, using the installed NDI library.
type ndiSender struct {
	send    unsafe.Pointer
	video   func(unsafe.Pointer, *ndiVideo)
	destroy func(unsafe.Pointer)
}

func startNDI(t testing.TB, name string, fourCC uint32, w, h, stride int, pixels []byte) {
	t.Helper()
	paths := ndiPaths()
	if len(paths) == 0 {
		t.Skip("no NDI library installed")
	}
	lib, err := openLibrary(paths[0])
	if err != nil {
		t.Fatal(err)
	}
	var create func(*struct {
		name, groups *byte
		clockV       bool
		clockA       bool
	}) unsafe.Pointer
	var s ndiSender
	purego.RegisterLibFunc(&create, lib, "NDIlib_send_create")
	purego.RegisterLibFunc(&s.video, lib, "NDIlib_send_send_video_v2")
	purego.RegisterLibFunc(&s.destroy, lib, "NDIlib_send_destroy")
	s.send = create(&struct {
		name, groups *byte
		clockV       bool
		clockA       bool
	}{name: cstr(name), clockV: true})
	if s.send == nil {
		t.Fatal("no sender")
	}
	stop, stopped := make(chan struct{}), make(chan struct{})
	go func() {
		defer close(stopped)
		for {
			select {
			case <-stop:
				return
			default:
				s.video(s.send, &ndiVideo{xres: int32(w), yres: int32(h), fourCC: fourCC, rateN: 60000, rateD: 1001, format: 1,
					timecode: 1<<63 - 1, data: unsafe.Pointer(&pixels[0]), stride: int32(stride)})
			}
		}
	}()
	t.Cleanup(func() { close(stop); <-stopped; s.destroy(s.send) })
}

func TestNDIPicture(t *testing.T) {
	// Left half: Y 180, Cb 90, Cr 200. Right half: 100 % white.
	const w, h = 1920, 1080
	pix := make([]byte, w*h*2)
	for y := range h {
		for x := 0; x < w; x += 2 {
			p := pix[(y*w+x)*2:]
			if x < w/2 {
				p[0], p[1], p[2], p[3] = 90, 180, 200, 180
			} else {
				p[0], p[1], p[2], p[3] = 128, 235, 128, 235
			}
		}
	}
	startNDI(t, "RCP TEST", fourUYVY, w, h, w*2, pix)
	s := newScopes()
	t.Cleanup(func() { s.configure(Config{}) })
	name := ""
	eventually(t, "source found", func() bool {
		st := s.ndi(false)
		if st.Error != "" && st.Error != "Đang mở NDI." {
			t.Fatal(st.Error)
		}
		for _, n := range st.Names {
			if strings.Contains(n, "RCP TEST") {
				name = n
			}
		}
		return name != ""
	})
	f, err := s.open("ndi:" + name)
	if err != nil {
		t.Fatal(err)
	}
	var fr Frame
	eventually(t, "picture", func() bool { fr, err = f.next(t.Context(), 0); return err == nil && fr.seq > 0 })
	if fr.W != 480 || fr.H != 270 || fr.SrcH != 1080 || !strings.HasPrefix(fr.Info, "1920×1080 59.94") {
		t.Fatal(fr.W, fr.H, fr.SrcH, fr.Info)
	}
	n := fr.W * fr.H
	for _, c := range []struct{ x, y, cb, cr int }{{100, 180, 90, 200}, {380, 235, 128, 128}} {
		i := 135*fr.W + c.x
		for k, want := range []int{c.y, c.cb, c.cr} {
			if got := int(fr.Data[k*n+i]); got < want-1 || got > want+1 {
				t.Errorf("x=%d plane %d: %d, want %d", c.x, k, got, want)
			}
		}
	}
	first, start := fr.seq, time.Now()
	for range 10 {
		fr, _ = f.next(t.Context(), fr.seq)
	}
	t.Logf("%s, %d pictures in %v", fr.Info, fr.seq-first, time.Since(start).Round(time.Millisecond))
}

func TestSampleRGB(t *testing.T) {
	// BGRA rows with padding: white, 75 % red in Rec. 709.
	pix := make([]byte, 20*1080)
	for y := range 1080 {
		copy(pix[y*20:], []byte{255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 191, 255, 0, 0, 191, 255})
	}
	v := ndiVideo{xres: 4, yres: 1080, fourCC: fourBGR | 'A'<<24, data: unsafe.Pointer(&pix[0]), stride: 20}
	f, err := v.sample()
	if err != nil {
		t.Fatal(err)
	}
	// sampling picks column 0 only, as the height asks for a step of 4
	if f.W != 1 || f.Data[0] != 235 || f.Data[f.H] != 128 {
		t.Fatal(f.W, f.H, f.Data[0], f.Data[f.H])
	}
	v = ndiVideo{xres: 2, yres: 720, fourCC: fourBGR | 'X'<<24, data: unsafe.Pointer(&pix[8]), stride: 20}
	pix[8*1] = 0
	v.yres = 2
	v.xres = 2
	if f, err = v.sample(); err != nil || f.W != 2 {
		t.Fatal(err)
	}
	if y, cr := int(f.Data[0]), int(f.Data[8]); y != 65 || cr < 210 || cr > 213 {
		t.Fatal("Rec. 601 red", y, cr)
	}
	if _, err := (&ndiVideo{xres: 4, yres: 4, fourCC: 0x36313250, data: unsafe.Pointer(&pix[0]), stride: 8}).sample(); err == nil {
		t.Fatal("unknown format accepted")
	}
}

type triMock struct {
	socket bool
	asked  chan string
}

func (m *triMock) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	if u, p, _ := r.BasicAuth(); u != "admin" || p != "tri-pass" {
		w.Header().Set("WWW-Authenticate", `Basic realm="TriCaster"`)
		w.WriteHeader(401)
		return
	}
	mock := &Mock{regs: map[string]string{"ORV": "266", "OGU": "08"}}
	switch r.URL.Path {
	case "/v1/version":
		fmt.Fprint(w, "<product_information/>")
	case "/v1/image":
		w.Write(mock.picture())
	case "/v1/video_notifications":
		if !m.socket {
			w.WriteHeader(404)
			return
		}
		select {
		case m.asked <- r.URL.RawQuery:
		default:
		}
		c, err := websocket.Accept(w, r, nil)
		if err != nil {
			return
		}
		defer c.CloseNow()
		for c.Write(r.Context(), websocket.MessageBinary, mock.picture()) == nil {
			time.Sleep(20 * time.Millisecond)
		}
	}
}

func TestTriCaster(t *testing.T) {
	for _, socket := range []bool{true, false} {
		t.Run(fmt.Sprint("socket=", socket), func(t *testing.T) {
			t.Parallel()
			m := &triMock{socket: socket, asked: make(chan string, 1)}
			srv := httptest.NewServer(m)
			t.Cleanup(srv.Close)
			s := newScopes()
			cfg := TriConfig{Host: "127.0.0.1", Username: "admin", Password: "tri-pass", port: srv.Listener.Addr().(*net.TCPAddr).Port}
			s.configure(Config{Tri: cfg})
			t.Cleanup(func() { s.configure(Config{}) })
			f, err := s.open("tri:output1")
			if err != nil {
				t.Fatal(err)
			}
			seq := 0
			eventually(t, "five pictures", func() bool {
				fr, err := f.next(t.Context(), seq)
				if err != nil {
					t.Fatal(err)
				}
				seq = fr.seq
				return seq >= 5 && http.DetectContentType(fr.Data) == "image/jpeg"
			})
			if socket {
				if q, _ := url.ParseQuery(<-m.asked); q.Get("name") != "output1" || q.Get("xres") != "960" || q.Get("q") != "95" {
					t.Fatal(q)
				}
			}
			if _, err := s.open("tri:../secret"); err == nil {
				t.Fatal("unknown name accepted")
			}
			cfg.Password = "no"
			s.configure(Config{Tri: cfg})
			f, _ = s.open("tri:output1")
			eventually(t, "login error", func() bool {
				_, err := f.next(t.Context(), 0)
				return err != nil && strings.Contains(err.Error(), "từ chối đăng nhập")
			})
		})
	}
}

func TestIdleFeedsClose(t *testing.T) {
	t.Parallel()
	srv := httptest.NewServer(&triMock{socket: true, asked: make(chan string, 1)})
	defer srv.Close()
	s := newScopes()
	s.configure(Config{Tri: TriConfig{Host: "127.0.0.1", Username: "admin", Password: "tri-pass", port: srv.Listener.Addr().(*net.TCPAddr).Port}})
	s.open("tri:output2")
	eventually(t, "closed", func() bool { s.mu.Lock(); defer s.mu.Unlock(); return len(s.feeds) == 0 })
}

func TestScopeWeb(t *testing.T) {
	t.Parallel()
	a := &App{quit: make(chan struct{}), scopes: newScopes()}
	srv := httptest.NewServer(a)
	t.Cleanup(func() { srv.Close(); a.shutdown() })
	for path, want := range map[string]string{
		"/api/scope/frame?src=tri:output1": "Chưa nhập địa chỉ TriCaster",
		"/api/scope/frame?src=ndi:nobody":  "Không thấy nguồn NDI",
		"/api/scope/sources":               `"tricaster":false`,
	} {
		r, err := http.Get(srv.URL + path)
		if err != nil {
			t.Fatal(err)
		}
		b, _ := io.ReadAll(r.Body)
		r.Body.Close()
		if !strings.Contains(string(b), want) {
			t.Error(path, string(b))
		}
	}
}

// TestNDIReceive takes a picture from a source already on the air, here or on the computer NDI_FROM.
func TestNDIReceive(t *testing.T) {
	want, from := os.Getenv("NDI_WANT"), os.Getenv("NDI_FROM")
	if want == "" {
		t.Skip("NDI_WANT not set")
	}
	s := newScopes()
	s.configure(Config{Tri: TriConfig{Host: from}})
	var name string
	eventually(t, "source found", func() bool {
		for _, n := range s.ndi(false).Names {
			if strings.Contains(n, want) {
				name = n
			}
		}
		return name != ""
	})
	f, err := s.open("ndi:" + name)
	if err != nil {
		t.Fatal(err)
	}
	var fr Frame
	eventually(t, "picture", func() bool { fr, err = f.next(t.Context(), 0); return err == nil && fr.seq > 0 })
	n := fr.W * fr.H
	i := 40*fr.W + 30 // the grey bar at 75 %
	t.Log(name, fr.Info, "grey bar:", fr.Data[i], fr.Data[n+i], fr.Data[2*n+i])
}
