package safehttp

import "runtime"

// chromeVersion 是 UA 里冒充的 Chrome 主版本, 偶尔随稳定版上调即可。
const chromeVersion = "140.0.0.0"

// BrowserUserAgent 返回浏览器样式的 UA, 平台标识跟随运行的系统 (goos 为空时取本机)。
// 不少站点与 CDN 拒绝非浏览器 UA: 有的回 403 或验证页, CloudFront 对
// "Mozilla/5.0 (compatible; ...)" 这类不带平台的 UA 直接回空的 404。
func BrowserUserAgent(goos string) string {
	if goos == "" {
		goos = runtime.GOOS
	}
	var platform string
	switch goos {
	case "darwin":
		platform = "Macintosh; Intel Mac OS X 10_15_7"
	case "ios":
		platform = "iPhone; CPU iPhone OS 18_0 like Mac OS X"
	case "android":
		platform = "Linux; Android 10; K"
	case "linux":
		platform = "X11; Linux x86_64"
	default:
		platform = "Windows NT 10.0; Win64; x64"
	}
	return "Mozilla/5.0 (" + platform + ") AppleWebKit/537.36 (KHTML, like Gecko) Chrome/" + chromeVersion + " Safari/537.36"
}
