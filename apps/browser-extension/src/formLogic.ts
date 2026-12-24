// 浏览器插件内容脚本的表单识别、填充与提交捕获纯逻辑（与 Chrome runtime 解耦以便单元测试）

export interface FillCredentialsPayload {
  username?: string | null;
  password?: string | null;
}

export interface FillOptions {
  isTopFrame?: boolean;
  /** 用户正在用的输入框；有它就只填它所在的那个表单 */
  anchor?: HTMLInputElement | null;
  /** 只填 anchor 那一组；它不见了就不填，不去找别的框 */
  strict?: boolean;
}

export interface FillResult {
  filled: boolean;
  filledFields: number;
  reason?: "subframe_blocked" | "no_matching_inputs" | "origin_mismatch";
  /** 填新密码时，同一表单里已经写好的用户名 */
  username?: string;
}

export interface CapturedLogin {
  username: string;
  password: string;
  /** 改密码页里的旧密码 */
  currentPassword?: string;
}

/**
 * 点中的输入框是哪一种；决定列表里放什么。
 * `new-or-login`：只有一个密码框却标着“新密码”。很多登录页也这么写（为了不让浏览器自动填），
 * 所以强密码和已有账号都给。
 */
export type FieldPurpose = "login" | "username" | "new-password" | "new-or-login" | "totp";

/**
 * 填充前核对当前文档的来源：必须是 http(s) 页面，且与查匹配时的来源完全一致
 * （防止标签页跳到别的网站、或 data:/file:/javascript: 页面接到密码）。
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
 * 防 http 降级：当前页面是 http（非本机回环）时，只有条目里明确存了同主机的 http:// 网址
 * （agent 给出的 `http_ok`）才允许填密码。
 */
export function pageAllowsPassword(pageUrl: string, httpOk: boolean | undefined): boolean {
  let page: URL;
  try {
    page = new URL(pageUrl);
  } catch {
    return false;
  }
  if (page.protocol === "https:") return true;
  if (page.protocol !== "http:") return false;
  return isLoopbackHost(page.hostname) || httpOk === true;
}

function checkTopFrame(opts?: FillOptions): boolean {
  if (opts?.isTopFrame !== undefined) return opts.isTopFrame;
  try {
    return window.top === window.self;
  } catch {
    return false;
  }
}

// ---------------------------------------------------------------------------
// 输入框的基本判断
// ---------------------------------------------------------------------------

/** 尺寸正常，却用透明、滤镜或裁剪藏了起来。 */
function isDisguised(el: Element, view: Window): boolean {
  let opacity = 1;
  for (let n: Element | null = el; n; n = n.parentElement ?? ((n.getRootNode() as ShadowRoot).host ?? null)) {
    const cs = view.getComputedStyle(n);
    opacity *= Number(cs.opacity || 1);
    for (const [, v, pct] of (cs.filter || "").matchAll(/opacity\(([\d.]+)(%?)\)/g)) {
      opacity *= Number(v) / (pct ? 100 : 1);
    }
    if (opacity < 0.1) return true;
    const clip = cs.clipPath || "";
    if (/^(circle|ellipse)\(0(px|%)?[ )]/.test(clip)) return true;
    const inset = /^inset\(([^)]*)\)/.exec(clip);
    if (inset) {
      const sides = inset[1]!.split(" round ")[0]!.trim().split(/\s+/);
      const at = (i: number) => sides[i] ?? sides[i - 2] ?? sides[0]!;
      const pct = (s: string) => (s.endsWith("%") ? parseFloat(s) : 0);
      if (pct(at(0)) + pct(at(2)) >= 95 || pct(at(1)) + pct(at(3)) >= 95) return true;
    }
  }
  return false;
}

/** 用户看得见。看不见的框不填：可能是没激活的表单，也可能是网页藏起来偷密码的。 */
export function isVisible(el: Element): boolean {
  const win = el.ownerDocument.defaultView;
  if (win && isDisguised(el, win)) return false;
  if (typeof el.checkVisibility === "function") {
    if (!el.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return false;
    const r = el.getBoundingClientRect();
    return r.width >= 8 && r.height >= 8 && r.right + window.scrollX > 0 && r.bottom + window.scrollY > 0;
  }
  const view = el.ownerDocument.defaultView;
  if (!view) return false;
  if (view.getComputedStyle(el).visibility === "hidden") return false;
  for (let n: Element | null = el; n; n = n.parentElement) {
    const cs = view.getComputedStyle(n);
    if (cs.display === "none" || cs.opacity === "0") return false;
  }
  return true;
}

function isUsableInput(el: HTMLInputElement): boolean {
  if (el.disabled || el.readOnly) return false;
  if (["hidden", "submit", "button", "image", "reset"].includes(el.type)) return false;
  if (el.getAttribute("aria-hidden") === "true") return false;
  return isVisible(el);
}

function allInputs(root: ParentNode): HTMLInputElement[] {
  return [...root.querySelectorAll("input")];
}

function usablePasswords(root: ParentNode): HTMLInputElement[] {
  return allInputs(root).filter((el) => el.type === "password" && isUsableInput(el));
}

/** 名称、编号、提示文字、label 合在一起，用来猜用途。 */
function metaOf(el: HTMLInputElement): string {
  const labels = [...(el.labels ?? [])].map((l) => (l.textContent ?? "").trim().slice(0, 40)).join(" ");
  return `${el.name} ${el.id} ${el.placeholder} ${el.getAttribute("aria-label") ?? ""} ${labels}`.toLowerCase();
}

function autocompleteOf(el: HTMLInputElement): string {
  return (el.getAttribute("autocomplete") ?? "").toLowerCase();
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

const CODE_HINT = /(otp|totp|2fa|mfa|captcha|verif|验证码|校验码|动态码|动态口令)/;
const SEARCH_HINT = /(search|query|keyword|搜索|查询|(^|\s)(q|kw|wd|s)(\s|$))/;

/** -1 = 不可能是用户名；20 = 普通文本框；≥70 = 有明确的用户名特征。 */
function scoreUsernameInput(el: HTMLInputElement): number {
  if (!isUsableInput(el)) return -1;
  const t = (el.type || "text").toLowerCase();
  if (!["text", "email", "tel"].includes(t)) return -1;
  if (el.getAttribute("role") === "searchbox") return -1;

  const ac = autocompleteOf(el);
  if (ac.includes("one-time-code")) return -1;
  if (ac.includes("username") || ac.includes("email")) return 100;

  const meta = metaOf(el);
  if (CODE_HINT.test(meta) || SEARCH_HINT.test(meta)) return -1;
  if (/(user|login|account|email|mail|phone|mobile|identifier|账号|帐号|账户|用户名|邮箱|手机|工号|学号)/.test(meta)) return 80;
  if (t === "email") return 70;
  return 20;
}

const STRONG_USERNAME = 70;

// ---------------------------------------------------------------------------
// 一组相关的输入框：同一个 form；没有 form 就取同时包住用户名和密码的最近一层
// ---------------------------------------------------------------------------

function isWholePage(root: ParentNode): boolean {
  return !(root instanceof Element) || root === root.ownerDocument.body;
}

export function groupOf(el: HTMLInputElement): ParentNode {
  if (el.form) return el.form;
  for (let n = el.parentElement; n && n !== el.ownerDocument.body; n = n.parentElement) {
    if (usablePasswords(n).length > 0 && allInputs(n).some((i) => scoreUsernameInput(i) >= 0)) return n;
  }
  return el.getRootNode() as Document | ShadowRoot;
}

function findUsername(root: ParentNode, pwd: HTMLInputElement | null): HTMLInputElement | null {
  const inputs = allInputs(root);
  const at = pwd ? inputs.indexOf(pwd) : -1;
  // 离密码框最近的优先，所以倒着找
  const before = (at >= 0 ? inputs.slice(0, at) : inputs).reverse();
  // 范围是整个页面时，普通文本框不可信
  const least = pwd && !isWholePage(root) ? 20 : STRONG_USERNAME;
  let best: HTMLInputElement | null = null;
  let bestScore = least - 1;
  for (const cand of before) {
    // 别的表单里的框（订阅邮箱之类）不属于这次登录
    if (isWholePage(root) && cand.form && cand.form !== pwd?.form && pwd) continue;
    const sc = scoreUsernameInput(cand);
    if (sc > bestScore) {
      bestScore = sc;
      best = cand;
    }
  }
  if (best || !pwd || isWholePage(root)) return best;
  // 少数网站把用户名放在 form 外面
  const outside = allInputs(pwd.getRootNode() as Document | ShadowRoot).filter((i) => !i.form);
  return outside.reverse().find((i) => scoreUsernameInput(i) >= STRONG_USERNAME) ?? null;
}

type PasswordRole = "current" | "new";

const CURRENT_HINT = /(current|old|exist|original|origin|原密码|原始密码|旧密码|当前密码|现密码|现用密码)/;
const CONFIRM_HINT = /(confirm|repeat|again|retype|re[-_ ]?(enter|type|pass|pwd)|verify|password2|pwd2|确认|再次|重复|再输)/;
const NEW_HINT = /((^|[^a-z])new|new[-_ ]?(pass|pwd|password)|新密码|设置密码|创建密码)/;

/** 分出“当前密码”和“新密码（含确认）”。 */
function passwordRoles(pwds: HTMLInputElement[]): Map<HTMLInputElement, PasswordRole> {
  const roles = new Map<HTMLInputElement, PasswordRole>();
  let explicitNew = false;
  let onlyConfirm = true;
  for (const el of pwds) {
    const ac = autocompleteOf(el);
    const meta = metaOf(el);
    if (ac.includes("current-password") || (!ac.includes("new-password") && CURRENT_HINT.test(meta))) {
      roles.set(el, "current");
    } else if (ac.includes("new-password") || NEW_HINT.test(meta) || CONFIRM_HINT.test(meta)) {
      roles.set(el, "new");
      explicitNew = true;
      if (!CONFIRM_HINT.test(meta)) onlyConfirm = false;
    }
  }
  const unknown = pwds.filter((el) => !roles.has(el));
  const hasCurrent = [...roles.values()].includes("current");
  unknown.forEach((el, i) => {
    let role: PasswordRole;
    if (pwds.length === 1) role = "current";
    else if (hasCurrent || i > 0) role = "new";
    // 第一个没标记：三个框，或后面明确写着“新密码”，它就是旧密码；只有“确认密码”则是注册
    else role = pwds.length >= 3 || (explicitNew && !onlyConfirm) ? "current" : "new";
    roles.set(el, role);
  });
  return roles;
}

// ---------------------------------------------------------------------------
// 点中的输入框是什么
// ---------------------------------------------------------------------------

const LOGIN_HINT = /(log[-_ ]?[io]n|sign[-_ ]?in|sso|passport|登\s*录|登\s*陆|登\s*入)/i;
const SUBSCRIBE_HINT = /(subscri|newsletter|订阅)/i;

/** 只有用户名、没有密码框时，看这是不是分步登录的第一步。 */
function looksLikeLoginStep(root: ParentNode, el: HTMLInputElement): boolean {
  if (/(^|\s)(username|webauthn)(\s|$)/.test(autocompleteOf(el))) return true;
  const texts = allInputs(root).filter((i) => ["text", "email", "tel"].includes(i.type) && isUsableInput(i));
  if (texts.length > 2) return false;
  const doc = el.ownerDocument;
  const form = el.form;
  const formMeta = form
    ? `${form.getAttribute("id") ?? ""} ${form.getAttribute("name") ?? ""} ${form.className} ${form.getAttribute("action") ?? ""}`
    : "";
  const buttons = [...root.querySelectorAll("button, input[type=submit]")]
    .slice(0, 6)
    .map((b) => (b.textContent || (b as HTMLInputElement).value || "").trim().slice(0, 20))
    .join(" ");
  if (SUBSCRIBE_HINT.test(`${formMeta} ${metaOf(el)} ${buttons}`)) return false;
  return LOGIN_HINT.test(`${formMeta} ${buttons} ${doc.title} ${doc.location?.pathname ?? ""}`);
}

function isTotpField(el: HTMLInputElement): boolean {
  if (!["text", "tel", "number", "password"].includes(el.type)) return false;
  if (autocompleteOf(el).includes("one-time-code")) return true;
  if (el.type === "password") return false;
  const meta = metaOf(el);
  if (/(captcha|图形|图片|图像|短信|手机|邮箱|邮件|sms|email)/.test(meta)) return false;
  if (/(otp|2fa|mfa|authenticator|two[-_ ]?factor|动态码|动态口令|两步|二次验证|身份验证器)/.test(meta)) return true;
  // 只写“验证码”的，和密码框在一起多半是图片验证码
  return /(验证码|校验码|verification[-_ ]?code|auth[-_ ]?code)/.test(meta) && usablePasswords(groupOf(el)).length === 0;
}

export function classifyField(el: Element): FieldPurpose | null {
  if (!(el instanceof HTMLInputElement) || !isUsableInput(el)) return null;
  if (isTotpField(el)) return "totp";
  const root = groupOf(el);
  const pwds = usablePasswords(root);
  if (el.type === "password") {
    if (passwordRoles(pwds.includes(el) ? pwds : [el]).get(el) !== "new") return "login";
    return pwds.length > 1 ? "new-password" : "new-or-login";
  }
  if (scoreUsernameInput(el) < 0) return null;
  if (pwds.length > 0) {
    if (findUsername(root, pwds[0]!) !== el) return null;
    // 注册表单的用户名框里弹已有账号没有意义
    const signup = pwds.length > 1 && [...passwordRoles(pwds).values()].every((r) => r === "new");
    return signup ? null : "login";
  }
  return scoreUsernameInput(el) >= STRONG_USERNAME && looksLikeLoginStep(root, el) ? "username" : null;
}

// ---------------------------------------------------------------------------
// 填充
// ---------------------------------------------------------------------------

function anchorOf(doc: Document, opts?: FillOptions): HTMLInputElement | null {
  const a = opts?.anchor;
  return a && a.isConnected && a.ownerDocument === doc && isUsableInput(a) ? a : null;
}

const NOTHING: FillResult = { filled: false, filledFields: 0, reason: "no_matching_inputs" };
const SUBFRAME: FillResult = { filled: false, filledFields: 0, reason: "subframe_blocked" };

/** 要填旧密码的那个框：先找不是“新密码”的。 */
export function findLoginPassword(root: ParentNode): HTMLInputElement | null {
  const pwds = usablePasswords(root);
  const byGroup = new Map<ParentNode, HTMLInputElement[]>();
  for (const p of pwds) {
    const g = groupOf(p);
    byGroup.set(g, [...(byGroup.get(g) ?? []), p]);
  }
  for (const group of byGroup.values()) {
    const roles = passwordRoles(group);
    const cur = group.find((p) => roles.get(p) === "current");
    if (cur) return cur;
  }
  return pwds[0] ?? null;
}

/** 分步登录第二步要填的框：页面上只有一个看得见的登录密码框时才认，有两个就等用户自己选。 */
export function soleLoginPassword(doc: Document): HTMLInputElement | null {
  // 只有一个密码框也要看用途：可能是新密码，也可能是用密码框输验证码
  const pwds = usablePasswords(doc);
  const current = [...new Set(pwds.map(groupOf))].flatMap((g) => {
    const mine = pwds.filter((p) => groupOf(p) === g);
    const roles = passwordRoles(mine);
    return mine.filter((p) => roles.get(p) === "current" && !isTotpField(p) && !CODE_HINT.test(metaOf(p)));
  });
  return current.length === 1 ? current[0]! : null;
}

/** 快捷键要打开列表的框：光标所在的，否则页面上第一个登录框，再否则任何能弹列表的框。 */
export function findMenuField(doc: Document): HTMLInputElement | null {
  let active = doc.activeElement;
  while (active?.shadowRoot?.activeElement) active = active.shadowRoot.activeElement;
  if (active && classifyField(active)) return active as HTMLInputElement;
  const found = allInputs(doc).filter((el) => classifyField(el) !== null);
  return found.find((el) => ["login", "username"].includes(classifyField(el)!)) ?? found[0] ?? null;
}

export function fillCredentialsInDocument(
  doc: Document,
  creds: FillCredentialsPayload,
  opts?: FillOptions
): FillResult {
  if (!checkTopFrame(opts)) return SUBFRAME;
  const anchor = anchorOf(doc, opts);
  if (opts?.strict && !anchor) return NOTHING;
  const pwd = findLoginPassword(anchor ? groupOf(anchor) : doc);
  const scope = anchor ? groupOf(anchor) : pwd ? groupOf(pwd) : doc;
  const user = findUsername(scope, pwd) ?? (anchor && anchor.type !== "password" ? anchor : null);

  let filledFields = 0;
  if (creds.username && user) {
    setInputValueWithEvents(user, creds.username);
    filledFields++;
  }
  if (creds.password && pwd) {
    setInputValueWithEvents(pwd, creds.password);
    filledFields++;
  }
  return filledFields === 0 ? NOTHING : { filled: true, filledFields };
}

/** 注册、改密码：新密码和确认密码一起填，绝不动“当前密码”。只有一个密码框时填那一个。 */
export function fillNewPasswordInDocument(doc: Document, password: string, opts?: FillOptions): FillResult {
  if (!checkTopFrame(opts)) return SUBFRAME;
  const anchor = anchorOf(doc, opts);
  const groups = anchor ? [groupOf(anchor)] : [...new Set(usablePasswords(doc).map(groupOf))];
  const plans = groups.map((g) => {
    const pwds = usablePasswords(g);
    const roles = passwordRoles(pwds);
    return { group: g, pwds, fresh: pwds.filter((p) => roles.get(p) === "new") };
  });
  const plan = plans.find((p) => p.fresh.length > 0) ?? plans.find((p) => p.pwds.length === 1);
  if (!plan) return NOTHING;
  const targets = plan.fresh.length > 0 ? plan.fresh : plan.pwds;
  for (const t of targets) setInputValueWithEvents(t, password);
  return {
    filled: true,
    filledFields: targets.length,
    username: findUsername(plan.group, plan.pwds[0]!)?.value.trim() ?? ""
  };
}

export function fillTotpInDocument(doc: Document, rawCode: string, opts?: FillOptions): FillResult {
  if (!checkTopFrame(opts)) return SUBFRAME;
  const cleanCode = rawCode.replace(/\s+/g, "");
  let best = anchorOf(doc, opts);
  let bestScore = best ? Infinity : -1;
  for (const el of allInputs(doc).filter(isUsableInput)) {
    if (!["text", "tel", "number"].includes(el.type)) continue;
    let score = -1;
    if (autocompleteOf(el).includes("one-time-code")) score = 100;
    else if (/(totp|otp|2fa|mfa|auth[_-]?code|verify[_-]?code|验证码|动态码)/.test(metaOf(el))) score = 85;
    else if (el.maxLength === 6 || el.maxLength === 8) score = 50;
    if (score > bestScore) {
      bestScore = score;
      best = el;
    }
  }
  if (!best) return NOTHING;
  setInputValueWithEvents(best, cleanCode);
  return { filled: true, filledFields: 1 };
}

// ---------------------------------------------------------------------------
// 抓取用户提交的登录
// ---------------------------------------------------------------------------

/** 读出一组输入框里用户写好的账号密码；没写密码、或两次新密码不一致时返回 null。 */
export function extractLoginCredentials(root: ParentNode): CapturedLogin | null {
  const typed = allInputs(root).filter((el) => el.type === "password" && !el.disabled && el.value.trim().length > 0);
  const visible = typed.filter(isVisible);
  const pwds = visible.length > 0 ? visible : typed;
  if (pwds.length === 0) return null;

  const roles = passwordRoles(pwds);
  let current = pwds.find((p) => roles.get(p) === "current");
  let fresh = pwds.filter((p) => roles.get(p) === "new");
  if (!current && fresh.length === 2 && fresh[0]!.value !== fresh[1]!.value) {
    if (fresh.some((p) => autocompleteOf(p) || CONFIRM_HINT.test(metaOf(p)))) return null;
    [current, fresh] = [fresh[0], [fresh[1]!]];
  }
  if (fresh.some((p) => p.value !== fresh[0]!.value)) return null;

  const hiddenUser = () =>
    allInputs(root).find((el) => autocompleteOf(el).includes("username") && el.type !== "password" && el.value.trim());
  const username = (findUsername(root, pwds[0]!)?.value.trim() || hiddenUser()?.value.trim()) ?? "";
  if (fresh.length === 0) return { username, password: current!.value };
  return {
    username,
    password: fresh[0]!.value,
    ...(current ? { currentPassword: current.value } : {})
  };
}

/** 分步登录第一步：没有密码框时用户写好的用户名。 */
export function extractUsernameStep(el: HTMLInputElement): string {
  return classifyField(el) === "username" ? el.value.trim() : "";
}

/** 页面上写了密码的那一组输入框（没有就返回 null）。 */
export function filledLoginGroup(doc: Document): { group: ParentNode; password: HTMLInputElement } | null {
  const active = doc.activeElement;
  const typed = allInputs(doc).filter((el) => el.type === "password" && el.value.length > 0 && isUsableInput(el));
  const password = typed.find((el) => el === active) ?? typed[0];
  return password ? { group: groupOf(password), password } : null;
}

const SUBMIT_TEXT =
  /(登录|登陆|登入|注册|提交|继续|下一步|确认|确定|保存|修改|更新|重置|login|logon|signin|signup|register|submit|continue|next|save|update|change|confirm|reset|create)/i;
const NOT_SUBMIT_TEXT = /(忘记|forgot|验证码|显示|隐藏|show|hide|扫码|二维码|qr|第三方|微信|with|help|帮助|去注册|没有账号)/i;

/** 点的是不是“登录 / 提交”这类按钮（很多单页网站不用标准的表单提交）。 */
export function isSubmitControl(target: Element): boolean {
  let n: Element | null = target;
  for (let i = 0; n && i < 4; i++, n = n.parentElement) {
    const type = (n.getAttribute("type") ?? "").toLowerCase();
    if ((n.tagName === "BUTTON" || n.tagName === "INPUT") && (type === "submit" || type === "image")) return true;
    // 点的是输入框，或者已经找到装着输入框的那层了：那层的文字是整个表单的，不是按钮的
    if (n.matches("input:not([type=button]), select, textarea") || n.querySelector("input:not([type=hidden]), select, textarea")) return false;
    const text = `${(n as HTMLInputElement).value ?? ""}${n.textContent ?? ""}${n.getAttribute("aria-label") ?? ""}`.replace(/\s+/g, "");
    if (text.length > 20) return false;
    if (NOT_SUBMIT_TEXT.test(text)) return false;
    if (SUBMIT_TEXT.test(text)) return true;
  }
  return false;
}
