package avatar

import (
	"context"
	"net"
	"strings"
	"testing"
)

func fakeTXT(records map[string][]string) func(context.Context, string) ([]string, error) {
	return func(_ context.Context, name string) ([]string, error) {
		if strings.HasSuffix(name, ".timeout.example.cn") {
			return nil, &net.DNSError{Err: "i/o timeout", Name: name, IsTimeout: true}
		}
		if r, ok := records[name]; ok {
			return r, nil
		}
		return nil, &net.DNSError{Err: "no such host", Name: name, IsNotFound: true}
	}
}

func TestBIMILogoURL(t *testing.T) {
	const logo = "https://brand.example/logo.svg"
	svc := &Service{txt: fakeTXT(map[string][]string{
		// 有 BIMI、DMARC reject
		"default._bimi.shop.cn": {"v=BIMI1; l=" + logo + "; a="},
		"_dmarc.shop.cn":        {"v=DMARC1; p=reject; rua=mailto:d@shop.cn"},
		// DMARC 只是 none
		"default._bimi.loose.cn": {"v=BIMI1; l=" + logo},
		"_dmarc.loose.cn":        {"v=DMARC1; p=none"},
		// quarantine 但只作用于一半邮件
		"default._bimi.half.cn": {"v=BIMI1; l=" + logo},
		"_dmarc.half.cn":        {"v=DMARC1; p=quarantine; pct=50"},
		// DMARCbis 的测试模式
		"default._bimi.trial.cn": {"v=BIMI1; l=" + logo},
		"_dmarc.trial.cn":        {"v=DMARC1; p=reject; t=y"},
		// 子域退到母域的 BIMI 与 DMARC, 子域策略看 sp
		"default._bimi.parent.cn": {"v=BIMI1; l=" + logo},
		"_dmarc.parent.cn":        {"v=DMARC1; p=reject; sp=none"},
		// 子域自己声明不用徽标, 不再退到母域
		"default._bimi.news.brand.cn": {"v=BIMI1; l="},
		"default._bimi.brand.cn":      {"v=BIMI1; l=" + logo},
		"_dmarc.brand.cn":             {"v=DMARC1; p=reject"},
		// 只给 http 地址
		"default._bimi.plain.cn": {"v=BIMI1; l=http://brand.example/logo.svg"},
		"_dmarc.plain.cn":        {"v=DMARC1; p=reject"},
		// 两条 BIMI 记录视为没有
		"default._bimi.dup.cn": {"v=BIMI1; l=" + logo, "v=BIMI1; l=" + logo},
		"_dmarc.dup.cn":        {"v=DMARC1; p=reject"},
	})}
	cases := []struct {
		domain, want string
	}{
		{"shop.cn", logo},
		{"mail.shop.cn", logo}, // 子域没有自己的记录: BIMI 退到母域, DMARC 用母域的 p (未写 sp)
		{"loose.cn", ""},
		{"half.cn", ""},
		{"trial.cn", ""},
		{"mail.parent.cn", ""}, // 母域 sp=none, 子域不合格
		{"news.brand.cn", ""},
		{"brand.cn", logo},
		{"plain.cn", ""},
		{"dup.cn", ""},
		{"nobimi.cn", ""},
	}
	for _, c := range cases {
		got, err := svc.bimiLogoURL(context.Background(), c.domain)
		if err != nil {
			t.Errorf("%s: %v", c.domain, err)
		}
		if got != c.want {
			t.Errorf("%s: logo = %q, want %q", c.domain, got, c.want)
		}
	}

	// DNS 超时不能当作没有 BIMI (否则断网时写一天的负缓存)。
	if _, ok := svc.fetchBIMI(context.Background(), "timeout.example.cn"); ok {
		t.Error("dns timeout should not be cached as missing")
	}
}

func TestIsBIMISVG(t *testing.T) {
	cases := []struct {
		data string
		want bool
	}{
		{`<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" version="1.2" baseProfile="tiny-ps"><title>X</title></svg>`, true},
		{`<!-- logo --><svg xmlns="http://www.w3.org/2000/svg"></svg>`, true},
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

func TestWarmSkipsBIMI(t *testing.T) {
	for _, key := range warmKeys("noreply@mail.shop.cn") {
		if strings.HasPrefix(key, "b:") || strings.HasPrefix(key, "s:") {
			t.Errorf("warm should not contact the sender: %s", key)
		}
	}
}
