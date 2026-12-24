// 登录框旁边账号列表的后台部分（与 chrome.* 解耦，便于单元测试）。
//
// 三方各管一段，谁都拿不到多余的东西：
// - 内容脚本（跑在网页进程里）只能说“我这页要打开列表”，拿到一次性会话编号；看不到标题和用户名；
// - 列表页 menu.html（扩展自己的隔离页面，嵌在网页里）凭会话编号取账号、选账号，不能发别的请求；
// - 填什么、填到哪由这里决定：只从当前网站的候选里取，只发给会话所在标签页的顶层页面。

import type { FillCandidate, Request, Response } from "@1e9pw/ui-shared";
import { pageAllowsPassword, type FieldPurpose, type FillResult } from "./formLogic";

/** 列表里的一行；只带显示要用的内容。 */
export interface MenuItem {
  item_id: string;
  title: string;
  username: string;
  high: boolean;
  /** 和当前页面不是同一主机同一端口时，标出条目存的是哪个站点 */
  site: string;
}

export type MenuView =
  | { state: "locked" | "offline" }
  | { state: "list"; purpose: FieldPurpose; host: string; items: MenuItem[] };

export interface PageRef {
  tabId: number;
  origin: string;
  url: string;
}

/** 用户在这个标签页上选过的账号：验证码列表里排最前，分步登录时接着填密码，保存时认出是同一个账号。 */
export interface PickedLogin {
  origin: string;
  itemId: string;
  username: string;
  passwordDigest?: string;
  /** 第一步只填了用户名，等密码框出现后接着填；到这个时间为止，只用一次 */
  continueUntil?: number;
}

export interface InlineMenuDeps {
  now(): number;
  newToken(): string;
  digest(text: string): Promise<string>;
  sendToAgent(req: Request): Promise<Response>;
  sendToTab(tabId: number, message: Record<string, unknown>): Promise<unknown>;
}

interface Session extends PageRef {
  token: string;
  purpose: FieldPurpose;
  expiresAt: number;
}

export interface MenuReply {
  ok: boolean;
  error?: string;
}

const SESSION_TTL_MS = 10 * 60_000;
export const CONTINUE_TTL_MS = 2 * 60_000;
const PURPOSES: readonly FieldPurpose[] = ["login", "username", "new-password", "new-or-login", "totp"];
/** 这种输入框可以填新生成的密码。 */
export const canGenerate = (p: FieldPurpose) => p === "new-password" || p === "new-or-login";
const EXPIRED = "列表已过期，请重新点一下输入框";
const HTTP_REFUSED = "页面是未加密的 HTTP，条目里存的不是 HTTP 网址，已拒绝填充";

export function createInlineMenu(deps: InlineMenuDeps) {
  const sessions = new Map<number, Session>();
  const picked = new Map<number, PickedLogin>();

  function usable(c: FillCandidate, purpose: FieldPurpose): boolean {
    if (purpose === "new-password") return false;
    if (purpose === "totp") return Boolean(c.totp_field_id);
    if (purpose === "username") return Boolean(c.username);
    return Boolean(c.password_field_id);
  }

  async function candidates(page: PageRef): Promise<FillCandidate[]> {
    const res = await deps.sendToAgent({ type: "fill_candidates", url: page.url });
    return res.type === "fill_candidates" ? res.candidates : [];
  }

  function pickedOn(page: Pick<PageRef, "tabId" | "origin">): PickedLogin | null {
    const p = picked.get(page.tabId);
    return p && p.origin === page.origin ? p : null;
  }

  async function view(s: Session): Promise<MenuView> {
    let list: FillCandidate[];
    try {
      const st = await deps.sendToAgent({ type: "status" });
      if (st.type !== "status") return { state: "offline" };
      if (!st.initialized || st.locked) return { state: "locked" };
      list = (await candidates(s)).filter((c) => usable(c, s.purpose));
    } catch {
      return { state: "offline" };
    }
    const first = pickedOn(s)?.itemId;
    if (first) list.sort((a, b) => Number(b.item_id === first) - Number(a.item_id === first));
    return {
      state: "list",
      purpose: s.purpose,
      host: new URL(s.url).host,
      items: list.map((c) => ({
        item_id: c.item_id,
        title: c.title,
        username: c.username ?? "",
        high: c.sensitivity === "high",
        site: c.same_port ? "" : c.site
      }))
    };
  }

  function sessionOf(tabId: number | undefined, token: unknown): Session | null {
    const s = tabId === undefined ? undefined : sessions.get(tabId);
    if (!s || typeof token !== "string" || s.token !== token) return null;
    if (deps.now() >= s.expiresAt) {
      sessions.delete(s.tabId);
      return null;
    }
    return s;
  }

  /** 记下这个标签页填过哪个账号（密码只留加盐摘要），登录提交后才认得出“就是刚填的那个”。 */
  async function remember(tabId: number, origin: string, itemId: string, username: string, password: string) {
    picked.set(tabId, { origin, itemId, username, passwordDigest: await deps.digest(password) });
  }

  async function fillTab(page: PageRef, message: Record<string, unknown>): Promise<MenuReply & { reply?: FillResult }> {
    const reply = (await deps
      .sendToTab(page.tabId, { ...message, expectedOrigin: page.origin })
      .catch(() => null)) as FillResult | null;
    if (reply?.filled) return { ok: true, reply };
    return {
      ok: false,
      error: reply?.reason === "origin_mismatch" ? "页面已经跳转到别的网站，已取消填充" : "没找到可以填的输入框"
    };
  }

  /** 取密码并填到页面。高敏感条目由 agent 弹本机确认。 */
  async function fillLogin(page: PageRef, c: FillCandidate, continuing = false): Promise<MenuReply> {
    if (!c.password_field_id) return { ok: false, error: "这个条目没有密码" };
    if (!pageAllowsPassword(page.url, c.http_ok)) return { ok: false, error: HTTP_REFUSED };
    const rev = await deps.sendToAgent({
      type: "reveal",
      item_id: c.item_id,
      field_ids: [c.password_field_id],
      purpose: "fill"
    });
    if (rev.type === "denied" || rev.type === "error") return { ok: false, error: rev.message };
    const password = rev.type === "revealed" ? rev.fields[0]?.value : undefined;
    if (!password) return { ok: false, error: "这个条目没有密码" };
    const done = await fillTab(page, {
      type: "pw:fill-credentials",
      username: c.username ?? null,
      password,
      anchored: true,
      // 分步登录第二步没有再问用户，只许填等到的那个密码框
      ...(continuing ? { continuing, strict: true } : {})
    });
    if (done.ok) await remember(page.tabId, page.origin, c.item_id, c.username ?? "", password);
    return { ok: done.ok, error: done.error };
  }

  async function pick(s: Session, itemId: string): Promise<MenuReply> {
    // 重新向 agent 要一次候选：只有网址匹配当前页面的条目才能填
    const c = (await candidates(s)).find((x) => x.item_id === itemId);
    if (!c || !usable(c, s.purpose)) return { ok: false, error: "这个条目和当前网站不匹配" };

    if (s.purpose === "totp") {
      const code = await deps.sendToAgent({
        type: "totp",
        target: { item_id: c.item_id, field_id: c.totp_field_id ?? undefined }
      });
      if (code.type === "denied" || code.type === "error") return { ok: false, error: code.message };
      if (code.type !== "totp") return { ok: false, error: "没取到验证码" };
      const { ok, error } = await fillTab(s, { type: "pw:fill-totp", code: code.code, anchored: true });
      return { ok, error };
    }

    if (s.purpose === "username") {
      // 这一步没有密码框，不取密码；等密码框出现再取
      const willContinue = Boolean(c.password_field_id);
      const { ok, error } = await fillTab(s, {
        type: "pw:fill-credentials",
        username: c.username,
        password: null,
        anchored: true,
        continues: willContinue
      });
      if (ok) {
        picked.set(s.tabId, {
          origin: s.origin,
          itemId: c.item_id,
          username: c.username ?? "",
          ...(willContinue ? { continueUntil: deps.now() + CONTINUE_TTL_MS } : {})
        });
      }
      return { ok, error };
    }

    return fillLogin(s, c);
  }

  return {
    pickedOn,
    remember,
    digest: deps.digest,

    /** 当前网站有几个能填的账号（锁定时为 0）。 */
    async count(page: PageRef): Promise<number> {
      return (await candidates(page)).filter((c) => usable(c, "login")).length;
    },

    /** 内容脚本请求打开列表。没有可选的账号时不弹（用户主动点图标除外）。 */
    async open(page: PageRef, purpose: unknown, force: boolean): Promise<{ ok: boolean; token?: string }> {
      if (!PURPOSES.includes(purpose as FieldPurpose)) return { ok: false };
      const s: Session = {
        ...page,
        token: deps.newToken(),
        purpose: purpose as FieldPurpose,
        expiresAt: deps.now() + SESSION_TTL_MS
      };
      if (!force) {
        const v = await view(s);
        if (v.state === "offline") return { ok: false };
        if (v.state === "list" && v.items.length === 0 && !canGenerate(s.purpose)) return { ok: false };
      }
      sessions.set(page.tabId, s);
      return { ok: true, token: s.token };
    },

    close(tabId: number) {
      sessions.delete(tabId);
    },

    forgetTab(tabId: number) {
      sessions.delete(tabId);
      picked.delete(tabId);
    },

    async load(tabId: number | undefined, token: unknown): Promise<MenuReply & { view?: MenuView }> {
      const s = sessionOf(tabId, token);
      return s ? { ok: true, view: await view(s) } : { ok: false, error: EXPIRED };
    },

    async pick(tabId: number | undefined, token: unknown, itemId: unknown): Promise<MenuReply> {
      const s = sessionOf(tabId, token);
      if (!s) return { ok: false, error: EXPIRED };
      return pick(s, String(itemId));
    },

    /** 生成强密码并填进新密码框。返回值里的密码只给后台暂存，不回给列表页。 */
    async generate(
      tabId: number | undefined,
      token: unknown
    ): Promise<{ reply: MenuReply; saved?: PageRef & { username: string; password: string } }> {
      const s = sessionOf(tabId, token);
      if (!s) return { reply: { ok: false, error: EXPIRED } };
      if (!canGenerate(s.purpose)) return { reply: { ok: false, error: "这里不能填新密码" } };
      const res = await deps.sendToAgent({
        type: "generate_password",
        length: 20,
        lowercase: true,
        uppercase: true,
        digits: true,
        symbols: true
      });
      if (res.type !== "password") {
        return { reply: { ok: false, error: "message" in res ? res.message : "没能生成密码" } };
      }
      const { ok, error, reply } = await fillTab(s, {
        type: "pw:fill-new-password",
        password: res.value,
        anchored: true
      });
      if (!ok) return { reply: { ok, error } };
      const username = typeof reply?.username === "string" ? reply.username.slice(0, 200) : "";
      return {
        reply: { ok: true },
        saved: { tabId: s.tabId, origin: s.origin, url: s.url, username, password: res.value }
      };
    },

    /** 这个标签页是不是在等密码框出现（分步登录）。 */
    continues(page: Pick<PageRef, "tabId" | "origin">): boolean {
      return (pickedOn(page)?.continueUntil ?? 0) > deps.now();
    },

    /** 分步登录第二步：接着填第一步选的那个账号，只用一次。 */
    async continueFill(page: PageRef): Promise<MenuReply> {
      const p = pickedOn(page);
      if (!p || (p.continueUntil ?? 0) <= deps.now()) return { ok: false };
      p.continueUntil = undefined;
      const c = (await candidates(page)).find((x) => x.item_id === p.itemId);
      return c ? fillLogin(page, c, true) : { ok: false };
    }
  };
}

export type InlineMenu = ReturnType<typeof createInlineMenu>;
