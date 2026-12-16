import { describe, expect, it } from "vitest";
import { agentVersionMismatchText } from "../versionCheck";

describe("后台程序与桌面程序版本核对", () => {
  it("版本相同不提示（忽略前缀 v、空白和构建信息）", () => {
    expect(agentVersionMismatchText("0.1.4", "0.1.4")).toBeNull();
    expect(agentVersionMismatchText(" v0.1.4 ", "0.1.4+build.7")).toBeNull();
  });

  it("任一边拿不到版本时不提示，避免误报", () => {
    expect(agentVersionMismatchText("", "0.1.4")).toBeNull();
    expect(agentVersionMismatchText("0.1.3", null)).toBeNull();
    expect(agentVersionMismatchText(undefined, "0.1.4")).toBeNull();
  });

  it("版本不同时说明两边版本并给出处理办法", () => {
    const text = agentVersionMismatchText("0.1.3", "0.1.4");
    expect(text).toContain("后台程序版本 0.1.3");
    expect(text).toContain("桌面程序版本 0.1.4");
    expect(text).toContain("重新运行安装程序");
  });
});
