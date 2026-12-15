// 设置页「本机接入」里的说明文字：MCP 怎么接、命令行怎么用、给 AI 的使用说明。
// 这里只有说明和示例，不含任何真实条目或密钥。

/** label 以英文开头时前面带一个空格，拼进“复制…”“已复制…”时和中文隔开 */
export type Snippet = { id: string; label: string; text: string };

/** pw 的默认安装位置（客户端找不到 pw 时改用完整路径） */
export const pwPaths = {
  windows: "%LOCALAPPDATA%\\1e9-PassWord\\pw.exe",
  linux: "/usr/bin/pw"
} as const;

export const mcpSnippets: Snippet[] = [
  { id: "claude", label: " Claude Code 命令", text: "claude mcp add --scope user pw -- pw mcp" },
  { id: "codex", label: " Codex 命令", text: "codex mcp add pw -- pw mcp" },
  {
    id: "json",
    label: " JSON 配置",
    text: `{
  "mcpServers": {
    "pw": { "type": "stdio", "command": "pw", "args": ["mcp"] }
  }
}`
  }
];

/** [工具, 作用] */
export const mcpTools: [string, string][] = [
  ["list / search", "找条目：只返回标题、分组、字段名，不返回值"],
  ["get_ref", "取某个字段的 pw:// 引用"],
  ["run", "把引用注入环境变量后执行命令，输出里的密钥遮成 ***"],
  ["create / update", "新建、修改条目（不能删除，不能改敏感度和 AI 可读）"],
  ["get / totp", "取明文或验证码，只对打开了“AI 可读”的条目"]
];

export interface McpCapability {
  name: string;
  summary: string;
  returnsPlaintext: string;
  plaintextTone: "neutral" | "primary" | "ai";
  limits: string;
}

/** AI 接入 → 能力页：逐一列出 8 个 MCP 工具 */
export const mcpCapabilities: McpCapability[] = [
  {
    name: "list",
    summary: "列出条目元数据（编号、标题、分组、模板、字段名、敏感度、AI 可读）",
    returnsPlaintext: "不会",
    plaintextTone: "neutral",
    limits: "不返回网址、标签、备注和任何字段明文"
  },
  {
    name: "search",
    summary: "按关键词搜索条目元数据",
    returnsPlaintext: "不会",
    plaintextTone: "neutral",
    limits: "不匹配备注，不返回网址、标签、备注和字段明文"
  },
  {
    name: "get_ref",
    summary: "获取指定字段的 pw:// 引用地址",
    returnsPlaintext: "不会",
    plaintextTone: "neutral",
    limits: "仅返回引用字符串，不返回密钥明文"
  },
  {
    name: "run",
    summary: "将 .pw.toml 与环境变量中的 pw:// 引用注入子进程并执行命令",
    returnsPlaintext: "仅注入子进程",
    plaintextTone: "primary",
    limits: "高敏感条目每次需本机确认；输出中密钥遮盖为 ***；默认超时 120 秒、上限 1800 秒"
  },
  {
    name: "create",
    summary: "新建条目（例如保存刚申请的 API 密钥）",
    returnsPlaintext: "不会",
    plaintextTone: "neutral",
    limits: "不能指定敏感度，不能开启“AI 可读”"
  },
  {
    name: "update",
    summary: "修改已有条目内容",
    returnsPlaintext: "不会",
    plaintextTone: "neutral",
    limits: "不能修改敏感度、AI 可读与附件；修改高敏感条目需本机确认"
  },
  {
    name: "get",
    summary: "读取条目的字段明文",
    returnsPlaintext: "仅 AI 可读条目",
    plaintextTone: "ai",
    limits: "默认拒绝，仅对手动开启“AI 可读”的条目放行；高敏感条目仍需本机确认"
  },
  {
    name: "totp",
    summary: "获取当前一次性验证码（TOTP）",
    returnsPlaintext: "仅 AI 可读条目",
    plaintextTone: "ai",
    limits: "默认拒绝，仅对手动开启“AI 可读”的条目放行；高敏感条目仍需本机确认"
  }
];

export type McpGuideClientId = "claude_code" | "codex" | "cursor" | "vscode" | "windsurf" | "generic";

export interface McpGuideClientMeta {
  id: McpGuideClientId;
  name: string;
  formatLabel: string;
  httpConfigHint: string;
}

export const mcpGuideClients: McpGuideClientMeta[] = [
  { id: "claude_code", name: "Claude Code", formatLabel: "命令 / JSON", httpConfigHint: "写入项目目录的 .mcp.json；用户级可用 claude mcp add-json --scope user pw '<下面的 pw 部分>'" },
  { id: "codex", name: "Codex", formatLabel: "TOML", httpConfigHint: "写入 $CODEX_HOME/config.toml（默认 ~/.codex/config.toml）" },
  { id: "cursor", name: "Cursor", formatLabel: "JSON", httpConfigHint: "写入 ~/.cursor/mcp.json" },
  { id: "vscode", name: "VS Code", formatLabel: "JSON", httpConfigHint: "写入 VS Code 用户目录 mcp.json（使用 servers 键），首次连接时 VS Code 会提示输入 Token 并自行保存" },
  { id: "windsurf", name: "Windsurf", formatLabel: "JSON", httpConfigHint: "写入 ~/.codeium/windsurf/mcp_config.json" },
  { id: "generic", name: "通用", formatLabel: "JSON", httpConfigHint: "合并进任意支持 Streamable HTTP 的 MCP 客户端配置" }
];

function quoteShellArg(arg: string): string {
  return /\s/.test(arg) ? `"${arg.replace(/"/g, '\\"')}"` : arg;
}

/** 生成各客户端的本地 stdio 配置（优先使用绝对路径） */
export function buildStdioConfig(clientId: McpGuideClientId, pwPath: string | null): Snippet {
  const cmd = pwPath?.trim() || "pw";
  switch (clientId) {
    case "claude_code":
      return {
        id: "claude_code",
        label: " Claude Code 命令",
        text: `claude mcp add --scope user pw -- ${quoteShellArg(cmd)} mcp`
      };
    case "codex":
      return {
        id: "codex",
        label: " Codex TOML 配置",
        text: `[mcp_servers.pw]\ncommand = ${JSON.stringify(cmd)}\nargs = ["mcp"]`
      };
    case "cursor":
      return {
        id: "cursor",
        label: " Cursor 配置",
        text: JSON.stringify({ mcpServers: { pw: { command: cmd, args: ["mcp"] } } }, null, 2)
      };
    case "vscode":
      return {
        id: "vscode",
        label: " VS Code 配置",
        text: JSON.stringify({ servers: { pw: { type: "stdio", command: cmd, args: ["mcp"] } } }, null, 2)
      };
    case "windsurf":
      return {
        id: "windsurf",
        label: " Windsurf 配置",
        text: JSON.stringify({ mcpServers: { pw: { command: cmd, args: ["mcp"] } } }, null, 2)
      };
    case "generic":
      return {
        id: "generic",
        label: "通用 JSON 配置",
        text: JSON.stringify({ mcpServers: { pw: { type: "stdio", command: cmd, args: ["mcp"] } } }, null, 2)
      };
  }
}

/**
 * 生成各客户端的本机 HTTP 配置。Token 不写明文，按各客户端自己的写法从环境变量 PW_MCP_TOKEN 取：
 * Claude Code `${PW_MCP_TOKEN}`；Codex `bearer_token_env_var`（它的 http_headers 不展开变量）；
 * Cursor、Windsurf `${env:PW_MCP_TOKEN}`；VS Code 用 `${input:...}` 首次连接时提示输入并由它保存。
 */
export function buildHttpConfig(clientId: McpGuideClientId, url: string): Snippet {
  const auth = "Bearer ${PW_MCP_TOKEN}";
  const envAuth = "Bearer ${env:PW_MCP_TOKEN}";
  switch (clientId) {
    case "claude_code":
      return {
        id: "claude_code",
        label: " Claude Code HTTP 配置",
        text: JSON.stringify(
          { mcpServers: { pw: { type: "http", url, headers: { Authorization: auth } } } },
          null,
          2
        )
      };
    case "codex":
      return {
        id: "codex",
        label: " Codex HTTP 配置",
        text: `[mcp_servers.pw]\nurl = ${JSON.stringify(url)}\nbearer_token_env_var = "PW_MCP_TOKEN"`
      };
    case "cursor":
      return {
        id: "cursor",
        label: " Cursor HTTP 配置",
        text: JSON.stringify(
          { mcpServers: { pw: { url, headers: { Authorization: envAuth } } } },
          null,
          2
        )
      };
    case "vscode":
      return {
        id: "vscode",
        label: " VS Code HTTP 配置",
        text: JSON.stringify(
          {
            inputs: [
              { type: "promptString", id: "pw-mcp-token", description: "1e9-PassWord MCP Token", password: true }
            ],
            servers: { pw: { type: "http", url, headers: { Authorization: "Bearer ${input:pw-mcp-token}" } } }
          },
          null,
          2
        )
      };
    case "windsurf":
      return {
        id: "windsurf",
        label: " Windsurf HTTP 配置",
        text: JSON.stringify(
          { mcpServers: { pw: { serverUrl: url, headers: { Authorization: envAuth } } } },
          null,
          2
        )
      };
    case "generic":
      return {
        id: "generic",
        label: "通用 HTTP 配置",
        text: JSON.stringify(
          { mcpServers: { pw: { type: "http", url, headers: { Authorization: auth } } } },
          null,
          2
        )
      };
  }
}

export const httpTokenEnvSnippets = {
  powershell: '[Environment]::SetEnvironmentVariable("PW_MCP_TOKEN", "<粘贴此处复制的 Token>", "User")',
  posix: 'echo \'export PW_MCP_TOKEN="<粘贴此处复制的 Token>"\' >> ~/.profile'
} as const;

/** [命令, 作用] */
export const cliCommands: [string, string][] = [
  ["pw status", "看是否已解锁、同步和 SSH 代理状态"],
  ["pw search <关键词>", "按标题、网址、标签、字段名找条目，不显示值"],
  ["pw ls [--group <分组>]", "列出条目，不显示值"],
  ["pw show <条目>", "看条目和每个字段的 pw:// 引用，值隐藏"],
  ["pw run -- <命令>", "把 .pw.toml 和环境变量里的 pw:// 引用换成值再运行，输出里的密钥遮成 ***"],
  ["pw totp <条目>", "当前一次性验证码"],
  ["pw gen", "生成随机密码"],
  ["pw lock / pw unlock", "锁定 / 解锁"],
  ["pw --help、pw <命令> --help", "全部命令和参数；任何命令加 --json 输出给脚本读"]
];

export const pwToml = `[env]
OPENAI_API_KEY = "pw://个人/OpenAI/密钥"
DATABASE_URL = "pw://工作/测试库/连接串"`;

export const runExample = "pw run -- npm start";

/** 可以直接粘进 CLAUDE.md / AGENTS.md 的说明 */
export const aiRules = `## 密钥（1e9-PassWord）

- 密钥存在本机的 1e9-PassWord（命令 \`pw\`，MCP 服务名 \`pw\`）。不要把密钥值写进代码、配置文件、日志或对话。
- 程序要用密钥：在项目根目录的 \`.pw.toml\` 的 \`[env]\` 里写引用（\`pw://分组/条目/字段\`），再用 \`pw run -- <命令>\` 运行；输出里的密钥会被遮成 \`***\`。\`.pw.toml\` 里只有引用，可以提交。
- 找条目用 \`pw search <关键词> --json\`，看字段引用用 \`pw show <条目> --json\`，都不返回值；用 MCP 时对应 search、get_ref、run。
- 不运行 \`pw get --reveal\` 这类会打印明文的命令；用户要看值，请用户在桌面程序里看。
- 报“已锁定”时请用户在桌面程序里解锁，不要索要或输入主密码。
- 高敏感条目每次读取都会弹本机确认框：读之前先告诉用户读哪个、为什么；被拒或超时就如实告诉用户，不要重试或绕过。
- 命令行或 MCP 报“已关闭”，是用户在桌面程序「设置 → 本机接入」里关掉了，由用户决定是否打开。
`;
