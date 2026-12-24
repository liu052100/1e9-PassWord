// menu.html 和 save.html 的公共部分：从内容脚本接过会话编号，凭它跟后台说话。
import { BLOCKED_NOTICE_MS, createVisibilityGuard, observeVisibility } from "./visibilityGuard";

export interface FrameReply {
  ok: boolean;
  error?: string;
}

export function createFramePage(on: { ready(): void; moved?(height: number): void }) {
  // 没有会话编号就什么也取不到
  let token = "";
  let port: MessagePort | null = null;
  const guard = createVisibilityGuard(() => performance.now());

  return {
    guard,

    onMessage(e: MessageEvent) {
      if (port || e.data?.type !== "pw:frame-init" || typeof e.data.token !== "string" || !e.ports[0]) return;
      token = e.data.token;
      port = e.ports[0];
      port.onmessage = (m) => {
        if (m.data?.type !== "moved") return;
        guard.restart();
        if (m.data.height > 0) on.moved?.(m.data.height);
      };
      on.ready();
    },

    async ask<T extends FrameReply>(msg: Record<string, unknown>): Promise<T> {
      try {
        return ((await chrome.runtime.sendMessage({ ...msg, token })) ?? { ok: false, error: "插件没有响应" }) as T;
      } catch {
        return { ok: false, error: "插件已更新，请刷新页面" } as T;
      }
    },

    resize: (height: number) => port?.postMessage({ type: "size", height }),
    close: () => port?.postMessage({ type: "close" }),

    /** 盯着自己有没有被网页挡住；持续挡住一段时间才通知，免得刚出现时闪一下。 */
    watch(el: Element, onBlocked: (blocked: boolean) => void): () => void {
      let timer: ReturnType<typeof setTimeout> | undefined;
      const stop = observeVisibility(el, (entry) => {
        clearTimeout(timer);
        if (guard.update(entry)) onBlocked(false);
        else timer = setTimeout(() => onBlocked(true), BLOCKED_NOTICE_MS);
      });
      return () => {
        clearTimeout(timer);
        stop();
      };
    }
  };
}
