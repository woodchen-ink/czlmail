import DOMPurify from "dompurify";

import { localOrigin, localUrl } from "@/lib/native-bridge";

/**
 * 邮件正文的消毒与改写。
 *
 * 邮件 HTML 是攻击面最大的一类输入：内容完全由发件人控制，而用户只是「打开一封信」。
 * 这里做三件事，缺一不可：
 *
 *   1. DOMPurify 按允许列表清洗，去掉脚本、事件处理器、危险协议；
 *   2. 远程图片默认拆掉——它们是追踪像素的主要载体，一次加载就等于向发件人确认
 *      「这封信被谁、在什么时候、用什么 IP 打开了」；
 *   3. 链接改写成由宿主拦截的形式，避免在应用内导航。
 *
 * 清洗之后仍然要放进沙箱 iframe，并配 CSP。任何单层防护都可能有洞，
 * 这三层里每一层被绕过时，另外两层还在。
 */

export interface SanitizeResult {
  html: string;
  /** 被拦下的远程图片数量，供界面提示「图片已屏蔽」。 */
  blockedImages: number;
  /**
   * 交给父页面代取的本地图片地址，下标对应 img 的 data-czl-img。
   * 只在 deferLocalImages 时填充。
   */
  images: string[];
}

export interface SanitizeOptions {
  /**
   * 本地路径的图片(远程图片代理、cid 内嵌图片)不写进 src，改由父页面取回后以 data: 交给 iframe。
   * 沙箱 iframe 是不透明源，WebView2 154 起它发出的请求不再经过 WebResourceRequested，
   * 请求本地路径一律失败(图片全裂)；父页面同源，请求照常由 Go 处理。
   */
  deferLocalImages?: boolean;
  /** 远程图片走本地代理 /czl-remote。打印的 iframe 不跑脚本，保持原地址直连。 */
  proxyRemote?: boolean;
  /** 正文纸面的亮暗, 决定被拦下图片的占位图用哪个颜色。 */
  mode?: "light" | "dark";
}

/** 允许直接渲染的 URL 协议。data: 只允许图片，且在 CSP 里另有约束。 */
const SAFE_PROTOCOL = /^(https?:|mailto:|cid:|data:image\/)/i;

/**
 * @param inlineImages cid → 本地预览 URL。邮件自带的内嵌图片（签名 logo、截图）
 *   以 cid: 引用，它们随邮件一起下载、不向外发请求，因此不受远程图片屏蔽约束。
 */
export function sanitizeEmailHtml(
  html: string,
  allowRemoteImages: boolean,
  inlineImages: Record<string, string> = {},
  { deferLocalImages = false, proxyRemote = true, mode = "light" }: SanitizeOptions = {},
): SanitizeResult {
  let blockedImages = 0;
  const images: string[] = [];
  // 换成本地预览地址的 cid 图片。不用属性做标记：邮件可以自带同名属性冒充内嵌图片绕过屏蔽。
  const inlineNodes = new WeakSet<Element>();

  const purify = DOMPurify(window);

  // 必须在属性校验之前改写：DOMPurify 默认不认 cid: 协议，放到 afterSanitize
  // 阶段时 src 已经被当作非法 URL 删掉了。
  purify.addHook("uponSanitizeAttribute", (node, data) => {
    // 下标由这里分配，邮件自带的同名属性不能留：否则可以让父页面替它取任意本地地址。
    if (data.attrName === "data-czl-img" || data.attrName === "data-inline-image") {
      data.keepAttr = false;
      return;
    }
    if (data.attrName !== "src" || !(node instanceof Element) || node.tagName !== "IMG") return;
    const m = /^cid:(.+)$/i.exec(data.attrValue.trim());
    if (!m) return;
    const url = inlineImages[m[1].replace(/^<|>$/g, "").toLowerCase()];
    if (url) {
      data.attrValue = url;
      inlineNodes.add(node);
    }
  });

  purify.addHook("afterSanitizeAttributes", (node) => {
    if (!(node instanceof Element)) return;

    relaxFrozenWidth(node);

    if (node.tagName === "A") {
      rewriteLink(node);
      return;
    }

    if (node.tagName === "IMG") {
      // cid 内嵌图片随邮件下载，不外发请求，不受屏蔽约束。
      let ours = inlineNodes.has(node);
      if (!ours && !allowRemoteImages) {
        if (stripRemoteImage(node, mode)) blockedImages += 1;
      } else if (!ours && proxyRemote) {
        ours = proxyRemoteImage(node);
      }
      // 只代取这里生成的地址；邮件自己写的 /czl-* 相对地址留在 iframe 里，请求不到也无害。
      if (ours && deferLocalImages) deferLocalImage(node, images);
      return;
    }

    // 背景图同样会发出远程请求，是被最常忽略的追踪通道。
    if (!allowRemoteImages) {
      stripRemoteBackground(node);
    }
  });

  const clean = purify.sanitize(hoistDocument(html), {
    // 明确禁掉的结构：表单可以诱导用户提交凭据，iframe 可以嵌任意站点，
    // base 能改变整篇文档里所有相对链接的指向。
    FORBID_TAGS: ["script", "iframe", "object", "embed", "form", "input", "button", "base", "meta"],
    FORBID_ATTR: ["srcset", "ping", "formaction"],
    ALLOW_DATA_ATTR: false,
    // 邮件排版重度依赖 table 与内联样式，保留它们，
    // 隔离交给沙箱 iframe，而不是靠剥掉样式。
    // 自己加的标记属性要显式放行：ALLOW_DATA_ATTR 为 false 时它们会在同一轮里被剥掉。
    ADD_ATTR: ["target", "rel", "data-external-href", "data-blocked-src", "data-email-body", "data-czl-tr", "data-czl-img"],
    WHOLE_DOCUMENT: false,
    // 开头的 <style> 不加这个会被解析进 <head>，随后和 head 一起被丢掉。
    FORCE_BODY: true,
    RETURN_DOM: false,
  });

  purify.removeAllHooks();

  return { html: String(clean), blockedImages, images };
}

/**
 * 把完整 HTML 文档压平成可以放进 body 的片段。
 *
 * DOMPurify 在 WHOLE_DOCUMENT 为 false 时只返回 body 的内容，而营销与通知邮件几乎都把
 * CSS 写在 <head> 的 <style> 里、把底色写在 <body bgcolor> 上——直接清洗会把排版
 * 连同底色一起丢掉，表现为「版式全乱、白底变透明」。这里把 head 里的样式挪到正文开头，
 * 把 body 上的底色与文字色转成外层 div 的内联样式，之后照常走允许列表清洗。
 *
 * DOMParser 生成的是惰性文档：不执行脚本、不加载图片，解析本身不会发出任何请求。
 */
function hoistDocument(html: string): string {
  if (!/<(html|head|body)[\s>]/i.test(html)) return html;

  const doc = new DOMParser().parseFromString(html, "text/html");
  // Outlook (Word) 把整段 CSS 包在 <!-- --> 里。DOMPurify 会丢掉文字里带「<!」的 <style>
  // (防 mXSS 的规则), 于是 p.MsoNormal{margin:0} 与字体全没了: 每行都隔开 1em, 分不清段落。
  // CDO/CDC 在 CSS 里本来就被忽略, 去掉它们不改变样式; 其它带「<」的内容仍照常被丢弃。
  const styles = Array.from(doc.head.querySelectorAll("style"))
    .map((el) => `<style>${(el.textContent ?? "").replace(/<!--|-->/g, "")}</style>`)
    .join("");

  const body = doc.body;
  const css: string[] = [];
  const bg = body.getAttribute("bgcolor");
  if (bg && /^[#a-z0-9]+$/i.test(bg)) css.push(`background-color:${bg}`);
  const text = body.getAttribute("text");
  if (text && /^[#a-z0-9]+$/i.test(text)) css.push(`color:${text}`);
  const inline = body.getAttribute("style");
  if (inline) css.push(inline);
  const background = body.getAttribute("background");

  // 包装节点必须建在 DOMParser 的惰性文档里，并以移动节点而不是 innerHTML 赋值的方式填充：
  // 在应用自己的 document 上建元素再写 innerHTML，<img onerror> 会在应用的源里立即触发。
  const wrapper = doc.createElement("div");
  wrapper.setAttribute("data-email-body", "");
  if (css.length) wrapper.setAttribute("style", css.join(";"));
  if (background) wrapper.setAttribute("background", background);
  while (body.firstChild) wrapper.appendChild(body.firstChild);

  return styles + wrapper.outerHTML;
}

/**
 * 判断邮件是否自带配色。
 *
 * 自带底色或文字色的邮件是按亮色背景设计的，套上暗色主题的浅色字会出现
 * 「白底白字」或「深色表格里深色字」。这类邮件在暗色模式下仍按亮色纸面渲染，
 * 只有纯排版、不设颜色的邮件才跟随暗色。
 */
export function hasOwnColors(html: string): boolean {
  return /\bbgcolor\s*=|background(-color)?\s*:|(^|[\s;"'{])color\s*:/i.test(html);
}

/**
 * 链接改写：href 移到 data 属性上，由沙箱内的桥接脚本拦截并交给宿主打开。
 *
 * 保留原 href 会让点击在 iframe 内部导航，用户会在阅读窗格里看到一个
 * 完整的外部网站——那是钓鱼页面最理想的展示位。
 */
function rewriteLink(node: Element) {
  const href = node.getAttribute("href") ?? "";
  node.removeAttribute("href");

  if (!href || !SAFE_PROTOCOL.test(href)) return;

  node.setAttribute("data-external-href", href);
  node.setAttribute("rel", "noopener noreferrer");
}

/**
 * 还原被冻结的百分比宽度。
 *
 * Apple Mail 回复或转发 HTML 邮件时把每个元素的计算样式写进内联 style, 于是
 * `<table width="100%">` 变成 `<table width="100%" style="width: 2145px">` ——
 * 2145 是发件人当时窗口的宽度。这样的引用比阅读栏宽好几倍, 整封信被缩到看不清。
 * 宽度属性写的是百分比、内联宽度却是像素时, 以百分比为准。
 */
function relaxFrozenWidth(node: Element) {
  const pct = (node.getAttribute("width") ?? "").trim();
  if (!/^\d+(\.\d+)?%$/.test(pct)) return;
  const style = node.getAttribute("style");
  if (!style) return;
  const relaxed = style.replace(/(^|;)(\s*)width\s*:\s*[\d.]+px\s*(?=;|$)/gi, `$1$2width: ${pct}`);
  if (relaxed !== style) node.setAttribute("style", relaxed);
}

/** 返回是否真的拦下了一张远程图片。 */
function stripRemoteImage(node: Element, mode: "light" | "dark"): boolean {
  const src = node.getAttribute("src") ?? "";
  // 内嵌图片（data: 与邮件自带的 cid:）不外发请求，不必拦。
  if (!src || /^(data:|cid:)/i.test(src)) return false;

  const alt = placeholderText(node.getAttribute("alt") ?? "");
  const fit = blockedFit(node);
  node.setAttribute("src", blockedImagePlaceholder(fit === "icon" ? "" : alt, mode));
  node.setAttribute("data-blocked-src", src);
  // 不放进 ADD_ATTR: 邮件自带的同名属性照常被剥掉, 只有这里写的留下。
  node.setAttribute("data-blocked-fit", fit);
  if (alt && !node.hasAttribute("title")) node.setAttribute("title", alt);
  return true;
}

/**
 * 被拦下的图片留多大的框 (样式见 blockedImageCss)。占位 SVG 没有自身尺寸, 不定尺寸时浏览器按 300x150 画。
 * - icon: 邮件没写宽度 (属性与内联样式都没有), 原图多半是小图标, 只留 24px 的图标框, alt 放进提示
 * - row: 写了宽度没写高度 (或 height:auto, 新闻信的常见写法), 高度只留一行
 * - box: 宽高都写了, 照邮件的尺寸留框
 */
type BlockedFit = "icon" | "row" | "box";

function blockedFit(node: Element): BlockedFit {
  const style = node.getAttribute("style") ?? "";
  const sized = (prop: "width" | "height") => {
    const attr = (node.getAttribute(prop) ?? "").trim();
    if (attr && !/^auto$/i.test(attr)) return true;
    // 内联样式里同一属性写多次时最后一次生效; (^|;) 排除 max-width、line-height 之类。
    let value = "";
    for (const m of style.matchAll(new RegExp(`(?:^|;)\\s*${prop}\\s*:([^;]*)`, "gi"))) value = m[1].trim();
    return value !== "" && !/^auto\b/i.test(value);
  };
  if (!sized("width")) return "icon";
  return sized("height") ? "box" : "row";
}

/**
 * alt 文字整理成占位图里的一行字: 合并空白, 按字符截到 200 个。
 * 去掉孤立的代理项 (按 UTF-16 截断会切出半个 emoji, encodeURIComponent 遇到直接抛错, 整个界面白屏)
 * 与 XML 不允许的控制字符 (SVG 解析失败, 又退回裂图)。
 */
function placeholderText(alt: string): string {
  return Array.from(alt.replace(/\s+/g, " ").trim())
    .filter((ch) => {
      const code = ch.codePointAt(0) ?? 0;
      return code >= 0x20 && !(code >= 0xd800 && code <= 0xdfff) && code !== 0xfffe && code !== 0xffff;
    })
    .slice(0, 200)
    .join("");
}

/**
 * 被拦下的远程图片的占位图: 「图片已屏蔽」图标加 alt 文字。
 * 只去掉 src 时浏览器画的是裂图图标, 看起来像邮件坏了(转发的新闻信里视频缩略图全是裂图, 其实只是被屏蔽)。
 * SVG 不带自身尺寸, img 照邮件写的宽高留框; 有文字时图标靠左, 没有时居中。屏蔽远程图片时 CSP 仍放行 data: 图片。
 * 颜色同界面的 muted-foreground: SVG 当图片用时读不到页面的 CSS 变量。
 */
function blockedImagePlaceholder(alt: string, mode: "light" | "dark"): string {
  const text = alt.replace(/[&<>"']/g, (ch) => `&#${ch.charCodeAt(0)};`);
  const color = mode === "dark" ? "#95A0AE" : "#687280";
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg">` +
    `<svg x="${text ? "4" : "50%"}" y="50%" overflow="visible">` +
    `<g transform="translate(${text ? "0" : "-8"},-8) scale(0.6667)" fill="none"` +
    ` stroke="${color}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">` +
    `<path d="M2 2l20 20M10.41 10.41a2 2 0 1 1-2.83-2.83M13.5 13.5L6 21M18 12l3 3"/>` +
    `<path d="M3.59 3.59A1.99 1.99 0 0 0 3 5v14a2 2 0 0 0 2 2h14c.55 0 1.052-.22 1.41-.59M21 15V5a2 2 0 0 0-2-2H9"/>` +
    `</g></svg>` +
    (text
      ? `<text x="26" y="50%" dominant-baseline="central" fill="${color}" font-size="13"` +
        ` font-family="Segoe UI, system-ui, sans-serif">${text}</text>`
      : "") +
    `</svg>`;
  return `data:image/svg+xml,${encodeURIComponent(svg)}`;
}

/**
 * 被拦下的图片的框, 阅读栏与打印共用。边框压过邮件自己的 border:0, 一眼看出是占位;
 * row 的高度要压过本页的 img[width] { height:auto } 与邮件内联的 height:auto, 所以带 !important;
 * icon 不带: 邮件样式表按 class 给的宽高照样生效。
 */
export function blockedImageCss(border: string): string {
  return `img[data-blocked-src] {
    display: inline-block; box-sizing: border-box; min-width: 24px; min-height: 24px;
    vertical-align: middle; border: 1px dashed ${border} !important; border-radius: 4px !important;
  }
  img[data-blocked-fit="row"] { height: 32px !important; }
  img[data-blocked-fit="icon"] { width: 24px; height: 24px; }`;
}

/**
 * 允许加载的远程图片改走本地代理 /czl-remote: 由 Go 下载并存进磁盘缓存,
 * 再次打开同一封邮件不必重新下载。代理只连公网、只返回嗅探得出的图片。
 * http 图片也走代理: CSP 不放行 http, 直连必然裂图, 而不少新闻信至今只写 http 地址。
 * 代理先试同一地址的 https, 不行才退回 http。背景图仍直连。
 */
function proxyRemoteImage(node: Element): boolean {
  const src = (node.getAttribute("src") ?? "").trim();
  if (!/^https?:\/\//i.test(src)) return false;
  node.setAttribute("src", `${localOrigin()}/czl-remote?url=${encodeURIComponent(src)}`);
  return true;
}

/** 本地路径的图片挪到 images 里，src 换成下标，由父页面取回后交给 iframe。 */
function deferLocalImage(node: Element, images: string[]) {
  const src = (node.getAttribute("src") ?? "").trim();
  const origin = localOrigin();
  const local = src.startsWith(origin + "/czl-") ? src.slice(origin.length) : src;
  if (!local.startsWith("/czl-")) return;
  node.removeAttribute("src");
  node.setAttribute("data-czl-img", String(images.length));
  images.push(localUrl(local));
}

function stripRemoteBackground(node: Element) {
  const style = node.getAttribute("style");
  if (style && /url\(/i.test(style)) {
    node.setAttribute("style", style.replace(/url\([^)]*\)/gi, "none"));
  }
  if (node.hasAttribute("background")) {
    node.removeAttribute("background");
  }
}
