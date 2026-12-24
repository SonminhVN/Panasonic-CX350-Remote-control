package main

import (
	"bytes"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"testing"
	"time"
)

func eventually(t *testing.T, what string, f func() bool) {
	t.Helper()
	for until := time.Now().Add(45 * time.Second); time.Now().Before(until); time.Sleep(30 * time.Millisecond) {
		if f() {
			return
		}
	}
	t.Fatal("never happened: ", what)
}

func testMock(t *testing.T) *Mock {
	t.Helper()
	m, err := newMock()
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(m.close)
	return m
}

func setup(t *testing.T) (*Mock, *CGI) {
	t.Parallel()
	m := testMock(t)
	return m, newCGI("127.0.0.1", m.config("").HTTPPort, mockUser, mockPass)
}

func must(t *testing.T, c *CGI, id string, v int) values {
	t.Helper()
	got, err := c.write(id, v)
	if err != nil {
		t.Fatalf("%s=%d: %v", id, v, err)
	}
	return got
}

func TestGain(t *testing.T) {
	m, c := setup(t)
	for db, code := range map[int]string{-6: "02", 0: "08", 18: "1A", 42: "32"} {
		if got := must(t, c, "gain", db); got["gain"] != db || !m.saw("OGU:"+code) {
			t.Fatal(db, got)
		}
	}
	must(t, c, "gain", 12)
	if must(t, c, "agc", 1)["agc"] != 1 {
		t.Fatal("AGC did not start")
	}
	if got := must(t, c, "gain_step", 1); got["agc"] != 0 || got["gain"] != 12 {
		t.Fatal("first step must only leave AGC", got)
	}
	must(t, c, "agc", 1)
	if got := must(t, c, "gain", 6); got["gain"] != 6 {
		t.Fatal(got)
	}
	if _, err := c.write("gain", 43); err == nil {
		t.Fatal("43 dB accepted")
	}
}

func TestNDIsReadOnly(t *testing.T) {
	m, c := setup(t)
	if got, err := c.read("nd"); err != nil || got["nd"] != 0 {
		t.Fatal(got, err)
	}
	if _, err := c.write("nd", 1); err == nil || m.saw("OFT:1") {
		t.Fatal("ND must never be sent")
	}
}

func TestKelvinReply(t *testing.T) {
	for body, want := range map[string]int{
		"OSI:20:014640":  5220, // as a real AG-CX350 sends it
		"OSI:20:01464:0": 5220, // as the specification has it
		"OSI:20:015E01":  0,    // ATW
	} {
		if k, err := kelvinReply("QSI:20", body); err != nil || k != want {
			t.Error(body, k, err)
		}
	}
	for _, body := range []string{"", "OSI:20:", "OSI:20:0146", "OSI:20:0146G0", "OSI:20:014647", "OSJ:4A:014640", "ER3:QSI:20"} {
		if k, err := kelvinReply("QSI:20", body); err == nil {
			t.Error(body, "read as", k)
		}
	}
}

func TestSpecialCommands(t *testing.T) {
	m, c := setup(t)
	must(t, c, "kelvin_step", -10)
	must(t, c, "awb_kelvin_step", 3)
	must(t, c, "awb", 0)
	must(t, c, "abb", 0)
	must(t, c, "push_af", 0)
	must(t, c, "zoom", 60)
	must(t, c, "focus", 7)
	must(t, c, "focus_pos", 0xF93)
	for _, cmd := range []string{"OSI:1F:A", "OSJ:48:3", "OWS", "OAS", "OSE:69:1", "#Z60", "#F07", "#AXFF93"} {
		if !m.saw(cmd) {
			t.Error("not sent:", cmd)
		}
	}
	must(t, c, "record", 1)
	if got, err := c.read("rec"); err != nil || got["rec"] != 1 {
		t.Error(got, err)
	}
	if err := c.setStream(StreamSetup{Kind: "rtmp", URL: "rtmp://a/b?c=1&d", Key: "k y"}); err != nil {
		t.Error(err)
	}
	if !m.saw("set_rtmp_param?key=k%20y&type=1&url=rtmp%3A%2F%2Fa%2Fb%3Fc%3D1%26d") {
		t.Error(m.log)
	}
	if _, err := c.snapshot(); err != nil {
		t.Error(err)
	}
	must(t, c, "iris_auto", 1)
	if _, err := c.write("iris", 5); err == nil {
		t.Error("the camera's ER3 was not reported")
	}
}

// Every setting survives a round trip at both ends of its range.
func TestEveryParam(t *testing.T) {
	for _, group := range groups {
		t.Run(group.ID, func(t *testing.T) {
			_, c := setup(t)
			for _, p := range params {
				if p.Group != group.ID || p.Read {
					continue
				}
				for _, v := range []int{p.Min, p.Max} {
					if p.ID == "iris" {
						must(t, c, "iris_auto", 0)
					}
					must(t, c, p.ID, v)
					if got, err := c.read(p.ID); err != nil || got[p.ID] != v {
						t.Errorf("%s: set %X, read %v %v", p.ID, v, got, err)
					}
				}
				if _, err := c.write(p.ID, p.Max+1); err == nil {
					t.Errorf("%s accepts a value above its range", p.ID)
				}
			}
		})
	}
}

// Compare the table with the text of Panasonic's document: CX350_DOC is the output of pdftotext -layout.
func TestTableAgainstDocument(t *testing.T) {
	b, err := os.ReadFile(os.Getenv("CX350_DOC"))
	if err != nil {
		t.Skip("CX350_DOC not set")
	}
	doc := string(b)
	used := map[string]bool{}
	for _, p := range params {
		used[p.set] = true
		at := regexp.MustCompile(`Control\s+` + regexp.QuoteMeta(p.set) + `:\s?\[Data\]`).FindStringIndex(doc)
		if at == nil {
			t.Errorf("%s: %s is not in the document", p.ID, p.set)
			continue
		}
		section := doc[at[0]:]
		if i := strings.Index(section, "Req"); i > 0 {
			section = section[:i]
		}
		// The document gives no query for Detail Gain(-); QSA:39 follows the pattern of every other one.
		if p.query != "QSA:39" && !regexp.MustCompile(regexp.QuoteMeta(p.query)+`\s`).MatchString(doc) && !strings.Contains(doc, p.query+":[Data]") {
			t.Errorf("%s: query %s is not in the document", p.ID, p.query)
		}
		if p.width > 1 {
			for _, v := range []int{p.Min, p.Max} {
				cmd, _ := p.encode(v)
				_, data, _ := cutLast(cmd, ":")
				if !strings.Contains(section, data+"h") {
					t.Errorf("%s: limit %sh is not in its table", p.ID, data)
				}
			}
		}
	}
	for _, special := range strings.Fields("OGU OSI:1E OSI:1F OSJ:48 OSJ:49 OSE:69 ORI OBI") {
		used[special] = true // Written by hand in cgi.go; ORI and OBI repeat OSG:39 and OSG:3A.
	}
	for _, f := range regexp.MustCompile(`Control\s+([A-Z][A-Z]{2}(?::[0-9A-F]{2})?):\s?\[Data\]`).FindAllStringSubmatch(doc, -1) {
		if !used[f[1]] {
			t.Errorf("the document has %s, the table does not", f[1])
		}
	}
}

func TestWrongPassword(t *testing.T) {
	_, c := setup(t)
	c.pass = "no"
	if _, err := c.read("gain"); err == nil || !strings.Contains(err.Error(), "đăng nhập") {
		t.Fatal(err)
	}
}

func TestLearn(t *testing.T) {
	for in, want := range map[string]string{
		`Basic realm="z"`: "basic", `Digest realm="a b", nonce="y"`: "a b", `Digest realm="x", nonce="y", Basic realm="z"`: "x",
	} {
		c := newCGI("h", 80, "u", "p")
		c.learn(http.Header{"Www-Authenticate": {in}})
		if got := c.digest["realm"]; got != want && !(want == "basic" && c.basic) {
			t.Error(in, got)
		}
	}
}

func TestShutter(t *testing.T) {
	m, _ := setup(t)
	cfg := m.config("")
	p := newP2("127.0.0.1", cfg.P2Port, mockUser, mockPass)
	t.Cleanup(p.close)
	eventually(t, "status", func() bool { return p.get().Shutter == "1/60" && p.get().FNumber == "F2.8" })
	if err := p.step(1); err != nil {
		t.Fatal(err)
	}
	eventually(t, "step", func() bool { return p.get().Shutter == "1/100" })
	if err := p.setMode("SyncScan"); err != nil || p.get().Mode != "SyncScan" {
		t.Fatal(err, p.get())
	}
	p.step(-1)
	if !m.saw("$ShtSync:-1") {
		t.Fatal("Sync mode must step with $ShtSync")
	}
	if p.setMode("</CamCtl>") == nil {
		t.Fatal("bad mode accepted")
	}
	bad := newP2("127.0.0.1", cfg.P2Port, mockUser, "no")
	t.Cleanup(bad.close)
	eventually(t, "login error", func() bool { return strings.Contains(bad.get().Error, "đăng nhập") })
}

func TestZoomStopsByItself(t *testing.T) {
	m, _ := setup(t)
	c := newCamera(m.config(""), mockUser, mockPass, newPresetBook(""), true)
	t.Cleanup(c.close)
	c.set("zoom", 70)
	eventually(t, "stop", func() bool { return m.saw("#Z50") })
}

func has(list []string, id string) bool { return slices.Contains(list, id) }

func TestCompatibilityCheck(t *testing.T) {
	m, _ := setup(t)
	for _, cmd := range []string{"QSG:39", "QSD:80", "view.cgi", "OIS:", "OWS", "SLOW"} {
		m.missing[cmd] = true
	}
	c := newCamera(m.config(""), mockUser, mockPass, newPresetBook(""), true)
	t.Cleanup(c.close)
	eventually(t, "check", func() bool {
		s := c.snapshot(nil)
		return s.Online && s.Left == 0 && len(c.report().Items) == len(allIDs)
	})
	s := c.snapshot(nil)
	if !has(s.No, "r_gain") || !has(s.No, "cc_b_mg_sat") || !has(s.No, "preview") || len(s.No) != 4 {
		t.Fatal("missing functions:", s.No)
	}
	if r := c.report(); r.Model != "AG-CX350" || !strings.HasPrefix(r.Version, "7.20") || len(r.Items) != r.Total {
		t.Fatal(r.Model, r.Version, len(r.Items), r.Total)
	}
	if s.V["ois"] != 0 || c.set("ois", 1) == nil || !has(c.snapshot(nil).RO, "ois") {
		t.Fatal("a setting that reads but cannot be set must become read-only")
	}
	if c.set("awb", 0) == nil || !has(c.snapshot(nil).No, "awb") {
		t.Fatal("a refused action must be left out")
	}
	eventually(t, "P2", func() bool { return c.p2.get().Link == "ok" })
	if c.shutter("SLOW", 0) == nil || !has(c.p2.get().NoModes, "SLOW") || c.shutter("AUTO", 0) != nil {
		t.Fatal("shutter modes", c.p2.get())
	}

	// Remote control switched off on the camera: a fault, not a camera without functions.
	m.mu.Lock()
	m.all404 = true
	m.mu.Unlock()
	eventually(t, "fault", func() bool { s := c.snapshot(nil); return !s.Online && strings.Contains(s.Error, "ENABLE(HOLD)") })
	if s := c.snapshot(nil); has(s.No, "gain") || has(s.No, "iris") {
		t.Fatal("functions dropped although remote control was merely off", s.No)
	}
	m.mu.Lock()
	m.all404 = false
	m.mu.Unlock()
	eventually(t, "recovery", func() bool { return c.snapshot(nil).Online })
}

func TestNDI(t *testing.T) {
	m, _ := setup(t)
	cfg := m.config("")
	cfg.NDI = true
	c := newCamera(cfg, mockUser, mockPass, newPresetBook(""), true)
	t.Cleanup(c.close)
	eventually(t, "online", func() bool { return c.snapshot(nil).Online })
	if s := c.snapshot(nil); s.P2.Link != "off" || c.shutter("", 1) == nil || c.set("gain", 6) != nil {
		t.Fatal(s)
	}
}

func TestWeb(t *testing.T) {
	t.Parallel()
	a := &App{path: filepath.Join(t.TempDir(), "x", "config.json"), quit: make(chan struct{}), scopes: newScopes()}
	s := httptest.NewServer(a)
	t.Cleanup(func() { s.Close(); a.shutdown() })
	call := func(method, path, body string, h ...string) (int, string) {
		r, _ := http.NewRequest(method, s.URL+path, bytes.NewBufferString(body))
		r.Header.Set("Content-Type", "application/json")
		for i := 0; i+1 < len(h); i += 2 {
			if h[i] == "Host" {
				r.Host = h[i+1]
			}
			r.Header.Set(h[i], h[i+1])
		}
		w, err := http.DefaultClient.Do(r)
		if err != nil {
			t.Fatal(err)
		}
		defer w.Body.Close()
		b, _ := io.ReadAll(w.Body)
		return w.StatusCode, string(b)
	}
	if code, body := call("POST", "/api/demo", `{"count":3}`); code != 200 {
		t.Fatal(body)
	}
	var st struct{ Cams []CamState }
	eventually(t, "three cameras", func() bool {
		_, b := call("GET", "/api/state", "")
		json.Unmarshal([]byte(b), &st)
		return len(st.Cams) == 3 && st.Cams[0].Online && st.Cams[1].Online && st.Cams[2].Online
	})
	if code, body := call("POST", "/api/cam/1/set", `{"id":"m_ped","v":2068}`); code != 200 || !strings.Contains(body, `"m_ped":2068`) {
		t.Fatal(code, body)
	}
	if a.mocks[0].saw("OSJ:0F:814") || !a.mocks[1].saw("OSJ:0F:814") {
		t.Fatal("command reached the wrong camera")
	}
	for _, c := range [][]string{{"/api/cam/9/set", `{}`}, {"/api/cam/0/set", `{"id":"nope"}`}, {"/api/cam/0/set", `x`}} {
		if code, _ := call("POST", c[0], c[1]); code < 400 {
			t.Error("accepted", c)
		}
	}
	if code, _ := call("POST", "/api/quit", `{}`, "Origin", "http://evil.example"); code != 403 {
		t.Error("foreign origin accepted")
	}
	if code, _ := call("POST", "/api/quit", `{}`, "Content-Type", "text/plain"); code != 403 {
		t.Error("simple request accepted")
	}
	if code, _ := call("GET", "/api/state", "", "Host", "evil.example"); code != 403 {
		t.Error("foreign host accepted")
	}

	save := `{"username":"u","password":"secret1","cams":[{"host":"127.0.0.1","http_port":9,"p2_port":9},{"host":"127.0.0.2","http_port":9,"p2_port":9,"username":"x","password":"secret2"}]}`
	if code, body := call("POST", "/api/config", save); code != 200 {
		t.Fatal(body)
	}
	if _, body := call("GET", "/api/config", ""); strings.Contains(body, "secret") || !strings.Contains(body, "CAM 1") {
		t.Error(body)
	}
	if code, _ := call("POST", "/api/config", strings.NewReplacer("secret1", "", "secret2", "").Replace(save)); code != 200 {
		t.Error("blank passwords refused")
	}
	if c, _ := loadConfig(a.path); c.Password != "secret1" || c.Cams[1].Password != "secret2" {
		t.Error("blank passwords must keep the saved ones", c)
	}
	if code, body := call("POST", "/api/config", strings.Replace(save, "127.0.0.2", "127.0.0.1", 1)); code != 400 || !strings.Contains(body, "trùng") {
		t.Error("duplicate address accepted", body)
	}
}

func TestSetupIsLocal(t *testing.T) {
	t.Parallel()
	a := &App{quit: make(chan struct{}), scopes: newScopes()}
	for path, want := range map[string]int{"/api/config": 403, "/api/state": 200} {
		r := httptest.NewRequest("GET", path, nil)
		r.Host, r.RemoteAddr = "192.168.0.5:8350", "192.168.0.9:5000"
		w := httptest.NewRecorder()
		a.ServeHTTP(w, r)
		if w.Code != want {
			t.Error(path, w.Code)
		}
	}
}

func TestSecondStartFindsTheFirst(t *testing.T) {
	if testing.Short() {
		t.Skip()
	}
	t.Parallel()
	bin := filepath.Join(t.TempDir(), "rcp")
	if out, err := exec.Command("go", "build", "-o", bin, ".").CombinedOutput(); err != nil {
		t.Fatal(string(out))
	}
	args := []string{"-no-browser", "-port", "18350", "-config", filepath.Join(t.TempDir(), "c.json")}
	first := exec.Command(bin, args...)
	first.Start()
	t.Cleanup(func() { first.Process.Kill(); first.Wait() })
	eventually(t, "start", func() bool { _, ok := running(18350); return ok })
	second := exec.Command(bin, args...)
	second.Start()
	done := make(chan error, 1)
	go func() { done <- second.Wait() }()
	select {
	case err := <-done:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(5 * time.Second):
		second.Process.Kill()
		t.Fatal("the second copy kept running")
	}
	http.Post("http://127.0.0.1:18350/api/quit", "application/json", strings.NewReader("{}"))
	eventually(t, "quit", func() bool { _, ok := running(18350); return !ok })
}

// An older version left running must give way to a newer one instead of showing its own page.
func TestNewVersionReplacesTheOld(t *testing.T) {
	t.Parallel()
	l, err := net.Listen("tcp", "127.0.0.1:18360")
	if err != nil {
		t.Fatal(err)
	}
	mux := http.NewServeMux() // answers as 1.0 and 1.1 did
	mux.HandleFunc("GET /api/hello", func(w http.ResponseWriter, r *http.Request) { io.WriteString(w, `{"app":"cx350-rcp"}`) })
	mux.HandleFunc("POST /api/quit", func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Content-Type") == "application/json" {
			go func() { time.Sleep(200 * time.Millisecond); l.Close() }()
		}
	})
	go http.Serve(l, mux)
	bin := filepath.Join(t.TempDir(), "rcp")
	if out, err := exec.Command("go", "build", "-o", bin, ".").CombinedOutput(); err != nil {
		t.Fatal(string(out))
	}
	p := exec.Command(bin, "-no-browser", "-port", "18360", "-config", filepath.Join(t.TempDir(), "c.json"))
	p.Start()
	t.Cleanup(func() { p.Process.Kill(); p.Wait() })
	eventually(t, "takeover", func() bool { v, _ := running(18360); return v == appVersion })
}
