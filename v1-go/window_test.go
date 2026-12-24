//go:build !windows

package main

import (
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

// Each case runs a small program in the place of the window process.
func TestWindow(t *testing.T) {
	for name, c := range map[string]struct {
		script            string
		up                bool
		closed, inBrowser bool
	}{
		"closed by the user":        {"curl -s --noproxy '*' $URL >/dev/null; sleep 0.3", true, true, false},
		"does not start":            {"exit 3", false, false, false},
		"stays blank":               {"sleep 30", false, false, false},
		"crashes later":             {"curl -s --noproxy '*' $URL >/dev/null; sleep 0.3; exit 2", true, false, true},
		"browser hands the page on": {"exit 0", true, false, false},
	} {
		t.Run(name, func(t *testing.T) {
			t.Parallel()
			a := &App{quit: make(chan struct{}), scopes: newScopes()}
			var browsed atomic.Bool
			w := newWindow("", t.TempDir())
			w.patience, w.browser = 2*time.Second, func(string) { browsed.Store(true) }
			a.sawPage = w.sawPage
			srv := httptest.NewServer(a)
			defer srv.Close()
			w.url = srv.URL + "/"
			w.sawPage() // a visit from before must not count
			cmd := exec.Command("sh", "-c", strings.ReplaceAll(c.script, "$URL", w.url))
			if up := w.run(cmd); up != c.up {
				t.Fatal("up:", up)
			}
			closed := false
			select {
			case <-w.closed:
				closed = true
			case <-time.After(time.Second):
			}
			if closed != c.closed || browsed.Load() != c.inBrowser {
				t.Fatal("closed:", closed, "browser:", browsed.Load())
			}
		})
	}
}

// With no way to show the page, the user is told what to do and the reasons are in the log.
func TestNothingOpens(t *testing.T) {
	t.Parallel()
	w := newWindow("http://localhost:1/", filepath.Join(t.TempDir(), "new"))
	said := ""
	w.patience, w.browser, w.warn = 300*time.Millisecond, func(string) {}, func(s string) { said = s }
	if w.run(exec.Command("sh", "-c", "echo WebView2 is broken >&2; exit 1")) || w.run(exec.Command("/no/such/browser")) {
		t.Fatal("came up")
	}
	w.openBrowser()
	log, _ := os.ReadFile(w.logFile())
	if !strings.Contains(said, w.url) || !strings.Contains(said, w.logFile()) {
		t.Error(said)
	}
	for _, want := range []string{"WebView2 is broken", "browser không chạy được", "Không cách nào"} {
		if !strings.Contains(string(log), want) {
			t.Errorf("%q is not in the log:\n%s", want, log)
		}
	}
	// If the page does come up there is no message.
	said, w.browser = "", func(string) { w.sawPage() }
	if w.openBrowser(); said != "" {
		t.Error("needless message")
	}
}
