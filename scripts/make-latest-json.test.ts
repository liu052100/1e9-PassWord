// @vitest-environment node
import { expect, test } from "vitest";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

test("生成两个平台的更新清单，缺签名时拒绝发布", () => {
  const cwd = mkdtempSync(join(tmpdir(), "pw-release-"));
  const notes = "## 更新\n- 测试说明\n";
  const prefix = "https://github.com/liu052100/1e9-PassWord/releases/download/v1.2.3/";
  const run = () => spawnSync(process.execPath, [
    resolve("scripts/make-latest-json.mjs"), "1.2.3", "v1.2.3", "notes.md",
    "setup.exe", "setup.exe.sig", "app.deb", "app.deb.sig"
  ], { cwd, encoding: "utf8" });
  try {
    writeFileSync(join(cwd, "notes.md"), notes);
    writeFileSync(join(cwd, "setup.exe"), "exe");
    writeFileSync(join(cwd, "app.deb"), "deb");
    writeFileSync(join(cwd, "setup.exe.sig"), "d2lu");
    const missing = run();
    expect(missing.status).not.toBe(0);
    expect(missing.stderr).toContain("app.deb.sig");
    writeFileSync(join(cwd, "app.deb.sig"), "ZGVi");
    const result = run();
    expect(result.status, result.stderr).toBe(0);
    expect(JSON.parse(readFileSync(join(cwd, "latest.json"), "utf8"))).toEqual({
      version: "1.2.3", notes, pub_date: expect.stringMatching(/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/),
      platforms: {
        "windows-x86_64": { url: prefix + "setup.exe", signature: "d2lu" },
        "linux-x86_64-deb": { url: prefix + "app.deb", signature: "ZGVi" }
      }
    });
  } finally {
    rmSync(cwd, { recursive: true });
  }
});
