package main

import (
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

func start(t *testing.T, last string, hosts []string, at func(string) string) (*finder, string) {
	f := newFinder(filepath.Join(t.TempDir(), "x", "remote.txt"))
	if last != "" {
		os.MkdirAll(filepath.Dir(f.file), 0o700)
		os.WriteFile(f.file, []byte(last), 0o600)
	}
	f.hosts, f.probe = func() []string { return hosts }, at
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { l.Close() })
	go f.serve(l)
	go f.run(t.Context())
	return f, "http://" + l.Addr().String()
}

func (f *finder) now() state { f.mu.Lock(); defer f.mu.Unlock(); return f.st }

func wait(t *testing.T, what string, f func() bool) {
	t.Helper()
	for range 100 {
		if f() {
			return
		}
		time.Sleep(50 * time.Millisecond)
	}
	t.Fatal("never:", what)
}

func only(good ...string) func(string) string {
	return func(a string) string {
		for _, g := range good {
			if a == g {
				return "1.7"
			}
		}
		return ""
	}
}

func post(url, origin, body string) int {
	r, _ := http.NewRequest("POST", url+"/connect", strings.NewReader(body))
	r.Header.Set("Origin", origin)
	a, err := http.DefaultClient.Do(r)
	if err != nil {
		return 0
	}
	a.Body.Close()
	return a.StatusCode
}

func TestFinds(t *testing.T) {
	hosts := []string{"10.0.1.1", "10.0.1.108", "10.0.1.109"}
	f, url := start(t, "", hosts, only("10.0.1.108:8350"))
	wait(t, "found", func() bool { return f.now().Go == "http://10.0.1.108:8350/" })
	if b, _ := os.ReadFile(f.file); string(b) != "10.0.1.108:8350" {
		t.Error("not remembered", string(b))
	}
	r, _ := http.Get(url + "/state")
	b, _ := io.ReadAll(r.Body)
	if !strings.Contains(string(b), "10.0.1.108:8350") {
		t.Error(string(b))
	}
	select {
	case <-f.over:
	case <-time.After(time.Second):
		t.Error("should end after telling the page")
	}
	f, _ = start(t, "", hosts, only("10.0.1.109:8351"))
	wait(t, "the next port", func() bool { return f.now().Go == "http://10.0.1.109:8351/" })
	f, _ = start(t, "192.168.9.9:8350", hosts, only("192.168.9.9:8350", "10.0.1.1:8350"))
	wait(t, "the last address", func() bool { return f.now().Go == "http://192.168.9.9:8350/" })
}

func TestStartedLater(t *testing.T) {
	var up atomic.Bool
	f, _ := start(t, "", []string{"10.0.0.2"}, func(a string) string {
		if up.Load() && a == "10.0.0.2:8350" {
			return "1.7"
		}
		return ""
	})
	wait(t, "a round", func() bool { return f.now().Rounds > 0 })
	up.Store(true)
	wait(t, "found later", func() bool { return f.now().Go != "" })
}

// At the start of Windows the network comes up late, while the search of all addresses is slow.
func TestLastAddressDuringSearch(t *testing.T) {
	var up atomic.Bool
	hosts := make([]string, 400)
	for i := range hosts {
		hosts[i] = "10.0.0.2"
	}
	f, _ := start(t, "10.0.1.108:8350", hosts, func(a string) string {
		if a == "10.0.1.108:8350" && up.Load() {
			return "1.7"
		}
		if a != "10.0.1.108:8350" {
			time.Sleep(800 * time.Millisecond)
		}
		return ""
	})
	time.Sleep(2 * time.Second)
	up.Store(true)
	began := time.Now()
	wait(t, "the last address", func() bool { return f.now().Go != "" })
	if d := time.Since(began); d > time.Second {
		t.Error("took", d)
	}
}

func TestChoice(t *testing.T) {
	f, url := start(t, "", []string{"10.0.0.2", "10.0.0.3"}, only("10.0.0.2:8350", "10.0.0.3:8350"))
	wait(t, "both", func() bool { return len(f.now().Found) == 2 })
	if f.now().Go != "" {
		t.Error("must ask")
	}
	if c := post(url, "http://evil.example", `{"address":"10.0.0.3"}`); c != 403 {
		t.Error("another site got in", c)
	}
	if post(url, url, `{"address":"hello"}`) != 400 || post(url, url, `{"address":"10.0.0.9"}`) != 404 {
		t.Error("bad addresses")
	}
	if post(url, url, `{"address":"http://10.0.0.3:8350/"}`) != 200 || f.now().Go != "http://10.0.0.3:8350/" {
		t.Error(f.now())
	}
}

func TestProbe(t *testing.T) {
	for body, want := range map[string]string{`{"app":"cx350-rcp","version":"1.6.2"}`: "1.6.2", `{"app":"cx350-rcp"}`: "1.0", `{"app":"other"}`: "", `<html>`: ""} {
		s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { io.WriteString(w, body) }))
		if got := probe(strings.TrimPrefix(s.URL, "http://")); got != want {
			t.Error(body, got)
		}
		s.Close()
	}
}
