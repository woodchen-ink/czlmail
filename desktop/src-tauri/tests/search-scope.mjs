// Run with Node 24+. Generate requests with the original Next search filters,
// not a copied implementation. The same fixture is replayed by the Rust tests.
import { readFileSync } from "node:fs";
import assert from "node:assert/strict";
import { test } from "node:test";
import {
  defaultSearchScope, EMPTY_FILTERS, effectiveSearchScope, filterConditions,
} from "../../frontend/lib/search-scope.ts";

const cases = [
  [defaultSearchScope(), "", { to: " cc@example ", attachment: true }, "", ["c/1"]],
  ["folder", "inbox", { read: "unread" }, "样例", ["c/1", "s2~c/1"]],
  ["account", "inbox@s2~c", { body: "日程" }, "", ["s2~c/1"]],
  ["account", "inbox", { untagged: true }, "样例", ["c/4", "c/3", "s2~c/1", "c/2"]],
  ["subfolders", "", { size: "smaller", sizeMb: "0,001" }, "", ["c/2"]],
];
const generated = cases.map(([scope, view, filters, q, expected]) => {
  const args = [{
    kind: effectiveSearchScope(scope, view), view,
    accountId: view ? "" : "c", mailboxId: view ? "" : "in",
    ...filterConditions({ ...EMPTY_FILTERS, ...filters }, ["work", "blue"]),
  }, q, 100];
  return { request: { method: "SearchEmailsScoped", args }, expected };
});

if (process.argv.includes("--print")) {
  console.log(JSON.stringify(generated, null, 2));
} else {
  test("original Next scope and panel conditions feed the Rust contract fixture", () => {
    const fixture = new URL("testdata/search-requests.json", import.meta.url);
    assert.deepEqual(generated, JSON.parse(readFileSync(fixture, "utf8")));
  });
}
