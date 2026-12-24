// Service Worker 的扩展内部消息路由（与 chrome.* 解耦，便于单元测试）。
//
// 安全约定（评审修复）：
// - 只接受本扩展自己的消息（sender.id 必须等于本扩展 ID）；
// - 扩展自己的页面（弹窗等，sender.url 以 chrome-extension://<本扩展>/ 开头）可以发任何内部消息；
// - 内容脚本运行在网页进程里，网页渲染进程一旦被攻破就能冒充内容脚本发消息，所以内容脚本
//   **只能**上报自己标签页的登录，领到打开账号列表和保存提示用的会话编号；看不到标题、用户名和分组，
//   不能替用户点保存，不能转发任何 pw-proto 请求，也不能指定别的标签页或自带网址；
// - menu.html（账号列表）和 save.html（保存提示）会嵌进网页，网页也能自己嵌一个来骗点击，
//   所以不算“扩展自己的页面”，只能凭各自的会话编号办自己那几件事（见 inlineMenu.ts 和下面的 saveFrame）；
// - 其余子框架（frameId ≠ 0）一律丢弃。

import type { LoginCheckStatus, Request, Response } from "@1e9pw/ui-shared";
import { createInlineMenu, type InlineMenu, type PageRef, type PickedLogin } from "./inlineMenu";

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
  currentPassword?: string;
  capturedAt: number;
  /** 网页里保存提示的会话编号 */
  token: string;
  /** 刚生成、还没跟着表单提交的密码：只在弹窗里提示，网页里不弹 */
  generated?: boolean;
  /** 提交时用户在这个标签页上选过的账号；之后再选别的不影响这一次 */
  picked: PickedLogin | null;
  /** 正在保存：网页提示和弹窗可能同时点，只存一次 */
  saving?: Promise<{ ok: boolean; error?: string }>;
}

/** 保存提示的几种说法：新账号、改了密码、已有但不比对（高敏感）、已锁定暂时查不了。 */
export type SaveMode = "new" | "changed" | "exists" | "locked";

/** 保存提示要显示的内容；只给扩展自己的页面，不给内容脚本。 */
export interface SaveView {
  mode: SaveMode;
  /** “主机名[:端口]” */
  site: string;
  username: string;
  /** 要更新的条目的标题；新账号则是默认标题 */
  title: string;
  /** 新账号可以放进哪些分组 */
  groups: { id: string; name: string }[];
  /** 默认分组；空 = 由后台决定 */
  groupId: string;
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
  sendToTab(tabId: number, message: Record<string, unknown>): Promise<unknown>;
  /** 工具栏图标上的数字；空串 = 不显示 */
  setBadge(tabId: number, text: string): void;
  /** 不再提示保存的网站（“主机名[:端口]”） */
  neverSave: { load(): Promise<string[]>; store(sites: string[]): Promise<void> };
  resetMock?(locked: boolean, wakeSupported: boolean): void;
}

export type ExtensionRpcMessage =
  | { type: "pw:agent-request"; request: Request }
  | { type: "pw:wake-desktop" }
  | { type: "pw:copy-secret"; text: string }
  | { type: "pw:login-submitted"; username: string; password: string; currentPassword?: string }
  | { type: "pw:username-step"; username: string }
  | { type: "pw:menu-open"; purpose: string; force?: boolean }
  | { type: "pw:menu-close" }
  | { type: "pw:continue-fill" }
  | { type: "pw:menu-load"; token: string }
  | { type: "pw:menu-pick"; token: string; itemId: string }
  | { type: "pw:menu-generate"; token: string }
  | { type: "pw:menu-unlock"; token: string }
  | { type: "pw:page-visible" }
  | { type: "pw:save-load"; token: string }
  | { type: "pw:save-confirm"; token: string; title?: string; groupId?: string }
  | { type: "pw:save-dismiss"; token: string }
  | { type: "pw:save-never"; token: string }
  | { type: "pw:site-prefs"; url: string }
  | { type: "pw:allow-save"; url: string }
  | { type: "pw:get-pending-login"; tabId?: number }
  | { type: "pw:confirm-save-login"; tabId?: number; title?: string; groupId?: string }
  | { type: "pw:dismiss-save-login"; tabId?: number }
  | { type: "pw:remember-fill"; tabId: number; url: string; itemId: string; username: string; password: string }
  | { type: "pw:test-reset-mock"; locked?: boolean; wakeSupported?: boolean };

export const CAPTURE_TTL_MS = 120_000;
/** 生成的密码要等用户填完整张注册表单，留久一点 */
const GENERATED_TTL_MS = 10 * 60_000;
const USERNAME_STEP_TTL_MS = 5 * 60_000;
const MAX_CAPTURE_LEN = 4096;
/** 连不上本机程序后，隔这么久再为图标数字去连，免得每开一个网页就拉起一次进程 */
const BADGE_RETRY_MS = 60_000;

type SenderKind = "extension_page" | "menu_page" | "save_page" | "content_script" | "reject";
const FRAME_PAGES: Record<string, SenderKind> = { "/menu.html": "menu_page", "/save.html": "save_page" };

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

/** 存进条目的网址不带查询串和片段：那里常有一次性的跳转参数和令牌。 */
function cleanUrl(url: string): string {
  const u = new URL(url);
  return u.origin + u.pathname;
}

export function createRouter(deps: RouterDeps) {
  const pendingLoginsByTab = new Map<number, PendingLoginCapture>();
  const usernameSteps = new Map<number, { origin: string; username: string; at: number }>();
  const salt = crypto.randomUUID();
  const menu: InlineMenu = createInlineMenu({
    now: deps.now,
    newToken: () => crypto.randomUUID(),
    async digest(text) {
      const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(salt + text));
      return [...new Uint8Array(hash)].map((b) => b.toString(16).padStart(2, "0")).join("");
    },
    sendToAgent: deps.sendToAgent,
    sendToTab: deps.sendToTab
  });
  const timers = deps.timers ?? globalThis;
  let expiryTimer: ReturnType<typeof setTimeout> | undefined;
  const badged = new Set<number>();
  let badgeRetryAt = 0;

  /** 工具栏图标上显示这个网站有几个账号。 */
  async function refreshBadge(page: PageRef) {
    if (deps.now() < badgeRetryAt) return;
    let n = 0;
    try {
      n = await menu.count(page);
    } catch {
      badgeRetryAt = deps.now() + BADGE_RETRY_MS;
    }
    if (n > 0) badged.add(page.tabId);
    else badged.delete(page.tabId);
    deps.setBadge(page.tabId, n > 9 ? "9+" : n > 0 ? String(n) : "");
  }

  function clearBadges() {
    for (const tabId of badged) deps.setBadge(tabId, "");
    badged.clear();
  }

  /** 用户说过这个网站不再提示。刚生成的强密码例外，不能悄悄丢掉。 */
  async function muted(rec: PendingLoginCapture): Promise<boolean> {
    return !rec.generated && (await deps.neverSave.load()).includes(new URL(rec.url).host);
  }

  function classify(sender: SenderLike): SenderKind {
    if (!sender || sender.id !== deps.extensionId) return "reject";
    if (typeof sender.url === "string" && sender.url.startsWith(deps.extensionOrigin)) {
      const framed = FRAME_PAGES[new URL(sender.url).pathname];
      if (framed) return framed;
      return sender.frameId ? "reject" : "extension_page";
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

  const expiryOf = (rec: PendingLoginCapture) =>
    rec.capturedAt + (rec.generated ? GENERATED_TTL_MS : CAPTURE_TTL_MS);

  function fresh(tabId: number, now = deps.now()): PendingLoginCapture | null {
    const rec = pendingLoginsByTab.get(tabId);
    if (!rec) return null;
    if (now >= expiryOf(rec)) {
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

  function drop(rec: PendingLoginCapture) {
    if (pendingLoginsByTab.get(rec.tabId) === rec) pendingLoginsByTab.delete(rec.tabId);
  }

  /** 这次提交的登录存过没有。 */
  async function inspect(
    rec: PendingLoginCapture
  ): Promise<{ status: LoginCheckStatus | "locked" | "unknown"; itemId?: string; title?: string }> {
    const picked = rec.picked;
    if (
      picked?.passwordDigest &&
      (!rec.username || !picked.username || rec.username.toLowerCase() === picked.username.trim().toLowerCase()) &&
      picked.passwordDigest === (await menu.digest(rec.password))
    ) {
      // 就是刚才从密码库填进去的那个（高敏感条目 agent 不比对密码，只能靠这个认出来）
      return { status: "same", itemId: picked.itemId };
    }
    const res = await deps
      .sendToAgent({
        type: "check_login",
        url: rec.url,
        username: rec.username,
        password: rec.password,
        ...(rec.currentPassword ? { current_password: rec.currentPassword } : {}),
        ...(picked ? { item_id: picked.itemId } : {})
      })
      .catch(() => null);
    if (res?.type === "login_check") return { status: res.status, itemId: res.item_id, title: res.title };
    if (res?.type === "error" && res.code === "locked") return { status: "locked" };
    // 连接断了，或后台太旧不认识这个请求：照样提示，但保存时不能当成新账号，否则会重复建条目
    return { status: "unknown" };
  }

  async function groupChoices(): Promise<Pick<SaveView, "groups" | "groupId">> {
    const res = await deps.sendToAgent({ type: "list_groups" }).catch(() => null);
    // 只读的、正在换钥匙的共享分组现在都写不进去
    const all =
      res?.type === "groups" ? res.groups.filter((g) => g.shared_from?.role !== "read" && !g.shared_from?.rotating) : [];
    return {
      groups: all.map((g) => ({
        id: g.id,
        name: g.shared_from ? `${g.name}（${g.shared_from.owner_name} 共享）` : g.name
      })),
      groupId: all.find((g) => g.is_default)?.id ?? ""
    };
  }

  /** 要不要提示保存；要的话提示里显示什么。 */
  async function describePending(rec: PendingLoginCapture | null): Promise<SaveView | null> {
    if (!rec) return null;
    const found = (await muted(rec)) ? null : await inspect(rec);
    if (!found || found.status === "same") {
      drop(rec);
      return null;
    }
    const url = new URL(rec.url);
    const mode: SaveMode = found.status === "unknown" ? "new" : found.status;
    return {
      mode,
      site: url.host,
      username: rec.username,
      title: found.title ?? url.hostname,
      ...(mode === "new" ? await groupChoices() : { groups: [], groupId: "" })
    };
  }

  function saveCaptured(rec: PendingLoginCapture, title?: unknown, groupId?: unknown) {
    rec.saving ??= saveOnce(rec, title, groupId).finally(() => (rec.saving = undefined));
    return rec.saving;
  }

  async function saveOnce(
    rec: PendingLoginCapture,
    title: unknown,
    groupId: unknown
  ): Promise<{ ok: boolean; error?: string }> {
    const found = await inspect(rec);
    if (found.status === "same") {
      drop(rec);
      return { ok: true };
    }
    if (found.status === "locked") {
      rec.capturedAt = deps.now();
      const wake = await deps.wakeDesktop();
      return {
        ok: false,
        error: wake.ok ? "已打开桌面程序，解锁后再点一次保存" : (wake.manualHint ?? "请先解锁密码库")
      };
    }
    if (found.status === "unknown") {
      return { ok: false, error: "没能确认这个账号是否已保存。请更新或重启 1e9-PassWord 桌面程序，再试一次" };
    }
    const isNew = !found.itemId;
    const response = await deps.sendToAgent({
      type: "save_login",
      url: rec.url,
      username: rec.username,
      password: rec.password,
      item_id: found.itemId,
      title: isNew && typeof title === "string" && title.trim() ? title.trim().slice(0, 200) : undefined,
      group_id: isNew && typeof groupId === "string" && groupId ? groupId : undefined
    }).catch(() => null);
    if (!response) return { ok: false, error: "本机连接中断，请先检查登录是否已保存" };
    if (response.type !== "item_saved") {
      return { ok: false, error: "message" in response && response.message ? response.message : "没有保存成功，请重试" };
    }
    drop(rec);
    void refreshBadge(rec);
    return { ok: true };
  }

  /** 网页里的保存提示：凭会话编号，只能处理自己标签页上那一次登录。 */
  async function saveFrame(msg: ExtensionRpcMessage, tabId: number | undefined): Promise<unknown> {
    const rec = tabId === undefined ? null : fresh(tabId);
    if (!rec || rec.generated || (msg as { token?: unknown }).token !== rec.token) {
      return { ok: false, error: "这次登录已过期，请在弹窗里新建条目" };
    }
    switch (msg.type) {
      case "pw:save-load":
        return { ok: true, view: await describePending(rec) };
      case "pw:save-confirm":
        return saveCaptured(rec, msg.title, msg.groupId);
      case "pw:save-never": {
        const site = new URL(rec.url).host;
        const sites = await deps.neverSave.load();
        if (!sites.includes(site)) await deps.neverSave.store([...sites, site]);
        drop(rec);
        return { ok: true };
      }
      case "pw:save-dismiss":
        drop(rec);
        return { ok: true };
      default:
        return { ok: false, error: "保存提示无权发送此消息" };
    }
  }

  async function handle(raw: unknown, sender: SenderLike): Promise<unknown> {
    if (!raw || typeof raw !== "object") return undefined;
    const msg = raw as ExtensionRpcMessage;
    if (typeof msg.type !== "string" || !msg.type.startsWith("pw:")) return undefined;

    const kind = classify(sender);
    if (kind === "reject") {
      return { ok: false, error: "消息来源不可信，已拦截" };
    }

    if (kind === "save_page") return saveFrame(msg, sender.tab?.id);

    if (kind === "menu_page") {
      const tabId = sender.tab?.id;
      const token = (msg as { token?: unknown }).token;
      switch (msg.type) {
        case "pw:menu-load":
          return menu.load(tabId, token);
        case "pw:menu-pick":
          return menu.pick(tabId, token, msg.itemId).catch(() => ({ ok: false, error: "本机连接中断，请重试" }));
        case "pw:menu-generate": {
          const { reply, saved } = await menu
            .generate(tabId, token)
            .catch(() => ({ reply: { ok: false, error: "本机连接中断，请重试" }, saved: undefined }));
          // 先记下来：万一网页没被识别为提交，弹窗里还能把这个密码存下来
          if (saved) {
            pendingLoginsByTab.set(saved.tabId, {
              ...saved,
              url: cleanUrl(saved.url),
              capturedAt: deps.now(),
              token: crypto.randomUUID(),
              generated: true,
              picked: null
            });
          }
          return reply;
        }
        case "pw:menu-unlock": {
          const s = await menu.load(tabId, token);
          return s.ok ? deps.wakeDesktop() : s;
        }
        default:
          return { ok: false, error: "账号列表无权发送此消息" };
      }
    }

    if (kind === "content_script") {
      const page = { tabId: sender.tab!.id!, origin: originOf(sender.url)!, url: sender.url! };
      switch (msg.type) {
        case "pw:menu-open":
          return menu.open(page, msg.purpose, msg.force === true).catch(() => ({ ok: false }));
        case "pw:menu-close":
          menu.close(page.tabId);
          return { ok: true };
        case "pw:continue-fill":
          return menu.continueFill(page).catch(() => ({ ok: false }));
        case "pw:username-step":
          if (typeof msg.username === "string" && msg.username && msg.username.length <= MAX_CAPTURE_LEN) {
            usernameSteps.set(page.tabId, { origin: page.origin, username: msg.username, at: deps.now() });
          }
          return { ok: true };
        case "pw:login-submitted": {
          const { tabId, origin } = page;
          let username = typeof msg.username === "string" ? msg.username : "";
          const password = typeof msg.password === "string" ? msg.password : "";
          const old = typeof msg.currentPassword === "string" ? msg.currentPassword : "";
          if (!password || [password, username, old].some((s) => s.length > MAX_CAPTURE_LEN)) {
            return { ok: false };
          }
          if (!username && !old) {
            // 分步登录的密码页常常没有用户名，用第一步填的或选的
            const step = usernameSteps.get(tabId);
            if (step && step.origin === origin && deps.now() - step.at < USERNAME_STEP_TTL_MS) username = step.username;
            else username = menu.pickedOn(page)?.username ?? "";
          }
          // 网址取浏览器给出的 sender.url，不信任消息里自带的
          pendingLoginsByTab.set(tabId, {
            tabId,
            origin,
            url: cleanUrl(page.url),
            username,
            password,
            ...(old ? { currentPassword: old } : {}),
            picked: menu.pickedOn(page),
            capturedAt: deps.now(),
            token: crypto.randomUUID()
          });
          return { ok: true };
        }
        case "pw:get-pending-login": {
          const rec = pendingForContent(sender);
          const ask = await describePending(rec?.generated ? null : rec);
          // 只给会话编号，内容由 save.html 自己来取；continues = 分步登录，等密码框出现后接着填
          return { ok: true, save: ask ? rec!.token : null, continues: menu.continues(page) };
        }
        case "pw:dismiss-save-login": {
          const tabId = sender.tab!.id!;
          if (pendingForContent(sender)) pendingLoginsByTab.delete(tabId);
          return { ok: true };
        }
        case "pw:page-visible":
          void refreshBadge(page);
          return { ok: true };
        default:
          return { ok: false, error: "内容脚本无权发送此消息" };
      }
    }

    // 扩展自己的页面
    switch (msg.type) {
      case "pw:agent-request":
        return deps
          .sendToAgent(msg.request)
          .then((response) => {
            if (msg.request.type === "lock" && response.type === "ok") clearBadges();
            return { ok: true, response };
          })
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
        return { ok: true, pending: await describePending(typeof msg.tabId === "number" ? fresh(msg.tabId) : null) };
      }
      case "pw:site-prefs": {
        const origin = originOf(msg.url);
        return { ok: true, never: origin !== null && (await deps.neverSave.load()).includes(new URL(origin).host) };
      }
      case "pw:allow-save": {
        const origin = originOf(msg.url);
        if (!origin) return { ok: false };
        const site = new URL(origin).host;
        await deps.neverSave.store((await deps.neverSave.load()).filter((s) => s !== site));
        return { ok: true };
      }
      case "pw:remember-fill": {
        const origin = originOf(msg.url);
        if (origin) await menu.remember(msg.tabId, origin, msg.itemId, msg.username, msg.password);
        return { ok: true };
      }
      case "pw:dismiss-save-login":
        if (typeof msg.tabId === "number") pendingLoginsByTab.delete(msg.tabId);
        return { ok: true };
      case "pw:confirm-save-login": {
        const rec = typeof msg.tabId === "number" ? fresh(msg.tabId) : null;
        if (!rec) return { ok: false, error: "待保存的登录凭据已过期" };
        return saveCaptured(rec, msg.title, msg.groupId);
      }
      case "pw:test-reset-mock":
        if (!deps.isMockBuild || !deps.resetMock) return { ok: false, error: "仅测试构建可用" };
        deps.resetMock(Boolean(msg.locked), msg.wakeSupported ?? true);
        for (const tabId of [...pendingLoginsByTab.keys()]) forgetTab(tabId);
        return { ok: true };
      default:
        return { ok: false, error: "未知消息" };
    }
  }

  function forgetTab(tabId: number) {
    pendingLoginsByTab.delete(tabId);
    usernameSteps.delete(tabId);
    badged.delete(tabId);
    menu.forgetTab(tabId);
  }

  return {
    handle,
    onTabRemoved: forgetTab,
    /** 只在等待重载时计时，最近一条登录过期后重新核对所有条件。 */
    hasPendingLogins(onExpiry: () => void) {
      timers.clearTimeout(expiryTimer);
      const now = deps.now();
      let nextExpiry = Infinity;
      for (const tabId of pendingLoginsByTab.keys()) {
        const rec = fresh(tabId, now);
        if (rec) nextExpiry = Math.min(nextExpiry, expiryOf(rec));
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
