package main

type ParamDef struct {
	Key   string   `json:"key"`
	Label string   `json:"label"`
	Def   float64  `json:"def"`
	Min   *float64 `json:"min,omitempty"`
	Max   *float64 `json:"max,omitempty"`
	Step  *float64 `json:"step,omitempty"`
	Hint  string   `json:"hint,omitempty"`
}

type TemplateMeta struct {
	ID          string     `json:"id"`
	Name        string     `json:"name"`
	Icon        string     `json:"icon"`
	Category    string     `json:"category"`
	Description string     `json:"description"`
	Modes       []string   `json:"modes"`
	Params      []ParamDef `json:"params"`
}

type Preset struct {
	ID      string   `json:"id"`
	Horizon string   `json:"horizon"`
	Goal    string   `json:"goal"`
	Label   string   `json:"label"`
	Blurb   string   `json:"blurb"`
	Mode    string   `json:"mode"`
	Ktype   string   `json:"ktype"`
	Bars    int      `json:"bars"`
	Expiry  float64  `json:"expiry"`
	SL      *float64 `json:"sl"`
	TP      *float64 `json:"tp"`
}

type Goal struct {
	ID      string `json:"id"`
	Icon    string `json:"icon"`
	Title   string `json:"title"`
	Tagline string `json:"tagline"`
	Hold    string `json:"hold"`
	Check   string `json:"check"`
	Risk    string `json:"risk"`
}

type LibRule struct {
	ID        string             `json:"id"`
	Name      string             `json:"name"`
	Template  string             `json:"template"`
	Params    map[string]float64 `json:"params"`
	Preset    string             `json:"preset"`
	IsDefault bool               `json:"isDefault"`
	MM        string             `json:"mm,omitempty"`
}
