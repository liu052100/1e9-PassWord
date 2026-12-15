import { describe, expect, it } from "vitest";
import {
  extractLoginCredentialsFromForm,
  fillCredentialsInDocument,
  fillTotpInDocument
} from "../formLogic";

describe("浏览器插件表单识别、自动填充与跨域 iframe 防护", () => {
  it("非顶层框架（跨域或子 iframe）一律拒绝自动填充", () => {
    document.body.innerHTML = `
      <form id="f">
        <input name="username" type="text" />
        <input name="password" type="password" />
      </form>
    `;
    const res = fillCredentialsInDocument(
      document,
      { username: "alice@example.org", password: "FakePassword123!" },
      { isTopFrame: false }
    );
    expect(res.filled).toBe(false);
    expect(res.reason).toBe("subframe_blocked");
    expect((document.querySelector('input[name="username"]') as HTMLInputElement).value).toBe("");
    expect((document.querySelector('input[name="password"]') as HTMLInputElement).value).toBe("");
  });

  it("在顶层框架识别常见用户名/邮箱 + 密码框并派发 input/change 事件", () => {
    document.body.innerHTML = `
      <form id="login-form">
        <input id="u" name="login_email" type="email" />
        <input id="p" name="user_pwd" type="password" />
      </form>
    `;
    let inputEvents = 0;
    let changeEvents = 0;
    document.getElementById("u")!.addEventListener("input", () => inputEvents++);
    document.getElementById("p")!.addEventListener("change", () => changeEvents++);

    const res = fillCredentialsInDocument(
      document,
      { username: "dev_lin@example.org", password: "Demo!Gh_7731*Crystal#FakePwd" },
      { isTopFrame: true }
    );
    expect(res.filled).toBe(true);
    expect((document.getElementById("u") as HTMLInputElement).value).toBe("dev_lin@example.org");
    expect((document.getElementById("p") as HTMLInputElement).value).toBe("Demo!Gh_7731*Crystal#FakePwd");
    expect(inputEvents).toBeGreaterThanOrEqual(1);
    expect(changeEvents).toBeGreaterThanOrEqual(1);
  });

  it("识别 TOTP / 一次性验证码输入框并填入无空格数字码", () => {
    document.body.innerHTML = `
      <form>
        <input id="otp" autocomplete="one-time-code" placeholder="输入 6 位验证码" type="text" />
      </form>
    `;
    const res = fillTotpInDocument(document, "739 204", { isTopFrame: true });
    expect(res.filled).toBe(true);
    expect((document.getElementById("otp") as HTMLInputElement).value).toBe("739204");
  });

  it("从提交的登录表单提取账号与密码用于 save_login 提示", () => {
    document.body.innerHTML = `
      <form id="f">
        <input name="account" type="text" value="new_user@example.org" />
        <input name="password" type="password" value="NewFakePass#2026" />
      </form>
    `;
    const form = document.getElementById("f") as HTMLFormElement;
    const extracted = extractLoginCredentialsFromForm(form);
    expect(extracted).toEqual({
      username: "new_user@example.org",
      password: "NewFakePass#2026"
    });
  });
});
