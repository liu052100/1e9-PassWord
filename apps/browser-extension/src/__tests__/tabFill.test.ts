import { describe, expect, it, vi } from "vitest";
import {
  CONTENT_SCRIPT_FILE,
  CONTENT_SCRIPT_GUARD_KEY,
  claimContentScriptGuard,
  handleContentFillMessage,
  sendToTopFrameWithReinject
} from "../tabFill";

describe("弹窗重注内容脚本与防重复监听", () => {
  it("内容脚本已就绪时直接发消息到顶层框架，不调用 executeScript", async () => {
    const sendMessage = vi.fn(async () => ({ filled: true, filledFields: 2 }));
    const executeScript = vi.fn(async () => []);

    const reply = await sendToTopFrameWithReinject(
      { sendMessage, executeScript },
      7,
      { type: "pw:fill-credentials", expectedOrigin: "https://github.com", username: "a", password: "b" }
    );

    expect(reply).toEqual({ filled: true, filledFields: 2 });
    expect(sendMessage).toHaveBeenCalledTimes(1);
    expect(sendMessage).toHaveBeenCalledWith(
      7,
      { type: "pw:fill-credentials", expectedOrigin: "https://github.com", username: "a", password: "b" },
      { frameId: 0 }
    );
    expect(executeScript).not.toHaveBeenCalled();
  });

  it("插件重载后旧内容脚本失效时，只向顶层框架注入打包后的 content.js 并重试发消息", async () => {
    let injected = false;
    const sendMessage = vi.fn(async () => {
      if (!injected) {
        throw new Error("Could not establish connection. Receiving end does not exist.");
      }
      return { filled: true, filledFields: 2 };
    });
    const executeScript = vi.fn(async () => {
      injected = true;
      return [];
    });

    const msg = {
      type: "pw:fill-credentials",
      expectedOrigin: "https://github.com",
      username: "alice",
      password: "FakePassword123!"
    };
    const reply = await sendToTopFrameWithReinject({ sendMessage, executeScript }, 42, msg);

    expect(reply).toEqual({ filled: true, filledFields: 2 });
    expect(executeScript).toHaveBeenCalledTimes(1);
    expect(executeScript).toHaveBeenCalledWith({
      target: { tabId: 42, frameIds: [0] },
      files: [CONTENT_SCRIPT_FILE]
    });
    expect(sendMessage).toHaveBeenCalledTimes(2);
    expect(sendMessage).toHaveBeenNthCalledWith(2, 42, msg, { frameId: 0 });
  });

  it("重注后若网页已跳转其他来源，仍保留 origin_mismatch 拒绝结果", async () => {
    const sendMessage = vi
      .fn()
      .mockRejectedValueOnce(new Error("Receiving end does not exist"))
      .mockResolvedValueOnce({ filled: false, filledFields: 0, reason: "origin_mismatch" });
    const executeScript = vi.fn(async () => []);

    const reply = await sendToTopFrameWithReinject(
      { sendMessage, executeScript },
      9,
      { type: "pw:fill-totp", code: "123456", expectedOrigin: "https://github.com" }
    );

    expect(reply).toEqual({ filled: false, filledFields: 0, reason: "origin_mismatch" });
    expect(executeScript).toHaveBeenCalledWith({
      target: { tabId: 9, frameIds: [0] },
      files: [CONTENT_SCRIPT_FILE]
    });
  });

  it("无法注入的受限页面（executeScript 报错）返回 null 不抛异常", async () => {
    const sendMessage = vi.fn(async () => {
      throw new Error("no receiver");
    });
    const executeScript = vi.fn(async () => {
      throw new Error("Cannot access a chrome:// URL");
    });

    const reply = await sendToTopFrameWithReinject({ sendMessage, executeScript }, 3, {
      type: "pw:fill-credentials",
      expectedOrigin: "https://example.com"
    });
    expect(reply).toBeNull();
  });

  it("内容脚本全局标记防止同一隔离世界重复注册监听器，且子框架绝不安装", () => {
    const subFrameGlobal: Record<string, unknown> = {};
    expect(claimContentScriptGuard(subFrameGlobal, false)).toBe(false);
    expect(subFrameGlobal[CONTENT_SCRIPT_GUARD_KEY]).toBeUndefined();

    const isolatedWorld1: Record<string, unknown> = {};
    expect(claimContentScriptGuard(isolatedWorld1, true)).toBe(true);
    expect(isolatedWorld1[CONTENT_SCRIPT_GUARD_KEY]).toBe(true);
    // 同一世界再次注入时直接跳过，避免重复注册 submit / onMessage 监听器
    expect(claimContentScriptGuard(isolatedWorld1, true)).toBe(false);

    // 扩展重载后会得到新的隔离世界，可以重新注册一次
    const isolatedWorld2: Record<string, unknown> = {};
    expect(claimContentScriptGuard(isolatedWorld2, true)).toBe(true);
  });

  it("内容脚本消息处理在重注后仍严格核对来源和顶层框架", () => {
    document.body.innerHTML = `
      <form>
        <input id="u" name="username" type="text" />
        <input id="p" name="password" type="password" />
        <input id="otp" name="otp" autocomplete="one-time-code" type="text" />
      </form>
    `;
    const loc = { href: "https://github.com/login", origin: "https://github.com", protocol: "https:" };

    // 来源不符：拒绝填充
    const mismatch = handleContentFillMessage(
      {
        type: "pw:fill-credentials",
        expectedOrigin: "https://evil.example",
        username: "alice",
        password: "FakePassword123!"
      },
      document,
      loc,
      true
    );
    expect(mismatch).toEqual({ filled: false, filledFields: 0, reason: "origin_mismatch" });
    expect((document.getElementById("p") as HTMLInputElement).value).toBe("");

    // 来源一致 + 顶层框架：填充凭据和验证码
    const filled = handleContentFillMessage(
      {
        type: "pw:fill-credentials",
        expectedOrigin: "https://github.com",
        username: "alice",
        password: "FakePassword123!"
      },
      document,
      loc,
      true
    );
    expect(filled).toEqual({ filled: true, filledFields: 2 });
    expect((document.getElementById("u") as HTMLInputElement).value).toBe("alice");
    expect((document.getElementById("p") as HTMLInputElement).value).toBe("FakePassword123!");

    const totp = handleContentFillMessage(
      { type: "pw:fill-totp", expectedOrigin: "https://github.com", code: "654321" },
      document,
      loc,
      true
    );
    expect(totp).toEqual({ filled: true, filledFields: 1 });
    expect((document.getElementById("otp") as HTMLInputElement).value).toBe("654321");

    // 非顶层框架：拒绝填充
    const inIframe = handleContentFillMessage(
      { type: "pw:fill-totp", expectedOrigin: "https://github.com", code: "000000" },
      document,
      loc,
      false
    );
    expect(inIframe).toEqual({ filled: false, filledFields: 0, reason: "subframe_blocked" });
  });
});
