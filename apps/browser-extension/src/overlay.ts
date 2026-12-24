// 网页里浮层的公共部分：宿主元素，以及里面嵌的扩展隔离页面（menu.html、save.html）。
// 内容都在隔离页面里，网页读不到也点不到；这里只负责摆放和传会话编号。

export type Send = <T = Record<string, unknown>>(msg: Record<string, unknown>) => Promise<T | null>;

/** 网页的样式再强也盖不过行内的 !important。 */
export function setImportant(el: HTMLElement, styles: Record<string, string>) {
  for (const [k, v] of Object.entries(styles)) el.style.setProperty(k, v, "important");
}

/** 建宿主元素。网页脚本拿不到封闭的 shadow root，也就碰不到里面的东西。 */
export function createOverlayHost(id: string, position: Record<string, string>): { host: HTMLElement; shadow: ShadowRoot } {
  const host = document.createElement("div");
  host.id = id;
  setImportant(host, {
    all: "initial",
    position: "fixed",
    margin: "0",
    padding: "0",
    border: "0",
    overflow: "visible",
    background: "transparent",
    "z-index": "2147483647",
    ...position
  });
  const shadow = host.attachShadow({ mode: "closed" });
  // 弹出层自带一块看不见的全屏背景，会让先弹出的那个浮层以为自己被网页挡住了
  const style = document.createElement("style");
  style.textContent = ":host::backdrop { display: none !important; }";
  shadow.append(style);
  return { host, shadow };
}

/** 放进页面，并升到最上层，不被网页的其他浮层盖住。 */
export function showOverlay(host: HTMLElement, parent: Element) {
  parent.append(host);
  if (typeof host.showPopover !== "function") return;
  host.setAttribute("popover", "manual");
  try {
    host.showPopover();
  } catch {
    host.removeAttribute("popover");
  }
}

export interface IsolatedFrame {
  el: HTMLIFrameElement;
  /** 列表挪了位置就告诉它重新计时，网页没法让它追着鼠标跑来骗点击 */
  moved(height: number): void;
  remove(): void;
}

export function createIsolatedFrame(
  page: "menu.html" | "save.html",
  title: string,
  token: string,
  on: { size(height: number): void; close(): void }
): IsolatedFrame {
  const el = document.createElement("iframe");
  let port: MessagePort | null = null;
  let alive = true;
  el.title = title;
  el.addEventListener("load", () => {
    if (!alive || port) return;
    const channel = new MessageChannel();
    port = channel.port1;
    port.onmessage = (e) => {
      if (!alive) return;
      if (e.data?.type === "size" && Number.isFinite(e.data.height)) on.size(Math.min(400, Math.max(0, e.data.height)));
      else if (e.data?.type === "close") on.close();
    };
    // 地址是每次随机的（use_dynamic_url，网页猜不到），但页面的来源仍是固定的扩展 ID
    el.contentWindow?.postMessage({ type: "pw:frame-init", token }, `chrome-extension://${chrome.runtime.id}`, [
      channel.port2
    ]);
  });
  el.src = chrome.runtime.getURL(page);
  return {
    el,
    moved: (height) => port?.postMessage({ type: "moved", height }),
    remove() {
      alive = false;
      el.remove();
    }
  };
}
