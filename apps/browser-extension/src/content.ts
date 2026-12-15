import {
  extractLoginCredentialsFromForm,
  fillCredentialsInDocument,
  fillTotpInDocument,
  originAllowsFill
} from "./formLogic";
import { getPalette, type PaletteTheme } from "@1e9pw/ui-shared/palette";
import {
  buildSaveBannerCss,
  detectBannerTheme,
  subscribeBannerTheme
} from "./bannerTheme";

(() => {
  // 铁律：任何子框架 / 跨域 iframe 中一律不执行自动填充也不监听表单提交
  let isTop = false;
  try {
    isTop = window.top === window.self;
  } catch {
    isTop = false;
  }
  if (!isTop) return;

  const BANNER_HOST_ID = "__1e9pw_save_banner_host__";
  let stopThemeWatch: (() => void) | null = null;

  function removeSaveBanner() {
    if (stopThemeWatch) {
      stopThemeWatch();
      stopThemeWatch = null;
    }
    document.getElementById(BANNER_HOST_ID)?.remove();
  }

  function renderSaveLoginBanner(info: { url: string; username: string }) {
    removeSaveBanner();
    const hostEl = document.createElement("div");
    hostEl.id = BANNER_HOST_ID;
    hostEl.setAttribute("data-testid", "pw-save-login-host");
    // 宿主元素只负责定位；字体、行高、大小写等全部在 Shadow DOM 里重置，不继承网页的排版
    hostEl.style.cssText =
      "all:initial;position:fixed;top:16px;right:16px;z-index:2147483647;display:block;";

    const shadow = hostEl.attachShadow({ mode: "open" });
    let siteHost = "当前网站";
    try {
      siteHost = new URL(info.url).hostname || siteHost;
    } catch {
      // ignore
    }

    const style = document.createElement("style");
    const applyTheme = (theme: PaletteTheme) => {
      hostEl.setAttribute("data-theme", theme);
      style.textContent = buildSaveBannerCss(getPalette(theme));
    };
    const matchMediaFn = typeof window.matchMedia === "function" ? window.matchMedia.bind(window) : undefined;
    applyTheme(detectBannerTheme(matchMediaFn));
    stopThemeWatch = subscribeBannerTheme(matchMediaFn, applyTheme);

    const card = document.createElement("div");
    card.className = "card";
    card.setAttribute("role", "dialog");
    card.setAttribute("aria-label", "保存到 1e9-PassWord");

    const title = document.createElement("div");
    title.className = "title";
    title.textContent = "保存到 1e9-PassWord？";

    const sub = document.createElement("div");
    sub.className = "sub";
    sub.textContent = info.username
      ? `检测到 ${siteHost} 的登录账号「${info.username}」`
      : `检测到 ${siteHost} 的新登录密码`;

    const actions = document.createElement("div");
    actions.className = "actions";

    const cancelBtn = document.createElement("button");
    cancelBtn.type = "button";
    cancelBtn.className = "btn-ghost";
    cancelBtn.setAttribute("data-testid", "pw-save-dismiss-btn");
    cancelBtn.textContent = "暂不保存";
    cancelBtn.addEventListener("click", (ev) => {
      // 网页脚本能拿到这个按钮并调用 .click()；只认用户真实点击
      if (!ev.isTrusted) return;
      void chrome.runtime.sendMessage({ type: "pw:dismiss-save-login" });
      removeSaveBanner();
    });

    const saveBtn = document.createElement("button");
    saveBtn.type = "button";
    saveBtn.className = "btn-primary";
    saveBtn.setAttribute("data-testid", "pw-save-confirm-btn");
    saveBtn.textContent = "保存到 1e9-PassWord";
    saveBtn.addEventListener("click", (ev) => {
      // 只认用户真实点击：否则网页可以替用户点“保存”，悄悄往密码库里塞条目
      if (!ev.isTrusted) return;
      saveBtn.disabled = true;
      saveBtn.textContent = "正在加密保存…";
      chrome.runtime.sendMessage({ type: "pw:confirm-save-login" }, (res) => {
        if (res?.ok) {
          title.textContent = "已加密保存到 1e9-PassWord ✓";
          sub.textContent = "凭据已由本机 pw agent 加密入库";
          actions.remove();
          setTimeout(removeSaveBanner, 1600);
        } else {
          saveBtn.disabled = false;
          saveBtn.textContent = "重试保存";
          sub.textContent = res?.error || res?.response?.message || "保存失败，请先解锁密码库";
        }
      });
    });

    actions.append(cancelBtn, saveBtn);
    card.append(title, sub, actions);
    shadow.append(style, card);
    document.documentElement.appendChild(hostEl);
  }

  // 监听表单提交，捕获新登录凭据交由 Service Worker 暂存并展示提示
  document.addEventListener(
    "submit",
    (e) => {
      // 网页自己 dispatchEvent 出来的假提交不算（真实提交和 requestSubmit() 都是 isTrusted）
      if (!e.isTrusted) return;
      const form = e.target;
      if (!(form instanceof HTMLFormElement)) return;
      const creds = extractLoginCredentialsFromForm(form);
      if (!creds) return;
      const pageUrl = window.location.href;
      chrome.runtime.sendMessage(
        {
          type: "pw:login-submitted",
          username: creds.username,
          password: creds.password
        },
        () => {
          // 若是单页应用阻止了页面跳转，立即在当前页弹出保存提示
          renderSaveLoginBanner({ url: pageUrl, username: creds.username });
        }
      );
    },
    true
  );

  // 若是传统多页表单提交后跳转到新页面，加载完成后检查本标签页是否有刚提交的待保存登录
  chrome.runtime.sendMessage({ type: "pw:get-pending-login" }, (res) => {
    if (chrome.runtime.lastError) return;
    if (res?.ok && res.pending) {
      renderSaveLoginBanner(res.pending);
    }
  });

  // 响应来自扩展弹窗的查询与自动填充指令
  chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (!msg || typeof msg !== "object") return undefined;

    if (msg.type === "pw:get-page-info") {
      sendResponse({
        url: window.location.href,
        title: document.title,
        isTopFrame: true
      });
      return false;
    }

    if (msg.type === "pw:fill-credentials") {
      // 弹窗查匹配之后标签页可能已经跳到别的网站：当前文档的来源必须就是弹窗匹配时的来源
      if (!originAllowsFill(window.location, msg.expectedOrigin)) {
        sendResponse({ filled: false, filledFields: 0, reason: "origin_mismatch" });
        return false;
      }
      const res = fillCredentialsInDocument(
        document,
        { username: msg.username, password: msg.password },
        { isTopFrame: window.top === window.self }
      );
      sendResponse(res);
      return false;
    }

    if (msg.type === "pw:fill-totp") {
      if (!originAllowsFill(window.location, msg.expectedOrigin)) {
        sendResponse({ filled: false, filledFields: 0, reason: "origin_mismatch" });
        return false;
      }
      const res = fillTotpInDocument(document, String(msg.code ?? ""), {
        isTopFrame: window.top === window.self
      });
      sendResponse(res);
      return false;
    }

    return undefined;
  });
})();
