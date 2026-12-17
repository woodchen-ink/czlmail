/* eslint-disable @typescript-eslint/no-require-imports -- Standalone Chromium regression. */
const assert = require("node:assert/strict");
const { spawn } = require("node:child_process");
const http = require("node:http");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const ts = require("typescript");

const chrome = process.env.CHROME_BIN || ["C:/Program Files/Google/Chrome/Application/chrome.exe",
  "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe", "/usr/bin/chromium", "/usr/bin/google-chrome",
].find((file) => fs.existsSync(file));
assert.ok(chrome, "Set CHROME_BIN to a Chromium executable");

// Use the production document generator without starting the React app or the desktop shell.
const source = fs.readFileSync(process.env.EMAIL_BODY_SOURCE || path.join(__dirname, "email-body.tsx"), "utf8");
const ast = ts.createSourceFile("email-body.tsx", source, ts.ScriptTarget.Latest, true);
const names = new Set(["htmlDocument", "bridgeScript", "contentSecurityPolicy", "palette", "nextContentWidth", "MAX_WIDTH_GROWS"]);
const helpers = ast.statements.filter((node) => (ts.isFunctionDeclaration(node) && names.has(node.name?.text)) ||
  (ts.isVariableStatement(node) && node.declarationList.declarations.some((d) => names.has(d.name.getText(ast)))));
const compile = (code) => ts.transpileModule(code, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText;
const json = (value) => JSON.stringify(value).replaceAll("<", "\\u003c");

// 图片撑开单元格 (bridgeScript 的 unsqueeze): [名称, iframe 宽, 正文, 期望的各图尺寸]。
// 这几项要读 iframe 里的排版, 用不带 sandbox 的 iframe 跑, 只在默认用例里检查。
const svg = (w, h) => "data:image/svg+xml;base64," + Buffer.from(
  `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}"><rect width="${w}" height="${h}"/></svg>`).toString("base64");
const imageCases = [
  // Outlook 签名: 单元格 width=100, 图片 150x150 写在内联样式里; 应撑开单元格而不是被压成 100x150。
  ["outlook signature", 680, `<table><tr><td width="100" style="padding:0"><img width="150" height="150"
    style="width:1.5666in;height:1.5666in" src="${svg(150, 150)}"></td><td>Name<br>Title</td></tr></table>`, ["150x150"]],
  // 邮件自己写了 max-width 的照它的意思, 宽阅读栏里不放大。
  ["own max-width", 900, `<table width="100%" cellpadding="0"><tr><td><img width="600"
    style="display:block;width:100%;max-width:600px;height:auto" src="${svg(600, 300)}"></td></tr></table>`, ["600x300"]],
  // 窄栏里并排的图: 放开会把表格撑出阅读栏, 仍然压窄, 高度按比例。
  ["side by side in a narrow pane", 360, `<table width="100%" cellpadding="0"><tr>
    <td width="50%"><img width="300" height="200" src="${svg(300, 200)}"></td>
    <td width="50%"><img width="300" height="200" src="${svg(300, 200)}"></td></tr></table>`, ["177x118", "177x118"]],
  // 比正文栏宽的签名图: 仍按单元格压窄, 高度按比例 (不是 100x150)。
  ["signature wider than the pane", 120, `<table><tr><td width="100" style="padding:0"><img width="150" height="150"
    style="width:150px;height:150px" src="${svg(150, 150)}"></td></tr></table>`, ["100x100"]],
];

// 被屏蔽的远程图片: 占位图要真的加载出来(不是裂图)。写了宽高的照比例留框(边框算在宽度里, 高多 1px);
// 写了宽度没写高度的只占一行; 宽度都没写的 (图标) 只留 24px 的图标框, 不按 SVG 默认的 300 宽画;
// 内联样式写的高度不被压成一行。alt 截断处切开 emoji、带控制字符时不能抛错或变回裂图。
const blockedMail = `<a href="https://example.com/video"><img alt="Play the video" width="584"
  style="display:block;width:100%;max-width:584px;height:auto" src="https://example.com/thumb.jpg"></a>
  <img width="300" height="150" src="http://example.com/banner.png"><img width="1" height="1" src="https://example.com/p.gif">
  <img alt="Facebook" src="https://example.com/fb.png"><img style="width:300px;height:100px" src="https://example.com/hero.jpg">
  <img width="200" title="emoji" alt="${"a".repeat(199)}\u{1F600} more" src="https://example.com/e.png">
  <img width="100" alt="bad\u0001char" src="https://example.com/c.png">`;
const blockedSizes = ["584x32 Play the video", "300x151", "24x24", "24x24 Facebook", "300x100", "200x32 emoji", "100x32 badchar"];

// 整封正文包在只相对视口定位的 table 里 (HP 新闻信的 background-fixer: position:absolute; top:0; bottom:0),
// 要按正文撑开 iframe, 不能只量到上面那一行; 移出屏幕的摘要只有一句话, 照旧不占高度。
const pinnedMail = `<div style="position:absolute;left:-9999px;width:1px">Short preview</div><p style="margin:0">View online</p>
  <table class="background-fixer" width="100%" style="position:absolute;top:0;bottom:0;left:0;right:0"><tr><td style="padding:0">
    <div style="height:900px">The whole newsletter body sits in this table</div></td></tr></table>`;

// 版式高度跟随视口(min-height:100vh)的邮件放大、缩小: iframe 在每个缩放下都要停住(再等一轮也不变),
// 不能每次上报都再高 25%; 回到 100% 时回到原来的高度。
const viewportMail = `<div style="min-height:100vh;background:#eee"><div style="height:200px">Hero</div></div>`;

// 正文全是图片的邮件: 移出屏幕的摘要占了全部文字, 仍然不能放回文档流(1px 宽的一列字会把正文撑高几千像素)。
const hiddenPreviewMail = `<div style="position:absolute;left:-9999px;width:1px">${"Preview text that only screen readers and inbox previews should see. ".repeat(4)}</div>
  <div style="height:200px;background:#eee"></div>`;

// 内容分几次增高同样多(几张一样高的图先后加载完): 与"跟随视口"分不出来, 但最后要按实际高度显示,
// 不能停在被折算过的高度上。
const steppedMail = `<style>@keyframes grow { from { height: 100px } to { height: 500px } }</style>
  <div style="height:500px;background:#eee;animation:grow 1.2s steps(4, jump-none) both"></div>`;

// Outlook 发出的 HTML 骨架: 样式表整段包在注释记号里。
const outlookMail = `<html><head><style><!--
p.MsoNormal, li.MsoNormal {margin:0cm; font-size:11.0pt; font-family:"Calibri",sans-serif;}
--></style></head><body lang="CS"><div class="WordSection1"><p class="MsoNormal">Dobrý den,<o:p></o:p></p>
<p class="MsoNormal"><o:p>&nbsp;</o:p></p><p class="MsoNormal">děkuji.<o:p></o:p></p></div></body></html>`;

// iOS 文字自动放大与桥接脚本的缩放来回切换, 正文会一直闪; 文档必须自己关掉它。
for (const doc of ["htmlDocument", "plainTextDocument"]) {
  const fn = ast.statements.find((node) => ts.isFunctionDeclaration(node) && node.name?.text === doc);
  assert.match(fn.getText(ast), /html \{ -webkit-text-size-adjust: 100%; text-size-adjust: 100%; \}/, doc);
}

async function main() {
  const fixture = process.argv[2];
  const mail = fixture ? fs.readFileSync(fixture, "utf8") : `<style>html, body { height: 100%; }</style>
    <table style="border-spacing:0;width:100%"><tr><td style="padding:0">
      <div style="height:560px">Notification</div><div style="height:40px">Footer</div>
    </td></tr></table>`;
  const sanitizer = compile(fs.readFileSync(path.join(__dirname, "../lib/sanitize-email.ts"), "utf8")
    .replace(/^import .*;$/gm, "").replace(/\bexport /g, ""));
  let finish;
  const result = new Promise((resolve) => { finish = resolve; });
  const server = http.createServer(async (req, res) => {
    if (req.method === "POST" && req.url === "/result") {
      let data = "";
      for await (const part of req) data += part;
      res.end();
      finish(JSON.parse(data));
    } else if (req.url === "/purify.js") {
      res.setHeader("Content-Type", "text/javascript");
      res.end(fs.readFileSync(path.join(path.dirname(require.resolve("dompurify")), "purify.js")));
    } else {
      res.setHeader("Content-Type", "text/html; charset=utf-8");
      res.end(`<!doctype html><script src="/purify.js"></script><body><script>
        const localOrigin = () => location.origin;
        ${compile(helpers.map((node) => node.getText(ast)).join("\n")).replaceAll("</script>", "<\\/script>")}
        ${sanitizer}
        const raw = ${json(mail)};
        const frame = document.createElement('iframe');
        frame.width = '680';
        frame.height = '320';
        frame.setAttribute('sandbox', 'allow-scripts');
        let height;
        window.addEventListener('message', (event) => {
          if (event.source !== frame.contentWindow || event.data.type !== 'height') return;
          height = event.data.height;
          frame.height = Math.max(120, height + 16);
        });
        const clean = ${fixture ? "sanitizeEmailHtml(raw, false).html" : "raw"};
        frame.srcdoc = htmlDocument(clean, 'regression', false, 'light');
        document.body.append(frame);
        const settle = () => new Promise((resolve) => setTimeout(resolve, 300));
        (async () => {
          await settle();
          const normal = height;
          frame.contentWindow.postMessage({ type: 'czl-zoom', value: 1.25 }, '*');
          await settle();
          const zoomed = height;
          frame.contentWindow.postMessage({ type: 'czl-zoom', value: 1 }, '*');
          await settle();
          const heights = [normal, zoomed, height];
          const images = [];
          for (const [name, width, html] of ${fixture ? "[]" : json(imageCases)}) {
            const f = document.createElement('iframe');
            f.width = String(width);
            f.height = '400';
            f.srcdoc = htmlDocument(html, 'regression', true, 'light');
            document.body.append(f);
            await settle();
            const sizes = [...f.contentDocument.images].map((img) => {
              const r = img.getBoundingClientRect();
              return Math.round(r.width) + 'x' + Math.round(r.height);
            });
            images.push([name, sizes]);
            f.remove();
          }
          const blocked = sanitizeEmailHtml(${json(blockedMail)}, false);
          const bf = document.createElement('iframe');
          bf.width = '680';
          bf.height = '400';
          bf.srcdoc = htmlDocument(blocked.html, 'regression', false, 'light');
          document.body.append(bf);
          await settle();
          const blockedImages = [blocked.blockedImages, ...[...bf.contentDocument.images].map((img) => {
            const r = img.getBoundingClientRect();
            const loaded = img.complete && img.naturalWidth > 0 && img.src.startsWith('data:image/svg+xml,');
            return Math.round(r.width) + 'x' + Math.round(r.height) + (loaded ? '' : ' broken') + (img.title ? ' ' + img.title : '');
          })];
          bf.remove();
          // 跟着视口变宽的正文(vw): 父页面按上报的宽度加宽 iframe, 加宽又让正文更宽。
          // 加宽次数有上限, 不能一路撑到上限 20000 (iPhone 上表现为正文一直闪)。
          const gf = document.createElement('iframe');
          gf.setAttribute('sandbox', 'allow-scripts');
          gf.style.width = '360px';
          gf.style.height = '400px';
          let run = { key: '', width: 0, grows: 0 }, widths = [];
          const onGrow = (event) => {
            if (event.source !== gf.contentWindow) return;
            if (event.data.type === 'ready') gf.contentWindow.postMessage({ type: 'czl-view', width: 360, text: 360 }, '*');
            if (event.data.type !== 'height') return;
            run = nextContentWidth(run, 'k', event.data.width > 361 ? Math.ceil(event.data.width) : 0);
            gf.style.width = (run.width || 360) + 'px';
            widths.push(run.width);
          };
          window.addEventListener('message', onGrow);
          gf.srcdoc = htmlDocument('<div style="width:calc(100vw + 200px);font-size:14px">wide text that cannot be shrunk below a readable size</div>', 'regression', false, 'light');
          document.body.append(gf);
          await settle();
          await settle();
          window.removeEventListener('message', onGrow);
          gf.remove();
          const growth = [...new Set(widths.filter(Boolean))];
          const pf = document.createElement('iframe');
          pf.setAttribute('sandbox', 'allow-scripts');
          pf.style.width = '680px';
          pf.style.height = '320px';
          let pinned = 0;
          const onPinned = (event) => {
            if (event.source !== pf.contentWindow || event.data.type !== 'height') return;
            pinned = event.data.height;
            pf.style.height = Math.max(120, pinned + 16) + 'px';
          };
          window.addEventListener('message', onPinned);
          pf.srcdoc = htmlDocument(sanitizeEmailHtml(${json(pinnedMail)}, false).html, 'regression', false, 'light');
          // 放在最前面: 排在上面那个 iframe 下方就落到无头窗口外, 屏幕外的跨源 iframe 不跑 ResizeObserver, 结果时有时无。
          document.body.prepend(pf);
          await settle();
          window.removeEventListener('message', onPinned);
          pf.remove();
          const vf = document.createElement('iframe');
          vf.setAttribute('sandbox', 'allow-scripts');
          vf.style.width = '680px';
          vf.style.height = '320px';
          const onViewport = (event) => {
            if (event.source !== vf.contentWindow || event.data.type !== 'height') return;
            vf.style.height = Math.max(120, event.data.height + 16) + 'px';
          };
          window.addEventListener('message', onViewport);
          vf.srcdoc = htmlDocument(${json(viewportMail)}, 'regression', false, 'light');
          document.body.prepend(vf);
          await settle();
          const viewport = [vf.style.height];
          for (const value of [1.25, 0.8, 1.5, 1]) {
            vf.contentWindow.postMessage({ type: 'czl-zoom', value }, '*');
            await settle();
            const first = vf.style.height;
            await settle();
            viewport.push(first === vf.style.height ? first : first + '->' + vf.style.height);
          }
          window.removeEventListener('message', onViewport);
          vf.remove();
          const extra = [];
          for (const html of [${json(hiddenPreviewMail)}, ${json(steppedMail)}]) {
            const ef = document.createElement('iframe');
            ef.setAttribute('sandbox', 'allow-scripts');
            ef.style.width = '680px';
            ef.style.height = '320px';
            const onExtra = (event) => {
              if (event.source !== ef.contentWindow || event.data.type !== 'height') return;
              ef.style.height = Math.max(120, event.data.height + 16) + 'px';
            };
            window.addEventListener('message', onExtra);
            ef.srcdoc = htmlDocument(html, 'regression', false, 'light');
            document.body.prepend(ef);
            for (let i = 0; i < 8; i++) await settle();
            extra.push(ef.style.height);
            window.removeEventListener('message', onExtra);
            ef.remove();
          }
          // Outlook (Word) 把样式表包在 <!-- --> 里: 清洗后规则要留下, 否则 MsoNormal 段落都多出 1em 间距。
          const outlook = sanitizeEmailHtml(${json(outlookMail)}, false).html;
          await fetch('/result', { method: 'POST', body: JSON.stringify({ heights, images, outlook, blockedImages, growth, pinned, viewport, extra }) });
        })();
      </script>`);
    }
  });
  const dir = fs.mkdtempSync(path.join(process.env.CZL_TEMP || os.tmpdir(), "mail-browser-"));
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const child = spawn(chrome, ["--headless", "--disable-gpu", "--disable-background-networking", "--no-first-run",
    `--user-data-dir=${dir}`, `http://127.0.0.1:${server.address().port}`], { stdio: "ignore" });
  let timer;
  try {
    const { heights, images, outlook, blockedImages, growth, pinned, viewport, extra } = await Promise.race([result, new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error("Timed out waiting for Chromium")), 25000);
      child.once("error", reject);
    })]);
    if (fixture) {
      assert.ok(heights[0] > 336 && heights[1] > heights[0] && heights[2] === heights[0], JSON.stringify(heights));
    } else {
      assert.deepEqual(heights, [600, 750, 600]);
      assert.deepEqual(images, imageCases.map(([name, , , sizes]) => [name, sizes]));
      assert.deepEqual(blockedImages, [blockedSizes.length, ...blockedSizes]);
      assert.ok(growth.length >= 1 && growth.length <= 3, "iframe kept widening: " + JSON.stringify(growth));
      assert.equal(pinned, 925, "body pinned to the viewport was not measured");
      assert.deepEqual(viewport, ["336px", "416px", "272px", "496px", "336px"], "viewport-sized body at 100/125/80/150/100%");
      assert.deepEqual(extra, ["216px", "516px"], "off-screen preview was revealed, or stepped growth was mistaken for a viewport-sized body");
    }
    assert.match(outlook, /p\.MsoNormal[^{]*\{[^}]*margin:\s*0cm/, "Outlook style rules were dropped");
    assert.doesNotMatch(outlook, /<!--|-->/);
    console.log("Email body heights (normal, enlarged, restored):", heights.join(", "));
    for (const [name, sizes] of images) console.log(`Images (${name}):`, sizes.join(", "));
    if (blockedImages) console.log("Blocked images:", blockedImages.join(", "));
    if (growth) console.log("Viewport-driven widths:", growth.join(", "));
    if (pinned) console.log("Body pinned to the viewport:", pinned);
    if (viewport) console.log("Viewport-sized body (100, 125, 80, 150, 100%):", viewport.join(", "));
  } finally {
    clearTimeout(timer);
    server.close();
    if (child.pid && child.exitCode === null) {
      const exited = new Promise((resolve) => child.once("exit", resolve));
      child.kill();
      await exited;
    }
    fs.rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
  }
}
main().catch((error) => { console.error(error); process.exitCode = 1; });
