package main

import (
	"cx350rcp/lan"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime/debug"
	"sync"
	"time"
)

// The page in a browser: how the app is shown where it has no window of its own, or when that fails.

// Window opens the page and tells when the user has closed it.
type Window struct {
	url, data string
	closed    chan struct{} // closed when the user has shut the window
	loaded    chan struct{} // receives whenever this computer fetches the page
	patience  time.Duration // how long a window may take to fetch it
	browser   func(url string)
	warn      func(text string) // a system message, for when no page can be shown at all
}

func newWindow(url, data string) *Window {
	return &Window{url: url, data: data, closed: make(chan struct{}), loaded: make(chan struct{}, 1), patience: 15 * time.Second, browser: browse, warn: warn}
}

// sawPage is called by the web server when a program on this computer fetches the page.
func (w *Window) sawPage() {
	select {
	case w.loaded <- struct{}{}:
	default:
	}
}

// open shows the page in a browser window without tabs and address bar, or else in the ordinary browser.
func (w *Window) open() {
	for _, exe := range lan.AppBrowsers() {
		cmd := exec.Command(exe, "--app="+w.url, "--user-data-dir="+filepath.Join(w.data, "browser"), "--no-first-run",
			"--no-default-browser-check", "--window-size=1500,960")
		if w.run(cmd) {
			return
		}
	}
	w.openBrowser() // Nobody can tell when a browser tab closes, so the app then runs until it is told to quit.
}

// openBrowser uses the ordinary browser and tells the user what to do if that does not bring up the page either.
func (w *Window) openBrowser() {
	w.forget()
	w.browser(w.url)
	select {
	case <-w.loaded:
	case <-time.After(w.patience):
		w.note("Không cách nào mở được trang điều khiển.")
		w.warn("CX350 RCP đang chạy nhưng máy không mở được cửa sổ hay trình duyệt nào.\n\n" +
			"Hãy mở một trình duyệt bất kỳ và nhập: " + w.url + "\n\n" +
			"Chi tiết lỗi: " + w.logFile())
	}
}

// forget drops the signal of an earlier visit to the page.
func (w *Window) forget() {
	select {
	case <-w.loaded:
	default:
	}
}

func (w *Window) logFile() string { return filepath.Join(w.data, "nhat-ky.txt") }

// note adds a line to the log, which starts afresh once it has grown large.
func (w *Window) note(text string) {
	mode := os.O_CREATE | os.O_WRONLY | os.O_APPEND
	if s, err := os.Stat(w.logFile()); err == nil && s.Size() > 256<<10 {
		mode = os.O_CREATE | os.O_WRONLY | os.O_TRUNC
	}
	os.MkdirAll(w.data, 0o700)
	if f, err := os.OpenFile(w.logFile(), mode, 0o600); err == nil {
		fmt.Fprintf(f, "%s %s %s\n", time.Now().Format("2006-01-02 15:04:05"), appVersion, text)
		f.Close()
	}
}

// run starts a browser and reports whether the page appeared: a window that stays blank counts as failed. Its later
// end means that the user has closed it, unless it ends at once because a copy already running took the page.
func (w *Window) run(cmd *exec.Cmd) bool {
	w.forget()
	said := &tail{}
	cmd.Stderr = said
	name := filepath.Base(cmd.Path)
	if err := cmd.Start(); err != nil {
		w.note(name + " không chạy được: " + err.Error())
		return false
	}
	end := make(chan error, 1)
	go func() { end <- cmd.Wait() }()
	select {
	case err := <-end:
		if err != nil {
			w.note(fmt.Sprintf("%s không mở được: %v. %s", name, err, said))
		}
		return err == nil
	case <-w.loaded:
	case <-time.After(w.patience):
		cmd.Process.Kill()
		w.note(fmt.Sprintf("%s mở nhưng không hiện trang. %s", name, said))
		return false
	}
	go func() {
		if err := <-end; err != nil { // It crashed: bring the page back rather than taking the cameras down with it.
			w.note(fmt.Sprintf("%s dừng đột ngột: %v. %s", name, err, said))
			w.openBrowser()
			return
		}
		close(w.closed)
	}()
	return true
}

// crashLog sends the last words of a crashing program to the log.
func (w *Window) crashLog() {
	os.MkdirAll(w.data, 0o700)
	if f, err := os.OpenFile(filepath.Join(w.data, "loi-dung-dot-ngot.txt"), os.O_CREATE|os.O_WRONLY|os.O_APPEND, 0o600); err == nil {
		debug.SetCrashOutput(f, debug.CrashOptions{})
		f.Close()
	}
}

// tail keeps the last words of a program for the log.
type tail struct {
	mu sync.Mutex
	b  []byte
}

func (t *tail) Write(p []byte) (int, error) {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.b = append(t.b, p...)
	if len(t.b) > 2000 {
		t.b = t.b[len(t.b)-2000:]
	}
	return len(p), nil
}

func (t *tail) String() string {
	t.mu.Lock()
	defer t.mu.Unlock()
	return string(t.b)
}
