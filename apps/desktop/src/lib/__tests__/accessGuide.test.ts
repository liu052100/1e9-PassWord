import { describe, expect, it } from "vitest";
import {
  aiRules,
  buildHttpConfig,
  buildStdioConfig,
  cliCommands,
  mcpCapabilities,
  mcpSnippets,
  mcpTools,
  pwPaths,
  pwToml
} from "../accessGuide";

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

  it("能力表逐一列出 8 个工具及其明文策略和限制", () => {
    expect(mcpCapabilities.map((c) => c.name)).toEqual([
      "list",
      "search",
      "get_ref",
      "run",
      "create",
      "update",
      "get",
      "totp"
    ]);
    for (const c of mcpCapabilities) {
      expect(c.summary.length).toBeGreaterThan(0);
      expect(c.returnsPlaintext.length).toBeGreaterThan(0);
      expect(c.limits.length).toBeGreaterThan(0);
    }
  });

  it("按客户端生成本地 stdio 配置：优先用绝对路径，各客户端键名正确", () => {
    expect(buildStdioConfig("claude_code", "/usr/bin/pw").text).toBe(
      "claude mcp add --scope user pw -- /usr/bin/pw mcp"
    );
    expect(buildStdioConfig("claude_code", "C:\\Program Files\\1e9-PassWord\\pw.exe").text).toBe(
      'claude mcp add --scope user pw -- "C:\\Program Files\\1e9-PassWord\\pw.exe" mcp'
    );
    expect(buildStdioConfig("claude_code", null).text).toBe("claude mcp add --scope user pw -- pw mcp");

    const codex = buildStdioConfig("codex", "/usr/bin/pw").text;
    expect(codex).toContain("[mcp_servers.pw]");
    expect(codex).toContain('command = "/usr/bin/pw"');
    expect(codex).toContain('args = ["mcp"]');

    const vscode = JSON.parse(buildStdioConfig("vscode", "/usr/bin/pw").text);
    expect(vscode).toEqual({
      servers: { pw: { type: "stdio", command: "/usr/bin/pw", args: ["mcp"] } }
    });

    const cursor = JSON.parse(buildStdioConfig("cursor", "/usr/bin/pw").text);
    expect(cursor.mcpServers.pw).toEqual({ command: "/usr/bin/pw", args: ["mcp"] });

    const generic = JSON.parse(buildStdioConfig("generic", null).text);
    expect(generic.mcpServers.pw).toEqual({ type: "stdio", command: "pw", args: ["mcp"] });
  });

  it("按客户端生成 HTTP 配置：Token 用各客户端自己的变量写法，不写明文", () => {
    const url = "http://127.0.0.1:7865/mcp";
    const expected = {
      claude_code: "Bearer ${PW_MCP_TOKEN}",
      codex: 'bearer_token_env_var = "PW_MCP_TOKEN"',
      cursor: "Bearer ${env:PW_MCP_TOKEN}",
      vscode: "Bearer ${input:pw-mcp-token}",
      windsurf: "Bearer ${env:PW_MCP_TOKEN}",
      generic: "Bearer ${PW_MCP_TOKEN}"
    } as const;
    for (const [id, token] of Object.entries(expected)) {
      const snippet = buildHttpConfig(id as keyof typeof expected, url);
      expect(snippet.text).toContain(url);
      expect(snippet.text).toContain(token);
    }
    // Codex 的 http_headers 不展开变量，不能用
    expect(buildHttpConfig("codex", url).text).not.toContain("http_headers");
    const vscode = JSON.parse(buildHttpConfig("vscode", url).text);
    expect(vscode.servers.pw.url).toBe(url);
    expect(vscode.inputs[0]).toMatchObject({ type: "promptString", id: "pw-mcp-token", password: true });
    const windsurf = JSON.parse(buildHttpConfig("windsurf", url).text);
    expect(windsurf.mcpServers.pw.serverUrl).toBe(url);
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
