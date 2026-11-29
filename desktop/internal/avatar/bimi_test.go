package avatar

import (
	"context"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

const testSVG = `<svg xmlns="http://www.w3.org/2000/svg" version="1.2" baseProfile="tiny-ps"><title>X</title></svg>`

func TestFetchBIMI(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/bimi/shop.cn":
			w.Header().Set("Content-Type", "image/svg+xml")
			_, _ = w.Write([]byte(testSVG))
		case "/bimi/evil.cn":
			_, _ = w.Write([]byte(`<svg><script>alert(1)</script></svg>`))
		case "/bimi/down.cn":
			w.WriteHeader(http.StatusBadGateway)
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()
	old := bimiBase
	bimiBase = srv.URL + "/bimi/"
	defer func() { bimiBase = old }()
	svc := &Service{client: srv.Client()}

	cases := []struct {
		domain     string
		ok, hasSVG bool
	}{
		{"shop.cn", true, true},
		{"none.cn", true, false},  // 404: 确认没有, 写负缓存
		{"evil.cn", true, false},  // 带脚本: 不收
		{"down.cn", false, false}, // 上游出错: 不写负缓存
	}
	for _, c := range cases {
		img, ok := svc.fetchBIMI(context.Background(), c.domain)
		if ok != c.ok {
			t.Errorf("%s: ok = %v, want %v", c.domain, ok, c.ok)
		}
		got := img != nil && !img.Missing
		if got != c.hasSVG {
			t.Errorf("%s: image = %v, want %v", c.domain, got, c.hasSVG)
		}
		if got && img.ContentType != "image/svg+xml" {
			t.Errorf("%s: type %q", c.domain, img.ContentType)
		}
	}
}

func TestIsBIMISVG(t *testing.T) {
	cases := []struct {
		data string
		want bool
	}{
		{`<?xml version="1.0"?>` + testSVG, true},
		{`<!-- logo -->` + testSVG, true},
		{`<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>`, false},
		{`<svg><foreignObject><div/></foreignObject></svg>`, false},
		{`<html><body><svg></svg></body></html>`, false},
		{`not xml at all`, false},
	}
	for _, c := range cases {
		if got := isBIMISVG([]byte(c.data)); got != c.want {
			t.Errorf("%q: %v, want %v", c.data, got, c.want)
		}
	}
}

func TestWarmIncludesBIMI(t *testing.T) {
	first, rest := rounds("noreply@mail.shop.cn")
	if !strings.HasPrefix(first[1], "b:") {
		t.Errorf("BIMI should be in the first round: %v", first)
	}
	for _, key := range rest {
		if !strings.HasPrefix(key, "s:") {
			t.Errorf("only direct site icons belong to the second round: %v", rest)
		}
	}
}
