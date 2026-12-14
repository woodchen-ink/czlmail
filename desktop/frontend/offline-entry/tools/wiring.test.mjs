import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, symlinkSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { stageOfflineInput } from "./prepare.mjs";
import { verifyOfflineAssets, snapshotOfflineAssets } from "./verify-assets.mjs";

const sha = (value) => createHash("sha256").update(value).digest("hex");
const scratch = () => mkdtempSync(join(tmpdir(), "czlmail-export-contract-"));

test("only isolated app and original locked inputs are staged", () => {
  const root = scratch();
  try {
    const staged = stageOfflineInput(join(root, "stage"));
    for (const name of ["package.json","pnpm-lock.yaml","pnpm-workspace.yaml"]) {
      assert.deepEqual(readFileSync(join(staged,name)), readFileSync(new URL("../../"+name,import.meta.url)));
    }
    assert.match(readFileSync(join(staged,"app/layout.tsx"),"utf8"), /function OfflineRoot/);
    assert.throws(() => stageOfflineInput(staged), /EEXIST/);
    const prod = JSON.parse(readFileSync(new URL("../../tsconfig.json",import.meta.url)));
    assert.ok(prod.exclude.includes("offline-entry"));
  } finally { rmSync(root,{recursive:true,force:true}); }
});

test("asset handoff rejects wrong digest, altered or extra leaf, and symbolic link", () => {
  const root = scratch();
  try {
    mkdirSync(join(root,"_next/static"),{recursive:true});
    const assets = {"index.html":"fixture only","_next/static/chunk.js":"demo"};
    for (const [path, value] of Object.entries(assets)) writeFileSync(join(root,path),value);
    const manifest = Buffer.from(JSON.stringify({
      mode:"czlmail-next-fixture-v1",files:Object.entries(assets).map(([path,value]) => ({path,sha256:sha(value)})),
    }));
    const pin = sha(manifest);
    assert.deepEqual(verifyOfflineAssets(root,manifest,pin),{entry:"index.html",files:2});
    assert.throws(() => verifyOfflineAssets(root,manifest,"0".repeat(64)),/untrusted/);
    const snapshot = snapshotOfflineAssets(root,manifest,pin);
    assert.deepEqual(snapshot.paths, ["_next/static/chunk.js", "index.html"]);
    assert.throws(() => snapshot.copy("../index.html"), /unlisted/);
    snapshot.copy("index.html").fill(0);
    writeFileSync(join(root,"index.html"),"modified");
    assert.equal(snapshot.copy("index.html").toString(), "fixture only");
    assert.throws(() => verifyOfflineAssets(root,manifest,pin),/mismatch/);
    writeFileSync(join(root,"index.html"),assets["index.html"]);
    writeFileSync(join(root,"extra"),"extra");
    assert.throws(() => verifyOfflineAssets(root,manifest,pin),/incomplete/);
    rmSync(join(root,"extra"));
    symlinkSync("index.html",join(root,"linked"));
    assert.throws(() => verifyOfflineAssets(root,manifest,pin),/type/);
  } finally { rmSync(root,{recursive:true,force:true}); }
});
