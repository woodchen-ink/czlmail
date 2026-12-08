package main

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"time"

	"github.com/woodchen-ink/czlmail/desktop/internal/config"
	"github.com/woodchen-ink/czlmail/desktop/internal/imgcache"
	"github.com/woodchen-ink/czlmail/desktop/internal/safehttp"
)

// 正文图片缓存: 远程图片经本地路径代理下载并落盘, 内嵌(cid)图片的预览也存一份,
// 再次打开邮件时不必重新下载。容量 500MB, 按最近使用淘汰, 设置里可清除。

// RemoteImagePath 是远程图片的本地代理路径, 形如 /czl-remote?url=https%3A%2F%2F...。
const RemoteImagePath = "/czl-remote"

// maxRemoteImageBytes 限制单张远程图片的大小。
const maxRemoteImageBytes = 15 << 20

type imageCache struct {
	once   sync.Once
	cache  *imgcache.Cache
	client *http.Client
}

// imageStore 返回缓存; 定位不到缓存目录时为 nil, 此时照常下载只是不缓存。
func (a *App) imageStore() (*imgcache.Cache, *http.Client) {
	a.images.once.Do(func() {
		a.images.client = safehttp.NewClient(20 * time.Second)
		base, err := os.UserCacheDir()
		if err != nil {
			a.log.Warn("image cache disabled", "err", err)
			return
		}
		a.images.cache = imgcache.New(filepath.Join(base, config.DirName(), "images"), imgcache.DefaultMaxBytes)
	})
	return a.images.cache, a.images.client
}

// serveRemoteImage 代理邮件正文里的远程图片。
//
// 只有用户已允许加载图片的邮件才会改写到这里(屏蔽状态下 src 在清洗时就拆掉了)。
// 与直连相比: 不带 Referer 与 Cookie, 只连公网地址, 只返回嗅探得出的图片。
func (a *App) serveRemoteImage(w http.ResponseWriter, r *http.Request) {
	raw := r.URL.Query().Get("url")
	u, err := url.Parse(raw)
	if err != nil || (u.Scheme != "https" && u.Scheme != "http") || u.Host == "" {
		http.NotFound(w, r)
		return
	}
	cache, client := a.imageStore()
	key := "remote:" + u.String()
	if cache != nil {
		if data, typ, ok := cache.Get(key); ok {
			writeCachedImage(w, typ, data)
			return
		}
	}

	data, typ, err := fetchRemoteImageUpgrading(r.Context(), client, u)
	if err != nil {
		// 只记主机: 完整地址里常带收件人标识。
		a.log.Warn("fetch remote image", "host", u.Host, "err", err)
		http.Error(w, "fetch failed", http.StatusBadGateway)
		return
	}
	if typ == "" {
		a.log.Warn("remote image not an image", "host", u.Host)
		http.NotFound(w, r)
		return
	}
	if cache != nil {
		if err := cache.Put(key, typ, data); err != nil {
			a.log.Warn("cache remote image", "err", err)
		}
	}
	writeCachedImage(w, typ, data)
}

// fetchRemoteImageUpgrading 下载远程图片。http 地址先试同一地址的 https,
// 只有它失败(证书不对、站点不支持 https、不是图片)才退回原来的 http:
// 很多新闻信只写 http 地址, 站点本身却早已支持 https。
func fetchRemoteImageUpgrading(ctx context.Context, client *http.Client, u *url.URL) ([]byte, string, error) {
	if u.Scheme == "https" {
		return fetchRemoteImage(ctx, client, u.String())
	}
	secure := *u
	secure.Scheme = "https"
	if data, typ, err := fetchRemoteImage(ctx, client, secure.String()); err == nil && typ != "" {
		return data, typ, nil
	}
	if ctx.Err() != nil {
		return nil, "", ctx.Err()
	}
	return fetchRemoteImage(ctx, client, u.String())
}

func fetchRemoteImage(ctx context.Context, client *http.Client, target string) ([]byte, string, error) {
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, target, nil)
	if err != nil {
		return nil, "", err
	}
	req.Header.Set("User-Agent", remoteImageUserAgent(runtime.GOOS, version))
	req.Header.Set("Accept", "image/avif,image/webp,image/*,*/*;q=0.8")
	resp, err := client.Do(req)
	if err != nil {
		return nil, "", err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return nil, "", fmt.Errorf("status %d", resp.StatusCode)
	}
	data, err := io.ReadAll(io.LimitReader(resp.Body, maxRemoteImageBytes+1))
	if err != nil {
		return nil, "", err
	}
	if len(data) > maxRemoteImageBytes {
		return nil, "", fmt.Errorf("image too large")
	}
	return data, imgcache.ImageType(data, resp.Header.Get("Content-Type")), nil
}

// remoteImageUserAgent 返回下载远程图片用的 UA: 浏览器样式, 带操作系统平台标识,
// 末尾附 CZLMail/版本。有的图床拒绝没有 UA 的请求; CloudFront 等 CDN/WAF 对
// "Mozilla/5.0 (compatible; ...)" 这类不带平台的 UA 直接返回空的 404 (例如 OBI 邮件里的 logo)。
func remoteImageUserAgent(goos, appVersion string) string {
	platform := "Windows NT 10.0; Win64; x64"
	switch goos {
	case "darwin":
		platform = "Macintosh; Intel Mac OS X 10_15_7"
	case "linux":
		platform = "X11; Linux x86_64"
	}
	ua := "Mozilla/5.0 (" + platform + ") AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36"
	if v := strings.TrimPrefix(appVersion, "v"); v != "" {
		ua += " CZLMail/" + v
	}
	return ua
}

func writeCachedImage(w http.ResponseWriter, typ string, data []byte) {
	h := w.Header()
	h.Set("Content-Type", typ)
	h.Set("X-Content-Type-Options", "nosniff")
	h.Set("Content-Security-Policy", "sandbox; default-src 'none'; style-src 'unsafe-inline'")
	h.Set("Cache-Control", noStore)
	w.Write(data)
}

// noStore 用于 AssetServer 处理器的响应。WebView2 会缓存经 WebResourceRequested
// 给出的响应, 再次命中时不再走到 Go, 而复用出来的图片经常是坏的(正文图片时有时无)。
// 这些路径背后各有自己的缓存(图片磁盘缓存、头像库), 本机往返很便宜, 不让 WebView 再存一份。
const noStore = "no-store"

// cachedBlob 取内嵌图片的预览: 先查缓存, 没有再下载并存起来。blob 内容不可变, 不用过期。
func (a *App) cachedBlob(ctx context.Context, accountID, blobID string) ([]byte, error) {
	cache, _ := a.imageStore()
	key := "blob:" + accountID + "/" + blobID
	if cache != nil {
		if data, _, ok := cache.Get(key); ok {
			return data, nil
		}
	}
	s, err := a.syncerFor(accountID)
	if err != nil {
		return nil, err
	}
	rc, err := s.DownloadBlob(ctx, accountID, blobID)
	if err != nil {
		return nil, err
	}
	defer rc.Close()
	var buf bytes.Buffer
	if _, err := io.Copy(&buf, io.LimitReader(rc, maxPreviewBytes)); err != nil {
		return nil, err
	}
	// 只缓存真是图片的内容: 界面按文件名猜成图片的部件可能不是 (会被拒绝显示), 不占图片缓存。
	if cache != nil && imgcache.ImageType(buf.Bytes(), "") != "" {
		// 类型由请求方给出, 缓存里的类型只作记录。
		if err := cache.Put(key, "application/octet-stream", buf.Bytes()); err != nil {
			a.log.Warn("cache blob", "err", err)
		}
	}
	return buf.Bytes(), nil
}

// GetImageCacheSize 返回图片缓存占用的字节数。
func (a *App) GetImageCacheSize() int64 {
	cache, _ := a.imageStore()
	if cache == nil {
		return 0
	}
	return cache.Size()
}

// ClearImageCache 清除图片缓存。
func (a *App) ClearImageCache() error {
	cache, _ := a.imageStore()
	if cache == nil {
		return nil
	}
	if err := cache.Clear(); err != nil {
		return fmt.Errorf("2240 clear image cache: %w", err)
	}
	return nil
}
