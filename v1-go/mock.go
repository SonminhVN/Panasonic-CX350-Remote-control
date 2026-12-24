package main

import (
	"bytes"
	"encoding/binary"
	"errors"
	"fmt"
	"image"
	"image/color"
	"image/jpeg"
	"net"
	"net/http"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"
)

// Mock stands in for a camera in the trial mode and the tests. It is written from the same documents
// as the client, so it proves the two agree, not that a real CX350 does.
type Mock struct {
	mu      sync.Mutex
	regs    map[string]string // control command name -> data
	missing map[string]bool   // commands to answer with 404
	all404  bool
	agc     bool
	rec     bool
	kelvin  int
	tellsF  bool
	zoom    axis
	focus   axis
	log     []string
	mode    string
	speed   int
	http    net.Listener
	tcp     net.Listener
	udp     *net.UDPConn
	peer    *net.UDPAddr
	conns   []net.Conn
}

const mockUser, mockPass = "demo", "demo-pass"

var mockSpeeds = []uint16{50, 60, 100, 120, 250, 500, 1000, 2000}

func newMock() (*Mock, error) {
	m := &Mock{regs: map[string]string{}, missing: map[string]bool{}, kelvin: 5600, mode: "FIX", speed: 1,
		zoom: axis{pos: 0x800, perSpeed: 20}, focus: axis{pos: 0x900, perSpeed: 20}}
	for _, p := range params {
		v := max(p.Zero, p.Min)
		m.regs[p.set] = fmt.Sprintf("%0*X", p.width, v)
	}
	m.regs["OGU"], m.regs["ORV"], m.regs["OAW"] = "08", "266", "3"
	var err1, err2, err3 error
	m.http, err1 = net.Listen("tcp", "127.0.0.1:0")
	m.tcp, err2 = net.Listen("tcp", "127.0.0.1:0")
	m.udp, err3 = net.ListenUDP("udp4", &net.UDPAddr{IP: net.IPv4(127, 0, 0, 1)})
	if err := errors.Join(err1, err2); err != nil {
		if m.http != nil {
			m.http.Close()
		}
		if m.tcp != nil {
			m.tcp.Close()
		}
		return nil, err
	}
	go http.Serve(m.http, m)
	go m.acceptP2()
	if err3 == nil {
		go m.listenUDP()
	} else {
		m.udp = nil // Without UDP the trial camera only lacks the shutter display.
	}
	return m, nil
}

func (m *Mock) config(name string) CamConfig {
	return CamConfig{Name: name, Host: "127.0.0.1", HTTPPort: m.http.Addr().(*net.TCPAddr).Port, P2: true,
		P2Port: m.tcp.Addr().(*net.TCPAddr).Port}
}

func (m *Mock) close() {
	m.http.Close()
	m.tcp.Close()
	if m.udp != nil {
		m.udp.Close()
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, c := range m.conns {
		c.Close()
	}
}

func (m *Mock) saw(cmd string) bool {
	m.mu.Lock()
	defer m.mu.Unlock()
	for _, l := range m.log {
		if l == cmd {
			return true
		}
	}
	return false
}

var stepK = regexp.MustCompile(`^(OSI:1E|OSI:1F|OSJ:48|OSJ:49):([1-9A])$`)

func (m *Mock) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	got := map[string]string{}
	for _, f := range authParam.FindAllStringSubmatch(r.Header.Get("Authorization"), -1) {
		got[f[1]] = f[2] + f[3]
	}
	want := md5hex(strings.Join([]string{md5hex(mockUser + ":Control:" + mockPass), "n1", got["nc"], got["cnonce"], "auth",
		md5hex("GET:" + r.RequestURI)}, ":"))
	if got["response"] != want {
		w.Header().Set("WWW-Authenticate", `Digest realm="Control", nonce="n1", qop="auth"`)
		w.WriteHeader(401)
		return
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	cmd := r.FormValue("cmd")
	if m.all404 || m.missing[strings.TrimPrefix(r.URL.Path, "/cgi-bin/")] {
		w.WriteHeader(404)
		m.log = append(m.log, cmd)
		return
	}
	switch r.URL.Path {
	case "/cgi-bin/aw_cam":
	case "/cgi-bin/getinfo":
		fmt.Fprint(w, "MAC=00-00-00-00-00-00\r\nVERSION=7.20-00-0.00\r\nNAME=AG-CX350\r\n")
		return
	case "/cgi-bin/aw_ptz":
		cmd = m.ptz(cmd)
		fmt.Fprint(w, cmd)
		return
	case "/cgi-bin/get_state":
		fmt.Fprintf(w, "rec: %s\r\nrec_counter: 00:00:00\r\n", map[bool]string{true: "on", false: "off"}[m.rec])
		return
	case "/cgi-bin/view.cgi":
		w.Write(m.picture())
		return
	case "/cgi-bin/sdctrl":
		m.rec = r.FormValue("save") == "start"
		return
	default:
		m.log = append(m.log, strings.TrimPrefix(r.RequestURI, "/cgi-bin/"))
		return
	}
	m.log = append(m.log, cmd)
	name, _, _ := cutLast(cmd, ":")
	if body, ok := m.cam(cmd); ok && !m.missing[cmd] && !m.missing[name+":"] {
		fmt.Fprint(w, body)
		return
	}
	w.WriteHeader(404)
}

// axis moves at a speed, as the camera's zoom and focus do.
type axis struct {
	pos, speed float64
	at         time.Time
	perSpeed   float64 // positions a second for each step of speed
	dead       float64 // speeds up to this do not move it
}

func (a *axis) now() int {
	t := time.Now()
	if s := a.speed; s > a.dead || s < -a.dead {
		a.pos = max(zoomMin, min(zoomMax, a.pos+s*a.perSpeed*t.Sub(a.at).Seconds()))
	}
	a.at = t
	return int(a.pos)
}

func (m *Mock) ptz(cmd string) string {
	m.log = append(m.log, cmd)
	num := func(s string, base int) float64 { v, _ := strconv.ParseInt(s, base, 32); return float64(v) }
	switch {
	case cmd == "#GZ":
		return fmt.Sprintf("gz%03X", m.zoom.now())
	case cmd == "#AXF":
		return fmt.Sprintf("axf%03X", m.focus.now())
	case strings.HasPrefix(cmd, "#AXF"):
		if m.regs["OAF"] == "1" {
			return "eR3:axf"
		}
		m.focus.now()
		m.focus.pos = num(cmd[4:], 16)
	case strings.HasPrefix(cmd, "#Z"), strings.HasPrefix(cmd, "#F"):
		a := &m.zoom
		if cmd[1] == 'F' {
			a = &m.focus
		}
		a.now()
		a.speed = num(cmd[2:], 10) - 50
		return strings.ToLower(cmd[1:2]) + "S" + cmd[2:]
	}
	return strings.ToLower(cmd[1:4]) + cmd[4:]
}

func (m *Mock) cam(cmd string) (string, bool) {
	switch {
	case cmd == "OWS" || cmd == "OAS":
		return "", true
	case cmd == "QIF" && !m.tellsF:
		return "", false
	case cmd == "QIF":
		return "OIF:28", true
	case cmd == "QGU" && m.agc:
		return "OGU:80", true
	case cmd == "QGU":
		return "OGU:" + m.regs["OGU"], true
	case cmd == "QID":
		return "OID:AG-CX350", true
	case cmd == "QSE:77":
		return "OSE:77:1", true
	case cmd == "QSI:20" || cmd == "QSJ:4A":
		return fmt.Sprintf("O%s:%05X%d", cmd[1:], m.kelvin, b2i(m.regs["OAW"] == "0")), true
	case cmd == "OSE:69:1":
		return cmd, true
	case strings.HasPrefix(cmd, "OGU:"):
		v, _ := strconv.ParseInt(cmd[4:], 16, 32)
		switch {
		case v == 0x80:
			m.agc = true
		case m.agc || v == 0x81:
			m.agc = false
		default:
			m.regs["OGU"] = cmd[4:]
		}
		return cmd, true
	}
	if f := stepK.FindStringSubmatch(cmd); f != nil {
		n, _ := strconv.ParseInt(f[2], 16, 32)
		if f[1] == "OSI:1F" || f[1] == "OSJ:49" {
			n = -n
		}
		m.kelvin += int(n) * 50
		return cmd, true
	}
	if cmd[0] == 'Q' {
		for _, p := range params {
			if p.query == cmd {
				return "O" + cmd[1:] + ":" + m.regs[p.set], true
			}
		}
		return "", false
	}
	name, data, _ := cutLast(cmd, ":")
	if _, ok := m.regs[name]; !ok {
		return "", false
	}
	if name == "ORV" && m.regs["ORS"] == "1" {
		return "ER3:ORV", true
	}
	m.regs[name] = data
	return cmd, true
}

// picture draws colour bars that follow the iris and gain, so the trial shows something moving.
func (m *Mock) picture() []byte {
	iris, _ := strconv.ParseInt(m.regs["ORV"], 16, 32)
	gain, _ := strconv.ParseInt(m.regs["OGU"], 16, 32)
	level := min(255, 20+int(iris)*180/1023+int(gain-8)*4)
	level = max(0, level)
	img := image.NewRGBA(image.Rect(0, 0, 416, 240))
	for y := range 240 {
		for x := range 416 {
			bar := 7 - x*8/416
			px := color.RGBA{A: 255}
			for i, c := range []*uint8{&px.B, &px.R, &px.G} {
				if bar>>i&1 == 1 {
					*c = uint8(level)
				}
			}
			img.SetRGBA(x, y, px)
		}
	}
	var b bytes.Buffer
	jpeg.Encode(&b, img, nil)
	return b.Bytes()
}

func (m *Mock) acceptP2() {
	for {
		c, err := m.tcp.Accept()
		if err != nil {
			return
		}
		m.mu.Lock()
		m.conns = append(m.conns, c)
		m.mu.Unlock()
		go m.session(c)
	}
}

var camCtl = regexp.MustCompile(`<CamCtl>(.*?)</CamCtl>`)

func (m *Mock) session(c net.Conn) {
	defer c.Close()
	token := md5hex(md5hex(mockUser+":MovieRemote:"+mockPass) + ":n2")
	var buf string
	b := make([]byte, 4096)
	for {
		n, err := c.Read(b)
		if err != nil {
			return
		}
		buf += string(b[:n])
		for {
			msg, rest, ok := strings.Cut(buf, p2End)
			if !ok {
				break
			}
			buf = rest
			out := ""
			switch {
			case strings.Contains(msg, "<Login>"):
				out = "<Response><Realm>MovieRemote</Realm><Nonce>n2</Nonce></Response>"
			case !strings.Contains(msg, "<Auth>"+token+"</Auth>"):
				out = "<Error>Authentication failed</Error>"
			case strings.Contains(msg, "<Query"):
				port := 0
				if m.udp != nil {
					port = m.udp.LocalAddr().(*net.UDPAddr).Port
				}
				out = fmt.Sprintf("<Response><Version>2.0</Version><RTInfo><Port>%d/udp</Port></RTInfo></Response>", port)
			default:
				for _, f := range camCtl.FindAllStringSubmatch(msg, -1) {
					out += `<CamCtl SessionID="7">` + m.p2(f[1]) + "</CamCtl>"
				}
			}
			// Two writes, because a real reply may also arrive in pieces.
			fmt.Fprint(c, "<P2Control>"+out+"</P2Con")
			fmt.Fprint(c, "trol>")
			m.push()
		}
	}
}

func (m *Mock) p2(cmd string) string {
	m.mu.Lock()
	defer m.mu.Unlock()
	m.log = append(m.log, cmd)
	name, arg, _ := strings.Cut(cmd, ":")
	switch name {
	case "$ShtSel":
		if arg == "=SLOW" && m.missing["SLOW"] {
			return "Not Supported"
		}
		if arg != "?" {
			m.mode = arg[1:]
		}
		return "$ShtSel:s" + m.mode
	case "$ShtFix", "$ShtSync":
		d, _ := strconv.Atoi(arg)
		m.speed = max(0, min(len(mockSpeeds)-1, m.speed+d))
		return name + ":#"
	case "$KpAlive":
		return "$KpAlive:sOk"
	}
	return cmd
}

func (m *Mock) listenUDP() {
	b := make([]byte, 64)
	for {
		n, from, err := m.udp.ReadFromUDP(b)
		if errors.Is(err, net.ErrClosed) {
			return
		}
		if err != nil || !bytes.Equal(b[:n], []byte{0xff, 0x01, 0xff}) {
			continue
		}
		m.mu.Lock()
		m.peer = from
		m.mu.Unlock()
		m.push()
	}
}

func (m *Mock) push() {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.peer == nil {
		return
	}
	p := make([]byte, 65)
	p[0], p[57] = 6, 4
	binary.BigEndian.PutUint16(p[8:], 28)
	binary.BigEndian.PutUint16(p[46:], mockSpeeds[m.speed])
	p[48] = 1
	if m.mode == "OFF" {
		p[48] = 0
	} else if m.mode == "SyncScan" {
		p[48] = 3
	}
	m.udp.WriteToUDP(p, m.peer)
}
