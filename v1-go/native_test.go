package main

import (
	"fmt"
	"image"
	"image/png"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

// robot works the window the way a user would, without a screen.
type robot struct {
	*testing.T
	n    *Native
	a    *App
	w, h int
}

func newRobot(t *testing.T, w, h, cams int) *robot {
	t.Helper()
	a := &App{path: filepath.Join(t.TempDir(), "config.json"), quit: make(chan struct{}), scopes: newScopes()}
	t.Cleanup(a.shutdown)
	if cams > 0 {
		if err := a.tryOut(cams); err != nil {
			t.Fatal(err)
		}
	}
	r := &robot{t, newNative(a), a, w, h}
	r.n.tick(w, h, true)
	return r
}

func (r *robot) tick(input bool) { r.n.tick(r.w, r.h, input) }

func (r *robot) until(what string, f func() bool) {
	r.Helper()
	eventually(r.T, what, func() bool { r.tick(false); r.n.mu.Lock(); defer r.n.mu.Unlock(); return f() })
}

func (r *robot) where(id string) image.Rectangle {
	r.Helper()
	r.tick(true)
	p, ok := r.n.ui.places[id]
	if !ok || p.Empty() {
		r.Fatalf("%s is not on the screen", id)
	}
	return p
}

func (r *robot) has(id string) bool {
	r.tick(true)
	p, ok := r.n.ui.places[id]
	return ok && !p.Empty()
}

func (r *robot) press(x, y int) {
	u := &r.n.ui
	u.mx, u.my, u.down, u.pressed = float32(x), float32(y), true, true
	r.tick(true)
}

func (r *robot) release() { r.n.ui.down, r.n.ui.released = false, true; r.tick(true) }

func (r *robot) click(id string) {
	r.Helper()
	p := r.where(id)
	r.press((p.Min.X+p.Max.X)/2, (p.Min.Y+p.Max.Y)/2)
	r.release()
}

func (r *robot) drag(id string, dx, dy int) {
	r.Helper()
	p := r.where(id)
	x, y := (p.Min.X+p.Max.X)/2, (p.Min.Y+p.Max.Y)/2
	r.press(x, y)
	for i := 1; i <= 10; i++ {
		r.n.ui.mx, r.n.ui.my = float32(x+dx*i/10), float32(y+dy*i/10)
		r.tick(true)
		time.Sleep(10 * time.Millisecond)
	}
	r.release()
}

func (r *robot) write(id, text string) {
	r.Helper()
	r.click(id)
	r.n.ui.chars = append([]rune{ctrlA, keyBackspace}, []rune(text)...)
	r.tick(true)
}

func (r *robot) key(k int) { r.n.ui.keys = append(r.n.ui.keys, k); r.tick(true) }

func (r *robot) shot(name string) {
	r.tick(true)
	dir := os.Getenv("SHOTS")
	if dir == "" {
		return
	}
	f, err := os.Create(filepath.Join(dir, name+".png"))
	if err != nil {
		r.Fatal(err)
	}
	defer f.Close()
	png.Encode(f, r.n.ui.c.img)
}

func (r *robot) got(cam int, id string) int { return r.n.cams[cam].snapshot(nil).V[id] }

func TestNativePanels(t *testing.T) {
	t.Parallel()
	r := newRobot(t, 1920, 1000, 4)
	r.until("cameras", func() bool {
		return r.n.st[3].Online && r.n.st[1].P2.Shutter == "1/60" && r.n.st[0].V["m_detail"] == 128 && r.n.st[1].V["clip_level"] == 0 && len(r.n.st[0].V) > 24
	})
	r.shot("panels")
	m := r.a.mocks
	r.click("1/gain12")
	r.until("gain 12", func() bool { return r.got(1, "gain") == 12 && r.got(0, "gain") == 0 })
	r.click("1/gain.+")
	r.until("gain 13", func() bool { return r.got(1, "gain") == 13 })
	r.click("1/shutter.+")
	r.until("shutter", func() bool { return r.n.st[1].P2.Shutter == "1/100" })
	r.click("1/mode.SyncScan")
	r.until("sync", func() bool { return r.n.st[1].P2.Mode == "SyncScan" })
	r.click("2/wb4")
	r.until("3200K", func() bool { return r.got(2, "wb") == 4 })
	r.click("0/kelvin.+")
	r.until("kelvin", func() bool { return r.got(0, "kelvin") == 5650 })
	r.click("0/scene2")
	r.until("scene", func() bool { return r.got(0, "scene") == 2 })
	r.click("0/tally_r")
	r.until("tally", func() bool { return r.got(0, "tally_r") == 1 })

	r.drag("0/r_gain", 0, -40)
	r.until("R gain", func() bool { return r.got(0, "r_gain") > 2048+20 && len(r.n.held) == 0 })
	if v := r.got(0, "r_gain"); !m[0].saw(fmt.Sprintf("OSG:39:%03X", v)) {
		t.Error("R gain was not sent", v)
	}
	r.key(keyUp) // the knob keeps the keyboard
	before := r.got(0, "r_gain")
	r.until("arrow key", func() bool {
		return r.got(0, "r_gain") == before+1 || r.got(0, "r_gain") == before && len(r.n.held) == 0
	})
	r.click("0/zero")
	r.until("gain to zero", func() bool { return r.got(0, "r_gain") == 2048 })

	r.drag("0/stick", 0, -20)
	r.until("iris", func() bool { return r.got(0, "iris") > 700 && len(r.n.held) == 0 })
	was := r.got(0, "iris")
	r.click("0/iris.-")
	r.until("iris step", func() bool { return r.got(0, "iris") == was-10 })
	p := r.where("0/stick")
	r.press((p.Min.X+p.Max.X)/2, p.Max.Y-3) // beside the head
	r.release()
	time.Sleep(200 * time.Millisecond)
	if r.got(0, "iris") != was-10 {
		t.Error("a click beside the lever moved the iris")
	}

	r.click("3/menu.knee")
	r.until("knee page", func() bool { _, ok := r.n.st[3].V["knee_response"]; return ok })
	r.drag("3/lcd1", 0, -30)
	r.until("knee point", func() bool { return r.got(3, "knee_point") > 0x22 && len(r.n.held) == 0 })
	r.click("3/page+")
	if s := r.n.strips[3]; s.page != 1 {
		t.Error("page", s.page)
	}
	r.click("2/view")
	r.until("preview", func() bool { return r.n.strips[2].pic != nil })
	r.shot("panels2")

	r.click("0/lock.PAINT")
	r.click("0/scene0")
	r.click("0/lock.IRIS")
	r.drag("0/stick", 0, 25)
	r.click("1/active")
	r.click("1/gain0")
	time.Sleep(400 * time.Millisecond)
	if r.got(0, "scene") != 2 || r.got(0, "iris") != was-10 || r.got(1, "gain") != 13 {
		t.Error("a lock did not hold", r.got(0, "scene"), r.got(0, "iris"), r.got(1, "gain"))
	}
	if r.has("0/nd") || m[0].saw("OFT:1") {
		t.Error("ND must only be shown")
	}
	r.click("2/abb")
	if r.n.ask == nil || m[2].saw("OAS") {
		t.Fatal("ABB must ask first")
	}
	r.shot("ask")
	r.click("ask.no")
	r.click("2/abb")
	r.click("ask.yes")
	r.until("ABB", func() bool { return m[2].saw("OAS") })
}

func TestNativeSettings(t *testing.T) {
	t.Parallel()
	r := newRobot(t, 1500, 900, 2)
	r.until("cameras", func() bool { return r.n.st[1].Online && len(r.n.st) == 2 })
	r.click("1/full")
	for _, g := range groups {
		r.click("nav." + g.ID)
		r.n.mu.Lock()
		ids := r.n.full.ids()
		r.n.mu.Unlock()
		r.until(g.ID, func() bool {
			for _, id := range ids {
				if _, ok := r.n.st[1].V[id]; !ok {
					return false
				}
			}
			return true
		})
		if strings.Contains("lens gamma stream", g.ID) {
			r.shot("full-" + g.ID)
		}
	}
	r.click("nav.gamma")
	r.click("full.gamma_type=7")
	r.until("HLG", func() bool { return r.got(1, "gamma_type") == 7 })
	r.click("full.black_gamma.+")
	r.until("black gamma", func() bool { return r.got(1, "black_gamma") == 0x81 })
	r.drag("full.black_gamma", 60, 0)
	r.until("slider", func() bool { return r.got(1, "black_gamma") > 0x81 && len(r.n.held) == 0 })
	r.click("full.black_gamma.0")
	r.until("back to zero", func() bool { return r.got(1, "black_gamma") == 0x80 })
	r.click("nav.lens")
	p := r.where("full.zoom70")
	r.press(p.Min.X+5, p.Min.Y+5)
	r.until("zoom", func() bool { return r.a.mocks[1].saw("#Z70") })
	if r.a.mocks[1].saw("#Z50") {
		t.Error("zoom stopped while held")
	}
	r.release()
	r.until("zoom stops", func() bool { return r.a.mocks[1].saw("#Z50") })
	r.click("nav.report")
	r.until("report", func() bool { return r.n.st[1].Left == 0 })
	copied := ""
	r.n.copyTo = func(s string) { copied = s }
	r.shot("report")
	r.click("full.copy")
	if !strings.Contains(copied, "AG-CX350, firmware 7.20") {
		t.Error(copied)
	}
	r.key(keyEsc)
	if r.n.dlg != "" {
		t.Error("Esc must close the page")
	}
}

func TestNativeSetup(t *testing.T) {
	t.Parallel()
	r := newRobot(t, 1366, 720, 0)
	r.until("the form at first start", func() bool { return r.n.dlg == "setup" })
	r.click("setup.more")
	r.write("setup.user", "operator")
	r.write("setup.pass", "mật-khẩu")
	r.write("setup.0.name", "Máy chính")
	r.write("setup.0.host", "127.0.0.1")
	r.write("setup.1.host", "sai địa chỉ!")
	r.click("setup.1.ndi")
	r.click("setup.save")
	r.until("complaint", func() bool { return strings.Contains(r.n.setup.err, "camera 2") })
	r.shot("setup")
	r.n.ui.paste = func() string { return " 127.0.0.2\r\n" }
	r.click("setup.1.host")
	r.n.ui.chars = []rune{ctrlA, ctrlV}
	r.tick(true)
	r.click("setup.0.more")
	r.write("setup.0.http", "9")
	r.key(keyTab)
	if r.n.ui.focus != "setup.0.user" {
		t.Error("Tab went to", r.n.ui.focus)
	}
	r.click("setup.save")
	r.until("saved", func() bool { return r.n.dlg == "" && len(r.n.st) == 2 })
	c, err := loadConfig(r.a.path)
	if err != nil || c.Username != "operator" || c.Password != "mật-khẩu" || len(c.Cams) != 2 || c.Cams[0].Name != "Máy chính" ||
		c.Cams[0].HTTPPort != 9 || c.Cams[1].Host != "127.0.0.2" || !c.Cams[1].NDI || c.Cams[0].NDI {
		t.Fatalf("%+v %v", c, err)
	}
	r.until("fault shown", func() bool { return r.n.st[0].Error != "" })
	r.shot("fault")
	if r.has("1/mode.FIX") || r.has("1/shutter.+") {
		t.Error("an NDI camera has no shutter control")
	}
	r.click("top.setup")
	r.until("form", func() bool { return r.n.dlg == "setup" && r.n.setup.hasPass })
	r.click("setup.demo")
	r.until("trial", func() bool { return r.n.demo && len(r.n.st) == 2 && r.n.st[0].Online })
	r.click("top.demo")
	r.until("trial over", func() bool { return !r.n.demo })
}

func TestNativeScope(t *testing.T) {
	t.Parallel()
	r := newRobot(t, 1920, 1000, 2)
	r.until("cameras", func() bool { return r.n.st[1].Online })
	r.click("top.scope")
	r.until("pictures", func() bool { return r.n.scope.col[0].m != nil && r.n.scope.col[1].m != nil })
	r.until("everything read", func() bool { return len(r.n.st[0].V) > 30 })
	r.shot("scope")
	r.click("scope.src1")
	r.shot("scope-list")
	r.click("scope.src1=cam:0")
	r.until("other source", func() bool { return r.n.scope.src[1] == "cam:0" && r.n.scope.col[1].m != nil })
	r.click("scope.hist")
	r.until("histogram", func() bool { return r.n.scope.col[0].tiles["hist"] != nil })
	r.click("0/gain6")
	r.until("panel still works", func() bool { return r.got(0, "gain") == 6 })
	r.click("top.scope")
	if r.has("scope.freeze") {
		t.Error("the pane did not close")
	}
}

func TestNativeDrawer(t *testing.T) {
	t.Parallel()
	r := newRobot(t, 1920, 1010, 3)
	r.until("cameras", func() bool { return len(r.n.st) == 3 && r.n.st[2].Online && r.n.st[0].Online && r.n.st[1].Online })
	if r.has("0/zoom") {
		t.Error("the drawer must start closed")
	}
	r.click("0/drawer")
	r.until("positions", func() bool {
		_, a := r.n.val(0, "zoom_pos")
		_, b := r.n.val(0, "focus_pos")
		_, c := r.n.val(0, "af")
		return a && b && c
	})
	m := r.a.mocks[0]
	r.click("0/speed3")
	r.until("fast", func() bool { return r.n.st[0].Lens.Speed == 3 })
	r.click("0/d.store")
	r.click("0/preset1")
	r.until("stored", func() bool { return r.n.st[0].Lens.Stored[0] && r.n.st[0].Lens.At == 1 })
	was, _ := m.zoomNow()

	r.drag("0/zoom", 60, 0) // the slider
	r.until("zoom follows", func() bool { z, v := m.zoomNow(); return z > was+400 && v == 0 && r.n.st[0].Lens.Goal == 0 })
	r.click("0/preset1")
	r.shot("drawer")
	r.until("back at the preset", func() bool { return r.n.st[0].Lens.At == 1 && r.n.st[0].Lens.Moving == 0 })
	if z, _ := m.zoomNow(); z < was-12 || z > was+12 {
		t.Error("zoom", z, was)
	}
	m.mu.Lock()
	m.zoom.pos = zoomMax
	m.mu.Unlock()
	r.click("0/speed1")
	r.until("slow", func() bool { return r.n.st[0].Lens.Speed == 1 })
	r.click("0/preset1")
	r.until("running", func() bool { _, v := m.zoomNow(); return v != 0 })
	start := time.Now()
	r.click("0/d.stop")
	r.until("stopped at once", func() bool { _, v := m.zoomNow(); return v == 0 })
	t.Log("STOP took", time.Since(start))
	if d := time.Since(start); d > 2*time.Second {
		t.Error("STOP took", d)
	}
	time.Sleep(time.Second)
	if _, v := m.zoomNow(); v != 0 {
		t.Error("the zoom started again after STOP")
	}
	r.until("recall over", func() bool { return r.n.st[0].Lens.Moving == 0 })
	r.drag("0/focus", 40, 0)
	r.until("focus", func() bool { m.mu.Lock(); defer m.mu.Unlock(); return m.focus.pos > 0x980 })
	p := r.where("0/tele")
	r.press(p.Min.X+4, p.Min.Y+4)
	r.until("held", func() bool { _, v := m.zoomNow(); return v > 0 })
	r.release()
	r.until("let go", func() bool { _, v := m.zoomNow(); return v == 0 })
	r.click("0/d.store")
	r.click("0/preset1")
	if r.n.ask == nil {
		t.Fatal("overwriting must ask")
	}
	r.click("ask.no")
	r.click("0/d.clear")
	r.click("0/preset1")
	r.click("ask.yes")
	r.until("cleared", func() bool { return !r.n.st[0].Lens.Stored[0] })

	r.set(0, "m_ped", 0x830)
	r.click("0/d.copy")
	r.click("copy.to2") // not the third
	for _, g := range copyGroups {
		if g.ID != "level" {
			r.click("copy.g." + g.ID)
		}
	}
	r.shot("copy")
	r.click("copy.go")
	r.until("copied", func() bool { return r.n.copy.ID == 1 && !r.n.copy.Running })
	r.shot("copied")
	if r.got(1, "m_ped") != 0x830 || r.got(2, "m_ped") == 0x830 {
		t.Error("pedestal", r.got(1, "m_ped"), r.got(2, "m_ped"))
	}
	r.click("copy.close")
	if f := r.n.fnumber(0, 1023, true); !strings.HasPrefix(f, "F") && !strings.HasPrefix(f, "≈F") {
		t.Error(f)
	}
	r.click("0/drawer")
	if r.has("0/zoom") {
		t.Error("the drawer did not close")
	}
}

func (r *robot) set(cam int, id string, v int) {
	r.Helper()
	if err := r.n.cams[cam].set(id, v); err != nil {
		r.Fatal(err)
	}
}

func TestNativeSeek(t *testing.T) {
	r := newRobot(t, 1500, 900, 0)
	r.until("form", func() bool { return r.n.dlg == "setup" })
	s := &r.n.setup
	for _, f := range []Found{{Host: "172.20.1.1", NDI: true, Sure: true}, {Host: "172.20.2.1", NDI: true, Sure: true}} {
		if !s.place(f) || s.place(f) {
			t.Error("place", f)
		}
	}
	if len(s.cams) != 2 || !s.cams[1].ndi || s.cams[0].host != "172.20.1.1" {
		t.Error(s.cams)
	}
	s.sought, s.maybe = describeFound([]string{"172.20.1.1", "172.20.2.1"}, 2, 1), []Found{{Host: "172.20.3.1"}}
	r.shot("seek")
	r.click("setup.maybe.172.20.3.1")
	if len(s.cams) != 3 || s.cams[2].host != "172.20.3.1" || len(s.maybe) != 0 {
		t.Error("the uncertain one was not added")
	}
	r.click("setup.seek")
	r.until("search over", func() bool { return !s.seeking && s.sought != "" })
}

// The scope may only take the room that the panels leave.
func TestScopeLeavesThePanels(t *testing.T) {
	t.Parallel()
	for _, c := range []struct {
		w, h, cams int
		all        bool
	}{{1920, 1010, 3, true}, {1920, 1010, 4, true}, {1920, 1010, 5, true}, {1366, 700, 3, true}, {1920, 1010, 8, false}} {
		r := newRobot(t, c.w, c.h, c.cams)
		r.click("top.scope")
		whole := func(cam int) bool {
			p, q := r.n.ui.places[hk(cam, "stick")], r.n.ui.places["0/stick"]
			return p.Dx() >= q.Dx()-1 && p.Dx() > 30
		}
		r.tick(true)
		for i := range c.cams {
			if c.all && !whole(i) {
				t.Errorf("%d cameras at %d×%d: camera %d is covered", c.cams, c.w, c.h, i+1)
			}
		}
		if p := r.where("scope.src0"); p.Max.X > c.w || p.Dx() < 150 {
			t.Error("scope too narrow", p)
		}
		r.shot(fmt.Sprintf("split-%d-%d", c.w, c.cams))
		if !c.all { // the rest is reached with the bar
			if whole(c.cams - 1) {
				t.Error("the last panel should not fit yet")
			}
			r.drag("rack.bar", 1200, 0)
			r.tick(true)
			if !whole(c.cams - 1) {
				t.Error("the bar does not reach the last panel")
			}
		}
	}
	r := newRobot(t, 1920, 1010, 3)
	r.click("top.scope")
	was := r.where("divider").Min.X
	r.drag("divider", -200, 0)
	if d := was - r.where("divider").Min.X; d < 190 || d > 210 {
		t.Error("the divider moved by", d)
	}
	p := r.where("divider")
	r.n.ui.dbl = true
	r.press(p.Min.X+5, 500)
	r.release()
	if x := r.where("divider").Min.X; x != was {
		t.Error("double click must restore the place", x, was)
	}
}

func TestLevels(t *testing.T) {
	// 75 % red and a super white, as NDI codes.
	f := Frame{W: 2, H: 1, SrcH: 1080, YUV: true, Data: []byte{51, 240, 109, 128, 212, 128}}
	l := levelsYUV(f)
	if r, g := l.r[0], l.g[0]; r < 74 || r > 76 || g > 1 || g < -1 || l.y[1] < 102 {
		t.Error(l.r, l.g, l.y)
	}
	if m := l.means(); m.hot != 50 {
		t.Error(m)
	}
	img := image.NewRGBA(image.Rect(0, 0, 1, 1))
	copy(img.Pix, []byte{191, 0, 0, 255})
	if l := levelsRGB(img); l.r[0] < 74 || l.cr[0] < .37 || l.cr[0] > .38 {
		t.Error(l.r, l.cr)
	}
}

func BenchmarkFrame(b *testing.B) {
	a := &App{quit: make(chan struct{}), scopes: newScopes()}
	a.tryOut(4)
	defer a.shutdown()
	n := newNative(a)
	n.tick(1920, 1000, true)
	for b.Loop() {
		n.tick(1920, 1000, true)
	}
}
