package main

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
)

const maxCameras = 12

// CamConfig is one camera. An empty username means the shared account.
type CamConfig struct {
	Name        string `json:"name"`
	Host        string `json:"host"`
	HTTPPort    int    `json:"http_port"`
	NDI         bool   `json:"ndi"` // the camera is in NDI|HX mode, where IP REMOTE and so P2 are off
	P2          bool   `json:"p2"`
	P2Port      int    `json:"p2_port"`
	Username    string `json:"username"`
	Password    string `json:"password,omitempty"`
	HasPassword bool   `json:"has_password,omitempty"`
}

// TriConfig is the TriCaster whose pictures the scopes may show.
type TriConfig struct {
	port        int    // 80 unless a test says otherwise
	Host        string `json:"host"`
	Username    string `json:"username"`
	Password    string `json:"password,omitempty"`
	HasPassword bool   `json:"has_password,omitempty"`
}

type Config struct {
	Tri         TriConfig   `json:"tricaster"`
	Username    string      `json:"username"`
	Password    string      `json:"password,omitempty"`
	HasPassword bool        `json:"has_password,omitempty"`
	LAN         bool        `json:"lan"`
	Cams        []CamConfig `json:"cams"`
}

var (
	hostName = regexp.MustCompile(`^[A-Za-z0-9]([A-Za-z0-9.-]{0,251}[A-Za-z0-9])?$`)
	badUser  = regexp.MustCompile("[\"\\\\\x00-\x1f]")
)

// accept checks a configuration from the page and fills blank passwords from the previous one.
func (n *Config) accept(old Config) error {
	if len(n.Cams) < 1 || len(n.Cams) > maxCameras {
		return fmt.Errorf("Số camera phải từ 1 đến %d.", maxCameras)
	}
	if n.Password == "" && n.Username == old.Username {
		n.Password = old.Password
	}
	n.HasPassword = false
	n.Tri.Host, n.Tri.HasPassword = strings.TrimSpace(n.Tri.Host), false
	if n.Tri.Host != "" && !hostName.MatchString(n.Tri.Host) {
		return errors.New("Địa chỉ IP của TriCaster không hợp lệ. Ví dụ: 192.168.0.50")
	}
	if badUser.MatchString(n.Tri.Username) {
		return errors.New("Tên đăng nhập TriCaster có ký tự không hợp lệ.")
	}
	if n.Tri.Password == "" && n.Tri.Host == old.Tri.Host && n.Tri.Username == old.Tri.Username {
		n.Tri.Password = old.Tri.Password
	}
	seen := map[string]int{}
	for i := range n.Cams {
		c := &n.Cams[i]
		c.Host, c.Name, c.HasPassword = strings.TrimSpace(c.Host), strings.TrimSpace(c.Name), false
		if c.Name == "" {
			c.Name = fmt.Sprintf("CAM %d", i+1)
		}
		if len([]rune(c.Name)) > 24 {
			return fmt.Errorf("Tên camera %d dài quá 24 ký tự.", i+1)
		}
		if !hostName.MatchString(c.Host) {
			return fmt.Errorf("Địa chỉ IP của camera %d không hợp lệ. Ví dụ: 192.168.0.10", i+1)
		}
		for _, p := range []int{c.HTTPPort, c.P2Port} {
			if p < 1 || p > 65535 {
				return fmt.Errorf("Cổng của camera %d phải từ 1 đến 65535.", i+1)
			}
		}
		key := fmt.Sprintf("%s:%d", strings.ToLower(c.Host), c.HTTPPort)
		if j, dup := seen[key]; dup {
			return fmt.Errorf("Camera %d và camera %d trùng địa chỉ.", j, i+1)
		}
		seen[key] = i + 1
		if badUser.MatchString(c.Username) || badUser.MatchString(n.Username) {
			return errors.New("Tên đăng nhập có ký tự không hợp lệ.")
		}
		if c.Password == "" && c.Username != "" {
			for _, o := range old.Cams {
				if o.Host == c.Host && o.Username == c.Username {
					c.Password = o.Password
				}
			}
		}
	}
	return nil
}

// public is the configuration without passwords.
func (c Config) public() Config {
	c.HasPassword, c.Password = c.Password != "", ""
	c.Tri.HasPassword, c.Tri.Password = c.Tri.Password != "", ""
	c.Cams = append([]CamConfig{}, c.Cams...)
	for i := range c.Cams {
		c.Cams[i].HasPassword, c.Cams[i].Password = c.Cams[i].Password != "", ""
	}
	return c
}

func configPath() (string, error) {
	dir, err := os.UserConfigDir()
	return filepath.Join(dir, "CX350-RCP", "config.json"), err
}

func loadConfig(path string) (c Config, err error) {
	b, err := os.ReadFile(path)
	if errors.Is(err, os.ErrNotExist) {
		return c, nil
	}
	if err == nil {
		err = json.Unmarshal(b, &c)
	}
	return c, err
}

func saveConfig(path string, c Config) error {
	b, _ := json.MarshalIndent(c, "", "  ")
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return err
	}
	tmp := path + ".tmp"
	if err := os.WriteFile(tmp, b, 0o600); err != nil {
		return err
	}
	return os.Rename(tmp, path)
}
