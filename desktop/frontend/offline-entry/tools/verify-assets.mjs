// Trust handoff for a future explicit fixture host. No mount or IPC occurs here.
import { createHash } from "node:crypto";
import { lstatSync, readdirSync, readFileSync, realpathSync } from "node:fs";
import { join, resolve } from "node:path";

const sha = (value) => createHash("sha256").update(value).digest("hex");
const digest = /^[0-9a-f]{64}$/;
const assetSegment = /^[a-zA-Z0-9_.-]+$/;

export function verifyOfflineAssets(root, manifestBytes, expectedManifestSha) {
  return snapshotOfflineAssets(root, manifestBytes, expectedManifestSha).summary;
}

// Build-time handoff only. Consumers must supply a separately reviewed pin,
// never one inferred from an export. Only the exact checked bytes are exposed,
// by copy; no second lookup of mutable disk data after verification.
export function snapshotOfflineAssets(root, manifestBytes, expectedManifestSha) {
  if (!(manifestBytes instanceof Uint8Array) || manifestBytes.length > 2_000_000 ||
      typeof expectedManifestSha !== "string" || !digest.test(expectedManifestSha)) {
    throw new Error("untrusted fixture manifest");
  }
  manifestBytes = Buffer.from(manifestBytes);
  if (sha(manifestBytes) !== expectedManifestSha) throw new Error("untrusted fixture manifest");
  const manifest = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(manifestBytes));
  if (manifest?.mode !== "czlmail-next-fixture-v1" || !Array.isArray(manifest.files) ||
      manifest.files.length > 10_000) throw new Error("invalid fixture manifest");
  const base = resolve(root);
  if (!lstatSync(base).isDirectory() || realpathSync(base) !== base) throw new Error("invalid asset root");

  const actual = new Map();
  let bytes = 0;
  let nodes = 0;
  function walk(path, prefix, depth) {
    if (depth > 12) throw new Error("fixture asset tree too deep");
    for (const name of readdirSync(path)) {
      if (++nodes > 12_000) throw new Error("fixture asset tree exceeds limit");
      if (!assetSegment.test(name) || name === "." || name === "..") throw new Error("invalid fixture asset name");
      const full = join(path, name);
      const rel = prefix + name;
      const stat = lstatSync(full);
      if (stat.isDirectory()) {
        walk(full, rel + "/", depth + 1);
      } else {
        if (!stat.isFile()) throw new Error("invalid fixture asset type");
        bytes += stat.size;
        if (bytes > 100_000_000 || actual.size >= 10_000) throw new Error("fixture assets exceed limit");
        const data = readFileSync(full);
        if (data.length !== stat.size) throw new Error("fixture asset size changed");
        actual.set(rel, { hash: sha(data), data });
      }
    }
  }
  walk(base, "", 0);
  const seen = new Set();
  for (const entry of manifest.files) {
    if (!entry || typeof entry.path !== "string" || typeof entry.sha256 !== "string" ||
        seen.has(entry.path) || actual.get(entry.path)?.hash !== entry.sha256) {
      throw new Error("fixture asset manifest mismatch");
    }
    seen.add(entry.path);
  }
  if (!seen.has("index.html") || ![...seen].some((path) => path.startsWith("_next/static/")) ||
      seen.size !== actual.size) throw new Error("fixture asset set incomplete");
  return Object.freeze({
    summary: Object.freeze({ entry: "index.html", files: seen.size }),
    manifestSha256: expectedManifestSha,
    paths: Object.freeze([...seen].sort()),
    copy(path) {
      const asset = actual.get(path);
      if (!asset) throw new Error("unlisted asset");
      return Buffer.from(asset.data);
    },
  });
}
