package main

import (
	"cmp"
	"context"
	"errors"
	"maps"
	"slices"
	"sync"
	"sync/atomic"
	"time"
)

// idleAfter stops polling once no page has asked for this long.
const idleAfter = 10 * time.Second

// Support says how one setting fared when the camera was asked about it.
type Support struct {
	ID    string `json:"id"`
	State string `json:"state"` // ok, ro (reads but cannot be set), no (not on this camera), busy (refused for now)
	Error string `json:"error,omitempty"`
}

// Camera keeps one camera's connections and last known values.
type Camera struct {
	cfg CamConfig
	cgi *CGI
	p2  *P2

	mu      sync.Mutex
	vals    values
	online  bool
	err     string
	epoch   int
	busy    int
	seen    time.Time
	watch   []string
	watchT  time.Time
	stops   map[string]*time.Timer
	support map[string]Support
	todo    []string // settings not asked about yet since the camera came online
	model   string
	version string
	done    chan struct{}

	book      *presetBook
	trial     bool               // a trial camera, whose presets are not saved
	stopMove  context.CancelFunc // ends the recall of a preset
	moving    int
	atPreset  int
	sliding   bool // the zoom is on its way to zoomGoal
	zoomGoal  atomic.Int64
	lensErr   string
	lensErrAt time.Time

	picMu   sync.Mutex
	pic     []byte
	picTime time.Time
}

func newCamera(cfg CamConfig, user, pass string, book *presetBook, trial bool) *Camera {
	if cfg.Username != "" {
		user, pass = cfg.Username, cfg.Password
	}
	c := &Camera{cfg: cfg, cgi: newCGI(cfg.Host, cfg.HTTPPort, user, pass), vals: values{},
		book: book, trial: trial, stops: map[string]*time.Timer{}, support: map[string]Support{}, done: make(chan struct{})}
	if cfg.P2 && !cfg.NDI {
		c.p2 = newP2(cfg.Host, cfg.P2Port, user, pass)
	}
	go c.poll()
	return c
}

func (c *Camera) close() {
	close(c.done)
	c.halt()
	if c.p2 != nil {
		c.p2.close()
	}
}

// special values are read by hand in cgi.go rather than from the table.
var special = map[string]bool{"gain": true, "kelvin": true, "awb_kelvin": true, "zoom_pos": true, "focus_pos": true, "rec": true, "freq": true, "f_no": true}

// allIDs is everything the compatibility check asks about, what the panel shows first.
var allIDs = func() []string {
	ids := append(append([]string{}, mainIDs...), slowIDs...)
	ids = append(ids, "preview", "awb_kelvin", "focus_pos", "freq")
	have := map[string]bool{}
	for _, id := range ids {
		have[id] = true
	}
	for _, p := range params {
		if !have[p.ID] {
			ids = append(ids, p.ID)
		}
	}
	return ids
}()

// CamState is one camera in the page's state answer.
type CamState struct {
	Name   string    `json:"name"`
	Host   string    `json:"host"`
	NDI    bool      `json:"ndi"`
	Online bool      `json:"online"`
	Error  string    `json:"error,omitempty"`
	V      values    `json:"v"`
	P2     P2State   `json:"p2"`
	No     []string  `json:"no"` // not on this camera: the page leaves these out
	RO     []string  `json:"ro"`
	Lens   LensState `json:"lens"`
	F      Aperture  `json:"aperture"`
	Left   int       `json:"left"` // settings the compatibility check still has to ask about
}

// snapshot reports the camera; ids are extra settings the page is showing and wants kept fresh.
func (c *Camera) snapshot(ids []string) CamState {
	p2 := P2State{Link: "off"}
	if c.p2 != nil {
		p2 = c.p2.get()
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	c.seen = time.Now()
	if len(ids) > 0 {
		c.watch, c.watchT = ids, c.seen
	}
	s := CamState{Name: c.cfg.Name, Host: c.cfg.Host, NDI: c.cfg.NDI, Online: c.online, Error: c.err, V: maps.Clone(c.vals),
		P2: p2, No: []string{}, RO: []string{}, Left: len(c.todo), Lens: c.lens(), F: c.aperture()}
	for id, x := range c.support {
		switch x.State {
		case "no":
			s.No = append(s.No, id)
		case "ro":
			s.RO = append(s.RO, id)
		}
	}
	slices.Sort(s.No)
	slices.Sort(s.RO)
	return s
}

// Report is the outcome of the compatibility check.
type Report struct {
	Model   string    `json:"model"`
	Version string    `json:"version"`
	Total   int       `json:"total"`
	Left    int       `json:"left"`
	Items   []Support `json:"items"`
}

func (c *Camera) report() Report {
	c.mu.Lock()
	defer c.mu.Unlock()
	r := Report{Model: c.model, Version: c.version, Total: len(allIDs), Left: len(c.todo), Items: []Support{}}
	for _, id := range slices.Sorted(maps.Keys(c.support)) {
		r.Items = append(r.Items, c.support[id])
	}
	return r
}

// recheck starts the compatibility check over; the caller holds the lock.
func (c *Camera) recheck() {
	c.support = map[string]Support{}
	c.todo = append([]string{}, allIDs...)
	c.model, c.version = "", ""
}

// checkAgain is recheck for the user's button.
func (c *Camera) checkAgain() error {
	c.mu.Lock()
	defer c.mu.Unlock()
	if !c.online {
		return errors.New("Chưa kết nối được camera nên chưa kiểm tra được.")
	}
	c.recheck()
	return nil
}

// judge records how a read went; the caller holds the lock.
func (c *Camera) judge(id string, err error) {
	var missing unsupported
	old := c.support[id].State
	switch {
	case err == nil:
		if old != "ro" {
			c.support[id] = Support{ID: id, State: "ok"}
		}
	case errors.As(err, &missing):
		// A setting that has answered before is on the camera; a 404 now means remote control was switched off.
		if old != "ok" && old != "ro" {
			c.support[id] = Support{id, "no", err.Error()}
			delete(c.vals, id)
		}
	case old != "ok" && old != "ro":
		c.support[id] = Support{id, "busy", err.Error()}
	}
}

func (c *Camera) poll() {
	m, w, x, turn, failed := 0, 0, 0, 0, 0
	for {
		select {
		case <-c.done:
			return
		case <-time.After(40 * time.Millisecond):
		}
		c.mu.Lock()
		if c.busy > 0 || time.Since(c.seen) >= idleAfter {
			c.mu.Unlock()
			continue
		}
		watch := c.watch
		if time.Since(c.watchT) > 3*time.Second {
			watch = nil
		}
		var id string
		turn++
		switch {
		case c.online && len(c.todo) > 0 && turn%4 != 0:
			id, c.todo = c.todo[0], c.todo[1:]
		case c.online && len(watch) > 0 && (turn%2 == 0 || len(watch) > 8 && turn%4 != 0): // Half the reads go to what the page has open, more if it is long.
			w = (w + 1) % len(watch)
			id = watch[w]
		case c.online && turn%3 == 0:
			x = (x + 1) % len(slowIDs)
			id = slowIDs[x]
		default:
			m = (m + 1) % len(mainIDs)
			id = mainIDs[m]
		}
		skip, epoch, name := c.support[id].State == "no", c.epoch, c.online && c.model == "" && len(c.todo) < len(allIDs)
		c.mu.Unlock()
		if skip {
			continue
		}
		if name {
			model, version := c.cgi.identify()
			c.mu.Lock()
			c.model, c.version = cmp.Or(model, "không rõ"), version
			c.mu.Unlock()
		}
		got, err := c.cgi.read(id)

		c.mu.Lock()
		pause := false
		var gone unreachable
		switch {
		case err == nil:
			failed = 0
			if !c.online {
				c.recheck()
			}
			c.online, c.err = true, ""
			if epoch == c.epoch { // Otherwise a control has overtaken this answer.
				maps.Copy(c.vals, got)
			}
			c.judge(id, nil)
		case errors.As(err, &gone):
			c.online, c.err, pause = false, err.Error(), true
		default:
			failed++
			if failed >= len(mainIDs) { // A full round of refusals is a fault, not a missing function.
				c.online, c.err, pause = false, err.Error(), true
			} else if c.online {
				c.judge(id, err)
				if epoch == c.epoch {
					delete(c.vals, id)
				}
			}
		}
		c.mu.Unlock()
		if pause {
			time.Sleep(time.Second)
		}
	}
}

func (c *Camera) set(id string, v int) error {
	if done, err := c.preset(id, v); done {
		return err
	}
	if id == "zoom" || id == "focus" || id == "focus_pos" || id == "push_af" {
		c.halt() // the operator takes over from a preset
		c.mu.Lock()
		c.atPreset = 0
		c.mu.Unlock()
	}
	c.mu.Lock()
	c.busy++
	c.mu.Unlock()
	got, err := c.cgi.write(id, v)
	if id == "zoom" || id == "focus" {
		c.guard(id, v)
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	c.busy--
	c.epoch++
	maps.Copy(c.vals, got)
	var missing unsupported
	if c.online && errors.As(err, &missing) {
		state := "no"
		if s := c.support[id].State; s == "ok" || s == "ro" {
			state = "ro"
		}
		c.support[id] = Support{id, state, err.Error()}
	}
	return err
}

// preview shares one picture between the panel, the scopes and every page that is open.
func (c *Camera) preview() ([]byte, error) {
	c.picMu.Lock()
	defer c.picMu.Unlock()
	if time.Since(c.picTime) < 700*time.Millisecond {
		return c.pic, nil
	}
	b, err := c.cgi.snapshot()
	if err == nil {
		c.pic, c.picTime = b, time.Now()
	}
	return b, err
}

// guard stops a zoom or focus drive if the page falls silent while the button is held.
func (c *Camera) guard(id string, v int) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if t := c.stops[id]; t != nil {
		t.Stop()
		delete(c.stops, id)
	}
	if v != 50 {
		c.stops[id] = time.AfterFunc(1200*time.Millisecond, func() { c.cgi.write(id, 50) })
	}
}

func (c *Camera) shutter(mode string, step int) error {
	if c.cfg.NDI {
		return errors.New("Camera ở chế độ NDI|HX không cho chỉnh shutter từ xa.")
	}
	if c.p2 == nil {
		return errors.New("Shutter cần giao thức P2. Bật P2 cho camera này trong phần Thiết lập.")
	}
	if mode != "" {
		return c.p2.setMode(mode)
	}
	return c.p2.step(step)
}
