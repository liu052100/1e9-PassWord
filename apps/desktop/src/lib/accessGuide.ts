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
