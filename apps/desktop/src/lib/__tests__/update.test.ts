import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AUTO_CHECK_INITIAL_DELAY_MS,
  AUTO_CHECK_INTERVAL_MS,
  AUTO_CHECK_STORAGE_KEY,
  LAST_CHECKED_STORAGE_KEY,
  appendUpdateWarning,
  buildUpdateConfirmOptions,
  createUpdateScheduler,
  formatProgressValueText,
  formatStageAnnouncement,
  formatUpdateProgress,
  isVersionChangedError,
  normalizeInstallError,
  readAutoCheck,
  readLastCheckedAt,
  splitNotesParagraphs,
  writeAutoCheck,
  writeLastCheckedAt,
  type UpdateProgress
} from "../update";
import { UpdateState } from "../updateState.svelte";
import { createMockUpdateDriver, parseMockUpdateScene } from "../mockUpdate";

describe("安装前重新检查版本", () => {
  beforeEach(() => {
    // Vitest 不编译 Svelte runes，单测只验证状态转换，响应式绑定由桌面 E2E 覆盖。
    vi.stubGlobal("$state", (value: unknown) => value);
    vi.stubGlobal("__PW_DESKTOP_MOCK__", false);
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it.each([
    ["version_changed", "已刷新更新说明，请重新确认", "0.2.1"],
    ["latest", "已是最新版本", null],
    ["check_fail", "检查更新失败", null],
    ["throw", "检查更新失败", null]
  ] as const)("版本变化后重查 %s，根据实际结果提示并更新可安装版本", async (scene, message, version) => {
    const driver = createMockUpdateDriver({ scene: "version_changed" });
    const state = new UpdateState({
      ...driver,
      appVersion: async () => "0.1.1",
      updateCheck: async () => {
        if (!driver.checkCount()) return driver.updateCheck();
        if (scene === "throw") throw new Error("调用失败");
        if (scene !== "version_changed") driver.setScene(scene);
        return driver.updateCheck();
      }
    }, null);
    await state.check();
    expect(state.availableVersion).toBe("0.2.0");
    const result = await state.install("0.2.0");
    expect(state.availableVersion).toBe(version);
    expect(result.message).toContain(message);
    if (scene === "throw" || scene === "check_fail") expect(state.checkError).toBeTruthy();
    state.destroy();
  });

  it("检查和安装时分别读取当前同步地址，切换到本地后不再传镜像", async () => {
    const driver = createMockUpdateDriver({ scene: "available", stepDelayMs: 0 });
    const updateCheck = vi.fn(driver.updateCheck);
    const updateInstall = vi.fn(driver.updateInstall);
    let mirror: string | null = "https://vault.example.com";
    const state = new UpdateState({ appVersion: async () => "0.1.1", updateCheck, updateInstall }, null, () => mirror);
    await state.check();
    expect(updateCheck).toHaveBeenCalledWith(mirror);
    mirror = null;
    expect((await state.install("0.2.0")).ok).toBe(true);
    expect(updateInstall).toHaveBeenCalledWith("0.2.0", null, expect.any(Function), expect.any(Function));
    state.destroy();
  });

  it("正在检查时不能安装上一次查到的版本", async () => {
    const driver = createMockUpdateDriver({ scene: "available" });
    const updateInstall = vi.fn(async () => {});
    const state = new UpdateState({ ...driver, appVersion: async () => "0.1.1", updateInstall }, null);
    await state.check();
    const checking = state.check();
    await state.install("0.2.0");
    expect(updateInstall).not.toHaveBeenCalled();
    await checking;
    state.destroy();
  });
});

describe("自动更新偏好与文本辅助", () => {
  it("自动检查默认开启，可写入关闭并重新读取；存储异常时返回保存失败且退回默认", () => {
    const store = new Map<string, string>();
    const storage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      }
    };
    expect(readAutoCheck(storage)).toBe(true);
    expect(readLastCheckedAt(storage)).toBeNull();

    expect(writeAutoCheck(storage, false)).toBe(true);
    expect(store.get(AUTO_CHECK_STORAGE_KEY)).toBe("false");
    expect(readAutoCheck(storage)).toBe(false);

    expect(writeAutoCheck(storage, true)).toBe(true);
    expect(store.get(AUTO_CHECK_STORAGE_KEY)).toBe("true");
    expect(readAutoCheck(storage)).toBe(true);

    expect(writeLastCheckedAt(storage, "2026-12-20T08:00:00Z")).toBe(true);
    expect(store.get(LAST_CHECKED_STORAGE_KEY)).toBe("2026-12-20T08:00:00Z");
    expect(readLastCheckedAt(storage)).toBe("2026-12-20T08:00:00Z");

    const broken = {
      getItem: () => {
        throw new Error("blocked");
      },
      setItem: () => {
        throw new Error("blocked");
      }
    };
    expect(readAutoCheck(broken)).toBe(true);
    expect(readLastCheckedAt(broken)).toBeNull();
    expect(writeAutoCheck(broken, false)).toBe(false);
    expect(writeLastCheckedAt(broken, "2026-12-20T08:00:00Z")).toBe(false);
    expect(writeAutoCheck(null, false)).toBe(false);
  });

  it("更新说明按空行分段落，保留纯文本原文不转 HTML", () => {
    expect(splitNotesParagraphs(null)).toEqual([]);
    expect(splitNotesParagraphs("   \n\n  ")).toEqual([]);
    expect(splitNotesParagraphs("第一段\n换行\n\n<script>alert(1)</script>\r\n\r\n第三段")).toEqual([
      "第一段\n换行",
      "<script>alert(1)</script>",
      "第三段"
    ]);
  });

  it("进度格式化与无障碍阶段文案区分下载、验证签名、安装", () => {
    expect(formatUpdateProgress(null)).toEqual({ label: "准备下载…", percent: null, detail: null });
    expect(
      formatUpdateProgress({ stage: "download", downloaded: 3_500_000, total: 10_000_000 })
    ).toEqual({
      label: "下载中 35%",
      percent: 35,
      detail: "3.34 MB / 9.54 MB"
    });
    expect(
      formatUpdateProgress({ stage: "download", downloaded: 512_000, total: null })
    ).toEqual({
      label: "下载中",
      percent: null,
      detail: "500.0 KB"
    });
    expect(
      formatUpdateProgress({ stage: "verify", downloaded: 10_000_000, total: 10_000_000 })
    ).toEqual({
      label: "验证签名…",
      percent: 100,
      detail: null
    });
    expect(
      formatUpdateProgress({ stage: "install", downloaded: 10_000_000, total: 10_000_000 })
    ).toEqual({
      label: "正在安装…",
      percent: 100,
      detail: null
    });

    expect(formatProgressValueText("download", 42)).toBe("下载中 42%");
    expect(formatProgressValueText("download", null)).toBe("下载中");
    expect(formatProgressValueText("verify", 100)).toBe("验证签名");
    expect(formatProgressValueText("install", 100)).toBe("安装中");
    expect(formatProgressValueText("done", 100)).toBe("安装已启动");

    // 阶段播报不含百分比，避免 aria-live 频繁播报
    expect(formatStageAnnouncement("download")).toBe("正在下载更新安装包");
    expect(formatStageAnnouncement("verify")).toBe("正在验证安装包签名");
    expect(formatStageAnnouncement("install")).toBe("正在安装更新");
    expect(formatStageAnnouncement("done")).toBe("安装程序已启动，正在完成更新");
    expect(formatStageAnnouncement(null)).toBe("");
  });

  it("确认框文案说明下载/验签/安装/代理重启/重新解锁，有未保存内容时额外提醒会丢失", () => {
    const clean = buildUpdateConfirmOptions("0.2.0", false);
    expect(clean.title).toContain("0.2.0");
    expect(clean.message).toContain("下载");
    expect(clean.message).toContain("验证签名");
    expect(clean.message).toContain("安装");
    expect(clean.message).toContain("后台代理");
    expect(clean.message).toContain("重新解锁");
    expect(clean.message).not.toContain("未保存");
    expect(clean.danger).toBe(false);

    const dirty = buildUpdateConfirmOptions("0.2.0", true);
    expect(dirty.message).toContain("未保存");
    expect(dirty.message).toContain("丢失");
    expect(dirty.danger).toBe(true);
  });

  it("验签失败错误统一显示“签名验证失败，已停止安装”且不拼接重复文案；其他错误保留原文", () => {
    expect(normalizeInstallError(new Error("签名验证失败，已停止安装"))).toBe("签名验证失败，已停止安装");
    expect(normalizeInstallError(new Error("安装包签名验证失败：公钥不匹配"))).toBe("签名验证失败，已停止安装");
    expect(normalizeInstallError("minisign signature mismatch")).toBe("签名验证失败，已停止安装");
    expect(normalizeInstallError(new Error("下载超时，请重试"))).toBe("下载超时，请重试");
  });

  it("识别“发现的新版本已变化”错误前缀", () => {
    expect(isVersionChangedError(new Error("发现的新版本已变化：当前最新为 0.2.1"))).toBe(true);
    expect(isVersionChangedError("发现的新版本已变化")).toBe(true);
    expect(isVersionChangedError(new Error("签名验证失败，已停止安装"))).toBe(false);
  });

  it("更新警告收集自动去空白与去重", () => {
    expect(appendUpdateWarning([], "   ")).toEqual([]);
    const list1 = appendUpdateWarning([], "  后台代理重启失败，请手动启动  ");
    expect(list1).toEqual(["后台代理重启失败，请手动启动"]);
    expect(appendUpdateWarning(list1, "后台代理重启失败，请手动启动")).toEqual([
      "后台代理重启失败，请手动启动"
    ]);
    expect(appendUpdateWarning(list1, "浏览器插件需要手动刷新")).toEqual([
      "后台代理重启失败，请手动启动",
      "浏览器插件需要手动刷新"
    ]);
  });
});

describe("自动检查更新计时器", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });

  afterEach(() => {
    vi.useRealTimers();
  });

  it("开启时启动 10 秒后检查一次，之后每 24 小时检查一次", () => {
    const onCheck = vi.fn();
    const scheduler = createUpdateScheduler({ enabled: true, onCheck });

    vi.advanceTimersByTime(AUTO_CHECK_INITIAL_DELAY_MS - 1);
    expect(onCheck).toHaveBeenCalledTimes(0);

    vi.advanceTimersByTime(1);
    expect(onCheck).toHaveBeenCalledTimes(1);

    vi.advanceTimersByTime(AUTO_CHECK_INTERVAL_MS - 1);
    expect(onCheck).toHaveBeenCalledTimes(1);

    vi.advanceTimersByTime(1);
    expect(onCheck).toHaveBeenCalledTimes(2);

    vi.advanceTimersByTime(AUTO_CHECK_INTERVAL_MS * 2);
    expect(onCheck).toHaveBeenCalledTimes(4);

    scheduler.destroy();
    vi.advanceTimersByTime(AUTO_CHECK_INTERVAL_MS * 5);
    expect(onCheck).toHaveBeenCalledTimes(4);
  });

  it("默认关闭时不触发检查；中途关闭后停止后续检查；重新开启后恢复", () => {
    const onCheck = vi.fn();
    const scheduler = createUpdateScheduler({ enabled: false, onCheck });

    vi.advanceTimersByTime(AUTO_CHECK_INTERVAL_MS * 2);
    expect(onCheck).toHaveBeenCalledTimes(0);

    scheduler.setEnabled(true);
    vi.advanceTimersByTime(AUTO_CHECK_INITIAL_DELAY_MS);
    expect(onCheck).toHaveBeenCalledTimes(1);

    scheduler.setEnabled(false);
    vi.advanceTimersByTime(AUTO_CHECK_INTERVAL_MS * 3);
    expect(onCheck).toHaveBeenCalledTimes(1);

    scheduler.destroy();
  });

  it("在首次 10 秒到期前关闭开关，不触发首次检查", () => {
    const onCheck = vi.fn();
    const scheduler = createUpdateScheduler({ enabled: true, onCheck });

    vi.advanceTimersByTime(5_000);
    scheduler.setEnabled(false);
    vi.advanceTimersByTime(AUTO_CHECK_INTERVAL_MS);
    expect(onCheck).toHaveBeenCalledTimes(0);

    scheduler.destroy();
  });

  it("支持自定义加速时间间隔", () => {
    const onCheck = vi.fn();
    const scheduler = createUpdateScheduler({
      enabled: true,
      onCheck,
      initialDelayMs: 50,
      intervalMs: 200
    });

    vi.advanceTimersByTime(50);
    expect(onCheck).toHaveBeenCalledTimes(1);

    vi.advanceTimersByTime(200);
    expect(onCheck).toHaveBeenCalledTimes(2);

    scheduler.destroy();
  });
});

describe("假数据更新驱动 (createMockUpdateDriver)", () => {
  it("URL 参数解析正确，默认已是最新", () => {
    expect(parseMockUpdateScene(null)).toBe("latest");
    expect(parseMockUpdateScene("unknown")).toBe("latest");
    expect(parseMockUpdateScene("available")).toBe("available");
    expect(parseMockUpdateScene("check_fail")).toBe("check_fail");
    expect(parseMockUpdateScene("verify_fail")).toBe("verify_fail");
    expect(parseMockUpdateScene("install_fail")).toBe("verify_fail");
    expect(parseMockUpdateScene("version_changed")).toBe("version_changed");
    expect(parseMockUpdateScene("install_warning")).toBe("install_warning");
    expect(parseMockUpdateScene("warning")).toBe("install_warning");
  });

  it("默认场景返回已是最新", async () => {
    const driver = createMockUpdateDriver({
      scene: "latest",
      now: () => "2026-12-20T09:00:00Z",
      stepDelayMs: 0
    });
    const info = await driver.updateCheck();
    expect(info).toEqual({
      current: "0.1.1",
      latest: "0.1.1",
      available: false,
      notes: null,
      pub_date: "2026-12-15T08:00:00Z",
      checked_at: "2026-12-20T09:00:00Z",
      error: null
    });
    expect(driver.checkCount()).toBe(1);
    await expect(driver.updateInstall("0.2.0")).rejects.toThrow("没有可安装");
  });

  it("有新版 0.2.0 场景校验 expectedVersion 一致，安装时依次推送下载、验签、安装进度", async () => {
    const driver = createMockUpdateDriver({
      scene: "available",
      now: () => "2026-12-20T09:00:00Z",
      stepDelayMs: 0
    });
    const info = await driver.updateCheck();
    expect(info.available).toBe(true);
    expect(info.latest).toBe("0.2.0");
    expect(info.notes).toBeTruthy();
    expect(info.pub_date).toBeTruthy();
    expect(info.error).toBeNull();

    // 传入不一致的版本号时拒绝安装
    await expect(driver.updateInstall("0.1.9")).rejects.toThrow(/^发现的新版本已变化/);

    const events: UpdateProgress[] = [];
    await driver.updateInstall("0.2.0", null, (p) => events.push({ ...p }));
    expect(events.some((e) => e.stage === "download" && e.downloaded > 0)).toBe(true);
    expect(events.some((e) => e.stage === "verify")).toBe(true);
    expect(events.at(-1)?.stage).toBe("install");
  });

  it("version_changed 场景：首次检查为 0.2.0，安装 0.2.0 报版本已变化，重查后切到 0.2.1 可正常安装", async () => {
    const driver = createMockUpdateDriver({
      scene: "version_changed",
      now: () => "2026-12-20T09:00:00Z",
      stepDelayMs: 0
    });
    const first = await driver.updateCheck();
    expect(first.latest).toBe("0.2.0");

    await expect(driver.updateInstall("0.2.0")).rejects.toThrow(/^发现的新版本已变化/);

    const second = await driver.updateCheck();
    expect(second.latest).toBe("0.2.1");
    expect(second.notes).toContain("0.2.1");

    const stages: string[] = [];
    await driver.updateInstall("0.2.1", null, (p) => stages.push(p.stage));
    expect(stages.at(-1)).toBe("install");
  });

  it("检查失败场景返回 available=false 和中文断网原因", async () => {
    const driver = createMockUpdateDriver({
      scene: "check_fail",
      now: () => "2026-12-20T09:00:00Z",
      stepDelayMs: 0
    });
    const info = await driver.updateCheck();
    expect(info.available).toBe(false);
    expect(info.latest).toBeNull();
    expect(info.error).toContain("网络");
  });

  it("安装失败（验签失败）场景下载后在验签阶段失败，提示签名验证失败", async () => {
    const driver = createMockUpdateDriver({
      scene: "verify_fail",
      now: () => "2026-12-20T09:00:00Z",
      stepDelayMs: 0
    });
    const info = await driver.updateCheck();
    expect(info.available).toBe(true);
    expect(info.latest).toBe("0.2.0");

    const stages: string[] = [];
    await expect(driver.updateInstall("0.2.0", null, (p) => stages.push(p.stage))).rejects.toThrow(
      "签名验证失败，已停止安装"
    );
    expect(stages).toContain("download");
    expect(stages).toContain("verify");
    expect(stages).not.toContain("install");
  });

  it("安装警告场景正常完成安装，同时通过 onWarning 回调推送中文警告提示", async () => {
    const driver = createMockUpdateDriver({
      scene: "install_warning",
      now: () => "2026-12-20T09:00:00Z",
      stepDelayMs: 0
    });
    const info = await driver.updateCheck();
    expect(info.available).toBe(true);
    expect(info.latest).toBe("0.2.0");

    const stages: string[] = [];
    const warnings: string[] = [];
    await driver.updateInstall(
      "0.2.0",
      null,
      (p) => stages.push(p.stage),
      (w) => warnings.push(w)
    );
    expect(stages).toContain("download");
    expect(stages).toContain("verify");
    expect(stages).toContain("install");
    expect(warnings).toHaveLength(1);
    expect(warnings[0]).toContain("后台代理");
  });
});
