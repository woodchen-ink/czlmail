/* eslint-disable @typescript-eslint/no-require-imports -- Standalone CommonJS build script. */
// 设置页搜索的索引 (search-index.generated.json) 由这里从分区组件的源码生成, pnpm dev / build 前自动运行:
// 新加一行 <Row> 或 <SectionTitle> 不用另外登记。生成的文件不进仓库。
//
// 一行设置属于哪个分区, 按 settings-shell.tsx 里 `current === "<分区>" && <组件 />` 与组件之间的引用推出。
const fs = require("node:fs");
const path = require("node:path");
const ts = require("typescript");

const dir = __dirname;
const OUT = path.join(dir, "search-index.generated.json");

/** 节点里字面量的 t("…") / tContext("语境", "…")。 */
function literals(node) {
  const found = [];
  const visit = (n) => {
    if (ts.isCallExpression(n) && ts.isIdentifier(n.expression)) {
      const name = n.expression.text;
      const [first, second] = n.arguments;
      if (name === "t" && first && ts.isStringLiteral(first)) found.push({ text: first.text });
      if (name === "tContext" && first && second && ts.isStringLiteral(first) && ts.isStringLiteral(second)) {
        found.push({ text: second.text, context: first.text });
      }
    }
    ts.forEachChild(n, visit);
  };
  visit(node);
  return found;
}

/** 包着这个节点的组件名 (函数声明, 或赋给大写开头常量的函数)。 */
function componentOf(node) {
  for (let n = node.parent; n; n = n.parent) {
    if (ts.isFunctionDeclaration(n) && n.name) return n.name.text;
    if (ts.isVariableDeclaration(n) && ts.isIdentifier(n.name) && /^[A-Z]/.test(n.name.text)) return n.name.text;
  }
  return "";
}

/**
 * 扫描设置组件, 返回索引条目 { section, title, context?, desc[] }, 按分区在设置页里的先后排。
 * 有哪一行所在的组件推不出分区时抛错, 免得它悄悄搜不到。
 */
function scan() {
  /** 组件名 → 它直接渲染的行、用到的其它组件。 */
  const components = new Map();
  const component = (name) => {
    if (!components.has(name)) components.set(name, { rows: [], uses: new Set() });
    return components.get(name);
  };
  /** 分区入口: 分区 id → 组件名, 保持 settings-shell 里的先后。 */
  const roots = [];

  for (const file of fs.readdirSync(dir).filter((f) => f.endsWith(".tsx")).sort()) {
    const source = ts.createSourceFile(file, fs.readFileSync(path.join(dir, file), "utf8"), ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    const visit = (n) => {
      if (ts.isJsxOpeningElement(n) || ts.isJsxSelfClosingElement(n)) {
        const tag = n.tagName.getText();
        const owner = componentOf(n);
        if (owner && /^[A-Z]\w*$/.test(tag)) component(owner).uses.add(tag);
        if (tag === "Row" || tag === "SectionTitle") {
          const attr = (key) => n.attributes.properties.find((p) => ts.isJsxAttribute(p) && p.name.getText() === key);
          const [title] = attr("title") ? literals(attr("title")) : [];
          // 标题不是字面量的行 (名字来自数据) 没法进索引。
          if (title) {
            const desc = attr("desc") ? literals(attr("desc")).map((d) => d.text) : [];
            component(owner).rows.push({ where: `${file} ${owner || "?"}`, title: title.text, context: title.context, desc });
          }
        }
      }
      // current === "account" && <AccountSection … />
      if (
        ts.isBinaryExpression(n) &&
        n.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken &&
        ts.isBinaryExpression(n.left) &&
        n.left.left.getText() === "current" &&
        ts.isStringLiteral(n.left.right) &&
        (ts.isJsxSelfClosingElement(n.right) || ts.isJsxElement(n.right))
      ) {
        const tag = ts.isJsxElement(n.right) ? n.right.openingElement.tagName.getText() : n.right.tagName.getText();
        roots.push([n.left.right.text, tag]);
      }
      ts.forEachChild(n, visit);
    };
    visit(source);
  }
  if (roots.length === 0) throw new Error("settings search index: no `current === \"…\" && <Section />` found in the settings components");

  const entries = [];
  const reached = new Set();
  for (const [section, root] of roots) {
    const seen = new Set();
    const walk = (name) => {
      if (seen.has(name) || !components.has(name)) return;
      seen.add(name);
      reached.add(name);
      const { rows, uses } = components.get(name);
      for (const row of rows) {
        const same = entries.find((e) => e.section === section && e.title === row.title);
        if (same) {
          for (const d of row.desc) if (!same.desc.includes(d)) same.desc.push(d);
        } else {
          entries.push({ section, title: row.title, ...(row.context && { context: row.context }), desc: [...row.desc] });
        }
      }
      for (const used of uses) walk(used);
    };
    walk(root);
  }
  for (const [name, { rows }] of components) {
    if (rows.length > 0 && !reached.has(name)) {
      throw new Error(`settings search index: ${rows[0].where} is not rendered by any section in settings-shell.tsx, so "${rows[0].title}" cannot be searched`);
    }
  }
  return entries;
}

module.exports = { scan, OUT };

if (require.main === module) {
  const entries = scan();
  fs.writeFileSync(OUT, JSON.stringify(entries, null, 2) + "\n");
  console.log(`settings search index: ${entries.length} entries`);
}
