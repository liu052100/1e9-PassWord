import { describe, expect, it, vi } from "vitest";
import { maybeReloadForAgentVersion, RELOADED_FOR_KEY } from "../versionReload";

describe("浏览器插件握手版本比对与自动重载", () => {
  it("版本相同时不写入存储也不重载", async () => {
    const store = new Map<string, string>();
    const setReloadedFor = vi.fn(async (v: string) => {
      store.set(RELOADED_FOR_KEY, v);
    });
    const reload = vi.fn();

    const reloaded = await maybeReloadForAgentVersion("0.1.1", {
      manifestVersion: "0.1.1",
      getReloadedFor: async () => store.get(RELOADED_FOR_KEY),
      setReloadedFor,
      reload
    });

    expect(reloaded).toBe(false);
    expect(setReloadedFor).not.toHaveBeenCalled();
    expect(reload).not.toHaveBeenCalled();
  });

  it("版本不同且未记录过时，先写入 reloadedFor 再调用 reload 一次", async () => {
    const order: string[] = [];
    const store = new Map<string, string>();
    const setReloadedFor = vi.fn(async (v: string) => {
      await Promise.resolve();
      store.set(RELOADED_FOR_KEY, v);
      order.push(`set:${v}`);
    });
    const reload = vi.fn(() => {
      order.push("reload");
    });

    const reloaded = await maybeReloadForAgentVersion("0.2.0", {
      manifestVersion: "0.1.1",
      getReloadedFor: async () => store.get(RELOADED_FOR_KEY),
      setReloadedFor,
      reload
    });

    expect(reloaded).toBe(true);
    expect(store.get(RELOADED_FOR_KEY)).toBe("0.2.0");
    expect(setReloadedFor).toHaveBeenCalledTimes(1);
    expect(reload).toHaveBeenCalledTimes(1);
    expect(order).toEqual(["set:0.2.0", "reload"]);
  });

  it("版本不同但已为该版本重载过时，不再重载（防止反复重载）", async () => {
    const store = new Map<string, string>([[RELOADED_FOR_KEY, "0.2.0"]]);
    const setReloadedFor = vi.fn(async (v: string) => {
      store.set(RELOADED_FOR_KEY, v);
    });
    const reload = vi.fn();

    const reloaded = await maybeReloadForAgentVersion("0.2.0", {
      manifestVersion: "0.1.1",
      getReloadedFor: async () => store.get(RELOADED_FOR_KEY),
      setReloadedFor,
      reload
    });

    expect(reloaded).toBe(false);
    expect(setReloadedFor).not.toHaveBeenCalled();
    expect(reload).not.toHaveBeenCalled();
  });

  it("之前为旧版本 0.1.2 重载过，遇到更新的 0.2.0 会记录并再重载一次", async () => {
    const store = new Map<string, string>([[RELOADED_FOR_KEY, "0.1.2"]]);
    const reload = vi.fn();

    const reloaded = await maybeReloadForAgentVersion("0.2.0", {
      manifestVersion: "0.1.1",
      getReloadedFor: async () => store.get(RELOADED_FOR_KEY),
      setReloadedFor: async (v) => {
        store.set(RELOADED_FOR_KEY, v);
      },
      reload
    });

    expect(reloaded).toBe(true);
    expect(store.get(RELOADED_FOR_KEY)).toBe("0.2.0");
    expect(reload).toHaveBeenCalledTimes(1);
  });

  it("agent_version 为空时忽略，不重载", async () => {
    const reload = vi.fn();
    for (const v of [undefined, null, "", "   "]) {
      const reloaded = await maybeReloadForAgentVersion(v, {
        manifestVersion: "0.1.1",
        getReloadedFor: async () => undefined,
        setReloadedFor: async () => {},
        reload
      });
      expect(reloaded).toBe(false);
    }
    expect(reload).not.toHaveBeenCalled();
  });
});
