import { formatBytes } from "@1e9pw/ui-shared";

/** 按 docs/自动更新.md §8 定义的更新检查结果。 */
export interface UpdateInfo {
  current: string;
  latest: string | null;
  available: boolean;
  notes: string | null;
  pub_date: string | null;
  checked_at: string;
  error: string | null;
}

export type UpdateStage = "download" | "verify" | "install";

/** 按 docs/自动更新.md §8 定义的 `update-progress` 事件载荷。 */
export interface UpdateProgress {
  stage: UpdateStage;
  downloaded: number;
  total: number | null;
}

/** 项目 GitHub 仓库（与 crates/pw-update 的 REPO_URL 一致） */
export const REPO_URL = "https://github.com/liu052100/1e9-PassWord";
/** 关于页上显示的短地址 */
export const REPO_LABEL = REPO_URL.replace(/^https:\/\//, "");

export const AUTO_CHECK_STORAGE_KEY = "pw.update.autoCheck";
export const LAST_CHECKED_STORAGE_KEY = "pw.update.lastCheckedAt";
export const AUTO_CHECK_INITIAL_DELAY_MS = 10_000;
export const AUTO_CHECK_INTERVAL_MS = 24 * 60 * 60 * 1000;
export const VERSION_CHANGED_PREFIX = "发现的新版本已变化";
export const UPDATE_EDIT_BLOCKED_MSG = "正在更新，暂时不能编辑";

export type StorageLike = Pick<Storage, "getItem" | "setItem">;

export function safeLocalStorage(): StorageLike | null {
  try {
    return typeof localStorage !== "undefined" ? localStorage : null;
  } catch {
    return null;
  }
}

export function readAutoCheck(storage: StorageLike | null | undefined): boolean {
  if (!storage) return true;
  try {
    const raw = storage.getItem(AUTO_CHECK_STORAGE_KEY);
    if (raw === "false" || raw === "0") return false;
  } catch {
    // 禁用存储时退回默认开启
  }
  return true;
}

/** 返回 true 表示已持久化到本地存储，false 表示写入失败（仅本次会话有效）。 */
export function writeAutoCheck(storage: StorageLike | null | undefined, enabled: boolean): boolean {
  if (!storage) return false;
  try {
    storage.setItem(AUTO_CHECK_STORAGE_KEY, enabled ? "true" : "false");
    return true;
  } catch {
    return false;
  }
}

export function readLastCheckedAt(storage: StorageLike | null | undefined): string | null {
  if (!storage) return null;
  try {
    const raw = storage.getItem(LAST_CHECKED_STORAGE_KEY);
    return raw && raw.trim() ? raw : null;
  } catch {
    return null;
  }
}

export function writeLastCheckedAt(storage: StorageLike | null | undefined, iso: string): boolean {
  if (!storage) return false;
  try {
    storage.setItem(LAST_CHECKED_STORAGE_KEY, iso);
    return true;
  } catch {
    return false;
  }
}

export interface SchedulerTimers {
  setTimeout: (fn: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimeout: (id: ReturnType<typeof setTimeout>) => void;
  setInterval: (fn: () => void, ms: number) => ReturnType<typeof setInterval>;
  clearInterval: (id: ReturnType<typeof setInterval>) => void;
}

export interface UpdateSchedulerOptions {
  enabled: boolean;
  onCheck: () => void | Promise<void>;
  initialDelayMs?: number;
  intervalMs?: number;
  timers?: SchedulerTimers;
}

export interface UpdateScheduler {
  setEnabled(enabled: boolean): void;
  destroy(): void;
}

const DEFAULT_TIMERS: SchedulerTimers = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (id) => globalThis.clearTimeout(id),
  setInterval: (fn, ms) => globalThis.setInterval(fn, ms),
  clearInterval: (id) => globalThis.clearInterval(id)
};

/**
 * 自动检查计时器：开启时启动后等待 initialDelayMs（默认 10 秒）查一次，
 * 之后每隔 intervalMs（默认 24 小时）查一次；关闭或销毁时立即清除所有定时器。
 */
export function createUpdateScheduler(options: UpdateSchedulerOptions): UpdateScheduler {
  const timers = options.timers ?? DEFAULT_TIMERS;
  const initialDelayMs = Math.max(0, options.initialDelayMs ?? AUTO_CHECK_INITIAL_DELAY_MS);
  const intervalMs = Math.max(1, options.intervalMs ?? AUTO_CHECK_INTERVAL_MS);

  let enabled = false;
  let destroyed = false;
  let initialTimer: ReturnType<typeof setTimeout> | null = null;
  let periodicTimer: ReturnType<typeof setInterval> | null = null;

  function clearAll() {
    if (initialTimer !== null) {
      timers.clearTimeout(initialTimer);
      initialTimer = null;
    }
    if (periodicTimer !== null) {
      timers.clearInterval(periodicTimer);
      periodicTimer = null;
    }
  }

  function arm() {
    clearAll();
    if (destroyed || !enabled) return;
    initialTimer = timers.setTimeout(() => {
      initialTimer = null;
      if (destroyed || !enabled) return;
      void options.onCheck();
      periodicTimer = timers.setInterval(() => {
        if (destroyed || !enabled) return;
        void options.onCheck();
      }, intervalMs);
    }, initialDelayMs);
  }

  function setEnabled(next: boolean) {
    if (destroyed || enabled === next) return;
    enabled = next;
    if (enabled) arm();
    else clearAll();
  }

  if (options.enabled) setEnabled(true);

  return {
    setEnabled,
    destroy() {
      destroyed = true;
      enabled = false;
      clearAll();
    }
  };
}

/** 更新说明按空行分段落，保留纯文本，不按 HTML 渲染。 */
export function splitNotesParagraphs(notes: string | null | undefined): string[] {
  if (!notes) return [];
  return notes
    .replace(/\r\n/g, "\n")
    .split(/\n\s*\n/)
    .map((p) => p.trim())
    .filter((p) => p.length > 0);
}

export interface FormattedProgress {
  label: string;
  percent: number | null;
  detail: string | null;
}

export function formatUpdateProgress(progress: UpdateProgress | null): FormattedProgress {
  if (!progress) {
    return { label: "准备下载…", percent: null, detail: null };
  }
  if (progress.stage === "download") {
    if (progress.total !== null && progress.total > 0) {
      const percent = Math.min(100, Math.max(0, Math.round((progress.downloaded / progress.total) * 100)));
      return {
        label: `下载中 ${percent}%`,
        percent,
        detail: `${formatBytes(progress.downloaded)} / ${formatBytes(progress.total)}`
      };
    }
    return {
      label: "下载中",
      percent: null,
      detail: progress.downloaded > 0 ? formatBytes(progress.downloaded) : null
    };
  }
  if (progress.stage === "verify") {
    return { label: "验证签名…", percent: 100, detail: null };
  }
  return { label: "正在安装…", percent: 100, detail: null };
}

/** 进度条 aria-valuetext：明确区分下载中、验证签名、安装中。 */
export function formatProgressValueText(
  stage: UpdateStage | "done" | null,
  percent: number | null
): string {
  if (stage === "done") return "安装已启动";
  if (stage === "install") return "安装中";
  if (stage === "verify") return "验证签名";
  if (stage === "download") {
    return percent !== null ? `下载中 ${percent}%` : "下载中";
  }
  return "准备更新";
}

/** 读屏礼貌播报：只在阶段变化时变化，不包含实时百分比。 */
export function formatStageAnnouncement(stage: UpdateStage | "done" | null): string {
  switch (stage) {
    case "download":
      return "正在下载更新安装包";
    case "verify":
      return "正在验证安装包签名";
    case "install":
      return "正在安装更新";
    case "done":
      return "安装程序已启动，正在完成更新";
    default:
      return "";
  }
}

export function isVersionChangedError(err: unknown): boolean {
  const raw = (err instanceof Error ? err.message : typeof err === "string" ? err : "").trim();
  return raw.startsWith(VERSION_CHANGED_PREFIX);
}

/** 收集 `update-warning` 警告提示：去首尾空白并去重。 */
export function appendUpdateWarning(existing: readonly string[], raw: unknown): string[] {
  const msg = typeof raw === "string" ? raw.trim() : "";
  if (!msg || existing.includes(msg)) return [...existing];
  return [...existing, msg];
}

/** 验签失败统一文案且不拼接重复描述；其他错误保留原中文原因。 */
export function normalizeInstallError(err: unknown): string {
  const raw = (err instanceof Error ? err.message : typeof err === "string" ? err : "").trim();
  if (!raw) return "更新安装失败，请重试";
  if (/签名|验签|minisign|signature/i.test(raw)) {
    return "签名验证失败，已停止安装";
  }
  return raw;
}

export interface UpdateConfirmOptions {
  title: string;
  message: string;
  confirmLabel: string;
  cancelLabel: string;
  danger: boolean;
}

export function buildUpdateConfirmOptions(version: string, hasUnsavedChanges: boolean): UpdateConfirmOptions {
  const base =
    `将下载 1e9-PassWord v${version} 新版安装包、验证签名并安装。` +
    `安装期间后台代理（pw agent）会重启，完成后需要重新解锁密码库。`;
  return {
    title: `更新到 v${version}？`,
    message: hasUnsavedChanges
      ? `当前有未保存的编辑内容，继续更新会丢失这些修改。${base}`
      : base,
    confirmLabel: hasUnsavedChanges ? "放弃未保存内容并更新" : "开始更新",
    cancelLabel: "取消",
    danger: hasUnsavedChanges
  };
}
