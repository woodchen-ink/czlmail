// Inspect/pack the original Next static export for a separate audit. Does
// not build, publish or bless it. The native source still requires an
// independently approved, baked manifest digest and native frame proof.
import { createHash } from "node:crypto";
import { lstat, readFile, readdir, writeFile } from "node:fs/promises";
import path from "node:path";

const [directory, sourceSha, output, rustOutput, approvedDigest] = process.argv.slice(2);
if (Boolean(rustOutput) !== Boolean(approvedDigest) || (approvedDigest && !/^[0-9a-f]{64}$/.test(approvedDigest))) {
  throw new Error("Rust output requires the separately audited exact manifest digest");
}
if (!directory || !output || !/^[0-9a-f]{40}$/.test(sourceSha ?? "")) {
  throw new Error("Usage: pack-original-next.mjs <original Next out> <source commit> <manifest output> [<rust source output> <audited digest>]");
}
const root = path.resolve(directory);
const dest = path.resolve(output);
const rustDest = rustOutput ? path.resolve(rustOutput) : null;
if (rustDest && (dest === rustDest || rustDest === root || rustDest.startsWith(root + path.sep))) {
  throw new Error("Rust module output must be unique and outside the export");
}
if (dest === root || dest.startsWith(root + path.sep)) throw new Error("manifest must be stored outside the export");
const read = new Map();
const safe = /^[-._@+A-Za-z0-9]+$/;
let total = 0;

async function scan(dir, prefix = "") {
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    if (!safe.test(entry.name) || entry.name === "." || entry.name === "..") throw new Error("unsupported export path");
    const native = path.join(dir, entry.name);
    const relative = prefix + entry.name;
    const info = await lstat(native);
    if (info.isSymbolicLink()) throw new Error("linked export path");
    if (relative.length > 512) throw new Error("long export path");
    if (info.isDirectory()) { await scan(native, relative + "/"); continue; }
    if (!info.isFile() || read.size >= 20_000) throw new Error("invalid export entry");
    total += info.size;
    if (total > 384 * 1024 * 1024) throw new Error("oversized export");
    const bytes = await readFile(native);
    if (bytes.length !== info.size) throw new Error("export changed while packing");
    const sha = createHash("sha256").update(bytes).digest();
    const scripts = new Set();
    if (relative.endsWith(".html")) {
      if (bytes.length > 4 * 1024 * 1024) throw new Error("oversized document");
      const text = new TextDecoder("utf-8", { fatal: true }).decode(bytes);
      const matcher = /<script\b([^>]*)>([\s\S]*?)<\/script[\t\n\r ]*>/giu;
      let item;
      while ((item = matcher.exec(text)) !== null) {
        const [, attrs, source] = item;
        if (attrs.includes("<") || /on[a-z]+\s*=/i.test(attrs)) throw new Error("unsafe script attributes");
        if (/\bsrc(?:\s*=|\s|$)/i.test(attrs)) continue;
        // The native CSP is built from these exact bytes; review generated
        // script content and require an independently reviewed final pin.
        scripts.add(createHash("sha256").update(source.replace(/\r\n?/g, "\n"), "utf8").digest("base64"));
      }
      if (scripts.size > 64) throw new Error("too many inline bootstrap scripts");
    }
    read.set(relative, { sha, size: bytes.length, inline_scripts: [...scripts].sort() });
  }
}

function words(value) {
  const next = Buffer.alloc(8);
  next.writeBigUInt64BE(BigInt(value));
  return next;
}
if (!(await lstat(root)).isDirectory()) throw new Error("export root is not a directory");
await scan(root);
if (!read.has("index.html") || ![...read.keys()].some(name => name.startsWith("_next/static/") && name.endsWith(".js"))) {
  throw new Error("missing original Next application entry");
}
const manifest = createHash("sha256").update("czlmail-original-export-v1\0").update(sourceSha);
const entries = [];
for (const name of [...read.keys()].sort()) {
  const entry = read.get(name);
  manifest.update(words(name.length)); manifest.update(name);
  manifest.update(words(entry.size)); manifest.update(entry.sha);
  manifest.update(words(entry.inline_scripts.length));
  for (const script of entry.inline_scripts) manifest.update(script);
  entries.push({ path: name, size: entry.size, sha256: entry.sha.toString("hex"), inline_scripts: entry.inline_scripts });
}
const digest = manifest.digest("hex");
if (rustDest && digest !== approvedDigest) throw new Error("original Next bytes do not match independently audited digest");
if (rustDest) {
  const rustBytes = hex => "[" + [...Buffer.from(hex, "hex")].join(",") + "]";
  const rows = entries.map(item => "    EmbeddedAsset { path: " + JSON.stringify(item.path) +
    ", data: include_bytes!(concat!(env!(\"CZL_ORIGINAL_NEXT_OUT\"), \"/\", " + JSON.stringify(item.path) +
    ")), sha256: " + rustBytes(item.sha256) + ", inline_scripts: &" + JSON.stringify(item.inline_scripts) + " },");
  const module = [
    "// Generated only for a separately approved, pinned original Next export.",
    "use crate::original_assets::{BakedPin, EmbeddedAsset};",
    "pub(crate) const PIN: BakedPin = BakedPin { old_source: " + JSON.stringify(sourceSha) +
      ", manifest_sha256: " + rustBytes(digest) + " };",
    "pub(crate) const FILES: &[EmbeddedAsset] = &[", ...rows, "];", "",
  ].join("\n");
  await writeFile(rustDest, module, { flag: "wx", mode: 0o600 });
}
await writeFile(dest, JSON.stringify({ source: sourceSha, sha256: digest, assets: entries }, null, 2) + "\n", { flag: "wx", mode: 0o600 });

