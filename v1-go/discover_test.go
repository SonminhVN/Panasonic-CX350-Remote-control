package main

import (
	"cx350rcp/lan"
	"net"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestNDINames(t *testing.T) {
	for name, want := range map[string]string{
		"AG-CX350 (Channel 1, 172.20.2.1)": "172.20.2.1",
		"AG-CX350 (Channel 1)":             "10.0.0.7", // from the address
		"TRICASTER (Output 1)":             "",
		"AW-UE150 (CAM 1, 10.0.0.9)":       "",
	} {
		f, ok := fromNDI(name, "10.0.0.7:5961")
		if ok != (want != "") || f.Host != want || ok && (f.Model != "AG-CX350" || !f.NDI) {
			t.Error(name, f, ok)
		}
	}
}

func TestNeighbours(t *testing.T) {
	addr := func(s string) net.Addr { ip, n, _ := net.ParseCIDR(s); n.IP = ip; return n }
	// the networks of a TriCaster Mini, a large office network, and what must be left alone
	got := lan.Neighbours([]net.Addr{addr("172.20.1.254/24"), addr("172.20.2.254/24"), addr("10.0.1.108/16"), addr("127.0.0.1/8"), addr("8.8.8.8/24"), addr("fe80::1/64")})
	have := map[string]bool{}
	for _, a := range got {
		have[a.String()] = true
	}
	if len(got) != 3*253 || !have["172.20.2.1"] || !have["10.0.1.1"] || have["172.20.1.254"] || have["10.0.2.1"] || have["8.8.8.1"] || have["172.20.1.255"] {
		t.Error(len(got), have["172.20.2.1"], have["10.0.1.1"])
	}
}

func TestDiscover(t *testing.T) {
	t.Parallel()
	serve := func(h http.HandlerFunc) string {
		s := httptest.NewServer(h)
		t.Cleanup(s.Close)
		return strings.TrimPrefix(s.URL, "http://")
	}
	login := false
	camera := serve(func(w http.ResponseWriter, r *http.Request) {
		login = login || r.Header.Get("Authorization") != ""
		if r.URL.RawQuery == "cmd=QID&res=1" {
			w.Write([]byte("OID:AG-CX350"))
		}
	})
	other := serve(func(w http.ResponseWriter, r *http.Request) { w.Write([]byte("<html>printer</html>")) })
	client := &http.Client{}
	if f, ok := ask(t.Context(), client, camera); !ok || !f.Sure || f.Model != "AG-CX350" || f.Host != "127.0.0.1" {
		t.Error(f, ok)
	}
	if f, ok := ask(t.Context(), client, other); ok {
		t.Error("a printer taken for a camera", f)
	}
	m := testMock(t)
	if f, ok := ask(t.Context(), client, m.http.Addr().String()); !ok || f.Sure {
		t.Error("a device that wants a login is only a maybe", f, ok)
	}
	a := &App{quit: make(chan struct{}), scopes: newScopes()}
	t.Cleanup(a.shutdown)
	if got := a.discoverAt(t.Context(), []string{other, camera, "127.0.0.1:1"}); len(got) != 1 || !got[0].Sure {
		t.Error(got)
	}
	if login {
		t.Error("a login was sent to an unknown device")
	}
}
