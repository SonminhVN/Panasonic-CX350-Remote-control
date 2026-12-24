package main

import (
	"bytes"
	"encoding/binary"
	"encoding/xml"
	"errors"
	"fmt"
	"net"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
)

// P2 Control: XML over TCP with status over UDP. It is here for the shutter, which the CGI protocol lacks.
//
// The handshake and status layout follow elianterelle/p2-camera-connection (MIT, tested on the AG-CX350).
// The $Sht* commands follow magichao326/panasonic-hc-x2-control (MIT, tested on the HC-X2 only).

const p2End = "</P2Control>"

var shutterModes = map[string]bool{"OFF": true, "FIX": true, "SyncScan": true, "SLOW": true, "AUTO": true}

// P2State is what the page shows about the P2 link.
type P2State struct {
	Link    string   `json:"link"` // off, connecting, ok, error
	Error   string   `json:"error,omitempty"`
	Shutter string   `json:"shutter"`
	Mode    string   `json:"mode"`
	FNumber string   `json:"f"`
	NoModes []string `json:"no_modes,omitempty"` // shutter modes this camera has turned down
}

type P2 struct {
	host, addr, user, pass string
	port                   int

	stateMu sync.Mutex
	state   P2State

	mu            sync.Mutex // one request and its reply at a time
	conn          net.Conn
	buf           []byte
	auth, session string
	status        net.IP
	statusPort    int

	stop chan struct{}
	once sync.Once
}

func newP2(host string, port int, user, pass string) *P2 {
	p := &P2{host: host, port: port, addr: net.JoinHostPort(host, strconv.Itoa(port)), user: user, pass: pass,
		state: P2State{Link: "connecting"}, stop: make(chan struct{})}
	go p.run()
	return p
}

func (p *P2) get() P2State {
	p.stateMu.Lock()
	defer p.stateMu.Unlock()
	return p.state
}

func (p *P2) update(f func(*P2State)) {
	p.stateMu.Lock()
	defer p.stateMu.Unlock()
	f(&p.state)
}

func (p *P2) close() {
	p.once.Do(func() {
		close(p.stop)
		p.mu.Lock()
		defer p.mu.Unlock()
		if p.conn != nil && p.session != "" {
			p.send("<CamCtl>$Connect:=Off</CamCtl>")
		}
		p.drop()
	})
}

func (p *P2) wait(d time.Duration) bool {
	select {
	case <-p.stop:
		return false
	case <-time.After(d):
		return true
	}
}

func (p *P2) run() {
	for {
		err := p.connect()
		if err == nil {
			p.update(func(s *P2State) { s.Link, s.Error = "ok", "" })
			err = p.serve()
		}
		p.mu.Lock()
		p.drop()
		p.mu.Unlock()
		if err != nil {
			text := err.Error()
			var ne net.Error
			if errors.As(err, &ne) {
				text = fmt.Sprintf("Không kết nối được cổng P2 %d. Kiểm tra số cổng trong menu NETWORK.", p.port)
			}
			p.update(func(s *P2State) { *s = P2State{Link: "error", Error: text} })
		}
		if !p.wait(5 * time.Second) {
			return
		}
	}
}

func (p *P2) serve() error {
	release, err := statusHub.join(p.statusPort, p.status, func(b []byte) {
		if shutter, f, ok := parseOptical(b); ok {
			p.update(func(s *P2State) { s.Shutter, s.FNumber = shutter, f })
		}
	})
	if err == nil {
		defer release()
	} else {
		p.update(func(s *P2State) {
			s.Error = "Máy tính không mở được cổng UDP nên không hiện được tốc độ shutter. Nút shutter vẫn dùng được."
		})
	}
	for {
		if err := p.readMode(); err != nil {
			return err
		}
		if !p.wait(5 * time.Second) {
			return nil
		}
		if _, err := p.command("$KpAlive:?"); err != nil && !errors.Is(err, errRejected) {
			return err
		}
	}
}

func (p *P2) connect() error {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.drop()
	conn, err := net.DialTimeout("tcp", p.addr, 3*time.Second)
	if err != nil {
		return err
	}
	p.conn = conn
	p.status = conn.RemoteAddr().(*net.TCPAddr).IP

	var name bytes.Buffer
	xml.EscapeText(&name, []byte(p.user))
	fmt.Fprintf(conn, "<P2Control><Login>%s</Login></P2Control>", name.String())
	reply, err := p.receive()
	if err != nil {
		return err
	}
	realm, ok1 := tag(reply, "Realm")
	nonce, ok2 := tag(reply, "Nonce")
	if !ok1 || !ok2 {
		return errors.New("Camera không chấp nhận đăng nhập P2. Kiểm tra USER ACCOUNT và IP REMOTE.")
	}
	p.auth = md5hex(md5hex(p.user+":"+realm+":"+p.pass) + ":" + nonce)

	p.send(`<Query Type="env"/>`)
	if reply, err = p.receive(); err != nil {
		return err
	}
	if _, ok := tag(reply, "Version"); !ok {
		return errors.New("Camera từ chối đăng nhập P2. Kiểm tra lại tên và mật khẩu.")
	}
	p.statusPort = p.port + 1
	if m := rtPort.FindStringSubmatch(reply); m != nil {
		p.statusPort, _ = strconv.Atoi(m[1])
	}

	p.send("<CamCtl>$Connect:=On</CamCtl><CamCtl>$MyName:sRC_AllianceApp</CamCtl>")
	if reply, err = p.receive(); err != nil {
		return err
	}
	m := sessionID.FindStringSubmatch(reply)
	if m == nil {
		return errors.New("Camera không mở phiên P2. Có thể bộ điều khiển khác đang giữ kết nối.")
	}
	p.session = m[1]
	return nil
}

func (p *P2) drop() {
	if p.conn != nil {
		p.conn.Close()
	}
	p.conn, p.buf, p.auth, p.session = nil, nil, "", ""
}

func (p *P2) send(inner string) error {
	p.conn.SetWriteDeadline(time.Now().Add(3 * time.Second))
	_, err := fmt.Fprintf(p.conn, "<P2Control><Auth>%s</Auth><SessionID>%s</SessionID>%s</P2Control>", p.auth, p.session, inner)
	return err
}

func (p *P2) receive() (string, error) {
	p.conn.SetReadDeadline(time.Now().Add(3 * time.Second))
	for {
		if i := bytes.Index(p.buf, []byte(p2End)); i >= 0 {
			msg := string(p.buf[:i])
			p.buf = p.buf[i+len(p2End):]
			return msg, nil
		}
		if len(p.buf) > 65536 {
			return "", errors.New("Camera gửi trả lời P2 quá dài.")
		}
		chunk := make([]byte, 8192)
		n, err := p.conn.Read(chunk)
		p.buf = append(p.buf, chunk[:n]...)
		if err != nil && n == 0 {
			var ne net.Error
			if !errors.As(err, &ne) {
				err = errors.New("Camera đã đóng kết nối P2.")
			}
			return "", err
		}
	}
}

var (
	errRejected = errors.New("Camera từ chối lệnh")
	errNoSuch   = fmt.Errorf("%w", errRejected)
	rtPort      = regexp.MustCompile(`(?s)<RTInfo>.*?<Port>\s*(\d+)`)
	sessionID   = regexp.MustCompile(`SessionID="([^"]+)"`)
	modeReply   = regexp.MustCompile(`\$ShtSel:s([\w.]+)`)
)

func tag(s, name string) (string, bool) {
	_, rest, ok := strings.Cut(s, "<"+name+">")
	if !ok {
		return "", false
	}
	value, _, ok := strings.Cut(rest, "</"+name+">")
	return value, ok
}

func (p *P2) command(text string) (string, error) {
	name, _, _ := strings.Cut(text, ":")
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.conn == nil || p.session == "" {
		return "", errors.New("Chưa kết nối P2 nên chưa chỉnh được shutter.")
	}
	err := p.send("<CamCtl>" + text + "</CamCtl>")
	for i := 0; i < 10 && err == nil; i++ {
		var reply string
		if reply, err = p.receive(); err != nil {
			break
		}
		if e, ok := tag(reply, "Error"); ok || strings.Contains(reply, "Not Support") {
			if strings.Contains(reply, "Not Support") {
				return "", fmt.Errorf("%w %s: không hỗ trợ", errNoSuch, text)
			}
			return "", fmt.Errorf("%w %s: %s", errRejected, text, strings.TrimSpace(e))
		}
		if strings.Contains(reply, name+":!") {
			return "", fmt.Errorf("%w %s: không hỗ trợ", errNoSuch, text)
		}
		if strings.Contains(reply, name+":") { // Anything else is unsolicited.
			return reply, nil
		}
	}
	// A late reply would be mistaken for the next command's, so the session starts afresh.
	p.drop()
	return "", fmt.Errorf("Camera không trả lời lệnh %s. Đang kết nối lại P2.", text)
}

func (p *P2) readMode() error {
	reply, err := p.command("$ShtSel:?")
	if err != nil && !errors.Is(err, errRejected) {
		return err
	}
	mode := ""
	if m := modeReply.FindStringSubmatch(reply); m != nil {
		mode = m[1]
	}
	p.update(func(s *P2State) { s.Mode = mode })
	return nil
}

func (p *P2) setMode(mode string) error {
	if !shutterModes[mode] {
		return errors.New("Chế độ shutter không hợp lệ.")
	}
	if _, err := p.command("$ShtSel:=" + mode); err != nil {
		if errors.Is(err, errNoSuch) {
			p.update(func(s *P2State) { s.NoModes = append(slices.Clone(s.NoModes), mode) })
		}
		return err
	}
	return p.readMode()
}

func (p *P2) step(delta int) error {
	if delta != 1 && delta != -1 {
		return errors.New("Shutter chỉ chỉnh từng nấc một.")
	}
	name := "$ShtFix"
	if p.get().Mode == "SyncScan" {
		name = "$ShtSync"
	}
	_, err := p.command(fmt.Sprintf("%s:%+d", name, delta))
	return err
}

// parseOptical reads the shutter and F-number from a type 0x06 status packet.
func parseOptical(b []byte) (shutter, f string, ok bool) {
	if len(b) < 58 || b[0] != 0x06 {
		return "", "", false
	}
	switch iris := binary.BigEndian.Uint16(b[8:]); iris {
	case 0:
		f = "OPEN"
	case 0xFFFF:
		f = "CLOSE"
	default:
		f = map[bool]string{true: "F", false: "T"}[b[57]&4 != 0] + strconv.FormatFloat(float64(iris)/10, 'f', -1, 64)
	}
	speed := binary.BigEndian.Uint16(b[46:])
	switch b[48] & 0x0F {
	case 0:
		shutter = "OFF"
	case 1:
		shutter = fmt.Sprintf("1/%d", speed)
	case 3, 6, 8:
		shutter = fmt.Sprintf("1/%d.%d", speed, b[49])
	case 4:
		shutter = "HALF"
	case 5:
		shutter = fmt.Sprintf("%d.%d°", speed, b[49])
	}
	return shutter, f, true
}

// hub shares one UDP socket per port between cameras, telling them apart by address, so that several
// cameras may keep the same factory port.
type hub struct {
	mu    sync.Mutex
	ports map[int]*hubPort
}

type hubPort struct {
	conn  *net.UDPConn
	peers map[string]func([]byte)
}

var statusHub = &hub{ports: map[int]*hubPort{}}

func (h *hub) join(port int, ip net.IP, f func([]byte)) (func(), error) {
	key := ip.String()
	h.mu.Lock()
	defer h.mu.Unlock()
	hp := h.ports[port]
	if hp == nil {
		// A camera on this very computer (the trial mode) already owns the port. Windows would let both have it
		// and then deliver everything to the camera, so take a free one.
		local := port
		if ip.IsLoopback() {
			local = 0
		}
		conn, err := net.ListenUDP("udp4", &net.UDPAddr{Port: local})
		if err != nil { // Port taken: the camera answers whichever port the heartbeat came from.
			if conn, err = net.ListenUDP("udp4", nil); err != nil {
				return nil, err
			}
		}
		hp = &hubPort{conn, map[string]func([]byte){}}
		h.ports[port] = hp
		go h.listen(hp)
	}
	hp.peers[key] = f
	done := make(chan struct{})
	go func() {
		for {
			hp.conn.WriteToUDP([]byte{0xff, 0x01, 0xff}, &net.UDPAddr{IP: ip, Port: port})
			select {
			case <-done:
				return
			case <-time.After(5 * time.Second):
			}
		}
	}()
	return func() {
		close(done)
		h.mu.Lock()
		defer h.mu.Unlock()
		delete(hp.peers, key)
		if len(hp.peers) == 0 {
			hp.conn.Close()
			delete(h.ports, port)
		}
	}, nil
}

func (h *hub) listen(hp *hubPort) {
	b := make([]byte, 2048)
	for {
		n, from, err := hp.conn.ReadFromUDP(b)
		if errors.Is(err, net.ErrClosed) {
			return
		}
		if err != nil {
			time.Sleep(50 * time.Millisecond)
			continue // Windows reports an unreachable peer here; the socket is still good.
		}
		h.mu.Lock()
		f := hp.peers[from.IP.String()]
		h.mu.Unlock()
		if f != nil {
			f(b[:n])
		}
	}
}
