package main

import (
	"fmt"
	"strings"
)

// Option is one choice of an enumerated setting.
type Option struct {
	V     int    `json:"v"`
	Label string `json:"label"`
}

// Param describes one camera setting. Values travel as the raw number the camera uses;
// the page shows Base + (raw-Zero)*Scale.
type Param struct {
	ID    string   `json:"id"`
	Group string   `json:"group"`
	Label string   `json:"label"`
	Kind  string   `json:"kind"` // toggle, enum, range
	Min   int      `json:"min"`
	Max   int      `json:"max"`
	Step  int      `json:"step"`
	Zero  int      `json:"zero"`
	Scale float64  `json:"scale"`
	Base  float64  `json:"base"`
	Dec   int      `json:"dec"`
	Unit  string   `json:"unit"`
	Off   bool     `json:"off"` // raw 0 means switched off, outside Min..Max
	Opts  []Option `json:"opts,omitempty"`
	Note  string   `json:"note,omitempty"`
	Read  bool     `json:"read,omitempty"` // shown, never set

	set, query string
	width      int
}

// Group is one page of the full settings view.
type Group struct {
	ID    string `json:"id"`
	Label string `json:"label"`
	Note  string `json:"note,omitempty"`
}

const vlog = "Camera không cho chỉnh nhóm này khi đang dùng V-Log."

var groups = []Group{
	{"lens", "Ống kính", ""},
	{"exposure", "Phơi sáng", ""},
	{"wb", "White balance", ""},
	{"level", "Gain và pedestal màu", "Camera không cho chỉnh pedestal khi đang dùng V-Log."},
	{"chroma", "Chroma và matrix", vlog},
	{"cc", "Color correction", vlog},
	{"detail", "Detail và da", vlog},
	{"gamma", "Gamma", vlog},
	{"knee", "Knee và white clip", vlog},
	{"system", "Hệ thống", ""},
	{"stream", "Ghi hình và stream", "Camera chỉ nhận lệnh của giao thức stream đang được chọn trong menu."},
}

func query(set string) string { return "Q" + set[1:] }

func toggle(group, id, label, set string) Param {
	return Param{ID: id, Group: group, Label: label, Kind: "toggle", Max: 1, Step: 1, Scale: 1, set: set, query: query(set), width: 1}
}

func enum(group, id, label, set string, first int, labels ...string) Param {
	p := Param{ID: id, Group: group, Label: label, Kind: "enum", Min: first, Max: first + len(labels) - 1, Step: 1, Scale: 1,
		set: set, query: query(set), width: 1}
	for i, l := range labels {
		p.Opts = append(p.Opts, Option{first + i, l})
	}
	return p
}

// signed is a range centred on zero.
func signed(group, id, label, set string, width, zero, limit int) Param {
	return Param{ID: id, Group: group, Label: label, Kind: "range", Min: zero - limit, Max: zero + limit, Zero: zero,
		Step: 1, Scale: 1, set: set, query: query(set), width: width}
}

// scaled is a range whose lowest raw value reads as base.
func scaled(group, id, label, set string, width, min, max, step int, scale, base float64, dec int, unit string) Param {
	return Param{ID: id, Group: group, Label: label, Kind: "range", Min: min, Max: max, Zero: min, Step: step,
		Scale: scale, Base: base, Dec: dec, Unit: unit, set: set, query: query(set), width: width}
}

func (p Param) readOnly() Param     { p.Read = true; return p }
func (p Param) note(s string) Param { p.Note = s; return p }
func (p Param) ask(q string) Param  { p.query = q; return p }

// Every entry comes from "CX350/CX4000 Control Using PTZ Control Protocol" Rev. 3.00, chapter 4.2.
var params = buildParams()
var paramByID = func() map[string]*Param {
	m := map[string]*Param{}
	for i := range params {
		m[params[i].ID] = &params[i]
	}
	return m
}()

// mainIDs are the settings on the RCP itself, read continuously. "gain", "kelvin" and "rec" are read specially.
var mainIDs = []string{"gain", "iris_auto", "iris", "wb", "kelvin", "r_gain", "b_gain", "m_ped", "tally_r", "tally_g", "rec"}

// slowIDs are on the RCP too but change rarely, so they are read less often.
var slowIDs = []string{"f_no", "zoom_pos", "bars", "scene", "nd", "af", "r_ped", "g_ped", "b_ped", "chroma", "m_detail", "gamma", "black_gamma", "knee_point", "clip_level"}

func buildParams() []Param {
	ps := []Param{
		toggle("lens", "af", "Auto focus", "OAF"),
		enum("lens", "nd", "ND filter", "OFT", 0, "Clear", "1/4", "1/16", "1/64").readOnly().note("Đổi ND bằng công tắc trên thân máy."),
		toggle("lens", "ois", "Chống rung (OIS)", "OIS"),
		toggle("lens", "izoom", "iZoom", "OSD:B3"),

		toggle("exposure", "iris_auto", "Auto iris", "ORS"),
		scaled("exposure", "iris", "Iris", "ORV", 3, 0, 0x3FF, 1, 100.0/1023, 0, 0, "%"),
		signed("exposure", "iris_level", "Mức auto iris", "OSD:48", 2, 0x32, 50),
		enum("exposure", "iris_speed", "Tốc độ auto iris", "OSJ:01", 0, "Chậm", "Vừa", "Nhanh"),
		enum("exposure", "iris_window", "Vùng đo auto iris", "OSJ:02", 0, "Normal 1", "Normal 2", "Giữa"),
		enum("exposure", "agc_limit", "Trần AGC", "OSD:69", 0, "3 dB", "6 dB", "12 dB", "18 dB"),
		enum("exposure", "shutter_limit", "Giới hạn auto shutter", "OSD:BF", 2, "1/100", "1/120", "1/250"),

		enum("wb", "wb", "Chế độ", "OAW", 0, "ATW", "A", "B", "VAR", "3200K", "5600K"),
		enum("wb", "atw_speed", "Tốc độ ATW", "OSI:25", 0, "Vừa", "Chậm", "Nhanh"),
		signed("wb", "atw_r", "ATW target R", "OSJ:0D", 2, 0x80, 10),
		signed("wb", "atw_b", "ATW target B", "OSJ:0E", 2, 0x80, 10),
		toggle("wb", "awb_offset", "AWB gain offset", "OSJ:0C"),
		signed("wb", "awb_r", "AWB R gain", "OSJ:4B", 3, 0x800, 400).note("Không chỉnh được khi WB là 3200K hoặc 5600K."),
		signed("wb", "awb_b", "AWB B gain", "OSJ:4C", 3, 0x800, 400).note("Không chỉnh được khi WB là 3200K hoặc 5600K."),
		signed("wb", "awb_g", "AWB G axis", "OSJ:4D", 3, 0x800, 400).note("Không chỉnh được khi WB là 3200K hoặc 5600K."),

		signed("level", "r_gain", "R gain", "OSG:39", 3, 0x800, 200),
		signed("level", "b_gain", "B gain", "OSG:3A", 3, 0x800, 200),
		signed("level", "m_ped", "Master pedestal", "OSJ:0F", 3, 0x800, 200),
		signed("level", "r_ped", "R pedestal", "ORP", 3, 0x96, 100),
		signed("level", "g_ped", "G pedestal", "OSJ:10", 3, 0x96, 100),
		signed("level", "b_ped", "B pedestal", "OBP", 3, 0x96, 100),
		toggle("level", "ped_offset", "Pedestal offset", "OSJ:11"),
	}

	chroma := signed("chroma", "chroma", "Chroma level", "OSD:B0", 2, 0x80, 99)
	chroma.Unit, chroma.Off = "%", true
	ps = append(ps, chroma,
		signed("chroma", "chroma_phase", "Chroma phase", "OSJ:0B", 2, 0x80, 31),
		enum("chroma", "matrix", "Matrix", "OSE:31", 0, "Normal 1", "Normal 2", "Fluo", "Cinelike"),
		toggle("chroma", "adaptive", "Adaptive matrix", "OSJ:4F"))
	for i, axis := range []string{"R-G", "R-B", "G-R", "G-B", "B-R", "B-G"} {
		ps = append(ps, signed("chroma", fmt.Sprintf("lm%d", i), "Linear matrix "+axis, fmt.Sprintf("OSD:A%d", 4+i), 2, 0x80, 63))
	}
	for _, axis := range []struct{ name, sat, phase string }{
		{"R", "OSD:86", "OSD:87"}, {"R-R-Yl", "OSD:9C", "OSD:9D"}, {"R-Yl", "OSD:88", "OSD:89"}, {"R-Yl-Yl", "OSD:9E", "OSD:9F"},
		{"Yl", "OSD:8A", "OSD:8B"}, {"Yl-Yl-G", "OSJ:1C", "OSJ:1D"}, {"Yl-G", "OSD:8C", "OSD:8D"}, {"G", "OSD:8E", "OSD:8F"},
		{"G-Cy", "OSD:90", "OSD:91"}, {"Cy", "OSD:92", "OSD:93"}, {"Cy-B", "OSD:94", "OSD:95"}, {"B", "OSD:96", "OSD:97"},
		{"B-Mg", "OSD:80", "OSD:81"}, {"Mg", "OSD:82", "OSD:83"}, {"Mg-R", "OSD:84", "OSD:85"}, {"Mg-R-R", "OSD:9A", "OSD:9B"},
	} {
		id := "cc_" + strings.ToLower(strings.ReplaceAll(axis.name, "-", "_"))
		ps = append(ps, signed("cc", id+"_sat", axis.name+" độ bão hòa", axis.sat, 2, 0x80, 63),
			signed("cc", id+"_phase", axis.name+" phase", axis.phase, 2, 0x80, 63))
	}
	return append(ps,
		toggle("detail", "detail", "Detail", "ODT"),
		signed("detail", "m_detail", "Master detail", "OSA:30", 2, 0x80, 31),
		signed("detail", "v_detail", "V detail level", "OSD:A1", 2, 0x80, 7),
		signed("detail", "detail_freq", "Detail frequency", "OSD:A2", 2, 0x80, 7),
		signed("detail", "detail_plus", "Detail gain (+)", "OSA:38", 2, 0x80, 31),
		signed("detail", "detail_minus", "Detail gain (−)", "OSA:39", 2, 0x80, 31),
		scaled("detail", "coring", "Detail coring", "OSJ:12", 2, 0, 60, 1, 1, 0, 0, ""),
		scaled("detail", "level_depend", "Level depend", "OSJ:13", 2, 0, 60, 1, 1, 0, 0, ""),
		scaled("detail", "knee_aperture", "Knee aperture", "OSG:3F", 2, 0, 5, 1, 1, 0, 0, ""),
		toggle("detail", "skin", "Skin tone detail", "OSA:40"),
		scaled("detail", "skin_effect", "Mức skin detail", "OSD:A3", 2, 0x80, 0x9F, 1, 1, 0, 0, ""),

		enum("gamma", "gamma_type", "Kiểu gamma", "OSE:72", 0, "HD", "SD", "Filmlike 1", "Filmlike 2", "Filmlike 3", "Film-Rec", "Video-Rec", "HLG"),
		scaled("gamma", "gamma", "Master gamma", "OSA:6A", 2, 0x67, 0x94, 1, 0.01, 0.30, 2, ""),
		signed("gamma", "black_gamma", "Black gamma", "OSA:07", 2, 0x80, 8),
		enum("gamma", "black_range", "Vùng black gamma", "OSJ:1B", 1, "1", "2", "3"),
		enum("gamma", "frec_dyn", "F-Rec dynamic level", "OSA:10", 0, "200%", "300%", "400%", "500%", "600%").note("Chỉ chỉnh được khi gamma là Film-Rec."),
		scaled("gamma", "frec_black", "F-Rec black stretch", "OSA:0F", 2, 0, 30, 1, 1, 0, 0, "").note("Chỉ chỉnh được khi gamma là Film-Rec."),
		scaled("gamma", "vrec_slope", "V-Rec knee slope", "OSA:25", 2, 0x7C, 0x83, 1, 50, 150, 0, "%").note("Chỉ chỉnh được khi gamma là Video-Rec."),
		scaled("gamma", "vrec_point", "V-Rec knee point", "OSA:21", 2, 0x62, 0xAF, 1, 1, 30, 0, "%").note("Chỉ chỉnh được khi gamma là Video-Rec."),

		enum("knee", "knee", "Knee", "OSA:2D", 0, "Tắt", "Manual", "Auto"),
		scaled("knee", "knee_point", "Knee point", "OSA:20", 2, 0x22, 0xB6, 2, 0.25, 70, 1, "%"),
		scaled("knee", "knee_slope", "Knee slope", "OSA:24", 2, 0, 99, 1, 1, 0, 0, ""),
		scaled("knee", "knee_response", "Auto knee response", "OSG:97", 1, 1, 8, 1, 1, 1, 0, ""),
		toggle("knee", "hlg_knee", "HLG knee", "OSI:40"),
		scaled("knee", "hlg_point", "HLG knee point", "OSI:41", 2, 0x1C, 0xD0, 4, 0.25, 55, 0, "%"),
		scaled("knee", "hlg_slope", "HLG knee slope", "OSI:42", 2, 0, 100, 1, 1, 0, 0, ""),
		toggle("knee", "clip", "White clip", "OSA:2E"),
		scaled("knee", "clip_level", "Mức white clip", "OSA:2A", 2, 0, 0x13, 1, 1, 90, 0, "%").note("Khi Knee là Auto, đổi mức này cũng đổi knee."),

		enum("system", "scene", "Scene file", "XSF", 0, "1", "2", "3", "4", "5", "6").ask("QSF"),
		toggle("system", "bars", "Color bars", "DCB").ask("QBR"),
		toggle("system", "tally_r", "Tally đỏ", "TLR").ask("QLR"),
		toggle("system", "tally_g", "Tally xanh", "TLG").ask("QLG"),
	)
}

// encode builds the control command, checking the value against the documented range.
func (p *Param) encode(raw int) (string, error) {
	if p.Read {
		return "", fmt.Errorf("%s chỉ xem được, không chỉnh từ xa.", p.Label)
	}
	if !(p.Off && raw == 0) && (raw < p.Min || raw > p.Max) {
		return "", fmt.Errorf("%s nằm ngoài khoảng cho phép.", p.Label)
	}
	return fmt.Sprintf("%s:%0*X", p.set, p.width, raw), nil
}
