package main

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"sync"
	"time"
)

// copyGroups are the kinds of settings that can be carried from one camera to others.
var copyGroups = []Group{
	{"exposure", "Iris và gain", ""},
	{"wb", "White balance", ""},
	{"level", "Gain R/B và pedestal", ""},
	{"chroma", "Chroma và matrix", ""},
	{"cc", "Color correction", ""},
	{"detail", "Detail và da", ""},
	{"gamma", "Gamma", ""},
	{"knee", "Knee và white clip", ""},
}

// CopyState is the progress of a copy; the last one stays until the next begins.
type CopyState struct {
	ID      int      `json:"id"` // counts the copies made, 0 before the first
	Running bool     `json:"running"`
	From    string   `json:"from"`
	To      []string `json:"to"`
	Done    int      `json:"done"`
	Total   int      `json:"total"`
	Changed int      `json:"changed"`
	Text    string   `json:"text"`   // the outcome in words
	Failed  []string `json:"failed"` // what a camera would not take
}

type copier struct {
	mu   sync.Mutex
	st   CopyState
	stop context.CancelFunc
}

func (k *copier) state() CopyState {
	k.mu.Lock()
	defer k.mu.Unlock()
	s := k.st
	s.Failed, s.To = slices.Clone(s.Failed), slices.Clone(s.To)
	return s
}

func (k *copier) cancel() {
	k.mu.Lock()
	defer k.mu.Unlock()
	if k.stop != nil {
		k.stop()
	}
}

// copyIDs lists the settings of the chosen groups in the order in which a camera accepts them: modes before the
// values that depend on them.
func copyIDs(chosen []string) (ids []string) {
	add := func(id string) { ids = append(ids, id) }
	for _, g := range copyGroups {
		if !slices.Contains(chosen, g.ID) {
			continue
		}
		if g.ID == "exposure" {
			add("gain")
		}
		for i := range params {
			p := &params[i]
			if p.Group != g.ID || p.Read || p.ID == "iris" {
				continue
			}
			add(p.ID)
			if p.ID == "wb" {
				add("kelvin")
			}
		}
		if g.ID == "exposure" {
			add("iris")
		}
	}
	return ids
}

// copySettings starts carrying settings from one camera to others.
func (a *App) copySettings(from int, to []int, chosen []string) error {
	a.mu.RLock()
	cams := slices.Clone(a.cams)
	a.mu.RUnlock()
	ids := copyIDs(chosen)
	if from < 0 || from >= len(cams) || len(to) == 0 {
		return errors.New("Chọn ít nhất một camera để dán.")
	}
	if len(ids) == 0 {
		return errors.New("Chọn ít nhất một nhóm thông số.")
	}
	src := cams[from]
	if !src.isOnline() {
		return fmt.Errorf("%s đang mất kết nối nên chưa sao chép được.", src.cfg.Name)
	}
	var dst []*Camera
	var names []string
	for _, i := range to {
		if i < 0 || i >= len(cams) || i == from || slices.Contains(dst, cams[i]) {
			return errBad
		}
		if !cams[i].isOnline() {
			return fmt.Errorf("%s đang mất kết nối. Bỏ chọn camera này hoặc kết nối lại.", cams[i].cfg.Name)
		}
		dst, names = append(dst, cams[i]), append(names, cams[i].cfg.Name)
	}
	k := &a.copier
	k.mu.Lock()
	defer k.mu.Unlock()
	if k.st.Running {
		return errors.New("Đang sao chép. Đợi xong hoặc bấm Dừng.")
	}
	ctx, cancel := context.WithCancel(context.Background())
	k.stop = cancel
	k.st = CopyState{ID: k.st.ID + 1, Running: true, From: src.cfg.Name, To: names, Total: len(ids) * (1 + len(dst))}
	go k.run(ctx, src, dst, ids)
	return nil
}

func (c *Camera) isOnline() bool { c.mu.Lock(); defer c.mu.Unlock(); return c.online }

func (c *Camera) has(id string) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	s := c.support[id].State
	return s != "no" && s != "ro"
}

func (k *copier) run(ctx context.Context, src *Camera, dst []*Camera, ids []string) {
	step := func() { k.mu.Lock(); k.st.Done++; k.mu.Unlock() }
	fail := func(c *Camera, id string) {
		k.mu.Lock()
		k.st.Failed = append(k.st.Failed, c.cfg.Name+": "+nameOf(id))
		k.mu.Unlock()
	}
	// Read everything first, so that all cameras get the same moment.
	want := values{}
	for _, id := range ids {
		if ctx.Err() != nil {
			break
		}
		if src.has(id) {
			if got, err := src.cgi.read(id); err == nil {
				for x, v := range got {
					want[x] = v
				}
			}
		}
		step()
	}
	var wg sync.WaitGroup
	for _, c := range dst {
		wg.Go(func() {
			for _, id := range ids {
				if ctx.Err() != nil {
					return
				}
				changed, err := c.take(ctx, id, want)
				if err != nil {
					fail(c, id)
				}
				k.mu.Lock()
				k.st.Done++
				if changed {
					k.st.Changed++
				}
				k.mu.Unlock()
			}
		})
	}
	wg.Wait()
	k.mu.Lock()
	defer k.mu.Unlock()
	s := &k.st
	slices.Sort(s.Failed)
	s.Text = fmt.Sprintf("Đã sao chép từ %s sang %s: %d thông số thay đổi.", s.From, strings.Join(s.To, ", "), s.Changed)
	if ctx.Err() != nil {
		s.Text = fmt.Sprintf("Đã dừng. %d thông số đã thay đổi.", s.Changed)
	} else if s.Changed == 0 && len(s.Failed) == 0 {
		s.Text = fmt.Sprintf("%s đã giống %s, không có gì thay đổi.", strings.Join(s.To, ", "), s.From)
	}
	k.stop()
	s.Running, k.stop = false, nil
}

// take gives a camera one of the wanted values, if it differs. Settings are kept in a memory with limited write
// cycles, so nothing is written needlessly.
func (c *Camera) take(ctx context.Context, id string, want values) (changed bool, err error) {
	v, known := want[id]
	switch id {
	case "gain":
		if want["agc"] == 1 {
			id, v, known = "agc", 1, true
		}
	case "kelvin":
		if want["wb"] != 3 || !known || v == 0 {
			return false, nil // only the VAR temperature can be set
		}
		return c.kelvinTo(ctx, v)
	case "awb_r", "awb_b", "awb_g":
		if w := want["wb"]; w != 1 && w != 2 {
			return false, nil // these belong to the A and B memories
		}
	case "iris":
		if want["iris_auto"] != 0 {
			return false, nil
		}
	}
	if !known {
		return false, nil // the first camera does not have it, or would not tell
	}
	if id != "agc" && !c.has(id) {
		return false, nil
	}
	read := id
	if id == "agc" {
		read = "gain"
	}
	now, err := c.cgi.read(read)
	if err != nil {
		return false, err
	}
	c.learn(now)
	if have, ok := now[id]; ok && have == v {
		return false, nil
	}
	if err := c.set(id, v); err != nil {
		return false, err
	}
	return true, nil
}

// kelvinTo steps the colour temperature to a value, as the camera takes only steps of a size that it does not tell.
func (c *Camera) kelvinTo(ctx context.Context, target int) (changed bool, err error) {
	perStep := 0.0
	best := 1 << 30
	for range 80 {
		if ctx.Err() != nil {
			return changed, nil
		}
		got, err := c.cgi.read("kelvin")
		if err != nil {
			return changed, err
		}
		now := got["kelvin"]
		c.learn(got)
		off := target - now
		if now == 0 {
			return changed, errors.New("Camera chưa báo nhiệt màu.")
		}
		dist := max(off, -off)
		if dist == 0 || dist >= best && perStep > 0 && float64(dist) <= perStep {
			return changed, nil // as near as the camera's own steps allow
		}
		best = min(best, dist)
		n := 1
		if perStep > 0 {
			n = max(1, min(10, int(float64(dist)/perStep+.5)))
			if float64(dist) < perStep/2 {
				return changed, nil
			}
		}
		if off < 0 {
			n = -n
		}
		if err := c.set("kelvin_step", n); err != nil {
			return changed, err
		}
		changed = true
		c.mu.Lock()
		after := c.vals["kelvin"]
		c.mu.Unlock()
		if after == now {
			time.Sleep(200 * time.Millisecond) // the camera may take a moment to report it
			if got, err := c.cgi.read("kelvin"); err == nil {
				after = got["kelvin"]
			}
		}
		if d := after - now; d != 0 {
			perStep = float64(max(d, -d)) / float64(max(n, -n))
		} else {
			return changed, errors.New("Camera không đổi nhiệt màu.")
		}
	}
	return changed, nil
}
