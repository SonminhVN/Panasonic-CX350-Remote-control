// Package lan holds what the app and its remote starter share: looking around the network and opening a browser.
package lan

import (
	"encoding/binary"
	"net"
	"net/netip"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
)

// Neighbours lists the addresses of the networks that this computer is connected to, except its own. Of a large
// network only the part around the computer is taken.
func Neighbours(addrs []net.Addr) (out []netip.Addr) {
	seen, own := map[netip.Addr]bool{}, map[netip.Addr]bool{}
	var nets []netip.Prefix
	for _, a := range addrs {
		p, err := netip.ParsePrefix(a.String())
		if err != nil || !p.Addr().Is4() || !p.Addr().IsPrivate() && !p.Addr().IsLinkLocalUnicast() {
			continue
		}
		own[p.Addr()] = true
		if p.Bits() < 24 {
			p = netip.PrefixFrom(p.Addr(), 24)
		}
		nets = append(nets, p.Masked())
	}
	for _, p := range nets {
		if len(out) > 4096 {
			break
		}
		b := p.Addr().As4()
		first, size := binary.BigEndian.Uint32(b[:]), uint32(1)<<(32-p.Bits())
		for i := uint32(1); i+1 < size; i++ { // not the network's own and its broadcast address
			var x [4]byte
			binary.BigEndian.PutUint32(x[:], first+i)
			if a := netip.AddrFrom4(x); !seen[a] && !own[a] {
				seen[a] = true
				out = append(out, a)
			}
		}
	}
	return out
}

// Browse opens the ordinary browser.
func Browse(url string) {
	switch runtime.GOOS {
	case "windows":
		exec.Command("rundll32", "url.dll,FileProtocolHandler", url).Start()
	case "darwin":
		exec.Command("open", url).Start()
	default:
		exec.Command("xdg-open", url).Start()
	}
}

// AppBrowsers lists the installed browsers that can be started directly.
func AppBrowsers() (out []string) {
	var list []string
	switch runtime.GOOS {
	case "windows":
		for _, dir := range []string{os.Getenv("ProgramFiles(x86)"), os.Getenv("ProgramFiles"), os.Getenv("LocalAppData")} {
			list = append(list, filepath.Join(dir, `Microsoft\Edge\Application\msedge.exe`), filepath.Join(dir, `Google\Chrome\Application\chrome.exe`))
		}
	case "darwin":
		list = []string{"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome", "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"}
	}
	for _, f := range list {
		if exists(f) {
			out = append(out, f)
		}
	}
	return out
}

func exists(f string) bool { s, err := os.Stat(f); return err == nil && !s.IsDir() }
