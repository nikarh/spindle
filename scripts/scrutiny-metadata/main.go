// Writes Scrutiny's attribute metadata (names, descriptions, which direction is good, which attributes are critical
// and the observed failure rates per value) as JSON. Run by scripts/scrutiny-metadata.sh inside a Scrutiny checkout.
package main

import (
	"encoding/json"
	"os"
	"sort"

	"github.com/analogj/scrutiny/webapp/backend/pkg/thresholds"
)

type threshold struct {
	Low               int64     `json:"low"`
	High              int64     `json:"high"`
	AnnualFailureRate float64   `json:"annual_failure_rate"`
	ErrorInterval     []float64 `json:"error_interval"`
}

type attribute struct {
	Key         string      `json:"key"`
	Name        string      `json:"name"`
	Description string      `json:"description"`
	Ideal       string      `json:"ideal"`
	Critical    bool        `json:"critical"`
	DisplayType string      `json:"display_type,omitempty"`
	Unit        string      `json:"unit,omitempty"`
	Thresholds  []threshold `json:"thresholds,omitempty"`
}

func main() {
	out := map[string][]attribute{}
	for id, m := range thresholds.AtaMetadata {
		a := attribute{Key: "ata." + itoa(id), Name: m.DisplayName, Description: m.Description, Ideal: m.Ideal,
			Critical: m.Critical, DisplayType: m.DisplayType, Unit: m.TransformValueUnit}
		for _, t := range m.ObservedThresholds {
			a.Thresholds = append(a.Thresholds, threshold{t.Low, t.High, t.AnnualFailureRate, t.ErrorInterval})
		}
		out["ata"] = append(out["ata"], a)
	}
	for id, m := range thresholds.NmveMetadata {
		out["nvme"] = append(out["nvme"], attribute{Key: "nvme." + id, Name: m.DisplayName, Description: m.Description,
			Ideal: m.Ideal, Critical: m.Critical, Unit: m.TransformValueUnit})
	}
	for id, m := range thresholds.ScsiMetadata {
		out["scsi"] = append(out["scsi"], attribute{Key: "scsi." + id, Name: m.DisplayName, Description: m.Description,
			Ideal: m.Ideal, Critical: m.Critical})
	}
	for k := range out {
		sort.Slice(out[k], func(i, j int) bool { return out[k][i].Key < out[k][j].Key })
	}
	enc := json.NewEncoder(os.Stdout)
	enc.SetIndent("", " ")
	if err := enc.Encode(out); err != nil {
		panic(err)
	}
}

func itoa(i int) string {
	b, _ := json.Marshal(i)
	return string(b)
}
