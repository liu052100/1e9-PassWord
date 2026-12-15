// Service Worker 的扩展内部消息路由（与 chrome.* 解耦，便于单元测试）。
//
// 安全约定（评审修复）：
// - 只接受本扩展自己的消息（sender.id 必须等于本扩展 ID）；
// - 扩展自己的页面（弹窗等，sender.url 以 chrome-extension://<本扩展>/ 开头）可以发任何内部消息；
// - 内容脚本运行在网页进程里，网页渲染进程一旦被攻破就能冒充内容脚本发消息，所以内容脚本
//   **只能**上报自己标签页的表单提交、查询/确认/放弃**自己标签页、同一来源**的待保存登录，
//   不能转发任何 pw-proto 请求，也不能指定别的标签页或自带网址、用户名、密码；
// - 子框架（frameId ≠ 0）一律丢弃。

import type { Request, Response } from "@1e9pw/ui-shared";

export interface SenderLike {
  id?: string;
  url?: string;
  frameId?: number;
  tab?: { id?: number };
}

export interface PendingLoginCapture {
  tabId: number;
  origin: string;
  url: string;
  username: string;
  password: string;
  capturedAt: number;
}

export interface WakeResult {
  ok: boolean;
  message?: string;
  manualHint?: string;
}

export interface RouterDeps {
  extensionId: string;
  /** `chrome.runtime.getURL("")`，形如 `chrome-extension://<id>/` */
  extensionOrigin: string;
  isMockBuild: boolean;
  now(): number;
  timers?: Pick<typeof globalThis, "setTimeout" | "clearTimeout">;
  sendToAgent(req: Request): Promise<Response>;
  copySecret(text: string): Promise<number>;
  wakeDesktop(): Promise<WakeResult>;
  resetMock?(locked: boolean, wakeSupported: boolean): void;
}

export type ExtensionRpcMessage =
  | { type: "pw:agent-request"; request: Request }
  | { type: "pw:wake-desktop" }
  | { type: "pw:copy-secret"; text: string }
  | { type: "pw:login-submitted"; username: string; password: string }
  | { type: "pw:get-pending-login"; tabId?: number }
  | { type: "pw:confirm-save-login"; tabId?: number; title?: string }
  | { type: "pw:dismiss-save-login"; tabId?: number }
  | { type: "pw:test-reset-mock"; locked?: boolean; wakeSupported?: boolean };

export const CAPTURE_TTL_MS = 120_000;
const MAX_CAPTURE_LEN = 4096;

type SenderKind = "extension_page" | "content_script" | "reject";

function originOf(url: string | undefined): string | null {
  if (!url) return null;
  try {
    const u = new URL(url);
    if (u.protocol !== "https:" && u.protocol !== "http:") return null;
    return u.origin;
  } catch {
    return null;
  }
}

export function createRouter(deps: RouterDeps) {
  const pendingLoginsByTab = new Map<number, PendingLoginCapture>();
  const timers = deps.timers ?? globalThis;
  let expiryTimer: ReturnType<typeof setTimeout> | undefined;

  function classify(sender: SenderLike): SenderKind {
    if (!sender || sender.id !== deps.extensionId) return "reject";
    if (typeof sender.url === "string" && sender.url.startsWith(deps.extensionOrigin)) {
      return "extension_page";
    }
    if (
      sender.tab?.id !== undefined &&
      sender.frameId === 0 &&
      originOf(sender.url) !== null
    ) {
      return "content_script";
    }
    return "reject";
  }

  function fresh(tabId: number, now = deps.now()): PendingLoginCapture | null {
    const rec = pendingLoginsByTab.get(tabId);
    if (!rec) return null;
    if (now - rec.capturedAt >= CAPTURE_TTL_MS) {
      pendingLoginsByTab.delete(tabId);
      return null;
    }
    return rec;
  }

  /** 内容脚本只能碰自己标签页、且与当前页面同一来源的待保存登录。 */
  function pendingForContent(sender: SenderLike): PendingLoginCapture | null {
    const tabId = sender.tab?.id;
    if (tabId === undefined) return null;
    const rec = fresh(tabId);
    if (!rec) return null;
    return rec.origin === originOf(sender.url) ? rec : null;
  }

  async function saveCaptured(rec: PendingLoginCapture, title?: string) {
    const response = await deps.sendToAgent({
      type: "save_login",
      url: rec.url,
      username: rec.username,
      password: rec.password,
      title: typeof title === "string" ? title.slice(0, 200) : undefined
    }).catch(() => null);
    if (!response) return { ok: false, error: "本机连接中断，请先检查登录是否已保存" };
    if (response.type === "item_saved" && pendingLoginsByTab.get(rec.tabId) === rec) {
      pendingLoginsByTab.delete(rec.tabId);
    }
    return { ok: response.type === "item_saved", response };
  }

  async function handle(raw: unknown, sender: SenderLike): Promise<unknown> {
    if (!raw || typeof raw !== "object") return undefined;
    const msg = raw as ExtensionRpcMessage;
    if (typeof msg.type !== "string" || !msg.type.startsWith("pw:")) return undefined;

    const kind = classify(sender);
    if (kind === "reject") {
      return { ok: false, error: "消息来源不可信，已拦截" };
    }

    if (kind === "content_script") {
      switch (msg.type) {
        case "pw:login-submitted": {
          const tabId = sender.tab!.id!;
          const origin = originOf(sender.url)!;
          const username = typeof msg.username === "string" ? msg.username : "";
          const password = typeof msg.password === "string" ? msg.password : "";
          if (!password || password.length > MAX_CAPTURE_LEN || username.length > MAX_CAPTURE_LEN) {
            return { ok: false };
          }
          // 网址取浏览器给出的 sender.url，不信任消息里自带的
          pendingLoginsByTab.set(tabId, {
            tabId,
            origin,
            url: sender.url!,
            username,
            password,
            capturedAt: deps.now()
          });
          return { ok: true };
        }
        case "pw:get-pending-login": {
          const rec = pendingForContent(sender);
          return { ok: true, pending: rec ? { url: rec.url, username: rec.username } : null };
        }
        case "pw:dismiss-save-login": {
          const tabId = sender.tab!.id!;
          if (pendingForContent(sender)) pendingLoginsByTab.delete(tabId);
          return { ok: true };
        }
        case "pw:confirm-save-login": {
          const rec = pendingForContent(sender);
          if (!rec) return { ok: false, error: "待保存的登录凭据已过期" };
          return saveCaptured(rec);
        }
        default:
          return { ok: false, error: "内容脚本无权发送此消息" };
      }
    }

    // 扩展自己的页面
    switch (msg.type) {
      case "pw:agent-request":
        return deps
          .sendToAgent(msg.request)
          .then((response) => ({ ok: true, response }))
          .catch((err: unknown) => ({
            ok: false,
            error: err instanceof Error ? err.message : String(err)
          }));
      case "pw:wake-desktop":
        return deps.wakeDesktop();
      case "pw:copy-secret": {
        if (typeof msg.text !== "string" || msg.text.length === 0 || msg.text.length > 1024) {
          return { ok: false, error: "复制内容无效" };
        }
        try {
          const secs = await deps.copySecret(msg.text);
          return { ok: true, clearAfterSecs: secs };
        } catch (err: unknown) {
          return { ok: false, error: err instanceof Error ? err.message : String(err) };
        }
      }
      case "pw:get-pending-login": {
        const rec = typeof msg.tabId === "number" ? fresh(msg.tabId) : null;
        return { ok: true, pending: rec ? { url: rec.url, username: rec.username } : null };
      }
      case "pw:dismiss-save-login":
        if (typeof msg.tabId === "number") pendingLoginsByTab.delete(msg.tabId);
        return { ok: true };
      case "pw:confirm-save-login": {
        const rec = typeof msg.tabId === "number" ? fresh(msg.tabId) : null;
        if (!rec) return { ok: false, error: "待保存的登录凭据已过期" };
        return saveCaptured(rec, msg.title);
      }
      case "pw:test-reset-mock":
        if (!deps.isMockBuild || !deps.resetMock) return { ok: false, error: "仅测试构建可用" };
        deps.resetMock(Boolean(msg.locked), msg.wakeSupported ?? true);
        pendingLoginsByTab.clear();
        return { ok: true };
      default:
        return { ok: false, error: "未知消息" };
    }
  }

  return {
    handle,
    onTabRemoved(tabId: number) {
      pendingLoginsByTab.delete(tabId);
    },
    /** 只在等待重载时计时，最近一条登录过期后重新核对所有条件。 */
    hasPendingLogins(onExpiry: () => void) {
      timers.clearTimeout(expiryTimer);
      const now = deps.now();
      let nextExpiry = Infinity;
      for (const tabId of pendingLoginsByTab.keys()) {
        const rec = fresh(tabId, now);
        if (rec) nextExpiry = Math.min(nextExpiry, rec.capturedAt + CAPTURE_TTL_MS);
      }
      if (nextExpiry === Infinity) return false;
      expiryTimer = timers.setTimeout(onExpiry, nextExpiry - now);
      return true;
    },
    /** 仅供测试：当前暂存的条数 */
    pendingCount() {
      return pendingLoginsByTab.size;
    }
  };
}
