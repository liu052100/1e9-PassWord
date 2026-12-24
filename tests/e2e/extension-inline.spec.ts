import { expect, test, type BrowserContext, type Page } from "@playwright/test";
import { clickInFrame, launchExtensionContext, menuFrame, saveFrame } from "./extensionContext";

const LOGIN = `<form id="f" onsubmit="event.preventDefault()">
  <input id="u" name="login" autocomplete="username"><input id="p" name="password" type="password">
  <button id="go">Sign in</button></form><input id="other" name="q">`;

let ctx: Awaited<ReturnType<typeof launchExtensionContext>>;

async function serve(context: BrowserContext, url: string, body: string, title = "Test") {
  await context.route(url, (r) =>
    r.fulfill({
      status: 200,
      contentType: "text/html; charset=utf-8",
      body: `<!doctype html><html><head><title>${title}</title><style>input{display:block;margin:12px;width:280px;height:32px}</style></head><body>${body}</body></html>`
    })
  );
}

const menuCount = (page: Page) => page.frames().filter((f) => f.url().endsWith("/menu.html")).length;

async function pick(page: Page, testId: string, index = 0) {
  await clickInFrame(page, (await menuFrame(page)).getByTestId(testId).nth(index));
}

async function login(page: Page, user: string, pass: string) {
  await page.locator("#u").fill(user);
  await page.locator("#p").fill(pass);
  await page.locator("#go").click();
}

async function resetMock(context: BrowserContext, extensionId: string, locked: boolean) {
  const p = await context.newPage();
  await p.goto(`chrome-extension://${extensionId}/popup.html`);
  await p.evaluate((l) => chrome.runtime.sendMessage({ type: "pw:test-reset-mock", locked: l, wakeSupported: true }), locked);
  await p.close();
}

test.beforeEach(async () => {
  ctx = await launchExtensionContext();
});
test.afterEach(async () => {
  await ctx.cleanup();
});

test("点进输入框弹出账号列表，选了才填；键盘也能选；网页拿不到列表内容", async () => {
  await serve(ctx.context, "https://github.com/**", LOGIN);
  const page = await ctx.context.newPage();
  await page.goto("https://github.com/login");

  // 网页用脚本聚焦不弹
  await page.evaluate(() => document.getElementById("u")!.focus());
  await page.waitForTimeout(400);
  expect(menuCount(page)).toBe(0);
  // 无关输入框不弹
  await page.locator("#other").click();
  await page.waitForTimeout(400);
  expect(menuCount(page)).toBe(0);

  await page.locator("#u").click();
  const menu = await menuFrame(page);
  await expect(menu.getByTestId("inline-menu-item")).toHaveCount(2);
  await expect(page.locator("#u")).toHaveValue("");
  await expect(page.locator("#u")).toBeFocused();
  const seen = await page.evaluate(() => {
    const host = document.getElementById("__1e9pw_field_menu_host__")!;
    return { shadow: host.shadowRoot, text: document.documentElement.outerHTML.includes("dev_lin"), frames: window.length };
  });
  expect(seen).toEqual({ shadow: null, text: false, frames: 0 });

  await pick(page, "inline-menu-item");
  await expect(page.locator("#u")).toHaveValue("dev_lin@example.org");
  await expect(page.locator("#p")).toHaveValue("Demo!Gh_7731*Crystal#FakePwd");
  await expect(page.locator("#p")).toBeFocused();
  await expect.poll(() => menuCount(page)).toBe(0);

  // 用密码库里的账号登录，不再问要不要保存
  await page.locator("#go").click();
  await page.waitForTimeout(700);
  await expect(page.getByTestId("pw-save-login-host")).toHaveCount(0);

  // 键盘：Tab 进来也弹，向下键进列表，Esc 收起并回到输入框；没进列表时回车不会选账号
  await page.goto("https://github.com/login");
  await page.keyboard.press("Tab");
  await menuFrame(page);
  await page.waitForTimeout(700);
  await page.keyboard.press("ArrowDown");
  const m2 = await menuFrame(page);
  await expect(m2.locator('[aria-selected="true"]')).toHaveCount(1);
  await page.keyboard.press("Escape");
  await expect.poll(() => menuCount(page)).toBe(0);
  await expect(page.locator("#u")).toBeFocused();
  await page.locator("#p").click();
  await menuFrame(page);
  await page.waitForTimeout(700);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(page.locator("#p")).toHaveValue("Demo!Gh_7731*Crystal#FakePwd");

  // 自己动手打字，列表让开
  await page.goto("https://github.com/login");
  await page.locator("#u").click();
  await menuFrame(page);
  await page.keyboard.type("me");
  await expect.poll(() => menuCount(page)).toBe(0);
});

test("列表变透明、被盖住时点了不算", async () => {
  await serve(ctx.context, "https://github.com/**", LOGIN);
  const page = await ctx.context.newPage();
  const attacks: Record<string, string> = {
    宿主透明: `document.getElementById("__1e9pw_field_menu_host__").style.setProperty("opacity","0.01","important")`,
    整页透明: `document.documentElement.style.opacity="0.01"; document.getElementById("__1e9pw_field_menu_host__").hidePopover()`,
    滤镜: `document.getElementById("__1e9pw_field_menu_host__").style.setProperty("filter","opacity(0.02)","important")`,
    上层盖住: `const d=document.createElement("div");d.setAttribute("popover","manual");d.style.cssText="position:fixed;inset:0;width:100vw;height:100vh;margin:0;border:0;background:#fff;pointer-events:none";document.body.append(d);d.showPopover()`,
    追着鼠标跑: `let n=0;setInterval(()=>{document.getElementById("u").style.marginLeft=(12+(n++%2)*6)+"px"},60)`
  };
  for (const [name, js] of Object.entries(attacks)) {
    await page.goto("https://github.com/login");
    await page.locator("#u").click();
    const menu = await menuFrame(page);
    await expect(menu.getByTestId("inline-menu-item").first()).toBeVisible();
    await page.waitForTimeout(600);
    const row = (await menu.getByTestId("inline-menu-item").first().boundingBox())!;
    await page.evaluate(js);
    await page.waitForTimeout(300);
    await page.mouse.click(row.x + 40, row.y + 20);
    await page.waitForTimeout(500);
    expect(await page.locator("#p").inputValue(), name).toBe("");
  }
  // 对照：没有遮挡时，同一个位置点得中
  await page.goto("https://github.com/login");
  await page.locator("#u").click();
  const first = (await menuFrame(page)).getByTestId("inline-menu-item").first();
  await expect(first).toBeVisible();
  await page.waitForTimeout(600);
  const row = (await first.boundingBox())!;
  await page.mouse.click(row.x + 40, row.y + 20);
  await expect(page.locator("#p")).toHaveValue("Demo!Gh_7731*Crystal#FakePwd");
});

test("列表让开输入框下方，不和浏览器自带的密码提示叠在一起", async () => {
  await serve(ctx.context, "https://github.com/**", `<div style="margin-top:300px">${LOGIN}</div>`);
  const page = await ctx.context.newPage();
  // 宽窗口放右侧，窄窗口放上方；都不碰输入框下面
  for (const width of [1280, 420]) {
    await page.setViewportSize({ width, height: 800 });
    await page.goto("https://github.com/login");
    await page.locator("#u").click();
    const menu = await menuFrame(page);
    await expect(menu.getByTestId("inline-menu-item")).toHaveCount(2);
    const input = (await page.locator("#u").boundingBox())!;
    const list = async () => (await menu.getByTestId("inline-menu").boundingBox())!;
    await expect.poll(async () => (await list()).height).toBeGreaterThan(90);
    const box = await list();
    expect(box.y + box.height).toBeLessThanOrEqual(input.y + input.height + 1);
    if (width === 1280) expect(box.x).toBeGreaterThan(input.x + input.width);
    else expect(box.y + box.height).toBeLessThanOrEqual(input.y);
    await pick(page, "inline-menu-item");
    await expect(page.locator("#p")).toHaveValue("Demo!Gh_7731*Crystal#FakePwd");
  }
});

test("保存提示和账号列表同时在页面上，两个都能点；浏览器自动填好后只点输入框不算登录", async () => {
  await serve(ctx.context, "https://github.com/**", `<form id="f" method="post"><h2>Login</h2>
    <input id="u" name="login" autocomplete="username" value="admin"><input id="p" name="password" type="password" value="Prefilled_1">
    <button id="go">Sign in</button></form>`);
  const page = await ctx.context.newPage();
  const banner = page.getByTestId("pw-save-login-host");
  await page.goto("https://github.com/login");
  await page.locator("#u").click();
  await menuFrame(page);
  await page.goto("https://github.com/login?again");
  await page.waitForTimeout(800);
  await expect(banner).toHaveCount(0);

  // 登录失败又回到登录页：提示还在，再点输入框弹出列表
  await page.locator("#go").click();
  const card = await saveFrame(page);
  await page.locator("#u").click();
  const menu = await menuFrame(page);
  await expect(menu.getByTestId("inline-menu-item")).toHaveCount(2);
  await page.waitForTimeout(1200);
  await expect(card.getByText("被网页内容挡住了")).toHaveCount(0);
  await expect(menu.getByText("被网页内容挡住了")).toHaveCount(0);
  await clickInFrame(page, card.getByTestId("save-confirm"));
  await expect(card.getByTestId("save-heading")).toHaveText("已保存");
});

test("窗口很矮、放不下整个列表时仍然能选", async () => {
  await serve(ctx.context, "https://github.com/**", LOGIN);
  const page = await ctx.context.newPage();
  await page.setViewportSize({ width: 500, height: 130 });
  await page.goto("https://github.com/login");
  await page.locator("#u").click();
  await pick(page, "inline-menu-item");
  await expect(page.locator("#p")).toHaveValue("Demo!Gh_7731*Crystal#FakePwd");
});

test("锁定时显示解锁，解锁后自动换成账号", async () => {
  await serve(ctx.context, "https://github.com/**", LOGIN);
  await resetMock(ctx.context, ctx.extensionId, true);
  const page = await ctx.context.newPage();
  await page.goto("https://github.com/login");
  await page.locator("#u").click();
  await pick(page, "inline-menu-unlock");
  const menu = await menuFrame(page);
  await expect(menu.getByText("已打开桌面程序")).toBeVisible();
  await resetMock(ctx.context, ctx.extensionId, false);
  await page.bringToFront();
  await expect(menu.getByTestId("inline-menu-item")).toHaveCount(2);
});

test("分步登录：先填用户名，密码框出现后接着填；对话框里也能弹", async () => {
  await serve(
    ctx.context,
    "https://github.com/**",
    `<dialog id="d"><form id="login" onsubmit="event.preventDefault()"><div id="s1"><input id="u" type="email" name="identifier"></div>
      <div id="s2" style="display:none"><input id="p" type="password"></div><button type="button" id="next">下一步</button></form></dialog>
     <script>d.showModal(); next.onclick=()=>{s1.style.display="none";s2.style.display="block"}</script>`
  );
  const page = await ctx.context.newPage();
  await page.goto("https://github.com/login");
  await page.locator("#u").click();
  await pick(page, "inline-menu-item");
  await expect(page.locator("#u")).toHaveValue("dev_lin@example.org");
  await page.locator("#next").click();
  await expect(page.locator("#p")).toHaveValue("Demo!Gh_7731*Crystal#FakePwd");
});

test("注册页用强密码，两个框都填；单页网站登录后提示保存，再登录不重复问，改密码更新原条目", async () => {
  const spa = (inputs: string) => `<div id="box">${inputs}<div id="go" role="button">登 录</div></div>
    <script>go.onclick=()=>setTimeout(()=>{box.remove();document.body.append("欢迎")},200)</script>`;
  await serve(ctx.context, "https://app.demo.test/signup", spa(
    `<input id="u" name="username"><input id="a" type="password" name="pwd"><input id="b" type="password" name="confirm">`));
  await serve(ctx.context, "https://app.demo.test/login", spa(`<input id="u" name="username"><input id="p" type="password">`));
  const page = await ctx.context.newPage();
  await page.goto("https://app.demo.test/signup");
  await page.locator("#u").fill("fresh");
  await page.locator("#a").click();
  await pick(page, "inline-menu-generate");
  await expect(page.locator("#a")).toHaveValue(/^.{20}$/);
  const pw = await page.locator("#a").inputValue();
  await expect(page.locator("#b")).toHaveValue(pw);
  await page.locator("#go").click();
  const banner = page.getByTestId("pw-save-login-host");
  let card = await saveFrame(page);
  await expect(card.getByTestId("save-heading")).toHaveText("保存到 1e9-PassWord？");
  await clickInFrame(page, card.getByTestId("save-confirm"));
  await expect(card.getByTestId("save-heading")).toHaveText("已保存");

  // 手打同样的账号密码：不问
  await page.goto("https://app.demo.test/login");
  await page.locator("#u").fill("fresh");
  await page.locator("#p").fill(pw);
  await page.locator("#go").click();
  await expect(page.getByText("欢迎")).toBeVisible();
  await page.waitForTimeout(800);
  await expect(banner).toHaveCount(0);

  // 密码变了：更新，不新建
  await page.goto("https://app.demo.test/login");
  await page.locator("#u").fill("fresh");
  await page.locator("#p").fill("Changed_fake_1");
  await page.locator("#go").click();
  card = await saveFrame(page);
  await expect(card.getByTestId("save-heading")).toHaveText("更新已保存的密码？");
  await clickInFrame(page, card.getByTestId("save-confirm"));
  await expect(card.getByTestId("save-heading")).toHaveText("密码已更新");
  await page.goto("https://app.demo.test/login");
  await page.locator("#u").click();
  await expect((await menuFrame(page)).getByTestId("inline-menu-item")).toHaveCount(1);
  await pick(page, "inline-menu-item");
  await expect(page.locator("#p")).toHaveValue("Changed_fake_1");
});

test("保存时改标题、选分组；被盖住时点保存不算；此网站不再提示后可在弹窗恢复；图标显示账号数", async () => {
  await serve(ctx.context, "https://fresh.demo.test/**", LOGIN);
  await serve(ctx.context, "https://quiet.other.test/**", LOGIN);
  const page = await ctx.context.newPage();
  const banner = page.getByTestId("pw-save-login-host");
  await page.goto("https://fresh.demo.test/login");
  await login(page, "newbie", "Fresh_fake_1");
  let card = await saveFrame(page);
  await expect(card.getByTestId("save-title")).toHaveAttribute("placeholder", "fresh.demo.test");
  await clickInFrame(page, card.getByTestId("save-title"));
  await page.keyboard.type("我的新账号");
  const groups = card.getByTestId("save-group");
  const other = await groups.locator("option:not(:checked)").first().textContent();
  await groups.selectOption({ label: other! });

  const box = (await card.getByTestId("save-confirm").boundingBox())!;
  await page.evaluate(() => document.getElementById("__1e9pw_save_banner_host__")!.style.setProperty("opacity", "0.02", "important"));
  await page.waitForTimeout(400);
  await page.mouse.click(box.x + 10, box.y + 10);
  await page.waitForTimeout(400);
  await page.evaluate(() => document.getElementById("__1e9pw_save_banner_host__")!.style.removeProperty("opacity"));
  await expect(card.getByTestId("save-heading")).toHaveText("保存到 1e9-PassWord？");
  await clickInFrame(page, card.getByTestId("save-confirm"));
  await expect(card.getByTestId("save-heading")).toHaveText("已保存");
  await expect(banner).toHaveCount(0);

  const [sw] = ctx.context.serviceWorkers();
  const badge = () =>
    sw!.evaluate(async () => {
      const [tab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
      return chrome.action.getBadgeText({ tabId: tab!.id });
    });
  await expect.poll(badge).toBe("1");
  await page.goto("https://quiet.other.test/login");
  await expect.poll(badge).toBe("");

  await login(page, "someone", "Quiet_fake_1");
  card = await saveFrame(page);
  await clickInFrame(page, card.getByTestId("save-never"));
  await expect(banner).toHaveCount(0);
  await page.goto("https://quiet.other.test/login");
  await login(page, "someone", "Quiet_fake_1");
  await page.waitForTimeout(800);
  await expect(banner).toHaveCount(0);

  const popup = await ctx.context.newPage();
  const openPopup = (url: string) =>
    popup.goto(`chrome-extension://${ctx.extensionId}/popup.html?tabId=1&url=${encodeURIComponent(url)}`);
  await openPopup("https://fresh.demo.test/login");
  await expect(popup.getByTestId("popup-candidate-card")).toContainText("我的新账号");
  await popup.getByTestId("popup-search-input").fill("我的新账号");
  await expect(popup.getByTestId("popup-search-item")).toContainText(other!);
  await openPopup("https://quiet.other.test/login");
  await popup.getByTestId("popup-allow-save").click();
  await expect(popup.getByTestId("popup-allow-save")).toHaveCount(0);
  await popup.close();
  await page.goto("https://quiet.other.test/login");
  await login(page, "someone", "Quiet_fake_1");
  await saveFrame(page);
});

test("快捷键打开列表，回车就填；弹窗里能复制用户名和密码；最近用过的排最前", async () => {
  await serve(ctx.context, "https://github.com/**", LOGIN);
  await serve(ctx.context, "https://plain.demo.test/**", `<p>没有登录框</p>`);
  const page = await ctx.context.newPage();
  await page.goto("https://github.com/login");
  const [sw] = ctx.context.serviceWorkers();
  expect(await sw!.evaluate(async () => (await chrome.commands.getAll()).find((c) => c.name === "open-menu")?.shortcut)).toBe("Alt+P");
  // 测试工具按不出浏览器级的快捷键，直接触发同一个事件
  const press = () =>
    sw!.evaluate(async () => {
      const [tab] = await chrome.tabs.query({ active: true, lastFocusedWindow: true });
      return chrome.tabs.sendMessage(tab!.id!, { type: "pw:open-menu" }, { frameId: 0 });
    });
  expect(await press()).toEqual({ ok: true });
  const menu = await menuFrame(page);
  await expect(menu.locator('[aria-selected="true"]')).toHaveCount(1);
  await page.waitForTimeout(700);
  // 选第二个
  const second = (await menu.getByTestId("inline-menu-item").nth(1).locator(".name").textContent())!;
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(page.locator("#p")).not.toHaveValue("");
  await expect(page.locator("#p")).toBeFocused();

  // 换个新页面，刚用过的排到第一
  const page2 = await ctx.context.newPage();
  await page2.goto("https://github.com/login");
  await page2.locator("#u").click();
  await expect((await menuFrame(page2)).getByTestId("inline-menu-item").first()).toContainText(second);
  await page2.goto("https://plain.demo.test/");
  expect(await press()).toEqual({ ok: false });

  const popup = await ctx.context.newPage();
  await popup.goto(`chrome-extension://${ctx.extensionId}/popup.html?url=${encodeURIComponent("https://github.com/login")}`);
  await expect(popup.getByTestId("popup-shortcut")).toContainText("Alt+P");
  await expect(popup.getByTestId("popup-copy-row")).toHaveCount(1);
  await popup.getByRole("button", { name: "复制用户名" }).click();
  await expect(popup.getByText("已复制用户名")).toBeVisible();
  await popup.getByTestId("popup-candidate-card").nth(1).locator(".pw-mv3-item-title").click();
  await popup.getByTestId("popup-candidate-card").nth(1).getByRole("button", { name: "复制密码" }).click();
  await expect(popup.getByText("已复制密码")).toBeVisible();
});

test("藏起来的密码框不填；分步登录第二步有两个密码框时等用户选", async () => {
  await serve(
    ctx.context,
    "https://github.com/**",
    `<form onsubmit="event.preventDefault()"><input id="u" name="username"><div style="clip-path:inset(50%)"><input id="p" type="password"></div>
     <button type="button" id="next">登录</button></form><div id="more"></div>
     <script>next.onclick=()=>{more.innerHTML='<form><input id="a" type="password"></form><form><input id="b" type="password"></form>'}</script>`,
    "Sign in"
  );
  const page = await ctx.context.newPage();
  await page.goto("https://github.com/login");
  await page.locator("#u").click();
  await pick(page, "inline-menu-item");
  await expect(page.locator("#u")).not.toHaveValue("");
  await page.locator("#next").click();
  await page.waitForTimeout(1000);
  for (const id of ["#p", "#a", "#b"]) await expect(page.locator(id)).toHaveValue("");
  await page.locator("#b").click();
  await pick(page, "inline-menu-item");
  await expect(page.locator("#b")).not.toHaveValue("");
  await expect(page.locator("#a")).toHaveValue("");
});

for (const [scale, zoom] of [[1, 1.1], [1, 0.9], [1.25, 1], [1.5, 1], [1.5, 1.25], [1.75, 1], [2, 1]] as const) {
  test(`系统缩放 ${scale} 倍、网页缩放 ${zoom} 倍时列表照常能点，不误报被挡住`, async () => {
    await ctx.cleanup();
    ctx = await launchExtensionContext(scale);
    // 输入框故意放在不是整数像素的位置
    await serve(ctx.context, "https://github.com/**", `<div style="margin:13.37px 0 0 21.61px;font-size:13.3px">${LOGIN}</div>`);
    const page = await ctx.context.newPage();
    await page.goto("https://github.com/login");
    if (zoom !== 1) {
      const helper = await ctx.context.newPage();
      await helper.goto(`chrome-extension://${ctx.extensionId}/popup.html`);
      await helper.evaluate(async (z) => {
        for (const t of await chrome.tabs.query({})) if (t.id && t.index === 1) await chrome.tabs.setZoom(t.id, z);
      }, zoom);
      await helper.close();
      await page.bringToFront();
    }
    await page.locator("#u").click();
    const menu = await menuFrame(page);
    await expect(menu.getByTestId("inline-menu-item")).toHaveCount(2);
    await page.waitForTimeout(1500);
    await expect(menu.getByRole("alert")).toHaveCount(0);
    expect(await page.evaluate(() => devicePixelRatio)).toBeCloseTo(scale * zoom, 1);
    // 键盘选，避免缩放后测试工具换算坐标出错
    await page.keyboard.press("ArrowDown");
    await page.keyboard.press("Enter");
    await expect(page.locator("#p")).toHaveValue("Demo!Gh_7731*Crystal#FakePwd");
  });
}
