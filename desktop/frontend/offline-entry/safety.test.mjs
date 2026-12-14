import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { test } from "node:test";

const read = (relative) => readFileSync(new URL(relative, import.meta.url), "utf8");
const imports = (source) =>
  [...source.matchAll(/^import\s+(?:[\s\S]*?\sfrom\s+)?["']([^"']+)["']/gm)].map((match) => match[1]);

test("offline app root is unregistered and has a closed bootstrap import set", () => {
  assert.equal(existsSync(new URL("../app/offline", import.meta.url)), false);
  const layout = read("./app/layout.tsx");
  const page = read("./app/page.tsx");
  assert.deepEqual(imports(layout), ["react", "./offline.css"]);
  assert.deepEqual(imports(page), ["react", "@/components/ui/button", "@/lib/offline/reader"]);
  assert.deepEqual(imports(read("../components/ui/button.tsx")),
    ["react", "class-variance-authority", "cn", "radix-ui"]);
  assert.deepEqual(imports(read("../lib/offline/reader.ts")), []);
  for (const source of [layout, page, read("./app/offline.css")]) {
    assert.doesNotMatch(source, /nativeBootScript|LocaleProvider|WindowControls|<script\b|<iframe\b|dangerouslySetInnerHTML|https?:|url\s*\(/);
  }
  assert.match(page, /__CZLMAIL_OFFLINE_FIXTURE__/);
  assert.match(page, /if \(!invoke\) \{\s*setStartup\("[^"]*"\);\s*return;/);
  assert.doesNotMatch(page, /window\.(?:go|runtime)|fetch\s*\(/);
});
