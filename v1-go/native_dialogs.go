package main

import (
	"context"
	"fmt"
	"slices"
	"strconv"
	"strings"
	"time"
)

// ---- setup ---------------------------------------------------------

type setupView struct {
	user, pass       string
	hasPass          bool
	triHost, triUser string
	triPass          string
	hasTri           bool
	lan              bool
	cams             []*camDraft
	err              string
	busy             bool
	scroll           float32
	seeking          bool
	sought           string // the outcome of looking for cameras
	maybe            []Found
}

type camDraft struct {
	name, host, http, p2port, user, pass string
	ndi, p2, more, hasPass               bool
}

func newDraft(i int) *camDraft {
	return &camDraft{name: fmt.Sprintf("CAM %d", i+1), http: "80", p2port: "49154", p2: true}
}

func (n *Native) openSetup() {
	go func() {
		n.app.mu.RLock()
		c := n.app.cfg.public()
		n.app.mu.RUnlock()
		s := setupView{user: c.Username, hasPass: c.HasPassword, triHost: c.Tri.Host, triUser: c.Tri.Username, hasTri: c.Tri.HasPassword, lan: c.LAN}
		for _, k := range c.Cams {
			s.cams = append(s.cams, &camDraft{name: k.Name, host: k.Host, http: strconv.Itoa(k.HTTPPort), p2port: strconv.Itoa(k.P2Port),
				user: k.Username, ndi: k.NDI, p2: k.P2, hasPass: k.HasPassword})
		}
		if len(s.cams) == 0 {
			s.cams = append(s.cams, newDraft(0))
		}
		n.mu.Lock()
		defer n.mu.Unlock()
		n.setup, n.dlg, n.dirty, n.ui.focus = s, "setup", true, ""
	}()
}

// place enters a camera that was found: into the first empty line, or a new one.
func (s *setupView) place(f Found) bool {
	for _, d := range s.cams {
		if strings.TrimSpace(d.host) == f.Host {
			d.ndi = d.ndi || f.NDI
			return false
		}
	}
	for _, d := range s.cams {
		if strings.TrimSpace(d.host) == "" {
			d.host, d.ndi = f.Host, f.NDI
			return true
		}
	}
	if len(s.cams) >= maxCameras {
		return false
	}
	d := newDraft(len(s.cams))
	d.host, d.ndi = f.Host, f.NDI
	s.cams = append(s.cams, d)
	return true
}

func (n *Native) seek() {
	s := &n.setup
	s.seeking, s.sought, s.maybe = true, "", nil
	go func() {
		found := n.app.discover(context.Background())
		n.mu.Lock()
		defer n.mu.Unlock()
		s.seeking, n.dirty = false, true
		sure, added := []string{}, 0
		for _, f := range found {
			if !f.Sure {
				s.maybe = append(s.maybe, f)
				continue
			}
			sure = append(sure, f.Host)
			added += b2i(s.place(f))
		}
		s.sought = describeFound(sure, added, len(s.maybe))
	}()
}

func describeFound(sure []string, added, maybe int) string {
	t := "Không tìm thấy camera. Kiểm tra camera đã bật, đang phát NDI|HX hoặc IP REMOTE là ENABLE(HOLD), và cùng mạng với máy tính."
	if len(sure) > 0 {
		t = fmt.Sprintf("Tìm thấy %d camera: %s. ", len(sure), strings.Join(sure, ", "))
		if added > 0 {
			t += fmt.Sprintf("Đã điền thêm %d.", added)
		} else {
			t += "Tất cả đã có trong danh sách."
		}
	} else if maybe > 0 {
		t = "Không thấy camera nào chắc chắn."
	}
	if maybe > 0 {
		t += " Các địa chỉ dưới đây đòi đăng nhập, có thể là camera; bấm để thêm:"
	}
	return t
}

// config turns the form into a configuration.
func (s *setupView) config() Config {
	c := Config{Username: s.user, Password: s.pass, LAN: s.lan, Tri: TriConfig{Host: s.triHost, Username: s.triUser, Password: s.triPass}}
	if c.Tri.Host != "" && c.Tri.Username == "" {
		c.Tri.Username = "admin"
	}
	for _, d := range s.cams {
		port := func(t string) int { v, _ := strconv.Atoi(strings.TrimSpace(t)); return v }
		c.Cams = append(c.Cams, CamConfig{Name: d.name, Host: d.host, HTTPPort: port(d.http), P2Port: port(d.p2port), NDI: d.ndi, P2: d.p2,
			Username: d.user, Password: d.pass})
	}
	return c
}

// finish runs a change of cameras in the background, as closing connections can take a moment.
func (n *Native) finish(f func() error) {
	n.setup.busy, n.setup.err = true, ""
	go func() {
		err := f()
		n.mu.Lock()
		defer n.mu.Unlock()
		n.setup.busy, n.dirty = false, true
		if err != nil {
			n.setup.err = err.Error()
			return
		}
		n.dlg, n.last = "", nil
	}()
}

func (n *Native) drawSetup(W, H float32) {
	u, s := &n.ui, &n.setup
	w := min(860, W-24)
	h := H - 32
	total := float32(330)
	if s.sought != "" {
		total += 46 + float32((len(s.maybe)+5)/6)*40
	}
	for _, d := range s.cams {
		total += 92
		if d.more {
			total += 62
		}
	}
	foot := float32(66)
	if s.err != "" {
		foot += 26
	}
	h = min(h, total+foot+58)
	x, y := (W-w)/2, (H-h)/2
	u.box(x, y, w, h, 8, cSheet, cSheet)
	u.text(x+22, y+12, w-44, 34, "Thiết lập camera", 18, true, cInk, left)

	body := h - 52 - foot
	restore := u.clipTo(x, y+52, w, body)
	if u.wheel != 0 && u.pop == nil && n.ask == nil {
		s.scroll -= u.wheel * 60
	}
	s.scroll = max(0, min(s.scroll, total-body))
	x0, w0 := x+22, w-44
	cy := y + 52 - s.scroll
	cap := func(x, y, w float32, t string) { u.text(x, y, w, 18, t, 12.5, false, cSoft, left) }

	u.para(x0, cy, w0, "Trên mỗi camera: phát NDI|HX, hoặc đặt IP REMOTE là ENABLE(HOLD). Tạo USER ACCOUNT và gạt công tắc Auto/Manual sang Auto.", 13, cSoft, left)
	cy += 44
	u.text(x0, cy, 90, 34, "Số camera", 14, false, cInk, left)
	if u.button("setup.less", x0+92, cy, 36, 34, "−", false, len(s.cams) <= 1) {
		s.cams = s.cams[:len(s.cams)-1]
	}
	u.box(x0+134, cy, 52, 34, 3, cWell, cWell)
	u.text(x0+134, cy, 52, 34, strconv.Itoa(len(s.cams)), 18, true, cSeg, centre)
	if u.button("setup.more", x0+192, cy, 36, 34, "+", false, len(s.cams) >= maxCameras) {
		s.cams = append(s.cams, newDraft(len(s.cams)))
	}
	label := "Tự dò camera"
	if s.seeking {
		label = "Đang dò..."
	}
	if u.button("setup.seek", x0+244, cy, 150, 34, label, false, s.seeking) {
		n.seek()
	}
	cy += 46
	if s.sought != "" {
		cy += u.para(x0, cy, w0, s.sought, 13, cSeg, left) + 6
		bx := x0
		for i, f := range s.maybe {
			if i == 12 {
				break
			}
			if bx+140 > x0+w0 {
				bx, cy = x0, cy+38
			}
			if u.button("setup.maybe."+f.Host, bx, cy, 132, 30, f.Host, false, false) && s.place(f) {
				s.maybe = slices.Delete(slices.Clone(s.maybe), i, i+1)
				break
			}
			bx += 140
		}
		if len(s.maybe) > 0 {
			cy += 40
		}
	}
	half := (w0 - 12) / 2
	saved := func(has bool, other string) string {
		if has {
			return "Giữ như đã lưu"
		}
		return other
	}
	cap(x0, cy, half, "Tên đăng nhập chung")
	cap(x0+half+12, cy, half, "Mật khẩu chung")
	u.field("setup.user", x0, cy+20, half, 34, &s.user, "", false, 31)
	u.field("setup.pass", x0+half+12, cy+20, half, 34, &s.pass, saved(s.hasPass, ""), true, 64)
	cy += 68

	for i, d := range s.cams {
		id := fmt.Sprintf("setup.%d.", i)
		ch := float32(82)
		if d.more {
			ch += 62
		}
		u.box(x0, cy, w0, ch, 6, rgb(0x26282b), rgb(0x26282b))
		c1, c2 := w0*.24, w0*.27
		c3 := w0 - c1 - c2 - 48 - 128
		cap(x0+12, cy+6, c1, "Tên")
		cap(x0+24+c1, cy+6, c2, "Địa chỉ IP")
		cap(x0+36+c1+c2, cy+6, c3, "Chế độ mạng của camera")
		u.field(id+"name", x0+12, cy+27, c1, 34, &d.name, "", false, 24)
		u.field(id+"host", x0+24+c1, cy+27, c2, 34, &d.host, "192.168.0.10", false, 64)
		if u.button(id+"lan", x0+36+c1+c2, cy+27, c3/2-3, 34, "IP REMOTE", !d.ndi, false) {
			d.ndi = false
		}
		if u.button(id+"ndi", x0+36+c1+c2+c3/2+3, cy+27, c3/2-3, 34, "NDI|HX", d.ndi, false) {
			d.ndi = true
		}
		more := "Cổng, tài khoản"
		if u.button(id+"more", x0+w0-136, cy+27, 124, 34, more, d.more, false) {
			d.more = !d.more
		}
		if d.more {
			q := (w0 - 24 - 4*10) / 5
			at := func(k int) float32 { return x0 + 12 + float32(k)*(q+10) }
			if u.check(id+"p2", at(0), cy+92, q, "Có shutter", d.p2) {
				d.p2 = !d.p2
			}
			for k, f := range []struct {
				label, id, hint string
				v               *string
				secret          bool
			}{{"Cổng P2", "p2port", "", &d.p2port, false}, {"Cổng HTTP", "http", "", &d.http, false}, {"Tên riêng", "user", "Dùng chung", &d.user, false},
				{"Mật khẩu riêng", "pass", saved(d.hasPass, ""), &d.pass, true}} {
				cap(at(k+1), cy+68, q, f.label)
				u.field(id+f.id, at(k+1), cy+88, q, 34, f.v, f.hint, f.secret, 64)
			}
		}
		cy += ch + 10
	}
	third := (w0 - 24) / 3
	cap(x0, cy, third, "Địa chỉ IP TriCaster (để đo scope)")
	cap(x0+third+12, cy, third, "Tên đăng nhập TriCaster")
	cap(x0+2*third+24, cy, third, "Mật khẩu LivePanel")
	u.field("setup.tri", x0, cy+20, third, 34, &s.triHost, "Bỏ trống nếu không dùng", false, 64)
	u.field("setup.triuser", x0+third+12, cy+20, third, 34, &s.triUser, "admin", false, 31)
	u.field("setup.tripass", x0+2*third+24, cy+20, third, 34, &s.triPass, saved(s.hasTri, ""), true, 64)
	cy += 68
	if u.check("setup.lan", x0, cy, w0, "Cho điện thoại, máy khác trong mạng điều khiển qua trình duyệt (không có mật khẩu, chỉ bật trong mạng tin cậy)", s.lan) {
		s.lan = !s.lan
	}
	restore()

	fy := y + h - foot
	u.box(x+16, fy, w-32, 1, 0, cEdge, cEdge)
	if s.err != "" {
		u.text(x0, fy+6, w0, 24, s.err, 14, false, cBad, left)
		fy += 26
	}
	save := "Lưu và mở RCP"
	if s.busy {
		save = "Đang mở..."
	}
	if u.button("setup.save", x0, fy+16, 150, 36, save, true, s.busy) {
		cfg := s.config()
		n.finish(func() error { return n.app.setup(cfg) })
	}
	if len(n.cams) > 0 {
		cancel := u.button("setup.cancel", x0+162, fy+16, 90, 36, "Hủy", false, s.busy)
		if cancel || slices.Contains(u.keys, keyEsc) && u.pop == nil && n.ask == nil {
			n.dlg = ""
		}
	}
	if u.button("setup.demo", x0+w0-220, fy+16, 220, 36, "Chạy thử không cần camera", false, s.busy) {
		count := len(s.cams)
		n.finish(func() error { return n.app.tryOut(count) })
	}
}

// ---- every setting of one camera -----------------------------------

type fullView struct {
	cam    int
	group  string
	scroll float32
	tall   float32
	copied time.Time
	form   StreamSetup
	port   string
	said   string
}

func (f *fullView) ids() []string {
	out := slices.Clone(map[string][]string{"lens": {"focus_pos", "zoom_pos"}, "wb": {"awb_kelvin"}, "system": {"freq"}}[f.group])
	for i := range params {
		if params[i].Group == f.group {
			out = append(out, params[i].ID)
		}
	}
	return out
}

func (n *Native) openFull(cam int, group string) {
	n.full = fullView{cam: cam, group: group, form: n.full.form, port: n.full.port}
	n.dlg = "full"
}

// flow places buttons one after another inside a row, breaking the line where needed.
type flow struct {
	n           *Native
	x0, x, y, w float32
	h           float32
}

func (f *flow) button(id, label string, on, off bool) bool {
	w := max(38, f.n.ui.buttonW(label))
	if f.x > f.x0 && f.x+w > f.x0+f.w {
		f.x, f.y, f.h = f.x0, f.y+42, f.h+42
	}
	hit := f.n.ui.button("full."+id, f.x, f.y, w, 34, label, on, off)
	f.x += w + 8
	return hit
}

func (f *flow) value(s string, w float32) {
	f.n.ui.text(f.x, f.y, w, 34, s, 15, true, cInk, centre)
	f.x += w + 8
}

func (n *Native) drawFull(W, H float32) {
	u, f := &n.ui, &n.full
	w, h := min(1000, W-24), min(780, H-24)
	x, y := (W-w)/2, (H-h)/2
	st := n.st[f.cam]
	u.box(x, y, w, h, 8, cSheet, cSheet)
	u.box(x, y, w, 52, 8, cBody, cBody)
	u.text(x+20, y, w-140, 52, st.Name, 18, true, cInk, left)
	if u.button("full.close", x+w-90, y+9, 74, 34, "Đóng", false, false) || slices.Contains(u.keys, keyEsc) && n.ask == nil && u.pop == nil {
		n.dlg = ""
		n.stopDriving(n.full.cam)
	}
	u.box(x, y+52, 218, h-52, 0, rgb(0x2a2c2f), rgb(0x2a2c2f))
	ny := y + 62
	for _, g := range append(slices.Clone(groups), Group{ID: "report", Label: "Kiểm tra tương thích"}) {
		if g.ID == "stream" && st.NDI {
			continue
		}
		if u.button("nav."+g.ID, x+12, ny, 194, 36, g.Label, f.group == g.ID, false) {
			f.group, f.scroll = g.ID, 0
		}
		ny += 44
	}
	bx, bw := x+238, w-258
	restore := u.clipTo(x+218, y+52, w-218, h-52)
	defer restore()
	if u.wheel != 0 && u.inside(x+218, y+52, w-218, h-52) {
		f.scroll -= u.wheel * 60
	}
	f.scroll = max(0, min(f.scroll, f.tall-(h-52)))
	top := y + 64 - f.scroll
	cy := top
	s := n.strips[f.cam]
	if t := s.trouble; t != "" || st.Error != "" {
		if t == "" {
			t = st.Error
		}
		cy += u.para(bx, cy, bw, t, 14, cBad, left) + 6
	}
	if f.group == "report" {
		cy = n.drawReport(bx, cy, bw)
	} else {
		for _, g := range groups {
			if g.ID == f.group && g.Note != "" {
				cy += u.para(bx, cy, bw, g.Note, 13, cSoft, left) + 6
			}
		}
		cy = n.drawExtras(bx, cy, bw)
		for i := range params {
			if p := &params[i]; p.Group == f.group && !n.lacks(f.cam, p.ID) {
				cy = n.row(bx, cy, bw, p.Label, p.Note, func(l *flow) { n.control(l, p) })
			}
		}
	}
	f.tall = cy - top + 24
	if t := f.tall; t > h-52 {
		u.box(x+w-7, y+52+(h-52)*f.scroll/t, 4, (h-52)*(h-52)/t, 2, cEdge, cEdge)
	}
}

func (n *Native) row(x, y, w float32, label, note string, draw func(l *flow)) float32 {
	u := &n.ui
	l := &flow{n: n, x0: x + 190, x: x + 190, y: y + 10, w: w - 190, h: 34}
	u.text(x, y+10, 180, 34, label, 14, false, cInk, left)
	draw(l)
	y += l.h + 20
	if note != "" {
		y += u.para(x+190, y-8, w-190, note, 12.5, cSoft, left)
	}
	u.box(x, y, w, 1, 0, cEdge, cEdge)
	return y + 1
}

// control draws whatever suits a setting: a choice of buttons, or a slider with fine steps.
func (n *Native) control(l *flow, p *Param) {
	u, cam := &n.ui, n.full.cam
	v, ok := n.val(cam, p.ID)
	off := !n.st[cam].Online || n.readOnly(cam, p.ID)
	if p.Read {
		u.text(l.x, l.y, 200, 34, p.show(v, ok), 15, true, cInk, left)
		return
	}
	if p.Kind != "range" {
		opts := p.Opts
		if p.Kind == "toggle" {
			opts = []Option{{0, "Tắt"}, {1, "Bật"}}
		}
		for _, o := range opts {
			if l.button(p.ID+"="+strconv.Itoa(o.V), o.Label, ok && v == o.V, off) {
				n.set(cam, p.ID, o.V)
			}
		}
		return
	}
	known := p.known(v, ok)
	cur := v
	if !known || p.Off && v == 0 {
		cur = p.Zero
	}
	off = off || !ok || p.ID == "iris" && !n.is(cam, "iris_auto", 0)
	tail := float32(0)
	zero := p.Min < p.Zero
	if zero {
		tail += u.buttonW("Về 0") + 8
	}
	if p.Off {
		tail += u.buttonW("Tắt") + 8
	}
	step := func(d int) { n.turn(cam, p.ID, p.snap(float64(cur+d*p.Step))) }
	if l.button(p.ID+".-", "−", false, off) {
		step(-1)
	}
	sw := l.x0 + l.w - l.x - 46 - 74 - tail
	span := float32(p.Max - p.Min)
	if t, moved := u.slider("full."+p.ID, l.x, l.y, sw, 34, float32(max(cur, p.Min)-p.Min)/span, off, float32(p.Step)/span); moved {
		if to := p.snap(float64(p.Min) + float64(t*span)); to != cur {
			n.turn(cam, p.ID, to)
		}
	}
	l.x += sw + 8
	if l.button(p.ID+".+", "+", false, off) {
		step(1)
	}
	v, ok = n.val(cam, p.ID)
	l.value(p.show(v, ok), 62)
	if zero && l.button(p.ID+".0", "Về 0", false, off) {
		n.turn(cam, p.ID, p.Zero)
	}
	if p.Off && l.button(p.ID+".x", "Tắt", false, off) {
		n.set(cam, p.ID, 0)
	}
}

// drive keeps the zoom or focus running while a button is held; the camera's side stops by itself if this ceases.
func (n *Native) drive(cam int, axis string, speed int) {
	if d := &n.driving; d.axis != axis || d.cam != cam || d.speed != speed || time.Since(d.sent) > 500*time.Millisecond {
		n.stopOther(cam, axis)
		*d = driving{cam, axis, speed, time.Now()}
		n.set(cam, axis, speed)
	}
}

func (n *Native) stopOther(cam int, axis string) {
	if d := n.driving; d.axis != "" && (d.cam != cam || d.axis != axis) {
		n.driving = driving{}
		n.set(d.cam, d.axis, 50)
	}
}

// stopDriving ends a drive of this camera.
func (n *Native) stopDriving(cam int) {
	if n.driving.cam == cam {
		n.stopOther(cam, "")
	}
}

type driving struct {
	cam   int
	axis  string // zoom or focus, empty when neither is held
	speed int
	sent  time.Time
}

// drawExtras adds what is not a plain setting.
func (n *Native) drawExtras(x, y, w float32) float32 {
	u, f, cam := &n.ui, &n.full, n.full.cam
	off := !n.st[cam].Online
	have := func(id string) bool { return !n.lacks(cam, id) }
	hold := func(l *flow, id, label string, speed int) bool {
		name := id + strconv.Itoa(speed)
		l.button(name, label, u.active == "full."+name && u.down, off)
		if u.active != "full."+name || !u.down || off {
			return false
		}
		n.drive(cam, id, speed)
		return true
	}
	kelvin := func(l *flow, step, id string) {
		for _, d := range []int{-10, -1} {
			if l.button(step+strconv.Itoa(d), "−"+strconv.Itoa(-d), false, off) {
				n.set(cam, step, d)
			}
		}
		t := "–"
		if v, ok := n.val(cam, id); ok && v > 0 {
			t = strconv.Itoa(v) + " K"
		} else if ok {
			t = "Tự động"
		}
		l.value(t, 90)
		for _, d := range []int{1, 10} {
			if l.button(step+strconv.Itoa(d), "+"+strconv.Itoa(d), false, off) {
				n.set(cam, step, d)
			}
		}
	}
	startStop := func(l *flow, id, start, stop string) {
		if l.button(id+".1", start, false, off) {
			n.set(cam, id, 1)
		}
		if l.button(id+".0", stop, false, off) {
			n.ask = &question{stop + " trên " + n.st[cam].Name + "?", func() { n.set(cam, id, 0) }}
		}
	}
	switch f.group {
	case "lens":
		if have("push_af") {
			y = n.row(x, y, w, "Lấy nét nhanh", "", func(l *flow) {
				if l.button("push_af", "One-push AF", false, off) {
					n.set(cam, "push_af", 0)
				}
			})
		}
		driving := false
		if have("zoom") {
			y = n.row(x, y, w, "Zoom", "", func(l *flow) {
				a, b := hold(l, "zoom", "Giữ: Wide", 30), hold(l, "zoom", "Giữ: Tele", 70)
				driving = driving || a || b
			})
		}
		if have("focus") {
			y = n.row(x, y, w, "Nét", "", func(l *flow) {
				a, b := hold(l, "focus", "Giữ: Gần", 30), hold(l, "focus", "Giữ: Xa", 70)
				driving = driving || a || b
			})
		}
		if !driving {
			n.stopDriving(n.full.cam)
		}
		if have("focus_pos") {
			y = n.row(x, y, w, "Vị trí nét", "", func(l *flow) {
				const lo, hi = 0x555, 0xF93
				v, ok := n.val(cam, "focus_pos")
				no := off || !ok || n.is(cam, "af", 1)
				t := max(0, min(1, float32(v-lo)/(hi-lo)))
				if to, moved := u.slider("full.focus_pos", l.x, l.y, 300, 34, t, no, 1./200); moved && to != t {
					n.turn(cam, "focus_pos", lo+int(to*(hi-lo)+.5))
				}
				l.x += 310
				if ok {
					l.value(strconv.Itoa(int(t*100+.5))+"%", 62)
				} else {
					l.value("–", 62)
				}
			})
		}
	case "exposure":
		y = n.row(x, y, w, "Gain", "", func(l *flow) {
			if l.button("gain-", "−", false, off) {
				n.set(cam, "gain_step", -1)
			}
			g, ok := n.val(cam, "gain")
			agc, t := n.is(cam, "agc", 1), "–"
			if agc {
				t = "AGC"
			} else if ok {
				t = strings.Replace(strconv.Itoa(g), "-", "−", 1) + " dB"
			}
			l.value(t, 70)
			if l.button("gain+", "+", false, off) {
				n.set(cam, "gain_step", 1)
			}
			if l.button("agc", "AGC", agc, off) {
				n.set(cam, "agc", b2i(!agc))
			}
		})
		note := "Bấm đúng số khẩu đang hiện trên màn hình camera. Làm ở hai độ mở khác nhau thì số khẩu trên ROP khớp với máy."
		if n.st[cam].F.Sure && n.st[cam].F.Taken == 0 {
			note = "Camera tự báo số khẩu, không cần chỉnh."
		}
		y = n.row(x, y, w, "Khẩu thật: "+n.st[cam].F.Text, note, func(l *flow) {
			for _, f := range []int{28, 32, 34, 40, 45, 48, 56, 68, 80, 96, 110} {
				if l.button("f"+strconv.Itoa(f), strconv.FormatFloat(float64(f)/10, 'f', -1, 64), false, off) {
					n.set(cam, "f_point", f)
				}
			}
			if l.button("f0", "Xóa chỉnh", false, off || n.st[cam].F.Taken == 0) {
				n.set(cam, "f_reset", 0)
			}
		})
	case "wb":
		if have("kelvin") {
			y = n.row(x, y, w, "Nhiệt màu VAR", "", func(l *flow) { kelvin(l, "kelvin_step", "kelvin") })
		}
		if have("awb_kelvin") {
			y = n.row(x, y, w, "Nhiệt màu AWB", "", func(l *flow) { kelvin(l, "awb_kelvin_step", "awb_kelvin") })
		}
		y = n.row(x, y, w, "Cân bằng tự động", "", func(l *flow) {
			if l.button("awb", "Chạy AWB", false, off) {
				n.set(cam, "awb", 0)
			}
			if l.button("abb", "Chạy ABB", false, off) {
				n.askABB(cam)
			}
		})
	case "system":
		if have("freq") {
			y = n.row(x, y, w, "Tần số hệ thống", "", func(l *flow) {
				v, ok := n.val(cam, "freq")
				u.text(l.x, l.y, 160, 34, pick([]string{"59.94 Hz", "50 Hz"}, v, ok), 15, true, cInk, left)
			})
		}
	case "stream":
		field := func(y float32, id, label string, v *string, secret bool) float32 {
			return n.row(x, y, w, label, "", func(l *flow) { u.field("full."+id, l.x, l.y, l.w-4, 34, v, "", secret, 200) })
		}
		send := func(y float32, kind string) float32 {
			return n.row(x, y, w, "", "", func(l *flow) {
				if l.button("send."+kind, "Gửi vào camera", false, off) {
					form := f.form
					form.Kind = kind
					form.Port, _ = strconv.Atoi(f.port)
					n.do(cam, func(c *Camera) error {
						err := c.cgi.setStream(form)
						if err == nil {
							n.mu.Lock()
							n.full.said = kind
							n.mu.Unlock()
						}
						return err
					})
				}
				if f.said == kind {
					l.value("Đã gửi.", 80)
				}
			})
		}
		y = n.row(x, y, w, "Ghi vào thẻ", "", func(l *flow) { startStop(l, "record", "Bắt đầu ghi", "Dừng ghi") })
		y = n.row(x, y, w, "RTMP", "", func(l *flow) { startStop(l, "rtmp", "Bắt đầu", "Dừng RTMP") })
		y = field(y, "url", "Máy chủ RTMP", &f.form.URL, false)
		y = field(y, "key", "Stream key", &f.form.Key, true)
		y = send(y, "rtmp")
		y = n.row(x, y, w, "SRT", "", func(l *flow) { startStop(l, "srt", "Bắt đầu", "Dừng SRT") })
		y = field(y, "addr", "Địa chỉ IP nhận SRT", &f.form.Addr, false)
		y = field(y, "port", "Cổng SRT", &f.port, false)
		y = field(y, "streamid", "Stream ID", &f.form.StreamID, false)
		y = n.row(x, y, w, "Mã hóa SRT", "", func(l *flow) {
			for _, o := range []Option{{0, "Không"}, {1, "AES-128"}, {3, "AES-192"}, {2, "AES-256"}} {
				if l.button("enc"+strconv.Itoa(o.V), o.Label, f.form.Encryption == o.V, false) {
					f.form.Encryption = o.V
				}
			}
		})
		y = field(y, "passphrase", "Passphrase", &f.form.Passphrase, true)
		y = send(y, "srt")
	}
	return y
}

var extraNames = map[string]string{"gain": "Gain", "kelvin": "Nhiệt màu", "awb_kelvin": "Nhiệt màu AWB", "zoom_pos": "Vị trí zoom", "focus_pos": "Vị trí nét",
	"f_no": "Số khẩu (F)", "rec": "Trạng thái ghi", "freq": "Tần số hệ thống", "preview": "Hình xem trước", "awb": "Chạy AWB", "abb": "Chạy ABB", "push_af": "One-push AF",
	"zoom": "Zoom", "focus": "Chỉnh nét", "record": "Ghi hình", "rtmp": "RTMP", "srt": "SRT", "agc": "AGC", "gain_step": "Gain từng nấc",
	"kelvin_step": "Chỉnh nhiệt màu", "awb_kelvin_step": "Chỉnh nhiệt màu AWB"}

func nameOf(id string) string {
	if s := extraNames[id]; s != "" {
		return s
	}
	if p := paramByID[id]; p != nil {
		return p.Label
	}
	return id
}

// drawReport shows what the camera itself said about every setting.
func (n *Native) drawReport(x, y, w float32) float32 {
	u, f, st := &n.ui, &n.full, n.st[n.full.cam]
	r := n.cams[f.cam].report()
	by := map[string][]Support{}
	for _, i := range r.Items {
		by[i.State] = append(by[i.State], i)
	}
	mode := "chế độ IP REMOTE"
	shutter := map[string]string{"ok": "đã kết nối", "off": "đang tắt trong Thiết lập", "connecting": "đang kết nối"}[st.P2.Link]
	if shutter == "" {
		shutter = st.P2.Error
	}
	if st.NDI {
		mode, shutter = "chế độ NDI|HX", "không dùng được khi phát NDI|HX"
	}
	model, version := r.Model, r.Version
	if model == "" {
		model = "Chưa nhận dạng"
	}
	if version == "" {
		version = "không rõ"
	}
	lines := []string{fmt.Sprintf("%s, firmware %s, %s", model, version, mode)}
	switch {
	case !st.Online:
		lines = append(lines, "Chưa kết nối được camera: "+st.Error)
	case r.Left > 0:
		lines = append(lines, fmt.Sprintf("Đang kiểm tra %d/%d", r.Total-r.Left, r.Total))
	default:
		lines = append(lines, fmt.Sprintf("Đã kiểm tra %d mục, %d mục hoạt động", r.Total, len(by["ok"])))
	}
	lines = append(lines, "Shutter: "+shutter)
	if len(st.P2.NoModes) > 0 {
		lines = append(lines, "Chế độ shutter không có: "+strings.Join(st.P2.NoModes, ", "))
	}
	y += u.para(x, y, w, "Ứng dụng tự hỏi camera từng chức năng khi vừa kết nối. Chức năng camera không có sẽ được bỏ khỏi bàn điều khiển.", 13, cSoft, left) + 8
	for _, l := range lines {
		y += u.para(x, y, w, l, 14.5, cInk, left)
	}
	y += 8
	if u.button("full.again", x, y, 120, 34, "Kiểm tra lại", false, !st.Online) {
		n.do(f.cam, (*Camera).checkAgain)
	}
	label := "Sao chép báo cáo"
	if time.Since(f.copied) < 2*time.Second {
		label = "Đã sao chép"
	}
	if u.button("full.copy", x+130, y, 160, 34, label, false, n.copyTo == nil) {
		text := strings.Join(lines, "\r\n")
		for _, s := range []string{"no", "ro", "busy"} {
			for _, i := range by[s] {
				text += fmt.Sprintf("\r\n%s %s: %s", s, i.ID, i.Error)
			}
		}
		n.copyTo(text)
		f.copied = time.Now()
	}
	y += 50
	for _, g := range []struct{ state, title string }{{"no", "Không có trên camera"}, {"ro", "Chỉ đọc được"}, {"busy", "Đang bị camera từ chối"}} {
		if len(by[g.state]) == 0 {
			continue
		}
		u.text(x, y, w, 24, fmt.Sprintf("%s (%d)", g.title, len(by[g.state])), 14, true, cInk, left)
		y += 26
		for _, i := range by[g.state] {
			t := nameOf(i.ID)
			if g.state == "busy" {
				t += " – " + i.Error
			}
			y += u.para(x+12, y, w-12, t, 13, cSoft, left)
		}
		y += 10
	}
	return y
}
