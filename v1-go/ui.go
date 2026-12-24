package main

import (
	"image"
	"math"
	"strings"
	"time"
)

// Colours follow the camera maker's hardware ROP, as on the web page.
var (
	cDesk, cBody, cMetal1, cMetal2 = rgb(0x0c0d0e), rgb(0x1b1c1e), rgb(0x686b6f), rgb(0x57595d)
	cWell, cInk, cSoft, cBlack     = rgb(0x08090a), rgb(0xf4f4f2), rgb(0xc2c5c8), rgb(0x000000)
	cOrange, cGreen, cRed, cBlue   = rgb(0xff7a26), rgb(0x3ccb7c), rgb(0xd5301f), rgb(0x2f8be0)
	cLCD, cLCDInk, cLCDDim, cSeg   = rgb(0x0b1a22), rgb(0xd9f1f5), rgb(0x86a9b3), rgb(0xffb14a)
	cCap1, cCap2, cDark, cSheet    = rgb(0xe6e8ea), rgb(0xb4b8bc), rgb(0x17181a), rgb(0x35383b)
	cBtn, cEdge, cBad, cWhite      = rgb(0x44474b), rgb(0x505357), rgb(0xffb1a8), rgb(0xffffff)
)

// Keys with a meaning of their own, by their Windows codes.
const (
	keyPgUp, keyPgDn, keyEnd, keyHome   = 0x21, 0x22, 0x23, 0x24
	keyLeft, keyUp, keyRight, keyDown   = 0x25, 0x26, 0x27, 0x28
	keyDelete, keyTab, keyEnter, keyEsc = 0x2E, 9, 13, 27
	left, centre, right                 = 0, 1, 2
	keyBackspace, ctrlA, ctrlC, ctrlV   = 8, 1, 3, 22
)

// UI is an immediate-mode toolkit: every frame draws the controls and answers whether they were used.
// Positions are in design units, placed on the canvas by ox, oy and the zoom z.
type UI struct {
	c         *Canvas
	ox, oy, z float32

	mx, my                 float32 // mouse, in pixels
	down                   bool    // button held
	pressed, released, dbl bool    // events of this frame
	wheel                  float32
	shift                  bool
	keys                   []int
	chars                  []rune
	active, focus          string // control being dragged; control with the keyboard
	blocked                bool   // a dialog above takes all input
	grab                   point
	grabV                  float32
	caret                  int
	all                    bool // the whole text is selected
	places                 map[string]image.Rectangle
	order                  []string // text fields, for the Tab key
	paste                  func() string
	pop                    *popup
	now                    time.Time
}

type popup struct {
	id     string
	r      image.Rectangle
	z      float32
	items  []option
	scroll float32
	pick   func(string)
	fresh  bool
}

type option struct{ value, label string } // an empty value is a heading

func (u *UI) at(ox, oy, z float32) (restore func()) {
	a, b, c := u.ox, u.oy, u.z
	u.ox, u.oy, u.z = ox, oy, z
	return func() { u.ox, u.oy, u.z = a, b, c }
}

func (u *UI) X(x float32) float32 { return u.ox + x*u.z }
func (u *UI) Y(y float32) float32 { return u.oy + y*u.z }

func (u *UI) box(x, y, w, h, r float32, top, bottom rgba) {
	if r == 0 {
		u.c.fill(u.X(x), u.Y(y), w*u.z, h*u.z, top, bottom)
		return
	}
	u.c.round(u.X(x), u.Y(y), w*u.z, h*u.z, r*u.z, top, bottom)
}

func (u *UI) line(x0, y0, x1, y1, w float32, col rgba) {
	u.c.line(u.X(x0), u.Y(y0), u.X(x1), u.Y(y1), max(1, w*u.z), col)
}

func (u *UI) width(s string, size float32, bold bool) float32 {
	return u.c.width(s, size*u.z, bold) / u.z
}

// text writes one line centred vertically in a box, shrinking it if it does not fit.
func (u *UI) text(x, y, w, h float32, s string, size float32, bold bool, col rgba, align int) {
	if tw := u.width(s, size, bold); tw > w && w > 0 {
		size = max(size*.6, size*w/tw)
	}
	tw := u.width(s, size, bold)
	switch align {
	case centre:
		x += (w - tw) / 2
	case right:
		x += w - tw
	}
	u.c.text(u.X(x), u.Y(y+h/2+size*.36), s, size*u.z, bold, col)
}

// wrap breaks a text into lines no wider than w.
func (u *UI) wrap(s string, w, size float32, bold bool) (out []string) {
	for _, para := range strings.Split(s, "\n") {
		line := ""
		for _, word := range strings.Fields(para) {
			next := strings.TrimSpace(line + " " + word)
			if line != "" && u.width(next, size, bold) > w {
				out = append(out, line)
				next = word
			}
			line = next
		}
		out = append(out, line)
	}
	return out
}

// para writes a wrapped text and returns its height.
func (u *UI) para(x, y, w float32, s string, size float32, col rgba, align int) float32 {
	lines := u.wrap(s, w, size, false)
	for i, l := range lines {
		u.text(x, y+float32(i)*size*1.4, w, size*1.4, l, size, false, col, align)
	}
	return float32(len(lines)) * size * 1.4
}

func (u *UI) rect(x, y, w, h float32) image.Rectangle {
	return image.Rect(round(u.X(x)), round(u.Y(y)), round(u.X(x+w)), round(u.Y(y+h)))
}

// clipTo limits drawing and input to a box.
func (u *UI) clipTo(x, y, w, h float32) (restore func()) {
	old := u.c.clip
	u.c.clip = old.Intersect(u.rect(x, y, w, h))
	return func() { u.c.clip = old }
}

func (u *UI) inside(x, y, w, h float32) bool {
	p := image.Pt(int(u.mx), int(u.my))
	return !u.blocked && p.In(u.rect(x, y, w, h).Intersect(u.c.clip))
}

func (u *UI) place(id string, x, y, w, h float32) {
	u.places[id] = u.rect(x, y, w, h).Intersect(u.c.clip)
}

// click handles the mouse for a button and reports a completed click.
func (u *UI) click(id string, x, y, w, h float32, off bool) bool {
	u.place(id, x, y, w, h)
	if off {
		if u.active == id {
			u.active = ""
		}
		return false
	}
	hit := u.inside(x, y, w, h)
	if hit && u.pressed {
		u.active, u.focus = id, id
	}
	return hit && u.released && u.active == id
}

func dim(c rgba, off bool) rgba {
	if off {
		return mix(c, rgb(0x2c2e31), .62)
	}
	return c
}

// cap draws a panel key: one cap with its name on it, lit as a whole. lamp is the colour when on.
func (u *UI) cap(id string, x, y, w, h float32, label string, size float32, on, off bool, lamp rgba) bool {
	hit := u.click(id, x, y, w, h, off)
	top, bottom, ink := cCap1, cCap2, cDark
	if on {
		top, bottom, ink = mix(lamp, cWhite, .18), lamp, rgb(0x1c0b00)
		if lamp == cRed {
			ink = cWhite
		}
		u.c.round(u.X(x-2.5), u.Y(y-2.5), (w+5)*u.z, (h+5)*u.z, 5*u.z, fade(lamp, .35), fade(lamp, .35))
	}
	if u.active == id && u.down {
		top, bottom = bottom, top
	} else if !off && u.inside(x, y, w, h) {
		top = mix(top, cWhite, .5)
	}
	u.box(x-1.2, y-1.2, w+2.4, h+2.4, 4, cBlack, cBlack)
	u.box(x, y, w, h, 3, dim(top, off), dim(bottom, off))
	lines := strings.Split(label, "\n")
	lh := size * 1.15
	for i, l := range lines {
		u.text(x+2, y+(h-lh*float32(len(lines)))/2+lh*float32(i), w-4, lh, l, size, true, dim(ink, off), centre)
	}
	return hit
}

// button is the plain button of the dialogs and the top bar.
func (u *UI) button(id string, x, y, w, h float32, label string, on, off bool) bool {
	hit := u.click(id, x, y, w, h, off)
	col, ink := cBtn, cInk
	if on {
		col, ink = cOrange, rgb(0x1c0b00)
	}
	if !off && u.inside(x, y, w, h) {
		col = mix(col, cWhite, .1)
	}
	if off {
		col, ink = mix(col, cSheet, .6), mix(ink, cSheet, .6)
	}
	u.box(x, y+1.5, w, h, 4, cBlack, cBlack)
	u.box(x, y, w, h, 4, mix(col, cWhite, .08), col)
	u.text(x+6, y, w-12, h, label, 14, on, ink, centre)
	return hit
}

func (u *UI) buttonW(label string) float32 { return u.width(label, 14, true) + 26 }

// drag follows the mouse from where a control was pressed. It reports the movement in design units.
func (u *UI) drag(id string, x, y, w, h float32, off bool, start float32) (dx, dy float32, on bool) {
	u.place(id, x, y, w, h)
	if off {
		if u.active == id {
			u.active = ""
		}
		return 0, 0, false
	}
	if u.pressed && u.inside(x, y, w, h) {
		u.active, u.focus, u.grab, u.grabV = id, id, point{u.mx, u.my}, start
	}
	if u.active != id || !u.down {
		return 0, 0, false
	}
	return (u.mx - u.grab.x) / u.z, (u.my - u.grab.y) / u.z, true
}

// steps counts arrow keys and wheel turns for the control that has the keyboard.
func (u *UI) steps(id string, off, hover bool) (n int) {
	if off || u.blocked || u.focus != id {
		return 0
	}
	for _, k := range u.keys {
		switch k {
		case keyUp, keyRight:
			n++
		case keyDown, keyLeft:
			n--
		case keyPgUp:
			n += 10
		case keyPgDn:
			n -= 10
		}
	}
	if hover && u.wheel != 0 {
		n += int(math.Copysign(math.Ceil(math.Abs(float64(u.wheel))), float64(u.wheel)))
		u.wheel = 0
	}
	return n
}

func (u *UI) drawKnob(cx, cy, r, turn float32, known, off bool, ring rgba) {
	c, X, Y, R := u.c, u.X(cx), u.Y(cy), r*u.z
	c.disc(X, Y+R*.1, R*1.02, fade(cBlack, .6), fade(cBlack, .6))
	c.disc(X, Y, R, dim(rgb(0x2e3033), off), dim(rgb(0x121314), off))
	for i := range 24 { // the knurled edge
		a := float64(i) * math.Pi / 12
		s, k := float32(math.Sin(a)), float32(math.Cos(a))
		c.line(X+s*R*.84, Y-k*R*.84, X+s*R*.98, Y-k*R*.98, max(1, R*.07), rgb(0x08090a))
	}
	c.disc(X, Y, R*.8, dim(ring, off), dim(ring, off))
	c.disc(X, Y, R*.72, dim(rgb(0x5a5d62), off), dim(rgb(0x1d1e20), off))
	a := 0.0
	if known {
		a = (-135 + 270*float64(turn)) * math.Pi / 180
	}
	s, k := float32(math.Sin(a)), float32(math.Cos(a))
	c.line(X+s*R*.22, Y-k*R*.22, X+s*R*.92, Y-k*R*.92, max(1.5, R*.12), dim(cWhite, off))
}

// slider is a horizontal control over 0..1; it reports the new position while it is moved.
func (u *UI) slider(id string, x, y, w, h, v float32, off bool, step float32) (float32, bool) {
	x0, span := x+8, w-16
	dx, _, on := u.drag(id, x, y, w, h, off, v)
	if u.pressed && on { // a press beside the handle moves it there
		if p := (u.mx - u.X(x0)) / u.z / span; float32(math.Abs(float64(p-v)))*span > 9 {
			u.grabV = min(1, max(0, p))
		}
	}
	nv := v
	if on {
		nv = min(1, max(0, u.grabV+dx/span))
	}
	if n := u.steps(id, off, u.inside(x, y, w, h)); n != 0 {
		nv, on = min(1, max(0, v+float32(n)*step)), true
	}
	cy := y + h/2
	u.box(x0, cy-2.5, span, 5, 2.5, cWell, cWell)
	u.box(x0, cy-2.5, span*nv, 5, 2.5, dim(cOrange, off), dim(cOrange, off))
	u.c.disc(u.X(x0+span*nv), u.Y(cy), 8*u.z, dim(cWhite, off), dim(cCap2, off))
	return nv, on
}

// field edits a line of text.
func (u *UI) field(id string, x, y, w, h float32, s *string, hint string, secret bool, limit int) {
	u.place(id, x, y, w, h)
	u.order = append(u.order, id)
	if u.pressed && u.inside(x, y, w, h) {
		u.active, u.focus, u.caret, u.all = id, id, len([]rune(*s)), u.dbl
	}
	on := u.focus == id && !u.blocked
	if on {
		t := []rune(*s)
		u.caret = min(u.caret, len(t))
		put := func(r []rune) {
			if u.all {
				t, u.caret, u.all = nil, 0, false
			}
			r = r[:max(0, min(len(r), limit-len(t)))]
			t = append(t[:u.caret:u.caret], append(r, t[u.caret:]...)...)
			u.caret += len(r)
		}
		for _, k := range u.keys {
			switch k {
			case keyLeft:
				u.caret, u.all = max(0, u.caret-1), false
			case keyRight:
				u.caret, u.all = min(len(t), u.caret+1), false
			case keyHome:
				u.caret, u.all = 0, false
			case keyEnd:
				u.caret, u.all = len(t), false
			case keyDelete:
				if u.all {
					put(nil)
				} else if u.caret < len(t) {
					t = append(t[:u.caret:u.caret], t[u.caret+1:]...)
				}
			}
		}
		for _, r := range u.chars {
			switch {
			case r == keyBackspace:
				if u.all {
					put(nil)
				} else if u.caret > 0 {
					t = append(t[:u.caret-1:u.caret-1], t[u.caret:]...)
					u.caret--
				}
			case r == ctrlA:
				u.all = len(t) > 0
			case r == ctrlV && u.paste != nil:
				put([]rune(strings.TrimSpace(strings.Map(func(r rune) rune {
					if r < 32 {
						return -1
					}
					return r
				}, u.paste()))))
			case r >= 32 && r != 127:
				put([]rune{r})
			}
		}
		*s = string(t)
	}
	edge := rgb(0x85898d)
	if on {
		edge = cWhite
	}
	u.box(x-1, y-1, w+2, h+2, 5, edge, edge)
	u.box(x, y, w, h, 4, cWell, cWell)
	restore := u.clipTo(x+4, y, w-8, h)
	defer restore()
	show, col := *s, cInk
	if secret {
		show = strings.Repeat("•", len([]rune(show)))
	}
	if show == "" {
		show, col = hint, rgb(0x7d8287)
	}
	size := float32(14)
	shift := float32(0)
	if on && *s != "" {
		shift = max(0, u.width(string([]rune(show)[:u.caret]), size, false)-(w-24))
		if u.all {
			u.box(x+9, y+5, u.width(show, size, false)+2, h-10, 2, cBlue, cBlue)
		}
	}
	u.c.text(u.X(x+10-shift), u.Y(y+h/2+size*.36), show, size*u.z, false, col)
	if on && !u.all && u.now.UnixMilli()/500%2 == 0 {
		cx := x + 10 - shift
		if *s != "" {
			cx += u.width(string([]rune(show)[:u.caret]), size, false)
		}
		u.line(cx+.5, y+7, cx+.5, y+h-7, 1.2, cInk)
	}
}

func (u *UI) check(id string, x, y, w float32, label string, on bool) bool {
	hit := u.click(id, x, y, w, 26, false)
	u.box(x, y+3, 20, 20, 4, cWhite, cWhite)
	if on {
		u.box(x, y+3, 20, 20, 4, cOrange, cOrange)
		u.line(x+5, y+13, x+9, y+18, 2.4, cDark)
		u.line(x+9, y+18, x+16, y+8, 2.4, cDark)
	}
	u.text(x+30, y, w-30, 26, label, 14, false, cInk, left)
	return hit
}

// choice is a box that opens a list.
func (u *UI) choice(id string, x, y, w, h float32, current string, items []option, pick func(string)) {
	label := "Chọn nguồn"
	for _, o := range items {
		if o.value == current && current != "" {
			label = o.label
		}
	}
	u.box(x-1, y-1, w+2, h+2, 5, rgb(0x85898d), rgb(0x85898d))
	u.box(x, y, w, h, 4, cWell, cWell)
	u.text(x+10, y, w-36, h, label, 14, false, cInk, left)
	u.c.poly([]point{{u.X(x + w - 20), u.Y(y + h/2 - 3)}, {u.X(x + w - 8), u.Y(y + h/2 - 3)}, {u.X(x + w - 14), u.Y(y + h/2 + 4)}}, cInk)
	if u.click(id, x, y, w, h, false) {
		r := u.rect(x, y+h+2, w, float32(len(items))*28+4)
		top := u.rect(x, y, w, h).Min.Y
		if limit := u.c.img.Rect.Max.Y - 8; r.Max.Y > limit {
			if room := top - 8; room > limit-r.Min.Y { // more space above
				r = image.Rect(r.Min.X, max(8, top-r.Dy()), r.Max.X, top-2)
			} else {
				r.Max.Y = limit
			}
		}
		u.pop = &popup{id: id, r: r, z: u.z, items: items, pick: pick, fresh: true}
	}
}

// drawPopup shows an open list above everything else.
func (u *UI) drawPopup() {
	p := u.pop
	if p == nil {
		return
	}
	u.blocked = false
	defer u.at(float32(p.r.Min.X), float32(p.r.Min.Y), p.z)()
	w, h := float32(p.r.Dx())/p.z, float32(p.r.Dy())/p.z
	u.box(-1, -1, w+2, h+2, 4, rgb(0x85898d), rgb(0x85898d))
	u.box(0, 0, w, h, 3, rgb(0x26282b), rgb(0x26282b))
	defer u.clipTo(0, 0, w, h)()
	if u.wheel != 0 {
		p.scroll -= u.wheel * 56
		u.wheel = 0
	}
	p.scroll = max(0, min(p.scroll, float32(len(p.items))*28+4-h))
	for i, o := range p.items {
		y := 2 + float32(i)*28 - p.scroll
		if y < -28 || y > h {
			continue
		}
		if o.value == "" {
			u.text(10, y, w-20, 28, o.label, 12, true, cLCDDim, left)
			continue
		}
		u.place(p.id+"="+o.value, 0, y, w, 28)
		if u.inside(0, y, w, 28) {
			u.box(0, y, w, 28, 0, cBtn, cBtn)
			if u.released && !p.fresh {
				p.pick(o.value)
				u.pop = nil
			}
		}
		u.text(20, y, w-30, 28, o.label, 14, false, cInk, left)
	}
	if u.pressed && !u.inside(0, 0, w, h) {
		u.pop = nil
		u.pressed = false
	}
	for _, k := range u.keys {
		if k == keyEsc {
			u.pop = nil
		}
	}
	p.fresh = false
}

// tab moves the keyboard to the next text field.
func (u *UI) tab() {
	for _, k := range u.keys {
		if k != keyTab || len(u.order) == 0 {
			continue
		}
		at := -1
		for i, id := range u.order {
			if id == u.focus {
				at = i
			}
		}
		d := 1
		if u.shift {
			d = len(u.order) - 1
			at = max(at, 0)
		}
		u.focus, u.caret, u.all = u.order[(at+d)%len(u.order)], 1<<20, true
	}
}
