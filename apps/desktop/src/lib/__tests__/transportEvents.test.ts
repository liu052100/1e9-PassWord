import { afterEach, describe, expect, it, vi } from "vitest";

const listen = vi.hoisted(() => vi.fn(async (..._args: unknown[]) => () => {}));
const invoke = vi.hoisted(() => vi.fn(async (..._args: unknown[]) => undefined));
vi.mock("@tauri-apps/api/event", () => ({ listen }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

import { createDesktopBridge } from "../transport";

describe("Tauri 事件只收发给本窗口的", () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it("小窗登记好事件才说自己能显示了，不会漏掉第一次弹出", async () => {
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    let registered = () => {};
    listen.mockImplementationOnce(() => new Promise((resolve) => (registered = () => resolve(() => {}))));
    const bridge = createDesktopBridge();
    bridge.quick.onOpen(() => {});
    const ready = bridge.quick.ready();
    await new Promise((resolve) => setTimeout(resolve));
    expect(invoke).not.toHaveBeenCalled();
    registered();
    await ready;
    expect(invoke).toHaveBeenCalledWith("quick_ready");
  });

  it("主窗口失焦不能让小窗收起", () => {
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    const bridge = createDesktopBridge();
    bridge.quick.onOpen(() => {});
    bridge.quick.onClose(() => {});
    bridge.quick.onBlur(() => {});
    bridge.onOpenItem(() => {});
    expect(listen.mock.calls.map(([event, , options]) => [event, options])).toEqual([
      ["quick-open", { target: { kind: "WebviewWindow", label: "quick" } }],
      ["quick-close", { target: { kind: "WebviewWindow", label: "quick" } }],
      ["tauri://blur", { target: { kind: "WebviewWindow", label: "quick" } }],
      ["open-item", { target: { kind: "WebviewWindow", label: "main" } }]
    ]);
  });
});
