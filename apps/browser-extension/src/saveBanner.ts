// 网页右上角的“保存登录”提示：内容在扩展自己的隔离页面 save.html 里，这里只负责摆放。
import { createIsolatedFrame, createOverlayHost, setImportant, showOverlay, type IsolatedFrame } from "./overlay";

const BANNER_HOST_ID = "__1e9pw_save_banner_host__";

export function createSaveBanner() {
  let host: HTMLElement | null = null;
  let frame: IsolatedFrame | null = null;

  function remove() {
    frame?.remove();
    host?.remove();
    frame = host = null;
  }

  function show(token: string) {
    remove();
    const made = createOverlayHost(BANNER_HOST_ID, {
      inset: "16px 16px auto auto",
      width: "min(340px, calc(100vw - 32px))",
      height: "0"
    });
    host = made.host;
    host.setAttribute("data-testid", "pw-save-login-host");
    const mine = createIsolatedFrame("save.html", "1e9-PassWord 保存登录", token, {
      size(height) {
        setImportant(mine.el, { height: `${height}px` });
        mine.moved(height);
      },
      close: () => frame === mine && remove()
    });
    frame = mine;
    setImportant(mine.el, {
      all: "initial",
      display: "block",
      width: "100%",
      height: "0",
      border: "0",
      "border-radius": "12px",
      "box-shadow": "0 4px 24px rgb(0 0 0 / 0.22)"
    });
    made.shadow.append(mine.el);
    showOverlay(host, document.documentElement);
  }

  return { show, remove };
}
