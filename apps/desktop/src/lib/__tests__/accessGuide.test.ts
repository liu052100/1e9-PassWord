import { describe, expect, it } from "vitest";
import {
  aiRules,
  buildHttpConfig,
  buildStdioConfig,
  cliCommands,
  httpTokenEnvSnippets,
  mcpCapabilities,
  pwToml
} from "../accessGuide";

describe("本机接入说明", () => {
  it("能力表逐一列出 8 个工具及其明文策略和限制，run 注明 HTTP 默认关及遮盖边界", () => {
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
    const runCap = mcpCapabilities.find((c) => c.name === "run")!;
    expect(runCap.limits).toContain("HTTP 方式默认不提供");
    expect(runCap.limits).toContain("至少 4 字符");
    expect(runCap.limits).toContain("编码");
    expect(runCap.limits).toContain("64 KiB");
  });

  it("按客户端生成本地 stdio 配置：优先用绝对路径，各客户端键名正确，没有网络地址", () => {
    expect(buildStdioConfig("claude_code", "/usr/bin/pw", "linux").text).toBe(
      "claude mcp add --scope user pw -- /usr/bin/pw mcp"
    );
    expect(buildStdioConfig("claude_code", null, "linux").text).toBe("claude mcp add --scope user pw -- pw mcp");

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

    for (const id of ["claude_code", "codex", "cursor", "vscode", "windsurf", "generic"] as const) {
      expect(buildStdioConfig(id, "/usr/bin/pw").text).not.toMatch(/https?:/);
    }
  });

  it("Claude Code 命令路径按目标 shell 正确加引号（处理空格、&、括号、$ 和单引号）", () => {
    // Windows PowerShell：单引号包住，内部单引号双写
    expect(
      buildStdioConfig("claude_code", "C:\\Program Files\\1e9-PassWord\\pw.exe", "windows").text
    ).toBe("claude mcp add --scope user pw -- 'C:\\Program Files\\1e9-PassWord\\pw.exe' mcp");
    expect(
      buildStdioConfig("claude_code", "C:\\Users\\O'Brien (dev)\\$pw&tools\\pw.exe", "windows").text
    ).toBe("claude mcp add --scope user pw -- 'C:\\Users\\O''Brien (dev)\\$pw&tools\\pw.exe' mcp");

    // Linux / POSIX sh：单引号包住，内部单引号用 '\'' 转义
    expect(
      buildStdioConfig("claude_code", "/opt/my apps/O'Brien (1)/$pw&bin/pw", "linux").text
    ).toBe("claude mcp add --scope user pw -- '/opt/my apps/O'\\''Brien (1)/$pw&bin/pw' mcp");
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

  it("环境变量设置示例不在命令行里留明文，也不写进 shell 启动文件", () => {
    expect(httpTokenEnvSnippets.powershell).toBe(
      '[Environment]::SetEnvironmentVariable("PW_MCP_TOKEN", (Read-Host -MaskInput "粘贴 Token"), "User")'
    );
    expect(httpTokenEnvSnippets.posix).toBe("read -rs PW_MCP_TOKEN && export PW_MCP_TOKEN");
    for (const cmd of [httpTokenEnvSnippets.powershell, httpTokenEnvSnippets.posix]) {
      expect(cmd).not.toContain("<粘贴");
      expect(cmd).not.toContain(">>");
      expect(cmd).not.toContain("~/.profile");
    }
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

  it("给 AI 的说明：用引用和 pw run，不打印明文，锁定和高敏感交给用户，且引用新设置路径", () => {
    for (const s of [".pw.toml", "pw run --", "pw://", "pw get --reveal", "解锁", "高敏感", "pw search", "设置 → 命令行 / AI 接入"]) {
      expect(aiRules).toContain(s);
    }
    expect(aiRules).not.toContain("设置 → 本机接入");
    expect(aiRules).not.toMatch(/https?:|1e9\.uno/);
  });
});
