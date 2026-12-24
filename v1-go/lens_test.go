package main

import (
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"
)

func trialCam(t *testing.T, book *presetBook, trial bool) (*Mock, *Camera) {
	m := testMock(t)
	c := newCamera(m.config("CAM"), mockUser, mockPass, book, trial)
	t.Cleanup(c.close)
	eventually(t, "camera", func() bool { return c.snapshot(nil).Online })
	return m, c
}

func (m *Mock) zoomNow() (int, float64) {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.zoom.now(), m.zoom.speed
}

func TestPresets(t *testing.T) {
	// Lenses of very different temper: slow, usual, fast, and one that does not move at low speeds.
	for name, a := range map[string]axis{"slow": {perSpeed: 6}, "usual": {perSpeed: 20}, "fast": {perSpeed: 60}, "sticky": {perSpeed: 15, dead: 5}} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			path := filepath.Join(t.TempDir(), "p.json")
			m, c := trialCam(t, newPresetBook(path), false)
			m.mu.Lock()
			a.pos, a.at = 0x700, time.Now()
			m.zoom = a
			m.focus.pos = 0x812
			m.mu.Unlock()
			if err := c.set("preset_store", 1); err != nil {
				t.Fatal(err)
			}
			m.mu.Lock()
			m.zoom.pos, m.focus.pos = 0xE20, 0xC00
			m.mu.Unlock()
			if err := c.set("preset_store", 2); err != nil {
				t.Fatal(err)
			}
			if c.set("preset_speed", 3) != nil || c.set("preset_recall", 5) == nil {
				t.Fatal("speed, or an empty preset")
			}
			for _, step := range []struct{ n, zoom, focus int }{{1, 0x700, 0x812}, {2, 0xE20, 0xC00}} {
				start := time.Now()
				if err := c.set("preset_recall", step.n); err != nil {
					t.Fatal(err)
				}
				z, speed := m.zoomNow()
				if z < step.zoom-12 || z > step.zoom+12 || speed != 0 || int(m.focus.pos) != step.focus {
					t.Errorf("preset %d: zoom %X (want %X) speed %v focus %X", step.n, z, step.zoom, speed, int(m.focus.pos))
				}
				t.Logf("preset %d: off by %d in %v", step.n, z-step.zoom, time.Since(start).Round(100*time.Millisecond))
				if l := c.snapshot(nil).Lens; l.At != step.n || l.Moving != 0 || !l.Stored[0] || l.Stored[4] {
					t.Error(l)
				}
			}
			if again := newPresetBook(path).get(c.key()); again.Presets[1].Zoom != 0xE20 || again.Speed != 3 {
				t.Error("not saved", again)
			}
			c.set("preset_clear", 1)
			if c.snapshot(nil).Lens.Stored[0] {
				t.Error("not cleared")
			}
		})
	}
}

func TestPresetInterrupted(t *testing.T) {
	t.Parallel()
	m, c := trialCam(t, newPresetBook(""), true)
	m.mu.Lock()
	m.zoom.pos = zoomMax
	m.mu.Unlock()
	c.set("af", 1)
	if err := c.set("preset_store", 3); err != nil {
		t.Fatal(err)
	}
	c.set("af", 0)
	m.mu.Lock()
	m.zoom.pos = zoomMin
	m.mu.Unlock()
	c.set("preset_speed", 1)
	done := make(chan error)
	go func() { done <- c.set("preset_recall", 3) }()
	eventually(t, "moving", func() bool { return c.snapshot(nil).Lens.Moving == 3 && m.saw("#Z60") })
	if err := c.set("lens_stop", 0); err != nil {
		t.Fatal(err)
	}
	if err := <-done; err != nil {
		t.Fatal("stopping is no error", err)
	}
	time.Sleep(200 * time.Millisecond)
	if z, speed := m.zoomNow(); speed != 0 || z > zoomMax-200 {
		t.Error("still running", z, speed)
	}
	if l := c.snapshot(nil).Lens; l.Moving != 0 || l.At != 0 {
		t.Error(l)
	}
	c.set("preset_speed", 3)
	if err := c.set("preset_recall", 3); err != nil {
		t.Fatal(err)
	}
	if v, _ := c.cgi.read("af"); v["af"] != 1 {
		t.Error("a preset stored with auto focus must bring it back")
	}
	c.set("zoom", 40)
	if c.snapshot(nil).Lens.At != 0 {
		t.Error("zooming leaves the preset")
	}
	c.set("zoom", 50)
}

func TestCopy(t *testing.T) {
	t.Parallel()
	a := &App{quit: make(chan struct{}), scopes: newScopes()}
	if err := a.tryOut(3); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(a.shutdown)
	eventually(t, "cameras", func() bool {
		for _, c := range a.cams {
			if !c.snapshot(nil).Online {
				return false
			}
		}
		return true
	})
	src := a.cams[0]
	for id, v := range map[string]int{"m_ped": 0x812, "r_gain": 0x7F0, "gamma_type": 6, "vrec_slope": 0x7E, "cc_g_sat": 0x90, "gain": 9, "iris": 700, "chroma": 0, "detail": 1} {
		if err := src.set(id, v); err != nil {
			t.Fatal(id, err)
		}
	}
	a.mocks[0].kelvin, a.mocks[1].kelvin, a.mocks[2].kelvin = 4300, 5600, 4300
	a.cams[2].set("wb", 0)
	if a.copySettings(0, []int{0}, []string{"level"}) == nil || a.copySettings(0, nil, []string{"level"}) == nil || a.copySettings(0, []int{1}, []string{"x"}) == nil {
		t.Error("nonsense accepted")
	}
	a.mocks[1].missing["OSA:30:"] = true
	src.set("m_detail", 0x85)
	all := []string{}
	for _, g := range copyGroups {
		all = append(all, g.ID)
	}
	if err := a.copySettings(0, []int{1, 2}, all); err != nil {
		t.Fatal(err)
	}
	if a.copySettings(0, []int{1}, all) == nil {
		t.Error("two copies at once")
	}
	eventually(t, "copy", func() bool { return !a.copier.state().Running })
	st := a.copier.state()
	if st.Done != st.Total || !slices.Equal(st.Failed, []string{"CAM 2: Master detail"}) || !strings.Contains(st.Text, "CAM 1 sang CAM 2, CAM 3") {
		t.Errorf("%+v", st)
	}
	for _, i := range []int{1, 2} {
		for id, v := range map[string]int{"m_ped": 0x812, "r_gain": 0x7F0, "gamma_type": 6, "vrec_slope": 0x7E, "cc_g_sat": 0x90, "iris": 700, "chroma": 0, "detail": 1, "wb": 3} {
			if got, err := a.cams[i].cgi.read(id); err != nil || got[id] != v {
				t.Errorf("camera %d: %s is %v, want %d (%v)", i+1, id, got, v, err)
			}
		}
		if got, _ := a.cams[i].cgi.read("gain"); got["gain"] != 9 {
			t.Error("gain", got)
		}
		if k := a.mocks[i].kelvin; k != 4300 {
			t.Error("kelvin", i+1, k)
		}
		if a.mocks[i].saw("TLR:1") || a.mocks[i].saw("OSD:A1:80") {
			t.Error("wrote what was already there, or what is not to be copied")
		}
	}
}

func TestZoomSlider(t *testing.T) {
	t.Parallel()
	m, c := trialCam(t, newPresetBook(""), true)
	c.set("preset_speed", 3)
	c.set("zoom_to", 0xF00)
	eventually(t, "on the way", func() bool { z, _ := m.zoomNow(); return z > 0x900 && c.snapshot(nil).Lens.Goal == 0xF00 })
	c.set("zoom_to", 0x600) // the user drags back
	eventually(t, "redirected", func() bool { return c.snapshot(nil).Lens.Goal == 0 })
	if z, speed := m.zoomNow(); z < 0x600-12 || z > 0x600+12 || speed != 0 {
		t.Errorf("zoom %X, speed %v", z, speed)
	}
	c.set("zoom_to", 0xF00)
	eventually(t, "moving", func() bool { _, s := m.zoomNow(); return s > 0 })
	c.set("lens_stop", 0)
	time.Sleep(300 * time.Millisecond)
	if _, speed := m.zoomNow(); speed != 0 || c.snapshot(nil).Lens.Goal != 0 {
		t.Error("not stopped")
	}
	// a lens that does not answer to the remote zoom
	m.mu.Lock()
	m.zoom.dead = 60
	m.mu.Unlock()
	c.set("zoom_to", 0x600)
	eventually(t, "complaint", func() bool { return strings.Contains(c.snapshot(nil).Lens.Error, "không chạy") })
}

func TestAperture(t *testing.T) {
	t.Parallel()
	if f := fNumber(1023, zoomMin, nil); f < 2.79 || f > 2.81 {
		t.Error("open at wide", f)
	}
	if f := fNumber(1023, zoomMax, nil); f < 4.49 || f > 4.51 {
		t.Error("open at tele", f)
	}
	last := 99.0
	for v := 1; v < 1024; v += 7 {
		f := fNumber(v, zoomMin, []FPoint{{800, 4}, {500, 8}})
		if f > last+1e-9 {
			t.Fatal("opening the iris must not raise the F-number", v, f, last)
		}
		last = f
	}
	m, c := trialCam(t, newPresetBook(""), true)
	c.set("iris", 800)
	eventually(t, "iris", func() bool {
		s := c.snapshot(nil)
		return s.V["iris"] == 800 && strings.HasPrefix(s.F.Text, "≈F") && len(s.F.Table) == 17
	})
	c.set("f_point", 40)
	if f := c.snapshot(nil).F; f.Text != "≈F4.0" || f.Taken != 1 {
		t.Error(f)
	}
	c.set("iris", 500)
	c.set("f_point", 80)
	c.set("iris", 650)
	if f := c.snapshot(nil).F; f.Text != "F5.7" || !f.Sure { // half way between, in stops
		t.Error(f)
	}
	c.set("iris", 0)
	if f := c.snapshot(nil).F; f.Text != "CLOSE" {
		t.Error(f)
	}
	c.set("f_reset", 0)
	if f := c.snapshot(nil).F; f.Taken != 0 {
		t.Error(f)
	}
	eventually(t, "check over", func() bool { return c.snapshot(nil).Left == 0 })
	if !has(c.snapshot(nil).No, "f_no") {
		t.Error("QIF should be noted as missing")
	}
	m.mu.Lock()
	m.tellsF = true
	m.mu.Unlock()
	c.checkAgain()
	eventually(t, "the camera's own number", func() bool { f := c.snapshot(nil).F; return f.Text == "F4.0" && f.Sure })
}
