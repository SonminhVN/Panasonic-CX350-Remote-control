package main

import (
	"context"
	"fmt"
	"image"
	"math"
	"strconv"
	"strings"
	"time"
)

// Levels are in percent: 0 is black, 100 is reference white. NDI arrives as the real Y, Cb, Cr codes, so levels
// below 0 and above 100 can be seen; JPEG pictures have already been cut to 0..100.

type levels struct {
	w, h      int
	y, cb, cr []float32 // chroma as -0.5..0.5
	r, g, b   []float32
	pic       *image.RGBA
	wide      bool // may go beyond 0..100
}

type means struct{ y, r, g, b, hot, dark float32 }

func newLevels(w, h int) *levels {
	n := w * h
	b := make([]float32, 6*n)
	return &levels{w: w, h: h, y: b[:n], cb: b[n : 2*n], cr: b[2*n : 3*n], r: b[3*n : 4*n], g: b[4*n : 5*n], b: b[5*n:],
		pic: image.NewRGBA(image.Rect(0, 0, w, h))}
}

func byte8(v float32) byte { return byte(max(0, min(255, v*2.55+.5))) }

// levelsYUV reads planar video-range Y, Cb, Cr.
func levelsYUV(f Frame) *levels {
	l := newLevels(f.W, f.H)
	l.wide = true
	kr, kb := float32(.2126), float32(.0722)
	if f.SrcH < 720 {
		kr, kb = .299, .114
	}
	n := f.W * f.H
	for i := range n {
		y, cb, cr := (float32(f.Data[i])-16)/219, (float32(f.Data[n+i])-128)/224, (float32(f.Data[2*n+i])-128)/224
		r, b := y+2*(1-kr)*cr, y+2*(1-kb)*cb
		g := (y - kr*r - kb*b) / (1 - kr - kb)
		l.y[i], l.cb[i], l.cr[i], l.r[i], l.g[i], l.b[i] = y*100, cb, cr, r*100, g*100, b*100
		p := l.pic.Pix[4*i:]
		p[0], p[1], p[2], p[3] = byte8(r*100), byte8(g*100), byte8(b*100), 255
	}
	return l
}

// levelsRGB reads a decoded picture, picking pixels so that levels stay true.
func levelsRGB(src *image.RGBA) *levels {
	b := src.Bounds()
	step := max(1, (b.Dx()+479)/480, (b.Dy()+269)/270)
	l := newLevels(max(1, b.Dx()/step), max(1, b.Dy()/step))
	const kr, kb = .2126, .0722
	i := 0
	for y := range l.h {
		for x := range l.w {
			s := src.Pix[src.PixOffset(b.Min.X+x*step, b.Min.Y+y*step):]
			r, g, b := float32(s[0])/255, float32(s[1])/255, float32(s[2])/255
			v := kr*r + (1-kr-kb)*g + kb*b
			l.y[i], l.cb[i], l.cr[i], l.r[i], l.g[i], l.b[i] = v*100, (b-v)/(2*(1-kb)), (r-v)/(2*(1-kr)), r*100, g*100, b*100
			copy(l.pic.Pix[4*i:4*i+4], s[:4])
			i++
		}
	}
	return l
}

func (l *levels) means() (m means) {
	top, bottom := float32(99.5), float32(.5)
	if l.wide {
		top, bottom = 100.3, -.3
	}
	var y, r, g, b float64
	hot, dark := 0, 0
	for i := range l.y {
		y, r, g, b = y+float64(l.y[i]), r+float64(l.r[i]), g+float64(l.g[i]), b+float64(l.b[i])
		if max(l.r[i], l.g[i], l.b[i]) > top {
			hot++
		}
		if min(l.r[i], l.g[i], l.b[i]) < bottom {
			dark++
		}
	}
	n := float64(len(l.y))
	return means{float32(y / n), float32(r / n), float32(g / n), float32(b / n), float32(float64(hot) / n * 100), float32(float64(dark) / n * 100)}
}

const (
	tileW, tileH    = 480, 270
	lowest, highest = -8, 110
	vecScale        = tileH / 2 / .62
)

func levelY(p float32) int {
	return int(math.Round(float64((highest - p) / (highest - lowest) * (tileH - 1))))
}

// light brightens a tile by how many samples fell on each pixel, on a logarithmic curve so that faint detail stays visible.
func light(img *image.RGBA, counts []uint16, cr, cg, cb, peak float32) {
	k := 255 / math.Log(1+float64(peak))
	for i, c := range counts {
		if c == 0 {
			continue
		}
		v := float32(min(255, 50+math.Log(1+float64(c))*k))
		p := img.Pix[4*i:]
		p[0] = byte(min(255, float32(p[0])+v*cr))
		p[1] = byte(min(255, float32(p[1])+v*cg))
		p[2] = byte(min(255, float32(p[2])+v*cb))
	}
}

var scaleLine, scaleEnd, scaleText = rgb(0x3a3320), rgb(0x8a6a24), rgb(0xb89a5a)

func (c *Canvas) levelLines() {
	c.fill(0, 0, tileW, tileH, cBlack, cBlack)
	for _, p := range []int{0, 25, 50, 75, 100} {
		col := scaleLine
		if p%100 == 0 {
			col = scaleEnd
		}
		y := float32(levelY(float32(p)))
		c.fill(28, y, tileW-28, 1, col, col)
		c.text(3, y+4, strconv.Itoa(p), 11, false, scaleText)
	}
}

func (c *Canvas) trace(l *levels, a []float32, x0, w int, r, g, b float32) {
	counts := make([]uint16, tileW*tileH)
	i := 0
	for range l.h {
		for x := range l.w {
			if row := levelY(a[i]); row >= 0 && row < tileH {
				counts[row*tileW+x0+x*w/l.w]++
			}
			i++
		}
	}
	light(c.img, counts, r, g, b, float32(l.h)/5)
}

func (c *Canvas) drawWave(l *levels) { c.levelLines(); c.trace(l, l.y, 30, tileW-30, .75, 1, .8) }

func (c *Canvas) drawParade(l *levels) {
	c.levelLines()
	const w = (tileW - 30) / 3
	c.trace(l, l.r, 30, w-5, 1, .25, .2)
	c.trace(l, l.g, 30+w, w-5, .2, 1, .3)
	c.trace(l, l.b, 30+2*w, w-5, .3, .5, 1)
}

func (c *Canvas) drawVector(l *levels) {
	c.fill(0, 0, tileW, tileH, cBlack, cBlack)
	const cx, cy, kr, kb = tileW / 2., tileH / 2., .2126, .0722
	ring := rgb(0x57461f)
	c.ringAt(cx, cy, .6*vecScale, 1, ring)
	c.fill(cx-.6*vecScale, cy, 1.2*vecScale, 1, ring, ring)
	c.fill(cx, cy-.6*vecScale, 1, 1.2*vecScale, ring, ring)
	skin := rgb(0xc98a5a)
	c.line(cx, cy, cx-.545*.6*vecScale, cy-.839*.6*vecScale, 1.2, skin)
	c.text(cx-.545*.6*vecScale-18, cy-.839*.6*vecScale+4, "Da", 11, false, skin)
	for _, t := range []struct {
		name    string
		r, g, b float32
	}{{"R", 1, 0, 0}, {"Mg", 1, 0, 1}, {"B", 0, 0, 1}, {"Cy", 0, 1, 1}, {"G", 0, 1, 0}, {"Yl", 1, 1, 0}} {
		y := .75 * (kr*t.r + (1-kr-kb)*t.g + kb*t.b)
		px, py := cx+(.75*t.b-y)/(2*(1-kb))*vecScale, cy-(.75*t.r-y)/(2*(1-kr))*vecScale
		col := rgba{R: byte(90 + 150*t.r), G: byte(90 + 150*t.g), B: byte(90 + 150*t.b), A: 255}
		c.fill(px-6, py-6, 12, 1, col, col)
		c.fill(px-6, py+5, 12, 1, col, col)
		c.fill(px-6, py-6, 1, 12, col, col)
		c.fill(px+5, py-6, 1, 12, col, col)
		c.text(px+10, py+4, t.name, 11, false, col)
	}
	counts := make([]uint16, tileW*tileH)
	for i := range l.cb {
		x, y := int(cx+l.cb[i]*vecScale), int(cy-l.cr[i]*vecScale)
		if x >= 0 && x < tileW-1 && y >= 0 && y < tileH-1 {
			for _, o := range []int{0, 1, tileW, tileW + 1} {
				counts[y*tileW+x+o]++
			}
		}
	}
	light(c.img, counts, .8, 1, .85, float32(len(l.cb))/400)
}

func (c *Canvas) drawHist(l *levels) {
	c.fill(0, 0, tileW, tileH, cBlack, cBlack)
	X := func(p float32) float32 { return (p - lowest) / (highest - lowest) * tileW }
	for _, p := range []int{0, 25, 50, 75, 100} {
		col := scaleLine
		if p%100 == 0 {
			col = scaleEnd
		}
		c.fill(X(float32(p)), 0, 1, tileH-15, col, col)
		c.text(X(float32(p))-6, tileH-3, strconv.Itoa(p), 11, false, scaleText)
	}
	const bins = 160
	var count [4][bins]float32
	top := float32(1)
	for k, a := range [][]float32{l.r, l.g, l.b, l.y} {
		for _, v := range a {
			if i := int((v - lowest) / (highest - lowest) * bins); i >= 0 && i < bins {
				count[k][i]++
			}
		}
		for i := range count[k] {
			count[k][i] = float32(math.Sqrt(float64(count[k][i])))
			top = max(top, count[k][i])
		}
	}
	const w, floor = tileW / bins, tileH - 15
	for i := range bins {
		var hs [4]int
		for k := range hs {
			hs[k] = int(count[k][i] / top * (floor - 10))
		}
		for y := range max(hs[0], hs[1], hs[2], hs[3]) {
			for x := range w {
				p := c.img.Pix[c.img.PixOffset(i*w+x, floor-1-y):]
				for k, on := range []byte{0xC0, 0x9D, 0xC8} {
					if y < hs[k] {
						p[k] = max(p[k], on)
					}
				}
				if y >= hs[3]-2 && y < hs[3] {
					p[0], p[1], p[2] = 255, 255, 255
				}
			}
		}
	}
}

var tileKinds = []struct {
	id, name string
	draw     func(*Canvas, *levels)
}{
	{"pic", "Hình", nil}, {"wave", "Waveform", (*Canvas).drawWave}, {"parade", "RGB parade", (*Canvas).drawParade},
	{"vec", "Vectorscope", (*Canvas).drawVector}, {"hist", "Histogram", (*Canvas).drawHist},
}

// scopeView is the pane beside the panels.
type scopeView struct {
	on, frozen, fresh bool
	two               bool
	tiles             map[string]bool
	src               [2]string
	col               [2]scopeCol
	stop              context.CancelFunc
	ndi               NDIState
	tri               bool
	scroll, tall      float32
}

type scopeCol struct {
	tiles map[string]*image.RGBA
	m     *means
	say   string
	bad   bool
}

func (s *scopeView) init() {
	s.two = true
	s.tiles = map[string]bool{"pic": true, "wave": true, "parade": true, "vec": true}
}

func (s *scopeView) camsChanged(cams int) {
	for i := range s.src {
		if strings.HasPrefix(s.src[i], "cam:") {
			s.src[i], s.col[i] = "", scopeCol{}
		}
		if s.src[i] == "" && i < cams {
			s.src[i] = "cam:" + strconv.Itoa(i)
		}
	}
}

func (s *scopeView) toggle(n *Native) {
	s.on = !s.on
	if s.stop != nil {
		s.stop()
		s.stop = nil
	}
	if !s.on {
		return
	}
	s.frozen = false
	ctx, cancel := context.WithCancel(context.Background())
	s.stop = cancel
	go n.scopeSources(ctx)
	for i := range s.src {
		go n.scopeFeed(ctx, i)
	}
}

func (n *Native) scopeSources(ctx context.Context) {
	for ctx.Err() == nil {
		n.scopeList(false)
		n.mu.Lock()
		found := len(n.scope.ndi.Names) > 0
		n.mu.Unlock()
		if found {
			pause(ctx, 4*time.Second)
		} else {
			pause(ctx, 1500*time.Millisecond)
		}
	}
}

func (n *Native) scopeList(retry bool) {
	s := n.app.scopes
	ndi := s.ndi(retry)
	s.mu.Lock()
	tri := s.tri.Host != ""
	s.mu.Unlock()
	n.mu.Lock()
	n.scope.ndi, n.scope.tri, n.dirty = ndi, tri, true
	n.mu.Unlock()
}

// scopeFeed follows one column's source and computes its tiles away from the window's own thread.
func (n *Native) scopeFeed(ctx context.Context, i int) {
	c := newCanvas(tileW, tileH)
	seq, last := 0, ""
	for ctx.Err() == nil {
		n.mu.Lock()
		s := &n.scope
		src, idle := s.src[i], s.frozen || i == 1 && !s.two
		var cam *Camera
		if kind, k, _ := strings.Cut(src, ":"); kind == "cam" {
			if k, err := strconv.Atoi(k); err == nil && k < len(n.cams) {
				cam = n.cams[k]
			}
		}
		if src != last {
			last, seq = src, 0
			s.col[i] = scopeCol{say: "Đang chờ hình."}
			if src == "" {
				s.col[i].say = "Chọn nguồn hình ở trên."
			}
			s.fresh = true
		}
		want := map[string]bool{}
		for k, v := range s.tiles {
			want[k] = v
		}
		n.mu.Unlock()
		if src == "" || idle {
			pause(ctx, 200*time.Millisecond)
			continue
		}
		var l *levels
		var err error
		say, wait := "", time.Duration(0)
		if strings.HasPrefix(src, "cam:") {
			wait = time.Second
			var b []byte
			if cam == nil {
				err = errBad
			} else if b, err = cam.preview(); err == nil {
				var pic *image.RGBA
				if pic, err = toRGBA(b); err == nil {
					l = levelsRGB(pic)
					say = fmt.Sprintf("%d×%d, ảnh xem trước của camera. Chỉ dùng để so tương đối.", pic.Rect.Dx(), pic.Rect.Dy())
				}
			}
		} else {
			var f *feed
			var fr Frame
			if f, err = n.app.scopes.open(src); err == nil {
				if fr, err = f.next(ctx, seq); err == nil && fr.seq == 0 {
					continue
				}
			}
			if err == nil {
				seq = fr.seq
				if fr.YUV {
					l, say = levelsYUV(fr), fr.Info+", mức tín hiệu gốc 8 bit."
				} else {
					var pic *image.RGBA
					if pic, err = toRGBA(fr.Data); err == nil {
						l = levelsRGB(pic)
						say = fmt.Sprintf("%d×%d, ảnh JPEG từ TriCaster. Chỉ dùng để so tương đối.", pic.Rect.Dx(), pic.Rect.Dy())
					}
				}
			}
		}
		if err != nil {
			say, wait = err.Error(), 2*time.Second
		}
		col := scopeCol{say: say, bad: err != nil}
		if l != nil {
			m := l.means()
			col.m, col.tiles = &m, map[string]*image.RGBA{"pic": l.pic}
			for _, t := range tileKinds {
				if t.draw != nil && want[t.id] {
					c.resize(tileW, tileH)
					t.draw(c, l)
					col.tiles[t.id] = c.img
				}
			}
		}
		n.mu.Lock()
		if s.src[i] == src && !s.frozen && ctx.Err() == nil {
			if err != nil && s.col[i].tiles != nil { // keep the last picture beside the message
				col.tiles, col.m = s.col[i].tiles, s.col[i].m
			}
			s.col[i], s.fresh = col, true
		}
		n.mu.Unlock()
		pause(ctx, wait)
	}
}

func (n *Native) scopeOptions() (out []option) {
	out = append(out, option{"", "Ảnh xem trước của camera"})
	for i, c := range n.st {
		if !n.lacks(i, "preview") {
			out = append(out, option{"cam:" + strconv.Itoa(i), c.Name})
		}
	}
	if len(n.scope.ndi.Names) > 0 {
		out = append(out, option{"", "NDI"})
		for _, s := range n.scope.ndi.Names {
			out = append(out, option{"ndi:" + s, s})
		}
	}
	if n.scope.tri {
		out = append(out, option{"", "TriCaster"}, option{"tri:preview", "Preview"})
		for _, g := range []struct {
			id, name string
			n        int
		}{{"output", "Output", 8}, {"input", "Input", 32}, {"ddr", "DDR", 4}, {"bfr", "Buffer", 15}} {
			for i := 1; i <= g.n; i++ {
				out = append(out, option{fmt.Sprintf("tri:%s%d", g.id, i), fmt.Sprintf("%s %d", g.name, i)})
			}
		}
	}
	return out
}

func signedPct(v float32) string {
	s := strconv.FormatFloat(math.Abs(float64(v)), 'f', 1, 32)
	switch {
	case s == "0.0":
		return s
	case v < 0:
		return "−" + s
	}
	return "+" + s
}

func (n *Native) drawScope(x, y, w, h float32) {
	u, s := &n.ui, &n.scope
	defer u.clipTo(x, y, w, h)()
	if u.wheel != 0 && u.inside(x, y, w, h) {
		s.scroll -= u.wheel * 60
	}
	s.scroll = max(0, min(s.scroll, s.tall-h))
	x, w = x+8, w-24
	top := y + 10 - s.scroll
	cy, bx := top, x
	btn := func(id, label string, on bool) bool {
		bw := u.buttonW(label)
		if bx > x && bx+bw > x+w {
			bx, cy = x, cy+38
		}
		hit := u.button("scope."+id, bx, cy, bw, 31, label, on, false)
		bx += bw + 6
		return hit
	}
	if btn("one", "Một nguồn", !s.two) {
		s.two = false
	}
	if btn("two", "So hai nguồn", s.two) {
		s.two = true
	}
	bx += 10
	for _, t := range tileKinds {
		if btn(t.id, t.name, s.tiles[t.id]) {
			s.tiles[t.id] = !s.tiles[t.id]
		}
	}
	bx += 10
	if btn("freeze", "Giữ hình", s.frozen) {
		s.frozen = !s.frozen
	}
	if btn("rescan", "Tìm lại nguồn", false) {
		go n.scopeList(true)
	}
	cy += 42
	if a, b := s.col[0].m, s.col[1].m; s.two && a != nil && b != nil {
		u.box(x, cy, w, 32, 4, cBody, cBody)
		u.text(x+12, cy, w-24, 32, fmt.Sprintf("Nguồn phải so với nguồn trái:  Y %s   R %s   G %s   B %s", signedPct(b.y-a.y), signedPct(b.r-a.r),
			signedPct(b.g-a.g), signedPct(b.b-a.b)), 14, true, cInk, left)
		cy += 42
	}
	cols := 1
	if s.two {
		cols = 2
	}
	cw := (w - 14*float32(cols-1)) / float32(cols)
	bottom := cy
	for i := range cols {
		c := &s.col[i]
		kx, ky := x+float32(i)*(cw+14), cy
		u.choice("scope.src"+strconv.Itoa(i), kx+1, ky+1, cw-2, 32, s.src[i], n.scopeOptions(), func(v string) { s.src[i] = v })
		ky += 42
		var show []int
		for k, t := range tileKinds {
			if s.tiles[t.id] {
				show = append(show, k)
			}
		}
		across := max(1, int((cw+8)/(232+8)))
		if !s.two {
			across = max(1, min(2, int((cw+8)/(330+8))))
		}
		tw := (cw - 8*float32(across-1)) / float32(across)
		th := tw * tileH / tileW
		for k, t := range show {
			tx, ty := kx+float32(k%across)*(tw+8), ky+float32(k/across)*(th+8)
			u.box(tx-1, ty-1, tw+2, th+2, 2, rgb(0x33363a), rgb(0x33363a))
			u.box(tx, ty, tw, th, 0, cBlack, cBlack)
			if img := c.tiles[tileKinds[t].id]; img != nil {
				u.c.picture(img, u.X(tx), u.Y(ty), tw*u.z, th*u.z)
			}
			u.text(tx, ty+3, tw-6, 14, tileKinds[t].name, 11, false, rgb(0xaeb3b8), right)
		}
		ky += float32((len(show)+across-1)/across) * (th + 8)
		if m := c.m; m != nil {
			for k, v := range []struct {
				name string
				v    float32
			}{{"Y", m.y}, {"R", m.r}, {"G", m.g}, {"B", m.b}, {"Cháy", m.hot}, {"Bệt", m.dark}} {
				kw := cw / 6
				u.text(kx+kw*float32(k), ky, kw, 20, fmt.Sprintf("%.1f%%", v.v), 15, true, cInk, centre)
				u.text(kx+kw*float32(k), ky+19, kw, 16, v.name, 12, false, cSoft, centre)
			}
			ky += 40
		}
		col := cSoft
		if c.bad {
			col = cBad
		}
		ky += u.para(kx, ky, cw, c.say, 13, col, left)
		bottom = max(bottom, ky)
	}
	note := ""
	if s.ndi.Error != "" {
		note = s.ndi.Error + " "
	} else if len(s.ndi.Names) == 0 {
		note = "Chưa thấy nguồn NDI nào trong mạng. "
	}
	if !s.tri {
		note += "Muốn lấy hình từ TriCaster, nhập địa chỉ của nó trong Thiết lập camera. "
	}
	bottom += 6 + u.para(x, bottom+6, w, note+"NDI® (ndi.video) is a registered trademark of Vizrt NDI AB.", 12.5, cSoft, left)
	s.tall = bottom - top + 24
}
