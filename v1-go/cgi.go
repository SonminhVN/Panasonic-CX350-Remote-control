package main

import (
	"context"
	"crypto/md5"
	"crypto/rand"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"regexp"
	"strconv"
	"strings"
	"sync"
	"time"
)

// minGap is the pause the PTZ interface specification asks for between commands.
const minGap = 130 * time.Millisecond

// unreachable marks an error of the whole camera rather than of one command.
type unreachable struct{ error }

// unsupported marks a 404, which the specification defines as "this camera has no such function".
type unsupported struct{ error }

// CGI talks the PTZ Control Protocol over HTTP.
type CGI struct {
	base, user, pass string
	mu               sync.Mutex
	last             time.Time
	digest           map[string]string // nil until the camera asks for a login
	basic            bool
	nc               int
	client           *http.Client
	gap              time.Duration
}

func newCGI(host string, port int, user, pass string) *CGI {
	return &CGI{gap: minGap, base: fmt.Sprintf("http://%s:%d", host, port), user: user, pass: pass, client: &http.Client{
		Timeout: 2500 * time.Millisecond,
		// The specification rules out Keep-Alive, and a camera is never behind a proxy.
		Transport:     &http.Transport{DisableKeepAlives: true, Proxy: nil},
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}}
}

func (c *CGI) cam(cmd string) (string, error) {
	res := "1"
	if cmd == "OWS" || cmd == "OAS" {
		res = "0"
	}
	return c.text("/cgi-bin/aw_cam?cmd="+cmd+"&res="+res, cmd)
}

func (c *CGI) ptz(cmd string) (string, error) {
	return c.text("/cgi-bin/aw_ptz?cmd=%23"+cmd+"&res=1", "#"+cmd)
}

var refused = regexp.MustCompile(`(?i)^e?r[123](:|$)`)

func (c *CGI) text(path, name string) (string, error) {
	b, err := c.get(path, name)
	body := strings.TrimSpace(string(b))
	if err == nil && refused.MatchString(body) {
		err = fmt.Errorf("Camera từ chối lệnh %s (%s).", name, body)
	}
	return body, err
}

func (c *CGI) get(path, name string) ([]byte, error) {
	c.mu.Lock()
	defer c.mu.Unlock()
	status, header, body, err := c.do(path)
	if err == nil && status == 401 && c.user != "" && c.learn(header) {
		status, _, body, err = c.do(path)
	}
	switch {
	case err != nil:
		return nil, unreachable{errors.New("Không kết nối được camera. Kiểm tra IP và dây mạng.")}
	case status == 401:
		c.digest, c.basic = nil, false
		return nil, unreachable{errors.New("Camera từ chối đăng nhập. Kiểm tra lại tên và mật khẩu USER ACCOUNT.")}
	case status == 404:
		return nil, unsupported{fmt.Errorf("Camera không hỗ trợ lệnh %s (404). Nếu lệnh nào cũng lỗi, đặt IP REMOTE thành ENABLE(HOLD) hoặc bật chế độ NDI|HX.", name)}
	case status == 400:
		return nil, fmt.Errorf("Camera không nhận lệnh %s ở chế độ hiện tại.", name)
	case status != 200 && status != 204:
		return nil, fmt.Errorf("Camera trả về HTTP %d cho lệnh %s.", status, name)
	}
	return body, nil
}

func (c *CGI) do(path string) (int, http.Header, []byte, error) {
	time.Sleep(time.Until(c.last.Add(c.gap)))
	defer func() { c.last = time.Now() }()
	req, err := http.NewRequestWithContext(context.Background(), "GET", c.base+path, nil)
	if err != nil {
		return 0, nil, nil, err
	}
	req.Header = c.header(req.URL.RequestURI())
	r, err := c.client.Do(req)
	if err != nil {
		return 0, nil, nil, err
	}
	defer r.Body.Close()
	b, err := io.ReadAll(io.LimitReader(r.Body, 4<<20))
	return r.StatusCode, r.Header, b, err
}

// header carries the login for one GET request, once the other side has asked for one.
func (c *CGI) header(uri string) http.Header {
	h := http.Header{}
	if c.digest != nil {
		h.Set("Authorization", c.authorize(uri))
	} else if c.basic {
		h.Set("Authorization", "Basic "+base64.StdEncoding.EncodeToString([]byte(c.user+":"+c.pass)))
	}
	return h
}

var (
	digestStart = regexp.MustCompile(`(?i)\bdigest\s+`)
	basicStart  = regexp.MustCompile(`(?i)\bbasic\s+realm`)
	authParam   = regexp.MustCompile(`(\w+)=(?:"([^"]*)"|([^\s,]+))`)
)

// learn picks a login scheme from the camera's challenge, digest before basic.
func (c *CGI) learn(h http.Header) bool {
	c.digest, c.basic, c.nc = nil, false, 0
	for _, v := range h.Values("WWW-Authenticate") {
		if at := digestStart.FindStringIndex(v); at != nil {
			v = v[at[1]:]
			if b := basicStart.FindStringIndex(v); b != nil {
				v = v[:b[0]]
			}
			c.digest = map[string]string{}
			for _, m := range authParam.FindAllStringSubmatch(v, -1) {
				c.digest[strings.ToLower(m[1])] = m[2] + m[3]
			}
			c.basic = false
			return true
		}
		c.basic = c.basic || basicStart.MatchString(v)
	}
	return c.basic
}

func md5hex(s string) string {
	h := md5.Sum([]byte(s))
	return hex.EncodeToString(h[:])
}

func (c *CGI) authorize(uri string) string {
	d := c.digest
	ha1, ha2 := md5hex(c.user+":"+d["realm"]+":"+c.pass), md5hex("GET:"+uri)
	out := fmt.Sprintf(`Digest username="%s", realm="%s", nonce="%s", uri="%s"`, c.user, d["realm"], d["nonce"], uri)
	response := md5hex(ha1 + ":" + d["nonce"] + ":" + ha2)
	for _, q := range strings.Split(d["qop"], ",") {
		if strings.TrimSpace(q) == "auth" {
			c.nc++
			b := make([]byte, 8)
			rand.Read(b)
			nc, cnonce := fmt.Sprintf("%08x", c.nc), hex.EncodeToString(b)
			response = md5hex(strings.Join([]string{ha1, d["nonce"], nc, cnonce, "auth", ha2}, ":"))
			out += fmt.Sprintf(`, qop=auth, nc=%s, cnonce="%s"`, nc, cnonce)
		}
	}
	if v, ok := d["opaque"]; ok {
		out += fmt.Sprintf(`, opaque="%s"`, v)
	}
	return out + fmt.Sprintf(`, response="%s"`, response)
}

// ---- reading -------------------------------------------------------

type values map[string]int

// read asks for one setting and returns what it learned.
func (c *CGI) read(id string) (values, error) {
	switch id {
	case "gain":
		v, err := c.number("QGU", "OGU")
		if err != nil {
			return nil, err
		}
		if v == 0x80 {
			return values{"agc": 1}, nil
		}
		return values{"agc": 0, "gain": v - 8}, nil
	case "kelvin", "awb_kelvin":
		q := map[string]string{"kelvin": "QSI:20", "awb_kelvin": "QSJ:4A"}[id]
		body, err := c.cam(q)
		if err != nil {
			return nil, err
		}
		k, err := kelvinReply(q, body)
		return values{id: k}, err
	case "zoom_pos", "focus_pos":
		cmd := map[string]string{"zoom_pos": "GZ", "focus_pos": "AXF"}[id]
		body, err := c.ptz(cmd)
		if err != nil {
			return nil, err
		}
		if len(body) < len(cmd)+3 || !strings.EqualFold(body[:len(cmd)], cmd) {
			return nil, strange("#"+cmd, body)
		}
		v, err := strconv.ParseInt(body[len(cmd):len(cmd)+3], 16, 32)
		if err != nil {
			return nil, strange("#"+cmd, body)
		}
		return values{id: int(v)}, nil
	case "rec":
		body, err := c.text("/cgi-bin/get_state", "get_state")
		if err != nil {
			return nil, err
		}
		m := recState.FindStringSubmatch(body)
		if m == nil {
			return nil, strange("get_state", body)
		}
		return values{"rec": b2i(strings.EqualFold(m[1], "on"))}, nil
	case "preview":
		_, err := c.snapshot()
		return nil, err
	case "f_no": // documented for other Panasonic cameras only; a CX350 without it answers 404
		v, err := c.number("QIF", "OIF")
		return values{id: v}, err
	case "freq":
		v, err := c.number("QSE:77", "OSE:77")
		return values{id: v}, err
	}
	p := paramByID[id]
	if p == nil {
		return nil, errors.New("Không có thông số này.")
	}
	v, err := c.number(p.query, p.set)
	if err != nil {
		return nil, err
	}
	return values{id: v}, nil
}

// kelvinReply reads "OSI:20:" and five hexadecimal digits of kelvin, then one digit that is 1 while the value is
// not valid (ATW). The specification puts a colon before that last digit; a real CX350 leaves it out
// ("OSI:20:014640" is 5220 K). It returns 0 for a value that is not valid.
func kelvinReply(q, body string) (int, error) {
	data, ok := strings.CutPrefix(strings.ToUpper(body), "O"+q[1:]+":")
	data = strings.ReplaceAll(data, ":", "")
	if !ok || len(data) != 6 {
		return 0, strange(q, body)
	}
	k, err := strconv.ParseInt(data[:5], 16, 32)
	if err != nil || data[5] != '0' && data[5] != '1' {
		return 0, strange(q, body)
	}
	if data[5] == '1' {
		return 0, nil
	}
	return int(k), nil
}

var recState = regexp.MustCompile(`(?im)^\s*rec\s*[:=]\s*(on|off)`)

func b2i(b bool) int {
	if b {
		return 1
	}
	return 0
}

func strange(cmd, body string) error {
	if len(body) > 40 {
		body = body[:40]
	}
	return fmt.Errorf("Camera trả lời lạ cho %s: %q", cmd, body)
}

// number reads a "XXX:hex" reply. The reply starts with the control command or with the query's name
// after O; the specification uses both.
func (c *CGI) number(q, set string) (int, error) {
	body, err := c.cam(q)
	if err != nil {
		return 0, err
	}
	name, data, ok := cutLast(body, ":")
	if !ok || !strings.EqualFold(name, set) && !strings.EqualFold(name, "O"+q[1:]) {
		return 0, strange(q, body)
	}
	v, err := strconv.ParseInt(strings.TrimPrefix(data, "0x"), 16, 32)
	if err != nil {
		return 0, strange(q, body)
	}
	return int(v), nil
}

func cutLast(s, sep string) (string, string, bool) {
	i := strings.LastIndex(s, sep)
	if i < 0 {
		return s, "", false
	}
	return s[:i], s[i+len(sep):], true
}

// ---- writing -------------------------------------------------------

func limit(v, lo, hi int, label string) error {
	if v < lo || v > hi {
		return fmt.Errorf("%s phải từ %d đến %d.", label, lo, hi)
	}
	return nil
}

func (c *CGI) then(id string, cmds ...string) (values, error) {
	for _, cmd := range cmds {
		if _, err := c.cam(cmd); err != nil {
			return nil, err
		}
	}
	if id == "" {
		return nil, nil
	}
	return c.read(id)
}

// write runs one control and returns the values that changed.
func (c *CGI) write(id string, v int) (values, error) {
	switch id {
	case "agc":
		if v == 1 {
			return c.then("gain", "OGU:80")
		}
		return c.then("gain", "OGU:81")
	case "gain", "gain_step":
		now, err := c.read("gain")
		if err != nil {
			return nil, err
		}
		if id == "gain_step" {
			if err := limit(v, -12, 12, "Bước gain"); err != nil {
				return nil, err
			}
			if now["agc"] == 1 { // The first press only takes over from AGC, without a jump.
				return c.then("gain", "OGU:81")
			}
			v = max(-6, min(42, now["gain"]+v))
		}
		if err := limit(v, -6, 42, "Gain"); err != nil {
			return nil, err
		}
		set := fmt.Sprintf("OGU:%02X", v+8)
		if now["agc"] == 1 { // While AGC is on, a dB value only switches AGC off.
			return c.then("gain", "OGU:81", set)
		}
		return c.then("gain", set)
	case "kelvin_step", "awb_kelvin_step":
		if err := limit(v, -10, 10, "Bước nhiệt màu"); err != nil || v == 0 {
			return nil, err
		}
		up, down, read := "OSI:1E", "OSI:1F", "kelvin"
		if id == "awb_kelvin_step" {
			up, down, read = "OSJ:48", "OSJ:49", "awb_kelvin"
		}
		if v < 0 {
			up, v = down, -v
		}
		return c.then(read, fmt.Sprintf("%s:%X", up, v))
	case "awb":
		return c.then("", "OWS")
	case "abb":
		return c.then("", "OAS")
	case "push_af":
		return c.then("", "OSE:69:1")
	case "zoom", "focus":
		if err := limit(v, 1, 99, "Tốc độ"); err != nil {
			return nil, err
		}
		_, err := c.ptz(fmt.Sprintf("%s%02d", map[string]string{"zoom": "Z", "focus": "F"}[id], v))
		return nil, err
	case "focus_pos":
		if err := limit(v, 0x555, 0xF93, "Vị trí nét"); err != nil {
			return nil, err
		}
		_, err := c.ptz(fmt.Sprintf("AXF%03X", v))
		return values{id: v}, err
	case "record":
		word := map[int]string{1: "start", 0: "end"}[v]
		_, err := c.text("/cgi-bin/sdctrl?save="+word, "sdctrl")
		return nil, err
	case "rtmp", "srt":
		word := map[int]string{1: "start", 0: "stop"}[v]
		_, err := c.text("/cgi-bin/"+id+"_ctrl?cmd="+word, id+"_ctrl")
		return nil, err
	}
	p := paramByID[id]
	if p == nil {
		return nil, errors.New("Không có thông số này.")
	}
	cmd, err := p.encode(v)
	if err != nil {
		return nil, err
	}
	if _, err := c.cam(cmd); err != nil {
		return nil, err
	}
	if id == "wb" {
		out := values{"wb": v}
		if k, err := c.read("kelvin"); err == nil {
			out["kelvin"] = k["kelvin"]
		}
		return out, nil
	}
	return values{id: v}, nil
}

// StreamSetup carries the RTMP or SRT destination.
type StreamSetup struct {
	Kind       string `json:"kind"`
	URL        string `json:"url"`
	Key        string `json:"key"`
	Addr       string `json:"addr"`
	Port       int    `json:"port"`
	Encryption int    `json:"encryption"`
	Passphrase string `json:"passphrase"`
	StreamID   string `json:"streamid"`
}

func (c *CGI) setStream(s StreamSetup) error {
	q := url.Values{}
	path := "/cgi-bin/set_rtmp_param"
	switch s.Kind {
	case "rtmp":
		if s.URL == "" {
			return errors.New("Nhập địa chỉ máy chủ RTMP.")
		}
		q.Set("url", s.URL)
		q.Set("type", "0")
		if s.Key != "" {
			q.Set("type", "1")
			q.Set("key", s.Key)
		}
	case "srt":
		if s.Addr == "" || s.Port < 1 || s.Port > 65535 || s.Encryption < 0 || s.Encryption > 3 {
			return errors.New("Nhập địa chỉ IP và cổng SRT hợp lệ.")
		}
		path = "/cgi-bin/set_srt_info"
		q.Set("mode", "0") // The CX series only supports client mode.
		q.Set("dip_addr", s.Addr)
		q.Set("dport", strconv.Itoa(s.Port))
		q.Set("encryption", strconv.Itoa(s.Encryption))
		q.Set("passphrase", s.Passphrase)
		q.Set("streamid", s.StreamID)
	default:
		return errors.New("Loại stream không hợp lệ.")
	}
	_, err := c.text(path+"?"+strings.ReplaceAll(q.Encode(), "+", "%20"), strings.TrimPrefix(path, "/cgi-bin/"))
	return err
}

var infoField = regexp.MustCompile(`(?m)^\s*(NAME|VERSION)=\s*"?([^"\r\n]*)`)

// identify returns the camera's model and firmware version, as far as it tells them.
func (c *CGI) identify() (model, version string) {
	if body, err := c.cam("QID"); err == nil {
		model = strings.TrimPrefix(body, "OID:")
	}
	if body, err := c.text("/cgi-bin/getinfo?FILE=1", "getinfo"); err == nil {
		for _, m := range infoField.FindAllStringSubmatch(body, -1) {
			if m[1] == "VERSION" {
				version = strings.TrimSpace(m[2])
			} else if model == "" {
				model = strings.TrimSpace(m[2])
			}
		}
	}
	return model, version
}

func (c *CGI) snapshot() ([]byte, error) {
	b, err := c.get("/cgi-bin/view.cgi?action=snapshot", "view.cgi")
	if err == nil && http.DetectContentType(b) != "image/jpeg" {
		err = errors.New("Camera không trả về ảnh.")
	}
	return b, err
}
