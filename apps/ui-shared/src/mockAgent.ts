import {
  NOTES_FIELD_ID,
  PROTOCOL_VERSION,
  worksWhileLocked,
  type AttachmentMeta,
  type BackupInfo,
  type BackupSettings,
  type ChannelSettings,
  type CheckupEntry,
  type Channel,
  type DeviceSummary,
  type FieldKind,
  type FillCandidate,
  type GroupSummary,
  type HistoryEntry,
  type ItemDetail,
  type ItemPatch,
  type ItemSummary,
  type LogAction,
  type LogEntry,
  type LogOutcome,
  type Mode,
  type PasswordPolicy,
  type PendingEnrollment,
  type PendingStatus,
  type Request,
  type Response,
  type Sensitivity,
  type SharedFrom,
  type SharedGroupStatus,
  type ShareGroup,
  type ShareJoinState,
  type ShareMember,
  type SharePending,
  type ShareRole,
  type Template,
  type UnclaimedInvite
} from "./proto";
import {
  createSystemClock,
  createSystemRng,
  extractHostname,
  matchUrlKind,
  siteOf,
  usernameField,
  type Clock,
  type Rng
} from "./utils";

interface StoredField {
  id: string;
  label: string;
  kind: FieldKind;
  value: string;
}

interface StoredVersion {
  version: number;
  group_id: string;
  template: string;
  title: string;
  urls: string[];
  fields: StoredField[];
  notes: string;
  tags: string[];
  attachments: AttachmentMeta[];
  sensitivity: Sensitivity;
  ai_readable: boolean;
  updated_at: string;
  updated_by_device: string;
  device_name: string;
  trashed: boolean;
}

interface StoredItem {
  id: string;
  created_at: string;
  versions: StoredVersion[];
}

export interface HighSensitivityPromptInfo {
  actionLabel: string;
  itemId: string;
  itemTitle: string;
  channel: Channel;
}

export type MockShareScenario =
  | "default"
  | "rotating"
  | "rotating_empty"
  | "blocked"
  | "awaiting"
  | "outdated"
  | "local_only"
  | "sync_error"
  | "editable_member"
  | "first_share"
  | "move_incomplete"
  | "reunlock_required";

export interface MockAgentOptions {
  initialized?: boolean;
  locked?: boolean;
  mode?: Mode;
  masterPassword?: string;
  channel?: Channel;
  clock?: Clock;
  rng?: Rng;
  shareScenario?: MockShareScenario;
  /** status / hello 报告的 agent 版本（桌面测试用它模拟“后台程序版本不一致”）；缺省 0.1.0-mock */
  agentVersion?: string;
  onConfirmHighSensitivity?: (info: HighSensitivityPromptInfo) => Promise<boolean>;
}

export interface MockAgent {
  request(req: Request, channelOverride?: Channel): Promise<Response>;
}

const CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LOWERCASE = "abcdefghijklmnopqrstuvwxyz";
const UPPERCASE = "ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS = "0123456789";
const SYMBOLS = "!@#$%^&*()-_=+[]{};:,.<>?/~";
const AMBIGUOUS = "0O1lI";

/** 接口说明第 66 条：第一个非空白的 TOTP 字段才算配置了验证码（模板自带的空字段不算）。 */
function configuredTotp(fields: StoredField[]): StoredField | undefined {
  return fields.find((f) => f.kind === "totp" && f.value.trim() !== "");
}

export const BUILTIN_TEMPLATES: Template[] = [
  {
    id: "login",
    name: "登录",
    builtin: true,
    fields: [
      { label: "用户名", kind: "text" },
      { label: "密码", kind: "password" },
      { label: "网址", kind: "url" },
      { label: "一次性验证码", kind: "totp" }
    ]
  },
  {
    id: "api_key",
    name: "API 密钥",
    builtin: true,
    fields: [
      { label: "密钥", kind: "password" },
      { label: "所属平台", kind: "text" },
      { label: "到期日", kind: "date" }
    ]
  },
  {
    id: "database",
    name: "数据库",
    builtin: true,
    fields: [
      { label: "主机", kind: "text" },
      { label: "端口", kind: "text" },
      { label: "库名", kind: "text" },
      { label: "用户名", kind: "text" },
      { label: "密码", kind: "password" }
    ]
  },
  {
    id: "server",
    name: "服务器",
    builtin: true,
    fields: [
      { label: "主机", kind: "text" },
      { label: "端口", kind: "text" },
      { label: "用户名", kind: "text" },
      { label: "密码", kind: "password" },
      { label: "备注", kind: "multiline" }
    ]
  },
  {
    id: "ssh_key",
    name: "SSH 密钥",
    builtin: true,
    fields: [
      { label: "私钥", kind: "ssh_private_key" },
      { label: "公钥", kind: "text" },
      { label: "指纹", kind: "text" },
      { label: "备注", kind: "multiline" }
    ]
  },
  {
    id: "secure_note",
    name: "安全笔记",
    builtin: true,
    fields: [{ label: "正文", kind: "multiline" }]
  }
];

function generateFakeSecretKey(accountId: string, rng: Rng): string {
  const prefix = accountId.replace(/-/g, "").slice(0, 6).toUpperCase();
  const firstChar = CROCKFORD[rng.below(8)]!;
  const chars = (len: number) => {
    let s = "";
    for (let i = 0; i < len; i++) s += CROCKFORD[rng.below(CROCKFORD.length)];
    return s;
  };
  return `A1-${prefix}-${firstChar}${chars(5)}-${chars(5)}-${chars(5)}-${chars(5)}-${chars(5)}`;
}

function deterministicTotpCode(seedStr: string, unixSecs: number, period = 30): string {
  const step = Math.floor(unixSecs / period);
  let h = 2166136261 >>> 0;
  const input = `${seedStr}:${step}`;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619) >>> 0;
  }
  return String(h % 1000000).padStart(6, "0");
}

function generatePasswordWithRng(policy: PasswordPolicy, rng: Rng): string | null {
  const length = policy.length ?? 20;
  const lo = policy.lowercase ?? true;
  const up = policy.uppercase ?? true;
  const di = policy.digits ?? true;
  const sy = policy.symbols ?? true;
  const avoid = policy.avoid_ambiguous ?? false;

  if (length < 4 || length > 256) return null;
  const filter = (s: string) =>
    [...s].filter((c) => !avoid || !AMBIGUOUS.includes(c));

  const classes: string[][] = [];
  if (lo) classes.push(filter(LOWERCASE));
  if (up) classes.push(filter(UPPERCASE));
  if (di) classes.push(filter(DIGITS));
  if (sy) classes.push(filter(SYMBOLS));

  if (classes.length === 0 || length < classes.length) return null;
  const all = classes.flat();
  const out: string[] = [];
  for (const cls of classes) {
    out.push(cls[rng.below(cls.length)]!);
  }
  while (out.length < length) {
    out.push(all[rng.below(all.length)]!);
  }
  for (let i = out.length - 1; i >= 1; i--) {
    const j = rng.below(i + 1);
    const tmp = out[i]!;
    out[i] = out[j]!;
    out[j] = tmp;
  }
  return out.join("");
}

export function createMockAgent(opts: MockAgentOptions = {}): MockAgent {
  const clock = opts.clock ?? createSystemClock();
  const rng = opts.rng ?? createSystemRng();
  let defaultChannel: Channel = opts.channel ?? "desktop";

  let initialized = opts.initialized ?? true;
  let locked = opts.locked ?? false;
  let mode: Mode = opts.mode ?? "local";
  let masterPassword = opts.masterPassword ?? "";
  let accountId = "1e9f7f2a-94c1-4d80-855b-9e1470000001";
  let deviceId = "55555555-5555-4555-8555-555555555501";
  let deviceName = "Windows 11 工作站";
  let secretKey = "A1-1E9F7F-2A94C1-D8035-5B9E1-47A20-C91B3";
  let serverUrl: string | null = mode === "sync" ? "https://vault.demo.example" : null;
  let lastSyncAt: string | null = mode === "sync" ? "2026-12-14T09:10:00Z" : null;
  let lastBackupAt: string | null = "2026-12-14T09:12:00Z";
  let joinState: { status: "none" | "pending" | "approved"; pairing_code?: string; expires_at?: string } = {
    status: "none"
  };

  const channelSettings: ChannelSettings = { cli: true, mcp: true };

  function generateHexToken(): string {
    const HEX = "0123456789abcdef";
    let out = "";
    for (let i = 0; i < 64; i++) out += HEX[rng.below(16)];
    return out;
  }

  let mcpHttpEnabled = false;
  let mcpHttpPort = 7865;
  let mcpHttpAllowRun = false;
  let mcpHttpToken = generateHexToken();

  function mcpHttpRuntime(): { running: boolean; error: string | null } {
    if (!mcpHttpEnabled || !channelSettings.mcp) {
      return { running: false, error: null };
    }
    if (mcpHttpPort === 7866) {
      return { running: false, error: "端口 7866 已被其他程序占用，请更换端口后重试" };
    }
    return { running: true, error: null };
  }

  let backupSettings: BackupSettings = {
    enabled: true,
    dir: "%USERPROFILE%\\Documents\\1e9-PassWord 备份",
    keep: 30,
    last_backup_at: lastBackupAt
  };

  let backups: BackupInfo[] = [
    {
      path: "%USERPROFILE%\\Documents\\1e9-PassWord 备份\\backup-20261214-0912.1e9pw",
      created_at: "2026-12-14T09:12:00Z",
      bytes: 48620
    },
    {
      path: "%USERPROFILE%\\Documents\\1e9-PassWord 备份\\backup-20261213-0900.1e9pw",
      created_at: "2026-12-13T09:00:00Z",
      bytes: 47210
    }
  ];

  const shareScenario: MockShareScenario = opts.shareScenario ?? "default";
  const agentVersion = opts.agentVersion ?? "0.1.0-mock";
  let ownerIdentityEnabled = shareScenario !== "first_share";
  // 未完成的跨组移动：原条目编号 → 已建副本和目标分组
  const pendingMoves = new Map<string, { copyId: string; dest: string }>();
  let reunlockPending = shareScenario === "reunlock_required";

  const groups: Array<{
    id: string;
    name: string;
    icon: string;
    default_sensitivity: Sensitivity;
    version: number;
    shared_from?: SharedFrom;
  }> = [
    { id: "11111111-1111-4111-8111-000000000001", name: "个人", icon: "○", default_sensitivity: "normal", version: 1 },
    { id: "11111111-1111-4111-8111-000000000002", name: "公司", icon: "◆", default_sensitivity: "high", version: 2 },
    { id: "11111111-1111-4111-8111-000000000003", name: "项目-ycc", icon: "◇", default_sensitivity: "normal", version: 1 },
    { id: "11111111-1111-4111-8111-000000000004", name: "基础设施", icon: "⬡", default_sensitivity: "high", version: 1 },
    {
      id: "11111111-1111-4111-8111-000000000005",
      name: "团队运维",
      icon: "◈",
      default_sensitivity: "normal",
      version: 1,
      shared_from: {
        link_id: "33333333-3333-4333-8333-000000000001",
        owner_name: "陈明",
        role: shareScenario === "editable_member" ? "edit" : "read",
        rotating: shareScenario === "rotating"
      }
    }
  ];

  const sharedGroupStatuses = new Map<string, SharedGroupStatus>([
    [
      "33333333-3333-4333-8333-000000000001",
      {
        group_id: "11111111-1111-4111-8111-000000000005",
        link_id: "33333333-3333-4333-8333-000000000001",
        role: shareScenario === "editable_member" ? "edit" : "read",
        rotating: shareScenario === "rotating",
        local_only: shareScenario === "local_only",
        last_sync_at: "2026-12-14T09:10:00Z",
        error: shareScenario === "sync_error" ? "server_unreachable" : null
      }
    ]
  ]);

  interface MockPendingRecord extends SharePending {
    expected_code: string;
    failed_attempts: number;
  }

  interface MockOwnedShare {
    group_id: string;
    rotation_id: string | null;
    blocked_item_id: string | null;
    invites: UnclaimedInvite[];
    awaiting_invites: string[];
    confirm_recipients?: ShareMember[];
    members: ShareMember[];
    pending: MockPendingRecord[];
  }

  const seededMembers: ShareMember[] = [
    {
      member_id: "99999999-9999-4999-8999-000000000001",
      member_name: "林晓",
      role: "edit",
      status: "active",
      joined_at: "2026-12-10T08:30:00Z",
      last_sync_at: "2026-12-14T09:08:00Z",
      share_version: 2
    },
    {
      member_id: "99999999-9999-4999-8999-000000000002",
      member_name: "周涛",
      role: "read",
      status: "active",
      joined_at: "2026-12-12T14:20:00Z",
      last_sync_at: "2026-12-14T08:50:00Z",
      share_version: 1
    }
  ];

  const ownedShares = new Map<string, MockOwnedShare>([
    [
      "11111111-1111-4111-8111-000000000003",
      {
        group_id: "11111111-1111-4111-8111-000000000003",
        rotation_id:
          shareScenario === "rotating" || shareScenario === "rotating_empty" || shareScenario === "blocked"
            ? "44444444-4444-4444-8444-000000000001"
            : null,
        blocked_item_id: shareScenario === "blocked" ? "22222222-2222-4222-8222-000000000004" : null,
        invites: [
          {
            inv: "88888888-8888-4888-8888-000000000001",
            role: "read",
            expires_at: "2026-12-16T09:00:00Z",
            state: "open"
          }
        ],
        awaiting_invites: shareScenario === "awaiting" ? ["88888888-8888-4888-8888-000000000099"] : [],
        confirm_recipients:
          shareScenario === "rotating"
            ? [seededMembers[0]!]
            : shareScenario === "rotating_empty"
              ? []
              : undefined,
        members: seededMembers.map((m) => ({ ...m })),
        pending: [
          {
            status: (shareScenario === "awaiting" ? "waiting_reveal" : "ready") as PendingStatus,
            member_id: "99999999-9999-4999-8999-000000000003",
            member_name: "王敏",
            role: "read",
            expires_at: "2026-12-16T09:00:00Z",
            expected_code: "048291",
            failed_attempts: 0
          }
        ]
      }
    ]
  ]);

  interface MockJoinRecord {
    join_id: string;
    status: ShareJoinState["status"];
    owner_name: string;
    group_name: string;
    role: ShareRole;
    expires_at: string;
    code?: string;
    link_id?: string;
    url_hint: string;
  }

  const pendingJoins = new Map<string, MockJoinRecord>();

  const templates: Template[] = BUILTIN_TEMPLATES.map((t) => ({ ...t, fields: [...t.fields] }));

  let devices: DeviceSummary[] = [
    {
      id: deviceId,
      name: "Windows 11 工作站",
      platform: "windows",
      created_at: "2026-12-01T08:00:00Z",
      last_seen_at: "2026-12-14T09:12:00Z",
      is_current: true
    },
    {
      id: "55555555-5555-4555-8555-555555555502",
      name: "1e9 笔记本 (Linux Mint)",
      platform: "linux",
      created_at: "2026-12-03T10:20:00Z",
      last_seen_at: "2026-12-14T08:40:00Z",
      is_current: false
    }
  ];

  let pendingEnrollments: PendingEnrollment[] = [
    {
      id: "66666666-6666-4666-8666-666666666601",
      name: "测试备用开发机 (Linux)",
      platform: "linux",
      created_at: "2026-12-14T09:10:00Z",
      expires_at: "2026-12-14T09:20:00Z"
    }
  ];

  const items: StoredItem[] = [
    {
      id: "22222222-2222-4222-8222-000000000001",
      created_at: "2026-09-01T10:00:00Z",
      versions: [
        {
          version: 1,
          group_id: groups[1]!.id,
          template: "login",
          title: "公司 VPN 初始网关",
          urls: ["https://vpn-old.corp-demo.internal"],
          fields: [
            { id: "f_vpnuser1", label: "用户名", kind: "text", value: "lin.zhou@corp-demo.internal" },
            { id: "f_vpnpwd01", label: "密码", kind: "password", value: "Demo$Vpn_OldV1!FakeOnly" },
            { id: "f_vpnurl01", label: "网址", kind: "url", value: "https://vpn-old.corp-demo.internal" }
          ],
          notes: "初始建档版本（假数据）。",
          tags: ["内网入口"],
          attachments: [],
          sensitivity: "high",
          ai_readable: false,
          updated_at: "2026-09-01T10:00:00Z",
          updated_by_device: deviceId,
          device_name: "Windows 11 桌面端",
          trashed: false
        },
        {
          version: 2,
          group_id: groups[1]!.id,
          template: "login",
          title: "公司 VPN 核心网关",
          urls: ["https://vpn.corp-demo.internal"],
          fields: [
            { id: "f_vpnuser1", label: "用户名", kind: "text", value: "lin.zhou@corp-demo.internal" },
            { id: "f_vpnpwd01", label: "密码", kind: "password", value: "Demo$Vpn_OldV2!FakeOnly" },
            { id: "f_vpnurl01", label: "网址", kind: "url", value: "https://vpn.corp-demo.internal" },
            { id: "f_vpntotp1", label: "一次性验证码", kind: "totp", value: "JBSWY3DPEHPK3PXP" }
          ],
          notes: "绑定 TOTP 密钥（假数据）。",
          tags: ["内网入口", "2FA"],
          attachments: [],
          sensitivity: "high",
          ai_readable: false,
          updated_at: "2026-09-03T11:05:00Z",
          updated_by_device: deviceId,
          device_name: "Windows 11 桌面端",
          trashed: false
        },
        {
          version: 3,
          group_id: groups[1]!.id,
          template: "login",
          title: "公司 VPN 核心网关",
          urls: ["https://vpn.corp-demo.internal", "https://sso.corp-demo.internal"],
          fields: [
            { id: "f_vpnuser1", label: "用户名", kind: "text", value: "lin.zhou@corp-demo.internal" },
            { id: "f_vpnpwd01", label: "密码", kind: "password", value: "Demo$Vpn_OldV3!FakeOnly" },
            { id: "f_vpnurl01", label: "网址", kind: "url", value: "https://vpn.corp-demo.internal" },
            { id: "f_vpntotp1", label: "一次性验证码", kind: "totp", value: "JBSWY3DPEHPK3PXP" }
          ],
          notes: "更新备用 SSO 网址。",
          tags: ["内网入口", "必检确认"],
          attachments: [],
          sensitivity: "high",
          ai_readable: false,
          updated_at: "2026-11-19T18:22:00Z",
          updated_by_device: "55555555-5555-4555-8555-555555555502",
          device_name: "1e9 笔记本 (Linux Mint)",
          trashed: false
        },
        {
          version: 4,
          group_id: groups[1]!.id,
          template: "login",
          title: "公司 VPN 核心网关",
          urls: ["https://vpn.corp-demo.internal"],
          fields: [
            { id: "f_vpnuser1", label: "用户名", kind: "text", value: "lin.zhou@corp-demo.internal" },
            { id: "f_vpnpwd01", label: "密码", kind: "password", value: "Demo$Vpn_9842!Glass#FakeOnly" },
            { id: "f_vpnurl01", label: "网址", kind: "url", value: "https://vpn.corp-demo.internal" },
            { id: "f_vpntotp1", label: "一次性验证码", kind: "totp", value: "JBSWY3DPEHPK3PXP" }
          ],
          notes: "内网跳板维护窗口每周三凌晨 02:00。",
          tags: ["内网入口", "必检确认"],
          attachments: [
            {
              blob_id: "77777777-7777-4777-8777-000000000001",
              name: "corp-vpn-ca-demo.crt",
              size: 4300
            }
          ],
          sensitivity: "high",
          ai_readable: false,
          updated_at: "2026-12-14T09:05:00Z",
          updated_by_device: deviceId,
          device_name: "Windows 11 桌面端",
          trashed: false
        }
      ]
    },
    {
      id: "22222222-2222-4222-8222-000000000002",
      created_at: "2026-10-10T12:00:00Z",
      versions: [
        {
          version: 1,
          group_id: groups[0]!.id,
          template: "login",
          title: "GitHub 个人主账号",
          urls: ["https://github.com"],
          fields: [
            { id: "f_ghuser01", label: "用户名", kind: "text", value: "dev_lin@example.org" },
            { id: "f_ghpwd001", label: "密码", kind: "password", value: "Demo!Gh_7731*Crystal#FakePwd" },
            { id: "f_ghurl001", label: "网址", kind: "url", value: "https://github.com" },
            { id: "f_ghtotp01", label: "一次性验证码", kind: "totp", value: "GEZDGNBVGY3TQOJQ" }
          ],
          notes: "个人开源仓库主账号（虚构假数据）。",
          tags: ["开源", "2FA"],
          attachments: [],
          sensitivity: "normal",
          ai_readable: false,
          updated_at: "2026-12-13T22:15:00Z",
          updated_by_device: "55555555-5555-4555-8555-555555555502",
          device_name: "1e9 笔记本 (Linux Mint)",
          trashed: false
        }
      ]
    },
    {
      id: "22222222-2222-4222-8222-000000000003",
      created_at: "2026-11-01T10:00:00Z",
      versions: [
        {
          version: 1,
          group_id: groups[1]!.id,
          template: "api_key",
          title: "阿里云 RAM 主控密钥",
          urls: ["https://ram.console.aliyun.com"],
          fields: [
            { id: "f_alikey01", label: "密钥", kind: "password", value: "DemoSecret_AliRam_0091FakeKeyX82" },
            { id: "f_aliplat1", label: "所属平台", kind: "text", value: "LTAI5tDemoFakeKey9921" },
            { id: "f_alidate1", label: "到期日", kind: "date", value: "2027-03-01" }
          ],
          notes: "季度轮换主控凭证（虚构假数据）。",
          tags: ["云平台", "季度轮换"],
          attachments: [],
          sensitivity: "high",
          ai_readable: false,
          updated_at: "2026-12-11T14:00:00Z",
          updated_by_device: deviceId,
          device_name: "Windows 11 桌面端",
          trashed: false
        }
      ]
    },
    {
      id: "22222222-2222-4222-8222-000000000004",
      created_at: "2026-11-12T08:00:00Z",
      versions: [
        {
          version: 1,
          group_id: groups[2]!.id,
          template: "database",
          title: "测试库 (PostgreSQL 16)",
          urls: ["postgresql://10.24.0.18:5432/ycc_staging"],
          fields: [
            { id: "f_pghost01", label: "主机", kind: "text", value: "10.24.0.18" },
            { id: "f_pgport01", label: "端口", kind: "text", value: "5432" },
            { id: "f_pgdb0001", label: "库名", kind: "text", value: "ycc_staging" },
            { id: "f_pguser01", label: "用户名", kind: "text", value: "ycc_tester" },
            { id: "f_pgpwd001", label: "密码", kind: "password", value: "pg_DemoStaging_2026!FakeConn" }
          ],
          notes: "允许 MCP 读取用于本地集成测试。",
          tags: ["MCP可读", "测试环境"],
          attachments: [],
          sensitivity: "normal",
          ai_readable: true,
          updated_at: "2026-12-14T08:12:00Z",
          updated_by_device: "55555555-5555-4555-8555-555555555502",
          device_name: "1e9 笔记本 (Linux Mint)",
          trashed: false
        }
      ]
    },
    {
      id: "22222222-2222-4222-8222-000000000005",
      created_at: "2026-12-01T09:00:00Z",
      versions: [
        {
          version: 1,
          group_id: groups[3]!.id,
          template: "ssh_key",
          title: "备用同步机 SSH 主密钥",
          urls: ["ssh://198.51.100.42:22"],
          fields: [
            {
              id: "f_sshpriv1",
              label: "私钥",
              kind: "ssh_private_key",
              value: "-----BEGIN OPENSSH PRIVATE KEY-----\nDemoFakeEd25519KeyMaterialOnlyNotARealKey\n-----END OPENSSH PRIVATE KEY-----"
            },
            { id: "f_sshpub01", label: "公钥", kind: "text", value: "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIDemoFakePublicKey1e9PassWord" },
            { id: "f_sshfp001", label: "指纹", kind: "text", value: "SHA256:xK9pFakeDemoFingerprint77" },
            { id: "f_sshnote1", label: "备注", kind: "multiline", value: "高敏感签名确认" }
          ],
          notes: "每次 ssh-agent 签名均需本机人工确认。",
          tags: ["ssh-agent", "ed25519"],
          attachments: [],
          sensitivity: "high",
          ai_readable: false,
          updated_at: "2026-12-07T15:30:00Z",
          updated_by_device: deviceId,
          device_name: "Windows 11 桌面端",
          trashed: false
        }
      ]
    },
    {
      id: "22222222-2222-4222-8222-000000000006",
      created_at: "2026-12-05T10:00:00Z",
      versions: [
        {
          version: 1,
          group_id: groups[0]!.id,
          template: "api_key",
          title: "OpenAI 开发沙盒密钥",
          urls: ["https://platform.openai.com"],
          fields: [
            { id: "f_oaikey01", label: "密钥", kind: "password", value: "sk-proj-DemoFakeOnly0000NoRealKey9999" },
            { id: "f_oaiplat1", label: "所属平台", kind: "text", value: "OpenAI API ($20 沙盒限额)" },
            { id: "f_oaidate1", label: "到期日", kind: "date", value: "2027-06-30" }
          ],
          notes: "月度限额 $20，供本地开发调试。",
          tags: ["MCP可读", "AI代理"],
          attachments: [],
          sensitivity: "normal",
          ai_readable: true,
          updated_at: "2026-12-09T11:20:00Z",
          updated_by_device: deviceId,
          device_name: "Windows 11 桌面端",
          trashed: false
        }
      ]
    },
    {
      id: "22222222-2222-4222-8222-000000000007",
      created_at: "2026-11-28T09:00:00Z",
      versions: [
        {
          version: 1,
          group_id: groups[4]!.id,
          template: "server",
          title: "Linux Mint 构建测试机",
          urls: ["ssh://192.168.50.21:22"],
          fields: [
            { id: "f_srvhost1", label: "主机", kind: "text", value: "192.168.50.21" },
            { id: "f_srvport1", label: "端口", kind: "text", value: "22" },
            { id: "f_srvuser1", label: "用户名", kind: "text", value: "ci-runner" },
            { id: "f_srvpwd01", label: "密码", kind: "password", value: "pg_DemoStaging_2026!FakeConn" },
            { id: "f_srvnote1", label: "备注", kind: "multiline", value: "内网构建节点" }
          ],
          notes: "内网测试机虚构凭据。",
          tags: ["内网CI"],
          attachments: [],
          sensitivity: "normal",
          ai_readable: false,
          updated_at: "2026-11-30T17:10:00Z",
          updated_by_device: "55555555-5555-4555-8555-555555555502",
          device_name: "1e9 笔记本 (Linux Mint)",
          trashed: false
        }
      ]
    },
    {
      // 第 66 条：按登录模板新建、没填验证码种子（只有空白）——不算配置了验证码
      id: "22222222-2222-4222-8222-000000000066",
      created_at: "2026-12-01T09:00:00Z",
      versions: [
        {
          version: 1,
          group_id: groups[0]!.id,
          template: "login",
          title: "团队 Wiki（未配置验证码）",
          urls: ["https://wiki.corp-demo.internal"],
          fields: [
            { id: "f_wikiuser", label: "用户名", kind: "text", value: "wiki_reader@corp-demo.internal" },
            { id: "f_wikipwd1", label: "密码", kind: "password", value: "wiki2024" },
            { id: "f_wikiurl1", label: "网址", kind: "url", value: "https://wiki.corp-demo.internal" },
            { id: "f_wikitotp", label: "一次性验证码", kind: "totp", value: "   " }
          ],
          notes: "",
          tags: [],
          attachments: [],
          sensitivity: "normal",
          ai_readable: false,
          updated_at: "2026-12-01T09:00:00Z",
          updated_by_device: "55555555-5555-4555-8555-555555555502",
          device_name: "1e9 笔记本 (Linux Mint)",
          trashed: false
        }
      ]
    },
    {
      id: "22222222-2222-4222-8222-000000000008",
      created_at: "2026-11-15T10:00:00Z",
      versions: [
        {
          version: 1,
          group_id: groups[0]!.id,
          template: "secure_note",
          title: "应急卡与新设备配对备忘",
          urls: [],
          fields: [
            {
              id: "f_notebody",
              label: "正文",
              kind: "multiline",
              value: "纸质应急卡存放于家用防火盒；新设备执行 pw join 后在已登录桌面端输入 6 位配对码批准。"
            }
          ],
          notes: "离线灾备说明。",
          tags: ["灾备"],
          attachments: [],
          sensitivity: "normal",
          ai_readable: false,
          updated_at: "2026-11-15T10:00:00Z",
          updated_by_device: deviceId,
          device_name: "Windows 11 桌面端",
          trashed: false
        }
      ]
    },
    {
      id: "22222222-2222-4222-8222-000000000009",
      created_at: "2026-10-01T10:00:00Z",
      versions: [
        {
          version: 1,
          group_id: groups[1]!.id,
          template: "login",
          title: "GitHub 组织发布号",
          urls: ["https://github.com"],
          fields: [
            { id: "f_ghorgusr", label: "用户名", kind: "text", value: "release-bot@corp-demo.internal" },
            { id: "f_ghorgpwd", label: "密码", kind: "password", value: "Demo$GhOrgRelease_2026!Fake" },
            { id: "f_ghorgurl", label: "网址", kind: "url", value: "https://github.com" }
          ],
          notes: "组织发版机器人账号（高敏感）。",
          tags: ["发版", "高敏"],
          attachments: [],
          sensitivity: "high",
          ai_readable: false,
          updated_at: "2026-12-10T10:00:00Z",
          updated_by_device: deviceId,
          device_name: "Windows 11 桌面端",
          trashed: false
        }
      ]
    },
    {
      id: "22222222-2222-4222-8222-000000000010",
      created_at: "2026-08-01T10:00:00Z",
      versions: [
        {
          version: 1,
          group_id: groups[2]!.id,
          template: "api_key",
          title: "已废弃旧版测试 Webhook 密钥",
          urls: ["https://hooks.demo.invalid"],
          fields: [
            { id: "f_oldhook1", label: "密钥", kind: "password", value: "whsec_OldDemoFakeHook001" }
          ],
          notes: "已在回收站等待 30 天自动清理。",
          tags: ["已废弃"],
          attachments: [],
          sensitivity: "normal",
          ai_readable: false,
          updated_at: "2026-12-05T12:00:00Z",
          updated_by_device: deviceId,
          device_name: "Windows 11 桌面端",
          trashed: true
        }
      ]
    }
  ];

  const logs: LogEntry[] = [
    {
      time: "2026-12-14T09:41:00Z",
      channel: "browser",
      pid: 18420,
      exe_path: "msedge.exe",
      action: "read",
      item_id: "22222222-2222-4222-8222-000000000001",
      item_title: "公司 VPN 核心网关",
      field_ids: ["f_vpnpwd01"],
      outcome: "confirmed",
      detail: "Windows Hello 确认通过 · 浏览器填充密码"
    },
    {
      time: "2026-12-14T09:15:00Z",
      channel: "cli",
      pid: 9924,
      exe_path: "pw.exe",
      action: "read",
      item_id: "22222222-2222-4222-8222-000000000001",
      item_title: "公司 VPN 核心网关",
      field_ids: ["f_vpnpwd01"],
      outcome: "denied",
      detail: "非交互终端调用 pw get --reveal，且未开 AI 可读"
    },
    {
      time: "2026-12-13T19:08:00Z",
      channel: "mcp",
      pid: 11204,
      exe_path: "pw.exe",
      action: "read",
      item_id: "22222222-2222-4222-8222-000000000004",
      item_title: "测试库 (PostgreSQL 16)",
      field_ids: ["f_pgpwd001"],
      outcome: "allowed",
      detail: "MCP 调用 get（条目已开启 AI 可读）"
    }
  ];

  /** 条目上次被填充或复制的先后 */
  const lastUsed = new Map<string, number>();

  function recordLog(
    channel: Channel,
    action: LogAction,
    outcome: LogOutcome,
    extra: Partial<Pick<LogEntry, "item_id" | "item_title" | "field_ids" | "detail">> = {}
  ) {
    logs.unshift({
      time: clock.iso(),
      channel,
      pid: 14820,
      exe_path: channel === "browser" ? "pw-native-host" : "1e9-PassWord",
      action,
      item_id: extra.item_id ?? null,
      item_title: extra.item_title ?? null,
      field_ids: extra.field_ids ?? [],
      outcome,
      detail: extra.detail ?? null
    });
  }

  function groupNameById(gid: string): string {
    return groups.find((g) => g.id === gid)?.name ?? "未分组";
  }

  function latestVersion(item: StoredItem): StoredVersion {
    return item.versions[item.versions.length - 1]!;
  }

  /** 与真实 agent 一致：需要本机确认时调用回调，拒绝返回 denied 响应，放行返回 null。 */
  async function confirmHigh(
    channel: Channel,
    item: StoredItem,
    title: string,
    actionLabel: string,
    deniedMessage: string
  ): Promise<Response | null> {
    if (!opts.onConfirmHighSensitivity) return null;
    const ok = await opts.onConfirmHighSensitivity({
      actionLabel,
      itemId: item.id,
      itemTitle: title,
      channel
    });
    if (ok) return null;
    return { type: "denied", reason: "user_rejected", message: deniedMessage };
  }

  function toSummary(item: StoredItem, ver: StoredVersion): ItemSummary {
    return {
      id: item.id,
      group_id: ver.group_id,
      group_name: groupNameById(ver.group_id),
      version: ver.version,
      template: ver.template,
      title: ver.title,
      urls: [...ver.urls],
      tags: [...ver.tags],
      fields: ver.fields.map((f) => ({ id: f.id, label: f.label, kind: f.kind })),
      sensitivity: ver.sensitivity,
      ai_readable: ver.ai_readable,
      has_totp: configuredTotp(ver.fields) !== undefined,
      attachment_count: ver.attachments.length,
      updated_at: ver.updated_at,
      trashed: ver.trashed
    };
  }

  // 接口说明第 60 条：备注也是机密。MCP 渠道或当前版、所查版任一为高敏感时 get_item 返回空备注，
  // 需要用 reveal 的伪字段 notes 取值。
  function toDetail(item: StoredItem, ver: StoredVersion, channel: Channel): ItemDetail {
    const hideNotes =
      channel === "mcp" || ver.sensitivity === "high" || latestVersion(item).sensitivity === "high";
    return {
      ...toSummary(item, ver),
      notes: hideNotes ? "" : ver.notes,
      attachments: ver.attachments.map((a) => ({ ...a })),
      created_at: item.created_at,
      updated_by_device: ver.updated_by_device
    };
  }

  function isSharedBoundaryGroup(groupId: string): boolean {
    const grp = groups.find((g) => g.id === groupId);
    if (grp?.shared_from) return true;
    const owned = ownedShares.get(groupId);
    if (!owned) return false;
    return (
      owned.rotation_id !== null ||
      owned.invites.length > 0 ||
      owned.pending.length > 0 ||
      owned.awaiting_invites.length > 0 ||
      owned.members.some((m) => m.status === "active")
    );
  }

  function checkGroupWriteAccess(groupId: string): Response | null {
    const grp = groups.find((g) => g.id === groupId);
    if (grp?.shared_from) {
      if (grp.shared_from.role === "read") {
        return {
          type: "denied",
          reason: "share_read_only",
          message: "当前共享分组为只读权限，无法修改、删除或移动条目"
        };
      }
      if (grp.shared_from.rotating) {
        return {
          type: "error",
          code: "group_rotating",
          message: "该共享分组正在换钥匙，暂时冻结写入"
        };
      }
    }
    const owned = ownedShares.get(groupId);
    if (owned?.rotation_id) {
      return {
        type: "error",
        code: "group_rotating",
        message: "该分组正在换钥匙，暂时冻结写入"
      };
    }
    return null;
  }

  function toShareJoinState(rec: MockJoinRecord): ShareJoinState {
    const base = {
      join_id: rec.join_id,
      owner_name: rec.owner_name,
      group_name: rec.group_name,
      role: rec.role,
      expires_at: rec.expires_at
    };
    if (rec.status === "pending") {
      return { ...base, status: "pending", code: rec.code ?? "053819" };
    }
    if (rec.status === "approved") {
      return { ...base, status: "approved", link_id: rec.link_id ?? rng.uuid() };
    }
    return { ...base, status: rec.status };
  }

  function toShareGroup(o: MockOwnedShare): ShareGroup {
    const out: ShareGroup = {
      group_id: o.group_id,
      rotation_id: o.rotation_id,
      blocked_item_id: o.blocked_item_id,
      invites: o.invites.map((i) => ({ ...i })),
      members: o.members.map((m) => ({ ...m })),
      pending: o.pending.map((p) => ({
        status: p.status,
        member_id: p.member_id,
        member_name: p.member_name,
        role: p.role,
        expires_at: p.expires_at
      }))
    };
    if (o.awaiting_invites.length > 0) {
      out.awaiting_invites = [...o.awaiting_invites];
    }
    if (o.confirm_recipients !== undefined) {
      out.confirm_recipients = o.confirm_recipients.map((m) => ({ ...m }));
    }
    return out;
  }

  function currentStatus(): Response {
    return {
      type: "status",
      agent_version: agentVersion,
      initialized,
      locked,
      mode: initialized ? mode : null,
      account_id: initialized ? accountId : null,
      device_id: initialized ? deviceId : null,
      device_name: initialized ? deviceName : null,
      server_url: initialized && mode === "sync" ? serverUrl : null,
      last_sync_at: initialized && mode === "sync" ? lastSyncAt : null,
      sync_error: null,
      pending_changes: 0,
      shared_groups:
        initialized && !locked
          ? [...sharedGroupStatuses.values()].map((s) => ({ ...s }))
          : undefined,
      last_backup_at: initialized ? lastBackupAt : null,
      backup_error: null,
      channels: { ...channelSettings },
      mcp_http: {
        enabled: mcpHttpEnabled,
        running: mcpHttpRuntime().running,
        port: mcpHttpPort,
        allow_run: mcpHttpAllowRun
      }
    };
  }

  function cloneFields(fields: StoredField[]): StoredField[] {
    return fields.map((f) => ({ ...f }));
  }

  function applyPatchToVersion(base: StoredVersion, patch: ItemPatch | undefined, moveToGroup?: string): StoredVersion | Response {
    const nextFields = cloneFields(base.fields);
    if (patch?.fields) {
      for (const ch of patch.fields) {
        if (ch.op === "add") {
          const newId = ch.id || rng.fieldId();
          if (nextFields.some((f) => f.id === newId)) {
            return { type: "error", code: "invalid_request", message: `字段编号 ${newId} 已存在` };
          }
          nextFields.push({
            id: newId,
            label: ch.label,
            kind: ch.kind,
            value: ch.value ?? ""
          });
        } else if (ch.op === "set") {
          const target = nextFields.find((f) => f.id === ch.id);
          if (!target) {
            return { type: "error", code: "invalid_request", message: `没有字段 ${ch.id}` };
          }
          if (ch.label !== undefined) target.label = ch.label;
          if (ch.kind !== undefined) target.kind = ch.kind;
          if (ch.value !== undefined) target.value = ch.value;
        } else if (ch.op === "remove") {
          const idx = nextFields.findIndex((f) => f.id === ch.id);
          if (idx < 0) {
            return { type: "error", code: "invalid_request", message: `没有字段 ${ch.id}` };
          }
          nextFields.splice(idx, 1);
        }
      }
    }

    let orderedFields = nextFields;
    if (patch?.field_order) {
      if (patch.field_order.length !== nextFields.length) {
        return { type: "error", code: "invalid_request", message: "field_order 长度不匹配" };
      }
      const byId = new Map(nextFields.map((f) => [f.id, f]));
      orderedFields = [];
      for (const id of patch.field_order) {
        const f = byId.get(id);
        if (!f) return { type: "error", code: "invalid_request", message: `field_order 缺少字段 ${id}` };
        orderedFields.push(f);
      }
    }

    let nextAttachments = base.attachments.map((a) => ({ ...a }));
    if (patch?.remove_attachments?.length) {
      const rem = new Set(patch.remove_attachments);
      nextAttachments = nextAttachments.filter((a) => !rem.has(a.blob_id));
    }
    if (patch?.add_attachments?.length) {
      for (const a of patch.add_attachments) {
        nextAttachments.push({ blob_id: a.blob_id, name: a.name, size: a.size });
      }
    }

    return {
      version: base.version + 1,
      group_id: moveToGroup ?? base.group_id,
      template: patch?.template ?? base.template,
      title: patch?.title ?? base.title,
      urls: patch?.urls ? [...patch.urls] : [...base.urls],
      fields: orderedFields,
      notes: patch?.notes ?? base.notes,
      tags: patch?.tags ? [...patch.tags] : [...base.tags],
      attachments: nextAttachments,
      sensitivity: patch?.sensitivity ?? base.sensitivity,
      ai_readable: patch?.ai_readable ?? base.ai_readable,
      updated_at: clock.iso(),
      updated_by_device: deviceId,
      device_name: deviceName,
      trashed: base.trashed
    };
  }

  return {
    async request(req: Request, channelOverride?: Channel): Promise<Response> {
      const channel = channelOverride ?? defaultChannel;

      if (req.type === "hello") {
        defaultChannel = req.channel;
        return {
          type: "hello",
          agent_version: agentVersion,
          protocol_version: PROTOCOL_VERSION,
          initialized,
          locked
        };
      }

      if (req.type === "status") {
        return currentStatus();
      }

      if (req.type === "open_desktop") {
        return channel === "browser" || channel === "cli"
          ? { type: "ok" }
          : { type: "denied", reason: "channel_not_allowed", message: "唤起桌面仅限浏览器和命令行" };
      }

      if (req.type === "init") {
        if (initialized) {
          return { type: "error", code: "already_initialized", message: "密码库已经初始化" };
        }
        if (!req.password || req.password.trim().length < 4) {
          return { type: "error", code: "invalid_request", message: "主密码长度不能少于 4 个字符" };
        }
        accountId = rng.uuid();
        deviceId = rng.uuid();
        deviceName = req.device_name?.trim() || "Windows 11 工作站";
        masterPassword = req.password;
        mode = req.server ? "sync" : "local";
        serverUrl = req.server ? req.server.server_url : null;
        lastSyncAt = req.server ? clock.iso() : null;
        lastBackupAt = clock.iso();
        backupSettings.last_backup_at = lastBackupAt;
        secretKey = generateFakeSecretKey(accountId, rng);
        initialized = true;
        locked = false;
        recordLog(channel, "admin", "allowed", { detail: `初始化完成（${mode === "sync" ? "同步模式" : "本地模式"}）` });
        return {
          type: "initialized",
          account_id: accountId,
          device_id: deviceId,
          mode,
          secret_key: secretKey
        };
      }

      if (req.type === "join") {
        if (!req.server_url.trim() || !req.secret_key.trim() || !req.password.trim()) {
          return { type: "error", code: "invalid_request", message: "请填写完整服务器地址、额外密钥与主密码" };
        }
        serverUrl = req.server_url.trim();
        secretKey = req.secret_key.trim();
        masterPassword = req.password;
        deviceName = req.device_name?.trim() || deviceName;
        const code = String(100000 + rng.below(900000));
        const exp = new Date(clock.now().getTime() + 10 * 60 * 1000).toISOString();
        joinState = { status: "pending", pairing_code: code, expires_at: exp };
        return {
          type: "join_state",
          status: "pending",
          pairing_code: code,
          expires_at: exp
        };
      }

      if (req.type === "join_status") {
        if (joinState.status === "pending") {
          // 模拟第二次轮询时已有设备批准完成
          joinState = { status: "approved", pairing_code: joinState.pairing_code, expires_at: joinState.expires_at };
          initialized = true;
          locked = false;
          mode = "sync";
          lastSyncAt = clock.iso();
          recordLog(channel, "admin", "allowed", { detail: "配对码已获批准并完成首次同步" });
        }
        return {
          type: "join_state",
          status: joinState.status,
          pairing_code: joinState.pairing_code ?? null,
          expires_at: joinState.expires_at ?? null
        };
      }

      if (req.type === "generate_password") {
        const val = generatePasswordWithRng(req, rng);
        if (!val) {
          return { type: "error", code: "invalid_request", message: "密码长度（4–256）或字符集参数不合法" };
        }
        return { type: "password", value: val };
      }

      if (req.type === "templates") {
        return {
          type: "templates",
          templates: templates.map((t) => ({ ...t, fields: [...t.fields] })),
          user_file: "%APPDATA%\\1e9pw\\templates.toml"
        };
      }

      if (!initialized && req.type !== "backup_restore" && req.type !== "backup_list") {
        return { type: "error", code: "not_initialized", message: "密码库尚未初始化" };
      }

      if (req.type === "unlock") {
        if (masterPassword && req.password !== masterPassword) {
          recordLog(channel, "unlock", "failed", { detail: "主密码或额外密钥校验失败" });
          return { type: "error", code: "unlock_failed", message: "主密码或额外密钥不正确" };
        }
        if (!req.password.trim()) {
          return { type: "error", code: "unlock_failed", message: "请输入主密码" };
        }
        locked = false;
        reunlockPending = false;
        recordLog(channel, "unlock", "allowed", { detail: "主密码解锁成功" });
        return { type: "ok" };
      }

      if (req.type === "lock") {
        locked = true;
        // 锁定清预览缓存，保留已落盘的进行中待办
        for (const [id, rec] of pendingJoins.entries()) {
          if (rec.status === "preview") pendingJoins.delete(id);
        }
        recordLog(channel, "lock", "allowed", { detail: "手动锁定，内存密钥已擦除" });
        return { type: "ok" };
      }

      if (locked && !worksWhileLocked(req)) {
        return { type: "error", code: "locked", message: "密码库已锁定，请先输入主密码解锁" };
      }

      switch (req.type) {
        case "list": {
          const wantTrashed = Boolean(req.trashed);
          const out = items
            .map((it) => ({ it, ver: latestVersion(it) }))
            .filter(({ ver }) => {
              if (ver.trashed !== wantTrashed) return false;
              if (req.group_id && ver.group_id !== req.group_id) return false;
              if (req.template && ver.template !== req.template) return false;
              if (req.tag && !ver.tags.includes(req.tag)) return false;
              return true;
            })
            .map(({ it, ver }) => toSummary(it, ver));
          return { type: "items", items: out };
        }

        case "search": {
          const q = req.query.trim().toLowerCase();
          const out = items
            .map((it) => ({ it, ver: latestVersion(it) }))
            .filter(({ ver }) => {
              if (ver.trashed) return false;
              if (req.group_id && ver.group_id !== req.group_id) return false;
              if (!q) return true;
              const hay = [
                ver.title,
                groupNameById(ver.group_id),
                ...ver.urls,
                ...ver.tags,
                // 第 60 条：搜索不匹配备注
                ...ver.fields.map((f) => f.label)
              ]
                .join(" ")
                .toLowerCase();
              return hay.includes(q);
            })
            .slice(0, req.limit ?? 100)
            .map(({ it, ver }) => toSummary(it, ver));
          return { type: "items", items: out };
        }

        case "get_item": {
          const item = items.find((x) => x.id === req.item_id);
          if (!item) return { type: "error", code: "not_found", message: "找不到该条目" };
          const ver = req.version
            ? item.versions.find((v) => v.version === req.version)
            : latestVersion(item);
          if (!ver) return { type: "error", code: "not_found", message: "找不到该历史版本" };
          return { type: "item", ...toDetail(item, ver, channel) };
        }

        case "reveal": {
          const item = items.find((x) => x.id === req.item_id);
          if (!item) return { type: "error", code: "not_found", message: "找不到该条目" };
          const ver = req.version
            ? item.versions.find((v) => v.version === req.version)
            : latestVersion(item);
          if (!ver) return { type: "error", code: "not_found", message: "找不到该历史版本" };

          let outcome: LogOutcome = "allowed";
          // 第 60 条：历史取值按两版中更严格的权限判断
          if (ver.sensitivity === "high" || latestVersion(item).sensitivity === "high") {
            if (opts.onConfirmHighSensitivity) {
              const ok = await opts.onConfirmHighSensitivity({
                actionLabel: `读取高敏感条目「${ver.title}」（用途：${req.purpose}）`,
                itemId: item.id,
                itemTitle: ver.title,
                channel
              });
              if (!ok) {
                recordLog(channel, "read", "denied", {
                  item_id: item.id,
                  item_title: ver.title,
                  field_ids: req.field_ids ?? [],
                  detail: req.purpose
                });
                return {
                  type: "denied",
                  reason: "user_rejected",
                  message: "已取消高敏感访问确认"
                };
              }
            }
            outcome = "confirmed";
          }

          if (req.purpose === "fill" || req.purpose === "copy") lastUsed.set(item.id, lastUsed.size + 1);
          const wantIds = req.field_ids && req.field_ids.length > 0 ? new Set(req.field_ids) : null;
          const revealed = ver.fields
            .filter((f) => !wantIds || wantIds.has(f.id))
            .map((f) => ({
              field_id: f.id,
              label: f.label,
              kind: f.kind,
              value: f.value
            }));
          // 第 44 条：备注用伪字段 notes 返回；field_ids 为空 = 全部字段 + 备注
          if (wantIds ? wantIds.has(NOTES_FIELD_ID) : ver.notes.length > 0) {
            revealed.push({
              field_id: NOTES_FIELD_ID,
              label: "备注",
              kind: "multiline",
              value: ver.notes
            });
          }

          recordLog(channel, "read", outcome, {
            item_id: item.id,
            item_title: ver.title,
            field_ids: revealed.map((r) => r.field_id),
            detail: req.purpose
          });

          return {
            type: "revealed",
            item_id: item.id,
            version: ver.version,
            fields: revealed
          };
        }

        case "resolve_refs": {
          const values = [];
          for (const refStr of req.refs) {
            const stripped = refStr.replace(/^pw:\/\//, "");
            const [gPart, iPart, fPart] = stripped.split("/");
            const found = items.find((it) => {
              const v = latestVersion(it);
              if (v.trashed) return false;
              const gMatch = gPart?.startsWith("id:")
                ? v.group_id === gPart.slice(3)
                : groupNameById(v.group_id) === gPart;
              const iMatch = iPart?.startsWith("id:")
                ? it.id === iPart.slice(3)
                : v.title === iPart;
              return gMatch && iMatch;
            });
            if (!found) {
              return { type: "error", code: "not_found", message: `无法解析引用 ${refStr}` };
            }
            const ver = latestVersion(found);
            const field = ver.fields.find((f) =>
              fPart?.startsWith("id:") ? f.id === fPart.slice(3) : f.label === fPart || f.id === fPart
            );
            if (!field) {
              return { type: "error", code: "not_found", message: `引用缺少字段 ${refStr}` };
            }
            values.push({
              reference: refStr,
              item_id: found.id,
              field_id: field.id,
              value: field.value
            });
          }
          return { type: "resolved", values };
        }

        case "create_item": {
          const group = groups.find((g) => g.id === req.group_id) ?? groups[0]!;
          const writeBlocked = checkGroupWriteAccess(group.id);
          if (writeBlocked) return writeBlocked;
          const tpl = templates.find((t) => t.id === req.item.template);
          const sens = req.item.sensitivity ?? tpl?.sensitivity ?? group.default_sensitivity;
          if (group.shared_from) {
            if (req.item.ai_readable) {
              return { type: "denied", reason: "owner_required", message: "只有分组主人能开启 AI 可读" };
            }
            if (group.default_sensitivity === "high" && sens === "normal") {
              return { type: "denied", reason: "owner_required", message: "只有分组主人能降低条目敏感度" };
            }
          }
          const draftFields =
            req.item.fields && req.item.fields.length > 0
              ? req.item.fields.map((f) => ({
                  id: rng.fieldId(),
                  label: f.label,
                  kind: f.kind,
                  value: f.value ?? ""
                }))
              : (tpl?.fields ?? []).map((tf) => ({
                  id: rng.fieldId(),
                  label: tf.label,
                  kind: tf.kind,
                  value: ""
                }));

          const newItemId = rng.uuid();
          const now = clock.iso();
          const ver: StoredVersion = {
            version: 1,
            group_id: group.id,
            template: req.item.template,
            title: req.item.title.trim() || "未命名条目",
            urls: req.item.urls ? [...req.item.urls] : [],
            fields: draftFields,
            notes: req.item.notes ?? "",
            tags: req.item.tags ? [...req.item.tags] : [],
            attachments: [],
            sensitivity: sens,
            ai_readable: Boolean(req.item.ai_readable),
            updated_at: now,
            updated_by_device: deviceId,
            device_name: deviceName,
            trashed: false
          };
          items.unshift({
            id: newItemId,
            created_at: now,
            versions: [ver]
          });
          recordLog(channel, "create", "allowed", {
            item_id: newItemId,
            item_title: ver.title,
            detail: `新建条目（分组：${group.name}）`
          });
          return {
            type: "item_saved",
            item_id: newItemId,
            group_id: group.id,
            version: 1
          };
        }

        case "update_item": {
          const item = items.find((x) => x.id === req.item_id);
          if (!item) return { type: "error", code: "not_found", message: "找不到该条目" };
          const base = latestVersion(item);
          const srcBlocked = checkGroupWriteAccess(base.group_id);
          if (srcBlocked) return srcBlocked;
          if (req.move_to_group && req.move_to_group !== base.group_id) {
            if (!groups.some((g) => g.id === req.move_to_group)) {
              return { type: "error", code: "not_found", message: "目标分组不存在" };
            }
            const dstBlocked = checkGroupWriteAccess(req.move_to_group);
            if (dstBlocked) return dstBlocked;
          }
          if (req.base_version !== undefined && req.base_version !== base.version) {
            return {
              type: "error",
              code: "conflict",
              message: `版本冲突：当前最新为 v${base.version}`
            };
          }
          // 未完成的跨组移动（接口说明 §8.3）：只接受空补丁；目标=原组→放弃并保留两份，目标=原目标→完成
          const pendingMove = pendingMoves.get(item.id);
          if (pendingMove) {
            const patchEmpty = Object.values(req.patch ?? {}).every((v) => v === undefined);
            if (!patchEmpty) {
              return { type: "error", code: "move_incomplete", message: "先完成移动再修改" };
            }
            if (req.move_to_group === base.group_id) {
              pendingMoves.delete(item.id);
              return { type: "item_saved", item_id: item.id, group_id: base.group_id, version: base.version };
            }
            if (req.move_to_group === pendingMove.dest) {
              pendingMoves.delete(item.id);
              const now = clock.iso();
              item.versions.push({
                ...base,
                fields: cloneFields(base.fields),
                attachments: base.attachments.map((a) => ({ ...a })),
                version: base.version + 1,
                trashed: true,
                updated_at: now,
                updated_by_device: deviceId,
                device_name: deviceName
              });
              return { type: "item_saved", item_id: pendingMove.copyId, group_id: pendingMove.dest, version: 1 };
            }
            return { type: "error", code: "move_incomplete", message: "这个条目还有未完成的移动，请先完成或放弃" };
          }
          const srcGroup = groups.find((g) => g.id === base.group_id);
          const dstGroup = req.move_to_group ? groups.find((g) => g.id === req.move_to_group) : srcGroup;
          if (srcGroup?.shared_from || dstGroup?.shared_from) {
            if (base.sensitivity === "high" && req.patch?.sensitivity === "normal") {
              return { type: "denied", reason: "owner_required", message: "只有分组主人能将高敏感条目降为普通" };
            }
            if (!base.ai_readable && req.patch?.ai_readable === true) {
              return { type: "denied", reason: "owner_required", message: "只有分组主人能开启 AI 可读" };
            }
          }
          const patched = applyPatchToVersion(base, req.patch, req.move_to_group);
          if ("type" in patched) return patched;
          // 第 60 条：高敏感条目的修改需确认
          if (base.sensitivity === "high") {
            const denied = await confirmHigh(
              channel,
              item,
              base.title,
              `修改高敏感条目「${base.title}」`,
              "已拒绝修改高敏感条目"
            );
            if (denied) return denied;
          }
          const isCrossSharedMove =
            Boolean(req.move_to_group) &&
            req.move_to_group !== base.group_id &&
            (isSharedBoundaryGroup(base.group_id) || isSharedBoundaryGroup(req.move_to_group!));
          if (isCrossSharedMove) {
            const newItemId = rng.uuid();
            const now = clock.iso();
            const copiedVer: StoredVersion = {
              ...patched,
              version: 1,
              group_id: req.move_to_group!,
              trashed: false,
              updated_at: now
            };
            items.unshift({
              id: newItemId,
              created_at: now,
              versions: [copiedVer]
            });
            if (shareScenario === "move_incomplete") {
              pendingMoves.set(item.id, { copyId: newItemId, dest: req.move_to_group! });
              return {
                type: "error",
                code: "move_incomplete",
                message: "两份都在，请检查原条目"
              };
            }
            item.versions.push({
              ...base,
              fields: cloneFields(base.fields),
              attachments: base.attachments.map((a) => ({ ...a })),
              version: base.version + 1,
              trashed: true,
              updated_at: now,
              updated_by_device: deviceId,
              device_name: deviceName
            });
            recordLog(channel, "update", "allowed", {
              item_id: newItemId,
              item_title: copiedVer.title,
              detail: `跨共享分组移动：新建条目并回收原条目`
            });
            return {
              type: "item_saved",
              item_id: newItemId,
              group_id: req.move_to_group!,
              version: 1
            };
          }
          item.versions.push(patched);
          recordLog(channel, "update", "allowed", {
            item_id: item.id,
            item_title: patched.title,
            detail: `保存修改生成 v${patched.version}`
          });
          return {
            type: "item_saved",
            item_id: item.id,
            group_id: patched.group_id,
            version: patched.version
          };
        }

        case "trash_item": {
          const item = items.find((x) => x.id === req.item_id);
          if (!item) return { type: "error", code: "not_found", message: "找不到该条目" };
          const base = latestVersion(item);
          const writeBlocked = checkGroupWriteAccess(base.group_id);
          if (writeBlocked) return writeBlocked;
          const next: StoredVersion = {
            ...base,
            fields: cloneFields(base.fields),
            attachments: base.attachments.map((a) => ({ ...a })),
            version: base.version + 1,
            trashed: true,
            updated_at: clock.iso(),
            updated_by_device: deviceId,
            device_name: deviceName
          };
          item.versions.push(next);
          recordLog(channel, "trash", "allowed", {
            item_id: item.id,
            item_title: next.title,
            detail: "移入回收站（保留 30 天）"
          });
          return {
            type: "item_saved",
            item_id: item.id,
            group_id: next.group_id,
            version: next.version
          };
        }

        case "restore_item": {
          const item = items.find((x) => x.id === req.item_id);
          if (!item) return { type: "error", code: "not_found", message: "找不到该条目" };
          const latest = latestVersion(item);
          const writeBlocked = checkGroupWriteAccess(latest.group_id);
          if (writeBlocked) return writeBlocked;
          const source = req.version
            ? item.versions.find((v) => v.version === req.version)
            : latest;
          if (!source) {
            return { type: "error", code: "not_found", message: "找不到要回滚的历史版本" };
          }
          const grp = groups.find((g) => g.id === latest.group_id);
          if (grp?.shared_from && req.version) {
            if (latest.sensitivity === "high" && source.sensitivity === "normal") {
              return { type: "denied", reason: "owner_required", message: "只有分组主人能降低条目敏感度" };
            }
            if (!latest.ai_readable && source.ai_readable) {
              return { type: "denied", reason: "owner_required", message: "只有分组主人能开启 AI 可读" };
            }
          }
          // 第 60 条：回滚到高敏感版本（或当前为高敏感）需确认
          if (req.version && (source.sensitivity === "high" || latest.sensitivity === "high")) {
            const denied = await confirmHigh(
              channel,
              item,
              latest.title,
              `回滚高敏感条目「${latest.title}」到 v${req.version}`,
              "已拒绝回滚高敏感条目"
            );
            if (denied) return denied;
          }
          const next: StoredVersion = {
            ...source,
            fields: cloneFields(source.fields),
            urls: [...source.urls],
            tags: [...source.tags],
            attachments: source.attachments.map((a) => ({ ...a })),
            version: latest.version + 1,
            trashed: false,
            updated_at: clock.iso(),
            updated_by_device: deviceId,
            device_name: deviceName
          };
          item.versions.push(next);
          recordLog(channel, "restore", "allowed", {
            item_id: item.id,
            item_title: next.title,
            detail: req.version
              ? `从历史版本 v${req.version} 回滚生成 v${next.version}`
              : "从回收站恢复条目"
          });
          return {
            type: "item_saved",
            item_id: item.id,
            group_id: next.group_id,
            version: next.version
          };
        }

        case "purge_item": {
          const idx = items.findIndex((x) => x.id === req.item_id);
          if (idx < 0) return { type: "error", code: "not_found", message: "找不到该条目" };
          const ver = latestVersion(items[idx]!);
          const grp = groups.find((g) => g.id === ver.group_id);
          if (grp?.shared_from) {
            return { type: "denied", reason: "owner_required", message: "只有分组主人能彻底删除条目" };
          }
          if (!ver.trashed) {
            return { type: "error", code: "invalid_request", message: "只能彻底删除回收站内的条目" };
          }
          items.splice(idx, 1);
          recordLog(channel, "purge", "allowed", {
            item_id: req.item_id,
            item_title: ver.title,
            detail: "从回收站彻底删除"
          });
          return { type: "ok" };
        }

        case "history": {
          const item = items.find((x) => x.id === req.item_id);
          if (!item) return { type: "error", code: "not_found", message: "找不到该条目" };
          const versions: HistoryEntry[] = [...item.versions]
            .reverse()
            .map((v) => ({
              version: v.version,
              title: v.title,
              updated_at: v.updated_at,
              updated_by_device: v.updated_by_device,
              device_name: v.device_name,
              trashed: v.trashed
            }));
          return {
            type: "history",
            item_id: item.id,
            versions
          };
        }

        case "list_groups": {
          const list: GroupSummary[] = groups.map((g) => ({
            id: g.id,
            name: g.name,
            icon: g.icon,
            default_sensitivity: g.default_sensitivity,
            version: g.version,
            is_default: g.id === groups[0]!.id,
            ...(g.shared_from ? { shared_from: { ...g.shared_from } } : {}),
            item_count: items.filter((it) => {
              const v = latestVersion(it);
              return !v.trashed && v.group_id === g.id;
            }).length
          }));
          return { type: "groups", groups: list };
        }

        case "create_group": {
          if (!req.name.trim()) {
            return { type: "error", code: "invalid_request", message: "分组名称不能为空" };
          }
          const g = {
            id: rng.uuid(),
            name: req.name.trim(),
            icon: req.icon?.trim() || "◇",
            default_sensitivity: req.default_sensitivity ?? "normal",
            version: 1
          };
          groups.push(g);
          return { type: "group_saved", group_id: g.id, version: 1 };
        }

        case "update_group": {
          const g = groups.find((x) => x.id === req.group_id);
          if (!g) return { type: "error", code: "not_found", message: "找不到该分组" };
          if (g.shared_from) {
            return { type: "denied", reason: "owner_required", message: "只有分组主人能修改分组设置" };
          }
          if (req.name !== undefined && req.name.trim()) g.name = req.name.trim();
          if (req.icon !== undefined) g.icon = req.icon;
          if (req.default_sensitivity !== undefined) g.default_sensitivity = req.default_sensitivity;
          g.version += 1;
          return { type: "group_saved", group_id: g.id, version: g.version };
        }

        case "totp": {
          let item: StoredItem | undefined;
          let field: StoredField | undefined;
          if ("item_id" in req.target) {
            const targetId = req.target;
            item = items.find((x) => x.id === targetId.item_id);
            if (item) {
              const ver = latestVersion(item);
              field = targetId.field_id
                ? ver.fields.find((f) => f.id === targetId.field_id)
                : configuredTotp(ver.fields);
            }
          } else {
            const stripped = req.target.reference.replace(/^pw:\/\//, "");
            const [, iPart] = stripped.split("/");
            item = items.find((x) => latestVersion(x).title === iPart || `id:${x.id}` === iPart);
            if (item) {
              field = configuredTotp(latestVersion(item).fields);
            }
          }
          if (!item || !field) {
            return { type: "error", code: "not_found", message: "条目未配置一次性验证码字段" };
          }
          // 第 41 条：高敏感条目的验证码每次都要确认
          if (latestVersion(item).sensitivity === "high") {
            const title = latestVersion(item).title;
            const denied = await confirmHigh(
              channel,
              item,
              title,
              `读取高敏感条目「${title}」的验证码`,
              "已拒绝读取高敏感验证码"
            );
            if (denied) return denied;
          }
          const period = 30;
          const unix = clock.unixSecs();
          const remaining = period - (unix % period);
          const code = deterministicTotpCode(field.value || item.id, unix, period);
          return {
            type: "totp",
            code,
            remaining_secs: remaining,
            period
          };
        }

        case "devices": {
          if (mode === "local") {
            return { type: "devices", devices: [], pending: [] };
          }
          return {
            type: "devices",
            devices: devices.map((d) => ({ ...d })),
            pending: pendingEnrollments.map((p) => ({ ...p }))
          };
        }

        case "approve_device": {
          if (mode === "local") {
            return { type: "error", code: "wrong_mode", message: "本地模式不支持设备配对" };
          }
          if (!/^\d{6}$/.test(req.pairing_code.trim())) {
            return { type: "error", code: "invalid_request", message: "请输入 6 位数字配对码" };
          }
          const targetIdx = req.enrollment_id
            ? pendingEnrollments.findIndex((p) => p.id === req.enrollment_id)
            : pendingEnrollments.length === 1
              ? 0
              : -1;
          if (targetIdx < 0) {
            return {
              type: "error",
              code: pendingEnrollments.length > 1 ? "ambiguous" : "not_found",
              message: pendingEnrollments.length > 1 ? "存在多个待批准请求，请选择具体设备" : "没有待批准的设备请求"
            };
          }
          const approved = pendingEnrollments.splice(targetIdx, 1)[0]!;
          devices.push({
            id: approved.id,
            name: approved.name,
            platform: approved.platform,
            created_at: clock.iso(),
            last_seen_at: clock.iso(),
            is_current: false
          });
          recordLog(channel, "admin", "allowed", { detail: `已批准新设备加入：${approved.name}` });
          return { type: "ok" };
        }

        case "revoke_device": {
          if (mode === "local") {
            return { type: "error", code: "wrong_mode", message: "本地模式不支持设备管理" };
          }
          const idx = devices.findIndex((d) => d.id === req.device_id);
          if (idx < 0) return { type: "error", code: "not_found", message: "找不到该设备" };
          const removed = devices.splice(idx, 1)[0]!;
          recordLog(channel, "admin", "allowed", { detail: `已作废设备令牌：${removed.name}` });
          return { type: "ok" };
        }

        case "log": {
          let filtered = [...logs];
          if (req.item_id) {
            filtered = filtered.filter((e) => e.item_id === req.item_id);
          }
          if (req.since) {
            const sinceMs = new Date(req.since).getTime();
            filtered = filtered.filter((e) => new Date(e.time).getTime() >= sinceMs);
          }
          return {
            type: "log",
            entries: filtered.slice(0, req.limit ?? 100)
          };
        }

        case "import_1pux": {
          if (!req.path.trim()) {
            return { type: "error", code: "invalid_request", message: "请选择 .1pux 导入文件路径" };
          }
          const importedId = rng.uuid();
          const now = clock.iso();
          items.unshift({
            id: importedId,
            created_at: now,
            versions: [
              {
                version: 1,
                group_id: groups[0]!.id,
                template: "login",
                title: "1Password 假数据导入示例账号",
                urls: ["https://imported-demo.example.org"],
                fields: [
                  { id: rng.fieldId(), label: "用户名", kind: "text", value: "imported_fake@example.org" },
                  { id: rng.fieldId(), label: "密码", kind: "password", value: "ImportedFakeOnly_2026!" }
                ],
                notes: `自假数据路径导入：${req.path}`,
                tags: ["1pux导入"],
                attachments: [],
                sensitivity: "normal",
                ai_readable: false,
                updated_at: now,
                updated_by_device: deviceId,
                device_name: deviceName,
                trashed: false
              }
            ]
          });
          recordLog(channel, "import", "allowed", { detail: "完成 .1pux 假数据导入" });
          return {
            type: "import_report",
            vaults: [{ name: "Personal (演示保险库)", group_id: groups[0]!.id, items: 1 }],
            attachments: 0,
            converted_to_note: 0,
            warnings: ["导入完成：请及时从磁盘彻底删除未加密导出的 .1pux 文件"]
          };
        }

        case "export": {
          if (!req.path.trim()) {
            return { type: "error", code: "invalid_request", message: "请填写加密导出保存路径" };
          }
          recordLog(channel, "export", "allowed", { detail: `导出加密备份到 ${req.path}` });
          return {
            type: "exported",
            path: req.path,
            records: items.length + groups.length,
            blobs: 1,
            bytes: 49152
          };
        }

        case "change_password": {
          if (masterPassword && req.current_password !== masterPassword) {
            return { type: "error", code: "unlock_failed", message: "当前主密码不正确" };
          }
          if (!req.new_password || req.new_password.trim().length < 4) {
            return { type: "error", code: "invalid_request", message: "新主密码长度至少 4 位" };
          }
          masterPassword = req.new_password;
          recordLog(channel, "change_password", "allowed", { detail: "已重新派生 AUK 并轮换钥匙包版本" });
          return { type: "ok" };
        }

        case "fill_candidates": {
          const found: FillCandidate[] = [];
          const pageSite = siteOf(req.url);
          const pageHost = extractHostname(req.url);

          for (const it of items) {
            const ver = latestVersion(it);
            if (ver.trashed) continue;
            const allUrls = [
              ...ver.urls,
              ...ver.fields.filter((f) => f.kind === "url" && f.value).map((f) => f.value)
            ];
            const best = allUrls
              .map((u) => ({ kind: matchUrlKind(req.url, u), site: siteOf(u) ?? "" }))
              .filter((m) => m.kind !== null)
              .map((m) => ({ ...m, rank: m.kind === "exact_host" ? (m.site === pageSite ? 0 : 1) : 2 }))
              .sort((a, b) => a.rank - b.rank)[0];
            if (!best) continue;

            const userField = usernameField(ver.fields);
            const pwdField = ver.fields.find((f) => f.kind === "password");
            const totpField = configuredTotp(ver.fields);

            const cand: FillCandidate = {
              item_id: it.id,
              group_id: ver.group_id,
              title: ver.title,
              username: userField?.value ?? null,
              username_field_id: userField?.id ?? null,
              password_field_id: pwdField?.id ?? null,
              totp_field_id: totpField?.id ?? null,
              match_kind: best.kind!,
              same_port: best.rank === 0,
              site: best.site,
              http_ok: allUrls.some((u) => /^http:\/\//i.test(u) && extractHostname(u) === pageHost),
              sensitivity: ver.sensitivity
            };
            found.push(cand);
          }
          const rank = (c: FillCandidate) => (c.match_kind === "exact_host" ? (c.same_port ? 0 : 1) : 2);
          found.sort(
            (a, b) => rank(a) - rank(b) || (lastUsed.get(b.item_id) ?? 0) - (lastUsed.get(a.item_id) ?? 0)
          );

          return {
            type: "fill_candidates",
            candidates: found
          };
        }

        case "check_login": {
          const site = siteOf(req.url);
          const rows = items
            .map((it) => ({ id: it.id, ver: latestVersion(it) }))
            .filter(({ ver }) => !ver.trashed && ver.urls.some((u) => matchUrlKind(req.url, u)))
            .map(({ id, ver }) => ({
              id,
              title: ver.title,
              high: ver.sensitivity === "high",
              here: ver.urls.some((u) => siteOf(u) === site),
              user: (ver.fields.find((f) => f.label === "用户名" || f.kind === "email")?.value ?? "")
                .trim()
                .toLowerCase(),
              pass: ver.fields.find((f) => f.kind === "password")?.value
            }))
            .filter((r) => r.pass !== undefined);
          const user = req.username.trim().toLowerCase();
          const same = rows.find((r) => !r.high && (!user || !r.user || r.user === user) && r.pass === req.password);
          if (same) return { type: "login_check", status: "same", item_id: same.id, title: same.title };
          const here = rows.filter((r) => r.here && (!user || r.user === user));
          const old = here.filter((r) => !r.high && r.pass === req.current_password);
          const picked = here.find((r) => r.id === req.item_id);
          const hit =
            picked && (picked.high || !req.current_password || old.includes(picked))
              ? picked
              : old.length === 1
                ? old[0]
                : here.length === 1
                  ? here[0]
                  : old.length === 0
                    ? picked
                    : undefined;
          if (!hit) return { type: "login_check", status: "new" };
          return {
            type: "login_check",
            status: hit.high ? "exists" : "changed",
            item_id: hit.id,
            title: hit.title
          };
        }

        case "password_checkup": {
          if (channel !== "desktop") {
            return { type: "denied", reason: "channel_not_allowed", message: "密码体检只能在桌面程序里用" };
          }
          const all = items.flatMap((it) => {
            const ver = latestVersion(it);
            if (ver.trashed) return [];
            return ver.fields
              .filter((f) => f.kind === "password" && f.value)
              .map((f) => ({
                value: f.value,
                hints: [ver.title, usernameField(ver.fields)?.value ?? "", ...ver.urls]
                  .flatMap((h) => h.toLowerCase().split(/[^\p{L}\p{N}]+/u))
                  .filter((w) => w.length >= 4),
                entry: {
                  item_id: it.id,
                  field_id: f.id,
                  field_label: f.label,
                  title: ver.title,
                  template: ver.template,
                  group_name: groupNameById(ver.group_id),
                  username: usernameField(ver.fields)?.value || undefined,
                  sensitivity: ver.sensitivity
                }
              }));
          });
          const high = new Set(all.filter((x) => x.entry.sensitivity === "high").map((x) => x.entry.item_id)).size;
          let outcome: LogOutcome = "allowed";
          if (req.include_high && high > 0 && opts.onConfirmHighSensitivity) {
            const ok = await opts.onConfirmHighSensitivity({
              actionLabel: `体检 ${high} 个高敏感条目的密码（只看强弱和重复，不显示密码）`,
              itemId: "",
              itemTitle: "",
              channel
            });
            if (!ok) {
              recordLog(channel, "read", "denied", { detail: "密码体检" });
              return { type: "denied", reason: "user_rejected", message: "用户拒绝了这次读取" };
            }
            outcome = "confirmed";
          }
          const seen = all.filter((x) => req.include_high || x.entry.sensitivity !== "high");
          // 假数据够用就行：真正的强弱判断在 agent 里
          const weak = seen
            .filter((x) => x.value.length < 12)
            .map((x) => ({
              ...x.entry,
              very_weak: x.value.length < 8,
              reason: x.hints.some((w) => x.value.toLowerCase().includes(w)) ? ("personal" as const) : ("simple" as const)
            }));
          const same = new Map<string, CheckupEntry[]>();
          for (const x of seen) {
            const list = same.get(x.value) ?? [];
            if (!list.some((e) => e.item_id === x.entry.item_id)) same.set(x.value, [...list, x.entry]);
          }
          recordLog(channel, "read", outcome, { detail: "密码体检" });
          return {
            type: "password_checkup",
            checked: seen.length,
            high_skipped: req.include_high ? 0 : high,
            weak,
            reused: [...same.values()].filter((v) => v.length > 1).map((entries) => ({ entries }))
          };
        }

        case "save_login": {
          const now = clock.iso();
          if (req.item_id) {
            const existing = items.find((x) => x.id === req.item_id);
            if (existing) {
              const base = latestVersion(existing);
              const fields = cloneFields(base.fields);
              const uF = fields.find((f) => f.label === "用户名" || f.kind === "email");
              if (uF) uF.value = req.username;
              else fields.unshift({ id: rng.fieldId(), label: "用户名", kind: "text", value: req.username });
              const pF = fields.find((f) => f.kind === "password");
              if (pF) pF.value = req.password;
              else fields.push({ id: rng.fieldId(), label: "密码", kind: "password", value: req.password });

              const nextVer: StoredVersion = {
                ...base,
                version: base.version + 1,
                urls: base.urls.some((u) => siteOf(u) === siteOf(req.url)) ? [...base.urls] : [...base.urls, req.url],
                fields,
                updated_at: now,
                updated_by_device: deviceId,
                device_name: deviceName
              };
              existing.versions.push(nextVer);
              recordLog(channel, "update", "allowed", {
                item_id: existing.id,
                item_title: nextVer.title,
                detail: "通过浏览器插件更新登录凭据"
              });
              return {
                type: "item_saved",
                item_id: existing.id,
                group_id: nextVer.group_id,
                version: nextVer.version
              };
            }
          }

          const host = extractHostname(req.url) ?? "新保存网站";
          const group = (req.group_id ? groups.find((g) => g.id === req.group_id) : undefined) ?? groups[0]!;
          const newId = rng.uuid();
          const title = req.title?.trim() || host;
          const ver: StoredVersion = {
            version: 1,
            group_id: group.id,
            template: "login",
            title,
            urls: [req.url],
            fields: [
              { id: rng.fieldId(), label: "用户名", kind: "text", value: req.username },
              { id: rng.fieldId(), label: "密码", kind: "password", value: req.password },
              { id: rng.fieldId(), label: "网址", kind: "url", value: req.url },
              { id: rng.fieldId(), label: "一次性验证码", kind: "totp", value: "" }
            ],
            notes: "",
            tags: [],
            attachments: [],
            sensitivity: group.default_sensitivity,
            ai_readable: false,
            updated_at: now,
            updated_by_device: deviceId,
            device_name: deviceName,
            trashed: false
          };
          items.unshift({ id: newId, created_at: now, versions: [ver] });
          recordLog(channel, "create", "allowed", {
            item_id: newId,
            item_title: title,
            detail: `浏览器插件保存新登录 (${host})`
          });
          return {
            type: "item_saved",
            item_id: newId,
            group_id: group.id,
            version: 1
          };
        }

        case "server_connect": {
          if (!req.server_url.trim() || !req.setup_code.trim()) {
            return { type: "error", code: "invalid_request", message: "请输入服务器地址与一次性初始化码" };
          }
          mode = "sync";
          serverUrl = req.server_url.trim();
          if (req.device_name?.trim()) deviceName = req.device_name.trim();
          lastSyncAt = clock.iso();
          recordLog(channel, "admin", "allowed", { detail: `已连接同步服务器 ${serverUrl}` });
          return currentStatus();
        }

        case "server_disconnect": {
          mode = "local";
          serverUrl = null;
          lastSyncAt = null;
          recordLog(channel, "admin", "allowed", { detail: "已断开同步服务端并切回本地模式" });
          return currentStatus();
        }

        case "sync": {
          if (mode !== "sync") {
            return { type: "error", code: "wrong_mode", message: "当前为本地模式，未连接同步服务器" };
          }
          lastSyncAt = clock.iso();
          return { type: "synced", pulled: 0, pushed: 0, at: lastSyncAt };
        }

        case "backup_now": {
          const now = clock.iso();
          const stamp = now.replace(/[-:T]/g, "").slice(0, 13);
          const info: BackupInfo = {
            path: `${backupSettings.dir}\\backup-${stamp}.1e9pw`,
            created_at: now,
            bytes: 49800
          };
          backups.unshift(info);
          if (backups.length > backupSettings.keep) {
            backups = backups.slice(0, backupSettings.keep);
          }
          lastBackupAt = now;
          backupSettings.last_backup_at = now;
          recordLog(channel, "export", "allowed", { detail: "手动执行加密备份" });
          return { type: "backup_done", ...info };
        }

        case "backup_list": {
          return {
            type: "backups",
            settings: { ...backupSettings },
            backups: backups.map((b) => ({ ...b }))
          };
        }

        case "channel_config": {
          if (channel !== "desktop") {
            return { type: "denied", reason: "channel_not_allowed", message: "本机接入开关只能在桌面程序里改" };
          }
          if (req.cli !== undefined) channelSettings.cli = req.cli;
          if (req.mcp !== undefined) channelSettings.mcp = req.mcp;
          return { type: "channel_settings", ...channelSettings };
        }

        case "mcp_http_config": {
          if (channel !== "desktop") {
            return { type: "denied", reason: "channel_not_allowed", message: "MCP HTTP 服务设置只能在桌面程序里改" };
          }
          if (req.port !== undefined) {
            if (!Number.isInteger(req.port) || req.port < 1024 || req.port > 65535) {
              return { type: "error", code: "invalid_request", message: "端口必须是 1024–65535 之间的整数" };
            }
          }
          const changes: string[] = [];
          if (req.enabled !== undefined && req.enabled !== mcpHttpEnabled) {
            mcpHttpEnabled = req.enabled;
            changes.push(mcpHttpEnabled ? "开启 HTTP 服务" : "关闭 HTTP 服务");
          }
          if (req.port !== undefined && req.port !== mcpHttpPort) {
            mcpHttpPort = req.port;
            changes.push(`端口改为 ${mcpHttpPort}`);
          }
          if (req.allow_run !== undefined && req.allow_run !== mcpHttpAllowRun) {
            mcpHttpAllowRun = req.allow_run;
            changes.push(mcpHttpAllowRun ? "允许 HTTP 方式调用 run" : "禁止 HTTP 方式调用 run");
          }
          if (req.rotate_token) {
            mcpHttpToken = generateHexToken();
            changes.push("轮换 Bearer Token");
          }
          if (changes.length > 0) {
            recordLog(channel, "admin", "allowed", { detail: `更新 MCP HTTP 配置：${changes.join("，")}` });
          }
          const rt = mcpHttpRuntime();
          return {
            type: "mcp_http_settings",
            enabled: mcpHttpEnabled,
            port: mcpHttpPort,
            running: rt.running,
            allow_run: mcpHttpAllowRun,
            url: `http://127.0.0.1:${mcpHttpPort}/mcp`,
            token: locked ? null : mcpHttpToken,
            error: rt.error
          };
        }

        case "backup_config": {
          if (req.enabled !== undefined) backupSettings.enabled = req.enabled;
          if (req.dir !== undefined && req.dir.trim()) backupSettings.dir = req.dir.trim();
          if (req.keep !== undefined && req.keep >= 1) backupSettings.keep = req.keep;
          return { type: "backup_settings", ...backupSettings };
        }

        case "backup_restore": {
          if (!req.path.trim()) {
            return { type: "error", code: "invalid_request", message: "请选择加密备份文件 (.1e9pw)" };
          }
          initialized = true;
          locked = false;
          recordLog(channel, "admin", "allowed", { detail: `从备份恢复：${req.path}` });
          return {
            type: "restored",
            account_id: accountId,
            records: items.length + groups.length,
            blobs: 1
          };
        }

        case "emergency_kit": {
          recordLog(channel, "emergency_kit", "confirmed", { detail: "调取离线应急卡信息" });
          return {
            type: "emergency_kit",
            account_id: accountId,
            secret_key: secretKey,
            mode,
            server_url: mode === "sync" ? serverUrl : null
          };
        }

        case "add_attachment": {
          const item = items.find((x) => x.id === req.item_id);
          if (!item) return { type: "error", code: "not_found", message: "找不到该条目" };
          const base = latestVersion(item);
          const writeBlocked = checkGroupWriteAccess(base.group_id);
          if (writeBlocked) return writeBlocked;
          const fileName =
            req.name?.trim() ||
            req.path.split(/[\\/]/).filter(Boolean).pop() ||
            "attachment.bin";
          const next: StoredVersion = {
            ...base,
            fields: cloneFields(base.fields),
            attachments: [
              ...base.attachments,
              {
                blob_id: rng.uuid(),
                name: fileName,
                size: 8192
              }
            ],
            version: base.version + 1,
            updated_at: clock.iso(),
            updated_by_device: deviceId,
            device_name: deviceName
          };
          item.versions.push(next);
          recordLog(channel, "update", "allowed", {
            item_id: item.id,
            item_title: next.title,
            detail: `上传加密附件：${fileName}`
          });
          return {
            type: "item_saved",
            item_id: item.id,
            group_id: next.group_id,
            version: next.version
          };
        }

        case "save_attachment": {
          const item = items.find((x) => x.id === req.item_id);
          if (!item) return { type: "error", code: "not_found", message: "找不到该条目" };
          const ver = latestVersion(item);
          const att = ver.attachments.find((a) => a.blob_id === req.blob_id);
          if (!att) return { type: "error", code: "not_found", message: "找不到该附件" };
          if (ver.sensitivity === "high" && opts.onConfirmHighSensitivity) {
            const ok = await opts.onConfirmHighSensitivity({
              actionLabel: `解密保存高敏感附件「${att.name}」`,
              itemId: item.id,
              itemTitle: ver.title,
              channel
            });
            if (!ok) {
              return { type: "denied", reason: "user_rejected", message: "已拒绝导出高敏感附件" };
            }
          }
          recordLog(channel, "read", ver.sensitivity === "high" ? "confirmed" : "allowed", {
            item_id: item.id,
            item_title: ver.title,
            detail: `解密保存附件 ${att.name} -> ${req.path}`
          });
          return { type: "ok" };
        }

        // ---- 分组共享 12 个本机请求（接口说明 §8.2）----
        case "share_list":
        case "share_invite":
        case "share_invite_cancel":
        case "share_approve":
        case "share_reject":
        case "share_set_role":
        case "share_remove":
        case "share_rotation":
        case "share_join":
        case "share_join_status":
        case "share_joins":
        case "share_leave": {
          if (channel !== "desktop" && channel !== "cli") {
            return {
              type: "denied",
              reason: "channel_not_allowed",
              message: "分组共享操作仅限桌面程序与命令行"
            };
          }
          if (channel === "cli" && !channelSettings.cli) {
            return {
              type: "denied",
              reason: "channel_disabled",
              message: "命令行入口已在桌面程序里关闭"
            };
          }

          if (req.type === "share_joins") {
            const active = [...pendingJoins.values()]
              .filter((r) => r.status === "submitting" || r.status === "waiting_owner" || r.status === "pending")
              .map(toShareJoinState);
            return { type: "share_joins", joins: active };
          }

          if (req.type === "share_join") {
            if (req.action === "preview") {
              const rawUrl = req.url.trim();
              if (!rawUrl || !rawUrl.includes("#")) {
                return {
                  type: "error",
                  code: "invalid_request",
                  message: "邀请链接格式不正确，请粘贴包含 # 片段的完整链接"
                };
              }
              if (rawUrl.includes("occupied")) {
                return {
                  type: "error",
                  code: "conflict",
                  message: "该邀请已被占用，请让主人拒绝待批准申请并重发邀请"
                };
              }
              const joinId = rng.uuid();
              const isEdit = rawUrl.includes("role=edit") || rawUrl.includes("edit");
              const ownerName = rawUrl.includes("owner=")
                ? decodeURIComponent(rawUrl.split("owner=")[1]!.split("&")[0]!)
                : "林周";
              const groupName = rawUrl.includes("group=")
                ? decodeURIComponent(rawUrl.split("group=")[1]!.split("&")[0]!)
                : "后端联调组";
              const rec: MockJoinRecord = {
                join_id: joinId,
                status: "preview",
                owner_name: ownerName,
                group_name: groupName,
                role: isEdit ? "edit" : "read",
                expires_at: new Date(clock.now().getTime() + 24 * 3600 * 1000).toISOString(),
                url_hint: rawUrl
              };
              pendingJoins.set(joinId, rec);
              return { type: "share_join_state", ...toShareJoinState(rec) };
            }
            if (req.action === "accept") {
              const rec = pendingJoins.get(req.join_id);
              if (!rec) return { type: "error", code: "not_found", message: "找不到该加入预览，请重新粘贴链接" };
              if (rec.url_hint.includes("submitting")) {
                rec.status = "submitting";
              } else if (rec.url_hint.includes("fail_claim")) {
                rec.status = "failed";
              } else {
                rec.status = "waiting_owner";
              }
              recordLog(channel, "admin", "allowed", { detail: `已提交加入共享申请：${rec.group_name}` });
              return { type: "share_join_state", ...toShareJoinState(rec) };
            }
            if (req.action === "cancel") {
              const rec = pendingJoins.get(req.join_id);
              if (!rec) return { type: "error", code: "not_found", message: "找不到该加入申请" };
              rec.status = "cancelled";
              pendingJoins.delete(req.join_id);
              recordLog(channel, "admin", "allowed", { detail: `已取消加入共享申请：${rec.group_name}` });
              return { type: "share_join_state", ...toShareJoinState(rec) };
            }
          }

          if (req.type === "share_join_status") {
            const rec = pendingJoins.get(req.join_id);
            if (!rec) return { type: "error", code: "not_found", message: "找不到该加入申请" };
            if (rec.status === "submitting") {
              rec.status = "waiting_owner";
            } else if (rec.status === "waiting_owner") {
              rec.status = "pending";
              rec.code = String(rng.below(1000000)).padStart(6, "0");
            } else if (rec.status === "pending" && !rec.url_hint.includes("hold_pending")) {
              const linkId = rng.uuid();
              const newGroupId = rng.uuid();
              rec.status = "approved";
              rec.link_id = linkId;
              groups.push({
                id: newGroupId,
                name: rec.group_name,
                icon: "◈",
                default_sensitivity: "normal",
                version: 1,
                shared_from: {
                  link_id: linkId,
                  owner_name: rec.owner_name,
                  role: rec.role,
                  rotating: false
                }
              });
              sharedGroupStatuses.set(linkId, {
                group_id: newGroupId,
                link_id: linkId,
                role: rec.role,
                rotating: false,
                local_only: shareScenario === "local_only",
                last_sync_at: clock.iso(),
                error: null
              });
              pendingJoins.delete(req.join_id);
              recordLog(channel, "admin", "allowed", { detail: `已加入共享分组：${rec.group_name}` });
            }
            return { type: "share_join_state", ...toShareJoinState(rec) };
          }

          if (req.type === "share_leave") {
            const idx = groups.findIndex((g) => g.shared_from?.link_id === req.link_id);
            if (idx < 0) return { type: "error", code: "not_found", message: "找不到该共享连接" };
            const target = groups[idx]!;
            if (req.force_local && opts.onConfirmHighSensitivity) {
              const ok = await opts.onConfirmHighSensitivity({
                actionLabel: `仅本机强制退出共享分组「${target.name}」`,
                itemId: target.id,
                itemTitle: target.name,
                channel
              });
              if (!ok) {
                return { type: "denied", reason: "user_rejected", message: "已取消强制退出共享" };
              }
            }
            groups.splice(idx, 1);
            sharedGroupStatuses.delete(req.link_id);
            for (let i = items.length - 1; i >= 0; i--) {
              if (latestVersion(items[i]!).group_id === target.id) {
                items.splice(i, 1);
              }
            }
            recordLog(channel, "admin", req.force_local ? "confirmed" : "allowed", {
              detail: `${req.force_local ? "仅本机强制退出" : "退出"}共享分组：${target.name}`
            });
            return { type: "ok" };
          }

          // 主人侧管理操作需要同步模式
          if (mode !== "sync") {
            return {
              type: "error",
              code: "wrong_mode",
              message: "本地模式不支持共享管理，请先连接自建同步服务器（pw server connect）"
            };
          }

          if (req.type === "share_list") {
            return {
              type: "share_list",
              groups: [...ownedShares.values()].map(toShareGroup),
              sharing_enabled: ownerIdentityEnabled
            };
          }

          if (reunlockPending) {
            return {
              type: "error",
              code: "reunlock_required",
              message: "钥匙包已更新，请重新解锁"
            };
          }

          if (req.type === "share_invite") {
            const grp = groups.find((g) => g.id === req.group_id);
            if (!grp) return { type: "error", code: "not_found", message: "找不到该分组" };
            if (grp.shared_from) {
              return { type: "denied", reason: "owner_required", message: "只有分组主人能发起共享邀请" };
            }
            if (!req.owner_name.trim()) {
              return { type: "error", code: "invalid_request", message: "请填写显示给成员的主人名称" };
            }
            if (ownedShares.get(grp.id)?.rotation_id) {
              return { type: "error", code: "group_rotating", message: "该分组正在换钥匙，换钥匙完成后才能发起新邀请" };
            }
            if (shareScenario === "outdated") {
              return {
                type: "error",
                code: "devices_outdated",
                message: "部分主人设备版本过旧，请先升级并同步一次，或作废旧设备后再试",
                devices: devices.filter((d) => !d.is_current).map((d) => ({ ...d }))
              };
            }
            if (!ownerIdentityEnabled) {
              if (!req.current_password) {
                return {
                  type: "error",
                  code: "invalid_request",
                  message: "首次共享需要当前主密码"
                };
              }
              if (masterPassword && req.current_password !== masterPassword) {
                return { type: "error", code: "unlock_failed", message: "当前主密码不正确" };
              }
              ownerIdentityEnabled = true;
            }
            if (opts.onConfirmHighSensitivity) {
              const ok = await opts.onConfirmHighSensitivity({
                actionLabel: `为分组「${grp.name}」生成${req.role === "edit" ? "可编辑" : "只读"}共享邀请`,
                itemId: grp.id,
                itemTitle: grp.name,
                channel
              });
              if (!ok) {
                return { type: "denied", reason: "user_rejected", message: "已取消生成共享邀请" };
              }
            }
            const invId = rng.uuid();
            const expiresAt = new Date(clock.now().getTime() + 24 * 3600 * 1000).toISOString();
            let owned = ownedShares.get(grp.id);
            if (!owned) {
              owned = {
                group_id: grp.id,
                rotation_id: null,
                blocked_item_id: null,
                invites: [],
                awaiting_invites: [],
                members: [],
                pending: []
              };
              ownedShares.set(grp.id, owned);
            }
            owned.invites.push({
              inv: invId,
              role: req.role,
              expires_at: expiresAt,
              state: "open"
            });
            const fakeSecret = generateHexToken().slice(0, 32);
            const fakeCard = generateHexToken().slice(0, 24);
            const baseOrigin = (serverUrl ?? "https://vault.demo.example").replace(/\/$/, "");
            const url = `${baseOrigin}/s#i=${invId}&k=${fakeSecret}&c=${fakeCard}&role=${req.role}&owner=${encodeURIComponent(req.owner_name.trim())}&group=${encodeURIComponent(grp.name)}`;
            recordLog(channel, "admin", "confirmed", {
              detail: `创建分组「${grp.name}」共享邀请（权限：${req.role}）`
            });
            return {
              type: "share_invited",
              url,
              expires_at: expiresAt
            };
          }

          if (req.type === "share_invite_cancel") {
            const owned = ownedShares.get(req.group_id);
            if (!owned) return { type: "error", code: "not_found", message: "找不到该共享分组" };
            const idx = owned.invites.findIndex((i) => i.inv === req.inv);
            if (idx < 0) {
              return { type: "error", code: "conflict", message: "该邀请已被领取或不存在，请刷新后改为拒绝申请" };
            }
            owned.invites.splice(idx, 1);
            recordLog(channel, "admin", "allowed", { detail: `撤回未领取的共享邀请` });
            return { type: "ok" };
          }

          if (req.type === "share_approve") {
            const owned = ownedShares.get(req.group_id);
            if (!owned) return { type: "error", code: "not_found", message: "找不到该共享分组" };
            if (owned.rotation_id) {
              return { type: "error", code: "group_rotating", message: "换钥匙冻结中，换钥匙完成后才能批准" };
            }
            const pIdx = owned.pending.findIndex((p) => p.member_id === req.member_id);
            if (pIdx < 0) return { type: "error", code: "not_found", message: "找不到该待批准申请" };
            const p = owned.pending[pIdx]!;
            if (p.status === "waiting_reveal") {
              return { type: "error", code: "conflict", message: "尚未完成随机数公布，请稍后再试" };
            }
            if (p.status === "reject_only") {
              return { type: "error", code: "invalid_request", message: "已连续输错 5 次核对码，只能拒绝并重新邀请" };
            }
            if (!/^\d{6}$/.test(req.code) || req.code !== p.expected_code) {
              p.failed_attempts += 1;
              if (p.failed_attempts >= 5) {
                p.status = "reject_only";
                return {
                  type: "error",
                  code: "invalid_request",
                  message: "核对码连续输错 5 次，此申请已锁定为仅可拒绝，请拒绝后重新发送邀请"
                };
              }
              return {
                type: "error",
                code: "invalid_request",
                message: `核对码不匹配（已输错 ${p.failed_attempts}/5 次）`
              };
            }
            if (opts.onConfirmHighSensitivity) {
              const ok = await opts.onConfirmHighSensitivity({
                actionLabel: `批准「${p.member_name}」加入共享分组（${p.role === "edit" ? "可编辑" : "只读"}）`,
                itemId: req.group_id,
                itemTitle: groupNameById(req.group_id),
                channel
              });
              if (!ok) {
                return { type: "denied", reason: "user_rejected", message: "已取消批准加入申请" };
              }
            }
            owned.pending.splice(pIdx, 1);
            owned.members.push({
              member_id: p.member_id,
              member_name: p.member_name,
              role: p.role,
              status: "active",
              joined_at: clock.iso(),
              last_sync_at: null,
              share_version: 1
            });
            recordLog(channel, "admin", "confirmed", {
              detail: `批准成员「${p.member_name}」加入分组「${groupNameById(req.group_id)}」`
            });
            return { type: "ok" };
          }

          if (req.type === "share_reject") {
            const owned = ownedShares.get(req.group_id);
            if (!owned) return { type: "error", code: "not_found", message: "找不到该共享分组" };
            const pIdx = owned.pending.findIndex((p) => p.member_id === req.member_id);
            if (pIdx < 0) return { type: "error", code: "not_found", message: "找不到该待批准申请" };
            const [removed] = owned.pending.splice(pIdx, 1);
            recordLog(channel, "admin", "allowed", {
              detail: `拒绝「${removed!.member_name}」加入共享分组`
            });
            return { type: "ok" };
          }

          if (req.type === "share_set_role") {
            const owned = ownedShares.get(req.group_id);
            if (!owned) return { type: "error", code: "not_found", message: "找不到该共享分组" };
            if (owned.rotation_id) {
              return { type: "error", code: "group_rotating", message: "换钥匙期间无法修改成员权限" };
            }
            const m = owned.members.find((x) => x.member_id === req.member_id && x.status === "active");
            if (!m) return { type: "error", code: "not_found", message: "找不到该有效成员" };
            const upgrading = m.role === "read" && req.role === "edit";
            if (upgrading && opts.onConfirmHighSensitivity) {
              const ok = await opts.onConfirmHighSensitivity({
                actionLabel: `将「${m.member_name}」在「${groupNameById(req.group_id)}」的权限升为可编辑`,
                itemId: req.group_id,
                itemTitle: groupNameById(req.group_id),
                channel
              });
              if (!ok) {
                return { type: "denied", reason: "user_rejected", message: "已取消升级成员权限" };
              }
            }
            m.role = req.role;
            m.share_version += 1;
            recordLog(channel, "admin", upgrading ? "confirmed" : "allowed", {
              detail: `调整成员「${m.member_name}」权限为 ${req.role}`
            });
            return { type: "ok" };
          }

          if (req.type === "share_remove") {
            const owned = ownedShares.get(req.group_id);
            if (!owned) return { type: "error", code: "not_found", message: "找不到该共享分组" };
            const m = owned.members.find((x) => x.member_id === req.member_id && x.status === "active");
            if (!m) return { type: "error", code: "not_found", message: "找不到该有效成员" };
            if (opts.onConfirmHighSensitivity) {
              const ok = await opts.onConfirmHighSensitivity({
                actionLabel: `从「${groupNameById(req.group_id)}」移除成员「${m.member_name}」并换钥匙`,
                itemId: req.group_id,
                itemTitle: groupNameById(req.group_id),
                channel
              });
              if (!ok) {
                return { type: "denied", reason: "user_rejected", message: "已取消移除成员" };
              }
            }
            m.status = "removed";
            m.share_version += 1;
            owned.rotation_id = rng.uuid();
            owned.blocked_item_id = null;
            owned.confirm_recipients = undefined;
            recordLog(channel, "admin", "confirmed", {
              detail: `移除成员「${m.member_name}」并启动分组换钥匙`
            });
            return { type: "ok" };
          }

          if (req.type === "share_rotation") {
            const owned = ownedShares.get(req.group_id);
            if (!owned || !owned.rotation_id) {
              return { type: "error", code: "not_found", message: "当前没有进行中的换钥匙任务" };
            }
            if (owned.rotation_id !== req.rotation_id) {
              return { type: "error", code: "conflict", message: "换钥匙任务编号已变化，请刷新后再试" };
            }
            if (req.action === "abort") {
              recordLog(channel, "admin", "allowed", {
                detail: `中止本机换钥匙批次（分组仍保持冻结）`
              });
              return { type: "ok" };
            }
            if (owned.confirm_recipients !== undefined && opts.onConfirmHighSensitivity) {
              const names =
                owned.confirm_recipients.length === 0
                  ? "无人"
                  : owned.confirm_recipients.map((r) => `${r.member_name}(${r.role})`).join("、");
              const ok = await opts.onConfirmHighSensitivity({
                actionLabel: `确认新组钥匙收件人（${names}）并继续换钥匙`,
                itemId: req.group_id,
                itemTitle: groupNameById(req.group_id),
                channel
              });
              if (!ok) {
                return { type: "denied", reason: "user_rejected", message: "已取消确认收件人名单，分组保持冻结" };
              }
            }
            owned.rotation_id = null;
            owned.blocked_item_id = null;
            owned.confirm_recipients = undefined;
            recordLog(channel, "admin", "allowed", {
              detail: `完成分组「${groupNameById(req.group_id)}」换钥匙并恢复写入`
            });
            return { type: "ok" };
          }
          return { type: "error", code: "internal", message: "未处理的共享请求" };
        }
      }
    }
  };
}
