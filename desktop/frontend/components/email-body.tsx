"use client";

import { localOrigin } from "@/lib/native-bridge";
import { t } from "@/lib/i18n";
import { useI18n } from "@/components/locale-provider";

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { Copy, ExternalLink, ImageOff, UserCheck } from "lucide-react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { blockedImageCss, hasOwnColors, sanitizeEmailHtml } from "@/lib/sanitize-email";
import { openExternal } from "@/lib/external";
import { zoomStepOf } from "@/components/message-zoom";

interface Props {
  html: string;
  text: string;
  /** 发件人地址，决定远程内容是否默认放行。 */
  senderEmail: string;
  /** 发件人是否已在信任名单（或通讯录）中。 */
  senderTrusted: boolean;
  /** 「始终信任此发件人」的回调。 */
  onTrustSender: (address: string) => void;
  /**
   * 正文用亮色还是暗色渲染，由应用明确给出。
   *
   * 不能让 iframe 自己读 prefers-color-scheme：那是操作系统的主题，而应用主题
   * 可以被用户手动设成与系统相反，结果就是白色应用里嵌一块暗色正文。
   */
  mode: "light" | "dark";
  /** cid → 本地预览 URL，用于显示邮件内嵌图片。 */
  inlineImages?: Record<string, string>;
  /**
   * 已翻译的文字片段 `[片段序号, 译文]`，全量（幂等，丢一次不影响下一次）。
   *
   * 走 postMessage 送进 iframe 原地替换 `[data-czl-tr]`，而不是重新生成 srcDoc：
   * srcDoc 一变整个文档就重载，图片要重新请求一遍，流式翻译时就是一直在闪。
   */
  translated?: [number, string][];
  /** 手动缩放(1 = 100%), 由使用方保存, 见 useMessageZoom。不给则不能手动缩放。 */
  zoom?: number;
  /** 缩放快捷键与 Ctrl+滚轮: 1 放大, -1 缩小, 0 还原。 */
  onZoomStep?: (step: number) => void;
  /**
   * 焦点在正文外时是否响应缩放快捷键。邮件模块切走时只是隐藏不卸载,
   * 不关掉的话在日历、通讯录里按 Ctrl+0 / Ctrl+- 会缩放看不见的邮件并吞掉按键。
   */
  zoomShortcuts?: boolean;
  /**
   * 正文比阅读栏宽(放大了, 或缩到看得清的下限仍放不下)。这时正文按实际宽度显示,
   * 由阅读栏横向滚动, 滚动条在窗口底部始终看得到, 而不是藏在长邮件的末尾。
   */
  onWideChange?: (wide: boolean) => void;
  /**
   * 这份正文的标识 (账号/邮件, 译文另带后缀)。给了就记住上次量出的高度, 再打开时 iframe 直接用它,
   * 不从默认高度起步、等内容量完再撑开 (阅读栏下方的内容会跟着跳一下)。
   */
  layoutKey?: string;
  /** 手机阅读页: 页面本身是纸面色, 亮色正文不再套圆角卡片; 字号 16px, 纯文本用系统字体。 */
  mobile?: boolean;
}

/**
 * 正文高度快照: layoutKey|缩放 → 像素。只用来给外层容器占位 (min-height), iframe 本身仍从默认高度起步:
 * 直接把 iframe 设成上次的高度, 版式跟随视口 (100vh) 的邮件会被它撑开, 每打开一次多 16px。
 */
const MAX_HEIGHTS = 300;
const heights = new Map<string, number>();

function rememberHeight(key: string, h: number) {
  heights.delete(key);
  heights.set(key, h);
  if (heights.size > MAX_HEIGHTS) heights.delete(heights.keys().next().value!);
}

/** 同一版式(文档 + 正文栏宽 + 缩放)里 iframe 宽度的变化: 只加宽、最多加宽几次。 */
type WidthRun = { key: string; width: number; grows: number };
const MAX_WIDTH_GROWS = 3;

/**
 * 正文比阅读栏宽时 iframe 跟着加宽, 而加宽会改变邮件自己的视口: 响应式邮件(FedEx 追踪通知)
 * 窄时是手机版、比阅读栏宽, 加宽到 600px 以上切成桌面版、缩小后又放得下, 再缩回去又是手机版……
 * 正文在两种版式之间来回闪。同一版式里只加宽不缩回(停在放得下的那个宽度), 加宽次数也有上限,
 * 防止跟着视口一起变宽的内容(vw)无限撑大; 换文档、正文栏宽或缩放时重新计算。
 */
function nextContentWidth(run: WidthRun, key: string, want: number): WidthRun {
  if (run.key !== key) return { key, width: want, grows: want ? 1 : 0 };
  if (want <= run.width || run.grows >= MAX_WIDTH_GROWS) return run;
  return { key, width: want, grows: run.grows + 1 };
}

function isEditable(target: EventTarget | null): boolean {
  const el = target instanceof HTMLElement ? target : null;
  return !!el && (el.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName));
}

/**
 * 邮件正文渲染。
 *
 * 正文放进沙箱 iframe，而不是直接插进应用的 DOM：邮件排版重度依赖内联样式与
 * table，为了正确显示必须保留它们，而保留样式就意味着邮件的 CSS 能影响到应用
 * 自身的界面。iframe 是唯一能同时做到「样式生效」与「样式不外溢」的办法。
 *
 * sandbox 给了 allow-scripts 但**没有** allow-same-origin，这是关键的一对：
 * 没有 same-origin，iframe 处于一个独立的不透明源，拿不到父页面的 DOM、
 * localStorage 与 cookie。脚本能跑，但跑在一个与应用完全隔离的盒子里。
 */
export function EmailBody({
  html,
  text,
  senderEmail,
  senderTrusted,
  onTrustSender,
  mode: requestedMode,
  inlineImages,
  translated,
  zoom = 1,
  onZoomStep,
  zoomShortcuts = false,
  onWideChange,
  layoutKey,
  mobile = false,
}: Props) {
  useI18n();
  // 自带配色的邮件在暗色主题下仍用亮色纸面，见 hasOwnColors。
  const mode = requestedMode === "dark" && html && hasOwnColors(html) ? "light" : requestedMode;

  // 暗色界面里的亮色正文在手机上也要那张白纸。
  const framed = mode === "light" && !(mobile && requestedMode === "light" && !document.documentElement.classList.contains("dark"));

  // 本次阅读临时放行。与「永久信任」分开：多数时候用户只是想看这一封,
  // 把这个动作等同于永久信任会让信任名单迅速失去意义。
  const [allowOnce, setAllowOnce] = useState(false);
  const allowImages = senderTrusted || allowOnce;

  const frameRef = useRef<HTMLIFrameElement>(null);
  const heightKey = layoutKey ? `${layoutKey}|${zoom}` : "";
  const [height, setHeight] = useState(320);
  // 第一次量出高度前占住上次的高度, 阅读栏下方的内容不跟着跳; 量出来就放开。
  const [reserve, setReserve] = useState(() => (heightKey && heights.get(heightKey)) || 0);
  // 消息处理只挂一次, 经 ref 取最新的 key (切换译文、缩放会变)。
  const heightKeyRef = useRef(heightKey);
  useEffect(() => {
    heightKeyRef.current = heightKey;
  }, [heightKey]);
  // 正文实际需要的宽度; 不比阅读栏宽时为 0, iframe 跟着容器宽。
  const [contentWidth, setContentWidth] = useState(0);
  // 见 nextContentWidth; docRunRef 每换一次文档加一, 作为版式的一部分。
  const widthRunRef = useRef<WidthRun>({ key: "", width: 0, grows: 0 });
  const docRunRef = useRef(0);
  const rootRef = useRef<HTMLDivElement>(null);
  // 正文文字折行的宽度(阅读栏里的正文栏)。
  const viewRef = useRef(0);
  // 固定宽度的版式最多能用多宽: 正文栏两侧的空白也算上(全屏时正文栏居中, 左右各留一大块)。
  const wideRef2 = useRef(0);
  // 正文栏左右离阅读栏边缘还有多少空白, 宽版式先往这里伸, 伸不下才横向滚动。
  // col = 正文栏宽(含纸面内边距)。
  const [space, setSpace] = useState({ left: 0, right: 0, col: 0 });
  const zoomRef = useRef(zoom);
  const stepRef = useRef(onZoomStep);
  const wideRef = useRef(onWideChange);
  useLayoutEffect(() => {
    stepRef.current = onZoomStep;
    wideRef.current = onWideChange;
  });
  // 正文里链接的右键菜单。坐标是相对应用视口的，由 iframe 上报的坐标加上 iframe 自身位置得到。
  const [linkMenu, setLinkMenu] = useState<{ url: string; x: number; y: number } | null>(null);

  // 切换邮件时重置临时放行，否则上一封的决定会带到下一封陌生发件人身上。
  useEffect(() => {
    setAllowOnce(false);
  }, [html, text, senderEmail]);

  // 每次渲染换一个 nonce：CSP 只放行带该 nonce 的脚本。
  // 这样即使消毒器漏掉了一个 <script>，浏览器仍会拒绝执行它。
  const nonce = useMemo(() => cryptoNonce(), [html, allowImages, mode]);

  const { doc, blockedImages, images } = useMemo(() => {
    if (!html) {
      return { doc: plainTextDocument(text, nonce, mode, mobile), blockedImages: 0, images: [] };
    }
    const result = sanitizeEmailHtml(html, allowImages, inlineImages, { deferLocalImages: true, mode });
    return {
      doc: htmlDocument(result.html, nonce, allowImages, mode, mobile),
      blockedImages: result.blockedImages,
      images: result.images,
    };
  }, [html, text, allowImages, nonce, mode, inlineImages, mobile]);

  // 桥接脚本就绪之前发的补丁会丢在半路，先攒着，等 iframe 报到再发。
  // 换了文档(新 srcDoc)要重新握手，这里用 ref 记状态：置成 state 会在 effect 里
  // 触发一轮额外渲染，而这件事本来就只是和 iframe 这个外部系统对齐。
  const readyRef = useRef(false);
  const pendingRef = useRef<[number, string][] | null>(null);

  // 正文里的本地图片由这里取回再交给 iframe(原因见 SanitizeOptions.deferLocalImages)。
  // 地址列表来自清洗结果而不是 iframe 的请求，iframe 只能拿到已经放行的图片。
  const imagesRef = useRef<string[]>([]);
  // 列表随文档(新 srcDoc)一起变，新 iframe 挂载后才报到，effect 先于它执行。
  useLayoutEffect(() => {
    imagesRef.current = images;
  }, [images]);
  const imageRunRef = useRef(0);

  const sendImages = () => {
    const run = ++imageRunRef.current;
    const list = imagesRef.current;
    list.forEach((url, index) => {
      loadImageData(url)
        .then((src) => {
          // 期间换了文档(切邮件、放行图片)就不再往旧 iframe 里送。
          if (run !== imageRunRef.current || !src) return;
          frameRef.current?.contentWindow?.postMessage({ type: "czl-image", index, src }, "*");
        })
        .catch(() => {});
    });
  };

  const sendZoom = (value: number) => {
    frameRef.current?.contentWindow?.postMessage({ type: "czl-zoom", value }, "*");
  };
  // 阅读栏给正文的宽度。iframe 变宽以后它自己的视口不再是阅读栏, 缩放按这个宽度算。
  const sendView = () => {
    frameRef.current?.contentWindow?.postMessage(
      { type: "czl-view", width: wideRef2.current, text: viewRef.current },
      "*",
    );
  };

  useEffect(() => {
    zoomRef.current = zoom;
    if (readyRef.current) sendZoom(zoom);
  }, [zoom]);

  // 纸面有 p-4 内边距(亮色), 正文可用宽度 = 外层宽度 - 内边距。
  const padding = framed ? 32 : 0;
  // 比正文栏宽时纸面的宽度与左移量: 先占左右两侧的空白(左右各一半, 右边不够再多占左边),
  // 两侧都用完还放不下, 才交给阅读栏横向滚动。
  const columnWidth = space.col;
  const cardWidth = contentWidth ? contentWidth + padding : 0;
  const excess = Math.max(cardWidth - columnWidth, 0);
  const shift = Math.min(space.left, Math.max(excess / 2, excess - space.right));
  const scrolls = cardWidth > 0 && excess - shift > space.right + 1;

  useEffect(() => {
    wideRef.current?.(scrolls);
  }, [scrolls]);
  useEffect(() => () => wideRef.current?.(false), []);

  useLayoutEffect(() => {
    const root = rootRef.current;
    if (!root) return;
    // 阅读栏本身(滚动容器), 正文栏两侧的空白相对它来量。
    const pane = root.closest<HTMLElement>("[data-slot=scroll-area]");
    // 离阅读栏边缘至少留这么多。
    const GUTTER = 16;
    const measure = () => {
      const text = Math.max(root.clientWidth - padding, 0);
      let left = 0;
      let right = 0;
      if (pane) {
        const offset = root.getBoundingClientRect().left - pane.getBoundingClientRect().left + pane.scrollLeft;
        left = Math.max(Math.floor(offset - GUTTER), 0);
        right = Math.max(Math.floor(pane.clientWidth - offset - root.clientWidth - GUTTER), 0);
      }
      const col = root.clientWidth;
      setSpace((s) => (s.left === left && s.right === right && s.col === col ? s : { left, right, col }));
      const wide = text + left + right;
      if (text === viewRef.current && wide === wideRef2.current) return;
      viewRef.current = text;
      wideRef2.current = wide;
      if (readyRef.current) sendView();
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(root);
    if (pane) ro.observe(pane);
    return () => ro.disconnect();
  }, [padding]);

  // 焦点在应用里(不在正文里)时的缩放快捷键; 正文里的按键由 iframe 上报。
  useEffect(() => {
    if (!zoomShortcuts) return;
    function onKey(e: KeyboardEvent) {
      if (!stepRef.current || e.defaultPrevented || isEditable(e.target)) return;
      // 对话框、菜单打开时按键属于它们。
      if (e.target instanceof Element && e.target.closest("[role=dialog], [role=menu]")) return;
      const step = zoomStepOf(e);
      if (step === null) return;
      e.preventDefault();
      stepRef.current(step);
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [zoomShortcuts]);

  const sendTranslated = (items: [number, string][]) => {
    frameRef.current?.contentWindow?.postMessage({ type: "czl-translate", items }, "*");
  };

  // 换了文档(新 srcDoc)就要重新握手。下面那个 effect 依赖里带上 doc，
  // 于是新文档挂载后会把当前译文重新排进队列，等 iframe 报到再发。
  useEffect(() => {
    readyRef.current = false;
    pendingRef.current = null;
    docRunRef.current++;
  }, [doc]);

  useEffect(() => {
    if (!translated?.length) return;
    if (!readyRef.current) {
      pendingRef.current = translated;
      return;
    }
    sendTranslated(translated);
  }, [translated, doc]);

  // 沙箱内的桥接脚本通过 postMessage 上报链接点击与内容高度。
  // 消息一律当作不可信输入校验：源必须是本 iframe，类型与字段必须完全匹配。
  useEffect(() => {
    function onMessage(event: MessageEvent) {
      if (event.source !== frameRef.current?.contentWindow) return;

      const data = event.data as unknown;
      if (typeof data !== "object" || data === null) return;

      const msg = data as {
        type?: unknown;
        url?: unknown;
        height?: unknown;
        width?: unknown;
        x?: unknown;
        y?: unknown;
        step?: unknown;
      };

      if (msg.type === "ready") {
        readyRef.current = true;
        if (viewRef.current) sendView();
        sendZoom(zoomRef.current);
        sendImages();
        const queued = pendingRef.current;
        pendingRef.current = null;
        if (queued?.length) sendTranslated(queued);
        return;
      }
      if (msg.type === "zoom" && (msg.step === 1 || msg.step === -1 || msg.step === 0)) {
        stepRef.current?.(msg.step);
        return;
      }
      if (msg.type === "link" && typeof msg.url === "string") {
        openExternal(msg.url);
        return;
      }
      if (
        msg.type === "link-menu" &&
        typeof msg.url === "string" &&
        typeof msg.x === "number" &&
        typeof msg.y === "number"
      ) {
        const rect = frameRef.current?.getBoundingClientRect();
        if (!rect) return;
        setLinkMenu({ url: msg.url, x: rect.left + msg.x, y: rect.top + msg.y });
        return;
      }
      if (msg.type === "height" && typeof msg.height === "number") {
        // 留一点余量，避免因为四舍五入出现一条内部滚动条。
        // 上限只防失控; 长邮件放大到 300% 能有几万像素高, 封顶太低会在正文里多出一条滚动条。
        const h = Math.min(Math.max(msg.height + 16, 120), 200000);
        setHeight(h);
        setReserve(0);
        if (heightKeyRef.current) rememberHeight(heightKeyRef.current, h);
        if (typeof msg.width === "number") {
          const view = viewRef.current;
          const want = view && msg.width > view + 1 ? Math.min(Math.ceil(msg.width), 20000) : 0;
          const key = `${docRunRef.current}|${view}|${wideRef2.current}|${zoomRef.current}`;
          widthRunRef.current = nextContentWidth(widthRunRef.current, key, want);
          setContentWidth(widthRunRef.current.width);
        }
      }
    }

    window.addEventListener("message", onMessage);
    return () => window.removeEventListener("message", onMessage);
  }, []);

  return (
    <div ref={rootRef} className="flex flex-col gap-3">
      {blockedImages > 0 && !allowImages && (
        <div className="border-border bg-secondary flex flex-wrap items-center gap-3 rounded-md border px-3 py-2.5">
          <ImageOff className="text-muted-foreground size-4 shrink-0" />
          <div className="min-w-48 flex-1">
            <p className="text-sm font-medium">{t("已屏蔽{0}张远程图片", blockedImages)}</p>
            <p className="text-muted-foreground text-xs">
              {t("加载后发件人会得知你打开邮件的时间与网络位置")}</p>
          </div>
          <div className="flex shrink-0 gap-2">
            <Button size="sm" variant="secondary" onClick={() => setAllowOnce(true)}>
              {t("加载图片")}</Button>
            {senderEmail && (
              <Button
                size="sm"
                variant="outline"
                onClick={() => onTrustSender(senderEmail)}
              >
                <UserCheck className="size-3.5" />
                {t("始终信任此发件人")}</Button>
            )}
          </div>
        </div>
      )}

      {/* 亮色正文放进白底圆角容器：应用是暗色时，它看起来是一张纸，而不是一块刺眼的洞。 */}
      <div
        className={
          (framed
            ? "bg-paper overflow-hidden rounded-md p-4"
            : "overflow-hidden rounded-md") + (contentWidth ? " w-max min-w-full" : "")
        }
        style={shift || reserve ? { ...(shift ? { marginLeft: -shift } : {}), ...(reserve ? { minHeight: reserve + padding } : {}) } : undefined}
      >
        <iframe
          ref={frameRef}
          title={t("邮件正文")}
          key={nonce}
          srcDoc={doc}
          sandbox="allow-scripts"
          className="block w-full border-0 bg-transparent"
          // iframe 里的 prefers-color-scheme 取自 iframe 元素自己的 color-scheme，
          // 不写就继承应用根上的 dark：邮件自带的暗色 @media 会在亮色纸面上生效。
          style={{ height, colorScheme: mode, ...(contentWidth ? { width: contentWidth } : {}) }}
        />
      </div>

      <DropdownMenu open={linkMenu !== null} onOpenChange={(open) => !open && setLinkMenu(null)}>
        {/* 菜单锚点：放在右键位置的零尺寸元素。 */}
        <DropdownMenuTrigger asChild>
          <span
            aria-hidden
            className="pointer-events-none fixed size-0"
            style={{ left: linkMenu?.x ?? 0, top: linkMenu?.y ?? 0 }}
          />
        </DropdownMenuTrigger>
        <DropdownMenuContent align="start" className="w-auto max-w-80">
          {linkMenu && (
            <>
              <DropdownMenuItem onSelect={() => openExternal(linkMenu.url)}>
                <ExternalLink />
                {t("在浏览器中打开")}</DropdownMenuItem>
              <DropdownMenuItem onSelect={() => copyLink(linkMenu.url)}>
                <Copy />
                {isMailto(linkMenu.url) ? t("复制邮箱地址") : t("复制链接")}
              </DropdownMenuItem>
            </>
          )}
        </DropdownMenuContent>
      </DropdownMenu>
    </div>
  );
}

function isMailto(url: string): boolean {
  return /^mailto:/i.test(url);
}

/** 复制链接；mailto: 只复制地址部分，那才是用户想要的东西。 */
async function copyLink(url: string) {
  const text = isMailto(url) ? decodeURIComponent(url.slice(7).split("?")[0]) : url;
  try {
    await navigator.clipboard.writeText(text);
    toast.success(isMailto(url) ? t("已复制邮箱地址") : t("已复制链接"));
  } catch {
    toast.error(t("复制失败"));
  }
}

/** 沙箱内的桥接脚本：上报高度、拦截链接点击与右键、把父窗口送来的译文写进对应的片段。 */
// 取回的图片按地址留一份，切回同一封邮件、放行图片后重渲染时不再重复读取。
// 远程图片代理背后有磁盘缓存，这里只是省掉 data: 编码，条数封顶即可。
const imageDataCache = new Map<string, Promise<string>>();
const IMAGE_DATA_CACHE_MAX = 200;

function loadImageData(url: string): Promise<string> {
  const hit = imageDataCache.get(url);
  if (hit) return hit;
  const p = fetch(url)
    .then((res) => (res.ok ? res.blob() : Promise.reject(new Error(String(res.status)))))
    .then(
      (blob) =>
        new Promise<string>((resolve, reject) => {
          const reader = new FileReader();
          reader.onload = () => resolve(typeof reader.result === "string" ? reader.result : "");
          reader.onerror = () => reject(reader.error);
          reader.readAsDataURL(blob);
        }),
    );
  // 失败的不留，下次打开重新取。
  p.catch(() => imageDataCache.delete(url));
  imageDataCache.set(url, p);
  if (imageDataCache.size > IMAGE_DATA_CACHE_MAX) {
    imageDataCache.delete(imageDataCache.keys().next().value as string);
  }
  return p;
}

function bridgeScript(nonce: string): string {
  return `<script nonce="${nonce}">
(function () {
  // 版式高度跟随视口的邮件(height:100%、100vh): 见 report。
  // lastH/lastView/lastZoom 是上一次量到的 body 底边(未取整)、视口高与 body 的缩放;
  // baseView 是本文档第一次量高度时的视口高, vpRatio 是内容跟着视口变高的比例(相对 body 的缩放), 0 = 还没发现跟随。
  var lastH = 0, lastView = 0, lastZoom = 0, baseView = 0, vpRatio = 0;
  // body 当前的缩放(自动缩小 × 用户缩放), 由 fit 写入。
  var bodyZoom = 1;
  // 固定宽度的版式(600~800px 的 table)比阅读栏宽时按比例缩小, 不用拉宽窗口或横向滚动。
  // 只缩放比阅读栏宽的那一块, 不缩整个 body: 回复里引用了一封宽新闻信时,
  // 上面的回复文字保持原大, 只有引用部分变小。
  // 用 zoom 而不是 transform: zoom 参与排版, scrollHeight 直接是缩放后的高度。
  // 每次先还原再量自然宽度, 阅读栏变宽后能缩回原大; 结果不变时 ResizeObserver 不会再触发, 不会循环。
  // 缩小以字看得清为限: 这一块里大部分文字缩完至少 READABLE_PX, 到下限后保留横向滚动。
  var READABLE_PX = 11, MIN_ZOOM = 0.5;
  var zoomed = [];
  // 图片放大后的最小宽度(见 fit 末尾): [img, 原 minWidth, 原 height], 每次重算前还原。
  var sized = [];
  // 被 max-width:100% 压窄的图片(见 unsqueeze): [img, 原 maxWidth, 原 height], 每次重算前还原。
  var squeezed = [];
  // 用户手动缩放(Ctrl+滚轮、Ctrl+加减), 由父页面送来, 乘在自动缩放之上。
  var userZoom = 1;
  // 阅读栏给正文的宽度, 由父页面送来。正文比阅读栏宽时 iframe 会跟着变宽,
  // 那时 iframe 自己的视口已经不是阅读栏, 不能再拿它算。
  var parentView = 0, parentText = 0;
  // 比阅读栏宽的部分交给阅读栏横向滚动, iframe 里不出现自己的横向滚动条。
  document.documentElement.style.overflowX = "hidden";
  // 邮件模板会给 html/body 设 height:100%，把正文盒子锁成 iframe 的视口高。
  // 阅读栏负责纵向滚动，这两个外层盒子必须随内容撑开；不改邮件内部元素的高度。
  document.documentElement.style.setProperty("height", "auto", "important");
  if (document.body) document.body.style.setProperty("height", "auto", "important");
  var fontCache = new WeakMap();
  // 这一块里大部分文字的字号: 按字数加权的中位数, 页脚小字和大标题都不左右结果。
  function mainFontSize(el) {
    if (fontCache.has(el)) return fontCache.get(el);
    var sizes = {}, total = 0;
    var w = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    for (var t = w.nextNode(); t; t = w.nextNode()) {
      var p = t.parentElement;
      if (!p || p.nodeName === "STYLE" || p.nodeName === "SCRIPT") continue;
      var n = t.nodeValue.replace(/\\s+/g, "").length;
      if (!n) continue;
      var px = parseFloat(getComputedStyle(p).fontSize) || 0;
      if (!px) continue;
      sizes[px] = (sizes[px] || 0) + n;
      total += n;
    }
    var keys = Object.keys(sizes).map(Number).sort(function (a, b) { return a - b; });
    var acc = 0, size = 0;
    for (var i = 0; i < keys.length; i++) {
      acc += sizes[keys[i]];
      if (acc * 2 >= total) { size = keys[i]; break; }
    }
    fontCache.set(el, size);
    return size;
  }
  // 这一块最多能缩到多小; 没有文字(纯图片)时只受 MIN_ZOOM 限制。
  function minZoom(el) {
    var px = mainFontSize(el);
    return px ? Math.min(1, Math.max(MIN_ZOOM, READABLE_PX / px)) : MIN_ZOOM;
  }
  var found = false;
  // 正文实际伸到多宽(视口坐标): 只往内容溢出的元素里找, 和 shrink 一样。
  function extent(el) {
    var right = el.getBoundingClientRect().right;
    if (el.scrollWidth <= el.clientWidth + 1 || getComputedStyle(el).overflowX !== "visible") return right;
    for (var c = el.firstElementChild; c; c = c.nextElementSibling) {
      var cr = c.getBoundingClientRect();
      right = Math.max(right, cr.right);
      if (c.scrollWidth > c.clientWidth + 1) right = Math.max(right, extent(c));
    }
    return right;
  }
  function shrink(el, view) {
    for (var c = el.firstElementChild; c; c = c.nextElementSibling) {
      var r = c.getBoundingClientRect();
      // 自己没超出阅读栏时, 只有内容溢出且没被裁掉(overflow: visible)才往里找。
      if (r.right <= view + 1 &&
          (c.scrollWidth <= c.clientWidth + 1 || getComputedStyle(c).overflowX !== "visible")) continue;
      var avail = view - Math.max(r.left, 0);
      if (c.offsetWidth > avail + 1 && avail > 0) {
        found = true;
        var z = Math.max(avail / c.offsetWidth, minZoom(c));
        if (z < 0.999) {
          c.style.zoom = String(z);
          zoomed.push(c);
        }
      } else {
        shrink(c, view);
      }
    }
  }
  function fit() {
    var root = document.documentElement, body = document.body;
    if (!body) return;
    for (var i = 0; i < zoomed.length; i++) zoomed[i].style.zoom = "";
    zoomed = [];
    for (var k = 0; k < sized.length; k++) {
      sized[k][0].style.minWidth = sized[k][1];
      sized[k][0].style.height = sized[k][2];
    }
    sized = [];
    for (var s = 0; s < squeezed.length; s++) {
      squeezed[s][0].style.maxWidth = squeezed[s][1];
      squeezed[s][0].style.height = squeezed[s][2];
    }
    squeezed = [];
    found = false;
    // 缩放的模型: 先按 100% 排版(body 宽 = 正文栏), 比阅读栏还宽的固定版式按阅读栏缩小
    // (不小于看得清的下限), 再整体乘上用户缩放。
    // 放大时正文栏跟着变宽, 像放大镜一样整页变大、每行字数不变; 宽到整个阅读栏后按阅读栏重新折行,
    // 与浏览器缩放一样。固定宽度的版式放大后比阅读栏宽, 由阅读栏横向滚动。
    var view = parentView || root.clientWidth;
    var col = Math.min(parentText || view, view);
    var target = userZoom >= 1 ? Math.min(col * userZoom, view) : col;
    body.style.zoom = "";
    body.style.display = "flow-root";
    body.style.width = col + "px";
    unsqueeze(body, col, view);
    var auto = 1;
    var w = extent(body);
    if (view > 0 && w > view + 1) {
      shrink(body, view);
      // 找不到具体是哪一块撑宽的(比如不换行的长文字直接在 body 里), 照旧整体缩小。
      if (!found) auto = Math.max(view / w, minZoom(body));
    }
    // 放大后按阅读栏重新折行时, 宽度跟着容器走的图片(width:100%)会随容器变窄,
    // 放得越大图越小。先记下 100% 时的宽度, 放大后至少保持这个宽度(按比例跟文字一起变大),
    // 最多到阅读栏右边缘。
    var natural = [];
    if (userZoom > 1 && target < col * userZoom - 1) {
      var imgs = body.getElementsByTagName("img");
      for (var n = 0; n < imgs.length; n++) {
        var im = imgs[n], iw = im.getBoundingClientRect().width;
        if (iw < 24 || inZoomed(im)) continue;
        natural.push([im, iw]);
      }
    }
    var total = auto * userZoom;
    bodyZoom = total;
    // zoom 也作用在 body 自己的宽度上, 宽度要换算回缩放前的值。
    body.style.width = target / total + "px";
    if (Math.abs(total - 1) > 0.001) body.style.zoom = String(total);
    if (natural.length) {
      var left0 = body.getBoundingClientRect().left;
      for (var q = 0; q < natural.length; q++) {
        var img = natural[q][0], r = img.getBoundingClientRect();
        var cur = r.width / total;
        var room = (view - (r.left - left0)) / total;
        var min = Math.min(natural[q][1], room);
        if (min > cur + 0.5) {
          // 记下邮件自己写的值, 下次重算时还原。
          sized.push([img, img.style.minWidth, img.style.height]);
          img.style.minWidth = min + "px";
          // 写死的 height 属性会把图拉变形; 已经知道原始比例的图改成按宽度算高。
          if (img.naturalWidth) img.style.height = "auto";
        }
      }
    }
  }
  // 表格单元格按 width 属性定宽, max-width:100% 的图片不会把单元格撑开, 只会被压窄;
  // 邮件写死的 height(Outlook 签名: style="width:1.5in;height:1.5in")不变, 图就被拉变形。
  // Outlook 让图片撑开单元格。放得进正文栏的图片照此不压缩; 放不下的仍然压窄, 但高度按比例跟着变。
  // 只管本页样式的 max-width:100% 压窄的图: 邮件自己写了 max-width(如 width:100%;max-width:600px)的照它的意思,
  // 否则宽阅读栏里会被放大。放开后正文比原来更宽、伸出阅读栏(窄栏里并排的几张图)时全部退回压窄, 只修比例。
  function unsqueeze(body, col, view) {
    var all = body.getElementsByTagName("img"), imgs = [], now = [], prev = [], free = [], lifted = [], i, im;
    for (i = 0; i < all.length; i++) {
      if (!all[i].style.maxWidth && getComputedStyle(all[i]).maxWidth === "100%") imgs.push(all[i]);
    }
    if (!imgs.length) return;
    var before = extent(body);
    for (i = 0; i < imgs.length; i++) now.push(imgs[i].getBoundingClientRect().width);
    for (i = 0; i < imgs.length; i++) {
      prev.push(imgs[i].style.maxWidth);
      imgs[i].style.maxWidth = "none";
    }
    for (i = 0; i < imgs.length; i++) free.push(imgs[i].getBoundingClientRect().width);
    for (i = 0; i < imgs.length; i++) {
      im = imgs[i];
      if (free[i] <= now[i] + 0.5) {
        im.style.maxWidth = prev[i];
        continue;
      }
      squeezed.push([im, prev[i], im.style.height]);
      if (free[i] > col + 0.5) squeezeBack(im, prev[i]);
      else lifted.push([im, prev[i]]);
    }
    if (lifted.length && extent(body) > Math.max(before, view) + 1) {
      for (i = 0; i < lifted.length; i++) squeezeBack(lifted[i][0], lifted[i][1]);
    }
  }
  // 压窄的图高度按比例跟着变; 不知道原始比例(没加载、也没写宽高属性)时不动高度。
  function squeezeBack(im, maxWidth) {
    im.style.maxWidth = maxWidth;
    if (im.naturalWidth || (im.getAttribute("width") && im.getAttribute("height"))) im.style.height = "auto";
  }
  function inZoomed(el) {
    for (var i = 0; i < zoomed.length; i++) if (zoomed[i].contains(el)) return true;
    return false;
  }
  function report() {
    fit();
    // 量 body 自己的高度, 不用 documentElement.scrollHeight: 后者至少是视口高,
    // 缩小或折行变短以后报不出更小的值, iframe 只会变高不会变矮。
    // body 是 flow-root: 浮动与首尾 margin 都算在它里面。
    var body = document.body;
    var bottom = body ? body.getBoundingClientRect().bottom + (window.scrollY || 0) : 0;
    var view = window.innerHeight;
    if (!baseView) baseView = view;
    // 版式高度跟随视口(height:100%、100vh)的邮件: iframe 变高后内容也跟着变高, 照实上报就会无限增长。
    // 跟随的比例是正文的缩放: 100% 时内容与视口等量变高; 放大到 125% 时视口每高 1px 内容高 1.25px,
    // 缩到 80% 时只高 0.8px(宽版式里缩小的那一块还要乘上它自己的 zoom)。只比较"内容 - 视口"的差值,
    // 一缩放就认不出来, 放大后 iframe 一直长到上限。
    // 同一缩放下视口变了、内容的变化正好是视口变化乘上其中一个比例, 就认定版式跟随视口。
    // 之后上报的高度一律折算回本文档第一次量高度时的视口(baseView): 这个值与 iframe 现在多高无关,
    // 上报后不会再变; 缩放来回切换也回到同一个高度, 不会越切越高。
    // 认定只是推断: 几张一样高的图先后加载完, 内容也会连着两次增高同样多, 与跟随视口分不出来。
    // 所以认定之后每次视口再变都核对一遍(视口变化由 resize 触发上报, 见脚本末尾), 内容没有照比例跟着变就撤销,
    // 按实际高度上报。视口只差一两个像素时不下结论: 取整造成的 1px 来回正好落在容差里。
    if (lastView && view !== lastView && bodyZoom === lastZoom) {
      var grew = bottom - lastH, moved = (view - lastView) * bodyZoom;
      if (vpRatio) {
        if (Math.abs(grew - moved * vpRatio) > 1) vpRatio = 0;
      } else {
        var factors = [1];
        for (var z = 0; z < zoomed.length; z++) factors.push(parseFloat(zoomed[z].style.zoom) || 1);
        for (var f = 0; f < factors.length; f++) {
          if (Math.abs(moved * factors[f]) >= 4 && Math.abs(grew - moved * factors[f]) <= 1) {
            vpRatio = factors[f];
            break;
          }
        }
      }
    }
    lastH = bottom;
    lastView = view;
    lastZoom = bodyZoom;
    if (vpRatio) bottom -= (view - baseView) * bodyZoom * vpRatio;
    var h = Math.max(Math.ceil(bottom), 0);
    parent.postMessage({ type: "height", height: h, width: body ? extent(body) : 0 }, "*");
  }
  document.addEventListener("click", function (e) {
    var a = e.target && e.target.closest ? e.target.closest("a[data-external-href]") : null;
    if (!a) return;
    e.preventDefault();
    parent.postMessage({ type: "link", url: a.getAttribute("data-external-href") }, "*");
  });
  // 链接上右键: 交给父窗口弹出应用自己的菜单(打开 / 复制链接)。
  document.addEventListener("contextmenu", function (e) {
    var a = e.target && e.target.closest ? e.target.closest("a[data-external-href]") : null;
    if (!a) return;
    e.preventDefault();
    parent.postMessage({
      type: "link-menu",
      url: a.getAttribute("data-external-href"),
      x: e.clientX,
      y: e.clientY
    }, "*");
  });
  // 父窗口代取的本地图片(见 sanitize 的 deferLocalImages): 只接受 data:image/, 按下标写回 src。
  window.addEventListener("message", function (e) {
    if (e.source !== parent) return;
    var d = e.data;
    if (!d || d.type !== "czl-image" || typeof d.src !== "string" || d.src.indexOf("data:image/") !== 0) return;
    var imgs = document.querySelectorAll('img[data-czl-img="' + Number(d.index) + '"]');
    for (var i = 0; i < imgs.length; i++) imgs[i].src = d.src;
  });
  // 手动缩放: 按键与滚轮只上报方向, 档位由父页面决定, 再把结果送回来。
  // 触控板捏合也是 Ctrl+滚轮, 只是每次的量很小, 攒够一格再算一步。
  var wheelAcc = 0;
  window.addEventListener("wheel", function (e) {
    if (!e.ctrlKey) return;
    e.preventDefault();
    wheelAcc += e.deltaY;
    if (Math.abs(wheelAcc) < 50) return;
    parent.postMessage({ type: "zoom", step: wheelAcc < 0 ? 1 : -1 }, "*");
    wheelAcc = 0;
  }, { passive: false });
  document.addEventListener("keydown", function (e) {
    if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
    var step = e.key === "+" || e.key === "=" ? 1 : e.key === "-" ? -1
      : e.key === "0" || e.code === "Digit0" || e.code === "Numpad0" ? 0 : null;
    if (step === null) return;
    e.preventDefault();
    parent.postMessage({ type: "zoom", step: step }, "*");
  });
  window.addEventListener("message", function (e) {
    if (e.source !== parent) return;
    var d = e.data;
    if (!d || d.type !== "czl-zoom" || typeof d.value !== "number" || !(d.value >= 0.25 && d.value <= 5)) return;
    if (d.value === userZoom) return;
    userZoom = d.value;
    report();
  });
  window.addEventListener("message", function (e) {
    if (e.source !== parent) return;
    var d = e.data;
    if (!d || d.type !== "czl-view" || typeof d.width !== "number" || !(d.width > 0)) return;
    var text = typeof d.text === "number" && d.text > 0 ? d.text : d.width;
    if (d.width === parentView && text === parentText) return;
    parentView = d.width;
    parentText = text;
    report();
  });
  // 父窗口送来的译文: 按 data-czl-tr 找到片段, 只写 textContent(不解析 HTML)。
  var marks = null;
  window.addEventListener("message", function (e) {
    if (e.source !== parent) return;
    var d = e.data;
    if (!d || d.type !== "czl-translate" || !d.items || !d.items.length) return;
    if (!marks) {
      marks = {};
      var all = document.querySelectorAll("[data-czl-tr]");
      for (var i = 0; i < all.length; i++) marks[all[i].getAttribute("data-czl-tr")] = all[i];
    }
    for (var k = 0; k < d.items.length; k++) {
      var it = d.items[k];
      if (!it || typeof it[1] !== "string") continue;
      var el = marks[String(it[0])];
      if (el && el.textContent !== it[1]) el.textContent = it[1];
    }
    report();
  });
  // 预览摘要(preheader)没闭合时整封正文都落进它的 display:none 里, 显示一片空白
  // (实测 Sendy 模板把 "$12.88" 里的 "$1" 当成替换, 吞掉了 </div>)。
  // 正文绝大部分文字都看不见时, 把装着大半文字、又含版式元素的隐藏元素放出来;
  // 真正的摘要只有一句话, 占不到一半, 照旧隐藏。可能嵌套几层, 逐层放出。
  // 字数不算 <style> 与 <script>: 消毒时 head 里的样式挪进了正文, 本脚本也在 body 里,
  // 两者的文字比邮件正文还多, 算进去就永远到不了"大半"。
  function textLen(root) {
    var n = 0, w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    for (var t = w.nextNode(); t; t = w.nextNode()) {
      var tag = t.parentNode && t.parentNode.nodeName;
      if (tag === "STYLE" || tag === "SCRIPT") continue;
      n += t.nodeValue.replace(/\\s+/g, "").length;
    }
    return n;
  }
  function revealSwallowedBody() {
    var body = document.body;
    if (!body) return;
    var total = textLen(body);
    if (total < 200) return;
    for (var round = 0; round < 5; round++) {
      if ((body.innerText || "").replace(/\\s+/g, "").length > total * 0.2) return;
      var found = null, all = body.querySelectorAll("*");
      for (var i = 0; i < all.length && !found; i++) {
        var el = all[i];
        if (getComputedStyle(el).display !== "none") continue;
        if (textLen(el) < total * 0.5) continue;
        if (el.querySelector("table, img, p, a")) found = el;
      }
      if (!found) return;
      var s = found.style;
      s.setProperty("display", "block", "important");
      s.setProperty("visibility", "visible", "important");
      s.setProperty("opacity", "1", "important");
      s.setProperty("height", "auto", "important");
      s.setProperty("max-height", "none", "important");
      s.setProperty("width", "auto", "important");
      s.setProperty("overflow", "visible", "important");
      s.setProperty("color", "inherit", "important");
      s.setProperty("font-size", "inherit", "important");
      s.setProperty("line-height", "inherit", "important");
      // 它自己直接带的文字是摘要残句, 仍然藏起来。
      for (var n = found.firstChild; n; n = n.nextSibling) {
        if (n.nodeType !== 3 || !n.nodeValue.trim()) continue;
        var wrap = document.createElement("span");
        wrap.style.setProperty("display", "none", "important");
        found.insertBefore(wrap, n);
        wrap.appendChild(n);
        n = wrap;
      }
    }
  }
  // "铺满整页背景"的模板(HP 新闻信的 background-fixer)把整封正文包在
  // position:absolute; top:0; bottom:0 的 table 里。绝对定位的盒子不占 body 的高度,
  // 量出来只有它上面那行"看不清请点这里", iframe 只剩一百多像素高, 正文在 iframe 里自己滚动。
  // Gmail 与 Outlook 都不认 position, 发件人按它们排的版就是文档流里的样子, 这里照样放回文档流。
  // 只放装着大半正文、又只能相对视口定位(往上没有定位或 transform 的祖先)的盒子;
  // 定位在某个容器里的角标、移出屏幕的摘要(只有一句话)照旧。外层放回后里层可能也只剩视口可依, 按文档顺序逐个判断。
  function unpinPageBoxes() {
    var body = document.body;
    if (!body) return;
    var total = textLen(body), all = body.querySelectorAll("*");
    for (var i = 0; i < all.length; i++) {
      var el = all[i], s = getComputedStyle(el);
      if (s.position !== "absolute" && s.position !== "fixed") continue;
      if (s.visibility === "hidden" || s.display === "none" || s.opacity === "0") continue;
      // 移出屏幕或缩成一个点的盒子是有意藏起来的(预览摘要、给读屏软件的文字), 放回文档流反而露出来:
      // 正文全是图片的邮件里, 摘要那一句话就占了全部文字的大半。
      // 按样式判断而不量盒子: 脚本运行时正文还没排版, 量出来都是 0。
      var left = parseFloat(s.left), top = parseFloat(s.top), width = parseFloat(s.width), height = parseFloat(s.height);
      if (left <= -100 || top <= -100 || width <= 2 || height <= 2 || s.clip !== "auto" || s.clipPath !== "none") continue;
      var anchored = true;
      for (var p = el.parentElement; p && p !== body && anchored; p = p.parentElement) {
        var ps = getComputedStyle(p);
        if (ps.position !== "static" || ps.transform !== "none") anchored = false;
      }
      if (!anchored) continue;
      var most = total ? textLen(el) * 2 >= total : !!el.querySelector("table, img");
      if (most) el.style.setProperty("position", "static", "important");
    }
  }
  revealSwallowedBody();
  unpinPageBoxes();
  window.addEventListener("load", report);
  // 视口高度变了也量一次: documentElement 的高度不随视口变, 下面的 ResizeObserver 不会触发,
  // 而 report 要靠它核对"版式跟随视口"的认定。高度没变时父窗口收到的是同一个值, 不会循环。
  window.addEventListener("resize", report);
  parent.postMessage({ type: "ready" }, "*");
  // 图片加载完成会改变高度，需要再报一次。
  new ResizeObserver(report).observe(document.documentElement);
  report();
})();
</script>`;
}

/**
 * CSP 是消毒之外的第二道闸。
 *
 * default-src 'none' 意味着除了显式放行的，任何子资源请求都不会发出——
 * 包括字体、媒体、以及 fetch。img-src 在屏蔽状态下只留 data:，
 * 使得任何漏网的远程图片 URL 也无法真正发起请求。
 */
function contentSecurityPolicy(nonce: string, allowImages: boolean): string {
  // 沙箱 iframe 是不透明源，'self' 匹配不到应用本身，内嵌图片的本地路径要写明源。
  const local = typeof window === "undefined" ? "" : ` ${localOrigin()}`;
  const img = allowImages ? `img-src https: data:${local};` : `img-src data:${local};`;
  return [
    "default-src 'none';",
    img,
    "style-src 'unsafe-inline';",
    `script-src 'nonce-${nonce}';`,
    "form-action 'none';",
    "frame-ancestors 'none';",
    "base-uri 'none';",
  ].join(" ");
}

/** 正文的前景与链接色。与 globals.css 的 token 取值保持一致。 */
function palette(mode: "light" | "dark") {
  return mode === "dark"
    ? { scheme: "dark", text: "#D5DCE5", link: "#7B90BF", border: "#253042" }
    : { scheme: "light", text: "#10131A", link: "#4B669A", border: "#D5DCE5" };
}

function htmlDocument(
  body: string,
  nonce: string,
  allowImages: boolean,
  mode: "light" | "dark",
  mobile: boolean,
): string {
  const c = palette(mode);
  return `<!doctype html><html><head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${contentSecurityPolicy(nonce, allowImages)}">
<style nonce="${nonce}">
  :root { color-scheme: ${c.scheme}; }
  html, body { margin: 0; padding: 0; background: transparent; }
  /* 关掉 iOS 的文字自动放大: 桥接脚本把宽版式缩小后它会放大其中的字, 字号一变又触发重新缩放,
     两者来回切换, 正文一直闪(FedEx 追踪通知)。邮件自己多半写在 <body style> 上, 清洗时随 body 丢掉了。 */
  html { -webkit-text-size-adjust: 100%; text-size-adjust: 100%; }
  body {
    font: ${mobile ? "16px" : "14px"}/1.5 system-ui, -apple-system, "Segoe UI", "Microsoft YaHei", sans-serif;
    color: ${c.text};
    /* 只用 break-word：anywhere 与 word-break 会把表格单元格的最小宽度算成一个字符，
       多栏版式被挤成一列一个字。 */
    overflow-wrap: break-word;
  }
  img { max-width: 100%; }
  /* 仅对被 max-width 压缩的图片保持比例，不覆盖邮件自己写的 height。 */
  img[width] { height: auto; }
  pre { white-space: pre-wrap; }
  a { color: ${c.link}; }
  /* href 已被清洗移到 data 属性上，浏览器不再把它当链接，手形光标要自己补。 */
  a[data-external-href] { cursor: pointer; }
  /* 被拦下的图片留一个占位，否则排版会塌陷，用户也看不出这里原本有图。 */
  ${blockedImageCss(c.border)}
</style>
</head><body>${body}${bridgeScript(nonce)}</body></html>`;
}

/** 纯文本正文：保留换行与空格，但仍然走同一套沙箱。 */
function plainTextDocument(text: string, nonce: string, mode: "light" | "dark", mobile: boolean): string {
  const c = palette(mode);

  return `<!doctype html><html><head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${contentSecurityPolicy(nonce, false)}">
<style nonce="${nonce}">
  :root { color-scheme: ${c.scheme}; }
  html, body { margin: 0; padding: 0; background: transparent; }
  html { -webkit-text-size-adjust: 100%; text-size-adjust: 100%; }
  pre {
    margin: 0;
    font: ${mobile ? "16px/1.55 system-ui, -apple-system, sans-serif" : '14px/1.7 ui-monospace, "Cascadia Code", Menlo, monospace'};
    white-space: pre-wrap; word-break: break-word;
    color: ${c.text};
  }
  a { color: ${c.link}; }
  a[data-external-href] { cursor: pointer; }
</style>
</head><body><pre>${linkifyText(text)}</pre>${bridgeScript(nonce)}</body></html>`;
}

/** 纯文本里的网址转成链接。href 只留给桥接脚本用的 data 属性，点击一律交给系统浏览器。 */
function linkifyText(text: string): string {
  const escape = (s: string) =>
    s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

  // 结尾的标点通常是句子的而不是地址的，回退掉；成对的右括号留给下面单独判断。
  const url = /\b(?:https?:\/\/|www\.)[^\s<>"'`]+/gi;

  let out = "";
  let last = 0;
  for (const m of text.matchAll(url)) {
    const at = m.index ?? 0;
    let raw = m[0];
    const trailing = raw.match(/[.,;:!?'"]+$/);
    if (trailing) raw = raw.slice(0, -trailing[0].length);
    while (raw.endsWith(")") && (raw.match(/\(/g)?.length ?? 0) < (raw.match(/\)/g)?.length ?? 0)) {
      raw = raw.slice(0, -1);
    }
    if (!raw) continue;

    const href = raw.startsWith("www.") ? `https://${raw}` : raw;
    out += escape(text.slice(last, at));
    out += `<a href="#" data-external-href="${escape(href)}">${escape(raw)}</a>`;
    last = at + raw.length;
  }
  out += escape(text.slice(last));
  return out;
}

function cryptoNonce(): string {
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}
