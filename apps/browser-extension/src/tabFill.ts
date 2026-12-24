import {
  fillCredentialsInDocument,
  fillNewPasswordInDocument,
  fillTotpInDocument,
  originAllowsFill
} from "./formLogic";

/** build.mjs 打包出的独立单文件内容脚本路径（与 manifest.json 一致）。 */
export const CONTENT_SCRIPT_FILE = "content.js";
/** 挂在当前扩展隔离世界 globalThis 上的安装标记，防止重注时重复注册监听器。 */
export const CONTENT_SCRIPT_GUARD_KEY = "__1e9pw_content_script_installed__";

export interface TabMessagingDeps {
  sendMessage(tabId: number, message: unknown, options: { frameId: number }): Promise<unknown>;
  executeScript?(injection: { target: { tabId: number; frameIds: number[] }; files: string[] }): Promise<unknown>;
}

/**
 * 仅向顶层框架（frameId: 0）发送填充消息；若内容脚本尚未注入或插件重载后旧脚本失效，
 * 通过 executeScript({ files: ["content.js"] }) 仅向顶层框架重注打包后的内容脚本再重试一次。
 */
export async function sendToTopFrameWithReinject<T = Record<string, unknown>>(
  deps: TabMessagingDeps,
  tabId: number,
  message: unknown
): Promise<T | null> {
  try {
    const reply = await deps.sendMessage(tabId, message, { frameId: 0 });
    if (reply !== undefined) return reply as T;
  } catch {
    // 旧内容脚本在扩展重载后已失效，或当前标签页尚未注入内容脚本
  }
  if (!deps.executeScript) return null;
  try {
    await deps.executeScript({
      target: { tabId, frameIds: [0] },
      files: [CONTENT_SCRIPT_FILE]
    });
    const retryReply = await deps.sendMessage(tabId, message, { frameId: 0 });
    return retryReply === undefined ? null : (retryReply as T);
  } catch {
    return null;
  }
}

/** 在顶层框架的隔离世界里原子占位，避免重复注入导致重复注册 submit / onMessage 监听器。 */
export function claimContentScriptGuard(target: Record<string, unknown>, isTopFrame: boolean): boolean {
  if (!isTopFrame) return false;
  if (target[CONTENT_SCRIPT_GUARD_KEY] === true) return false;
  target[CONTENT_SCRIPT_GUARD_KEY] = true;
  return true;
}

export function handleContentFillMessage(
  msg: Record<string, unknown>,
  doc: Document,
  loc: { href: string; origin: string; protocol: string },
  isTopFrame: boolean,
  /** 要填的那个输入框：打开着账号列表的，或分步登录第二步的密码框 */
  activeField: HTMLInputElement | null = null
): unknown {
  const opts = { isTopFrame, anchor: msg.anchored === true ? activeField : null, strict: msg.strict === true };
  if (msg.type === "pw:get-page-info") {
    return {
      url: loc.href,
      title: doc.title,
      isTopFrame
    };
  }

  if (msg.type === "pw:fill-credentials") {
    if (!originAllowsFill(loc, typeof msg.expectedOrigin === "string" ? msg.expectedOrigin : "")) {
      return { filled: false, filledFields: 0, reason: "origin_mismatch" };
    }
    return fillCredentialsInDocument(
      doc,
      {
        username: typeof msg.username === "string" ? msg.username : null,
        password: typeof msg.password === "string" ? msg.password : null
      },
      opts
    );
  }

  if (msg.type === "pw:fill-new-password") {
    if (!originAllowsFill(loc, typeof msg.expectedOrigin === "string" ? msg.expectedOrigin : "")) {
      return { filled: false, filledFields: 0, reason: "origin_mismatch" };
    }
    if (typeof msg.password !== "string" || !msg.password) return undefined;
    return fillNewPasswordInDocument(doc, msg.password, opts);
  }

  if (msg.type === "pw:fill-totp") {
    if (!originAllowsFill(loc, typeof msg.expectedOrigin === "string" ? msg.expectedOrigin : "")) {
      return { filled: false, filledFields: 0, reason: "origin_mismatch" };
    }
    return fillTotpInDocument(doc, String(msg.code ?? ""), opts);
  }

  return undefined;
}
