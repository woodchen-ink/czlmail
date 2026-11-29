/* eslint-disable @typescript-eslint/no-require-imports -- Standalone CommonJS Node test runner. */
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");
const { test } = require("node:test");
const ts = require("typescript");

const dir = __dirname;
const i18nDir = path.resolve(dir, "../../lib/i18n");
const dictionaries = {
  en: require(path.join(i18nDir, "en.json")),
  cs: require(path.join(i18nDir, "cs.json")),
  ru: require(path.join(i18nDir, "ru.json")),
};

/** The settings component that renders a row decides which section a search hit must open. */
const COMPONENT_SECTION = {
  AccountSection: "account",
  ImageCacheCard: "account",
  MailboxesCard: "account",
  AppearanceSection: "appearance",
  NotificationsSection: "notifications",
  IntegrationSection: "integration",
  ReadingSection: "reading",
  ComposeSection: "compose",
  SpellcheckLanguageRow: "compose",
  CzechKeyboardRow: "compose",
  ShortcutsSection: "shortcuts",
  NotesSection: "notes",
  AISection: "ai",
  IdentitiesSection: "identities",
  VacationSection: "vacation",
  FiltersSection: "filters",
  TemplateSection: "templates",
  FoldersSection: "folders",
  TagsSection: "tags",
  SmartFoldersSection: "smartFolders",
  ScheduledSection: "scheduled",
  PrivacySection: "privacy",
  CalendarsSection: "calendars",
  AddressBooksSection: "addressbooks",
  AboutSection: "about",
};

/** Load search-index.ts with the real dictionaries but without Next.js, React or Wails. */
function loadIndex(locale = "cs") {
  const file = path.join(dir, "search-index.ts");
  const output = ts.transpileModule(fs.readFileSync(file, "utf8"), {
    compilerOptions: { module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
  }).outputText;
  const translate = (loc, source) => (loc === "zh-CN" ? source : (dictionaries[loc]?.[source] ?? source));
  const stubs = {
    "@/lib/i18n": { CONTEXT_SEPARATOR: "|", getLocale: () => locale, translate },
    "@/lib/shortcuts": { SHORTCUT_ACTIONS: ["trash"], shortcutLabel: () => translate(locale, "删除") },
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

/** Literal t("…") / tContext("…", "…") sources inside a node. */
function literals(node) {
  const found = [];
  const visit = (n) => {
    if (ts.isCallExpression(n) && ts.isIdentifier(n.expression)) {
      const name = n.expression.text;
      const arg = name === "t" ? n.arguments[0] : name === "tContext" ? n.arguments[1] : undefined;
      if (arg && ts.isStringLiteral(arg)) found.push(arg.text);
    }
    ts.forEachChild(n, visit);
  };
  visit(node);
  return found;
}

/** Every <Row> and <SectionTitle> with a literal title in the settings components. */
function renderedRows() {
  const rows = [];
  for (const name of fs.readdirSync(dir).filter((f) => f.endsWith(".tsx"))) {
    const source = ts.createSourceFile(name, fs.readFileSync(path.join(dir, name), "utf8"), ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    const visit = (n) => {
      if ((ts.isJsxOpeningElement(n) || ts.isJsxSelfClosingElement(n)) && ["Row", "SectionTitle"].includes(n.tagName.getText())) {
        const attr = (key) => n.attributes.properties.find((p) => ts.isJsxAttribute(p) && p.name.getText() === key);
        const [title] = attr("title") ? literals(attr("title")) : [];
        if (title) {
          let owner = n.parent;
          while (owner && !(ts.isFunctionDeclaration(owner) && owner.name)) owner = owner.parent;
          const component = owner?.name.text ?? "?";
          rows.push({ where: `${name} ${component}`, component, title, desc: attr("desc") ? literals(attr("desc")) : [] });
        }
      }
      ts.forEachChild(n, visit);
    };
    visit(source);
  }
  return rows;
}

test("Every settings row and heading is searchable in the section that shows it", () => {
  const { SETTINGS_INDEX } = loadIndex();
  const rows = renderedRows();
  assert.ok(rows.length > 50, "the source scan found the settings rows");
  for (const row of rows) {
    const section = COMPONENT_SECTION[row.component];
    assert.ok(section, `${row.where}: add the component to COMPONENT_SECTION in search-index.test.cjs`);
    const entry = SETTINGS_INDEX.find((e) => e.title === row.title && e.section === section);
    assert.ok(entry, `${row.where}: add "${row.title}" (section ${section}) to SETTINGS_INDEX`);
    for (const desc of row.desc) {
      assert.ok(entry.desc?.includes(desc), `${row.where}: add the description "${desc}" to the SETTINGS_INDEX entry "${row.title}"`);
    }
  }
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

test("A hit found only by its description explains itself", () => {
  const { searchSettings } = loadIndex("en");
  const [hit] = searchSettings("gravatar", new Set(["appearance"]), false);
  assert.equal(hit.title, "Show sender avatars");
  assert.match(hit.desc, /Gravatar/);
  const [byTitle] = searchSettings("avatars", new Set(["appearance"]), false);
  assert.equal(byTitle.desc, undefined);
});
