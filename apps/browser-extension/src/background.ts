import {
  createMockAgent,
  translateErrorMessage,
  type AgentMessage,
  type ClientMessage,
  type MockAgent,
  type Request,
  type Response
} from "@1e9pw/ui-shared";
import { createRouter, type WakeResult } from "./router";

declare const __PW_EXT_MOCK__: boolean;

const NATIVE_HOST_NAME = "uno.1e9.pw";

function normalizeError(res: Response): Response {
  if (res.type === "error") {
    return { ...res, message: translateErrorMessage(res.code, res.message) };
  }
  return res;
}

// ---------------------------------------------------------------------------
// 1. 传输层：真实 Chrome 原生消息 (uno.1e9.pw) vs 测试构建假传输 (__PW_EXT_MOCK__)
// ---------------------------------------------------------------------------

let mockAgent: MockAgent | null = __PW_EXT_MOCK__
  ? createMockAgent({ initialized: true, locked: false, channel: "browser" })
  : null;
let mockWakeSupported = true;

let nativePort: chrome.runtime.Port | null = null;
let nextMsgId = 1;
const pendingCalls = new Map<
  number,
  {
    resolve: (res: Response) => void;
    reject: (err: Error) => void;
    timer: ReturnType<typeof setTimeout>;
  }
>();

function ensureNativePort(): chrome.runtime.Port {
  if (nativePort) return nativePort;
  const port = chrome.runtime.connectNative(NATIVE_HOST_NAME);
  port.onMessage.addListener((raw: unknown) => {
    if (!raw || typeof raw !== "object") return;
    // 标准 pw-proto 本机通道帧 JSON：{ id, response }
    if ("id" in raw && "response" in raw) {
      const msg = raw as AgentMessage;
      const slot = pendingCalls.get(msg.id);
      if (slot) {
        clearTimeout(slot.timer);
        pendingCalls.delete(msg.id);
        slot.resolve(normalizeError(msg.response));
      }
      return;
    }
    // 兼容无 id 裸 Response JSON：只有正好一个请求在等时才能确定是谁的，否则丢弃，避免把一个请求的结果交给另一个
    if ("type" in raw && pendingCalls.size === 1) {
      const firstEntry = pendingCalls.entries().next().value as
        | [number, { resolve: (r: Response) => void; timer: ReturnType<typeof setTimeout> }]
        | undefined;
      if (firstEntry) {
        const [id, slot] = firstEntry;
        clearTimeout(slot.timer);
        pendingCalls.delete(id);
        slot.resolve(normalizeError(raw as Response));
      }
    }
  });

  port.onDisconnect.addListener(() => {
    const errMsg =
      chrome.runtime.lastError?.message ||
      "未能连接本机 pw native-host（uno.1e9.pw），请确认已注册原生消息主机且 pw agent 已安装";
    nativePort = null;
    for (const [, slot] of pendingCalls) {
      clearTimeout(slot.timer);
      slot.reject(new Error(errMsg));
    }
    pendingCalls.clear();
  });

  nativePort = port;
  return port;
}

async function sendToAgent(request: Request): Promise<Response> {
  if (mockAgent) {
    return normalizeError(await mockAgent.request(request, "browser"));
  }
  return sendRawToNativeHost({ id: nextMsgId++, request });
}

function sendRawToNativeHost(payload: ClientMessage): Promise<Response> {
  return new Promise<Response>((resolve, reject) => {
    let port: chrome.runtime.Port;
    try {
      port = ensureNativePort();
    } catch (e: unknown) {
      reject(e instanceof Error ? e : new Error(String(e)));
      return;
    }
    const id = payload.id;
    const timer = setTimeout(() => {
      pendingCalls.delete(id);
      resolve({
        type: "denied",
        reason: "timeout",
        message: "等待本机响应超时（60 秒无确认或代理繁忙）"
      });
    }, 65_000);

    pendingCalls.set(id, { resolve, reject, timer });
    try {
      port.postMessage(payload);
    } catch (e: unknown) {
      clearTimeout(timer);
      pendingCalls.delete(id);
      nativePort = null;
      reject(e instanceof Error ? e : new Error(String(e)));
    }
  });
}

// ---------------------------------------------------------------------------
// 2. 剪贴板：弹窗一关，弹窗里的定时器就没了，所以复制交给常驻的离屏文档，由它 30 秒后清除
// ---------------------------------------------------------------------------

const OFFSCREEN_PATH = "offscreen.html";
let offscreenCreating: Promise<void> | null = null;

async function ensureOffscreenDocument(): Promise<void> {
  const url = chrome.runtime.getURL(OFFSCREEN_PATH);
  const contexts = await chrome.runtime.getContexts({
    contextTypes: [chrome.runtime.ContextType.OFFSCREEN_DOCUMENT],
    documentUrls: [url]
  });
  if (contexts.length > 0) return;
  if (!offscreenCreating) {
    offscreenCreating = chrome.offscreen
      .createDocument({
        url: OFFSCREEN_PATH,
        reasons: [chrome.offscreen.Reason.CLIPBOARD],
        justification: "复制验证码或生成的密码，30 秒后自动清除剪贴板"
      })
      .finally(() => {
        offscreenCreating = null;
      });
  }
  await offscreenCreating;
}

async function copySecretViaOffscreen(text: string): Promise<number> {
  await ensureOffscreenDocument();
  const res = (await chrome.runtime.sendMessage({
    target: "pw-offscreen",
    type: "pw:offscreen-copy",
    text
  })) as { ok?: boolean; clearAfterSecs?: number; error?: string } | undefined;
  if (!res?.ok) throw new Error(res?.error || "写入剪贴板失败");
  return res.clearAfterSecs ?? 30;
}

// ---------------------------------------------------------------------------
// 3. 唤起桌面程序：pw-proto 的 `open_desktop` 请求（接口说明第 58 条），失败时提示手动打开
// ---------------------------------------------------------------------------

async function wakeDesktop(): Promise<WakeResult> {
  if (mockAgent && !mockWakeSupported) {
    return {
      ok: false,
      manualHint: "本机代理无法直接拉起桌面窗口，请手动打开 1e9-PassWord 桌面程序输入主密码解锁。"
    };
  }
  try {
    const res = await sendToAgent({ type: "open_desktop" });
    if (res.type === "ok") {
      return { ok: true, message: "已唤起 1e9-PassWord 桌面程序，请输入主密码解锁" };
    }
    return {
      ok: false,
      manualHint: "未能自动唤起桌面程序，请手动打开 1e9-PassWord 桌面程序或运行 pw unlock 解锁。"
    };
  } catch {
    return {
      ok: false,
      manualHint: "未能通过原生消息桥自动唤起，请从开始菜单或应用程序列表手动打开 1e9-PassWord 解锁。"
    };
  }
}

// ---------------------------------------------------------------------------
// 4. 扩展内部消息路由（来源校验见 router.ts）
// ---------------------------------------------------------------------------

const router = createRouter({
  extensionId: chrome.runtime.id,
  extensionOrigin: chrome.runtime.getURL(""),
  isMockBuild: __PW_EXT_MOCK__,
  now: () => Date.now(),
  sendToAgent,
  copySecret: copySecretViaOffscreen,
  wakeDesktop,
  resetMock: __PW_EXT_MOCK__
    ? (locked, wakeSupported) => {
        mockAgent = createMockAgent({ initialized: true, locked, channel: "browser" });
        mockWakeSupported = wakeSupported;
      }
    : undefined
});

chrome.tabs?.onRemoved?.addListener((tabId) => router.onTabRemoved(tabId));

chrome.runtime.onMessage.addListener((msg: unknown, sender, sendResponse): boolean | undefined => {
  if (!msg || typeof msg !== "object") return undefined;
  const m = msg as { type?: unknown; target?: unknown };
  // 发给离屏文档的消息由离屏文档自己处理；不是本扩展格式的消息不回应
  if (m.target === "pw-offscreen" || typeof m.type !== "string" || !m.type.startsWith("pw:")) {
    return undefined;
  }
  const result = router.handle(msg, sender);
  void result.then((value) => {
    if (value !== undefined) sendResponse(value);
  });
  return true;
});
