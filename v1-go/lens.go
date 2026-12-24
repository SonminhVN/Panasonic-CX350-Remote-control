package main

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"sync"
	"time"
)

const (
	presetCount      = 10
	zoomMin, zoomMax = 0x555, 0xFFF
	focusMax         = 0xF93 // the furthest position that can be asked for
	zoomClose        = 4     // positions this near the target count as reached
)

var zoomTop = []int{0, 10, 24, 49} // the highest zoom speed for slow, medium and fast

// Preset is a stored lens position. Zero zoom means an empty place.
type Preset struct {
	Zoom  int  `json:"zoom"`
	Focus int  `json:"focus"`
	AF    bool `json:"af"`
}

// presetBook keeps the presets of every camera, by address, in a file beside the settings.
type presetBook struct {
	mu   sync.Mutex
	path string // empty: not saved
	all  map[string]*lensMemory
}

type lensMemory struct {
	Presets [presetCount]Preset `json:"presets"`
	Speed   int                 `json:"speed"` // 1 slow, 2 medium, 3 fast
	FPoints []FPoint            `json:"f_points,omitempty"`
}

func newPresetBook(path string) *presetBook {
	b := &presetBook{path: path, all: map[string]*lensMemory{}}
	if data, err := os.ReadFile(path); err == nil && json.Unmarshal(data, &b.all) != nil {
		os.Rename(path, path+".loi")
		b.all = map[string]*lensMemory{}
	}
	return b
}

func (b *presetBook) get(key string) lensMemory {
	b.mu.Lock()
	defer b.mu.Unlock()
	if m := b.all[key]; m != nil {
		return *m
	}
	return lensMemory{Speed: 2}
}

func (b *presetBook) change(key string, keep bool, f func(m *lensMemory)) error {
	b.mu.Lock()
	defer b.mu.Unlock()
	m := b.all[key]
	if m == nil {
		m = &lensMemory{Speed: 2}
		b.all[key] = m
	}
	f(m)
	if b.path == "" || !keep {
		return nil
	}
	saved := map[string]*lensMemory{}
	for k, v := range b.all {
		saved[k] = v
	}
	data, _ := json.MarshalIndent(saved, "", "  ")
	if err := os.MkdirAll(filepath.Dir(b.path), 0o700); err != nil {
		return err
	}
	if err := os.WriteFile(b.path+".tmp", data, 0o600); err != nil {
		return err
	}
	return os.Rename(b.path+".tmp", b.path)
}

// LensState is what the pages show of the presets.
type LensState struct {
	Stored [presetCount]bool `json:"stored"`
	Speed  int               `json:"speed"`
	Moving int               `json:"moving"` // preset being recalled, from 1; 0 for none
	At     int               `json:"at"`     // preset last reached and not left since
	Goal   int               `json:"goal"`   // where the zoom is being sent, 0 when it is not
	Error  string            `json:"error,omitempty"`
}

func (c *Camera) lens() LensState {
	m := c.book.get(c.key())
	s := LensState{Speed: m.Speed, Moving: c.moving, At: c.atPreset}
	if c.sliding {
		s.Goal = int(c.zoomGoal.Load())
	} else if c.moving > 0 {
		s.Goal = m.Presets[c.moving-1].Zoom
	}
	if time.Since(c.lensErrAt) < 7*time.Second {
		s.Error = c.lensErr
	}
	for i, p := range m.Presets {
		s.Stored[i] = p.Zoom != 0
	}
	return s
}

func (c *Camera) key() string {
	if c.cfg.HTTPPort == 80 {
		return c.cfg.Host
	}
	return fmt.Sprintf("%s:%d", c.cfg.Host, c.cfg.HTTPPort)
}

// halt ends a recall that is under way.
func (c *Camera) halt() {
	c.mu.Lock()
	stop := c.stopMove
	c.stopMove = nil
	c.mu.Unlock()
	if stop != nil {
		stop()
	}
}

// preset handles the controls that belong to the presets; done is false for any other control.
func (c *Camera) preset(id string, v int) (done bool, err error) {
	switch id {
	case "preset_store", "preset_recall", "preset_clear":
		if v < 1 || v > presetCount {
			return true, errBad
		}
	case "preset_speed":
		if v < 1 || v > 3 {
			return true, errBad
		}
		return true, c.book.change(c.key(), !c.trial, func(m *lensMemory) { m.Speed = v })
	case "zoom_to":
		if v < zoomMin || v > zoomMax {
			return true, errBad
		}
		if !c.isOnline() {
			return true, errors.New("Camera đang mất kết nối.")
		}
		c.slideTo(v)
		return true, nil
	case "f_point": // the F-number, times ten, that the camera shows at this moment
		if v < 10 || v > 220 {
			return true, errBad
		}
		got, err := c.cgi.read("iris")
		if err != nil {
			return true, err
		}
		c.learn(got)
		return true, c.book.change(c.key(), !c.trial, func(m *lensMemory) {
			p := FPoint{got["iris"], float64(v) / 10}
			keep := []FPoint{p}
			for _, o := range m.FPoints { // a new point replaces those that contradict it
				if o.Iris > p.Iris+10 && o.F < p.F || o.Iris < p.Iris-10 && o.F > p.F {
					keep = append(keep, o)
				}
			}
			m.FPoints = keep
		})
	case "f_reset":
		return true, c.book.change(c.key(), !c.trial, func(m *lensMemory) { m.FPoints = nil })
	case "lens_stop":
		c.halt()
		_, err := c.cgi.write("zoom", 50)
		if e := c.stopFocus(); err == nil {
			err = e
		}
		return true, err
	default:
		return false, nil
	}
	c.halt()
	switch id {
	case "preset_clear":
		c.mu.Lock()
		if c.atPreset == v {
			c.atPreset = 0
		}
		c.mu.Unlock()
		return true, c.book.change(c.key(), !c.trial, func(m *lensMemory) { m.Presets[v-1] = Preset{} })
	case "preset_store":
		p, err := c.position()
		if err != nil {
			return true, err
		}
		if err := c.book.change(c.key(), !c.trial, func(m *lensMemory) { m.Presets[v-1] = p }); err != nil {
			return true, errors.New("Không lưu được preset: " + err.Error())
		}
		c.mu.Lock()
		c.atPreset = v
		c.mu.Unlock()
		return true, nil
	}
	p := c.book.get(c.key()).Presets[v-1]
	if p.Zoom == 0 {
		return true, fmt.Errorf("Preset %d chưa lưu gì. Bấm STORE rồi bấm số %d để lưu.", v, v)
	}
	ctx, cancel := context.WithTimeout(context.Background(), 40*time.Second)
	c.mu.Lock()
	c.stopMove, c.moving, c.atPreset = cancel, v, 0
	c.busy++ // the usual reading pauses, so that the zoom is watched closely
	c.mu.Unlock()
	err = c.recall(ctx, p)
	interrupted := errors.Is(ctx.Err(), context.Canceled)
	cancel()
	c.mu.Lock()
	defer c.mu.Unlock()
	c.busy--
	c.epoch++
	if c.moving == v && !interrupted {
		c.moving, c.stopMove = 0, nil
		if err == nil {
			c.atPreset = v
		}
	} else if interrupted && c.stopMove == nil {
		c.moving = 0
	}
	if interrupted {
		return true, nil // the operator took over
	}
	if err != nil {
		err = errors.New(plain(err))
	}
	return true, err
}

func (c *Camera) stopFocus() error {
	c.mu.Lock()
	driving := c.stops["focus"] != nil
	c.mu.Unlock()
	if !driving {
		return nil
	}
	c.guard("focus", 50)
	_, err := c.cgi.write("focus", 50)
	return err
}

// position reads where the lens is now.
func (c *Camera) position() (p Preset, err error) {
	z, err := c.cgi.read("zoom_pos")
	if err != nil {
		return p, err
	}
	p.Zoom = z["zoom_pos"]
	if p.Zoom < zoomMin {
		return p, errors.New("Camera chưa báo vị trí zoom nên chưa lưu được preset.")
	}
	if f, err := c.cgi.read("focus_pos"); err == nil {
		p.Focus = f["focus_pos"]
	}
	if a, err := c.cgi.read("af"); err == nil {
		p.AF = a["af"] == 1
	}
	return p, nil
}

// recall brings the lens to a stored position. The focus is set at once, as the camera can be told a position.
// It cannot for the zoom, which is driven there: see zoomTo.
func (c *Camera) recall(ctx context.Context, p Preset) error {
	if !p.AF && p.Focus != 0 {
		if a, err := c.cgi.read("af"); err == nil && a["af"] == 1 {
			if _, err := c.cgi.write("af", 0); err != nil {
				return err
			}
			c.learn(values{"af": 0})
		}
	}
	if err := c.zoomTo(ctx, func() int { return p.Zoom }, zoomTop[c.book.get(c.key()).Speed]); err != nil {
		return err
	}
	if p.AF {
		if _, err := c.cgi.write("af", 1); err != nil {
			return err
		}
		c.learn(values{"af": 1})
		return nil
	}
	if p.Focus == 0 || ctx.Err() != nil {
		return ctx.Err()
	}
	_, err := c.cgi.write("focus_pos", max(zoomMin, min(focusMax, p.Focus)))
	if err == nil {
		c.learn(values{"focus_pos": p.Focus})
	}
	return err
}

func (c *Camera) learn(v values) {
	c.mu.Lock()
	defer c.mu.Unlock()
	for k, x := range v {
		c.vals[k] = x
	}
}

// zoomTo drives the zoom to a position, which may change on the way. The camera only knows speeds, and how fast a
// speed is depends on the lens, so that is measured as it goes. The zoom slows down as it comes near, stops, and is
// then nudged into place with short pushes of known length.
func (c *Camera) zoomTo(ctx context.Context, target func() int, top int) error {
	last := 0 // the speed now set, negative for wide
	drive := func(speed int) error {
		if speed == last {
			return nil
		}
		if speed != 0 && ctx.Err() != nil { // never start again after a stop
			return ctx.Err()
		}
		last = speed
		_, err := c.cgi.write("zoom", 50+speed)
		return err
	}
	defer func() { // whatever happens, the zoom must not run on
		for range 3 {
			if _, e := c.cgi.write("zoom", 50); e == nil {
				return
			}
		}
	}()
	look := func() (int, time.Time, error) {
		if err := ctx.Err(); err != nil {
			return 0, time.Now(), err
		}
		got, err := c.cgi.read("zoom_pos")
		if err == nil {
			c.learn(got)
		}
		return got["zoom_pos"], time.Now(), err
	}
	settle := func() (int, error) { // the position once the lens has come to rest
		p, _, err := look()
		for range 6 {
			if err != nil {
				break
			}
			q, _, e := look()
			if q == p || e != nil {
				return q, e
			}
			p = q
		}
		return p, err
	}
	abs := func(v int) int { return max(v, -v) }
	stuck := errors.New("Zoom không chạy. Kiểm tra camera có cho zoom từ xa không.")
	rate := 20.0 // positions a second for each step of speed, as last measured
	floor := 1   // the lowest speed that moves this lens
	measure := func(moved int, seconds, speed float64) {
		if r := float64(moved) / seconds / speed; r > 0 {
			rate = max(1, min(400, .4*rate+.6*r))
		}
	}

	for {
		// the long way
		pos, at, err := look()
		if err != nil {
			return err
		}
		goal, side := target(), 0
		for still := 0; ; {
			if err := ctx.Err(); err != nil {
				return err
			}
			if t := target(); t != goal {
				goal, side = t, 0
			}
			off := goal - pos
			speed := min(top, int(float64(abs(off))/(rate*.7)))
			if speed < floor || side*off < 0 {
				break // near enough for short pushes
			}
			if side = 1; off < 0 {
				side, speed = -1, -speed
			}
			before := last
			if err := drive(speed); err != nil {
				return err
			}
			p, t, err := look()
			if err != nil {
				return err
			}
			if p != pos {
				still = 0
				measure(abs(p-pos), t.Sub(at).Seconds(), float64(abs(before)+abs(speed))/2)
			} else if still++; still > 2 {
				if floor, still = abs(speed)+2, 0; floor > 25 {
					return stuck
				}
			}
			pos, at = p, t
		}
		if err := drive(0); err != nil {
			return err
		}
		if pos, err = settle(); err != nil {
			return err
		}
		moved := false
		for try := 0; target() == goal; try++ {
			off := goal - pos
			near := zoomClose
			if try > 8 { // some lenses cannot be driven finer; under half a percent of the range is not seen
				near = 3 * zoomClose
			}
			if abs(off) <= near {
				return nil
			}
			if err := ctx.Err(); err != nil {
				return err
			}
			if try > 16 {
				return errors.New("Zoom không dừng đúng vị trí. Thử lại hoặc chọn tốc độ chậm hơn.")
			}
			speed := max(floor, min(top, int(float64(abs(off))/(rate*.3)+.5)))
			long := max(.12, min(1.2, float64(abs(off))/(rate*float64(speed))))
			way := 1
			if off < 0 {
				way = -1
			}
			begun := time.Now()
			if err := drive(way * speed); err != nil {
				return err
			}
			begun = begun.Add(time.Since(begun) / 2)
			pause(ctx, time.Until(begun.Add(time.Duration(long*float64(time.Second)))))
			if err := drive(0); err != nil {
				return err
			}
			ran := time.Since(begun).Seconds()
			p, err := settle()
			if err != nil {
				return err
			}
			if d := (p - pos) * way; d > 0 {
				moved = true
				measure(d, ran, float64(speed))
			} else if floor += 2; floor > 30 && !moved {
				return stuck
			}
			pos = p
		}
	}
}

// slideTo sends the zoom to a position in the background; a newer position redirects it on the way.
func (c *Camera) slideTo(v int) {
	c.mu.Lock()
	running := c.sliding
	c.mu.Unlock()
	if !running {
		c.halt()
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	c.zoomGoal.Store(int64(v))
	c.atPreset = 0
	if c.sliding {
		return
	}
	ctx, cancel := context.WithTimeout(context.Background(), 60*time.Second)
	c.sliding, c.stopMove = true, cancel
	c.busy++
	top := zoomTop[c.book.get(c.key()).Speed]
	go func() {
		var err error
		for {
			goal := c.zoomGoal.Load()
			err = c.zoomTo(ctx, func() int { return int(c.zoomGoal.Load()) }, top)
			c.mu.Lock()
			if err == nil && c.zoomGoal.Load() != goal && c.zoomGoal.Load() != int64(c.vals["zoom_pos"]) && ctx.Err() == nil {
				if d := int(c.zoomGoal.Load()) - c.vals["zoom_pos"]; d > 3*zoomClose || d < -3*zoomClose {
					c.mu.Unlock()
					continue // redirected at the last moment
				}
			}
			break
		}
		defer c.mu.Unlock()
		interrupted := errors.Is(ctx.Err(), context.Canceled)
		cancel()
		c.busy--
		c.epoch++
		c.sliding = false
		if !interrupted {
			c.stopMove = nil
			c.zoomGoal.Store(0)
			if err != nil {
				c.lensErr, c.lensErrAt = plain(err), time.Now()
			}
		}
	}()
}

func plain(err error) string {
	if errors.Is(err, context.DeadlineExceeded) {
		return "Zoom mất quá lâu nên đã dừng."
	}
	return err.Error()
}

// ---- the real F-number ----------------------------------------------

// The lens of the CX350 opens to F2.8 at wide and F4.5 at tele. Its iris control counts 2000 for each doubling of the
// F-number, from the open position to 8174 when closed (measured by the authors of p2-camera-connection).
const irisClosed = 8174

// FPoint ties an iris position to the F-number that the camera showed there.
type FPoint struct {
	Iris int     `json:"iris"`
	F    float64 `json:"f"`
}

// fNumber turns an iris position (0 closed, 1023 open) into an F-number: through the points that the user has taken
// from the camera's own display, or else from what is known of the lens. It is 0 for closed.
func fNumber(iris, zoom int, points []FPoint) float64 {
	if iris <= 0 {
		return 0
	}
	open := 2.8
	if zoom > zoomMin {
		open *= math.Pow(4.5/2.8, float64(min(zoom, zoomMax)-zoomMin)/float64(zoomMax-zoomMin))
	}
	code := func(f float64) float64 { return 2000 * math.Log2(f) }
	type at struct{ x, y float64 }
	line := []at{{0, irisClosed}, {1023, code(open)}}
	if len(points) > 0 {
		line = line[:0]
		for _, p := range points {
			line = append(line, at{float64(p.Iris), code(p.F)})
		}
		slices.SortFunc(line, func(a, b at) int { return int(a.x - b.x) })
		if line[0].x > 0 {
			line = append([]at{{0, irisClosed}}, line...)
		}
		if l := line[len(line)-1]; l.x < 1023 {
			line = append(line, at{1023, min(l.y, code(open))})
		}
	}
	x := float64(iris)
	for i := 1; i < len(line); i++ {
		if a, b := line[i-1], line[i]; x <= b.x {
			return math.Pow(2, (a.y+(b.y-a.y)*(x-a.x)/max(1, b.x-a.x))/2000)
		}
	}
	return math.Pow(2, line[len(line)-1].y/2000)
}

func fText(f float64, sure bool) string {
	s := "CLOSE"
	if f > 0 && f < 16.5 {
		s = "F" + strconv.FormatFloat(f, 'f', 1, 64)
	}
	if !sure && s != "CLOSE" {
		s = "≈" + s
	}
	return s
}

// Aperture is what the pages need to show the F-number, also while the iris is being moved.
type Aperture struct {
	Text  string    `json:"text"`  // for the present position
	Sure  bool      `json:"sure"`  // told by the camera or taken from its display
	Table []float64 `json:"table"` // F-numbers at iris positions 0, 64, ... 1023
	Taken int       `json:"taken"` // points taken from the camera's display
}

func (c *Camera) aperture() Aperture {
	m := c.book.get(c.key())
	iris, ok := c.vals["iris"]
	a := Aperture{Taken: len(m.FPoints), Sure: len(m.FPoints) >= 2}
	zoom := c.vals["zoom_pos"]
	for i := range 17 {
		a.Table = append(a.Table, math.Round(fNumber(min(1023, i*64), zoom, m.FPoints)*100)/100)
	}
	if ok {
		a.Text = fText(fNumber(iris, zoom, m.FPoints), a.Sure)
	}
	if v, told := c.vals["f_no"]; told { // the camera's own word
		a.Sure = true
		a.Text = "CLOSE"
		if v < 0xFF {
			a.Text = "F" + strconv.FormatFloat(float64(v)/10, 'f', 1, 64)
		}
	}
	return a
}
