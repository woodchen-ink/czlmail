/* eslint-disable @typescript-eslint/no-require-imports -- Build step run by plain node. */
// 邮件正文的 srcdoc iframe 继承主页面的 CSP (Chromium / WebKit 都把 about:srcdoc 的策略容器从父页面继承),
// 正文里的桥接脚本除了满足 iframe 自己的 nonce, 还要被主页面的 script-src 放行。
// 主页面不留 'unsafe-inline', 所以把桥接脚本的 sha256 写进 public/csp-srcdoc.json,
// 桌面壳 (src-tauri/src/scheme.rs) 读它追加到主页面的 script-src。
// 桥接脚本除 nonce 属性外是固定文本, 哈希只随源码变化; dev / build 前都会重新生成。
const crypto = require("node:crypto");
const fs = require("node:fs");
const path = require("node:path");
const ts = require("typescript");

const source = fs.readFileSync(path.join(__dirname, "../components/email-body.tsx"), "utf8");
const ast = ts.createSourceFile("email-body.tsx", source, ts.ScriptTarget.Latest, true);
const fn = ast.statements.find((node) => ts.isFunctionDeclaration(node) && node.name?.text === "bridgeScript");
if (!fn) throw new Error("bridgeScript not found in components/email-body.tsx");
const code = ts.transpileModule(fn.getText(ast), { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText;
const bridgeScript = new Function(`${code}; return bridgeScript;`)();

const nonce = "csp-hash";
const html = bridgeScript(nonce);
const match = /^<script nonce="csp-hash">([\s\S]*)<\/script>$/.exec(html);
if (!match) throw new Error("bridgeScript no longer returns a single <script> element");
const hash = crypto.createHash("sha256").update(match[1], "utf8").digest("base64");

const out = path.join(__dirname, "../public/csp-srcdoc.json");
fs.writeFileSync(out, JSON.stringify({ "script-src": [`'sha256-${hash}'`] }, null, 2) + "\n");
console.log(`csp-srcdoc.json: script-src 'sha256-${hash}'`);
