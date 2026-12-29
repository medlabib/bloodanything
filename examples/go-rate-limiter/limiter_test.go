package ratelimiter

import (
	"encoding/json"
	"os"
	"reflect"
	"testing"
)

func TestSimulateBucket(t *testing.T) {
	cases := []struct {
		cap  int64
		ops  []string
		want []int64
	}{
		{2, []string{"allow", "allow", "allow", "refill", "allow"}, []int64{1, 1, 0, 2, 1}},
		{1, []string{"allow", "allow", "refill", "allow"}, []int64{1, 0, 1, 1}},
		{3, []string{"allow", "tokens", "refill", "tokens"}, []int64{1, 2, 3, 3}},
	}
	outPath := os.Getenv("BA_CASES_OUT")
	var f *os.File
	if outPath != "" {
		var err error
		f, err = os.Create(outPath)
		if err != nil {
			t.Fatal(err)
		}
		defer f.Close()
	}

	for i, tc := range cases {
		got := SimulateBucket(tc.cap, tc.ops)
		if !reflect.DeepEqual(got, tc.want) {
			t.Fatalf("case %d: got %v, want %v", i, got, tc.want)
		}
		if f != nil {
			opsCanon := make([]map[string]any, len(tc.ops))
			for j, op := range tc.ops {
				opsCanon[j] = map[string]any{"t": "Str", "v": op}
			}
			resCanon := make([]map[string]any, len(got))
			for j, v := range got {
				resCanon[j] = map[string]any{"t": "Int", "v": v}
			}
			rec := map[string]any{
				"case_id":      "go_case_" + string(rune('0'+i)),
				"source":       map[string]any{"kind": "from_tests"},
				"fn_name":      "SimulateBucket",
				"args_before":  []any{map[string]any{"t": "Int", "v": tc.cap}, map[string]any{"t": "List", "v": opsCanon}},
				"args_after":   nil,
				"outcome":      map[string]any{"status": "return", "value": map[string]any{"t": "List", "v": resCanon}},
				"stdout":       "",
				"stderr":       "",
				"effect_span":  []int{0, 0},
			}
			line, _ := json.Marshal(rec)
			_, _ = f.Write(append(line, '\n'))
		}
	}
}
