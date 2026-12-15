import { describe, expect, it, vi } from "vitest";
import { createAppearance, fonts } from "../lib/appearance";

function setup() {
  const root = document.createElement("html");
  const media = Object.assign(new EventTarget(), { matches: true });
  const storage = new Map<string, string>();
  const setTheme = vi.fn(async () => {});
  const start = () => createAppearance(root, {
    getItem: key => storage.get(key) ?? null,
    setItem: (key, value) => { storage.set(key, value); }
  }, () => media, { setTheme });
  return { root, media, storage, setTheme, start };
}

describe("桌面外观", () => {
  it("默认跟随系统，手选主题后忽略系统变化，恢复跟随后立即同步原生窗口", () => {
    const { root, media, setTheme, start } = setup();
    const prefs = start();
    expect(prefs.theme).toBe("system");
    expect(prefs.font).toBe("maple");
    expect(root.dataset.theme).toBe("light");
    expect(setTheme).toHaveBeenLastCalledWith("light");
    media.matches = false;
    media.dispatchEvent(new Event("change"));
    expect(root.dataset.theme).toBe("dark");
    expect(setTheme).toHaveBeenLastCalledWith("dark");
    prefs.setTheme("light");
    media.dispatchEvent(new Event("change"));
    expect(root.dataset.theme).toBe("light");
    prefs.setTheme("system");
    expect(root.dataset.theme).toBe("dark");
    prefs.destroy();
    setTheme.mockClear();
    media.dispatchEvent(new Event("change"));
    expect(setTheme).not.toHaveBeenCalled();
  });

  it("只保存选项 id，重启后恢复，未知值回到默认", () => {
    const { start, root, storage } = setup();
    const prefs = start();
    prefs.setTheme("dark");
    prefs.setFont("jetbrains");
    expect(root.style.getPropertyValue("--pw-font-ui")).toBe(fonts.jetbrains.stack);
    expect([...storage.values()].sort()).toEqual(["dark", "jetbrains"]);
    prefs.destroy();
    const next = start();
    expect(next.font).toBe("jetbrains");
    expect(next.theme).toBe("dark");
    next.destroy();
    for (const key of storage.keys()) storage.set(key, "constructor");
    const fallback = start();
    expect(fallback.theme).toBe("system");
    expect(fallback.font).toBe("maple");
    expect(root.style.getPropertyValue("--pw-font-ui")).toBe("var(--pw-font-mono)");
  });

  it("原生窗口主题调用失败时，迟到的材质信息也不能开启透明", async () => {
    const { start, root, setTheme } = setup();
    setTheme.mockRejectedValueOnce(new Error("unsupported"));
    const prefs = start();
    await Promise.resolve();
    prefs.setMaterial("mica");
    expect(root.dataset.material).toBe("none");
    prefs.setTheme("dark");
    await Promise.resolve();
    expect(root.dataset.material).toBe("mica");
  });

  it("没有 Tauri 且本机禁用存储时仍可切换", () => {
    const deny = () => { throw new Error("blocked"); };
    const { root, media } = setup();
    const prefs = createAppearance(root, { getItem: deny, setItem: deny }, () => media);
    prefs.setTheme("dark");
    prefs.setFont("system");
    expect(root.dataset.theme).toBe("dark");
    expect(root.style.getPropertyValue("--pw-font-ui")).toContain("Segoe UI");
  });
});
