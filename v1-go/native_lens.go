package main

import (
	"fmt"
	"math"
	"slices"
	"strconv"
	"strings"
)

// fnumber is the F-number for an iris position, also while it is being moved.
func (n *Native) fnumber(cam, iris int, ok bool) string {
	c := n.st[cam]
	if !ok {
		return "–"
	}
	_, held := n.held[hk(cam, "iris")]
	if !held {
		if c.P2.FNumber != "" {
			return c.P2.FNumber
		}
		if c.F.Text != "" {
			return c.F.Text
		}
	}
	if len(c.F.Table) != 17 || iris <= 0 {
		return "CLOSE"
	}
	i := min(15, iris/64)
	a, b := max(1, c.F.Table[i]), max(1, c.F.Table[i+1])
	if i == 0 {
		a = math.Pow(2, irisClosed/2000.) // the table has 0 for closed
	}
	f := a * math.Pow(b/a, float64(iris-i*64)/64)
	return fText(f, c.F.Taken >= 2)
}

func (n *Native) drawDrawer(cam int, y float32) float32 {
	u, s, c := &n.ui, n.strips[cam], n.st[cam]
	k := func(id string) string { return hk(cam, id) }
	label := "ZOOM · FOCUS · PRESET · COPY"
	hit := u.click(k("drawer"), 10, y, stripW-20, 24, false)
	col := rgb(0x2b2d30)
	if u.inside(10, y, stripW-20, 24) {
		col = cBtn
	}
	u.box(10, y, stripW-20, 24, 3, col, col)
	u.text(34, y, stripW-68, 24, label, 11, true, cInk, centre)
	for _, x := range []float32{24, stripW - 24} { // an arrow at each end
		d := float32(4)
		if s.open {
			d = -4
		}
		u.c.poly([]point{{u.X(x - 6), u.Y(y + 12 - d/1.3)}, {u.X(x + 6), u.Y(y + 12 - d/1.3)}, {u.X(x), u.Y(y + 12 + d)}}, cSeg)
	}
	if hit {
		s.open = !s.open
		s.store, s.clear = false, false
	}
	y += 31
	if !s.open {
		return y
	}
	idle := !c.Online || s.asleep
	u.box(0, y, stripW, 263, 0, cMetal1, cMetal2)
	y += 8

	// zoom
	zoom, zok := n.val(cam, "zoom_pos")
	share := func(v int) float32 { return max(0, min(1, float32(v-zoomMin)/float32(zoomMax-zoomMin))) }
	want := zoom
	if c.Lens.Goal > 0 {
		want = c.Lens.Goal
	}
	if v, ok := n.held[k("zoom_to")]; ok {
		want = v
	}
	driving := false
	hold := func(axis, name, text string, x float32, speed int, off bool) {
		id := k(name)
		u.cap(id, x, y, 30, 34, text, 13, u.active == id && u.down, off, cOrange)
		if u.active == id && u.down && !off {
			driving = true
			n.drive(cam, axis, speed)
		}
	}
	speed := []int{0, 10, 24, 49}[max(1, min(3, c.Lens.Speed))]
	off := idle || !zok || n.lacks(cam, "zoom_pos") || n.lacks(cam, "zoom")
	row := func(name, value string) {
		u.text(10, y, 42, 17, name, 10.5, true, cInk, left)
		u.text(10, y+15, 42, 19, value, 13.5, true, cSeg, left)
	}
	pct := func(v int, ok bool) string {
		if !ok {
			return "–"
		}
		return strconv.Itoa(int(share(v)*100+.5)) + "%"
	}
	row("ZOOM", pct(zoom, zok))
	hold("zoom", "wide", "W", 54, 50-speed, off)
	if t, moved := u.slider(k("zoom"), 86, y, 194, 34, share(want), off, .01); moved {
		n.turn(cam, "zoom_to", zoomMin+int(t*float32(zoomMax-zoomMin)+.5))
	}
	if d := want - zoom; !off && (d > 40 || d < -40) { // where the lens is while it follows
		x := 86 + 8 + (194-16)*share(zoom)
		u.box(x-1.5, y+7, 3, 20, 1, cSeg, cSeg)
	}
	hold("zoom", "tele", "T", 284, 50+speed, off)
	y += 40

	// focus
	focus, fok := n.val(cam, "focus_pos")
	auto := n.is(cam, "af", 1)
	off = idle || !fok || auto
	fshare := func(v int) float32 { return max(0, min(1, float32(v-zoomMin)/float32(focusMax-zoomMin))) }
	value := "–"
	if auto {
		value = "AF"
	} else if fok {
		value = strconv.Itoa(int(fshare(focus)*100+.5)) + "%"
	}
	row("FOCUS", value)
	hold("focus", "near", "N", 54, 50-speed, off)
	if t, moved := u.slider(k("focus"), 86, y, 194, 34, fshare(focus), off, .005); moved {
		n.turn(cam, "focus_pos", zoomMin+int(t*float32(focusMax-zoomMin)+.5))
	}
	hold("focus", "far", "F", 284, 50+speed, off)
	if !driving {
		n.stopDriving(cam)
	}
	y += 42

	key := func(i, of int, id, text string, on, off bool, lamp rgba) bool {
		w := (float32(stripW-20) - 4*float32(of-1)) / float32(of)
		return u.cap(k(id), 10+float32(i%of)*(w+4), y, w, 27, text, 11, on, off, lamp)
	}
	if key(0, 5, "d.af", "AF", auto, idle, cGreen) {
		n.set(cam, "af", b2i(!auto))
	}
	if key(1, 5, "d.push", "ONE AF", false, idle || n.lacks(cam, "push_af"), cOrange) {
		n.set(cam, "push_af", 0)
	}
	for i, t := range []string{"SLOW", "MED", "FAST"} {
		if key(i+2, 5, "speed"+strconv.Itoa(i+1), t, c.Lens.Speed == i+1, !c.Online, cOrange) {
			n.set(cam, "preset_speed", i+1)
		}
	}
	y += 37

	hint := "PRESET"
	switch {
	case s.store:
		hint = "Bấm số để lưu vị trí hiện tại"
	case s.clear:
		hint = "Bấm số cần xóa"
	case c.Lens.Moving > 0:
		hint = fmt.Sprintf("Đang chạy tới preset %d", c.Lens.Moving)
	case c.Lens.At > 0:
		hint = fmt.Sprintf("Đang ở preset %d", c.Lens.At)
	}
	u.text(10, y, stripW-20, 16, hint, 11, true, cInk, left)
	y += 19
	for i := range presetCount {
		num := i + 1
		stored := c.Lens.Stored[i]
		off := idle || !stored && !s.store
		lamp := cGreen
		if c.Lens.Moving == num {
			lamp = cOrange
		}
		if key(i%5, 5, "preset"+strconv.Itoa(num), strconv.Itoa(num), c.Lens.At == num || c.Lens.Moving == num, off, lamp) {
			switch {
			case s.store && stored:
				n.ask = &question{fmt.Sprintf("Ghi đè preset %d của %s bằng vị trí zoom và nét hiện tại?", num, c.Name), func() { n.set(cam, "preset_store", num) }}
			case s.store:
				n.set(cam, "preset_store", num)
			case s.clear:
				n.ask = &question{fmt.Sprintf("Xóa preset %d của %s?", num, c.Name), func() { n.set(cam, "preset_clear", num) }}
			default:
				n.set(cam, "preset_recall", num)
			}
			s.store, s.clear = false, false
		}
		if i%5 == 4 {
			y += 32
		}
	}
	if key(0, 4, "d.store", "STORE", s.store, idle || !zok, cRed) {
		s.store, s.clear = !s.store, false
	}
	if key(1, 4, "d.clear", "CLEAR", s.clear, idle, cRed) {
		s.clear, s.store = !s.clear, false
	}
	if key(2, 4, "d.stop", "STOP", false, !c.Online, cOrange) {
		n.set(cam, "lens_stop", 0)
	}
	if key(3, 4, "d.copy", "COPY", false, idle || len(n.cams) < 2, cOrange) {
		n.openCopy(cam)
	}
	return y + 38
}

// ---- copying settings ------------------------------------------------

type copyView struct {
	from   int
	to     map[int]bool
	groups map[string]bool
	err    string
	id     int // of the copy started from this dialog
}

func (n *Native) openCopy(cam int) {
	v := copyView{from: cam, to: map[int]bool{}, groups: n.copying.groups}
	if v.groups == nil {
		v.groups = map[string]bool{}
		for _, g := range copyGroups {
			v.groups[g.ID] = true
		}
	}
	for i := range n.st {
		v.to[i] = i != cam && n.st[i].Online
	}
	if n.copy.Running {
		v.id = n.copy.ID
	}
	n.copying, n.dlg = v, "copy"
}

func (n *Native) drawCopy(W, H float32) {
	u, v, st := &n.ui, &n.copying, n.copy
	const w = 640
	lines := float32((len(n.st) + 3) / 4)
	h := 420 + (lines-1)*44
	x, y := (W-w)/2, max(8, (H-h)/2)
	u.box(x, y, w, h, 8, cSheet, cSheet)
	u.text(x+22, y+14, w-44, 32, "Sao chép thông số từ "+n.st[v.from].Name, 18, true, cInk, left)
	y += 58
	busy := st.Running
	u.text(x+22, y, 300, 22, "Dán vào", 14, false, cSoft, left)
	y += 26
	air := []string{}
	var to []int
	bw := float32(w-44-3*8) / 4
	k := 0
	for i, c := range n.st {
		if i == v.from {
			continue
		}
		if u.button("copy.to"+strconv.Itoa(i), x+22+float32(k%4)*(bw+8), y+float32(k/4)*44, bw, 36, c.Name, v.to[i], busy || !c.Online) {
			v.to[i] = !v.to[i]
		}
		k++
		if v.to[i] && c.Online {
			to = append(to, i)
			if n.is(i, "tally_r", 1) {
				air = append(air, c.Name)
			}
		}
	}
	y += lines*44 + 10
	u.text(x+22, y, 300, 22, "Nhóm thông số", 14, false, cSoft, left)
	y += 26
	var chosen []string
	for i, g := range copyGroups {
		if u.button("copy.g."+g.ID, x+22+float32(i%4)*(bw+8), y+float32(i/4)*44, bw, 36, g.Label, v.groups[g.ID], busy) {
			v.groups[g.ID] = !v.groups[g.ID]
		}
		if v.groups[g.ID] {
			chosen = append(chosen, g.ID)
		}
	}
	y += 98
	mine := v.id != 0 && v.id == st.ID
	switch {
	case v.err != "":
		u.para(x+22, y, w-44, v.err, 14, cBad, left)
	case mine && busy:
		u.text(x+22, y, w-44, 22, fmt.Sprintf("Đang sao chép: %d/%d", st.Done, st.Total), 14, false, cInk, left)
		u.box(x+22, y+30, w-44, 8, 4, cWell, cWell)
		u.box(x+22, y+30, (w-44)*float32(st.Done)/float32(max(1, st.Total)), 8, 4, cOrange, cOrange)
	case mine:
		t := st.Text
		if len(st.Failed) > 0 {
			shown := st.Failed[:min(4, len(st.Failed))]
			t += fmt.Sprintf(" Camera từ chối %d mục: %s", len(st.Failed), strings.Join(shown, "; "))
			if len(st.Failed) > 4 {
				t += "..."
			}
		}
		u.para(x+22, y, w-44, t, 14, cInk, left)
	case len(air) > 0:
		u.para(x+22, y, w-44, strings.Join(air, ", ")+" đang lên hình. Hình sẽ thay đổi ngay khi dán.", 14, cBad, left)
	default:
		u.para(x+22, y, w-44, "Không sao chép zoom, nét, ND, tally, scene file và shutter. Mất khoảng nửa phút nếu chọn tất cả.", 13, cSoft, left)
	}
	y = max(8, (H-h)/2) + h - 54
	if u.button("copy.go", x+22, y, 130, 36, "Sao chép", true, busy || len(to) == 0 || len(chosen) == 0) {
		v.err = ""
		if err := n.app.copySettings(v.from, to, chosen); err != nil {
			v.err = err.Error()
		} else {
			v.id = n.app.copier.state().ID
		}
		n.dirty = true
	}
	if busy && u.button("copy.stop", x+162, y, 90, 36, "Dừng", false, false) {
		n.app.copier.cancel()
	}
	if u.button("copy.close", x+w-112, y, 90, 36, "Đóng", false, false) || slices.Contains(u.keys, keyEsc) && n.ask == nil {
		n.dlg = ""
	}
}
