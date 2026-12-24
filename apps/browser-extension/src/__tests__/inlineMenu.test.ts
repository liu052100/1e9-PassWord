import { describe, expect, it } from "vitest";
import type { FillCandidate, LoginCheck, Request, Response } from "@1e9pw/ui-shared";
import { createRouter, type SaveView, type SenderLike } from "../router";

const EXT_ID = "pdmljikbkcbfnojgfmoadbkeegnnpgjp";
const EXT = `chrome-extension://${EXT_ID}/`;
const page = (url: string, tab = 7): SenderLike => ({ id: EXT_ID, url, frameId: 0, tab: { id: tab } });
const menu = (tab = 7): SenderLike => ({ id: EXT_ID, url: `${EXT}menu.html`, frameId: 4, tab: { id: tab } });
const saveFrame = (tab = 7): SenderLike => ({ id: EXT_ID, url: `${EXT}save.html`, frameId: 5, tab: { id: tab } });
const popup: SenderLike = { id: EXT_ID, url: `${EXT}popup.html` };
const SITE = page("https://a.demo.test/login?next=%2F&token=fake#x");

function cand(id: string, over: Partial<FillCandidate> = {}): FillCandidate {
  return {
    item_id: id,
    group_id: "g",
    title: `条目 ${id}`,
    username: `user-${id}`,
    password_field_id: "p",
    match_kind: "exact_host",
    same_port: true,
    site: "a.demo.test",
    http_ok: false,
    sensitivity: "normal",
    ...over
  };
}

const GROUPS = [
  { id: "g1", name: "工作", is_default: false },
  { id: "g2", name: "个人", is_default: true },
  { id: "g3", name: "运维", shared_from: { link_id: "l", owner_name: "小林", role: "edit", rotating: false } },
  { id: "g4", name: "只读组", shared_from: { link_id: "l", owner_name: "小林", role: "read", rotating: false } },
  { id: "g5", name: "换钥匙的组", shared_from: { link_id: "l", owner_name: "小林", role: "edit", rotating: true } }
];

function setup(over: { candidates?: FillCandidate[]; check?: LoginCheck } = {}) {
  const state = {
    never: [] as string[],
    badges: {} as Record<number, string>,
    oldAgent: false,
    now: 1_000_000,
    locked: false,
    offline: false,
    denied: false,
    candidates: over.candidates ?? [cand("1"), cand("2", { sensitivity: "high", same_port: false, site: "a.demo.test:8443" })],
    check: over.check ?? ({ status: "new" } as LoginCheck),
    tabReply: { filled: true, filledFields: 2 } as unknown
  };
  const sent: Request[] = [];
  const toTab: Record<string, unknown>[] = [];
  let wakes = 0;
  const router = createRouter({
    extensionId: EXT_ID,
    extensionOrigin: EXT,
    isMockBuild: false,
    now: () => state.now,
    async sendToAgent(req): Promise<Response> {
      sent.push(req);
      if (state.offline) throw new Error("offline");
      const locked: Response = { type: "error", code: "locked", message: "请先解锁" };
      switch (req.type) {
        case "status":
          return { type: "status", initialized: true, locked: state.locked } as Response;
        case "fill_candidates":
          return state.locked ? locked : { type: "fill_candidates", candidates: state.candidates };
        case "reveal":
          return state.denied
            ? { type: "denied", reason: "user_rejected", message: "你拒绝了这次读取" }
            : { type: "revealed", item_id: req.item_id, fields: [{ field_id: "p", label: "密码", kind: "password", value: `pw-${req.item_id}` }] } as Response;
        case "totp":
          return { type: "totp", code: "123456", remaining_secs: 20, period: 30 } as Response;
        case "generate_password":
          return { type: "password", value: "generated-fake" };
        case "list_groups":
          return { type: "groups", groups: GROUPS } as Response;
        case "check_login":
          if (state.oldAgent) return { type: "error", code: "invalid_request", message: "不认识的请求" } as Response;
          return state.locked ? locked : { type: "login_check", ...state.check };
        case "save_login":
          return { type: "item_saved", item_id: "new", group_id: "g", version: 1 };
        default:
          return { type: "ok" };
      }
    },
    copySecret: async () => 30,
    async wakeDesktop() {
      wakes++;
      return { ok: true };
    },
    async sendToTab(tabId, message) {
      toTab.push({ tabId, ...message });
      return state.tabReply;
    },
    setBadge(tabId, text) {
      state.badges[tabId] = text;
    },
    neverSave: {
      load: async () => state.never,
      async store(sites) {
        state.never = sites;
      }
    }
  });
  const say = <T = Record<string, unknown>>(msg: Record<string, unknown>, from: SenderLike) =>
    router.handle(msg, from) as Promise<T>;
  const open = async (purpose = "login", force = false, from = SITE) =>
    (await say<{ ok: boolean; token?: string }>({ type: "pw:menu-open", purpose, force }, from)).token;
  /** 网页里要不要弹保存提示；要的话返回提示页能看到的内容。 */
  const prompt = async (from = SITE) => {
    const { save } = await say<{ save: string | null }>({ type: "pw:get-pending-login" }, from);
    if (!save) return null;
    const { view } = await say<{ view: SaveView }>({ type: "pw:save-load", token: save }, saveFrame(from.tab!.id));
    return { token: save, view };
  };
  return { state, sent, toTab, say, open, prompt, router, wakes: () => wakes };
}

describe("登录框旁边的账号列表", () => {
  it("内容脚本只拿到会话编号；账号只给列表页", async () => {
    const { say, open } = setup();
    const opened = await say({ type: "pw:menu-open", purpose: "login" }, SITE);
    expect(Object.keys(opened).sort()).toEqual(["ok", "token"]);
    const token = await open();
    const res = await say<{ view: unknown }>({ type: "pw:menu-load", token }, menu());
    expect(res.view).toEqual({
      state: "list",
      purpose: "login",
      host: "a.demo.test",
      items: [
        { item_id: "1", title: "条目 1", username: "user-1", high: false, site: "" },
        { item_id: "2", title: "条目 2", username: "user-2", high: true, site: "a.demo.test:8443" }
      ]
    });
    // 内容脚本冒充列表页要账号
    expect((await say({ type: "pw:menu-load", token }, SITE)).ok).toBe(false);
  });

  it("没有账号时不弹，点图标才弹；锁定时弹解锁；连不上本机程序时不弹", async () => {
    const { state, open, say } = setup({ candidates: [] });
    expect(await open("login")).toBeUndefined();
    expect(await open("totp")).toBeUndefined();
    expect(await open("new-password")).toBeTruthy();
    const token = await open("login", true);
    expect((await say<{ view: { items: unknown[] } }>({ type: "pw:menu-load", token }, menu())).view.items).toEqual([]);
    state.locked = true;
    const t2 = await open("login");
    expect((await say<{ view: unknown }>({ type: "pw:menu-load", token: t2 }, menu())).view).toEqual({ state: "locked" });
    state.offline = true;
    expect(await open("login")).toBeUndefined();
  });

  it("列表页不能发别的请求，也不能用别的标签页或过期的会话", async () => {
    const { say, open, sent, state } = setup();
    const token = await open();
    sent.length = 0;
    for (const msg of [
      { type: "pw:agent-request", request: { type: "list" } },
      { type: "pw:copy-secret", text: "x" },
      { type: "pw:confirm-save-login", tabId: 7 },
      { type: "pw:login-submitted", username: "u", password: "p" }
    ]) {
      expect((await say(msg, menu())).ok).toBe(false);
    }
    expect((await say({ type: "pw:menu-pick", token, itemId: "1" }, menu(8))).ok).toBe(false);
    expect((await say({ type: "pw:menu-pick", token: "guess", itemId: "1" }, menu())).ok).toBe(false);
    expect((await say({ type: "pw:menu-pick", itemId: "1" }, menu())).ok).toBe(false);
    state.now += 11 * 60_000;
    expect((await say({ type: "pw:menu-pick", token, itemId: "1" }, menu())).ok).toBe(false);
    expect(sent).toEqual([]);
    // 别的扩展页面被嵌进网页时也不可信
    const framedPopup: SenderLike = { ...popup, frameId: 3, tab: { id: 7 } };
    expect((await say({ type: "pw:agent-request", request: { type: "status" } }, framedPopup)).ok).toBe(false);
  });

  it("选了账号才取密码，并且只填给打开列表的那个网站", async () => {
    const { say, open, sent, toTab } = setup();
    const token = await open();
    expect(sent.some((r) => r.type === "reveal")).toBe(false);
    expect(await say({ type: "pw:menu-pick", token, itemId: "2" }, menu())).toMatchObject({ ok: true });
    expect(toTab).toEqual([
      {
        tabId: 7,
        type: "pw:fill-credentials",
        expectedOrigin: "https://a.demo.test",
        username: "user-2",
        password: "pw-2",
        anchored: true
      }
    ]);
    // 不在当前网站候选里的条目不能填
    expect((await say({ type: "pw:menu-pick", token, itemId: "999" }, menu())).ok).toBe(false);
    expect(toTab).toHaveLength(1);
  });

  it("拒绝确认、页面跳走、未加密页面都不填，并说明原因", async () => {
    const { say, open, state, toTab, sent } = setup();
    state.denied = true;
    const token = await open();
    expect(await say({ type: "pw:menu-pick", token, itemId: "2" }, menu())).toMatchObject({ ok: false, error: "你拒绝了这次读取" });
    expect(toTab).toHaveLength(0);
    state.denied = false;
    state.tabReply = { filled: false, reason: "origin_mismatch" };
    expect((await say<{ error: string }>({ type: "pw:menu-pick", token, itemId: "1" }, menu())).error).toContain("跳转");

    const t2 = await open("login", false, page("http://a.demo.test/login"));
    sent.length = 0;
    expect((await say<{ error: string }>({ type: "pw:menu-pick", token: t2, itemId: "1" }, menu())).error).toContain("HTTP");
    expect(sent.some((r) => r.type === "reveal")).toBe(false);
  });

  it("注册和改密码页只给强密码；分不清时两样都给", async () => {
    const { say, open } = setup();
    const items = async (purpose: string) =>
      (await say<{ view: { items: unknown[] } }>({ type: "pw:menu-load", token: await open(purpose) }, menu())).view.items.length;
    expect(await items("new-password")).toBe(0);
    expect(await items("new-or-login")).toBe(2);
    const login = await open("login");
    expect((await say({ type: "pw:menu-generate", token: login }, menu())).ok).toBe(false);
  });

  it("验证码框只列有验证码的条目，填的是验证码", async () => {
    const { say, open, toTab } = setup({ candidates: [cand("1"), cand("2", { totp_field_id: "t" })] });
    const token = await open("totp");
    const { view } = await say<{ view: { items: { item_id: string }[] } }>({ type: "pw:menu-load", token }, menu());
    expect(view.items.map((i) => i.item_id)).toEqual(["2"]);
    await say({ type: "pw:menu-pick", token, itemId: "2" }, menu());
    expect(toTab[0]).toMatchObject({ type: "pw:fill-totp", code: "123456" });
  });

  it("分步登录：第一步不取密码，第二步接着填同一个账号，只用一次", async () => {
    const { say, open, sent, toTab, state } = setup();
    const token = await open("username");
    await say({ type: "pw:menu-pick", token, itemId: "1" }, menu());
    expect(toTab[0]).toMatchObject({ username: "user-1", password: null, continues: true });
    expect(sent.some((r) => r.type === "reveal")).toBe(false);

    expect((await say({ type: "pw:get-pending-login" }, SITE)).continues).toBe(true);
    // 别的网站、别的标签页接不上
    expect((await say({ type: "pw:continue-fill" }, page("https://evil.test/"))).ok).toBe(false);
    expect((await say({ type: "pw:continue-fill" }, page("https://a.demo.test/", 8))).ok).toBe(false);
    expect((await say({ type: "pw:continue-fill" }, SITE)).ok).toBe(true);
    // 没有再问用户，所以只许填等到的那个密码框
    expect(toTab[1]).toMatchObject({ username: "user-1", password: "pw-1", continuing: true, strict: true });
    expect((await say({ type: "pw:continue-fill" }, SITE)).ok).toBe(false);

    const t2 = await open("username");
    await say({ type: "pw:menu-pick", token: t2, itemId: "1" }, menu());
    state.now += 3 * 60_000;
    expect((await say({ type: "pw:continue-fill" }, SITE)).ok).toBe(false);
  });

  it("使用强密码：填进页面，不回给列表页；没提交成功也能在弹窗里保存", async () => {
    const { say, open, state, toTab, sent } = setup();
    state.tabReply = { filled: true, filledFields: 2, username: "fresh" };
    const token = await open("new-password");
    const res = await say({ type: "pw:menu-generate", token }, menu());
    expect(res).toEqual({ ok: true });
    expect(toTab[0]).toMatchObject({ type: "pw:fill-new-password", password: "generated-fake" });
    // 网页里先不弹保存
    expect((await say({ type: "pw:get-pending-login" }, SITE)).save).toBeNull();
    state.now += 5 * 60_000;
    expect((await say({ type: "pw:get-pending-login", tabId: 7 }, popup)).pending).toMatchObject({ username: "fresh" });
    await say({ type: "pw:confirm-save-login", tabId: 7 }, popup);
    expect(sent.find((r) => r.type === "save_login")).toMatchObject({ username: "fresh", password: "generated-fake" });
  });
});

describe("网页里的保存提示", () => {
  const submit = { type: "pw:login-submitted", username: "alice", password: "fake-1" };

  it("新账号：可以改标题、选分组；只读和正在换钥匙的共享分组不列出来", async () => {
    const { say, prompt, sent, router, state } = setup();
    await say(submit, SITE);
    const p = (await prompt())!;
    expect(p.view).toEqual({
      mode: "new",
      site: "a.demo.test",
      username: "alice",
      title: "a.demo.test",
      groups: [
        { id: "g1", name: "工作" },
        { id: "g2", name: "个人" },
        { id: "g3", name: "运维（小林 共享）" }
      ],
      groupId: "g2"
    });
    const res = await say({ type: "pw:save-confirm", token: p.token, title: "  我的账号 ", groupId: "g1" }, saveFrame());
    expect(res).toEqual({ ok: true });
    expect(sent.find((r) => r.type === "save_login")).toMatchObject({ title: "我的账号", group_id: "g1", username: "alice" });
    expect(router.pendingCount()).toBe(0);
    await Promise.resolve();
    // 存完图标上的数字跟着变
    await expect.poll(() => state.badges[7]).toBe("2");
  });

  it("已保存且密码相同：不提示", async () => {
    const { say, prompt, router } = setup({ check: { status: "same", item_id: "1", title: "甲" } });
    await say(submit, SITE);
    expect(await prompt()).toBeNull();
    expect(router.pendingCount()).toBe(0);
  });

  it("密码变了：更新原条目，不新建，也不改标题和分组；内容脚本拿不到条目标题", async () => {
    const { say, sent, prompt } = setup({ check: { status: "changed", item_id: "1", title: "机密标题" } });
    await say({ ...submit, currentPassword: "fake-0" }, SITE);
    const res = await say({ type: "pw:get-pending-login" }, SITE);
    expect(JSON.stringify(res)).not.toContain("机密标题");
    expect(sent.at(-1)).toMatchObject({ type: "check_login", current_password: "fake-0" });
    const p = (await prompt())!;
    expect(p.view).toMatchObject({ mode: "changed", title: "机密标题", username: "alice", groups: [] });
    await say({ type: "pw:save-confirm", token: p.token, title: "别的", groupId: "g1" }, saveFrame());
    const saved = sent.find((r) => r.type === "save_login");
    expect(saved).toMatchObject({ item_id: "1", url: "https://a.demo.test/login" });
    expect(saved).toMatchObject({ title: undefined, group_id: undefined });
  });

  it("改密码时把用户选过的账号告诉后台；之后又选了别的账号也不影响这一次", async () => {
    const { say, open, sent } = setup({ check: { status: "changed", item_id: "2", title: "乙" } });
    await say({ type: "pw:menu-pick", token: await open(), itemId: "2" }, menu());
    await say({ type: "pw:login-submitted", username: "user-2", password: "fake-new" }, SITE);
    await say({ type: "pw:menu-pick", token: await open(), itemId: "1" }, menu());
    await say({ type: "pw:confirm-save-login", tabId: 7 }, popup);
    expect(sent.filter((r) => r.type === "check_login").at(-1)).toMatchObject({ item_id: "2" });
    expect(sent.find((r) => r.type === "save_login")).toMatchObject({ item_id: "2" });
  });

  it("网页提示和弹窗同时点保存：只存一次，两边都收到结果", async () => {
    const { say, prompt, sent, router } = setup();
    await say(submit, SITE);
    const { token } = (await prompt())!;
    const both = await Promise.all([
      say({ type: "pw:save-confirm", token }, saveFrame()),
      say({ type: "pw:confirm-save-login", tabId: 7 }, popup)
    ]);
    expect(both).toEqual([{ ok: true }, { ok: true }]);
    expect(sent.filter((r) => r.type === "save_login")).toHaveLength(1);
    expect(router.pendingCount()).toBe(0);
  });

  it("查不出存没存过（后台太旧）：不当成新账号保存，登录还留着", async () => {
    const { say, prompt, sent, state } = setup();
    state.oldAgent = true;
    await say(submit, SITE);
    const p = (await prompt())!;
    const res = await say<{ ok: boolean; error: string }>({ type: "pw:save-confirm", token: p.token }, saveFrame());
    expect(res.ok).toBe(false);
    expect(res.error).toContain("更新");
    expect(sent.some((r) => r.type === "save_login")).toBe(false);
    state.oldAgent = false;
    expect((await say({ type: "pw:save-confirm", token: p.token }, saveFrame())).ok).toBe(true);
  });

  it("高敏感条目：刚从密码库填进去的不提示，手打的才问", async () => {
    const { say, open, sent, prompt } = setup({ check: { status: "exists", item_id: "2" } });
    const token = await open();
    await say({ type: "pw:menu-pick", token, itemId: "2" }, menu());
    await say({ ...submit, username: "user-2", password: "pw-2" }, SITE);
    sent.length = 0;
    expect(await prompt()).toBeNull();
    expect(sent).toEqual([]);
    await say({ ...submit, username: "user-2", password: "typed" }, SITE);
    expect((await prompt())!.view.mode).toBe("exists");
  });

  it("锁定时点保存：唤起桌面程序，登录还留着，解锁后能存", async () => {
    const { say, state, wakes, sent, prompt } = setup();
    state.locked = true;
    await say(submit, SITE);
    const p = (await prompt())!;
    expect(p.view.mode).toBe("locked");
    state.now += 100_000;
    const confirm = { type: "pw:save-confirm", token: p.token };
    const res = await say<{ ok: boolean; error: string }>(confirm, saveFrame());
    expect(res.ok).toBe(false);
    expect(res.error).toContain("解锁");
    expect(wakes()).toBe(1);
    state.locked = false;
    state.now += 100_000;
    expect((await say(confirm, saveFrame())).ok).toBe(true);
    expect(sent.some((r) => r.type === "save_login")).toBe(true);
  });

  it("分步登录：密码页没有用户名时用第一步写的", async () => {
    const { say, prompt } = setup();
    await say({ type: "pw:username-step", username: "bob" }, SITE);
    await say({ ...submit, username: "" }, SITE);
    expect((await prompt())!.view.username).toBe("bob");
    // 换了网站就不能用
    const other = page("https://b.demo.test/");
    await say({ ...submit, username: "" }, other);
    expect((await prompt(other))!.view.username).toBe("");
  });

  it("此网站不再提示：只对这个网站生效，在弹窗里可以恢复；生成的强密码不受影响", async () => {
    const { say, prompt, state, open } = setup();
    await say(submit, SITE);
    await say({ type: "pw:save-never", token: (await prompt())!.token }, saveFrame());
    expect(state.never).toEqual(["a.demo.test"]);
    await say(submit, SITE);
    expect(await prompt()).toBeNull();
    const port = page("https://a.demo.test:8443/");
    await say(submit, port);
    expect(await prompt(port)).not.toBeNull();

    await say({ type: "pw:menu-generate", token: await open("new-password") }, menu());
    expect((await say({ type: "pw:get-pending-login", tabId: 7 }, popup)).pending).toMatchObject({ mode: "new" });

    const url = "https://a.demo.test/other";
    expect((await say({ type: "pw:site-prefs", url }, popup)).never).toBe(true);
    // 网页自己恢复不了，也查不到
    expect((await say({ type: "pw:allow-save", url }, SITE)).ok).toBe(false);
    await say({ type: "pw:allow-save", url }, popup);
    expect((await say({ type: "pw:site-prefs", url }, popup)).never).toBe(false);
    await say(submit, SITE);
    expect(await prompt()).not.toBeNull();
  });
});

describe("工具栏图标上的账号数", () => {
  it("显示能填的账号数，锁定后清掉；数字不告诉网页", async () => {
    const { say, state } = setup({ candidates: [cand("1"), cand("2"), cand("3", { password_field_id: null })] });
    expect(await say({ type: "pw:page-visible" }, SITE)).toEqual({ ok: true });
    await expect.poll(() => state.badges[7]).toBe("2");
    await say({ type: "pw:agent-request", request: { type: "lock" } }, popup);
    expect(state.badges[7]).toBe("");
  });

  it("连不上本机程序时停一分钟再试", async () => {
    const { say, state, sent } = setup();
    state.offline = true;
    await say({ type: "pw:page-visible" }, SITE);
    await expect.poll(() => state.badges[7]).toBe("");
    sent.length = 0;
    await say({ type: "pw:page-visible" }, SITE);
    expect(sent).toEqual([]);
    state.offline = false;
    state.now += 61_000;
    await say({ type: "pw:page-visible" }, SITE);
    await expect.poll(() => state.badges[7]).toBe("2");
  });
});
