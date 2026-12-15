// 浏览器插件内容脚本的表单识别、自动填充与提交捕获纯逻辑（与 Chrome runtime 解耦以便单元测试）

export interface FillCredentialsPayload {
  username?: string | null;
  password?: string | null;
}

export interface FillOptions {
  isTopFrame?: boolean;
}

export interface FillResult {
  filled: boolean;
  filledFields: number;
  reason?: "subframe_blocked" | "no_matching_inputs" | "origin_mismatch";
}

/**
 * 填充前核对当前文档的来源：必须是 http(s) 页面，且与弹窗查匹配时的来源完全一致
 * （防止弹窗打开后标签页跳到别的网站、或 data:/file:/javascript: 页面接到密码）。
 */
export function originAllowsFill(
  loc: { protocol: string; origin: string },
  expectedOrigin: unknown
): boolean {
  if (typeof expectedOrigin !== "string" || expectedOrigin.length === 0) return false;
  if (loc.protocol !== "https:" && loc.protocol !== "http:") return false;
  return loc.origin === expectedOrigin;
}

/** 本机回环地址（http 也不算降级）。 */
export function isLoopbackHost(host: string): boolean {
  const h = host.replace(/^\[|\]$/g, "").toLowerCase();
  return h === "localhost" || h.endsWith(".localhost") || h === "::1" || /^127(\.\d{1,3}){3}$/.test(h);
}

/**
 * 防 http 降级：当前页面是 http（非本机回环）时，只有条目里明确存了同主机的 http:// 网址才允许填密码。
 * 条目网址是 https 或没写协议（按 https 处理）时，在 http 页面上拒绝填充。
 */
export function insecurePageAllowed(pageUrl: string, itemUrls: readonly string[]): boolean {
  let page: URL;
  try {
    page = new URL(pageUrl);
  } catch {
    return false;
  }
  if (page.protocol === "https:") return true;
  if (page.protocol !== "http:") return false;
  if (isLoopbackHost(page.hostname)) return true;
  return itemUrls.some((raw) => {
    const t = raw.trim();
    if (!/^http:\/\//i.test(t)) return false;
    try {
      return new URL(t).hostname === page.hostname;
    } catch {
      return false;
    }
  });
}

function checkTopFrame(opts?: FillOptions): boolean {
  if (opts?.isTopFrame !== undefined) return opts.isTopFrame;
  try {
    return window.top === window.self;
  } catch {
    return false;
  }
}

function isUsableInput(el: HTMLInputElement): boolean {
  if (el.disabled || el.readOnly) return false;
  if (el.type === "hidden" || el.type === "submit" || el.type === "button") return false;
  if (el.getAttribute("aria-hidden") === "true") return false;
  return true;
}

export function setInputValueWithEvents(input: HTMLInputElement, value: string): void {
  const proto = Object.getPrototypeOf(input) as HTMLInputElement;
  const desc =
    Object.getOwnPropertyDescriptor(proto, "value") ??
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value");
  if (desc?.set) {
    desc.set.call(input, value);
  } else {
    input.value = value;
  }
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.dispatchEvent(new Event("change", { bubbles: true }));
}

function scoreUsernameInput(el: HTMLInputElement): number {
  if (!isUsableInput(el)) return -1;
  const t = (el.type || "text").toLowerCase();
  if (!["text", "email", "tel", "search"].includes(t)) return -1;

  const ac = (el.getAttribute("autocomplete") || "").toLowerCase();
  if (ac.includes("one-time-code")) return -1;
  if (ac.includes("username") || ac.includes("email")) return 100;

  const meta = `${el.name} ${el.id} ${el.placeholder} ${el.getAttribute("aria-label") || ""}`.toLowerCase();
  if (/(otp|totp|2fa|mfa|captcha|验证码)/.test(meta)) return -1;
  if (/(user|login|account|email|mail|phone|mobile|账号|帐号|用户名|邮箱|手机)/.test(meta)) return 80;
  if (t === "email") return 70;
  return 20;
}

function findUsernameInputNearPassword(root: ParentNode, pwdInput: HTMLInputElement | null): HTMLInputElement | null {
  const scope: ParentNode = pwdInput?.form ?? root;
  const allInputs = [...scope.querySelectorAll("input")] as HTMLInputElement[];

  if (pwdInput) {
    const pwdIdx = allInputs.indexOf(pwdInput);
    const before = pwdIdx > 0 ? allInputs.slice(0, pwdIdx).reverse() : allInputs;
    let best: HTMLInputElement | null = null;
    let bestScore = -1;
    for (const cand of before) {
      if (cand === pwdInput) continue;
      const sc = scoreUsernameInput(cand);
      if (sc > bestScore) {
        bestScore = sc;
        best = cand;
      }
    }
    if (best && bestScore >= 20) return best;
  }

  let globalBest: HTMLInputElement | null = null;
  let globalScore = -1;
  for (const cand of [...root.querySelectorAll("input")] as HTMLInputElement[]) {
    const sc = scoreUsernameInput(cand);
    if (sc > globalScore) {
      globalScore = sc;
      globalBest = cand;
    }
  }
  return globalScore >= 20 ? globalBest : null;
}

export function fillCredentialsInDocument(
  doc: Document,
  creds: FillCredentialsPayload,
  opts?: FillOptions
): FillResult {
  if (!checkTopFrame(opts)) {
    return { filled: false, filledFields: 0, reason: "subframe_blocked" };
  }

  const pwdInputs = ([...doc.querySelectorAll('input[type="password"]')] as HTMLInputElement[]).filter(isUsableInput);
  const primaryPwd = pwdInputs[0] ?? null;
  const userInput = findUsernameInputNearPassword(doc, primaryPwd);

  let filledFields = 0;
  if (creds.username && userInput) {
    setInputValueWithEvents(userInput, creds.username);
    filledFields++;
  }
  if (creds.password && primaryPwd) {
    setInputValueWithEvents(primaryPwd, creds.password);
    filledFields++;
  }

  if (filledFields === 0) {
    return { filled: false, filledFields: 0, reason: "no_matching_inputs" };
  }
  return { filled: true, filledFields };
}

export function fillTotpInDocument(doc: Document, rawCode: string, opts?: FillOptions): FillResult {
  if (!checkTopFrame(opts)) {
    return { filled: false, filledFields: 0, reason: "subframe_blocked" };
  }
  const cleanCode = rawCode.replace(/\s+/g, "");
  const inputs = ([...doc.querySelectorAll("input")] as HTMLInputElement[]).filter(isUsableInput);

  let best: HTMLInputElement | null = null;
  let bestScore = -1;
  for (const el of inputs) {
    const t = (el.type || "text").toLowerCase();
    if (!["text", "tel", "number"].includes(t)) continue;
    const ac = (el.getAttribute("autocomplete") || "").toLowerCase();
    const meta = `${el.name} ${el.id} ${el.placeholder} ${el.getAttribute("aria-label") || ""}`.toLowerCase();
    let score = -1;
    if (ac.includes("one-time-code")) score = 100;
    else if (/(totp|otp|2fa|mfa|auth[_-]?code|verify[_-]?code|验证码|动态码)/.test(meta)) score = 85;
    else if (el.maxLength === 6 || el.maxLength === 8) score = 50;
    if (score > bestScore) {
      bestScore = score;
      best = el;
    }
  }

  if (!best) {
    return { filled: false, filledFields: 0, reason: "no_matching_inputs" };
  }
  setInputValueWithEvents(best, cleanCode);
  return { filled: true, filledFields: 1 };
}

export function extractLoginCredentialsFromForm(
  form: ParentNode
): { username: string; password: string } | null {
  const pwdInputs = ([...form.querySelectorAll('input[type="password"]')] as HTMLInputElement[]).filter(
    (el) => !el.disabled && el.value.trim().length > 0
  );
  if (pwdInputs.length === 0) return null;
  // 若存在当前密码 + 新密码（改密码场景），优先取最后一个非空密码框
  const pwdEl = pwdInputs[pwdInputs.length - 1]!;
  const userEl = findUsernameInputNearPassword(form, pwdInputs[0]!);
  const username = userEl?.value.trim() ?? "";
  const password = pwdEl.value;
  if (!password) return null;
  return { username, password };
}
