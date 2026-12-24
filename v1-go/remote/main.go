// CX350 Remote finds the CX350 RCP app running on another computer of the network, such as the TriCaster, and opens
// its page in the browser. It then ends by itself: the page is served by the app.
package main

import (
	"context"
	"cx350rcp/lan"
	_ "embed"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"net"
	"net/http"
	"net/netip"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
)

const firstPort = 8350 // where the app listens unless something else has that port; then it takes the next

//go:embed page.html
var page []byte

type finder struct {
	file  string                      // remembers the last address
	hosts func() []string             // where to look
	probe func(address string) string // the version of the app at an address, or ""

	mu     sync.Mutex
	st     state
	seen   time.Time // when the page last asked
	loaded chan struct{}
	once   sync.Once
	over   chan struct{} // closed once the page has been sent on
}

type state struct {
	Go     string   `json:"go"`     // the address to open, once decided
	Found  []string `json:"found"`  // to choose from, when there are several
	Rounds int      `json:"rounds"` // searches completed
}

func newFinder(file string) *finder {
	return &finder{file: file, hosts: around, probe: probe, loaded: make(chan struct{}), over: make(chan struct{}), seen: time.Now()}
}

func around() []string {
	addrs, _ := net.InterfaceAddrs()
	hosts := []string{"127.0.0.1"}
	for _, a := range lan.Neighbours(addrs) {
		hosts = append(hosts, a.String())
	}
	return hosts
}

var client = &http.Client{Timeout: 2 * time.Second, Transport: &http.Transport{Proxy: nil, DisableKeepAlives: true,
	DialContext: (&net.Dialer{Timeout: 800 * time.Millisecond}).DialContext},
	CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}

func probe(address string) string {
	r, err := client.Get("http://" + address + "/api/hello")
	if err != nil {
		return ""
	}
	defer r.Body.Close()
	var v struct{ App, Version string }
	if json.NewDecoder(http.MaxBytesReader(nil, r.Body, 1<<10)).Decode(&v) != nil || v.App != "cx350-rcp" {
		return ""
	}
	if v.Version == "" {
		return "1.0"
	}
	return v.Version
}

// search asks all hosts at one port.
func (f *finder) search(ctx context.Context, port int) (found []string) {
	var wg sync.WaitGroup
	var mu sync.Mutex
	queue := make(chan string)
	for range 96 {
		wg.Go(func() {
			for h := range queue {
				if a := net.JoinHostPort(h, strconv.Itoa(port)); f.probe(a) != "" {
					mu.Lock()
					found = append(found, a)
					mu.Unlock()
				}
			}
		})
	}
	for _, h := range f.hosts() {
		if ctx.Err() != nil {
			break
		}
		queue <- h
	}
	close(queue)
	wg.Wait()
	slices.Sort(found)
	return found
}

// run looks until something is found, again and again, as the other computer or this one's network may still be
// starting. The last address is asked all the while, so that it is opened the moment it answers.
func (f *finder) run(ctx context.Context) {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	last, _ := os.ReadFile(f.file)
	if a, err := parse(string(last)); err == nil {
		go func() {
			for ctx.Err() == nil {
				if f.probe(a) != "" {
					f.choose(a)
					cancel()
					return
				}
				time.Sleep(300 * time.Millisecond)
			}
		}()
		select { // a head start, as it is nearly always the right one
		case <-ctx.Done():
		case <-time.After(1500 * time.Millisecond):
		}
	}
	for ctx.Err() == nil {
		found := f.search(ctx, firstPort)
		for p := firstPort + 1; len(found) == 0 && p < firstPort+3; p++ {
			found = f.search(ctx, p)
		}
		if ctx.Err() != nil {
			return
		}
		if len(found) == 1 {
			f.choose(found[0])
			return
		}
		f.mu.Lock()
		f.st.Found, f.st.Rounds = found, f.st.Rounds+1
		f.mu.Unlock()
		select {
		case <-ctx.Done():
		case <-time.After(2 * time.Second):
		}
	}
}

func (f *finder) choose(address string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.st.Go != "" {
		return
	}
	f.st.Go = "http://" + address + "/"
	os.MkdirAll(filepath.Dir(f.file), 0o700)
	os.WriteFile(f.file, []byte(address), 0o600)
}

// parse accepts what a person may type: an address with or without the port, or the whole link.
func parse(s string) (string, error) {
	s = strings.TrimSpace(s)
	if u, err := url.Parse(s); err == nil && u.Host != "" {
		s = u.Host
	}
	if a, err := netip.ParseAddr(s); err == nil {
		return net.JoinHostPort(a.String(), strconv.Itoa(firstPort)), nil
	}
	if a, err := netip.ParseAddrPort(s); err == nil {
		return a.String(), nil
	}
	return "", errors.New("Nhập địa chỉ IP, ví dụ 10.0.1.108")
}

func (f *finder) serve(l net.Listener) error {
	host := l.Addr().String()
	m := http.NewServeMux()
	m.HandleFunc("GET /{$}", func(w http.ResponseWriter, r *http.Request) {
		f.once.Do(func() { close(f.loaded) })
		w.Header().Set("Content-Type", "text/html; charset=utf-8")
		w.Write(page)
	})
	m.HandleFunc("GET /state", func(w http.ResponseWriter, r *http.Request) {
		f.mu.Lock()
		defer f.mu.Unlock()
		f.seen = time.Now()
		json.NewEncoder(w).Encode(f.st)
		if f.st.Go != "" {
			select {
			case <-f.over:
			default:
				close(f.over)
			}
		}
	})
	m.HandleFunc("POST /connect", func(w http.ResponseWriter, r *http.Request) {
		var in struct{ Address string }
		if json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<10)).Decode(&in) != nil {
			http.Error(w, "Địa chỉ không đúng.", 400)
			return
		}
		a, err := parse(in.Address)
		if err != nil {
			http.Error(w, err.Error(), 400)
			return
		}
		if f.probe(a) == "" {
			http.Error(w, "Không thấy CX350 RCP ở "+a+".", 404)
			return
		}
		f.choose(a)
	})
	return http.Serve(l, http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Cache-Control", "no-store")
		w.Header().Set("X-Frame-Options", "DENY")
		// Only this tool's own page may talk to it.
		if r.Host != host || r.Method == "POST" && r.Header.Get("Origin") != "http://"+host {
			http.Error(w, "Forbidden", 403)
			return
		}
		m.ServeHTTP(w, r)
	}))
}

// open brings up the page: in the usual browser, or else in any that is installed.
func (f *finder) open(address string, patience time.Duration) bool {
	tries := []func(){func() { lan.Browse(address) }}
	for _, exe := range lan.AppBrowsers() {
		tries = append(tries, func() { exec.Command(exe, address).Start() })
	}
	for _, try := range tries {
		try()
		select {
		case <-f.loaded:
			return true
		case <-time.After(patience):
		}
	}
	return false
}

func main() {
	quiet := flag.Bool("no-browser", false, "only print the address")
	file := flag.String("file", "", "where the last address is kept")
	flag.Parse()
	if *file == "" {
		dir, _ := os.UserConfigDir()
		*file = filepath.Join(dir, "CX350-RCP", "remote.txt")
	}
	l, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		warn("Không mở được CX350 Remote: " + err.Error())
		os.Exit(1)
	}
	f := newFinder(*file)
	go f.serve(l)
	go f.run(context.Background())
	address := "http://" + l.Addr().String() + "/"
	fmt.Println(address)
	if !*quiet && !f.open(address, 10*time.Second) {
		f.mu.Lock()
		at := f.st.Go
		f.mu.Unlock()
		if at == "" {
			at = address
		}
		warn("Máy không tự mở được trình duyệt.\n\nHãy mở một trình duyệt bất kỳ và nhập: " + at)
	}
	for {
		select {
		case <-f.over:
			time.Sleep(3 * time.Second) // let the answer reach the page
			return
		case <-time.After(5 * time.Second):
			f.mu.Lock()
			gone := time.Since(f.seen) > 3*time.Minute // a tab in the background asks only once a minute
			f.mu.Unlock()
			if gone {
				return
			}
		}
	}
}
