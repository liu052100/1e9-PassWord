import type { FieldKind, KnownFieldKind, Template, UrlMatch } from "./proto";

export interface Clock {
  now(): Date;
  iso(): string;
  unixSecs(): number;
}

export interface ManualClock extends Clock {
  set(isoOrMs: string | number): void;
  advanceSecs(secs: number): void;
}

export function createSystemClock(): Clock {
  return {
    now: () => new Date(),
    iso: () => new Date().toISOString(),
    unixSecs: () => Math.floor(Date.now() / 1000)
  };
}

export function createManualClock(initialIso = "2026-12-14T09:12:00Z"): ManualClock {
  let ms = new Date(initialIso).getTime();
  return {
    now: () => new Date(ms),
    iso: () => new Date(ms).toISOString(),
    unixSecs: () => Math.floor(ms / 1000),
    set(isoOrMs: string | number) {
      ms = typeof isoOrMs === "number" ? isoOrMs : new Date(isoOrMs).getTime();
    },
    advanceSecs(secs: number) {
      ms += secs * 1000;
    }
  };
}

export interface Rng {
  nextU32(): number;
  below(bound: number): number;
  uuid(): string;
  fieldId(): string;
}

export function createSystemRng(): Rng {
  const nextU32 = (): number => {
    const arr = new Uint32Array(1);
    globalThis.crypto.getRandomValues(arr);
    return arr[0]!;
  };
  return buildRngFromU32(nextU32);
}

export function createDeterministicRng(seed = 1): Rng {
  let state = BigInt(seed || 1) & 0xffffffffffffffffn;
  if (state === 0n) state = 0x9e3779b97f4a7c15n;
  const nextU32 = (): number => {
    state ^= state >> 12n;
    state ^= (state << 25n) & 0xffffffffffffffffn;
    state ^= state >> 27n;
    const prod = (state * 0x2545f4914f6cdd1dn) & 0xffffffffffffffffn;
    return Number((prod >> 32n) & 0xffffffffn);
  };
  return buildRngFromU32(nextU32);
}

function buildRngFromU32(nextU32: () => number): Rng {
  const below = (bound: number): number => {
    if (bound <= 1) return 0;
    const limit = Math.floor(0x100000000 / bound) * bound;
    let x = nextU32();
    while (x >= limit) x = nextU32();
    return x % bound;
  };
  return {
    nextU32,
    below,
    uuid() {
      const bytes = new Uint8Array(16);
      for (let i = 0; i < 4; i++) {
        const v = nextU32();
        bytes[i * 4] = (v >>> 24) & 0xff;
        bytes[i * 4 + 1] = (v >>> 16) & 0xff;
        bytes[i * 4 + 2] = (v >>> 8) & 0xff;
        bytes[i * 4 + 3] = v & 0xff;
      }
      bytes[6] = (bytes[6]! & 0x0f) | 0x40;
      bytes[8] = (bytes[8]! & 0x3f) | 0x80;
      const hex = [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
      return `${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}`;
    },
    fieldId() {
      const alphabet = "abcdefghijklmnopqrstuvwxyz0123456789";
      let out = "f_";
      for (let i = 0; i < 8; i++) {
        out += alphabet[below(alphabet.length)];
      }
      return out;
    }
  };
}

export const KNOWN_FIELD_KINDS: readonly KnownFieldKind[] = [
  "text",
  "password",
  "totp",
  "url",
  "email",
  "multiline",
  "date",
  "ssh_private_key"
];

export function isKnownFieldKind(kind: FieldKind): kind is KnownFieldKind {
  return (KNOWN_FIELD_KINDS as readonly string[]).includes(kind);
}

export function isSecretFieldKind(kind: FieldKind): boolean {
  if (!isKnownFieldKind(kind)) return true;
  return kind === "password" || kind === "totp" || kind === "ssh_private_key";
}

export function fieldKindLabel(kind: FieldKind): string {
  switch (kind) {
    case "text":
      return "文本";
    case "password":
      return "密码 / 密钥";
    case "totp":
      return "一次性验证码 (TOTP)";
    case "url":
      return "网址";
    case "email":
      return "邮箱";
    case "multiline":
      return "多行文本";
    case "date":
      return "日期";
    case "ssh_private_key":
      return "SSH 私钥";
    default:
      return kind;
  }
}

export function formatTotpCode(code: string): string {
  const clean = code.replace(/\s+/g, "");
  if (clean.length === 6) return `${clean.slice(0, 3)} ${clean.slice(3)}`;
  if (clean.length === 8) return `${clean.slice(0, 4)} ${clean.slice(4)}`;
  if (clean.length === 7) return `${clean.slice(0, 3)} ${clean.slice(3)}`;
  return clean;
}

export const TOTP_CIRCUMFERENCE = 94.25;

export function totpRingOffset(remainingSecs: number, period = 30): number {
  const safePeriod = period > 0 ? period : 30;
  const clamped = Math.max(0, Math.min(safePeriod, remainingSecs));
  return TOTP_CIRCUMFERENCE * (1 - clamped / safePeriod);
}

// 常见双段公共后缀（满足本地/插件 eTLD+1 判定，无需联网）
const TWO_PART_PUBLIC_SUFFIXES = new Set([
  "co.uk",
  "org.uk",
  "ac.uk",
  "gov.uk",
  "com.cn",
  "net.cn",
  "org.cn",
  "gov.cn",
  "edu.cn",
  "com.hk",
  "com.tw",
  "co.jp",
  "ne.jp",
  "or.jp",
  "com.au",
  "net.au",
  "org.au",
  "co.kr",
  "com.sg",
  "com.br"
]);

export function extractHostname(rawUrl: string): string | null {
  try {
    const normalized = /^[a-z][a-z0-9+.-]*:\/\//i.test(rawUrl) ? rawUrl : `https://${rawUrl}`;
    const u = new URL(normalized);
    if (!u.hostname) return null;
    return u.hostname.toLowerCase().replace(/\.$/, "");
  } catch {
    return null;
  }
}

function isIpOrLocal(host: string): boolean {
  if (host === "localhost" || !host.includes(".")) return true;
  if (/^\d{1,3}(\.\d{1,3}){3}$/.test(host)) return true;
  if (host.startsWith("[") || host.includes(":")) return true;
  return false;
}

export function registrableDomain(hostname: string): string {
  const host = hostname.toLowerCase().replace(/\.$/, "");
  if (isIpOrLocal(host)) return host;
  const parts = host.split(".");
  if (parts.length <= 2) return host;
  const lastTwo = `${parts[parts.length - 2]}.${parts[parts.length - 1]}`;
  if (TWO_PART_PUBLIC_SUFFIXES.has(lastTwo) && parts.length >= 3) {
    return `${parts[parts.length - 3]}.${lastTwo}`;
  }
  return lastTwo;
}

export function matchUrlKind(pageUrl: string, itemUrl: string): UrlMatch | null {
  const pageHost = extractHostname(pageUrl);
  const itemHost = extractHostname(itemUrl);
  if (!pageHost || !itemHost) return null;
  if (pageHost === itemHost) return "exact_host";
  if (isIpOrLocal(pageHost) || isIpOrLocal(itemHost)) return null;
  if (registrableDomain(pageHost) === registrableDomain(itemHost)) {
    return "registrable_domain";
  }
  return null;
}

/** 登录用的用户名字段。与 pw-core 的 username_field 规则一致。 */
export function usernameField<T extends { label: string; kind: FieldKind }>(fields: readonly T[]): T | undefined {
  const names = ["用户名", "账号", "帐号", "username", "Username", "user", "login", "邮箱"];
  return (
    fields.find((f) => (f.kind === "text" || f.kind === "email") && names.includes(f.label)) ??
    fields.find((f) => f.kind === "email")
  );
}

/** “主机名[:端口]”；默认端口（80、443、没写）不带端口。与 pw-agent 的规则一致。 */
export function siteOf(rawUrl: string): string | null {
  const host = extractHostname(rawUrl);
  if (!host) return null;
  const hasScheme = /^[a-z][a-z0-9+.-]*:\/\//i.test(rawUrl);
  const port = new URL(hasScheme ? rawUrl : `https://${rawUrl}`).port;
  return port && port !== "80" && port !== "443" ? `${host}:${port}` : host;
}

export function evaluatePasswordStrength(pw: string): { score: number; label: string } {
  if (!pw) return { score: 0, label: "未输入" };
  let score = 0;
  if (pw.length >= 8) score++;
  if (pw.length >= 14) score++;
  const classes =
    (/[a-z]/.test(pw) ? 1 : 0) +
    (/[A-Z]/.test(pw) ? 1 : 0) +
    (/\d/.test(pw) ? 1 : 0) +
    (/[^a-zA-Z0-9]/.test(pw) ? 1 : 0);
  if (classes >= 2) score++;
  if (classes >= 3 && pw.length >= 12) score++;
  const capped = Math.min(4, Math.max(1, score));
  const labels = ["极弱", "较弱", "一般", "较强", "极高"];
  return { score: capped, label: labels[capped] || "一般" };
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function formatTimeShort(iso: string | null | undefined): string {
  if (!iso) return "尚未执行";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

const BUILTIN_TEMPLATE_NAMES: Record<string, string> = {
  login: "登录",
  api_key: "API 密钥",
  database: "数据库",
  server: "服务器",
  ssh_key: "SSH 密钥",
  secure_note: "安全笔记"
};

export function templateDisplayName(templateId: string, templates?: Template[]): string {
  const found = templates?.find((t) => t.id === templateId);
  if (found) return found.name;
  return BUILTIN_TEMPLATE_NAMES[templateId] ?? templateId;
}

export function buildPwReference(
  groupName: string,
  itemTitle: string,
  fieldLabel: string,
  ids?: { groupId: string; itemId: string; fieldId: string }
): string {
  const unsafe = (s: string) => !s || s.includes("/") || s.startsWith("id:");
  if (ids && (unsafe(groupName) || unsafe(itemTitle) || unsafe(fieldLabel))) {
    return `pw://id:${ids.groupId}/id:${ids.itemId}/${ids.fieldId}`;
  }
  return `pw://${groupName}/${itemTitle}/${fieldLabel}`;
}

const ERROR_CODE_ZH: Record<string, string> = {
  request_timeout: "请求处理超时（408）：服务端可能仍在执行，请先刷新核对当前版本号后再决定是否重试",
  insufficient_storage: "服务端附件存储空间已达上限（507）：请清理过期附件或扩大服务端配额",
  rate_limited: "请求过于频繁（429）：请稍候几秒后再试",
  server_unreachable: "无法连接到同步服务器：当前仍可继续使用本地缓存副本",
  token_revoked: "本设备的同步令牌已被作废：请重新配对加入或切回本地模式",
  rollback_detected: "检测到服务端返回了异常旧版本（疑似回滚攻击）：已中止同步并保护本地数据不变",
  wrong_mode: "当前运行模式不支持该操作",
  locked: "密码库已锁定，请先输入主密码解锁",
  unlock_failed: "主密码或额外密钥不正确",
  not_initialized: "密码库尚未初始化",
  already_initialized: "密码库已经初始化",
  conflict: "版本冲突：状态或条目已被更新，请刷新后再操作",
  share_read_only: "当前共享分组为只读权限，无法修改、删除或移动条目",
  owner_required: "只有分组主人才能执行此操作",
  group_rotating: "该分组正在换钥匙，暂时冻结写入，请等待换钥匙完成后重试",
  devices_outdated: "部分主人设备版本过旧，请先升级并同步一次，或作废旧设备后再试",
  reunlock_required: "钥匙包已更新，请锁定后重新解锁再试",
  move_incomplete: "条目已复制到目标分组，但原条目尚未移入回收站（两份都在），请检查原条目",
  rotation_blocked: "有条目无法解密，换钥匙已暂停，本组暂时不能写入",
  member_state: "成员或邀请状态已变化，请刷新后再操作",
  share_state_changed: "分组共享状态已变化，请刷新后再重试",
  rotation_conflict: "换钥匙任务状态已变化，请刷新后再操作",
  gk_stale: "分组钥匙已更新，正在同步最新版本，请稍后重试",
  share_v1_required: "该账户已启用分组共享，请升级 1e9-PassWord 后重新配对"
};

const DENIED_REASON_ZH: Record<string, string> = {
  user_rejected: "已取消本机确认",
  timeout: "60 秒内未确认，请求已取消",
  channel_not_allowed: "当前入口不允许执行该操作",
  not_ai_readable: "该条目未开启 AI 可读",
  channel_disabled: "该入口已在桌面程序里关闭",
  share_read_only: ERROR_CODE_ZH.share_read_only!,
  owner_required: ERROR_CODE_ZH.owner_required!
};

export function translateErrorMessage(code: string | undefined, message?: string): string {
  const raw = (message ?? "").trim();
  if (code && ERROR_CODE_ZH[code]) {
    if (!raw || raw === code || /^[a-z0-9_:\s.-]+$/i.test(raw)) {
      return ERROR_CODE_ZH[code]!;
    }
    if (/[\u4e00-\u9fff]/.test(raw)) return raw;
    return `${ERROR_CODE_ZH[code]}（${raw}）`;
  }
  for (const [k, zh] of Object.entries(ERROR_CODE_ZH)) {
    if (raw.includes(k)) {
      return `${zh}（${raw}）`;
    }
  }
  return raw || "操作失败，请稍后重试";
}

export function translateDeniedMessage(reason: string | undefined, message?: string): string {
  const raw = (message ?? "").trim();
  if (reason && DENIED_REASON_ZH[reason]) {
    if (!raw || raw === reason || /^[a-z0-9_:\s.-]+$/i.test(raw)) {
      return DENIED_REASON_ZH[reason]!;
    }
    if (/[\u4e00-\u9fff]/.test(raw)) return raw;
    return `${DENIED_REASON_ZH[reason]}（${raw}）`;
  }
  return raw || "操作被拒绝";
}

// ---------------------------------------------------------------------------
// 按平台显示的文案（Linux 上不能出现 Windows 专属说法）
// ---------------------------------------------------------------------------

export type DesktopOs = "windows" | "linux";

/** 从 WebView 的 UA 判断操作系统：WebView2 带 “Windows”，WebKitGTK 带 “Linux / X11”。 */
export function detectDesktopOs(userAgent?: string): DesktopOs {
  const ua =
    userAgent ?? (typeof navigator !== "undefined" ? `${navigator.userAgent} ${navigator.platform ?? ""}` : "");
  return /windows|win32|win64/i.test(ua) ? "windows" : "linux";
}

/** 高敏感确认用的本机认证方式。 */
export function confirmMethodLabel(os: DesktopOs = detectDesktopOs()): string {
  return os === "windows" ? "Windows Hello" : "polkit 系统认证";
}

/** 本机通道默认地址（真实地址以桌面端 Rust 返回的为准）。 */
export function defaultEndpointLabel(os: DesktopOs = detectDesktopOs()): string {
  return os === "windows" ? "\\\\.\\pipe\\1e9pw-agent" : "$XDG_RUNTIME_DIR/1e9pw/agent.sock";
}

/** 本地自动备份默认目录（需求 §13.3）。 */
export function defaultBackupDirLabel(os: DesktopOs = detectDesktopOs()): string {
  return os === "windows" ? "%USERPROFILE%\\Documents\\1e9-PassWord 备份" : "~/Documents/1e9-PassWord-backups";
}
