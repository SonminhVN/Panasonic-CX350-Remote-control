package main

import (
	"os"
	"testing"
	"time"
)

// TestBars keeps two NDI test pictures on the air for checking the page by hand: NDI_BARS=60s go test -run TestBars
func TestBars(t *testing.T) {
	d, err := time.ParseDuration(os.Getenv("NDI_BARS"))
	if err != nil {
		t.Skip("NDI_BARS not set")
	}
	const w, h = 1920, 1080
	for k, name := range []string{"RCP BARS", "RCP BARS WARM"} {
		pix := make([]byte, w*h*2)
		for y := range h {
			for x := 0; x < w; x += 2 {
				bar := 7 - x*8/w
				r, g, b := .75*float64(bar>>1&1), .75*float64(bar>>2&1), .75*float64(bar&1)
				if y > h*2/3 { // ramp from below black to above white
					r = -0.06 + 1.14*float64(x)/w
					g, b = r, r
				}
				if k == 1 {
					r, b = r*1.08, b*.9
				}
				l := .2126*r + .7152*g + .0722*b
				p := pix[(y*w+x)*2:]
				p[1] = byte(16.5 + 219*l)
				p[3] = p[1]
				p[0] = byte(128.5 + 224*(b-l)/1.8556)
				p[2] = byte(128.5 + 224*(r-l)/1.5748)
			}
		}
		startNDI(t, name, fourUYVY, w, h, w*2, pix)
	}
	time.Sleep(d)
}
