import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { aiRules } from "../../../desktop/src/lib/accessGuide";

// 桌面程序「设置 → 本机接入」里能复制的“给 AI 的使用说明”，和《安装与使用》里的那段要一字不差
describe("给 AI 的使用说明", () => {
  it("桌面程序和文档一致", () => {
    const doc = readFileSync(resolve(__dirname, "../../../../docs/安装与使用.md"), "utf8").replace(/\r\n/g, "\n");
    const block = doc.match(/```markdown\n([\s\S]*?)```/)?.[1];
    expect(block).toBe(aiRules);
  });
});
