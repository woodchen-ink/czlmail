//go:build !ios && !android

package main

import "testing"

func TestWebviewFailedKind(t *testing.T) {
	cases := []struct {
		msg  string
		kind int
		ok   bool
	}{
		{"WebVie2wProcess failed with kind 1", 1, true},
		{"WebVie2wProcess failed with kind 3", 3, true},
		{"GetProcessFailedKind: boom", 0, false},
		{"WebVie2wProcess failed with kind x", 0, false},
	}
	for _, c := range cases {
		kind, ok := webviewFailedKind(c.msg)
		if kind != c.kind || ok != c.ok {
			t.Errorf("%q: got %d %v, want %d %v", c.msg, kind, ok, c.kind, c.ok)
		}
	}
}
