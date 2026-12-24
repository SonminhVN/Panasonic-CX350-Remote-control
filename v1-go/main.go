// CX350 RCP: a web control panel for one or more Panasonic AG-CX350 cameras.
package main

import (
	"cx350rcp/lan"
	"encoding/json"
	"flag"
	"fmt"
	"net"
	"net/http"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"sync/atomic"
	"syscall"
	"time"
)

func main() {
	port := flag.Int("port", 8350, "cổng của trang web")
	quiet := flag.Bool("no-browser", false, "không mở cửa sổ hay trình duyệt")
	inBrowser := flag.Bool("browser", false, "mở trong trình duyệt thay cho cửa sổ riêng")
	draw := flag.Int("draw", 0, "cách vẽ cửa sổ đầu tiên được thử: 0, 1 hoặc 2")
	file := flag.String("config", "", "tệp thiết lập")
	flag.Parse()

	path := *file
	if path == "" {
		path, _ = configPath()
	}
	cfg, err := loadConfig(path)
	if err != nil { // Keep an unreadable file for the owner to look at, and start clean.
		os.Rename(path, path+".loi")
		cfg = Config{}
	}

	var l net.Listener
	for p := *port; p < *port+10; p++ {
		if l, err = net.Listen("tcp", fmt.Sprintf("127.0.0.1:%d", p)); err == nil {
			*port = p
			break
		}
		version, ours := running(p)
		if !ours {
			continue
		}
		if version == appVersion { // A second double-click just brings the page back.
			allowForeground()
			if *inBrowser || !show(p) {
				browse(fmt.Sprintf("http://localhost:%d", p))
			}
			return
		}
		if l = replace(p); l != nil {
			*port = p
			break
		}
	}
	if l == nil && (*quiet || *inBrowser) { // The app's own window works without it.
		fmt.Fprintln(os.Stderr, "Không mở được cổng nào từ", *port)
		os.Exit(1)
	}

	app := &App{path: path, port: *port, quit: make(chan struct{}), scopes: newScopes(), book: newPresetBook(filepath.Join(filepath.Dir(path), "preset-ong-kinh.json"))}
	app.apply(cfg)
	address := fmt.Sprintf("http://localhost:%d", *port)
	win := newWindow(address, filepath.Dir(path))
	win.crashLog()
	native := newNative(app)
	var toFront atomic.Pointer[func()]
	app.sawPage = win.sawPage
	app.show = func() {
		if f := toFront.Load(); f != nil {
			(*f)()
			return
		}
		win.openBrowser()
	}
	if l != nil {
		go app.serve(l)
		fmt.Println("Mở", address)
	}

	done := make(chan struct{})
	switch {
	case *quiet:
	case *inBrowser:
		go win.openBrowser()
	default:
		go func() {
			broken := func() {
				toFront.Store(nil)
				win.openBrowser()
			}
			err := runNative(native, *draw%3, win.note, broken, func(show func()) { toFront.Store(&show) })
			toFront.Store(nil)
			if err == nil {
				close(done)
				return
			}
			win.note("Không mở được cửa sổ riêng: " + err.Error())
			win.open()
		}()
	}

	sig := make(chan os.Signal, 1)
	signal.Notify(sig, os.Interrupt, syscall.SIGTERM)
	select {
	case <-sig:
	case <-app.quit:
	case <-done:
	case <-win.closed:
	}
	closed := make(chan struct{})
	go func() { app.shutdown(); close(closed) }()
	select {
	case <-closed:
	case <-time.After(1500 * time.Millisecond): // a camera that does not answer must not hold up the end
	}
}

// replace asks another version of the app to quit and takes over its port.
func replace(port int) net.Listener {
	c := http.Client{Timeout: 2 * time.Second, Transport: &http.Transport{Proxy: nil}}
	if r, err := c.Post(fmt.Sprintf("http://127.0.0.1:%d/api/quit", port), "application/json", strings.NewReader("{}")); err == nil {
		r.Body.Close()
	}
	for range 50 {
		if l, err := net.Listen("tcp", fmt.Sprintf("127.0.0.1:%d", port)); err == nil {
			return l
		}
		time.Sleep(100 * time.Millisecond)
	}
	return nil
}

// show asks the running copy to bring its window to the front.
func show(port int) bool {
	c := http.Client{Timeout: 2 * time.Second, Transport: &http.Transport{Proxy: nil}}
	r, err := c.Post(fmt.Sprintf("http://127.0.0.1:%d/api/show", port), "application/json", strings.NewReader("{}"))
	if err != nil {
		return false
	}
	r.Body.Close()
	return r.StatusCode == 200
}

// running tells whether this app already serves the port, and in which version. The first releases gave none.
func running(port int) (version string, ours bool) {
	c := http.Client{Timeout: time.Second, Transport: &http.Transport{Proxy: nil}}
	r, err := c.Get(fmt.Sprintf("http://127.0.0.1:%d/api/hello", port))
	if err != nil {
		return "", false
	}
	defer r.Body.Close()
	var v map[string]string
	err = json.NewDecoder(r.Body).Decode(&v)
	return v["version"], err == nil && v["app"] == appName
}

func browse(url string) { lan.Browse(url) }
