/* eslint-disable @typescript-eslint/no-require-imports -- Standalone CommonJS Node test runner. */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { test } = require("node:test");
const ts = require("typescript");

const { scan } = require("./build-search-index.cjs");

const dir = __dirname;
const i18nDir = path.resolve(dir, "../../lib/i18n");
const dictionaries = {
  en: require(path.join(i18nDir, "en.json")),
  cs: require(path.join(i18nDir, "cs.json")),
  ru: require(path.join(i18nDir, "ru.json")),
};

/** Load search-index.ts with the real dictionaries but without Next.js, React or the desktop shell. */
function loadIndex(locale = "cs") {
  const file = path.join(dir, "search-index.ts");
  const output = ts.transpileModule(fs.readFileSync(file, "utf8"), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const translate = (loc, source) => (loc === "zh-CN" ? source : (dictionaries[loc]?.[source] ?? source));
  const stubs = {
    "@/lib/i18n": { CONTEXT_SEPARATOR: "|", getLocale: () => locale, translate },
    "@/lib/shortcuts": { SHORTCUT_ACTIONS: ["trash"], shortcutLabel: () => translate(locale, "删除") },
    // The generated file is not in the repository; build it from the components the same way pnpm dev / build does.
    "@/components/settings/search-index.generated.json": { default: scan() },
  };
  const compiled = { exports: {} };
  vm.runInNewContext(output, {
    module: compiled,
    exports: compiled.exports,
    require: (name) => {
      if (!(name in stubs)) throw new Error(`unexpected import ${name}`);
      return stubs[name];
    },
  });
  return compiled.exports;
}

test("Rows and headings of the settings components are indexed under the section that shows them", () => {
  const rows = scan();
  assert.ok(rows.length > 50, "the source scan found the settings rows");
  const has = (section, title) => rows.some((r) => r.section === section && r.title === title);
  assert.ok(has("account", "账户"), "a section heading");
  assert.ok(has("account", "图片缓存"), "a row in a card component used by the section");
  assert.ok(has("compose", "拼写检查语言"), "a row component from another file");
  assert.ok(!has("appearance", "图片缓存"), "rows stay in their own section");
  assert.equal(rows.find((r) => r.title === "文件夹")?.context, "heading", "tContext headings keep their context");
  const notify = rows.find((r) => r.section === "notifications" && r.title === "通知");
  assert.equal(notify.desc.length, 2, "every wording of a description that depends on state is indexed");
});

test("Entries written by hand are merged into the generated ones", () => {
  const { SETTINGS_INDEX } = loadIndex();
  const find = (title) => SETTINGS_INDEX.filter((e) => e.title === title);
  assert.equal(find("删除所有数据并退出").length, 1);
  assert.equal(find("删除所有数据并退出")[0].desktop, true);
  assert.ok(find("删除所有数据并退出")[0].desc.length > 0, "the generated description is kept");
  assert.ok(find("界面主题")[0].desc.includes("暗色"));
  assert.equal(find("测试连接")[0].section, "ai");
  assert.equal(find("「未读」包含的文件夹")[0]?.section, "smartFolders", "the Unread folders line is not a <Row>");
});

test("Every indexed text is a real translated string", () => {
  const { SETTINGS_INDEX } = loadIndex();
  for (const entry of SETTINGS_INDEX) {
    const title = entry.context ? `${entry.title}|${entry.context}` : entry.title;
    for (const key of [title, entry.anchor, ...(entry.desc ?? [])].filter(Boolean)) {
      assert.ok(key in dictionaries.en, `"${key}" in SETTINGS_INDEX has no English translation; was the UI text changed?`);
    }
  }
});

test("Search matches the interface language, English and Chinese, ignoring case and diacritics", () => {
  const { searchSettings } = loadIndex("cs");
  const all = new Set(["account", "appearance", "notifications", "compose", "identities", "privacy", "shortcuts", "folders"]);
  const titles = (q) => searchSettings(q, all, false).map((h) => `${h.section}:${h.title}`);

  assert.equal(titles("oznameni o NOVE")[0], "notifications:Oznámení o nové poště");
  assert.ok(titles("DARK").includes("appearance:Motiv vzhledu"), "English words find the Czech row");
  assert.ok(titles("头像").includes("appearance:Zobrazovat avatary odesílatelů"), "Chinese source finds the Czech row");
  assert.ok(titles("s/mime").some((t) => t.startsWith("identities:")));
  assert.equal(titles("složky")[0], "folders:Složky", "context headings use their context wording");
  assert.ok(titles("smazat").includes("shortcuts:Smazat"), "shortcut action names are searchable");
  assert.equal(titles("   ").length, 0);
  assert.equal(titles("zzzz-no-such-setting").length, 0);
});

test("Hidden sections and desktop-only rows are left out", () => {
  const { searchSettings } = loadIndex("en");
  const only = new Set(["appearance"]);
  assert.ok(searchSettings("notification", only, false).every((h) => h.section === "appearance"));
  const desktop = searchSettings("delete all data", new Set(["account"]), false);
  assert.ok(desktop.length > 0);
  assert.equal(searchSettings("delete all data", new Set(["account"]), true).length, 0);
});

test("The folders that Unread includes can be found", () => {
  const { searchSettings } = loadIndex("en");
  const [hit] = searchSettings("folders in unread", new Set(["smartFolders"]), false);
  assert.equal(hit?.title, "Folders in Unread");
  assert.equal(hit.anchor, "Folders in Unread");
});

test("A hit found only by its description explains itself", () => {
  const { searchSettings } = loadIndex("en");
  const [hit] = searchSettings("gravatar", new Set(["appearance"]), false);
  assert.equal(hit.title, "Show sender avatars");
  assert.match(hit.desc, /Gravatar/);
  const [byTitle] = searchSettings("avatars", new Set(["appearance"]), false);
  assert.equal(byTitle.desc, undefined);
});
