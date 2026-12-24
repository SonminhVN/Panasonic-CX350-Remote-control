package main

import (
	"cmp"
	"context"
	"cx350rcp/lan"
	"io"
	"net"
	"net/http"
	"net/netip"
	"regexp"
	"slices"
	"strings"
	"sync"
	"time"
)

// Found is a camera seen in the network.
type Found struct {
	Host  string `json:"host"`
	Model string `json:"model"`
	NDI   bool   `json:"ndi"`  // it is sending NDI|HX
	Sure  bool   `json:"sure"` // it has given its model, or its NDI name says it
}

var (
	anyIPv4  = regexp.MustCompile(`\b\d{1,3}(?:\.\d{1,3}){3}\b`)
	camModel = regexp.MustCompile(`\b(?:AG|AJ)-(?:CX|UPX)\d+\w*`)
)

// fromNDI reads a camera from the name of its NDI source, such as "AG-CX350 (Channel 1, 172.20.2.1)", or from the
// address that the source was found at.
func fromNDI(name, address string) (Found, bool) {
	model := camModel.FindString(strings.ToUpper(name))
	if model == "" {
		return Found{}, false
	}
	for _, s := range []string{name, address} {
		if a, err := netip.ParseAddr(anyIPv4.FindString(s)); err == nil {
			return Found{Host: a.String(), Model: model, NDI: true, Sure: true}, true
		}
	}
	return Found{}, false
}

// ask puts the harmless question for the model to an address. No login is ever sent to an unknown device.
func ask(ctx context.Context, client *http.Client, host string) (Found, bool) {
	req, err := http.NewRequestWithContext(ctx, "GET", "http://"+host+"/cgi-bin/aw_cam?cmd=QID&res=1", nil)
	if err != nil {
		return Found{}, false
	}
	r, err := client.Do(req)
	if err != nil {
		return Found{}, false
	}
	defer r.Body.Close()
	b, _ := io.ReadAll(io.LimitReader(r.Body, 200))
	body := strings.TrimSpace(string(b))
	name, _, _ := strings.Cut(host, ":")
	if model, ok := strings.CutPrefix(body, "OID:"); ok && r.StatusCode == 200 {
		return Found{Host: name, Model: model, Sure: true}, true
	}
	// Something that wants a login for this very address may be a camera; the user decides.
	if r.StatusCode == 401 && len(r.Header.Values("WWW-Authenticate")) > 0 {
		return Found{Host: name}, true
	}
	return Found{}, false
}

// discover looks for cameras among the NDI sources and in the networks of this computer. It takes a few seconds.
func (a *App) discover(ctx context.Context) []Found {
	addrs, _ := net.InterfaceAddrs()
	var hosts []string
	for _, x := range lan.Neighbours(addrs) {
		hosts = append(hosts, x.String())
	}
	return a.discoverAt(ctx, hosts)
}

func (a *App) discoverAt(ctx context.Context, hosts []string) []Found {
	ctx, cancel := context.WithTimeout(ctx, 25*time.Second)
	defer cancel()
	client := &http.Client{Timeout: 1500 * time.Millisecond, Transport: &http.Transport{Proxy: nil, DisableKeepAlives: true,
		DialContext: (&net.Dialer{Timeout: 700 * time.Millisecond}).DialContext},
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	var mu sync.Mutex
	found := map[string]Found{}
	add := func(f Found) {
		mu.Lock()
		defer mu.Unlock()
		old := found[f.Host]
		found[f.Host] = Found{f.Host, cmp.Or(f.Model, old.Model), f.NDI || old.NDI, f.Sure || old.Sure}
	}
	var wg sync.WaitGroup
	wg.Go(func() { // NDI announces itself within a few seconds
		for until := time.Now().Add(4 * time.Second); time.Now().Before(until) && ctx.Err() == nil; pause(ctx, 400*time.Millisecond) {
			if st := a.scopes.ndi(false); st.Error != "" && a.scopes.missing() {
				return
			}
		}
		a.scopes.mu.Lock()
		defer a.scopes.mu.Unlock()
		for name, address := range a.scopes.known {
			if f, ok := fromNDI(name, address); ok {
				add(f)
			}
		}
	})
	queue := make(chan string)
	for range 96 {
		wg.Go(func() {
			for h := range queue {
				if f, ok := ask(ctx, client, h); ok {
					add(f)
				}
			}
		})
	}
	for _, h := range hosts {
		select {
		case queue <- h:
		case <-ctx.Done():
		}
	}
	close(queue)
	wg.Wait()
	out := []Found{}
	for _, f := range found {
		out = append(out, f)
	}
	slices.SortFunc(out, func(a, b Found) int {
		if a.Sure != b.Sure {
			return b2i(b.Sure) - b2i(a.Sure)
		}
		x, _ := netip.ParseAddr(a.Host)
		y, _ := netip.ParseAddr(b.Host)
		return x.Compare(y)
	})
	return out
}

// missing tells that there is no NDI library to wait for.
func (s *Scopes) missing() bool { s.mu.Lock(); defer s.mu.Unlock(); return s.libErr != nil }
