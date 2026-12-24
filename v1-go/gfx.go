package main

import (
	_ "embed"
	"image"
	"image/color"
	"image/draw"
	"math"

	xdraw "golang.org/x/image/draw"
	"golang.org/x/image/font"
	"golang.org/x/image/font/opentype"
	"golang.org/x/image/math/fixed"
	"golang.org/x/image/vector"
)

// Be Vietnam Pro, under the SIL Open Font License (fonts/OFL.txt).
var (
	//go:embed fonts/Regular.ttf
	fontRegular []byte
	//go:embed fonts/SemiBold.ttf
	fontBold []byte
)

type rgba = color.RGBA

func rgb(v uint32) rgba { return rgba{R: byte(v >> 16), G: byte(v >> 8), B: byte(v), A: 255} }

// fade makes a colour translucent (premultiplied).
func fade(c rgba, a float32) rgba {
	return rgba{R: byte(float32(c.R) * a), G: byte(float32(c.G) * a), B: byte(float32(c.B) * a), A: byte(float32(c.A) * a)}
}

func mix(a, b rgba, t float32) rgba {
	m := func(x, y byte) byte { return byte(float32(x) + (float32(y)-float32(x))*t) }
	return rgba{R: m(a.R, b.R), G: m(a.G, b.G), B: m(a.B, b.B), A: m(a.A, b.A)}
}

// Canvas draws anti-aliased shapes and text into a picture, in pixels.
type Canvas struct {
	img    *image.RGBA
	clip   image.Rectangle
	ras    vector.Rasterizer
	alpha  []byte
	faces  map[faceKey]font.Face
	glyphs map[glyphKey]*glyph
	fonts  [2]*opentype.Font
}

type faceKey struct {
	bold bool
	size int // quarter pixels
}
type glyphKey struct {
	faceKey
	r   rune
	sub int // quarter-pixel position
}
type glyph struct {
	pix     []byte
	w, h    int
	x, y    int // from the pen on the base line
	advance fixed.Int26_6
}

func newCanvas(w, h int) *Canvas {
	c := &Canvas{faces: map[faceKey]font.Face{}, glyphs: map[glyphKey]*glyph{}}
	for i, b := range [][]byte{fontRegular, fontBold} {
		f, err := opentype.Parse(b)
		if err != nil {
			panic(err) // embedded in the program
		}
		c.fonts[i] = f
	}
	c.resize(w, h)
	return c
}

func (c *Canvas) resize(w, h int) {
	c.img = image.NewRGBA(image.Rect(0, 0, max(1, w), max(1, h)))
	c.clip = c.img.Bounds()
}

func over(d []byte, s rgba, m uint32) {
	a := uint32(s.A) * m / 255
	if a == 0 && m < 255 && s.A != 0 {
		return
	}
	k := 255 - a
	d[0] = byte(uint32(s.R)*m/255 + uint32(d[0])*k/255)
	d[1] = byte(uint32(s.G)*m/255 + uint32(d[1])*k/255)
	d[2] = byte(uint32(s.B)*m/255 + uint32(d[2])*k/255)
	d[3] = 255
}

// fill paints whole pixels, shading from top to bottom.
func (c *Canvas) fill(x, y, w, h float32, top, bottom rgba) {
	r := image.Rect(round(x), round(y), round(x+w), round(y+h))
	in := r.Intersect(c.clip)
	for yy := in.Min.Y; yy < in.Max.Y; yy++ {
		s := top
		if top != bottom {
			s = mix(top, bottom, float32(yy-r.Min.Y)/float32(r.Dy()))
		}
		row := c.img.Pix[c.img.PixOffset(in.Min.X, yy):c.img.PixOffset(in.Max.X, yy)]
		if s.A == 255 && len(row) > 0 {
			row[0], row[1], row[2], row[3] = s.R, s.G, s.B, 255
			for n := 4; n < len(row); n *= 2 {
				copy(row[n:], row[:n])
			}
			continue
		}
		for i := 0; i < len(row); i += 4 {
			over(row[i:i+4], s, 255)
		}
	}
}

func round(v float32) int { return int(math.Floor(float64(v) + .5)) }

type point struct{ x, y float32 }

// shape paints the inside of a path within the given bounds.
func (c *Canvas) shape(x0, y0, x1, y1 float32, top, bottom rgba, build func(r *vector.Rasterizer, ox, oy float32)) {
	b := image.Rect(int(math.Floor(float64(x0))), int(math.Floor(float64(y0))), int(math.Ceil(float64(x1)))+1, int(math.Ceil(float64(y1)))+1)
	in := b.Intersect(c.clip)
	if in.Empty() {
		return
	}
	w, h := b.Dx(), b.Dy()
	c.ras.Reset(w, h)
	build(&c.ras, float32(b.Min.X), float32(b.Min.Y))
	if cap(c.alpha) < w*h {
		c.alpha = make([]byte, w*h)
	}
	m := &image.Alpha{Pix: c.alpha[:w*h], Stride: w, Rect: image.Rect(0, 0, w, h)}
	c.ras.DrawOp = draw.Src
	c.ras.Draw(m, m.Rect, image.Opaque, image.Point{})
	for y := in.Min.Y; y < in.Max.Y; y++ {
		s := top
		if top != bottom {
			s = mix(top, bottom, min(1, max(0, (float32(y)-y0)/(y1-y0))))
		}
		a := m.Pix[(y-b.Min.Y)*w+in.Min.X-b.Min.X:]
		row := c.img.Pix[c.img.PixOffset(in.Min.X, y):]
		for i := range in.Dx() {
			if v := a[i]; v != 0 {
				over(row[i*4:i*4+4], s, uint32(v))
			}
		}
	}
}

func (c *Canvas) round(x, y, w, h, r float32, top, bottom rgba) {
	if w <= 0 || h <= 0 {
		return
	}
	r = min(r, w/2, h/2)
	c.shape(x, y, x+w, y+h, top, bottom, func(p *vector.Rasterizer, ox, oy float32) {
		x, y := x-ox, y-oy
		const k = .5523
		p.MoveTo(x+r, y)
		p.LineTo(x+w-r, y)
		p.CubeTo(x+w-r+r*k, y, x+w, y+r-r*k, x+w, y+r)
		p.LineTo(x+w, y+h-r)
		p.CubeTo(x+w, y+h-r+r*k, x+w-r+r*k, y+h, x+w-r, y+h)
		p.LineTo(x+r, y+h)
		p.CubeTo(x+r-r*k, y+h, x, y+h-r+r*k, x, y+h-r)
		p.LineTo(x, y+r)
		p.CubeTo(x, y+r-r*k, x+r-r*k, y, x+r, y)
		p.ClosePath()
	})
}

func (c *Canvas) disc(cx, cy, r float32, top, bottom rgba) {
	c.round(cx-r, cy-r, 2*r, 2*r, r, top, bottom)
}

func (c *Canvas) poly(pts []point, col rgba) {
	x0, y0, x1, y1 := pts[0].x, pts[0].y, pts[0].x, pts[0].y
	for _, p := range pts {
		x0, y0, x1, y1 = min(x0, p.x), min(y0, p.y), max(x1, p.x), max(y1, p.y)
	}
	c.shape(x0, y0, x1, y1, col, col, func(r *vector.Rasterizer, ox, oy float32) {
		r.MoveTo(pts[0].x-ox, pts[0].y-oy)
		for _, p := range pts[1:] {
			r.LineTo(p.x-ox, p.y-oy)
		}
		r.ClosePath()
	})
}

func (c *Canvas) line(x0, y0, x1, y1, w float32, col rgba) {
	dx, dy := x1-x0, y1-y0
	n := float32(math.Hypot(float64(dx), float64(dy)))
	if n == 0 {
		return
	}
	nx, ny := -dy/n*w/2, dx/n*w/2
	c.poly([]point{{x0 + nx, y0 + ny}, {x1 + nx, y1 + ny}, {x1 - nx, y1 - ny}, {x0 - nx, y0 - ny}}, col)
}

// picture draws an image stretched into a box, keeping its proportions.
func (c *Canvas) picture(src *image.RGBA, x, y, w, h float32) {
	b := src.Bounds()
	s := min(w/float32(b.Dx()), h/float32(b.Dy()))
	pw, ph := float32(b.Dx())*s, float32(b.Dy())*s
	x, y = x+(w-pw)/2, y+(h-ph)/2
	r := image.Rect(round(x), round(y), round(x+pw), round(y+ph))
	in := r.Intersect(c.clip)
	if in.Empty() {
		return
	}
	xdraw.ApproxBiLinear.Scale(c.img.SubImage(in).(*image.RGBA), r, src, b, xdraw.Src, nil)
}

func (c *Canvas) face(k faceKey) font.Face {
	f := c.faces[k]
	if f == nil {
		i := 0
		if k.bold {
			i = 1
		}
		f, _ = opentype.NewFace(c.fonts[i], &opentype.FaceOptions{Size: float64(k.size) / 4, DPI: 72})
		c.faces[k] = f
	}
	return f
}

func key(size float32, bold bool) faceKey { return faceKey{bold, max(16, round(size*4))} }

func (c *Canvas) width(s string, size float32, bold bool) float32 {
	return float32(font.MeasureString(c.face(key(size, bold)), s)) / 64
}

// text writes with the pen starting at x on the base line y.
func (c *Canvas) text(x, y float32, s string, size float32, bold bool, col rgba) {
	k := key(size, bold)
	f := c.face(k)
	pen := fixed.Int26_6(x * 64)
	base := round(y)
	last := rune(-1)
	for _, r := range s {
		if last >= 0 {
			pen += f.Kern(last, r)
		}
		last = r
		g := c.glyph(f, glyphKey{k, r, int(pen&63) >> 4})
		px, py := pen.Floor()+g.x, base+g.y
		in := image.Rect(px, py, px+g.w, py+g.h).Intersect(c.clip)
		for yy := in.Min.Y; yy < in.Max.Y; yy++ {
			a := g.pix[(yy-py)*g.w+in.Min.X-px:]
			row := c.img.Pix[c.img.PixOffset(in.Min.X, yy):]
			for i := range in.Dx() {
				if v := a[i]; v != 0 {
					over(row[i*4:i*4+4], col, uint32(v))
				}
			}
		}
		pen += g.advance
	}
}

func (c *Canvas) glyph(f font.Face, k glyphKey) *glyph {
	if g := c.glyphs[k]; g != nil {
		return g
	}
	dr, mask, mp, adv, _ := f.Glyph(fixed.Point26_6{X: fixed.Int26_6(k.sub * 16)}, k.r)
	g := &glyph{w: dr.Dx(), h: dr.Dy(), x: dr.Min.X, y: dr.Min.Y, advance: adv, pix: make([]byte, dr.Dx()*dr.Dy())}
	if mask != nil {
		for y := range g.h {
			for x := range g.w {
				_, _, _, a := mask.At(mp.X+x, mp.Y+y).RGBA()
				g.pix[y*g.w+x] = byte(a >> 8)
			}
		}
	}
	if len(c.glyphs) > 8000 { // sizes change while a window is being resized
		c.glyphs = map[glyphKey]*glyph{}
	}
	c.glyphs[k] = g
	return g
}
