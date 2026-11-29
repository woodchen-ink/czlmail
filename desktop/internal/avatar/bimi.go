package avatar

import (
	"bytes"
	"context"
	"encoding/xml"
	"io"
	"net/http"
	"net/url"

	"github.com/woodchen-ink/czlmail/desktop/internal/store"
)

// BIMI 徽标由 i.czl.net 的 /bimi/<发件域> 提供: 它查 default._bimi 记录 (没有时退到可注册域),
// 要求发件域 DMARC 是 reject / quarantine 且作用于全部邮件 (不是 t=y 测试模式), 取回 SVG 并校验后返回。
// 头像按地址缓存, 与具体某封邮件无关, 没法逐封核对 DMARC 结果, 所以只按域名策略把关;
// 冒用这类域名的邮件会被收件服务器拒收或进垃圾邮件。VMC 证书 (a=) 不校验。
//
// 经 i.czl.net 而不是本机直连: 徽标地址由发件方指定, 本机直连等于告诉对方"有客户端在看你的邮件";
// 走 i.czl.net 后与 Gravatar 一样不触达发件方, 新邮件到达时也能预热。

// bimiBase 是徽标接口; 测试替换。
var bimiBase = "https://i.czl.net/bimi/"

// fetchBIMI 取发件域的徽标。接口约定: 200 为 SVG, 404 为确认没有 (无记录、策略不够严、
// 徽标不合规), 其它状态是暂时失败。返回的 bool 语义同 fetch: 为假时不写负缓存。
func (s *Service) fetchBIMI(ctx context.Context, domain string) (*store.CachedAvatar, bool) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, bimiBase+url.PathEscape(domain), nil)
	if err != nil {
		return nil, false
	}
	req.Header.Set("Accept", "image/svg+xml")
	resp, err := s.client.Do(req)
	if err != nil {
		return nil, false
	}
	defer resp.Body.Close()

	if resp.StatusCode == http.StatusNotFound {
		return &store.CachedAvatar{Missing: true}, true
	}
	if resp.StatusCode != http.StatusOK {
		return nil, false
	}
	data, err := io.ReadAll(io.LimitReader(resp.Body, maxImageBytes+1))
	if err != nil {
		return nil, false
	}
	// 服务端已校验过; 这里再挡一次, 不让一个出错的上游把带脚本的 SVG 存进本机缓存。
	if len(data) > maxImageBytes || !isBIMISVG(data) {
		return &store.CachedAvatar{Missing: true}, true
	}
	return &store.CachedAvatar{ContentType: "image/svg+xml", Data: data}, true
}

// isBIMISVG 只认根元素是 <svg> 且不含脚本的文档 (BIMI 的 SVG Tiny PS 不允许脚本)。
// 界面以 <img> 显示头像, 其中的 SVG 本就不执行脚本, 响应另带 CSP sandbox。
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
