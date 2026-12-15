import {
  PROTOCOL_VERSION,
  translateErrorMessage,
  type AgentMessage,
  type ClientMessage,
  type Request,
  type Response
} from "@1e9pw/ui-shared";
import { shouldReloadForAgentVersion } from "./versionReload";

export const NATIVE_HOST_NAME = "uno.1e9.pw";
export const DEFAULT_HANDSHAKE_TIMEOUT_MS = 10_000;
export const DEFAULT_REQUEST_TIMEOUT_MS = 65_000;

const DEFAULT_DISCONNECT_ERR =
  "未能连接本机 pw native-host（uno.1e9.pw），请确认已注册原生消息主机且 pw agent 已安装";

export interface NativePortLike {
  postMessage(msg: unknown): void;
  disconnect?(): void;
  onMessage: { addListener(cb: (msg: unknown) => void): void };
  onDisconnect: { addListener(cb: () => void): void };
}

export interface NativeHostClientDeps {
  connectNative(name: string): NativePortLike;
  getLastErrorMessage(): string | undefined;
  manifestVersion: string;
  getReloadedFor(): Promise<string | undefined>;
  setReloadedFor(version: string | undefined): Promise<void>;
  reload(): void;
  hasPendingLogins(onExpiry: () => void): boolean;
  handshakeTimeoutMs?: number;
  requestTimeoutMs?: number;
}

interface PendingSlot {
  port: NativePortLike;
  resolve: (res: Response) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

function normalizeError(res: Response): Response {
  if (res.type === "error") {
    return { ...res, message: translateErrorMessage(res.code, res.message) };
  }
  return res;
}

/**
 * 原生消息通道客户端（与全局 chrome.* 解耦，便于单测）：
 * - 建连后先完成一次 hello 握手（独立超时，收到非 hello 或超时立即报错并清理连接）
 * - 握手发现 agent_version 与扩展版本不同时，仅记下待重载版本，等所有在途业务请求和待保存登录都清零后，
 *   再写入 reloadedFor 并触发 reload()，避免打断保存登录 / 填充 / 并发请求。
 */
export function createNativeHostClient(deps: NativeHostClientDeps) {
  const handshakeTimeoutMs = deps.handshakeTimeoutMs ?? DEFAULT_HANDSHAKE_TIMEOUT_MS;
  const requestTimeoutMs = deps.requestTimeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS;

  let activePort: NativePortLike | null = null;
  let activeHandshake: Promise<void> | null = null;
  let nextMsgId = 1;
  let activeBusinessCalls = 0;
  let pendingReloadVersion: string | null = null;
  let previousReloadedFor: string | undefined;
  let reloading = false;
  let idleTimer: ReturnType<typeof setTimeout> | null = null;
  const pendingCalls = new Map<number, PendingSlot>();

  function teardownPort(port: NativePortLike, err: Error) {
    if (activePort !== port) return;
    activePort = null;
    activeHandshake = null;
    for (const [id, slot] of pendingCalls) {
      if (slot.port !== port) continue;
      pendingCalls.delete(id);
      clearTimeout(slot.timer);
      slot.reject(err);
    }
    try {
      port.disconnect?.();
    } catch {
      // ignore disconnect errors
    }
  }

  function postRaw(
    port: NativePortLike,
    payload: ClientMessage,
    timeoutMs: number,
    onTimeout: () => void
  ): Promise<Response> {
    return new Promise<Response>((resolve, reject) => {
      const id = payload.id;
      const timer = setTimeout(() => {
        pendingCalls.delete(id);
        onTimeout();
      }, timeoutMs);

      pendingCalls.set(id, { port, resolve, reject, timer });
      try {
        port.postMessage(payload);
      } catch (e: unknown) {
        teardownPort(port, e instanceof Error ? e : new Error(String(e)));
      }
    });
  }

  async function maybeFlushReload(): Promise<void> {
    if (reloading || !pendingReloadVersion) return;
    if (activeBusinessCalls > 0 || deps.hasPendingLogins(scheduleIdleCheck)) return;

    const targetVersion = pendingReloadVersion;
    reloading = true;
    try {
      await deps.setReloadedFor(targetVersion);
      if (activeBusinessCalls > 0 || pendingReloadVersion !== targetVersion || deps.hasPendingLogins(scheduleIdleCheck)) {
        // 写入期间有新业务，不能让下一个 worker 误以为已经重载。
        await deps.setReloadedFor(previousReloadedFor);
        reloading = false;
        scheduleIdleCheck();
        return;
      }
    } catch {
      // 写 storage 失败时放弃本次自动重载并允许继续处理后续请求，避免无记录死循环
      pendingReloadVersion = null;
      reloading = false;
      return;
    }

    pendingReloadVersion = null;
    deps.reload();
  }

  function scheduleIdleCheck() {
    if (!pendingReloadVersion || idleTimer !== null) return;
    // 延后到下一个事件循环，确保本次业务请求的 await 链与 sendResponse 都已交付后再写 reloadedFor 并重载
    idleTimer = setTimeout(() => {
      idleTimer = null;
      void maybeFlushReload();
    }, 0);
  }

  function ensureConnected(): { port: NativePortLike; handshake: Promise<void> } {
    if (activePort && activeHandshake) {
      return { port: activePort, handshake: activeHandshake };
    }
    const port = deps.connectNative(NATIVE_HOST_NAME);

    port.onMessage.addListener((raw: unknown) => {
      if (activePort !== port || !raw || typeof raw !== "object") return;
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
      if ("type" in raw && pendingCalls.size === 1) {
        const firstEntry = pendingCalls.entries().next().value as [number, PendingSlot] | undefined;
        if (firstEntry) {
          const [id, slot] = firstEntry;
          clearTimeout(slot.timer);
          pendingCalls.delete(id);
          slot.resolve(normalizeError(raw as Response));
        }
      }
    });

    activePort = port;
    const handshakeId = nextMsgId++;
    const handshake = new Promise<void>((resolve, reject) => {
      let settled = false;
      const failHandshake = (err: Error) => {
        if (settled) return;
        settled = true;
        teardownPort(port, err);
        reject(err);
      };

      port.onDisconnect.addListener(() => {
        const err = new Error(deps.getLastErrorMessage() || DEFAULT_DISCONNECT_ERR);
        if (settled) teardownPort(port, err);
        else failHandshake(err);
      });

      postRaw(
        port,
        {
          id: handshakeId,
          request: {
            type: "hello",
            channel: "browser",
            client_version: deps.manifestVersion,
            protocol_version: PROTOCOL_VERSION
          }
        },
        handshakeTimeoutMs,
        () => {
          failHandshake(new Error("连接本机 pw native-host 握手超时"));
        }
      )
        .then(async (res) => {
          if (settled) return;
          if (res.type !== "hello") {
            const detail =
              res.type === "error" || res.type === "denied"
                ? res.message
                : `本机 pw native-host 返回了异常握手响应（${res.type}）`;
            failHandshake(new Error(detail || "本机 pw native-host 握手失败"));
            return;
          }
          try {
            // 重连时不能把尚未提交的重载标记当作已重载。
            const seen = reloading ? previousReloadedFor : await deps.getReloadedFor();
            if (settled) return;
            previousReloadedFor = seen;
            pendingReloadVersion = shouldReloadForAgentVersion(res.agent_version, deps.manifestVersion, seen);
          } catch {
            if (settled) return;
            // 无法确认上次重载版本时仅跳过本次重载，业务仍可继续。
            pendingReloadVersion = null;
          }
          settled = true;
          resolve();
        })
        .catch((err: unknown) => {
          failHandshake(err instanceof Error ? err : new Error(String(err)));
        });
    });

    if (activePort === port) activeHandshake = handshake;
    return { port, handshake };
  }

  async function send(request: Request): Promise<Response> {
    activeBusinessCalls += 1;
    try {
      const { port, handshake } = ensureConnected();
      await handshake;
      if (activePort !== port) {
        throw new Error(deps.getLastErrorMessage() || DEFAULT_DISCONNECT_ERR);
      }
      const id = nextMsgId++;
      return await new Promise<Response>((resolve, reject) => {
        postRaw(port, { id, request }, requestTimeoutMs, () => {
          resolve({
            type: "denied",
            reason: "timeout",
            message: "等待本机响应超时（60 秒无确认或代理繁忙）"
          });
        }).then(resolve, reject);
      });
    } finally {
      activeBusinessCalls -= 1;
      if (activeBusinessCalls === 0) {
        scheduleIdleCheck();
      }
    }
  }

  return {
    send,
    notifyIdleCheck() {
      scheduleIdleCheck();
    },
    pendingReload() {
      return pendingReloadVersion;
    }
  };
}
