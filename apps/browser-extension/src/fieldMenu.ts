// 输入框里的小图标和下面的账号列表（内容脚本部分）。
// 列表内容在扩展自己的隔离页面 menu.html 里，这里只负责什么时候开、放在哪、什么时候收。

import { ICONS } from "@1e9pw/ui-shared/icons";
import { getPalette, resolvePaletteTheme } from "@1e9pw/ui-shared/palette";
import { classifyField, findMenuField, isVisible, type FieldPurpose } from "./formLogic";
import { createIsolatedFrame, createOverlayHost, showOverlay, type IsolatedFrame, type Send } from "./overlay";

export const FIELD_MENU_HOST_ID = "__1e9pw_field_menu_host__";

const ICON_SIZE = 20;
const GAP = 4;
const EDGE = 8;
/** 点击或按键之后这么久内的聚焦才算用户自己点进来的；网页用脚本 focus() 不弹 */
const USER_FOCUS_MS = 1000;

export function createFieldMenu(send: Send) {
  let host: HTMLElement | null = null;
  let iconEl: HTMLButtonElement | null = null;
  let frame: IsolatedFrame | null = null;
  let field: HTMLInputElement | null = null;
  let purpose: FieldPurpose | null = null;
  let frameHeight = 0;
  let raf = 0;
  let lastPlace = "";
  let opening = 0;
  let lastGesture = -Infinity;
  let quietUntil = 0;

  const menuOpen = () => frame !== null;

  function mount(anchor: HTMLInputElement) {
    host?.remove();
    const made = createOverlayHost(FIELD_MENU_HOST_ID, { inset: "0 auto auto 0", width: "0", height: "0" });
    const shadow = made.shadow;
    host = made.host;
    const light = window.matchMedia?.("(prefers-color-scheme: light)").matches ?? false;
    const P = getPalette(resolvePaletteTheme(light));
    const style = document.createElement("style");
    style.textContent = `
      button { all: initial; box-sizing: border-box; position: fixed; width: ${ICON_SIZE}px; height: ${ICON_SIZE}px;
        display: grid; place-items: center; border-radius: 5px; cursor: pointer;
        background: ${P.surfaceOverlay}; box-shadow: inset 0 0 0 1px ${P.lineStrong}; color: ${P.primary}; }
      button:hover { box-shadow: inset 0 0 0 1px ${P.lineHover}; }
      iframe { all: initial; position: fixed; border: 0; border-radius: 10px; box-shadow: 0 4px 24px rgb(0 0 0 / 0.22); }`;
    iconEl = document.createElement("button");
    iconEl.type = "button";
    iconEl.tabIndex = -1;
    iconEl.setAttribute("aria-label", "从 1e9-PassWord 选择账号");
    const svgNs = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(svgNs, "svg");
    for (const [k, v] of Object.entries({
      width: "14",
      height: "14",
      viewBox: "0 0 24 24",
      fill: "none",
      stroke: "currentColor",
      "stroke-width": "2",
      "stroke-linecap": "round",
      "stroke-linejoin": "round"
    })) {
      svg.setAttribute(k, v);
    }
    for (const d of ICONS.logo!.paths) {
      const path = document.createElementNS(svgNs, "path");
      path.setAttribute("d", d);
      svg.append(path);
    }
    iconEl.append(svg);
    // 按下时不抢焦点，光标留在输入框里
    iconEl.addEventListener("mousedown", (e) => e.preventDefault());
    iconEl.addEventListener("click", (e) => {
      if (!e.isTrusted || !field) return;
      if (menuOpen()) closeMenu();
      else void openMenu(true);
    });
    shadow.append(style, iconEl);
    // 弹窗式登录：对话框外面的元素点不动，得放进对话框里
    showOverlay(host, anchor.closest("dialog[open], [popover]") ?? document.documentElement);
  }

  function closeMenu(refocus = false) {
    opening++;
    if (!frame) return;
    frame.remove();
    frame = null;
    lastPlace = "";
    void send({ type: "pw:menu-close" });
    if (refocus) focusQuietly(field);
  }

  function detach() {
    closeMenu();
    cancelAnimationFrame(raf);
    host?.remove();
    host = iconEl = null;
    field = null;
    purpose = null;
    lastPlace = "";
  }

  /** 把焦点还给输入框，但不要因此又把列表弹出来。 */
  function focusQuietly(el: HTMLInputElement | null) {
    if (!el?.isConnected) return;
    quietUntil = performance.now() + 400;
    el.focus({ preventScroll: true });
  }

  /** 眼睛图标、清除按钮常占着输入框右边，往左找一个空位。 */
  function iconLeft(r: DOMRect, top: number): number {
    const y = top + ICON_SIZE / 2;
    for (const inset of [8, 36, 64]) {
      const left = r.right - inset - ICON_SIZE;
      if (left < r.left + r.width / 3) break;
      const hit = document.elementFromPoint(left + ICON_SIZE / 2, y);
      if (hit === field || hit === host) return left;
    }
    return r.right - 8 - ICON_SIZE;
  }

  function place() {
    raf = requestAnimationFrame(place);
    if (!field || !iconEl || !host) return;
    if (!host.isConnected || !field.isConnected || !isVisible(field)) return detach();
    const r = field.getBoundingClientRect();
    const key = [r.left, r.top, r.width, r.height, innerWidth, innerHeight, frameHeight, menuOpen()].join();
    if (key === lastPlace) return;
    lastPlace = key;
    const iconTop = r.top + (r.height - ICON_SIZE) / 2;
    iconEl.style.top = `${iconTop}px`;
    iconEl.style.left = `${iconLeft(r, iconTop)}px`;
    iconEl.style.display = r.width < 90 ? "none" : "grid";
    if (!frame) return;
    const width = Math.min(360, Math.max(260, r.width), innerWidth - EDGE * 2);
    const below = innerHeight - r.bottom - GAP - EDGE;
    const above = r.top - GAP - EDGE;
    const under = below >= frameHeight || below >= above;
    const height = Math.min(frameHeight, Math.max(0, under ? below : above));
    Object.assign(frame.el.style, {
      width: `${width}px`,
      height: `${height}px`,
      left: `${Math.max(EDGE, Math.min(r.left, innerWidth - EDGE - width))}px`,
      top: `${under ? r.bottom + GAP : r.top - GAP - height}px`
    });
    frame.moved(height);
  }

  function attach(el: HTMLInputElement, p: FieldPurpose) {
    if (field === el && host?.isConnected) {
      purpose = p;
      return;
    }
    detach();
    field = el;
    purpose = p;
    mount(el);
    place();
  }

  /** focusList：快捷键打开时直接把焦点交给列表，回车就能选第一个。 */
  async function openMenu(force: boolean, focusList = false) {
    if (!field || !purpose || menuOpen()) return;
    const mine = ++opening;
    const el = field;
    const res = await send<{ ok: boolean; token?: string }>({ type: "pw:menu-open", purpose, force });
    if (mine !== opening || field !== el || !res?.ok || !res.token || !iconEl) return;
    frameHeight = 0;
    const made = createIsolatedFrame("menu.html", "1e9-PassWord 账号列表", res.token, {
      size(height) {
        if (frame !== made) return;
        const first = frameHeight === 0;
        frameHeight = height;
        if (first && focusList) made.el.focus();
      },
      close: () => frame === made && closeMenu(true)
    });
    frame = made;
    iconEl.after(made.el);
    lastPlace = "";
  }

  function consider(target: EventTarget | undefined, quiet = false) {
    if (!(target instanceof HTMLInputElement)) return;
    const p = classifyField(target);
    if (!p) {
      if (field && field !== target) detach();
      return;
    }
    const same = field === target && menuOpen();
    attach(target, p);
    if (!same && !quiet) void openMenu(false);
  }

  function onFocusOut() {
    // 点到列表里时焦点会到列表框上；等浏览器定下新焦点再看。窗口失去焦点（弹出本机确认框）时不收
    setTimeout(() => {
      if (!field || !document.hasFocus()) return;
      const root = field.getRootNode() as Document | ShadowRoot;
      if (root.activeElement !== field && document.activeElement !== host) detach();
    }, 0);
  }

  window.addEventListener("pointerdown", (e) => e.isTrusted && (lastGesture = performance.now()), true);
  window.addEventListener(
    "keydown",
    (e) => {
      if (!e.isTrusted) return;
      if (e.key === "Tab") lastGesture = performance.now();
      if (!menuOpen() || e.composedPath()[0] !== field) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopImmediatePropagation();
        closeMenu();
      } else if (e.key === "ArrowDown") {
        // 焦点交给列表页，之后的方向键和回车由它自己收，网页脚本看不到也伪造不了
        e.preventDefault();
        e.stopImmediatePropagation();
        frame?.el.focus();
      }
    },
    true
  );
  window.addEventListener("click", (e) => e.isTrusted && consider(e.composedPath()[0]), true);
  window.addEventListener(
    "focusin",
    (e) => {
      const now = performance.now();
      if (e.isTrusted && now - lastGesture < USER_FOCUS_MS) consider(e.composedPath()[0], now < quietUntil);
    },
    true
  );
  window.addEventListener("focusout", onFocusOut, true);
  window.addEventListener(
    "input",
    (e) => {
      // 用户决定自己打字，就不挡着
      if (e.isTrusted && e.composedPath()[0] === field) closeMenu();
    },
    true
  );

  return {
    /** 快捷键：打开当前输入框的列表；没停在登录框里就找页面上的登录框。返回找没找到。 */
    openByShortcut(): boolean {
      const el = findMenuField(document);
      if (!el) return false;
      closeMenu();
      focusQuietly(el);
      attach(el, classifyField(el)!);
      void openMenu(true, true);
      return true;
    },
    /** 打开着列表的那个输入框，填充时优先填它所在的表单。 */
    activeField: () => field,
    /** 填好了：收起列表，焦点放到密码框，直接回车就能登录。 */
    filled(focusTarget: HTMLInputElement | null) {
      const el = focusTarget ?? field;
      closeMenu();
      focusQuietly(el);
    }
  };
}
