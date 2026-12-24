import { beforeEach, describe, expect, it } from "vitest";
import {
  classifyField,
  extractLoginCredentials,
  fillCredentialsInDocument,
  fillNewPasswordInDocument,
  fillTotpInDocument,
  findMenuField,
  isSubmitControl,
  pageAllowsPassword,
  soleLoginPassword
} from "../formLogic";

const TOP = { isTopFrame: true };
const CREDS = { username: "fake-user", password: "fake-pass" };
const el = (id: string) => document.getElementById(id) as HTMLInputElement;
const values = () =>
  Object.fromEntries([...document.querySelectorAll("input")].map((i) => [i.id, i.value]).filter(([, v]) => v));

function page(html: string, title = "") {
  document.title = title;
  document.body.innerHTML = html;
}

beforeEach(() => page(""));

describe("填账号密码：只填真正的登录框", () => {
  it("跳过隐藏的登录表单，填看得见的那个", () => {
    page(`
      <form style="display:none"><input id="hu" name="user"><input id="hp" type="password"></form>
      <div style="visibility:hidden"><input id="vp" type="password"></div>
      <form><input id="u" name="user"><input id="p" type="password"></form>`);
    expect(fillCredentialsInDocument(document, CREDS, TOP).filled).toBe(true);
    expect(values()).toEqual({ u: "fake-user", p: "fake-pass" });
  });

  it("用户名不会填进搜索框或别的表单", () => {
    page(`<input id="q" type="search" name="q"><input id="kw" name="keyword" placeholder="搜索">
      <form><input id="nl" type="email" name="newsletter_email"></form>
      <form><input id="p" type="password"></form>`);
    expect(fillCredentialsInDocument(document, CREDS, TOP).filledFields).toBe(1);
    expect(values()).toEqual({ p: "fake-pass" });
  });

  it("没有登录框的页面什么也不填", () => {
    page(`<input id="q" type="search" name="q"><input id="note" name="note">`);
    expect(fillCredentialsInDocument(document, CREDS, TOP)).toMatchObject({ filled: false, reason: "no_matching_inputs" });
    expect(values()).toEqual({});
  });

  it("没有 form、没有命名的输入框也能认出密码前面那个是用户名", () => {
    page(`<header><input id="other"></header><div><div><input id="u"></div><div><input id="p" type="password"></div></div>`);
    fillCredentialsInDocument(document, CREDS, TOP);
    expect(values()).toEqual({ u: "fake-user", p: "fake-pass" });
  });

  it("页面上有两个登录表单时，填当前点的那个", () => {
    page(`<form><input id="u1" name="user"><input id="p1" type="password"></form>
      <form><input id="u2" name="user"><input id="p2" type="password"></form>`);
    fillCredentialsInDocument(document, CREDS, { ...TOP, anchor: el("p2") });
    expect(values()).toEqual({ u2: "fake-user", p2: "fake-pass" });
  });

  it("改密码页只把旧密码填进“当前密码”", () => {
    page(`<form><input id="cur" type="password" name="old_password"><input id="n1" type="password" name="new_password">
      <input id="n2" type="password" name="confirm"></form>`);
    fillCredentialsInDocument(document, { password: "fake-pass" }, TOP);
    expect(values()).toEqual({ cur: "fake-pass" });
  });
});

describe("填新密码：注册和改密码页", () => {
  it("注册页的密码和确认密码都填", () => {
    page(`<form><input id="u" name="email"><input id="a" type="password"><input id="b" type="password"></form>`);
    el("u").value = "me@demo.test";
    expect(fillNewPasswordInDocument(document, "gen", TOP)).toMatchObject({ filled: true, username: "me@demo.test" });
    expect(values()).toEqual({ u: "me@demo.test", a: "gen", b: "gen" });
  });

  it.each([
    ["有 autocomplete", "autocomplete=current-password", "autocomplete=new-password", ""],
    ["靠名称", "name=oldPwd", "name=newPwd", "name=rePassword"],
    ["靠提示文字", "placeholder=原密码", "placeholder=新密码", "placeholder=再次输入新密码"],
    ["都没有标记", "", "", ""]
  ])("改密码页不动当前密码框（%s）", (_n, a, b, c) => {
    page(`<form><input id="cur" type="password" ${a}><input id="n1" type="password" ${b}><input id="n2" type="password" ${c}></form>`);
    fillNewPasswordInDocument(document, "gen", TOP);
    expect(values()).toEqual({ n1: "gen", n2: "gen" });
  });

  it("靠 label 文字也能区分旧密码和新密码", () => {
    page(`<form><label for="cur">旧密码</label><input id="cur" type="password"><label for="n1">新密码</label><input id="n1" type="password"></form>`);
    fillNewPasswordInDocument(document, "gen", TOP);
    expect(values()).toEqual({ n1: "gen" });
  });
});

describe("识别点中的输入框", () => {
  const kinds = () =>
    Object.fromEntries([...document.querySelectorAll("input")].map((i) => [i.id, classifyField(i)]));

  it("登录表单的用户名和密码；其他输入框不弹", () => {
    page(`<input id="q" name="q"><form><input id="u" name="account"><input id="p" type="password">
      <input id="cap" name="captcha" placeholder="图形验证码"><input id="rem" type="checkbox"></form>
      <form><input id="nl" type="email" name="subscribe_email"></form>`);
    expect(kinds()).toEqual({ q: null, u: "login", p: "login", cap: null, rem: null, nl: null });
  });

  it("登录表单里的“验证码”多半是图片或短信验证码，不当成一次性验证码", () => {
    page(`<form><input id="u" name="user"><input id="p" type="password"><input id="c" placeholder="验证码"></form>`);
    expect(kinds().c).toBeNull();
    page(`<form><input id="c" placeholder="验证码"></form><form><input id="s" placeholder="短信验证码"></form>
      <form><input id="o" name="otp"></form><form><input id="a" autocomplete="one-time-code"></form>`);
    expect(kinds()).toEqual({ c: "totp", s: null, o: "totp", a: "totp" });
  });

  it("分两步登录的第一步只有用户名", () => {
    page(`<form id="login-form"><input id="u" type="email" name="identifier"><button>下一步</button></form>`);
    expect(kinds().u).toBe("username");
    page(`<form><input id="u" type="email" name="email"><button>发送</button></form>`, "联系我们");
    expect(kinds().u).toBeNull();
  });

  it("注册和改密码页", () => {
    page(`<form><input id="u" name="email"><input id="a" type="password"><input id="b" type="password" name="confirm"></form>`);
    expect(kinds()).toEqual({ u: null, a: "new-password", b: "new-password" });
    page(`<form><input id="c" type="password" autocomplete="current-password"><input id="n" type="password" autocomplete="new-password"></form>`);
    expect(kinds()).toEqual({ c: "login", n: "new-password" });
    // 只有一个框却写着 new-password：可能是注册，也可能是不想被自动填的登录页
    page(`<form><input id="u" name="user"><input id="p" type="password" autocomplete="new-password"></form>`);
    expect(kinds()).toEqual({ u: "login", p: "new-or-login" });
  });

  it("看不见的、禁用的不算", () => {
    page(`<form style="display:none"><input id="p" type="password"></form><input id="d" type="password" disabled>`);
    expect(kinds()).toEqual({ p: null, d: null });
  });
});

describe("抓取提交的登录", () => {
  it("改密码：取新密码，并带上旧密码用来认账号", () => {
    page(`<form id="f"><input type="password" name="old" value="fake-old"><input type="password" name="new" value="fake-new">
      <input type="password" name="confirm" value="fake-new"></form>`);
    expect(extractLoginCredentials(el("f"))).toEqual({ username: "", password: "fake-new", currentPassword: "fake-old" });
  });

  it("两次新密码不一致就不抓", () => {
    page(`<form id="f"><input name="email" value="a@demo.test"><input type="password" name="password" value="x1"><input type="password" name="confirm" value="x2"></form>`);
    expect(extractLoginCredentials(el("f"))).toBeNull();
  });

  it("两个都没标记且值不同：按旧密码和新密码处理", () => {
    page(`<form id="f"><input type="password" value="fake-old"><input type="password" value="fake-new"></form>`);
    expect(extractLoginCredentials(el("f"))).toMatchObject({ password: "fake-new", currentPassword: "fake-old" });
  });

  it("第二步的隐藏用户名框也能带出用户名", () => {
    page(`<form id="f"><input autocomplete="username" value="me@demo.test" style="display:none"><input type="password" value="fake"></form>`);
    expect(extractLoginCredentials(el("f"))).toEqual({ username: "me@demo.test", password: "fake" });
  });

  it("认得出登录按钮，不把“忘记密码”“显示密码”当成登录", () => {
    page(`<div id="a"><span>登 录</span></div><button id="b" type="button">Sign in</button><a id="c">忘记密码？</a>
      <button id="d" type="button">显示密码</button><button id="e" type="button">获取验证码</button><input id="f" type="submit" value="Go">`);
    expect(["a", "b", "c", "d", "e", "f"].map((id) => isSubmitControl(el(id)))).toEqual([true, true, false, false, false, true]);
    expect(isSubmitControl(document.querySelector("#a span")!)).toBe(true);
  });

  it("点输入框和表单空白处不算提交，哪怕表单里的字很少", () => {
    page(`<form id="f"><h2 id="h">登录</h2><div id="row"><input id="u" value="admin"><input id="p" type="password" value="x"></div>
      <label id="l"><input id="c" type="checkbox">记住</label><button id="go">Sign in</button></form>`);
    expect(["f", "row", "u", "p", "c", "l"].map((id) => isSubmitControl(el(id)))).toEqual(Array(6).fill(false));
    expect(isSubmitControl(el("go"))).toBe(true);
  });
});

describe("填验证码", () => {
  it("优先填当前点的框", () => {
    page(`<input id="x" name="otp"><input id="y" name="code2" placeholder="验证码">`);
    fillTotpInDocument(document, "123 456", { ...TOP, anchor: el("y") });
    expect(values()).toEqual({ y: "123456" });
  });
});

describe("未加密页面", () => {
  it("只有条目明确存了同主机 http 网址才允许填密码", () => {
    expect(pageAllowsPassword("https://github.com/login", false)).toBe(true);
    expect(pageAllowsPassword("http://192.0.2.10:8080/", false)).toBe(false);
    expect(pageAllowsPassword("http://192.0.2.10:8080/", undefined)).toBe(false);
    expect(pageAllowsPassword("http://192.0.2.10:8080/", true)).toBe(true);
    expect(pageAllowsPassword("http://localhost:3000/", false)).toBe(true);
    expect(pageAllowsPassword("javascript:alert(1)", true)).toBe(false);
  });
});

describe("藏起来的输入框不填", () => {
  for (const style of [
    "opacity:0.01",
    "filter:opacity(0)",
    "filter:blur(1px) opacity(2%)",
    "clip-path:inset(50%)",
    "clip-path:inset(0 100% 0 0)",
    "clip-path:circle(0px at 50% 50%)"
  ]) {
    it(style, () => {
      page(`<form><input id="u" name="username"><div style="${style}"><input id="p" type="password"></div></form>`);
      fillCredentialsInDocument(document, CREDS, TOP);
      expect(values().p).toBeUndefined();
    });
  }

  it("普通的圆角裁剪、半透明不受影响", () => {
    page(`<form style="opacity:.9;clip-path:inset(0 round 8px)"><input id="u" name="username"><input id="p" type="password"></form>`);
    fillCredentialsInDocument(document, CREDS, TOP);
    expect(values()).toEqual({ u: "fake-user", p: "fake-pass" });
  });
});

describe("分步登录第二步", () => {
  it("只有一个登录密码框时才接着填；分不清就等用户选", () => {
    page(`<form><input id="p" type="password"></form>`);
    expect(soleLoginPassword(document)).toBe(el("p"));
    page(`<form><input id="p" type="password"></form><form><input id="q" type="password"></form>`);
    expect(soleLoginPassword(document)).toBeNull();
    // 旁边是注册表单，不会混淆
    page(`<form><input id="p" type="password"></form>
      <form><input id="a" type="password" autocomplete="new-password"><input id="b" type="password" autocomplete="new-password"></form>`);
    expect(soleLoginPassword(document)).toBe(el("p"));
    // 只有一个框，但它不是登录密码：新密码、确认密码、验证码
    for (const attrs of [`autocomplete="new-password"`, `name="confirm_password"`, `autocomplete="one-time-code"`, `name="otp"`]) {
      page(`<form><input id="p" type="password" ${attrs}></form>`);
      expect(soleLoginPassword(document), attrs).toBeNull();
    }
  });

  it("等到的框不见了就不填，不去找别的框", () => {
    page(`<form><input id="p" type="password"></form><form><input id="q" type="password"></form>`);
    const gone = el("p");
    gone.remove();
    expect(fillCredentialsInDocument(document, CREDS, { ...TOP, anchor: gone, strict: true }).filled).toBe(false);
    expect(values()).toEqual({});
  });
});

describe("快捷键要打开的框", () => {
  it("光标所在的登录框优先，否则找页面上的登录框，都没有就返回空", () => {
    page(`<input id="s" name="q"><form><input id="u" name="username"><input id="p" type="password"></form>`);
    expect(findMenuField(document)).toBe(el("u"));
    el("p").focus();
    expect(findMenuField(document)).toBe(el("p"));
    page(`<input id="s" name="q">`);
    expect(findMenuField(document)).toBeNull();
  });
});
