package main

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"net"
	"net/http"
	"net/url"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
	"unsafe"

	"github.com/coder/websocket"
)

// Frame is one picture for the scopes: a JPEG, or planar 8-bit Y, Cb, Cr in the video range.
type Frame struct {
	W, H, SrcH int
	YUV        bool
	Data       []byte
	Info       string
	seq        int
}

const (
	feedIdle    = 6 * time.Second       // a feed nobody looks at is closed
	frameEvery  = 90 * time.Millisecond // at most eleven pictures a second
	findIdle    = 30 * time.Second
	triPictureW = 960
	triPictureH = 540
)

// triSources are the picture names of the TriCaster's web interface.
var triSources = func() map[string]bool {
	m := map[string]bool{"preview": true}
	for name, n := range map[string]int{"output": 8, "input": 32, "ddr": 4, "bfr": 15} {
		for i := 1; i <= n; i++ {
			m[name+strconv.Itoa(i)] = true
		}
	}
	return m
}()

// Scopes hands pictures from the network to the scope view.
type Scopes struct {
	mu       sync.Mutex
	feeds    map[string]*feed
	tri      TriConfig
	extra    string // addresses to ask for NDI sources beyond the local subnet
	lib      *ndiLib
	libErr   error
	opening  bool // the library or its finder is being opened, which must never hold up the rest
	find     unsafe.Pointer
	findUsed time.Time
	known    map[string]string // NDI sources: name to address
}

// feed is one running source.
type feed struct {
	mu     sync.Mutex
	frame  Frame
	err    error
	used   time.Time
	news   chan struct{} // closed and replaced on every change
	cancel context.CancelFunc
}

func newScopes() *Scopes { return &Scopes{feeds: map[string]*feed{}, known: map[string]string{}} }

// configure applies the TriCaster settings and restarts everything that depends on them.
func (s *Scopes) configure(cfg Config) {
	var hosts []string
	if cfg.Tri.Host != "" {
		hosts = append(hosts, cfg.Tri.Host)
	}
	for _, c := range cfg.Cams {
		if !slices.Contains(hosts, c.Host) {
			hosts = append(hosts, c.Host)
		}
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	for id, f := range s.feeds {
		f.cancel()
		delete(s.feeds, id)
	}
	s.tri, s.extra = cfg.Tri, strings.Join(hosts, ",")
	s.closeFinder()
}

func (s *Scopes) closeFinder() {
	if s.find != nil {
		go s.lib.findDestroy(s.find) // may take a while; nothing waits for it
		s.find = nil
	}
}

// NDIState is what the source list says about NDI.
type NDIState struct {
	Ready bool     `json:"ready"`
	Error string   `json:"error,omitempty"`
	Names []string `json:"names"`
}

// ndi lists the NDI sources seen so far. The library is looked for again when retry is set.
func (s *Scopes) ndi(retry bool) NDIState {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.findUsed = time.Now()
	if retry {
		s.libErr = nil
	}
	if s.libErr != nil {
		return NDIState{Error: s.libErr.Error(), Names: []string{}}
	}
	if s.find == nil {
		if !s.opening {
			s.opening = true
			go s.openNDI(s.lib, s.extra)
		}
		return NDIState{Error: "Đang mở NDI.", Names: []string{}}
	}
	s.known = s.lib.sources(s.find)
	names := []string{}
	for n := range s.known {
		names = append(names, n)
	}
	slices.Sort(names)
	return NDIState{Ready: true, Names: names}
}

func (s *Scopes) openNDI(lib *ndiLib, extra string) {
	var err error
	if lib == nil {
		lib, err = loadNDI()
	}
	var find unsafe.Pointer
	if err == nil {
		if find = lib.finder(extra); find == nil {
			err = errors.New("NDI không mở được chức năng tìm nguồn.")
		}
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.opening, s.libErr = false, err
	if err != nil {
		return
	}
	s.lib = lib
	if extra != s.extra { // The settings changed meanwhile; the next request opens a fresh finder.
		go lib.findDestroy(find)
		return
	}
	s.find = find
	go s.reapFinder()
}

func (s *Scopes) reapFinder() {
	for {
		time.Sleep(findIdle / 3)
		s.mu.Lock()
		if s.find == nil || time.Since(s.findUsed) > findIdle {
			s.closeFinder()
			s.mu.Unlock()
			return
		}
		s.mu.Unlock()
	}
}

// open returns the running feed of a source, starting it if needed.
func (s *Scopes) open(src string) (*feed, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if f := s.feeds[src]; f != nil {
		return f, nil
	}
	kind, name, _ := strings.Cut(src, ":")
	var run func(context.Context, *feed)
	switch kind {
	case "tri":
		if s.tri.Host == "" {
			return nil, errors.New("Chưa nhập địa chỉ TriCaster. Mở Thiết lập camera để nhập.")
		}
		if !triSources[name] {
			return nil, errors.New("TriCaster không có nguồn này.")
		}
		tri := s.tri
		run = func(ctx context.Context, f *feed) { runTri(ctx, f, tri, name) }
	case "ndi":
		address, ok := s.known[name]
		if s.lib == nil || !ok {
			return nil, errors.New("Không thấy nguồn NDI này trong mạng. Kiểm tra nguồn đang phát rồi bấm Tìm lại.")
		}
		lib := s.lib
		run = func(ctx context.Context, f *feed) { runNDI(ctx, f, lib, name, address) }
	default:
		return nil, errBad
	}
	ctx, cancel := context.WithCancel(context.Background())
	f := &feed{used: time.Now(), news: make(chan struct{}), cancel: cancel}
	s.feeds[src] = f
	go run(ctx, f)
	go func() {
		defer cancel()
		for ctx.Err() == nil {
			time.Sleep(time.Second)
			f.mu.Lock()
			idle := time.Since(f.used) > feedIdle
			f.mu.Unlock()
			if idle {
				break
			}
		}
		s.mu.Lock()
		defer s.mu.Unlock()
		if s.feeds[src] == f {
			delete(s.feeds, src)
		}
	}()
	return f, nil
}

func (f *feed) put(fr Frame, err error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if err == nil {
		fr.seq = f.frame.seq + 1
		f.frame = fr
	}
	f.err = err
	close(f.news)
	f.news = make(chan struct{})
}

// next waits for a picture newer than after.
func (f *feed) next(ctx context.Context, after int) (Frame, error) {
	timeout := time.After(1500 * time.Millisecond)
	for {
		f.mu.Lock()
		f.used = time.Now()
		fr, err, news := f.frame, f.err, f.news
		f.mu.Unlock()
		if err != nil {
			return Frame{}, err
		}
		if fr.seq > after || fr.seq > 0 && after > fr.seq {
			return fr, nil
		}
		select {
		case <-news:
		case <-timeout:
			return Frame{}, nil
		case <-ctx.Done():
			return Frame{}, nil
		}
	}
}

func pause(ctx context.Context, d time.Duration) {
	select {
	case <-ctx.Done():
	case <-time.After(d):
	}
}

func runNDI(ctx context.Context, f *feed, lib *ndiLib, name, address string) {
	recv := lib.receiver(name, address)
	if recv == nil {
		f.put(Frame{}, errors.New("NDI không mở được nguồn này."))
		return
	}
	defer lib.recvDestroy(recv)
	var last, seen time.Time
	started := time.Now()
	for ctx.Err() == nil {
		v := new(ndiVideo)
		switch kind := lib.recvCapture(recv, v, nil, nil, 500); kind {
		case ndiFrameVideo:
			seen = time.Now()
			if seen.Sub(last) >= frameEvery {
				last = seen
				f.put(v.sample())
			}
			lib.recvFree(recv, v)
		case ndiFrameError:
			f.put(Frame{}, errors.New("Mất kết nối tới nguồn NDI."))
			pause(ctx, time.Second)
		default:
			if since := time.Since(maxTime(seen, started)); since > 5*time.Second {
				f.put(Frame{}, errors.New("Nguồn NDI không gửi hình. Đang chờ."))
				started = time.Now()
			}
		}
		runtime.KeepAlive(v)
	}
}

func maxTime(a, b time.Time) time.Time {
	if a.After(b) {
		return a
	}
	return b
}

// runTri follows a TriCaster picture over the socket its own web panel uses, or as single images where that
// socket is not available.
func runTri(ctx context.Context, f *feed, cfg TriConfig, name string) {
	port := cmp.Or(cfg.port, 80)
	web := newCGI(cfg.Host, port, cfg.Username, cfg.Password)
	web.gap = 0
	for ctx.Err() == nil {
		opened := triSocket(ctx, f, web, net.JoinHostPort(cfg.Host, strconv.Itoa(port)), name)
		if opened {
			pause(ctx, time.Second)
			continue
		}
		for until := time.Now().Add(10 * time.Second); time.Now().Before(until) && ctx.Err() == nil; {
			b, err := web.get("/v1/image?name="+url.QueryEscape(name), "image")
			f.put(triFrame(b, err))
			pause(ctx, 300*time.Millisecond)
		}
	}
}

func triFrame(b []byte, err error) (Frame, error) {
	var gone unreachable
	switch {
	case errors.As(err, &gone) && strings.Contains(err.Error(), "đăng nhập"):
		return Frame{}, errors.New("TriCaster từ chối đăng nhập. Kiểm tra tài khoản LivePanel trong Thiết lập camera.")
	case errors.As(err, &gone):
		return Frame{}, errors.New("Không kết nối được TriCaster. Kiểm tra địa chỉ IP trong Thiết lập camera.")
	case err != nil:
		return Frame{}, errors.New("TriCaster không gửi hình của nguồn này.")
	case http.DetectContentType(b) != "image/jpeg" && http.DetectContentType(b) != "image/png":
		return Frame{}, errors.New("TriCaster gửi dữ liệu không phải hình.")
	}
	return Frame{Data: b, Info: "TriCaster"}, nil
}

func triSocket(ctx context.Context, f *feed, web *CGI, host, name string) bool {
	q := fmt.Sprintf("/v1/video_notifications?name=%s&xres=%d&yres=%d&q=95", url.QueryEscape(name), triPictureW, triPictureH)
	// A plain request first, to learn whether and how the TriCaster wants a login.
	if _, err := web.get("/v1/version", "version"); err != nil {
		var gone unreachable
		if errors.As(err, &gone) {
			f.put(triFrame(nil, err))
			return false
		}
	}
	dial, cancel := context.WithTimeout(ctx, 4*time.Second)
	defer cancel()
	ws, _, err := websocket.Dial(dial, "ws://"+host+q, &websocket.DialOptions{HTTPClient: &http.Client{Transport: &http.Transport{Proxy: nil}},
		HTTPHeader: web.header(q)})
	if err != nil {
		return false
	}
	defer ws.CloseNow()
	ws.SetReadLimit(16 << 20)
	var last time.Time
	for {
		kind, b, err := ws.Read(ctx)
		if err != nil {
			return true
		}
		if kind == websocket.MessageBinary && time.Since(last) >= frameEvery {
			last = time.Now()
			f.put(triFrame(b, nil))
		}
	}
}

// ---- web -----------------------------------------------------------

func (a *App) scopeRoutes(m *http.ServeMux) {
	m.HandleFunc("GET /api/scope/sources", func(w http.ResponseWriter, r *http.Request) {
		a.scopes.mu.Lock()
		tri := a.scopes.tri.Host != ""
		a.scopes.mu.Unlock()
		reply(w, map[string]any{"ndi": a.scopes.ndi(r.FormValue("retry") != ""), "tricaster": tri})
	})
	m.HandleFunc("GET /api/scope/frame", func(w http.ResponseWriter, r *http.Request) {
		src := r.FormValue("src")
		f, err := a.scopes.open(src)
		if err != nil {
			fail(w, 404, err.Error())
			return
		}
		after, _ := strconv.Atoi(r.FormValue("after"))
		fr, err := f.next(r.Context(), after)
		if err != nil {
			fail(w, 502, err.Error())
			return
		}
		if fr.seq == 0 {
			w.WriteHeader(204)
			return
		}
		h := w.Header()
		h.Set("X-Seq", strconv.Itoa(fr.seq))
		h.Set("X-Info", url.PathEscape(fr.Info))
		if fr.YUV {
			h.Set("Content-Type", "application/octet-stream")
			h.Set("X-Size", fmt.Sprintf("%d,%d,%d", fr.W, fr.H, fr.SrcH))
		} else {
			h.Set("Content-Type", http.DetectContentType(fr.Data))
		}
		w.Write(fr.Data)
	})
}
