package main

import (
	"bytes"
	"fmt"
	"image"
	"image/draw"
	"image/jpeg"
	"math"
	"reflect"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
)

// Native is the app's window: it draws the panels itself and works on the cameras directly.
type Native struct {
	app *App
	ui  UI
	dpi float32

	mu      sync.Mutex // guards everything below against the goroutines that run commands
	cams    []*Camera
	st      []CamState
	last    []CamState
	strips  []*strip
	demo    bool
	lan     []string
	held    map[string]int // values being turned, shown instead of what the camera last said
	feeds   map[string]*feeder
	dirty   bool
	big     bool
	sx, sy  float32 // scroll of the rack
	split   float32 // width the user has given the rack beside the scope; 0 for automatic
	dlg     string  // "", "setup" or "full"
	ask     *question
	banner  string
	full    fullView
	setup   setupView
	scope   scopeView
	copying copyView
	copy    CopyState
	driving driving
	quit    func()
	copyTo  func(string)
	greeted bool

	hoverKnob bool // the pointer is over the knob that has the keyboard, which then takes the wheel
}

type strip struct {
	menu              string
	page              int
	iris, mped, paint bool // locks
	asleep            bool // PANEL ACTIVE switched off
	view              bool
	open              bool // the drawer with zoom, focus and presets
	store, clear      bool // the next preset key stores or empties
	pic               *image.RGBA
	trouble           string
	until             time.Time
	h                 float32
}

type question struct {
	text string
	yes  func()
}

type feeder struct {
	next *int
	busy bool
}

func newNative(a *App) *Native {
	n := &Native{app: a, dpi: 1, held: map[string]int{}, feeds: map[string]*feeder{}, dirty: true}
	n.ui.c = newCanvas(1, 1)
	n.ui.places = map[string]image.Rectangle{}
	n.scope.init()
	return n
}

func hk(cam int, id string) string { return strconv.Itoa(cam) + "/" + id }

// do runs a command in the background; a failure is shown on the panel it belongs to.
func (n *Native) do(cam int, f func(c *Camera) error) {
	if cam >= len(n.cams) {
		return
	}
	c := n.cams[cam]
	go func() {
		err := f(c)
		n.mu.Lock()
		defer n.mu.Unlock()
		if err != nil {
			n.complain(cam, err.Error())
		}
		n.dirty = true
	}()
}

func (n *Native) set(cam int, id string, v int) {
	n.do(cam, func(c *Camera) error { return c.set(id, v) })
}

func (n *Native) complain(cam int, text string) {
	if cam < len(n.strips) {
		n.strips[cam].trouble, n.strips[cam].until = text, time.Now().Add(7*time.Second)
	}
}

// turn sends a moving control's newest position, one request at a time. The camera stores settings in memory
// with limited write cycles, so an unchanged value is never repeated.
func (n *Native) turn(cam int, id string, v int) {
	k := hk(cam, id)
	if old, ok := n.held[k]; ok && old == v {
		return
	}
	n.held[k] = v
	f := n.feeds[k]
	if f == nil {
		f = &feeder{}
		n.feeds[k] = f
	}
	f.next = &v
	if f.busy {
		return
	}
	f.busy = true
	c := n.cams[cam]
	go func() {
		var sent *int
		for {
			n.mu.Lock()
			next := f.next
			f.next = nil
			if next == nil {
				f.busy = false
				n.mu.Unlock()
				time.Sleep(400 * time.Millisecond)
				n.mu.Lock()
				if !f.busy {
					delete(n.held, k)
					delete(n.feeds, k)
					n.dirty = true
				}
				n.mu.Unlock()
				return
			}
			n.mu.Unlock()
			if sent == nil || *sent != *next {
				if err := c.set(id, *next); err != nil {
					n.mu.Lock()
					n.complain(cam, err.Error())
					n.mu.Unlock()
				}
				sent = next
				time.Sleep(100 * time.Millisecond)
			}
		}
	}()
}

// val is a setting as shown: the position of a moving control first, then the camera's own answer.
func (n *Native) val(cam int, id string) (int, bool) {
	if v, ok := n.held[hk(cam, id)]; ok {
		return v, true
	}
	if !n.st[cam].Online {
		return 0, false
	}
	v, ok := n.st[cam].V[id]
	return v, ok
}

func (n *Native) is(cam int, id string, want int) bool {
	v, ok := n.val(cam, id)
	return ok && v == want
}

func (n *Native) lacks(cam int, id string) bool {
	return slices.Contains(n.st[cam].No, id) || n.st[cam].NDI && slices.Contains([]string{"rec", "record", "rtmp", "srt"}, id)
}

func (n *Native) readOnly(cam int, id string) bool { return slices.Contains(n.st[cam].RO, id) }

func (p *Param) known(v int, ok bool) bool {
	return ok && (v >= p.Min && v <= p.Max || p.Off && v == 0)
}

// show writes a raw value the way the operator knows it.
func (p *Param) show(v int, ok bool) string {
	if !p.known(v, ok) {
		return "–"
	}
	switch p.Kind {
	case "toggle":
		return []string{"Tắt", "Bật"}[v]
	case "enum":
		for _, o := range p.Opts {
			if o.V == v {
				return o.Label
			}
		}
	}
	if p.Off && v == 0 {
		return "Tắt"
	}
	x := p.Base + float64(v-p.Zero)*p.Scale
	s := strconv.FormatFloat(math.Abs(x), 'f', p.Dec, 64) + p.Unit
	if x < 0 {
		return "−" + s
	}
	if x > 0 && p.Min < p.Zero {
		return "+" + s
	}
	return s
}

func (p *Param) snap(v float64) int {
	return max(p.Min, min(p.Max, p.Min+int(math.Round((v-float64(p.Min))/float64(p.Step)))*p.Step))
}

// refresh takes the cameras' state; it reports whether anything on the panels changed.
func (n *Native) refresh() bool {
	if !n.app.mu.TryRLock() {
		return false // cameras are being changed; the panels follow when that is done
	}
	cams := n.app.cams
	demo := len(n.app.mocks) > 0
	var lan []string
	for _, l := range n.app.lan {
		lan = append(lan, "http://"+l.Addr().String())
	}
	n.app.mu.RUnlock()
	if len(cams) != len(n.cams) || len(cams) > 0 && cams[0] != n.cams[0] {
		n.cams, n.strips = slices.Clone(cams), nil
		for range cams {
			n.strips = append(n.strips, &strip{h: 1040})
		}
		n.held, n.feeds, n.last = map[string]int{}, map[string]*feeder{}, nil
		n.sx, n.sy = 0, 0
		if n.dlg == "full" || n.dlg == "copy" {
			n.dlg = ""
		}
		n.scope.camsChanged(len(cams))
	}
	n.st = n.st[:0:0]
	for i, c := range n.cams {
		var ids []string
		if s := n.strips[i]; s.menu != "" && !s.view {
			ids = n.menuPage(i)
		}
		if n.strips[i].open {
			ids = append(slices.Clone(ids), "zoom_pos", "focus_pos", "af")
		}
		if n.dlg == "full" && n.full.cam == i {
			ids = append(ids, n.full.ids()...)
		}
		n.st = append(n.st, c.snapshot(ids))
	}
	progress := n.app.copier.state()
	changed := demo != n.demo || !reflect.DeepEqual(progress, n.copy) || !slices.Equal(lan, n.lan) || !reflect.DeepEqual(n.st, n.last)
	n.demo, n.lan, n.last, n.copy = demo, lan, n.st, progress
	for _, s := range n.strips {
		if s.trouble != "" && time.Now().After(s.until) {
			s.trouble, changed = "", true
		}
	}
	return changed
}

// tick is called about twenty times a second. It returns the picture if a new one was drawn.
func (n *Native) tick(w, h int, input bool) *image.RGBA {
	n.mu.Lock()
	defer n.mu.Unlock()
	if len(n.st) != len(n.cams) || time.Since(n.ui.now) > 90*time.Millisecond || input {
		n.dirty = n.refresh() || n.dirty
	}
	if !n.greeted {
		n.greeted = true
		if len(n.cams) == 0 {
			n.openSetup()
		}
	}
	typing := n.dlg == "setup" && time.Since(n.ui.now) > 250*time.Millisecond
	dragging := n.ui.down && n.ui.active != "" && time.Since(n.ui.now) > 100*time.Millisecond // a held zoom button repeats
	if n.ui.c.img.Rect.Dx() != w || n.ui.c.img.Rect.Dy() != h {
		n.ui.c.resize(w, h)
		n.dirty = true
	}
	if !input && !n.dirty && !typing && !dragging && !n.scope.fresh {
		return nil
	}
	if len(n.st) != len(n.cams) {
		return nil // no state yet
	}
	n.dirty, n.scope.fresh = false, false
	n.frame()
	return n.ui.c.img
}

func (n *Native) frame() {
	u := &n.ui
	u.now = time.Now()
	u.places, u.order = map[string]image.Rectangle{}, u.order[:0]
	u.ox, u.oy, u.z = 0, 0, n.dpi
	u.c.clip = u.c.img.Bounds()
	W, H := float32(u.c.img.Rect.Dx())/u.z, float32(u.c.img.Rect.Dy())/u.z
	u.box(0, 0, W, H, 0, cDesk, cDesk)
	modal := n.dlg != "" || n.ask != nil || u.pop != nil
	u.blocked = modal
	pressed, released, wheel := u.pressed, u.released, u.wheel

	n.drawRack(W, H)
	n.drawTop(W)

	u.pressed, u.released, u.wheel = pressed, released, wheel
	if n.dlg != "" {
		u.box(0, 0, W, H, 0, fade(cBlack, .7), fade(cBlack, .7))
		u.blocked = n.ask != nil || u.pop != nil
		switch n.dlg {
		case "setup":
			n.drawSetup(W, H)
		case "copy":
			n.drawCopy(W, H)
		default:
			n.drawFull(W, H)
		}
	}
	if n.ask != nil {
		u.box(0, 0, W, H, 0, fade(cBlack, .6), fade(cBlack, .6))
		u.blocked = false
		n.drawQuestion(W, H)
	}
	if u.pop != nil {
		u.pressed, u.released, u.wheel = pressed, released, wheel
		u.drawPopup()
	}
	u.tab()
	if u.released {
		u.active = ""
	}
	u.pressed, u.released, u.dbl, u.wheel, u.keys, u.chars = false, false, false, 0, nil, nil
}

func (n *Native) drawTop(W float32) {
	u := &n.ui
	u.box(0, 0, W, 48, 0, cBody, cBody)
	u.text(20, 0, 200, 48, "CX350 RCP", 17, true, cInk, left)
	x := W - 16
	put := func(id, label string, on bool) bool {
		w := u.buttonW(label)
		x -= w + 8
		return u.button(id, x+8, 7, w, 33, label, on, false)
	}
	if put("top.quit", "Tắt ứng dụng", false) && n.quit != nil {
		n.ask = &question{"Tắt ứng dụng? Các máy khác đang mở trang này cũng mất điều khiển. Thông số trên camera giữ nguyên.", n.quit}
	}
	if put("top.setup", "Thiết lập camera", false) {
		n.openSetup()
	}
	if n.demo && put("top.demo", "Thoát chạy thử", false) {
		go func() { n.app.tryOut(0); n.wake() }()
	}
	if len(n.cams) > 0 {
		if put("top.big", "Phóng to", n.big) {
			n.big = !n.big
			n.sx, n.sy, n.split = 0, 0, 0
		}
		if put("top.scope", "Scope", n.scope.on) {
			n.scope.toggle(n)
		}
	}
	if len(n.lan) > 0 {
		u.text(130, 0, x-140, 48, "Từ máy khác: "+strings.Join(n.lan, " hoặc "), 13, false, cSoft, left)
	}
}

func (n *Native) wake() { n.mu.Lock(); n.dirty = true; n.mu.Unlock() }

const stripW = 324

// drawRack lays the strips side by side, scaled so that a whole one fits the window.
func (n *Native) drawRack(W, H float32) {
	u := &n.ui
	if len(n.cams) == 0 {
		return
	}
	tallest := float32(0)
	for _, s := range n.strips {
		tallest = max(tallest, s.h)
	}
	room := H - 48
	z := (room - 26) / tallest
	if n.big {
		z = max(1.15, z)
	} else {
		z = max(.68, min(1.35, z))
	}
	need := float32(len(n.cams))*(stripW+12)*z + 16
	view := W
	if n.scope.on {
		// The panels come first; the scope takes what is left, and never less than it needs to be readable.
		const scopeMin = 380
		least := stripW*z + 24
		view = min(need, max(least, W-scopeMin))
		if n.split > 0 {
			view = max(least, min(n.split, need, W-scopeMin))
		}
		n.divider(view, room, view)
	}
	func() {
		defer u.clipTo(0, 48, view, room)()
		if u.inside(0, 48, view, room) && u.wheel != 0 && !n.hoverKnob {
			if maxY := tallest*z + 22 - room; maxY > 0 && !u.shift {
				n.sy -= u.wheel * 60
			} else {
				n.sx -= u.wheel * 80
			}
		}
		n.sx = max(0, min(n.sx, need-view))
		n.sy = max(0, min(n.sy, tallest*z+22-room))
		n.hoverKnob = false
		for i := range n.cams {
			x := 12 + float32(i)*(stripW+12)*z - n.sx
			if x > view || x+stripW*z < 0 {
				continue
			}
			restore := u.at(u.X(x), u.Y(48+11-n.sy), u.z*z)
			n.drawStrip(i)
			restore()
		}
		if need > view { // more to the side: a bar to drag
			w := view * view / need
			if dx, _, on := u.drag("rack.bar", 0, H-14, view, 14, false, n.sx); on {
				n.sx = max(0, min(need-view, u.grabV+dx*need/view))
			}
			u.box(0, H-10, view, 8, 4, rgb(0x232528), rgb(0x232528))
			u.box(view*n.sx/need, H-10, w, 8, 4, rgb(0x8b8f94), rgb(0x8b8f94))
		}
		if t := tallest*z + 22; t > room {
			u.box(view-6, 48+room*n.sy/t, 4, room*room/t, 2, cEdge, cEdge)
		}
	}()
	if n.scope.on {
		n.drawScope(view+6, 48, W-view-6, room)
	}
}

// divider is the bar between the panels and the scope: drag it, or double-click it for the automatic place.
func (n *Native) divider(x, room, view float32) {
	u := &n.ui
	dx, _, on := u.drag("divider", x-3, 48, 12, room, false, view)
	hot := on || u.inside(x-3, 48, 12, room)
	if on && dx != 0 {
		n.split = u.grabV + dx
	}
	if hot && u.dbl {
		n.split = 0
	}
	col := cEdge
	if hot {
		col = cOrange
	}
	u.box(x+2, 56, 3, room-16, 1.5, col, col)
}

type lcdMenu struct {
	id, key, title string
	groups         []string
}

var lcdMenus = []lcdMenu{
	{"lens", "LENS", "LENS / EXPOSURE", []string{"lens", "exposure"}},
	{"chroma", "MATRIX", "MATRIX", []string{"chroma"}},
	{"cc", "COLOR", "COLOR CORRECTION", []string{"cc"}},
	{"detail", "DETAIL", "DETAIL", []string{"detail"}},
	{"gamma", "GAMMA", "GAMMA", []string{"gamma"}},
	{"knee", "KNEE", "KNEE / CLIP", []string{"knee"}},
	{"wb", "W.BAL", "WHITE BALANCE", []string{"wb", "level"}},
}

var homeKnobs = []string{"gamma", "black_gamma", "knee_point", "clip_level"}

func (n *Native) menuIDs(cam int, menu string) (ids []string) {
	for _, m := range lcdMenus {
		if m.id != menu {
			continue
		}
		for i := range params {
			p := &params[i]
			if slices.Contains(m.groups, p.Group) && !p.Read && !slices.Contains([]string{"wb", "iris", "iris_auto"}, p.ID) &&
				(cam >= len(n.st) || !n.lacks(cam, p.ID)) {
				ids = append(ids, p.ID)
			}
		}
	}
	return ids
}

func (n *Native) menuPage(cam int) []string {
	s := n.strips[cam]
	if s.menu == "" {
		var ids []string
		for _, id := range homeKnobs {
			if !n.lacks(cam, id) {
				ids = append(ids, id)
			}
		}
		return ids
	}
	ids := n.menuIDs(cam, s.menu)
	if s.page*4 >= len(ids) {
		s.page = 0
	}
	return ids[min(len(ids), s.page*4):min(len(ids), s.page*4+4)]
}

// knob is a rotary control for one setting: drag up or down, arrow keys, or the wheel once it has been clicked.
func (n *Native) knob(cam int, where, id string, cx, cy, r float32, off bool, ring rgba) {
	u, p := &n.ui, paramByID[id]
	name := hk(cam, where)
	v, ok := n.val(cam, id)
	known := p.known(v, ok)
	off = off || !ok
	cur := v
	if !known || p.Off && v == 0 {
		cur = p.Zero
	}
	_, _, on := u.drag(name, cx-r, cy-r, 2*r, 2*r, off, float32(cur))
	if on {
		steps := float32(p.Max-p.Min) / float32(p.Step)
		px := max(1, min(22, 220/steps))
		if u.shift {
			px *= 4
		}
		dx, dy := (u.mx-u.grab.x)/n.dpi, (u.my-u.grab.y)/n.dpi
		if to := p.snap(float64(u.grabV) + float64((dx-dy)/px)*float64(p.Step)); to != cur && (dx != 0 || dy != 0) {
			n.turn(cam, id, to)
		}
	}
	hover := u.inside(cx-r, cy-r, 2*r, 2*r)
	n.hoverKnob = n.hoverKnob || hover && u.focus == name
	if hover && u.dbl && !off && p.Min < p.Zero {
		n.turn(cam, id, p.Zero)
	} else if d := u.steps(name, off, hover); d != 0 {
		n.turn(cam, id, p.snap(float64(cur+d*p.Step)))
	}
	v, ok = n.val(cam, id)
	u.drawKnob(cx, cy, r, float32(v-p.Min)/float32(p.Max-p.Min), known, off, ring)
	if u.focus == name && !u.blocked && !off {
		u.c.ringAt(u.X(cx), u.Y(cy), (r+2.5)*u.z, max(1, 1.4*u.z), fade(cWhite, .75))
	}
}

func (c *Canvas) ringAt(x, y, r, w float32, col rgba) {
	const n = 48
	pts := make([]point, 0, 2*n+2)
	for i := 0; i <= n; i++ {
		s, k := math.Sincos(2 * math.Pi * float64(i) / n)
		pts = append(pts, point{x + r*float32(s), y - r*float32(k)})
	}
	for i := n; i >= 0; i-- {
		s, k := math.Sincos(2 * math.Pi * float64(i) / n)
		pts = append(pts, point{x + (r-w)*float32(s), y - (r-w)*float32(k)})
	}
	c.poly(pts, col)
}

// readout is a display with its own name in the corner.
func (n *Native) readout(x, y, w, h float32, name, value string) {
	u := &n.ui
	u.box(x-1, y-1, w+2, h+2, 4, rgb(0x3b3d40), rgb(0x3b3d40))
	u.box(x, y, w, h, 3, cWell, cWell)
	u.text(x+3, y+2, w-6, 12, name, 9.5, true, cSoft, centre)
	u.text(x+4, y+12, w-8, h-13, value, 17, true, cSeg, centre)
}

// stepper is − display +. It returns the direction pressed.
func (n *Native) stepper(id string, x, y, w, h float32, name, value string, off bool) int {
	u, d := &n.ui, 0
	if u.cap(id+".-", x, y, 30, h, "−", 18, false, off, cOrange) {
		d = -1
	}
	n.readout(x+34, y, w-68, h, name, value)
	if u.cap(id+".+", x+w-30, y, 30, h, "+", 18, false, off, cOrange) {
		d = 1
	}
	return d
}

func percent(v int, ok bool) string {
	if !ok {
		return "–"
	}
	return strconv.Itoa(int(math.Round(float64(v)/10.23))) + "%"
}

var wbNames = []string{"ATW", "A", "B", "VAR", "3200K", "5600K"}

func pick(list []string, v int, ok bool) string {
	if !ok || v < 0 || v >= len(list) {
		return "–"
	}
	return list[v]
}

func (n *Native) drawStrip(cam int) {
	u, s, c := &n.ui, n.strips[cam], n.st[cam]
	on, p2 := c.Online, c.P2.Link == "ok"
	idle := !on || s.asleep
	paint := idle || s.paint
	k := func(id string) string { return hk(cam, id) }
	is := func(id string) bool { return n.is(cam, id, 1) }
	hide := func(id string) bool { return n.lacks(cam, id) || n.readOnly(cam, id) }
	flip := func(id string) {
		v := 1
		if is(id) {
			v = 0
		}
		n.set(cam, id, v)
	}

	u.box(-1, -1, stripW+2, s.h+2, 6, rgb(0x3a3c3f), rgb(0x3a3c3f))
	u.box(0, 0, stripW, s.h, 5, cBody, cBody)
	u.box(stripW/2-11, 4, 22, 7, 3.5, cDesk, cDesk)
	y := float32(14)

	// name and lamps
	x := float32(stripW - 12)
	for _, l := range []struct {
		text, id string
		col      rgba
	}{{"PVW", "tally_g", cGreen}, {"ON AIR", "tally_r", cRed}, {"REC", "rec", cRed}} {
		if n.lacks(cam, l.id) {
			continue
		}
		w := u.width(l.text, 11, true) + 14
		x -= w
		bg, ink := rgb(0x2b2d30), rgb(0x777b80)
		if is(l.id) {
			bg, ink = l.col, cWhite
		}
		u.box(x, y+4, w, 19, 3, bg, bg)
		u.text(x, y+4, w, 19, l.text, 11, true, ink, centre)
		x -= 6
	}
	u.text(12, y, x-16, 27, c.Name, 16, true, cInk, left)
	y += 31

	metal := func(h float32) { u.box(0, y, stripW, h, 0, cMetal1, cMetal2) }
	// cell gives the place of key i in a row of n keys
	cell := func(i, n int, x, w float32) (float32, float32) {
		kw := (w - 4*float32(n-1)) / float32(n)
		return x + float32(i%n)*(kw+4), kw
	}

	// function keys
	type fkey struct {
		id, label string
		on, off   bool
		lamp      rgba
		act       func()
	}
	var keys []fkey
	add := func(show bool, f fkey) {
		if show {
			keys = append(keys, f)
		}
	}
	add(!hide("bars"), fkey{"bars", "BARS", is("bars"), idle, cOrange, func() { flip("bars") }})
	add(!hide("tally_r"), fkey{"tally_r", "TALLY R", is("tally_r"), !on, cRed, func() { flip("tally_r") }})
	add(!hide("tally_g"), fkey{"tally_g", "TALLY G", is("tally_g"), !on, cGreen, func() { flip("tally_g") }})
	add(!hide("af"), fkey{"af", "AF", is("af"), idle, cGreen, func() { flip("af") }})
	add(true, fkey{"full", "SET UP", false, false, cOrange, func() { n.openFull(cam, "lens") }})
	add(!hide("awb"), fkey{"awb", "WHITE", false, paint, cOrange, func() { n.set(cam, "awb", 0) }})
	add(!hide("abb"), fkey{"abb", "BLACK", false, paint, cOrange, func() { n.askABB(cam) }})
	for _, m := range lcdMenus {
		add(len(n.menuIDs(cam, m.id)) > 0, fkey{"menu." + m.id, m.key, s.menu == m.id, false, cGreen, func() { s.menu, s.page, s.view = m.id, 0, false }})
	}
	add(!n.lacks(cam, "preview"), fkey{"view", "PREVIEW", s.view, false, cGreen, func() { n.preview(cam) }})
	rows := (len(keys) + 4) / 5
	h := float32(rows)*32 + 9
	metal(h)
	for i, f := range keys {
		kx, kw := cell(i, 5, 10, stripW-20)
		if u.cap(k(f.id), kx, y+7+float32(i/5)*32, kw, 27, f.label, 11, f.on, f.off, f.lamp) {
			f.act()
		}
	}
	y += h

	// screen and its four knobs
	ids := n.menuPage(cam)
	n.drawLCD(cam, 10, y+8, stripW-20, 156, ids)
	y += 172
	for i, id := range ids {
		if n.lacks(cam, id) || n.readOnly(cam, id) {
			continue
		}
		cw := float32(stripW-28) / 4
		n.knob(cam, "lcd"+strconv.Itoa(i), id, 14+cw*(float32(i)+.5), y+23, 22, paint, rgb(0x26282b))
	}
	y += 51
	pages := 1
	if s.menu != "" {
		pages = (len(n.menuIDs(cam, s.menu)) + 3) / 4
	}
	for i, f := range []fkey{
		{"exit", "EXIT", false, false, cOrange, func() { s.menu, s.page, s.view = "", 0, false }},
		{"page-", "PAGE −", false, s.page == 0, cOrange, func() { s.page-- }},
		{"page+", "PAGE +", false, s.page+1 >= pages, cOrange, func() { s.page++ }},
	} {
		kx, kw := cell(i, 3, 10, stripW-20)
		if u.cap(k(f.id), kx, y, kw, 27, f.label, 11, false, f.off, f.lamp) {
			f.act()
		}
	}
	y += 35

	// scene files
	if !hide("scene") {
		metal(41)
		u.text(10, y+7, 42, 27, "SCENE", 10.5, true, cInk, left)
		for i := range 6 {
			kx, kw := cell(i, 6, 54, stripW-64)
			if u.cap(k("scene")+strconv.Itoa(i), kx, y+7, kw, 27, strconv.Itoa(i+1), 11, n.is(cam, "scene", i), paint, cOrange) {
				n.set(cam, "scene", i)
			}
		}
		y += 41
	}

	// paint knobs
	metal(150)
	u.box(247, y+8, 1, 134, 0, fade(cWhite, .4), fade(cWhite, .4))
	for row, r := range []struct {
		name string
		pots [4]string
	}{{"GAIN", [4]string{"r_gain", "", "b_gain", "m_detail"}}, {"BLACK", [4]string{"r_ped", "g_ped", "b_ped", "chroma"}}} {
		ry := y + 6 + float32(row)*70
		u.text(10, ry, 40, 48, r.name, 10.5, true, cInk, left)
		for i, id := range r.pots {
			cx := []float32{80, 146, 212, 285}[i]
			if id == "" {
				if u.cap(k("zero"), cx-17, ry+11, 34, 27, "0", 11, false, paint, cOrange) {
					n.do(cam, func(c *Camera) error {
						if err := c.set("r_gain", paramByID["r_gain"].Zero); err != nil {
							return err
						}
						return c.set("b_gain", paramByID["b_gain"].Zero)
					})
				}
				continue
			}
			if hide(id) {
				continue
			}
			ring := []rgba{cRed, cGreen, cBlue, rgb(0x26282b)}[i]
			n.knob(cam, id, id, cx, ry+24, 22, paint, ring)
			n.potValue(cam, id, [][4]string{{"R", "", "B", "DTL"}, {"R", "G", "B", "CHR"}}[row][i], cx, ry+49)
		}
	}
	y += 150

	// gain
	gx := float32(10)
	if !n.lacks(cam, "nd") {
		nd, ok := n.val(cam, "nd")
		n.readout(10, y+8, 78, 42, "ND", pick([]string{"CLEAR", "1/4", "1/16", "1/64"}, nd, ok))
		gx = 96
	}
	gain := "–"
	if g, ok := n.val(cam, "gain"); is("agc") {
		gain = "AGC"
	} else if ok {
		gain = strings.Replace(strconv.Itoa(g), "-", "−", 1) + " dB"
	}
	if d := n.stepper(k("gain"), gx, y+8, stripW-10-gx, 42, "M.GAIN", gain, idle); d != 0 {
		n.set(cam, "gain_step", d)
	}
	y += 57
	for i, db := range []int{-3, 0, 6, 12, 18} {
		kx, kw := cell(i, 6, 10, stripW-20)
		if u.cap(k("gain")+strconv.Itoa(db), kx, y, kw, 27, strings.Replace(strconv.Itoa(db), "-", "−", 1)+" dB", 11, !is("agc") && n.is(cam, "gain", db), idle, cOrange) {
			n.set(cam, "gain", db)
		}
	}
	kx, kw := cell(5, 6, 10, stripW-20)
	if u.cap(k("agc"), kx, y, kw, 27, "AGC", 11, is("agc"), idle, cGreen) {
		flip("agc")
	}
	y += 35

	// shutter and white balance
	h = 90
	if !c.NDI {
		h += 32
	}
	metal(h)
	wx, ww := float32(10), float32(stripW-20)
	if !c.NDI {
		shutter := "–"
		if p2 && c.P2.Shutter != "" {
			shutter = c.P2.Shutter
		}
		if d := n.stepper(k("shutter"), 10, y+7, 148, 42, "SHUTTER", shutter, !p2 || s.asleep); d != 0 {
			n.do(cam, func(c *Camera) error { return c.shutter("", d) })
		}
		wx, ww = 166, 148
	}
	kelvin := "–"
	if v, ok := n.val(cam, "kelvin"); ok && v > 0 {
		kelvin = strconv.Itoa(v) + " K"
	} else if ok {
		kelvin = "AUTO"
	}
	if d := n.stepper(k("kelvin"), wx, y+7, ww, 42, "W.BAL", kelvin, paint || !n.is(cam, "wb", 3)); d != 0 {
		n.set(cam, "kelvin_step", d)
	}
	ky := y + 56
	if !c.NDI {
		u.text(10, ky, 42, 27, "SHUT", 10.5, true, cInk, left)
		modes := [][2]string{{"OFF", "OFF"}, {"FIX", "FIX"}, {"SYNC", "SyncScan"}, {"SLOW", "SLOW"}, {"AUTO", "AUTO"}}
		for i, m := range modes {
			if slices.Contains(c.P2.NoModes, m[1]) {
				continue
			}
			kx, kw := cell(i, 5, 54, stripW-64)
			if u.cap(k("mode.")+m[1], kx, ky, kw, 27, m[0], 11, p2 && c.P2.Mode == m[1], !p2 || s.asleep, cOrange) {
				n.do(cam, func(c *Camera) error { return c.shutter(m[1], 0) })
			}
		}
		ky += 32
	}
	u.text(10, ky, 42, 27, "W.BAL", 10.5, true, cInk, left)
	for i, l := range []string{"ATW", "A", "B", "VAR", "3.2K", "5.6K"} {
		kx, kw := cell(i, 6, 54, stripW-64)
		if u.cap(k("wb")+strconv.Itoa(i), kx, ky, kw, 27, l, 11, n.is(cam, "wb", i), paint, cOrange) {
			n.set(cam, "wb", i)
		}
	}
	y += h

	// iris
	iris, ok := n.val(cam, "iris")
	noIris := idle || s.iris || !ok || !n.is(cam, "iris_auto", 0)
	if d := n.stepper(k("iris"), 10, y+9, 178, 42, "IRIS", n.fnumber(cam, iris, ok), noIris); d != 0 {
		n.turn(cam, "iris", max(0, min(1023, iris+d*10)))
	}
	if !hide("m_ped") {
		n.knob(cam, "m_ped", "m_ped", 53, y+83, 22, idle || s.mped, rgb(0x26282b))
		n.potValue(cam, "m_ped", "M.PED", 53, y+108)
	}
	if u.cap(k("iris_auto"), 102, y+64, 86, 44, "AUTO\nIRIS", 11, is("iris_auto"), idle || s.iris, cGreen) {
		flip("iris_auto")
	}
	u.box(10, y+139, 70, 1, 0, fade(cWhite, .5), fade(cWhite, .5))
	u.box(118, y+139, 70, 1, 0, fade(cWhite, .5), fade(cWhite, .5))
	u.text(80, y+130, 38, 18, "LOCK", 10.5, true, cInk, centre)
	for i, l := range []struct {
		name string
		v    *bool
	}{{"IRIS", &s.iris}, {"M.PED", &s.mped}, {"PAINT", &s.paint}} {
		kx, kw := cell(i, 3, 10, 178)
		if u.cap(k("lock.")+l.name, kx, y+152, kw, 27, l.name, 11, *l.v, false, cRed) {
			*l.v = !*l.v
		}
	}
	if u.cap(k("active"), 10, y+189, 178, 29, "PANEL ACTIVE", 11, !s.asleep, false, cGreen) {
		s.asleep = !s.asleep
	}
	n.drawStick(cam, 198, y+9, 116, 209, iris, ok, noIris)
	y += 228
	y = n.drawDrawer(cam, y)
	u.box(stripW/2-11, y+3, 22, 7, 3.5, cDesk, cDesk)
	y += 14
	if s.h != y {
		s.h = y
		n.dirty = true
	}
}

func (n *Native) potValue(cam int, id, name string, cx, y float32) {
	u := &n.ui
	v, ok := n.val(cam, id)
	u.box(cx-29, y, 58, 17, 2, cWell, cWell)
	nw := u.width(name, 10, true)
	u.text(cx-25, y, nw, 17, name, 10, true, cSoft, left)
	u.text(cx-22+nw, y, 47-nw, 17, paramByID[id].show(v, ok), 12, false, cSeg, right)
}

// drawStick is the iris lever: a bolted plate with a round head between open and closed.
func (n *Native) drawStick(cam int, x, y, w, h float32, v int, ok, off bool) {
	u := &n.ui
	u.box(x-1, y-1, w+2, h+2, 6, rgb(0x54575b), rgb(0x54575b))
	u.box(x, y, w, h, 5, rgb(0x2c2e31), cDark)
	for _, p := range [][2]float32{{9, 9}, {w - 9, 9}, {9, h - 9}, {w - 9, h - 9}} {
		u.c.disc(u.X(x+p[0]), u.Y(y+p[1]), 4*u.z, rgb(0x8c9094), rgb(0x3b3d40))
	}
	u.text(x, y+2, w, 14, "OPEN", 11, true, cInk, centre)
	u.text(x, y+h-16, w, 14, "CLOSE", 11, true, cInk, centre)
	u.box(x+w/2-8, y+19, 16, h-38, 3, cBlack, cBlack)
	const r = 32
	top, span := y+20+r, h-40-2*r
	id := hk(cam, "stick")
	_, _, on := u.drag(id, x+8, y+18, w-16, h-36, off, float32(v))
	if on {
		if u.pressed { // a press beside the head does not make the iris jump
			hy := top + span*(1-float32(v)/1023)
			if float32(math.Abs(float64((u.my-u.Y(hy))/u.z))) > r {
				u.active = ""
			}
		}
		if dy := (u.my - u.grab.y) / u.z; u.active == id && dy != 0 {
			n.turn(cam, "iris", max(0, min(1023, int(u.grabV-dy/span*1023+.5))))
		}
	}
	hover := u.inside(x+8, y+18, w-16, h-36)
	n.hoverKnob = n.hoverKnob || hover && u.focus == id
	if d := u.steps(id, off, hover); d != 0 {
		n.turn(cam, "iris", max(0, min(1023, v+d*5)))
	}
	v, ok = n.val(cam, "iris")
	if !ok {
		v = 512
	}
	cx, cy, z := u.X(x+w/2), u.Y(top+span*(1-float32(v)/1023)), u.z
	c := u.c
	c.disc(cx, cy+5*z, (r+2)*z, fade(cBlack, .55), fade(cBlack, .55))
	c.disc(cx, cy, r*z, dim(rgb(0x2a2b2e), off), dim(rgb(0x0b0b0c), off))
	c.disc(cx, cy, 20*z, dim(rgb(0xe4e6e8), off), dim(rgb(0xb4b8bc), off))
	c.disc(cx, cy, 18*z, dim(rgb(0x4a4d51), off), dim(rgb(0x34363a), off))
	c.disc(cx, cy, 9*z, dim(rgb(0xb5b9bd), off), dim(rgb(0x8f9397), off))
	c.disc(cx, cy, 6*z, rgb(0x0c0c0d), rgb(0x0c0c0d))
}

func (n *Native) drawLCD(cam int, x, y, w, h float32, ids []string) {
	u, s, c := &n.ui, n.strips[cam], n.st[cam]
	u.box(x-3, y-4, w+6, h+8, 6, rgb(0x45484c), rgb(0x45484c))
	u.box(x-2, y-3, w+4, h+6, 5, cBlack, cBlack)
	x, w = x+3, w-6
	u.box(x, y, w, h, 2, cLCD, cLCD)
	defer u.clipTo(x, y, w, h)()
	u.box(x, y, w, 22, 0, rgb(0x15313d), rgb(0x15313d))
	title, info := "STATUS", c.Host
	switch {
	case s.menu != "":
		for _, m := range lcdMenus {
			if m.id == s.menu {
				title = m.title
			}
		}
		info = fmt.Sprintf("%d/%d", s.page+1, (len(n.menuIDs(cam, s.menu))+3)/4)
	case !c.Online && c.Error != "":
		info += " mất kết nối"
	case !c.Online:
		info += " đang kết nối"
	case c.Left > 0:
		info += fmt.Sprintf(" kiểm tra %d/%d", len(allIDs)-c.Left, len(allIDs))
	case c.NDI:
		info += " NDI|HX"
	}
	tw := u.width(title, 12, true)
	u.text(x+8, y, tw, 22, title, 12, true, cLCDInk, left)
	u.text(x+16+tw, y, w-24-tw, 22, info, 11.5, false, cLCDDim, right)
	qy, qh := y+24, h-24
	if s.menu == "" {
		iris, ok := n.val(cam, "iris")
		f := n.fnumber(cam, iris, ok)
		gain := "–"
		if g, ok := n.val(cam, "gain"); n.is(cam, "agc", 1) {
			gain = "AGC"
		} else if ok {
			gain = strings.Replace(strconv.Itoa(g), "-", "−", 1) + " dB"
		}
		wb, wok := n.val(cam, "wb")
		nd, nok := n.val(cam, "nd")
		kel := "–"
		if v, ok := n.val(cam, "kelvin"); ok && v > 0 {
			kel = strconv.Itoa(v) + " K"
		} else if ok {
			kel = "AUTO"
		}
		cells := [][2]string{{"IRIS", f}, {"GAIN", gain}}
		if !c.NDI {
			sh := "–"
			if c.P2.Link == "ok" && c.P2.Shutter != "" {
				sh = c.P2.Shutter
			}
			cells = append(cells, [2]string{"SHUTTER", sh})
		}
		cells = append(cells, [2]string{"WB", pick(wbNames, wb, wok)})
		if !n.lacks(cam, "nd") {
			cells = append(cells, [2]string{"ND", pick([]string{"CLEAR", "1/4", "1/16", "1/64"}, nd, nok)})
		}
		cells = append(cells, [2]string{"TEMP", kel})
		for i, cell := range cells {
			cx, cy := x+8+float32(i%2)*(w/2), y+26+float32(i/2)*24
			u.text(cx, cy, 58, 22, cell[0], 11.5, false, cLCDDim, left)
			u.text(cx+50, cy, w/2-66, 22, cell[1], 16, true, cLCDInk, right)
		}
		qy, qh = y+h-54, 54
	}
	u.box(x, qy, w, 1, 0, rgb(0x24485a), rgb(0x24485a))
	cw := w / 4
	for i, id := range ids {
		cx := x + cw*float32(i)
		if i > 0 {
			u.box(cx, qy, 1, qh, 0, rgb(0x24485a), rgb(0x24485a))
		}
		p := paramByID[id]
		v, ok := n.val(cam, id)
		ls := u.wrap(p.Label, cw-6, 10.5, false)
		for j, l := range ls[:min(len(ls), 4)] {
			if s.menu == "" && j > 1 {
				break
			}
			u.text(cx+2, qy+2+float32(j)*12.5, cw-4, 13, l, 10.5, false, cLCDDim, centre)
		}
		size := float32(14)
		vy := qy + qh - 24
		if s.menu != "" {
			size, vy = 17, qy+qh-52
		}
		u.text(cx+2, vy, cw-4, size*1.2, p.show(v, ok), size, true, cLCDInk, centre)
		if p.known(v, ok) {
			t := max(0, float32(v-p.Min)/float32(p.Max-p.Min))
			u.box(cx+5, qy+qh-6, cw-10, 3, 0, rgb(0x24485a), rgb(0x24485a))
			u.box(cx+5, qy+qh-6, (cw-10)*t, 3, 0, cOrange, cOrange)
		}
	}
	if s.view {
		u.box(x, y, w, h, 0, cBlack, cBlack)
		if s.pic != nil {
			u.c.picture(s.pic, u.X(x), u.Y(y), w*u.z, h*u.z)
		}
	}
	text := s.trouble
	if text == "" {
		text = c.Lens.Error
	}
	if text == "" {
		text = c.Error
	}
	if text == "" {
		text = c.P2.Error
	}
	if text != "" {
		ls := u.wrap(text, w-16, 11.5, false)
		ls = ls[:min(len(ls), 5)]
		mh := float32(len(ls))*15 + 8
		u.box(x, y+h-mh, w, mh, 0, fade(rgb(0x7c2119), .95), fade(rgb(0x7c2119), .95))
		for i, l := range ls {
			u.text(x+8, y+h-mh+4+float32(i)*15, w-16, 15, l, 11.5, false, cWhite, left)
		}
	}
}

func (n *Native) askABB(cam int) {
	n.ask = &question{"Chạy ABB trên " + n.st[cam].Name + "? Iris sẽ đóng trong lúc chạy nên hình tối đi. Không bấm khi đang lên hình.",
		func() { n.set(cam, "abb", 0) }}
}

func (n *Native) drawQuestion(W, H float32) {
	u, q := &n.ui, n.ask
	w := float32(440)
	h := float32(len(u.wrap(q.text, w-48, 15, false)))*21 + 104
	x, y := (W-w)/2, (H-h)/2
	u.box(x, y, w, h, 8, cSheet, cSheet)
	u.para(x+24, y+22, w-48, q.text, 15, cInk, left)
	yes := u.button("ask.yes", x+24, y+h-54, 120, 34, "Đồng ý", true, false)
	no := u.button("ask.no", x+154, y+h-54, 100, 34, "Hủy", false, false)
	for _, k := range u.keys {
		yes, no = yes || k == keyEnter, no || k == keyEsc
	}
	if yes || no {
		n.ask = nil
		if yes {
			q.yes()
		}
	}
}

// preview switches the camera's still pictures on the panel's screen on or off.
func (n *Native) preview(cam int) {
	s, c := n.strips[cam], n.cams[cam]
	s.view, s.pic = !s.view, nil
	if !s.view {
		return
	}
	go func() {
		for {
			b, err := c.preview()
			var pic *image.RGBA
			if err == nil {
				pic, err = toRGBA(b)
			}
			n.mu.Lock()
			going := s.view && cam < len(n.strips) && n.strips[cam] == s
			if going && err != nil {
				s.view, going = false, false
				n.complain(cam, "Camera không gửi hình xem trước. Chức năng này cần firmware 7.00 trở lên.")
			}
			if going {
				s.pic = pic
			}
			n.dirty = true
			n.mu.Unlock()
			if !going {
				return
			}
			time.Sleep(time.Second)
		}
	}()
}

func toRGBA(b []byte) (*image.RGBA, error) {
	img, _, err := image.Decode(bytes.NewReader(b))
	if err != nil {
		return nil, err
	}
	out := image.NewRGBA(image.Rect(0, 0, img.Bounds().Dx(), img.Bounds().Dy()))
	draw.Draw(out, out.Rect, img, img.Bounds().Min, draw.Src)
	return out, nil
}

var _ = jpeg.DefaultQuality // registers the decoder
