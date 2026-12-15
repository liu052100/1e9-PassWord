import { describe, expect, it } from "vitest";
import { aiRules, cliCommands, mcpSnippets, mcpTools, pwPaths, pwToml } from "../accessGuide";

describe("本机接入说明", () => {
  it("MCP 用本机 stdio 接入：各客户端都是启动 pw mcp，没有网络地址", () => {
    const byId = Object.fromEntries(mcpSnippets.map((s) => [s.id, s.text]));
    expect(byId.claude).toBe("claude mcp add --scope user pw -- pw mcp");
    expect(byId.codex).toBe("codex mcp add pw -- pw mcp");
    expect(JSON.parse(byId.json!)).toEqual({
      mcpServers: { pw: { type: "stdio", command: "pw", args: ["mcp"] } }
    });
    for (const s of mcpSnippets) expect(s.text).not.toMatch(/https?:/);
  });

  it("列出 pw mcp 的全部 8 个工具", () => {
    const names = mcpTools.flatMap(([n]) => n.split(" / "));
    expect(names.sort()).toEqual(["create", "get", "get_ref", "list", "run", "search", "totp", "update"]);
  });

  it("命令行说明覆盖找条目、看引用、带密钥运行和查状态，且不教人打印明文", () => {
    const cmds = cliCommands.map(([c]) => c).join("\n");
    for (const c of ["pw status", "pw search", "pw show", "pw run --", "pw totp", "--help"]) expect(cmds).toContain(c);
    expect(cmds).not.toContain("--reveal");
  });

  it(".pw.toml 示例只有引用", () => {
    expect(pwToml).toMatch(/^\[env\]/);
    const values = pwToml.split("\n").slice(1).map((l) => l.split(" = ")[1]);
    for (const v of values) expect(v).toMatch(/^"pw:\/\/[^"]+"$/);
  });

  it("给 AI 的说明：用引用和 pw run，不打印明文，锁定和高敏感交给用户", () => {
    for (const s of [".pw.toml", "pw run --", "pw://", "pw get --reveal", "解锁", "高敏感", "pw search"]) {
      expect(aiRules).toContain(s);
    }
    expect(aiRules).not.toMatch(/https?:|1e9\.uno/);
  });

  it("找不到 pw 时给出两个平台的安装位置", () => {
    expect(pwPaths.windows).toBe("%LOCALAPPDATA%\\1e9-PassWord\\pw.exe");
    expect(pwPaths.linux).toBe("/usr/bin/pw");
  });
});
