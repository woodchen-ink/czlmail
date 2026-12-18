# 安全边界

路径相对 `desktop/`，`core/` = `rust-core/src/`。

## 正文渲染

三层：DOMPurify 允许列表 → 沙箱 iframe（`allow-scripts` 无 `allow-same-origin`）→ CSP（`default-src 'none'`，脚本限 nonce）。

- 正文外观由应用明确传入 `mode`，iframe 不读 `prefers-color-scheme`。自带配色（bgcolor/background/color）的邮件在暗色主题下仍按亮色渲染，否则会白底白字。iframe 元素本身要写 `color-scheme: <mode>`：Chromium 里 iframe 内的 `prefers-color-scheme` 取自 iframe 元素的 color-scheme，不写就继承应用根上的 `dark`，自带 `@media (prefers-color-scheme: dark)` 的邮件会在亮色纸面上套暗色样式。
- 清洗前先用 DOMParser（惰性文档）把 `<head>` 的 `<style>` 挪进正文、`<body>` 的底色转成包装 div，否则 DOMPurify 只返回 body 内容，营销邮件排版全丢。包装节点必须建在惰性文档里并移动子节点——在应用 document 上写 innerHTML 会立即触发 `<img onerror>`。
- 挪样式时去掉 `<!--` / `-->`：Outlook（Word）把整段样式表包在里面，DOMPurify 见到 `<!` 会丢掉整个 `<style>`（MsoNormal 段落都多出 1em 间距）。
- 正文 CSS 不能用 `overflow-wrap:anywhere` / `word-break`，会把表格单元格挤成一字一行。
- iframe 高度由桥接脚本按缩放后的 body 盒子上报。iframe 内的 `html` / `body` 高度固定为 `auto`，避免邮件模板的 `height:100%` 把正文锁在初始视口；内部元素样式不改。内部 `100vh` 等布局仍保留视口差值保护，避免与 iframe 互相撑大。
- 预览摘要（preheader）没闭合时整封正文会落进它的 `display:none`：桥接脚本在可见文字不到两成时，把装着过半文字且含版式元素的隐藏元素放出来（`revealSwallowedBody`，其直属文字仍隐藏）。
- 固定宽度版式比阅读栏宽时，桥接脚本给 body 设 `zoom` 等比缩小（下限 0.5，再窄保留横向滚动）；每次先还原再量自然宽度。量宽度前 `unsqueeze` 让被本页 `img { max-width:100% }` 压窄的图撑开单元格（Outlook 签名：单元格 width=100、图 150×150，否则被拉成 100×150）；邮件自己写了 `max-width` 的图不动，撑开后正文伸出阅读栏或图比正文栏宽时退回压窄、高度按比例。
- 链接的 `href` 清洗时移到 `data-external-href`（点击由桥接脚本交给系统浏览器，不在 iframe 内导航），手形光标由 `a[data-external-href] { cursor: pointer }` 补上。
- 回归：`pnpm test:mail-browser`（需 Chromium）。

## 远程图片

- 默认全拦，信任粒度是完整地址不是域名；通讯录发件人可自动信任（开关）。`cid:` 内嵌图片改写到本地 `/czl-blob`，不受远程屏蔽约束。
- 被拦的 `<img>` 的 src 换成「图片已屏蔽」图标 + alt 的 data: SVG（不留空 src，否则是裂图），框的大小由清洗器按邮件写的宽高定 `data-blocked-fit`（icon / row / box），样式 `blockedImageCss` 阅读栏与打印共用；alt 按码点截断并去掉孤立代理项（`encodeURIComponent` 遇到会抛错，界面白屏）。
- 允许加载后，`https:` 的 `<img>` 在清洗时改写到本地 `/czl-remote?url=`（`core/app/local_paths.rs` 的 `serve_remote_image`，缓存在 `core/app/image_cache.rs`）：内核经 `core/safehttp`（解析器只放行公网地址，拒绝内网/回环，头像直连同用）下载，UA 用 `safehttp::browser_user_agent`（带本机平台标识的浏览器 UA，CloudFront 对不带平台的 UA 回空 404），按内容嗅探只放行图片（`imgcache::image_type`），不带 Referer/Cookie，单张上限 15MB，存进磁盘缓存。`http:` 地址先试同一地址的 https，失败才退回原 http。
- `/czl-blob` 的图片类型也走同一缓存（blob 不可变）。缓存在 `UserCacheDir/czlmail/images`（`core/imgcache`，一图一文件，首行存类型），上限 500MB，读命中刷新修改时间，超限从最旧删到 90%；设置 → 账户「本机缓存」显示占用、可清除。
- 背景图（style url() / background 属性）不经代理，仍直连。
- **沙箱 iframe 不能请求本地路径**：WebView2 154 起，不透明源 iframe 发出的请求不再经过 WebResourceRequested（wry 的 WebView2 自定义协议挂在这个事件上），`/czl-remote`、`/czl-blob` 在正文里会全部裂图且内核收不到请求。清洗时（`deferLocalImages`）把这些图片的 src 换成 `data-czl-img=<下标>`，iframe 报 `ready` 后由父页面（同源，照常拦截）fetch 成 data: 再 postMessage 过去，桥接脚本只收 `data:image/`。代取的地址列表只含清洗器自己生成的地址（cid 内嵌用 WeakSet 标记，不信任邮件里的属性），iframe 无法让父页面取任意地址。
- 打印用无脚本的同源 iframe（`allow-same-origin allow-modals`），远程图片保持屏蔽（`proxyRemote: false`）。
- 壳的导航回调（`src-tauri/src/window.rs` 的 `is_allowed_navigation`）只放行应用自己的源与 `about:srcdoc`：WebKitGTK（Linux）把 iframe 的导航也交给它，正文与打印的 srcdoc iframe 不放行就是空白；WebView2 与 WKWebView 只交主页面的导航。新加 iframe 时地址不在这两类里，Linux 上会被拦。

## 本地路径

壳（`src-tauri/src/scheme.rs`）注册自定义协议 `wails`（Windows 上经 `http://wails.localhost`，其它平台 `wails://wails`；名字与源沿用旧版，localStorage 里按源存的偏好才不丢），界面资源与本地路径同源。`/czl-` 开头的请求（`core/local_http.rs` 的 `is_local_path`）原样交给内核 `LocalHttp::serve`（`core/app/local_paths.rs`），壳不解析路径、不加业务响应头；其余从嵌入资源取，带上按 `tauri.conf.json` 算好的 CSP，并追加前端构建生成的 `csp-srcdoc.json` 里的哈希源（邮件正文 srcdoc iframe 里的桥接脚本靠它放行）。iOS / Android 的原生壳经 `rust-mobile/src/local.rs` 走同一个 `LocalHttp`。所有 `/czl-*` 响应一律带 `Cache-Control: no-store`（各路径背后另有缓存）。

- `/czl-avatar?email=` 头像代理（`core/avatar/service.rs`）：第一轮按优先级并发 Gravatar（`https://i.czl.net/avatar/<sha256>?d=404`）、BIMI 徽标与 DuckDuckGo 图标；都没有时第二轮直连发件方网站（`avatar/site_icon.rs`：`https://域/` 与 `www.`，解析 apple-touch-icon/icon，再退 `/favicon.ico`），DDG 对国内站覆盖很差。直连在拨号时拒绝内网/回环 IP（防 SSRF 与 DNS rebinding），图片类型按内容嗅探。免费邮箱域跳过 BIMI 与图标。响应带 `CSP: sandbox`、`nosniff`。
  - BIMI（`avatar/bimi.rs`）由 `https://i.czl.net/bimi/<发件域>` 提供：服务端查记录、退到可注册域、要求 DMARC reject / quarantine 且作用于全部邮件（头像按地址缓存，不逐封核 DMARC），不校验 VMC。约定 200 为 SVG、404 为确认没有，其它（经 CDN 后出错是 520）一律暂时失败不写负缓存；本机仍只收根元素为 svg 且不含脚本的文档。
  - 负缓存 1 天，网络错误不写负缓存。过期的缓存先返回、后台再拉（同一候选 10 分钟内只拉一次）；排在前面的候选命中就返回，不等后面的。
  - 新邮件到达时 `warm_avatars` 预热发件人头像，只查第一轮（含 BIMI，只访问 i.czl.net），不直连发件方网站（对方会知道邮件送达了一台开着的客户端）。可在菜单关闭。
- `/czl-blob` 附件预览（`serve_blob`）：与应用同源，是安全敏感点。**只允许位图与纯文本内联**（`core/app/attachment.rs` 的 `previewable`），其余强制 `Content-Disposition: attachment`；一律 `nosniff`；内联的带 `CSP: sandbox`。按图片请求时类型以内容为准（只认位图），认不出是图片回 415、不进图片缓存：界面会把 `application/octet-stream` 但文件名是图片的 cid 部件按扩展名猜成图片请求。放行 HTML/SVG 内联等于让附件脚本调用全部内核方法。
- `/czl-contact-photo`（联系人照片，只输出位图）与 `/czl-note-resource`（笔记附件，`core/app/notes_files.rs`）同样 `nosniff`。

## 凭据

凭据**没有明文回落路径**，密钥库不可用时登录失败而不是写文件。
