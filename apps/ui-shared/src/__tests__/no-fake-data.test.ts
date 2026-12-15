// @vitest-environment node
// 接口说明第 64 条：正式构建（桌面 dist/、插件 dist/）不许带假 agent 和演示数据。
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { DEFAULT_DIRS, FAKE_MARKERS, scanDirs } from "../../../../scripts/check-no-fake-data.mjs";

const ROOT = resolve(__dirname, "../../../..");

describe("正式构建不含假数据", () => {
  it("标记列表确实取自假 agent 的演示数据（防止列表失效后扫描形同虚设）", () => {
    const mockSrc = readFileSync(resolve(ROOT, "apps/ui-shared/src/mockAgent.ts"), "utf8");
    for (const m of ["corp-demo", "FakeKey", "lin.zhou", "FakeOnly", "1E9F7F"]) {
      expect(FAKE_MARKERS).toContain(m);
      expect(mockSrc).toContain(m);
    }
  });

  it("扫描器能发现混进产物的假数据，也能发现没构建的目录", () => {
    const dir = mkdtempSync(join(tmpdir(), "pw-fake-scan-"));
    try {
      writeFileSync(join(dir, "a.js"), 'const u="lin.zhou@corp-demo.internal";');
      writeFileSync(join(dir, "b.js"), "const ok = 1;");
      const { hits, missing } = scanDirs([dir, join(dir, "nope")]);
      expect(hits.map((h) => h.marker).sort()).toEqual(["corp-demo", "lin.zhou"]);
      expect(hits.every((h) => h.file.endsWith("a.js"))).toBe(true);
      expect(missing).toHaveLength(1);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("桌面与插件的正式构建产物里没有假数据", () => {
    const node = process.execPath;
    execFileSync(node, [resolve(ROOT, "node_modules/vite/bin/vite.js"), "build", "--logLevel", "error"], {
      cwd: resolve(ROOT, "apps/desktop"),
      stdio: "pipe"
    });
    execFileSync(node, ["build.mjs"], { cwd: resolve(ROOT, "apps/browser-extension"), stdio: "pipe" });
    const { hits, missing } = scanDirs(DEFAULT_DIRS);
    expect(missing).toEqual([]);
    expect(hits).toEqual([]);
  }, 180_000);
});
