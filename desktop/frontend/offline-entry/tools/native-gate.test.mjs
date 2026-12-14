import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const read = (relative) => readFileSync(new URL(relative, import.meta.url), "utf8");

test("optional isolated fixture hook cannot create a window or register IPC", () => {
  const base = "../../../src-tauri/";
  const library = read(base + "src/lib.rs");
  const adapter = read(base + "src/offline_fixture_host.rs");
  const main = read(base + "src/main.rs");
  const config = JSON.parse(read(base + "tauri.conf.json"));
  assert.match(library, /#\[cfg\(any\(test, feature = "offline-next-host"\)\)\]\s*pub mod offline_fixture_host;/);
  const native = read(base + "src/native_next_fixture.rs");
  assert.match(main, /native_next_fixture::attach_disabled_boundary\(builder\)/);
  assert.match(adapter, /fn shipped_asset\(\) -> Option<VerifiedEmbed> \{[^}]*\bNone\b/);
  assert.match(native, /if fixture\.enabled\(\) \{[\s\S]+?return Err/);
  assert.match(native, /\.on_navigation\(\|view, _url\| view\.label\(\) != WINDOW\)/);
  assert.match(native, /PageLoadEvent::Started/);
  assert.match(native, /WindowEvent::Destroyed/);
  assert.doesNotMatch(native, /invoke_handler|WebviewWindowBuilder|register_uri_scheme|initialization_script/);
  assert.doesNotMatch(main, /offline_fixture_host|offline-next-fixture|__CZLMAIL_OFFLINE_FIXTURE__/);
  assert.deepEqual(config.app.security.capabilities, []);
  assert.equal(config.build.frontendDist, "preview");
  const methods = adapter.split("enum OfflineRequest {")[1].split("}")[0];
  assert.deepEqual([...methods.matchAll(/^\s+(\w+)\(/gm)].map((m) => m[1]), [
    "OfflineFixtureStatus", "ListAccounts", "ListMailboxes", "ListOfflineSavedFolders",
    "ListOfflineSavedMessages", "PageOfflineSaved", "ListUnified",
    "ListEmails", "GetOfflineEmail", "SearchCurrent", "ThreadEmails",
  ]);
  assert.match(adapter, /native_label != WINDOW \|\| native_url != HOME/);
  assert.match(adapter, /expected_pin != Some\(observed_digest\)/);
  assert.match(adapter, /_ if !self\.ready/);
});
