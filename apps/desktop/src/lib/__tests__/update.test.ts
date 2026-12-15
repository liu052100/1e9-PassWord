import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  AUTO_CHECK_INITIAL_DELAY_MS,
  AUTO_CHECK_INTERVAL_MS,
  AUTO_CHECK_STORAGE_KEY,
  LAST_CHECKED_STORAGE_KEY,
  buildUpdateConfirmOptions,
  createUpdateScheduler,
  formatUpdateProgress,
  normalizeInstallError,
  readAutoCheck,
  readLastCheckedAt,
  splitNotesParagraphs,
  writeAutoCheck,
  writeLastCheckedAt,
  type UpdateProgress
} from "../update";
import { createMockUpdateDriver, parseMockUpdateScene } from "../mockUpdate";

describe("自动更新偏好与文本辅助", () => {
  it("自动检查默认开启，可写入关闭并重新读取；存储异常时退回默认", () => {
    const store = new Map<string, string>();
    const storage = {
      getItem: (k: string) => store.get(k) ?? null,
      setItem: (k: string, v: string) => {
        store.set(k, v);
      }
    };
    expect(readAutoCheck(storage)).toBe(true);
    expect(readLastCheckedAt(storage)).toBeNull();

    writeAutoCheck(storage, false);
    expect(store.get(AUTO_CHECK_STORAGE_KEY)).toBe("false");
    expect(readAutoCheck(storage)).toBe(false);

    writeAutoCheck(storage, true);
    expect(store.get(AUTO_CHECK_STORAGE_KEY)).toBe("true");
    expect(readAutoCheck(storage)).toBe(true);

    writeLastCheckedAt(storage, "2026-12-20T08:00:00Z");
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
    expect(() => writeAutoCheck(broken, false)).not.toThrow();
    expect(() => writeLastCheckedAt(broken, "2026-12-20T08:00:00Z")).not.toThrow();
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

  it("进度格式化覆盖下载百分比、未知总大小、验证签名与正在安装", () => {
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

  it("验签失败错误统一给出“签名验证失败，已停止安装”", () => {
    expect(normalizeInstallError(new Error("签名验证失败，已停止安装"))).toBe("签名验证失败，已停止安装");
    expect(normalizeInstallError("minisign signature mismatch")).toContain("签名验证失败，已停止安装");
    expect(normalizeInstallError(new Error("下载超时，请重试"))).toBe("下载超时，请重试");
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

    // 重新打开：10 秒后查一次，再关掉则不再查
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
    await expect(driver.updateInstall()).rejects.toThrow("没有可安装");
  });

  it("有新版 0.2.0 场景返回更新说明，安装时依次推送下载、验签、安装进度", async () => {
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

    const events: UpdateProgress[] = [];
    await driver.updateInstall((p) => events.push({ ...p }));
    expect(events.some((e) => e.stage === "download" && e.downloaded > 0)).toBe(true);
    expect(events.some((e) => e.stage === "verify")).toBe(true);
    expect(events.at(-1)?.stage).toBe("install");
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
    await expect(driver.updateInstall((p) => stages.push(p.stage))).rejects.toThrow(
      "签名验证失败，已停止安装"
    );
    expect(stages).toContain("download");
    expect(stages).toContain("verify");
    expect(stages).not.toContain("install");
  });
});
