// 发现用户提交了登录，交给后台判断要不要提示保存。
//
// 两类网站：
// - 标准表单提交：提交事件本身就说明用户登录了，马上提示；
// - 单页网站用按钮或回车触发自己的请求，没有提交事件：点击时先记下，等密码框消失或页面跳走才算登录成功。
import {
  extractLoginCredentials,
  extractUsernameStep,
  filledLoginGroup,
  isSubmitControl,
  isVisible,
  type CapturedLogin
} from "./formLogic";
import type { Send } from "./overlay";

const WATCH_MS = 15_000;
const WATCH_STEP_MS = 300;

export function watchLogins(send: Send, askToSave: () => void) {
  let attempt = 0;

  async function report(creds: CapturedLogin) {
    return (await send<{ ok?: boolean }>({ type: "pw:login-submitted", ...creds }))?.ok === true;
  }

  document.addEventListener(
    "submit",
    (e) => {
      // 网页自己 dispatchEvent 出来的假提交不算（真实提交和 requestSubmit() 都是 isTrusted）
      if (!e.isTrusted || !(e.target instanceof HTMLFormElement)) return;
      const creds = extractLoginCredentials(e.target);
      if (!creds) return;
      attempt++;
      void report(creds).then((ok) => ok && askToSave());
    },
    true
  );

  function tentative() {
    const found = filledLoginGroup(document);
    if (!found) {
      const name = document.activeElement instanceof HTMLInputElement ? extractUsernameStep(document.activeElement) : "";
      const step = name || [...document.querySelectorAll("input")].map(extractUsernameStep).find(Boolean);
      if (step) void send({ type: "pw:username-step", username: step });
      return;
    }
    const creds = extractLoginCredentials(found.group);
    if (!creds) return;
    const mine = ++attempt;
    // 马上告诉后台：很多网站登录成功就跳走，等不到下面的检查
    void report(creds).then((ok) => {
      if (!ok) return;
      const until = Date.now() + WATCH_MS;
      const timer = setInterval(() => {
        if (mine !== attempt) return clearInterval(timer);
        if (!found.password.isConnected || !isVisible(found.password)) {
          clearInterval(timer);
          askToSave();
        } else if (Date.now() > until) {
          // 密码框一直在，多半没登录成功
          clearInterval(timer);
          void send({ type: "pw:dismiss-save-login" });
        }
      }, WATCH_STEP_MS);
    });
  }

  window.addEventListener(
    "click",
    (e) => {
      const target = e.composedPath()[0];
      if (e.isTrusted && target instanceof Element && isSubmitControl(target)) tentative();
    },
    true
  );
  window.addEventListener(
    "keydown",
    (e) => {
      if (e.isTrusted && e.key === "Enter" && !e.isComposing && e.composedPath()[0] instanceof HTMLInputElement) tentative();
    },
    true
  );
}
