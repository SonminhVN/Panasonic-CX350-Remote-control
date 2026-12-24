package main

import (
	"embed"
	"encoding/json"
	"errors"
	"fmt"
	"mime"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"time"
)

//go:embed static/index.html
var static embed.FS

const appName, appVersion = "cx350-rcp", "1.7"

// App owns the cameras and the web page.
type App struct {
	mu    sync.RWMutex
	cfg   Config
	path  string // empty: do not save
	port  int
	cams  []*Camera
	mocks []*Mock
	lan   []net.Listener
	quit  chan struct{}

	scopes *Scopes
	book   *presetBook
	copier copier

	show    func() // brings the window to the front
	sawPage func() // told when this computer fetches the page
}

func (a *App) open(cfg Config, trial bool) {
	if a.book == nil {
		a.book = newPresetBook("")
	}
	a.copier.cancel()
	var wg sync.WaitGroup
	for _, c := range a.cams {
		wg.Go(c.close)
	}
	wg.Wait()
	a.cams = nil
	for _, c := range cfg.Cams {
		a.cams = append(a.cams, newCamera(c, cfg.Username, cfg.Password, a.book, trial))
	}
}

func (a *App) dropMocks() {
	for _, m := range a.mocks {
		m.close()
	}
	a.mocks = nil
}

// apply starts using a configuration; the caller holds the lock.
func (a *App) apply(cfg Config) {
	a.open(cfg, false)
	a.dropMocks()
	a.cfg = cfg
	a.scopes.configure(cfg)
	for _, l := range a.lan {
		l.Close()
	}
	a.lan = nil
	if !cfg.LAN {
		return
	}
	addrs, _ := net.InterfaceAddrs()
	for _, addr := range addrs {
		n, ok := addr.(*net.IPNet)
		if !ok || n.IP.To4() == nil || !n.IP.IsPrivate() {
			continue
		}
		if l, err := net.Listen("tcp", net.JoinHostPort(n.IP.String(), strconv.Itoa(a.port))); err == nil {
			a.lan = append(a.lan, l)
			go a.serve(l)
		}
	}
}

func (a *App) demo(n int) error {
	cfg := Config{Username: mockUser, Password: mockPass}
	var mocks []*Mock
	for i := range n {
		m, err := newMock()
		if err != nil {
			for _, m := range mocks {
				m.close()
			}
			return fmt.Errorf("Không chạy thử được: %w", err)
		}
		mocks = append(mocks, m)
		cfg.Cams = append(cfg.Cams, m.config(fmt.Sprintf("CAM %d", i+1)))
	}
	a.open(cfg, true)
	a.dropMocks()
	a.mocks = mocks
	return nil
}

func (a *App) shutdown() {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.open(Config{}, false)
	a.scopes.configure(Config{})
	a.dropMocks()
}

func (a *App) serve(l net.Listener) error {
	s := &http.Server{Handler: a, ReadHeaderTimeout: 10 * time.Second, IdleTimeout: time.Minute}
	return s.Serve(l)
}

func local(r *http.Request) bool {
	host, _, _ := net.SplitHostPort(r.RemoteAddr)
	ip := net.ParseIP(host)
	return ip != nil && ip.IsLoopback()
}

// allowedHost accepts IP addresses and localhost only, which defeats DNS rebinding.
func allowedHost(h string) bool {
	if host, _, err := net.SplitHostPort(h); err == nil {
		h = host
	}
	return h == "localhost" || net.ParseIP(strings.Trim(h, "[]")) != nil
}

func (a *App) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Cache-Control", "no-store")
	w.Header().Set("X-Frame-Options", "DENY")
	w.Header().Set("X-Content-Type-Options", "nosniff")
	if !allowedHost(r.Host) {
		fail(w, 403, "Mở trang bằng địa chỉ IP hoặc localhost.")
		return
	}
	if r.Method == "POST" {
		// A JSON content type cannot be sent by another site without a CORS preflight.
		kind, _, _ := mime.ParseMediaType(r.Header.Get("Content-Type"))
		origin, err := url.Parse(r.Header.Get("Origin"))
		if kind != "application/json" || err != nil || origin.String() != "" && origin.Host != r.Host {
			fail(w, 403, "Yêu cầu bị từ chối vì đến từ trang khác.")
			return
		}
		r.Body = http.MaxBytesReader(w, r.Body, 64<<10)
	}
	a.mux().ServeHTTP(w, r)
}

func (a *App) mux() *http.ServeMux {
	m := http.NewServeMux()
	m.HandleFunc("GET /{$}", func(w http.ResponseWriter, r *http.Request) {
		if a.sawPage != nil && local(r) {
			a.sawPage()
		}
		b, _ := static.ReadFile("static/index.html")
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.Write(b)
	})
	m.HandleFunc("GET /api/hello", func(w http.ResponseWriter, r *http.Request) {
		reply(w, map[string]string{"app": appName, "version": appVersion})
	})
	m.HandleFunc("GET /api/spec", func(w http.ResponseWriter, r *http.Request) {
		reply(w, map[string]any{"groups": groups, "params": params, "max_cams": maxCameras, "copy_groups": copyGroups, "total": len(allIDs)})
	})
	m.HandleFunc("GET /api/state", a.state)
	a.scopeRoutes(m)
	m.HandleFunc("GET /api/config", localOnly(func(w http.ResponseWriter, r *http.Request) {
		a.mu.RLock()
		defer a.mu.RUnlock()
		reply(w, a.cfg.public())
	}))
	m.HandleFunc("POST /api/config", localOnly(a.configure))
	m.HandleFunc("POST /api/discover", localOnly(func(w http.ResponseWriter, r *http.Request) { reply(w, a.discover(r.Context())) }))
	m.HandleFunc("POST /api/demo", localOnly(func(w http.ResponseWriter, r *http.Request) {
		var in struct{ Count int }
		if !decode(w, r, &in) {
			return
		}
		if in.Count < 1 || in.Count > maxCameras {
			fail(w, 400, fmt.Sprintf("Số camera phải từ 1 đến %d.", maxCameras))
			return
		}
		if err := a.tryOut(in.Count); err != nil {
			fail(w, 500, err.Error())
			return
		}
		reply(w, true)
	}))
	m.HandleFunc("POST /api/demo/end", localOnly(func(w http.ResponseWriter, r *http.Request) {
		a.tryOut(0)
		reply(w, true)
	}))
	m.HandleFunc("POST /api/show", localOnly(func(w http.ResponseWriter, r *http.Request) {
		if a.show != nil {
			go a.show()
		}
		reply(w, true)
	}))
	m.HandleFunc("POST /api/quit", localOnly(func(w http.ResponseWriter, r *http.Request) {
		reply(w, true)
		go func() { time.Sleep(200 * time.Millisecond); close(a.quit) }()
	}))
	m.HandleFunc("POST /api/cam/{i}/set", a.control(func(c *Camera, r *http.Request) error {
		var in struct {
			ID   string
			V    int
			Mode string
		}
		if err := json.NewDecoder(r.Body).Decode(&in); err != nil {
			return errBad
		}
		switch in.ID {
		case "shutter_mode":
			if in.Mode == "" {
				return errBad
			}
			return c.shutter(in.Mode, 0)
		case "shutter_step":
			return c.shutter("", in.V)
		}
		return c.set(in.ID, in.V)
	}))
	m.HandleFunc("POST /api/copy", func(w http.ResponseWriter, r *http.Request) {
		var in struct {
			From   int
			To     []int
			Groups []string
		}
		if !decode(w, r, &in) {
			return
		}
		if err := a.copySettings(in.From, in.To, in.Groups); err != nil {
			fail(w, 400, err.Error())
			return
		}
		reply(w, a.copier.state())
	})
	m.HandleFunc("POST /api/copy/stop", func(w http.ResponseWriter, r *http.Request) {
		a.copier.cancel()
		reply(w, true)
	})
	m.HandleFunc("POST /api/cam/{i}/stream", a.control(func(c *Camera, r *http.Request) error {
		var in StreamSetup
		if err := json.NewDecoder(r.Body).Decode(&in); err != nil {
			return errBad
		}
		return c.cgi.setStream(in)
	}))
	m.HandleFunc("GET /api/cam/{i}/report", func(w http.ResponseWriter, r *http.Request) {
		if c := a.camera(r); c != nil {
			reply(w, c.report())
			return
		}
		fail(w, 404, "Không có camera này.")
	})
	m.HandleFunc("POST /api/cam/{i}/check", a.control(func(c *Camera, r *http.Request) error {
		return c.checkAgain()
	}))
	m.HandleFunc("GET /api/cam/{i}/preview", func(w http.ResponseWriter, r *http.Request) {
		c := a.camera(r)
		if c == nil {
			fail(w, 404, "Không có camera này.")
			return
		}
		b, err := c.preview()
		if err != nil {
			fail(w, 502, err.Error())
			return
		}
		w.Header().Set("Content-Type", "image/jpeg")
		w.Write(b)
	})
	return m
}

var errBad = errors.New("Yêu cầu không hợp lệ.")

// localOnly keeps addresses, passwords and quitting on the computer that runs the app.
func localOnly(h http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		if !local(r) {
			fail(w, 403, "Chỉ thiết lập được trên máy đang chạy ứng dụng.")
			return
		}
		h(w, r)
	}
}

func (a *App) camera(r *http.Request) *Camera {
	i, err := strconv.Atoi(r.PathValue("i"))
	a.mu.RLock()
	defer a.mu.RUnlock()
	if err != nil || i < 0 || i >= len(a.cams) {
		return nil
	}
	return a.cams[i]
}

func (a *App) control(f func(*Camera, *http.Request) error) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		c := a.camera(r)
		if c == nil {
			fail(w, 404, "Không có camera này.")
			return
		}
		if err := f(c, r); err != nil {
			fail(w, 502, err.Error())
			return
		}
		reply(w, c.snapshot(nil))
	}
}

// state answers with every camera. ?w=2:gamma,knee also asks to keep those settings of camera 2 fresh.
func (a *App) state(w http.ResponseWriter, r *http.Request) {
	want := map[int][]string{}
	for _, w := range r.URL.Query()["w"] {
		cam, list, _ := strings.Cut(w, ":")
		i, err := strconv.Atoi(cam)
		if err != nil {
			continue
		}
		for _, id := range strings.Split(list, ",") {
			if (paramByID[id] != nil || special[id]) && len(want[i]) < 64 {
				want[i] = append(want[i], id)
			}
		}
	}
	a.mu.RLock()
	defer a.mu.RUnlock()
	out := []CamState{}
	for i, c := range a.cams {
		out = append(out, c.snapshot(want[i]))
	}
	urls := []string{}
	for _, l := range a.lan {
		urls = append(urls, "http://"+l.Addr().String())
	}
	reply(w, map[string]any{"cams": out, "demo": len(a.mocks) > 0, "copy": a.copier.state(), "local": local(r), "lan": urls})
}

func (a *App) configure(w http.ResponseWriter, r *http.Request) {
	var cfg Config
	if !decode(w, r, &cfg) {
		return
	}
	if err := a.setup(cfg); err != nil {
		fail(w, 400, err.Error())
		return
	}
	reply(w, true)
}

// setup checks, saves and starts using a configuration.
func (a *App) setup(cfg Config) error {
	a.mu.Lock()
	defer a.mu.Unlock()
	if err := cfg.accept(a.cfg); err != nil {
		return err
	}
	if a.path != "" {
		if err := saveConfig(a.path, cfg); err != nil {
			return errors.New("Không ghi được tệp thiết lập: " + err.Error())
		}
	}
	a.apply(cfg)
	return nil
}

// tryOut switches to trial cameras, or back to the real ones for zero.
func (a *App) tryOut(n int) error {
	a.mu.Lock()
	defer a.mu.Unlock()
	if n > 0 {
		return a.demo(n)
	}
	a.open(a.cfg, false)
	a.dropMocks()
	return nil
}

func decode(w http.ResponseWriter, r *http.Request, v any) bool {
	if err := json.NewDecoder(r.Body).Decode(v); err != nil {
		fail(w, 400, errBad.Error())
		return false
	}
	return true
}

func reply(w http.ResponseWriter, v any) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	json.NewEncoder(w).Encode(v)
}

func fail(w http.ResponseWriter, status int, text string) {
	w.Header().Set("Content-Type", "application/json; charset=utf-8")
	w.WriteHeader(status)
	json.NewEncoder(w).Encode(map[string]string{"error": text})
}
