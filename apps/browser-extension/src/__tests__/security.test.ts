import { describe, expect, it, vi } from "vitest";
import type { Request, Response } from "@1e9pw/ui-shared";
import { CAPTURE_TTL_MS, createRouter, type SenderLike } from "../router";
import { isLoopbackHost, originAllowsFill } from "../formLogic";
import { CLEAR_AFTER_MS, createClipboardWriter } from "../clipboardWriter";

const EXT_ID = "pdmljikbkcbfnojgfmoadbkeegnnpgjp";
const EXT_ORIGIN = `chrome-extension://${EXT_ID}/`;

function setup(failSave = false) {
  let now = 1_000_000;
  const sent: Request[] = [];
  const router = createRouter({
    extensionId: EXT_ID,
    extensionOrigin: EXT_ORIGIN,
    isMockBuild: false,
    now: () => now,
    async sendToAgent(req: Request): Promise<Response> {
      sent.push(req);
      if (req.type === "save_login") {
        if (failSave) throw new Error("disconnected");
        return { type: "item_saved", item_id: "i", group_id: "g", version: 1 };
      }
      if (req.type === "check_login") return { type: "login_check", status: "new" };
      return { type: "ok" };
    },
    async copySecret() {
      return 30;
    },
    async wakeDesktop() {
      return { ok: false, manualHint: "手动打开" };
    },
    async sendToTab() {
      return { filled: true, filledFields: 2 };
    },
    setBadge() {},
    neverSave: { load: async () => [], store: async () => {} }
  });
  return {
    router,
    sent,
    advance(ms: number) {
      now += ms;
    }
  };
}

const bankSave: SenderLike = { id: EXT_ID, url: `${EXT_ORIGIN}save.html`, frameId: 5, tab: { id: 7 } };
const popup: SenderLike = { id: EXT_ID, url: `${EXT_ORIGIN}popup.html` };
const bankTab: SenderLike = { id: EXT_ID, url: "https://bank.example/login", frameId: 0, tab: { id: 7 } };
const evilTab: SenderLike = { id: EXT_ID, url: "https://evil.example/", frameId: 0, tab: { id: 9 } };

describe("Service Worker 消息来源校验", () => {
  it("内容脚本不能转发任何 pw-proto 请求（网页渲染进程被攻破也拿不到密码库）", async () => {
    const { router, sent } = setup();
    for (const request of [
      { type: "list", trashed: false },
      { type: "reveal", item_id: "x", field_ids: [], purpose: "fill" },
      { type: "export", path: "C:/x.1e9pw" }
    ] as Request[]) {
      const res = (await router.handle({ type: "pw:agent-request", request }, evilTab)) as { ok: boolean };
      expect(res.ok).toBe(false);
    }
    expect(sent).toHaveLength(0);
    // 扩展自己的弹窗可以
    const ok = (await router.handle({ type: "pw:agent-request", request: { type: "status" } }, popup)) as {
      ok: boolean;
    };
    expect(ok.ok).toBe(true);
    expect(sent).toHaveLength(1);
  });

  it("别的扩展、子框架、非 http(s) 页面的消息一律拦截", async () => {
    const { router, sent } = setup();
    const others: SenderLike[] = [
      { id: "someotherextensionid", url: "chrome-extension://someotherextensionid/x.html" },
      { ...bankTab, frameId: 3 },
      { id: EXT_ID, url: "data:text/html,hi", frameId: 0, tab: { id: 1 } },
      { id: EXT_ID, url: "file:///C:/evil.html", frameId: 0, tab: { id: 1 } }
    ];
    for (const sender of others) {
      await router.handle({ type: "pw:login-submitted", username: "u", password: "p" }, sender);
      const r = (await router.handle({ type: "pw:agent-request", request: { type: "status" } }, sender)) as {
        ok: boolean;
      };
      expect(r.ok).toBe(false);
    }
    expect(sent).toHaveLength(0);
    expect(router.pendingCount()).toBe(0);
  });

  it("内容脚本只能领到自己标签页同一来源那次登录的会话编号，看不到内容，也不能替用户点保存", async () => {
    const { router, sent } = setup();
    await router.handle(
      { type: "pw:login-submitted", url: "https://other.example", username: "alice", password: "FakePw-1" },
      bankTab
    );
    const own = (await router.handle({ type: "pw:get-pending-login" }, bankTab)) as { save: string };
    expect(own).toEqual({ ok: true, save: expect.any(String), continues: false });

    // evil 页面冒充：指定 bank 的标签页、或同一标签页跳到 evil 后再查
    const spoof = (await router.handle({ type: "pw:get-pending-login", tabId: 7 }, evilTab)) as {
      save: unknown;
    };
    expect(spoof.save).toBeNull();
    const navigated: SenderLike = { ...bankTab, url: "https://evil.example/after" };
    const leaked = (await router.handle({ type: "pw:get-pending-login" }, navigated)) as { save: unknown };
    expect(leaked.save).toBeNull();
    // 内容脚本、别的标签页的框架、没有编号的框架都存不了
    for (const [msg, from] of [
      [{ type: "pw:confirm-save-login", tabId: 7 }, navigated],
      [{ type: "pw:confirm-save-login" }, bankTab],
      [{ type: "pw:save-confirm", token: own.save }, bankTab],
      [{ type: "pw:save-confirm", token: own.save }, { ...bankSave, tab: { id: 9 } }],
      [{ type: "pw:save-confirm", token: "guess" }, bankSave],
      [{ type: "pw:save-confirm" }, bankSave],
      [{ type: "pw:menu-load", token: own.save }, bankSave],
      [{ type: "pw:agent-request", request: { type: "list" } }, bankSave]
    ] as [Record<string, unknown>, SenderLike][]) {
      expect(((await router.handle(msg, from)) as { ok: boolean }).ok, JSON.stringify(msg)).toBe(false);
    }
    expect(sent.some((r) => r.type === "save_login" || r.type === "list")).toBe(false);

    // 用户在保存提示里点保存：网址和账号用捕获时的，网址取 sender.url，不用消息里自带的
    const saved = (await router.handle({ type: "pw:save-confirm", token: own.save }, bankSave)) as { ok: boolean };
    expect(saved.ok).toBe(true);
    expect(sent.find((r) => r.type === "save_login")).toMatchObject({
      url: "https://bank.example/login",
      username: "alice",
      password: "FakePw-1"
    });
    expect(router.pendingCount()).toBe(0);
  });

  it("原生连接中断时确认保存会收到失败回复，待保存登录仍保留", async () => {
    const { router } = setup(true);
    await router.handle({ type: "pw:login-submitted", username: "user", password: "FakePw" }, bankTab);
    await expect(router.handle({ type: "pw:confirm-save-login", tabId: 7 }, popup)).resolves.toMatchObject({
      ok: false, error: expect.any(String)
    });
    expect(router.pendingCount()).toBe(1);
  });

  it("同一标签页保存 A 期间提交 B，A 的成功回复不会清掉 B", async () => {
    const { router } = setup();
    const submit = (username: string) =>
      router.handle({ type: "pw:login-submitted", username, password: "FakePw" }, bankTab);
    await submit("A");
    const saving = router.handle({ type: "pw:confirm-save-login", tabId: 7 }, popup);
    await submit("B");
    await expect(saving).resolves.toMatchObject({ ok: true });
    await expect(router.handle({ type: "pw:get-pending-login", tabId: 7 }, popup)).resolves.toMatchObject({
      pending: { username: "B" }
    });
  });

  it("捕获的凭据 120 秒后过期", async () => {
    const { router, advance } = setup();
    await router.handle({ type: "pw:login-submitted", username: "u", password: "FakePw-2" }, bankTab);
    advance(CAPTURE_TTL_MS + 1);
    const res = (await router.handle({ type: "pw:get-pending-login", tabId: 7 }, popup)) as { pending: unknown };
    expect(res.pending).toBeNull();
    expect(router.pendingCount()).toBe(0);
  });

  it("测试专用的重置消息在正式构建里无效", async () => {
    const { router } = setup();
    const res = (await router.handle({ type: "pw:test-reset-mock", locked: true }, popup)) as { ok: boolean };
    expect(res.ok).toBe(false);
  });
});

describe("填充前的网址核对", () => {
  it("只在来源完全一致的 http(s) 文档里填充", () => {
    const loc = (href: string) => {
      const u = new URL(href);
      return { protocol: u.protocol, origin: u.origin };
    };
    expect(originAllowsFill(loc("https://github.com/login"), "https://github.com")).toBe(true);
    expect(originAllowsFill(loc("https://github.com.evil.com/"), "https://github.com")).toBe(false);
    expect(originAllowsFill(loc("https://evil.com/github.com"), "https://github.com")).toBe(false);
    expect(originAllowsFill(loc("http://github.com/"), "https://github.com")).toBe(false);
    expect(originAllowsFill(loc("https://xn--gthub-n4a.com/"), "https://github.com")).toBe(false);
    expect(originAllowsFill({ protocol: "data:", origin: "null" }, "null")).toBe(false);
    expect(originAllowsFill({ protocol: "file:", origin: "null" }, "null")).toBe(false);
    expect(originAllowsFill(loc("https://github.com/"), undefined)).toBe(false);
  });

  it("认得出本机回环地址", () => {
    expect(isLoopbackHost("127.0.0.1")).toBe(true);
    expect(isLoopbackHost("[::1]")).toBe(true);
    expect(isLoopbackHost("127.0.0.1.evil.com")).toBe(false);
  });
});

describe("弹窗复制交给离屏文档后 30 秒清除", () => {
  it("到时清除；期间又复制了新内容则以新的为准", () => {
    vi.useFakeTimers();
    try {
      const writes: string[] = [];
      const w = createClipboardWriter({
        write: (t) => {
          writes.push(t);
          return true;
        },
        setTimeout: (fn, ms) => setTimeout(fn, ms)
      });
      w.copy("123456");
      vi.advanceTimersByTime(CLEAR_AFTER_MS - 1);
      expect(writes).toEqual(["123456"]);
      vi.advanceTimersByTime(1);
      expect(writes).toEqual(["123456", ""]);

      w.copy("first");
      vi.advanceTimersByTime(10_000);
      w.copy("second");
      vi.advanceTimersByTime(CLEAR_AFTER_MS - 10_000);
      // 第一份的定时器到了，但已经被第二份取代，不清
      expect(writes.slice(2)).toEqual(["first", "second"]);
      vi.advanceTimersByTime(10_000);
      expect(writes.slice(2)).toEqual(["first", "second", ""]);
    } finally {
      vi.useRealTimers();
    }
  });
});
