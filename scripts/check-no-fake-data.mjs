// 正式构建产物不许带假 agent 的演示数据（接口说明第 64 条）。
// 用法：node scripts/check-no-fake-data.mjs [目录...]；不给目录时扫描桌面与插件的正式构建 dist/。
// 发现命中即以非 0 退出；目录不存在也算失败（防止“没构建就通过”）。
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");

/** 只放假数据里独有的片段，不放会误伤正常文案的词。 */
export const FAKE_MARKERS = [
  "corp-demo",
  "FakeKey",
  "lin.zhou",
  "FakeOnly",
  "FakePwd",
  "FakeConn",
  "DemoFake",
  "Demo-Final-Vault",
  "1E9F7F",
  "createMockAgent",
  "vault.demo.example",
  "imported-demo.example",
  "update_step_ms",
  "setUpdateScene"
];

export const DEFAULT_DIRS = ["apps/desktop/dist", "apps/browser-extension/dist"];

function* walk(dir) {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) yield* walk(p);
    else yield p;
  }
}

/** 返回 { missing: string[], hits: {file, marker}[] }，供脚本和单元测试共用。 */
export function scanDirs(dirs, markers = FAKE_MARKERS) {
  const missing = [];
  const hits = [];
  for (const d of dirs) {
    const abs = resolve(ROOT, d);
    if (!existsSync(abs)) {
      missing.push(d);
      continue;
    }
    for (const file of walk(abs)) {
      const text = readFileSync(file).toString("latin1");
      for (const m of markers) {
        if (text.includes(m)) hits.push({ file: relative(ROOT, file), marker: m });
      }
    }
  }
  return { missing, hits };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const dirs = process.argv.slice(2);
  const { missing, hits } = scanDirs(dirs.length ? dirs : DEFAULT_DIRS);
  for (const d of missing) console.error(`缺少构建产物目录：${d}（先运行 npm run build）`);
  for (const h of hits) console.error(`正式构建含假数据标记 “${h.marker}”：${h.file}`);
  if (missing.length || hits.length) process.exit(1);
  console.log("正式构建产物未发现假数据。");
}
