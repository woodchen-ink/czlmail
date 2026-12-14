// Stage an isolated export input. This script does not install or run Next.
import { copyFileSync, lstatSync, mkdirSync, realpathSync, writeFileSync } from "node:fs";
import { join, resolve, dirname } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const frontend = fileURLToPath(new URL("../../", import.meta.url));
const files = [
  ["package.json", "package.json"], ["pnpm-lock.yaml", "pnpm-lock.yaml"],
  ["pnpm-workspace.yaml", "pnpm-workspace.yaml"], ["postcss.config.mjs", "postcss.config.mjs"],
  ["offline-entry/app/layout.tsx", "app/layout.tsx"],
  ["offline-entry/app/offline.css", "app/offline.css"], ["offline-entry/app/page.tsx", "app/page.tsx"],
  ["components/ui/button.tsx", "components/ui/button.tsx"], ["lib/offline/reader.ts", "lib/offline/reader.ts"],
];

export function stageOfflineInput(destination) {
  const stage = resolve(destination);
  // The caller supplies a fresh test directory, never an existing application.
  mkdirSync(stage, { mode: 0o700 });
  const sourceRoot = realpathSync(frontend);
  for (const [from, to] of files) {
    const source = join(sourceRoot, from);
    if (!lstatSync(source).isFile() || realpathSync(source) !== source) {
      throw new Error("unexpected fixture input: " + from);
    }
    const target = join(stage, to);
    mkdirSync(dirname(target), { recursive: true });
    copyFileSync(source, target);
  }
  writeFileSync(join(stage, "next.config.mjs"), "export default { output: \"export\", trailingSlash: true };\n");
  writeFileSync(join(stage, "tsconfig.json"), JSON.stringify({
    compilerOptions: {
      target: "ES2017", lib: ["dom", "dom.iterable", "esnext"],
      jsx: "react-jsx", strict: true, noEmit: true, skipLibCheck: true,
      esModuleInterop: true, module: "esnext", moduleResolution: "bundler",
      isolatedModules: true, paths: { "@/*": ["./*"] },
    },
    include: ["next-env.d.ts", "app/**/*.tsx", "components/**/*.tsx", "lib/**/*.ts", ".next/types/**/*.ts"],
    exclude: ["node_modules"],
  }, null, 2) + "\n");
  return stage;
}

if (process.argv[1] && pathToFileURL(resolve(process.argv[1])).href === import.meta.url) {
  if (process.argv.length !== 2) throw new Error("no destination argument is accepted");
  stageOfflineInput(join(frontend, "offline-entry", ".fixture-stage"));
}
