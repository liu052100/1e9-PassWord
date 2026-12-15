// 离屏文档：替弹窗写剪贴板，并在 30 秒后清除（弹窗关闭后它的定时器就没了，离屏文档会一直在）。
import { CLEAR_AFTER_MS, createClipboardWriter } from "./clipboardWriter";

function writeViaCopyEvent(text: string): boolean {
  // 离屏文档没有焦点，navigator.clipboard 不可用。按 Chrome 文档的做法选中一个文本框再 execCommand("copy")，
  // 同时在 copy 事件里改写成要放的内容（清除时是空串，空选区本身复制不了）。
  const area = document.createElement("textarea");
  area.value = text || " ";
  document.body.appendChild(area);
  let done = false;
  const onCopy = (e: ClipboardEvent) => {
    e.preventDefault();
    e.clipboardData?.setData("text/plain", text);
    done = true;
  };
  document.addEventListener("copy", onCopy);
  try {
    area.select();
    done = document.execCommand("copy") && done;
  } finally {
    document.removeEventListener("copy", onCopy);
    area.value = "";
    area.remove();
  }
  return done;
}

const writer = createClipboardWriter({
  write: writeViaCopyEvent,
  setTimeout: (fn, ms) => setTimeout(fn, ms)
});

chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (!msg || typeof msg !== "object" || msg.target !== "pw-offscreen") return undefined;
  // 只接受本扩展 Service Worker 发来的
  if (sender.id !== chrome.runtime.id || sender.url !== chrome.runtime.getURL("background.js")) {
    sendResponse({ ok: false, error: "来源不可信" });
    return false;
  }
  if (msg.type === "pw:offscreen-copy" && typeof msg.text === "string") {
    const ok = writer.copy(msg.text);
    sendResponse(ok ? { ok: true, clearAfterSecs: CLEAR_AFTER_MS / 1000 } : { ok: false, error: "写入剪贴板失败" });
    return false;
  }
  return undefined;
});
