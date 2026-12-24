import { watchLogins } from "./capture";
import { createFieldMenu } from "./fieldMenu";
import { findLoginPassword, groupOf, soleLoginPassword } from "./formLogic";
import type { Send } from "./overlay";
import { createSaveBanner } from "./saveBanner";
import { claimContentScriptGuard, handleContentFillMessage } from "./tabFill";

/** 分步登录：第一步填了用户名后，等密码框出现的最长时间（和后台的有效期一致）。 */
const CONTINUE_MS = 2 * 60_000;

(() => {
  // 铁律：任何子框架 / 跨域 iframe 中一律不执行自动填充也不监听表单提交；
  // 同时用全局标记防止弹窗重注 content.js 时重复注册监听器。
  let isTop = false;
  try {
    isTop = window.top === window.self;
  } catch {
    isTop = false;
  }
  if (!claimContentScriptGuard(globalThis as unknown as Record<string, unknown>, isTop)) return;

  /** 发给后台；扩展更新后旧脚本失效，这时一律当作没有回应。 */
  const send: Send = async <T>(msg: Record<string, unknown>) => {
    try {
      return ((await chrome.runtime.sendMessage(msg)) ?? null) as T | null;
    } catch {
      return null;
    }
  };

  const banner = createSaveBanner();
  const menu = createFieldMenu(send);
  let continuing: ReturnType<typeof setInterval> | null = null;
  let continueTarget: HTMLInputElement | null = null;

  /** 密码框一出现就请后台接着填第一步选的账号。 */
  function waitForPassword() {
    if (continuing) clearInterval(continuing);
    const until = Date.now() + CONTINUE_MS;
    continuing = setInterval(() => {
      // 用户没在看这一页、或分不清是哪个框时不填
      continueTarget = document.visibilityState === "visible" ? soleLoginPassword(document) : null;
      if (!continueTarget && Date.now() < until) return;
      clearInterval(continuing!);
      continuing = null;
      if (continueTarget && !continueTarget.value) void send({ type: "pw:continue-fill" });
    }, 250);
  }

  async function checkPending() {
    const res = await send<{ save?: string | null; continues?: boolean }>({ type: "pw:get-pending-login" });
    if (res?.save) banner.show(res.save);
    if (res?.continues) waitForPassword();
  }

  watchLogins(send, () => void checkPending());
  // 传统网站提交后跳到新页面，在新页面上接着提示
  void checkPending();

  // 工具栏图标上的账号数：只在用户看着这一页时查
  const reportVisible = () => document.visibilityState === "visible" && void send({ type: "pw:page-visible" });
  document.addEventListener("visibilitychange", reportVisible);
  window.addEventListener("pageshow", (e) => e.persisted && reportVisible());
  reportVisible();

  // 响应后台和弹窗的填充指令
  chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
    if (!msg || typeof msg !== "object" || sender.id !== chrome.runtime.id) return undefined;
    const m = msg as Record<string, unknown>;
    if (m.type === "pw:open-menu") {
      sendResponse({ ok: menu.openByShortcut() });
      return false;
    }
    const target = m.continuing === true ? continueTarget : menu.activeField();
    const result = handleContentFillMessage(m, document, window.location, window.top === window.self, target);
    if (result === undefined) return undefined;
    if (m.anchored === true && m.continuing !== true && (result as { filled?: boolean }).filled) {
      const field = menu.activeField();
      menu.filled(field && m.type === "pw:fill-credentials" && m.password ? findLoginPassword(groupOf(field)) : null);
      if (m.continues === true) waitForPassword();
    }
    sendResponse(result);
    return false;
  });
})();
