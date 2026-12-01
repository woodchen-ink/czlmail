package main

import "testing"

func TestSetTaskProgress(t *testing.T) {
	cases := []struct {
		progress string
		percent  any
		wantErr  bool
	}{
		{"completed", 100, false},
		{"needs-action", 0, false},
		{"in-process", nil, false},
		{"done", nil, true},
	}
	for _, c := range cases {
		props := map[string]any{}
		err := setTaskProgress(props, c.progress)
		if (err != nil) != c.wantErr {
			t.Fatalf("%s: err %v", c.progress, err)
		}
		if c.wantErr {
			if len(props) != 0 {
				t.Errorf("%s: wrote %v on error", c.progress, props)
			}
			continue
		}
		if props["progress"] != c.progress || props["percentComplete"] != c.percent {
			t.Errorf("%s: got %v", c.progress, props)
		}
	}
}
