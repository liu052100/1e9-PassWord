import { describe, expect, it } from "vitest";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative, resolve } from "node:path";

// Tauri 的 WebView（WebKitGTK / WebView2）里 window.confirm / alert / prompt 可能不弹框、直接返回，
// 用户的未保存内容会被静默丢掉。界面里一律用程序内的 ConfirmModal / Toast。
const APPS = resolve(__dirname, "../../..");
const NATIVE_DIALOG = /(?<![\w.$])(?:(?:window|globalThis|self)\s*\.\s*)?(?:confirm|alert|prompt)\s*\(/;

function sourceFiles(dir: string): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    if (name === "node_modules" || name.startsWith("dist") || name === "__tests__" || name === "target" || name === "src-tauri") continue;
    const full = join(dir, name);
    if (statSync(full).isDirectory()) out.push(...sourceFiles(full));
    else if (/\.(svelte|ts|js|mjs)$/.test(name) && !name.endsWith(".d.ts")) out.push(full);
  }
  return out;
}

describe("界面代码不使用原生对话框", () => {
  it("apps/ 下没有 window.confirm / alert / prompt", () => {
    const hits: string[] = [];
    for (const file of sourceFiles(APPS)) {
      readFileSync(file, "utf8")
        .split(/\r?\n/)
        .forEach((line, i) => {
          const code = line.replace(/\/\/.*$/, "");
          if (NATIVE_DIALOG.test(code) || /window\s*\.\s*(confirm|alert|prompt)\b/.test(code)) {
            hits.push(`${relative(APPS, file)}:${i + 1}: ${line.trim()}`);
          }
        });
    }
    expect(hits).toEqual([]);
  });

  it("检查规则本身能抓到这几种写法", () => {
    for (const bad of ['window.confirm("x")', "alert(1)", "prompt('a')", "globalThis.confirm(m)", "if (!confirm(msg))"]) {
      expect(NATIVE_DIALOG.test(bad), bad).toBe(true);
    }
    for (const ok of ["handleConfirm()", "onConfirm()", "confirmDiscard()", "promptHighSensitivity(info)", "x.confirmLabel"]) {
      expect(NATIVE_DIALOG.test(ok), ok).toBe(false);
    }
  });
});
