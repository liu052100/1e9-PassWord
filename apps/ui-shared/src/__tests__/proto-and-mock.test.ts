import { describe, expect, it } from "vitest";
import {
  createDeterministicRng,
  createManualClock,
  createMockAgent,
  formatTotpCode,
  isSecretFieldKind,
  matchUrlKind,
  registrableDomain,
  totpRingOffset,
  translateErrorMessage
} from "../index";

describe("pw-proto 辅助工具与网址匹配", () => {
  it("将 request_timeout 与 insufficient_storage 等服务端错误码翻译为中文提示", () => {
    expect(translateErrorMessage("request_timeout", "")).toContain("请求处理超时（408）");
    expect(translateErrorMessage("insufficient_storage", "")).toContain("附件存储空间已达上限（507）");
    expect(translateErrorMessage("server_error", "insufficient_storage: quota exceeded")).toContain(
      "附件存储空间已达上限（507）"
    );
  });
  it("区分机密字段类型（含未知类型按机密处理）", () => {
    expect(isSecretFieldKind("password")).toBe(true);
    expect(isSecretFieldKind("totp")).toBe(true);
    expect(isSecretFieldKind("ssh_private_key")).toBe(true);
    expect(isSecretFieldKind("credit_card_future")).toBe(true);
    expect(isSecretFieldKind("text")).toBe(false);
    expect(isSecretFieldKind("url")).toBe(false);
    expect(isSecretFieldKind("email")).toBe(false);
    expect(isSecretFieldKind("multiline")).toBe(false);
    expect(isSecretFieldKind("date")).toBe(false);
  });

  it("格式化 TOTP 与计算圆环进度", () => {
    expect(formatTotpCode("482915")).toBe("482 915");
    expect(formatTotpCode("12345678")).toBe("1234 5678");
    expect(totpRingOffset(30, 30)).toBeCloseTo(0, 2);
    expect(totpRingOffset(15, 30)).toBeCloseTo(94.25 / 2, 2);
    expect(totpRingOffset(0, 30)).toBeCloseTo(94.25, 2);
  });

  it("计算注册域名（eTLD+1）与匹配等级", () => {
    expect(registrableDomain("login.github.com")).toBe("github.com");
    expect(registrableDomain("a.b.example.co.uk")).toBe("example.co.uk");
    expect(registrableDomain("sub.corp.com.cn")).toBe("corp.com.cn");
    expect(matchUrlKind("https://github.com/login", "https://github.com/settings")).toBe("exact_host");
    expect(matchUrlKind("https://gist.github.com/", "https://github.com")).toBe("registrable_domain");
    expect(matchUrlKind("https://evil-github.com/", "https://github.com")).toBeNull();
  });
});

describe("可注入时钟与随机源的 MockAgent 完整协议测试", () => {
  it("同一种子与时钟产出完全确定性的初始化、密码生成与 TOTP", async () => {
    const clockA = createManualClock("2026-12-14T09:12:00Z");
    const clockB = createManualClock("2026-12-14T09:12:00Z");
    const agentA = createMockAgent({
      initialized: false,
      locked: true,
      clock: clockA,
      rng: createDeterministicRng(42)
    });
    const agentB = createMockAgent({
      initialized: false,
      locked: true,
      clock: clockB,
      rng: createDeterministicRng(42)
    });

    const initA = await agentA.request({
      type: "init",
      password: "Fake-Master-Password-2026!"
    });
    const initB = await agentB.request({
      type: "init",
      password: "Fake-Master-Password-2026!"
    });

    expect(initA.type).toBe("initialized");
    expect(initA).toEqual(initB);
    if (initA.type === "initialized") {
      expect(initA.secret_key.startsWith("A1-")).toBe(true);
      expect(initA.secret_key.length).toBe(40);
      expect(initA.mode).toBe("local");
    }

    const genA = await agentA.request({ type: "generate_password", length: 24 });
    const genB = await agentB.request({ type: "generate_password", length: 24 });
    expect(genA).toEqual(genB);
    if (genA.type === "password") {
      expect(genA.value.length).toBe(24);
    }
  });

  it("锁定态拒绝受保护请求，解锁后走通列表、搜索、详情编辑、历史回滚与回收站", async () => {
    const clock = createManualClock("2026-12-14T09:30:00Z");
    const agent = createMockAgent({
      initialized: true,
      locked: true,
      masterPassword: "Demo-Master-2026!",
      clock,
      rng: createDeterministicRng(7)
    });

    const deniedWhileLocked = await agent.request({ type: "list", trashed: false });
    expect(deniedWhileLocked).toEqual({
      type: "error",
      code: "locked",
      message: "密码库已锁定，请先输入主密码解锁"
    });

    const badUnlock = await agent.request({ type: "unlock", password: "wrong-password" });
    expect(badUnlock.type).toBe("error");
    if (badUnlock.type === "error") {
      expect(badUnlock.code).toBe("unlock_failed");
    }

    const okUnlock = await agent.request({ type: "unlock", password: "Demo-Master-2026!" });
    expect(okUnlock.type).toBe("ok");

    // list / search / get_item 绝不包含任何字段明文值
    const listRes = await agent.request({ type: "list", trashed: false });
    expect(listRes.type).toBe("items");
    if (listRes.type !== "items") throw new Error("expected items");
    expect(listRes.items.length).toBeGreaterThanOrEqual(6);
    const listJson = JSON.stringify(listRes);
    expect(listJson).not.toContain("Demo$Vpn_9842!Glass#FakeOnly");
    expect(listJson).not.toContain("Demo!Gh_7731*Crystal#FakePwd");

    const gh = listRes.items.find((i) => i.title.includes("GitHub"));
    expect(gh).toBeDefined();
    if (!gh) throw new Error("missing github item");

    const detailV1 = await agent.request({ type: "get_item", item_id: gh.id });
    expect(detailV1.type).toBe("item");
    if (detailV1.type !== "item") throw new Error("expected item");
    const startVer = detailV1.version;

    // 修改标题与字段 -> 版本 +1
    clock.advanceSecs(60);
    const pwdField = detailV1.fields.find((f) => f.kind === "password")!;
    const upd = await agent.request({
      type: "update_item",
      item_id: gh.id,
      base_version: startVer,
      patch: {
        title: "GitHub 个人主账号（已轮换）",
        fields: [{ op: "set", id: pwdField.id, value: "Rotated_Fake_Gh_2026!" }]
      }
    });
    expect(upd.type).toBe("item_saved");
    if (upd.type !== "item_saved") throw new Error("expected item_saved");
    expect(upd.version).toBe(startVer + 1);

    // 历史版本与回滚
    const hist = await agent.request({ type: "history", item_id: gh.id });
    expect(hist.type).toBe("history");
    if (hist.type !== "history") throw new Error("expected history");
    expect(hist.versions[0].version).toBe(startVer + 1);

    clock.advanceSecs(60);
    const rollback = await agent.request({
      type: "restore_item",
      item_id: gh.id,
      version: startVer
    });
    expect(rollback.type).toBe("item_saved");
    if (rollback.type === "item_saved") {
      expect(rollback.version).toBe(startVer + 2);
    }

    const detailAfter = await agent.request({ type: "get_item", item_id: gh.id });
    if (detailAfter.type === "item") {
      expect(detailAfter.title).toBe("GitHub 个人主账号");
    }

    // 回收站移入与恢复
    await agent.request({ type: "trash_item", item_id: gh.id });
    const trashedList = await agent.request({ type: "list", trashed: true });
    if (trashedList.type === "items") {
      expect(trashedList.items.some((x) => x.id === gh.id)).toBe(true);
    }
    await agent.request({ type: "restore_item", item_id: gh.id });
  });

  it("高敏感条目读取触发确认回调，拒绝时返回 denied 并记入审计日志（不含密钥值）", async () => {
    let allowConfirm = false;
    const agent = createMockAgent({
      initialized: true,
      locked: false,
      onConfirmHighSensitivity: async () => allowConfirm
    });

    const listRes = await agent.request({ type: "list", trashed: false });
    if (listRes.type !== "items") throw new Error("expected items");
    const highItem = listRes.items.find((i) => i.sensitivity === "high")!;
    const pwdField = highItem.fields.find((f) => f.kind === "password")!;

    const denied = await agent.request({
      type: "reveal",
      item_id: highItem.id,
      field_ids: [pwdField.id],
      purpose: "display"
    });
    expect(denied.type).toBe("denied");

    allowConfirm = true;
    const allowed = await agent.request({
      type: "reveal",
      item_id: highItem.id,
      field_ids: [pwdField.id],
      purpose: "copy"
    });
    expect(allowed.type).toBe("revealed");

    const logs = await agent.request({ type: "log", item_id: highItem.id });
    expect(logs.type).toBe("log");
    if (logs.type === "log") {
      expect(logs.entries.some((e) => e.outcome === "denied")).toBe(true);
      expect(logs.entries.some((e) => e.outcome === "confirmed")).toBe(true);
      expect(JSON.stringify(logs)).not.toContain("Demo$Vpn_9842!Glass#FakeOnly");
    }
  });

  it("fill_candidates 按精确主机名优先于同注册域名排序，并支持 save_login", async () => {
    const agent = createMockAgent({ initialized: true, locked: false });
    await agent.request({
      type: "save_login",
      url: "https://gist.github.com/login",
      username: "gist_demo@example.org",
      password: "FakeGistPassword123!",
      title: "GitHub Gist 专用号"
    });

    const cands = await agent.request({
      type: "fill_candidates",
      url: "https://gist.github.com/session"
    });
    expect(cands.type).toBe("fill_candidates");
    if (cands.type === "fill_candidates") {
      expect(cands.candidates.length).toBeGreaterThanOrEqual(2);
      expect(cands.candidates[0].match_kind).toBe("exact_host");
      expect(cands.candidates[0].title).toBe("GitHub Gist 专用号");
      expect(cands.candidates.some((c) => c.match_kind === "registrable_domain")).toBe(true);
    }
  });

  it("接口说明第 66 条：空白的验证码字段不算配置了验证码（has_totp、totp_field_id、默认取码）", async () => {
    const agent = createMockAgent({ initialized: true, locked: false });
    const wikiId = "22222222-2222-4222-8222-000000000066";
    const ghId = "22222222-2222-4222-8222-000000000002";

    const wiki = await agent.request({ type: "get_item", item_id: wikiId });
    expect(wiki.type === "item" && wiki.fields.some((f) => f.kind === "totp")).toBe(true);
    expect(wiki.type === "item" && wiki.has_totp).toBe(false);
    const gh = await agent.request({ type: "get_item", item_id: ghId });
    expect(gh.type === "item" && gh.has_totp).toBe(true);

    const noCode = await agent.request({ type: "totp", target: { item_id: wikiId } });
    expect(noCode.type).toBe("error");

    // 浏览器保存的新登录按登录模板带空验证码字段
    const saved = await agent.request({
      type: "save_login",
      url: "https://blank-totp.demo.test/login",
      username: "fake_user@demo.test",
      password: "FakeOnly_Pass_66!"
    });
    expect(saved.type).toBe("item_saved");
    const cands = await agent.request({ type: "fill_candidates", url: "https://blank-totp.demo.test/login" });
    expect(cands.type).toBe("fill_candidates");
    if (cands.type === "fill_candidates" && saved.type === "item_saved") {
      const c = cands.candidates.find((x) => x.item_id === saved.item_id);
      expect(c).toBeDefined();
      expect(c?.totp_field_id ?? null).toBeNull();
    }
    const list = await agent.request({ type: "list" });
    if (list.type === "items" && saved.type === "item_saved") {
      expect(list.items.find((i) => i.id === saved.item_id)?.has_totp).toBe(false);
    }
  });

  it("接口说明第 60 条：搜索不匹配备注，高敏感与 MCP 的 get_item 隐藏备注，经 reveal(notes) 取值", async () => {
    let confirms = 0;
    const agent = createMockAgent({
      initialized: true,
      locked: false,
      onConfirmHighSensitivity: async () => {
        confirms++;
        return true;
      }
    });
    const vpnId = "22222222-2222-4222-8222-000000000001";
    const ghId = "22222222-2222-4222-8222-000000000002";

    // 备注里独有的词搜不到
    const s1 = await agent.request({ type: "search", query: "维护窗口" });
    expect(s1.type === "items" && s1.items.length).toBe(0);

    // 高敏感条目：桌面渠道详情也不带备注；普通条目桌面渠道带备注，MCP 不带
    const hi = await agent.request({ type: "get_item", item_id: vpnId }, "desktop");
    expect(hi.type === "item" && hi.notes).toBe("");
    const normal = await agent.request({ type: "get_item", item_id: ghId }, "desktop");
    expect(normal.type === "item" && normal.notes).toContain("开源");
    const viaMcp = await agent.request({ type: "get_item", item_id: ghId }, "mcp");
    expect(viaMcp.type === "item" && viaMcp.notes).toBe("");

    // 读高敏感历史版本（v1 也是高敏感）也要确认；notes 伪字段返回备注
    const rv = await agent.request({
      type: "reveal",
      item_id: vpnId,
      field_ids: ["notes"],
      version: 1,
      purpose: "display"
    });
    expect(confirms).toBe(1);
    expect(rv.type).toBe("revealed");
    if (rv.type === "revealed") {
      expect(rv.fields).toHaveLength(1);
      expect(rv.fields[0]!.field_id).toBe("notes");
      expect(rv.fields[0]!.value).toContain("初始建档");
    }

    // 高敏感条目的修改和回滚都要确认
    const cur = await agent.request({ type: "get_item", item_id: vpnId });
    if (cur.type !== "item") throw new Error("expected item");
    await agent.request({
      type: "update_item",
      item_id: vpnId,
      base_version: cur.version,
      patch: { title: "公司 VPN（改名）", fields: [] }
    });
    expect(confirms).toBe(2);
    await agent.request({ type: "restore_item", item_id: vpnId, version: 1 });
    expect(confirms).toBe(3);
    // 高敏感 TOTP 不能免确认（这里条目没有 TOTP，换成对普通条目不弹框）
    await agent.request({ type: "totp", target: { item_id: ghId } });
    expect(confirms).toBe(3);
  });
});

import {
  confirmMethodLabel,
  defaultBackupDirLabel,
  defaultEndpointLabel,
  detectDesktopOs
} from "../utils";

describe("按平台显示的文案（Linux 不出现 Windows 专属说法）", () => {
  const LINUX_UA = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/605.1.15 (KHTML, like Gecko)";
  const WIN_UA = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Edg/131.0";

  it("从 WebView UA 识别系统", () => {
    expect(detectDesktopOs(LINUX_UA)).toBe("linux");
    expect(detectDesktopOs(WIN_UA)).toBe("windows");
  });

  it("Linux 用 polkit、套接字和 ~/Documents 备份目录", () => {
    const texts = [confirmMethodLabel("linux"), defaultEndpointLabel("linux"), defaultBackupDirLabel("linux")];
    expect(texts).toEqual(["polkit 系统认证", "$XDG_RUNTIME_DIR/1e9pw/agent.sock", "~/Documents/1e9-PassWord-backups"]);
    for (const t of texts) expect(t).not.toMatch(/Windows|USERPROFILE|\\\\\.\\pipe/);
  });

  it("Windows 用 Windows Hello、命名管道和 %USERPROFILE% 备份目录", () => {
    expect(confirmMethodLabel("windows")).toBe("Windows Hello");
    expect(defaultEndpointLabel("windows")).toBe("\\\\.\\pipe\\1e9pw-agent");
    expect(defaultBackupDirLabel("windows")).toContain("%USERPROFILE%");
  });
});

describe("接口说明第 68 条：mcp_http_config 与 StatusInfo.mcp_http", () => {
  it("桌面渠道可查询、开关、改端口、轮换 Token；端口 7866 模拟被占用；锁定时不返回 Token", async () => {
    const agent = createMockAgent({
      initialized: true,
      locked: false,
      masterPassword: "Demo-Master-2026!",
      clock: createManualClock("2026-12-15T08:00:00Z"),
      rng: createDeterministicRng(68)
    });

    // 非 desktop 渠道拒绝
    const denied = await agent.request({ type: "mcp_http_config" }, "mcp");
    expect(denied.type).toBe("denied");
    if (denied.type === "denied") expect(denied.reason).toBe("channel_not_allowed");

    // 默认关闭、端口 7865、已解锁带 Token
    const initial = await agent.request({ type: "mcp_http_config" }, "desktop");
    expect(initial.type).toBe("mcp_http_settings");
    if (initial.type !== "mcp_http_settings") throw new Error("expected mcp_http_settings");
    expect(initial.enabled).toBe(false);
    expect(initial.port).toBe(7865);
    expect(initial.running).toBe(false);
    expect(initial.allow_run).toBe(false);
    expect(initial.url).toBe("http://127.0.0.1:7865/mcp");
    expect(initial.token).toBeTruthy();
    expect(initial.error ?? null).toBeNull();
    const firstToken = initial.token!;

    // 开启 HTTP 服务：running = true 且 status.mcp_http 同步（allow_run 仍默认 false）
    const enabled = await agent.request({ type: "mcp_http_config", enabled: true }, "desktop");
    expect(enabled.type === "mcp_http_settings" && enabled.running).toBe(true);
    expect(enabled.type === "mcp_http_settings" && enabled.allow_run).toBe(false);
    const st1 = await agent.request({ type: "status" }, "desktop");
    expect(st1.type === "status" && st1.mcp_http).toEqual({
      enabled: true,
      running: true,
      port: 7865,
      allow_run: false
    });

    // 开启并关闭 HTTP 方式 allow_run，写审计日志且同步到 status.mcp_http
    const allowOn = await agent.request({ type: "mcp_http_config", allow_run: true }, "desktop");
    expect(allowOn.type === "mcp_http_settings" && allowOn.allow_run).toBe(true);
    const stAllow = await agent.request({ type: "status" }, "desktop");
    expect(stAllow.type === "status" && stAllow.mcp_http?.allow_run).toBe(true);
    const allowOff = await agent.request({ type: "mcp_http_config", allow_run: false }, "desktop");
    expect(allowOff.type === "mcp_http_settings" && allowOff.allow_run).toBe(false);

    // 关闭 MCP 总开关时 HTTP 随之停止；重开后自动恢复
    await agent.request({ type: "channel_config", mcp: false }, "desktop");
    const stPaused = await agent.request({ type: "status" }, "desktop");
    expect(stPaused.type === "status" && stPaused.mcp_http).toEqual({
      enabled: true,
      running: false,
      port: 7865,
      allow_run: false
    });
    await agent.request({ type: "channel_config", mcp: true }, "desktop");
    const stResumed = await agent.request({ type: "status" }, "desktop");
    expect(stResumed.type === "status" && stResumed.mcp_http).toEqual({
      enabled: true,
      running: true,
      port: 7865,
      allow_run: false
    });

    // 端口范围校验（1024–65535）
    const badLow = await agent.request({ type: "mcp_http_config", port: 80 }, "desktop");
    expect(badLow.type === "error" && badLow.code === "invalid_request").toBe(true);
    const badHigh = await agent.request({ type: "mcp_http_config", port: 70000 }, "desktop");
    expect(badHigh.type === "error" && badHigh.code === "invalid_request").toBe(true);

    // 端口 7866 模拟被占用
    const busy = await agent.request({ type: "mcp_http_config", port: 7866 }, "desktop");
    expect(busy.type).toBe("mcp_http_settings");
    if (busy.type === "mcp_http_settings") {
      expect(busy.port).toBe(7866);
      expect(busy.running).toBe(false);
      expect(busy.url).toBe("http://127.0.0.1:7866/mcp");
      expect(busy.error).toContain("7866");
    }

    // 换回 7865 并轮换 Token；日志不得出现任何 Token
    const rotated = await agent.request({ type: "mcp_http_config", port: 7865, rotate_token: true }, "desktop");
    expect(rotated.type).toBe("mcp_http_settings");
    if (rotated.type !== "mcp_http_settings") throw new Error("expected mcp_http_settings");
    expect(rotated.running).toBe(true);
    expect(rotated.error ?? null).toBeNull();
    expect(rotated.token).toBeTruthy();
    expect(rotated.token).not.toBe(firstToken);
    const secondToken = rotated.token!;

    const logRes = await agent.request({ type: "log", limit: 20 }, "desktop");
    const logJson = JSON.stringify(logRes);
    expect(logJson).not.toContain(firstToken);
    expect(logJson).not.toContain(secondToken);

    // 锁定时 mcp_http_config 仍可调用，但 token 为空
    await agent.request({ type: "lock" }, "desktop");
    const whileLocked = await agent.request({ type: "mcp_http_config" }, "desktop");
    expect(whileLocked.type).toBe("mcp_http_settings");
    if (whileLocked.type === "mcp_http_settings") {
      expect(whileLocked.token ?? null).toBeNull();
      expect(whileLocked.enabled).toBe(true);
      expect(whileLocked.port).toBe(7865);
    }
  });
});

describe("密码体检（假 agent）", () => {
  it("只给桌面渠道，不带密码；高敏感条目确认后才查", async () => {
    let answer = false;
    const agent = createMockAgent({ channel: "desktop", onConfirmHighSensitivity: async () => answer });
    expect((await agent.request({ type: "password_checkup" }, "browser")).type).toBe("denied");

    const first = await agent.request({ type: "password_checkup" }, "desktop");
    if (first.type !== "password_checkup") throw new Error(first.type);
    expect(first.high_skipped).toBeGreaterThan(0);
    expect(first.weak.map((w) => w.title)).toEqual(["团队 Wiki（未配置验证码）"]);
    expect(first.reused.map((g) => g.entries.length)).toEqual([2]);
    expect(JSON.stringify(first)).not.toMatch(/wiki2024|FakeConn/);

    expect((await agent.request({ type: "password_checkup", include_high: true }, "desktop")).type).toBe("denied");
    answer = true;
    const full = await agent.request({ type: "password_checkup", include_high: true }, "desktop");
    if (full.type !== "password_checkup") throw new Error(full.type);
    expect(full.high_skipped).toBe(0);
    expect(full.checked).toBeGreaterThan(first.checked);
  });
});
