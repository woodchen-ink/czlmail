package avatar

import (
	"bytes"
	"context"
	"encoding/xml"
	"errors"
	"io"
	"net"
	"net/http"
	"net/url"
	"runtime"
	"strings"

	"golang.org/x/net/publicsuffix"

	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

// BIMI (RFC 9091 草案, 现行版本 draft-brand-indicators-for-message-identification):
// 发件域在 DNS 里声明品牌徽标的 SVG 地址, 排在 Gravatar 之后、网站图标之前。
//
// 头像按发件地址缓存, 与具体某封邮件无关, 没法逐封核对 DMARC 结果; 改为要求发件域的
// DMARC 策略是 quarantine 或 reject 且作用于全部邮件 —— 这样的域名, 冒用它的邮件会被收件服务器
// 拒收或进垃圾邮件, 与 BIMI 要求发件方具备的条件相同。VMC 证书 (a=) 不校验:
// 网站图标同样不经证书就显示, BIMI 徽标至少多了 DMARC 这一道。

const (
	bimiSelector = "default._bimi."
	dmarcPrefix  = "_dmarc."
)

// errBIMIDNS 表示 DNS 查询本身失败 (超时、断网), 不能当作"没有 BIMI"写负缓存。
var errBIMIDNS = errors.New("bimi dns lookup failed")

// fetchBIMI 查发件域的 BIMI 记录与 DMARC 策略, 合格时取回徽标。
// 返回的 bool 语义同 fetch: 为假表示网络层面失败, 不应写负缓存。
func (s *Service) fetchBIMI(ctx context.Context, domain string) (*store.CachedAvatar, bool) {
	logo, err := s.bimiLogoURL(ctx, domain)
	if err != nil {
		return nil, false
	}
	if logo == "" {
		return &store.CachedAvatar{Missing: true}, true
	}
	return s.getBIMILogo(ctx, logo)
}

// bimiLogoURL 返回发件域可用的徽标地址; 空串表示确认没有 (无记录、发件方声明不用、
// DMARC 策略不够严)。
func (s *Service) bimiLogoURL(ctx context.Context, domain string) (string, error) {
	org, err := publicsuffix.EffectiveTLDPlusOne(domain)
	if err != nil {
		return "", nil
	}

	// 先查发件域本身, 没有记录时退到可注册域 (子域发信通常沿用母域的徽标)。
	logo, found, err := s.bimiRecord(ctx, domain)
	if err != nil {
		return "", err
	}
	if !found && org != domain {
		if logo, found, err = s.bimiRecord(ctx, org); err != nil {
			return "", err
		}
	}
	if !found || logo == "" {
		return "", nil
	}

	ok, err := s.dmarcEnforced(ctx, domain, org)
	if err != nil || !ok {
		return "", err
	}
	return logo, nil
}

// bimiRecord 读一个域名的 BIMI 记录。found 为真表示该域名有且只有一条 BIMI 记录;
// 此时 logo 为空表示发件方声明了不使用徽标 (l= 留空), 不再向上级域名查。
func (s *Service) bimiRecord(ctx context.Context, domain string) (logo string, found bool, err error) {
	records, err := s.lookupTXT(ctx, bimiSelector+domain)
	if err != nil {
		return "", false, err
	}
	var hits []string
	for _, r := range records {
		if tags, ok := parseTags(r); ok && tags["v"] == "BIMI1" {
			hits = append(hits, r)
		}
	}
	// 多条 BIMI 记录按规范视为没有记录。
	if len(hits) != 1 {
		return "", false, nil
	}
	tags, _ := parseTags(hits[0])
	return bimiLogo(tags["l"]), true, nil
}

// bimiLogo 从 l= 取第一个 https 地址; 规范只允许 https。
func bimiLogo(l string) string {
	for _, raw := range strings.Split(l, ",") {
		u, err := url.Parse(strings.TrimSpace(raw))
		if err == nil && u.Scheme == "https" && u.Host != "" {
			return u.String()
		}
	}
	return ""
}

// dmarcEnforced 判断发件域的 DMARC 策略是否满足 BIMI 的要求。
// 发件域本身没有 DMARC 记录时用可注册域的记录, 子域适用 sp= (未写时同 p=)。
func (s *Service) dmarcEnforced(ctx context.Context, domain, org string) (bool, error) {
	tags, found, err := s.dmarcRecord(ctx, domain)
	if err != nil {
		return false, err
	}
	if found {
		return dmarcStrict(tags["p"], tags) && (domain != org || tags["sp"] != "none"), nil
	}
	if domain == org {
		return false, nil
	}
	if tags, found, err = s.dmarcRecord(ctx, org); err != nil || !found {
		return false, err
	}
	policy := tags["sp"]
	if policy == "" {
		policy = tags["p"]
	}
	return dmarcStrict(policy, tags), nil
}

func (s *Service) dmarcRecord(ctx context.Context, domain string) (map[string]string, bool, error) {
	records, err := s.lookupTXT(ctx, dmarcPrefix+domain)
	if err != nil {
		return nil, false, err
	}
	var hit map[string]string
	n := 0
	for _, r := range records {
		if tags, ok := parseTags(r); ok && tags["v"] == "DMARC1" {
			hit, n = tags, n+1
		}
	}
	// 多条 DMARC 记录按 RFC 7489 视为没有策略。
	if n != 1 {
		return nil, false, nil
	}
	return hit, true, nil
}

// dmarcStrict: 策略是 reject 或 quarantine, 且作用于全部邮件 ——
// RFC 7489 的 pct 未写即 100; DMARCbis 去掉了 pct, 改用 t=y 表示只测试不执行。
func dmarcStrict(policy string, tags map[string]string) bool {
	switch strings.ToLower(policy) {
	case "reject", "quarantine":
	default:
		return false
	}
	if pct := tags["pct"]; pct != "" && pct != "100" {
		return false
	}
	return !strings.EqualFold(tags["t"], "y")
}

// txtResolver 在 Windows 上用 Go 自己的解析器: 系统的 DnsQuery 对缓存里的"域名不存在"
// 回 ERROR_TIMEOUT (1460), 子域第二次查 _dmarc / _bimi 就被当成网络失败, 永远取不到徽标。
// 其它系统 (含 iOS / Android, 没有 resolv.conf) 照旧用系统解析器。
func txtResolver() *net.Resolver {
	if runtime.GOOS == "windows" {
		return &net.Resolver{PreferGo: true}
	}
	return net.DefaultResolver
}

// lookupTXT 查 TXT 记录; 域名不存在或没有 TXT 记录时返回空列表, 其它失败返回 errBIMIDNS。
func (s *Service) lookupTXT(ctx context.Context, name string) ([]string, error) {
	records, err := s.txt(ctx, name)
	if err == nil {
		return records, nil
	}
	if dnsErr, ok := errors.AsType[*net.DNSError](err); ok && dnsErr.IsNotFound {
		return nil, nil
	}
	return nil, errBIMIDNS
}

// parseTags 解析 DMARC / BIMI 共用的 `k=v; k=v` 写法; 第一项必须是 v=。
func parseTags(record string) (map[string]string, bool) {
	tags := map[string]string{}
	for i, part := range strings.Split(record, ";") {
		k, v, ok := strings.Cut(part, "=")
		k = strings.ToLower(strings.TrimSpace(k))
		if !ok {
			if strings.TrimSpace(part) == "" {
				continue
			}
			return nil, false
		}
		if i == 0 && k != "v" {
			return nil, false
		}
		tags[k] = strings.TrimSpace(v)
	}
	return tags, tags["v"] != ""
}

// getBIMILogo 取徽标 SVG。地址由发件方的 DNS 指定, 与网站图标一样经 safehttp 直连,
// 拒绝内网与回环地址。
func (s *Service) getBIMILogo(ctx context.Context, target string) (*store.CachedAvatar, bool) {
	// 界面滚走取消了请求也把这一次抓完: 合并在 inflight 上的其它请求还在等结果。
	ctx = context.WithoutCancel(ctx)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, target, nil)
	if err != nil {
		return &store.CachedAvatar{Missing: true}, true
	}
	req.Header.Set("Accept", "image/svg+xml")
	req.Header.Set("User-Agent", userAgent)

	resp, err := s.site.Do(req)
	if err != nil {
		return nil, false
	}
	defer resp.Body.Close()
	if resp.StatusCode >= 500 {
		return nil, false
	}
	if resp.StatusCode != http.StatusOK {
		return &store.CachedAvatar{Missing: true}, true
	}

	data, err := io.ReadAll(io.LimitReader(resp.Body, maxImageBytes+1))
	if err != nil {
		return nil, false
	}
	if len(data) > maxImageBytes || !isBIMISVG(data) {
		return &store.CachedAvatar{Missing: true}, true
	}
	return &store.CachedAvatar{ContentType: "image/svg+xml", Data: data}, true
}

// isBIMISVG 只认根元素是 <svg> 且不含脚本的文档。按内容判断, 不看服务器声明的类型
// (不少徽标托管在对象存储上, 类型标成 application/octet-stream)。
// 界面以 <img> 显示头像, 其中的 SVG 本就不执行脚本, 响应另带 CSP sandbox;
// 拒绝脚本是 BIMI 的 SVG Tiny PS 本身的要求, 带脚本的不是合规徽标。
func isBIMISVG(data []byte) bool {
	lower := bytes.ToLower(data)
	if bytes.Contains(lower, []byte("<script")) || bytes.Contains(lower, []byte("<foreignobject")) {
		return false
	}
	dec := xml.NewDecoder(bytes.NewReader(data))
	dec.Strict = false
	for {
		tok, err := dec.Token()
		if err != nil {
			return false
		}
		if el, ok := tok.(xml.StartElement); ok {
			return el.Name.Local == "svg"
		}
	}
}
