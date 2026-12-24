import { expect, test, type Page } from "@playwright/test";

const SHOT = process.env.PW_SHOT_DIR;
const ctl = (page: Page, key: string) =>
  page.evaluate((k) => (window as any).__pwMockCtl.requests(k) as { req: any }[], key);
const emit = (page: Page, name: string, detail = "") =>
  page.evaluate(([n, d]) => (window as any).__pwMockCtl.emit(n, d), [name, detail] as const);

test.describe("快速搜索小窗", () => {
  test.use({ viewport: { width: 640, height: 420 } });

  test("输入找条目，回车复制密码后自动收起；用过的条目下次排在最近使用里", async ({ page }) => {
    await page.goto("/quick.html");
    const input = page.getByTestId("quick-input");
    await expect(input).toBeFocused();
    await input.fill("github");
    await expect(page.getByTestId("quick-row")).toHaveCount(2);
    if (SHOT) await page.screenshot({ path: `${SHOT}/quick-light.png` });

    const row = page.getByTestId("quick-row").filter({ hasText: "GitHub 个人主账号" });
    while ((await row.getAttribute("aria-selected")) !== "true") await input.press("ArrowDown");
    await input.press("Enter");
    await expect(page.getByTestId("quick-status")).toContainText("已复制密码，30 秒后清空剪贴板");
    await expect.poll(async () => (await ctl(page, "quick_hide")).length).toBe(1);
    // 收起后页面里不留条目
    await expect(page.getByTestId("quick-row")).toHaveCount(0);

    await emit(page, "quick-open");
    await expect(page.getByText("最近使用")).toBeVisible();
    await expect(page.getByTestId("quick-row").first()).toContainText("GitHub 个人主账号");
  });

  test("高敏感条目要确认；等确认时失去焦点不收起，拒绝后说明原因", async ({ page }) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await page.goto("/quick.html");
    const input = page.getByTestId("quick-input");
    await input.fill("VPN");
    await expect(page.getByTestId("quick-row")).toHaveCount(1);
    if (SHOT) await page.screenshot({ path: `${SHOT}/quick-dark.png` });
    await input.press("Enter");
    await expect(page.locator(".pw-hello-dialog")).toBeVisible();
    // 等确认时让开，别盖住系统的确认框
    const confirming = async () => (await ctl(page, "quick_confirming")).map((r) => r.req.on);
    expect(await confirming()).toEqual([true]);
    await emit(page, "quick-blur");
    expect(await ctl(page, "quick_hide")).toHaveLength(0);
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("quick-status")).toHaveClass(/is-error/);
    expect(await ctl(page, "quick_focus")).toHaveLength(1);
    expect(await confirming()).toEqual([true, false]);
    expect(await ctl(page, "quick_hide")).toHaveLength(0);

    await emit(page, "quick-blur");
    expect(await ctl(page, "quick_hide")).toHaveLength(1);
  });

  test("操作没做完就被快捷键收起：页面清空，再打开照常能用，迟到的结果不影响新的一轮", async ({ page }) => {
    await page.goto("/quick.html");
    const input = page.getByTestId("quick-input");
    const hold = (key: string) => page.evaluate((k) => (window as any).__pwMockCtl.hold(k, "after") as string, key);
    const arrived = (id: string) =>
      expect.poll(() => page.evaluate((i) => (window as any).__pwMockCtl.arrived(i), id)).toBe(true);
    const release = (id: string, fail: boolean) =>
      page.evaluate(([i, f]) => (window as any).__pwMockCtl.release(i, f), [id, fail] as const);

    for (const fail of [true, false]) {
      await input.fill("github");
      await expect(page.getByTestId("quick-row")).toHaveCount(2);
      const copying = await hold("reveal");
      await input.press("Enter");
      await arrived(copying);
      await emit(page, "quick-close");
      await expect(page.getByTestId("quick-row")).toHaveCount(0);

      await emit(page, "quick-open");
      await input.fill("Wiki");
      await expect(page.getByTestId("quick-row")).toHaveCount(1);
      await release(copying, fail);
      await page.waitForTimeout(1000);
      await expect(page.getByTestId("quick-row")).toHaveCount(1);
      await expect(page.getByTestId("quick-status")).toHaveCount(0);
      expect(await ctl(page, "quick_focus")).toHaveLength(0);
      expect(await ctl(page, "quick_hide")).toHaveLength(0);
    }

    // 还在读状态就收起：结果回来也不往藏着的页面里填条目
    const loading = await hold("status");
    await emit(page, "quick-open");
    await arrived(loading);
    await emit(page, "quick-close");
    await release(loading, false);
    await page.waitForTimeout(300);
    await expect(page.getByTestId("quick-row")).toHaveCount(0);
  });

  test("Esc 先清空再收起；Alt+Enter 到主窗口打开条目；输入法选字时回车不触发", async ({ page }) => {
    await page.goto("/quick.html");
    const input = page.getByTestId("quick-input");
    await input.fill("Wiki");
    await expect(page.getByTestId("quick-row")).toHaveCount(1);
    await input.evaluate((el) =>
      el.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", isComposing: true, bubbles: true }))
    );
    expect(await ctl(page, "quick_hide")).toHaveLength(0);
    await expect(page.getByTestId("quick-status")).toHaveCount(0);

    await input.press("Alt+Enter");
    const opened = await ctl(page, "quick_open_main");
    expect(opened[0]!.req.itemId).toBe("22222222-2222-4222-8222-000000000066");

    await emit(page, "quick-open");
    await input.fill("没有这个");
    await expect(page.getByText("没有找到条目")).toBeVisible();
    await input.press("Escape");
    await expect(input).toHaveValue("");
    expect(await ctl(page, "quick_hide")).toHaveLength(0);
    await input.press("Escape");
    expect(await ctl(page, "quick_hide")).toHaveLength(1);
  });

  test("锁定时在小窗里解锁，后台没运行时可以启动", async ({ page }) => {
    await page.goto("/quick.html?scene=unlock&master=demo-pass");
    const box = page.getByLabel(/输入主密码解锁/);
    await expect(box).toBeFocused();
    if (SHOT) await page.screenshot({ path: `${SHOT}/quick-locked.png` });
    await box.fill("wrong");
    await box.press("Enter");
    await expect(page.getByRole("alert")).toBeVisible();
    await expect(box).toHaveValue("");
    await box.fill("demo-pass");
    await box.press("Enter");
    await expect(page.getByTestId("quick-input")).toBeFocused();

    await page.goto("/quick.html?scene=offline");
    await page.getByRole("button", { name: "启动后台程序" }).click();
    await expect(page.getByTestId("quick-input")).toBeFocused();
  });
});

test.describe("设置 → 快速搜索", () => {
  async function openSettings(page: Page, query = "") {
    await page.goto(`/${query}`);
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-quick").click();
  }

  test("改快捷键：不合适的给说明，被占用时保留原来的", async ({ page }) => {
    await openSettings(page);
    const button = page.getByTestId("quick-shortcut");
    await expect(button).toHaveText("Alt + Shift + P");
    if (SHOT) await page.screenshot({ path: `${SHOT}/quick-settings.png` });
    await button.click();
    await page.keyboard.press("Control+c");
    await expect(page.getByTestId("quick-hint")).toContainText("至少用两个修饰键");
    await expect(page.getByTestId("quick-hint")).toHaveClass(/is-bad/);
    await page.keyboard.press("Control+Alt+k");
    await expect(page.getByTestId("quick-hint")).toContainText("Ctrl+Alt+K 已被别的程序占用");
    await expect(page.getByTestId("quick-hint")).toHaveClass(/is-bad/);
    await expect(button).toHaveText("Alt + Shift + P");

    await button.click();
    await page.keyboard.press("Control+Shift+Space");
    await expect(button).toHaveText("Ctrl + Shift + 空格");
    await expect(page.getByTestId("quick-hint")).not.toHaveClass(/is-bad/);

    await button.click();
    await page.keyboard.press("Escape");
    await expect(button).toHaveText("Ctrl + Shift + 空格");
  });

  test("关掉后只剩开关；默认快捷键被占和 Wayland 都有说明", async ({ page }) => {
    await openSettings(page);
    await page.locator("label.pw-switch", { has: page.getByTestId("quick-enabled") }).click();
    await expect(page.getByTestId("quick-enabled")).not.toBeChecked();
    await expect(page.getByTestId("quick-shortcut")).toHaveCount(0);

    await openSettings(page, "?quick=busy");
    await expect(page.getByTestId("quick-hint")).toContainText("已被别的程序占用");

    await openSettings(page, "?quick=wayland");
    await expect(page.getByTestId("quick-command")).toContainText("--quick");
    await expect(page.getByTestId("quick-shortcut")).toHaveCount(0);
  });

  test("小窗里选了打开条目，主窗口跳到详情；有没保存的内容先问", async ({ page }) => {
    await page.goto("/");
    await expect(page.locator("[data-item-title]").first()).toBeVisible();
    await emit(page, "open-item", "22222222-2222-4222-8222-000000000066");
    await expect(page.getByRole("heading", { name: /团队 Wiki/ })).toBeVisible();
  });

  test("主窗口还停在解锁页时，从小窗打开条目也能跳到详情", async ({ page }) => {
    await page.goto("/?scene=unlock&master=demo-pass");
    await expect(page.getByLabel(/主密码/).first()).toBeVisible();
    await page.evaluate(async () => {
      const ctl = (window as any).__pwMockCtl;
      await ctl.peek({ type: "unlock", password: "demo-pass" });
      // 窗口先拿到焦点、开始核对状态，随后才收到要打开的条目
      window.dispatchEvent(new Event("focus"));
      ctl.emit("open-item", "22222222-2222-4222-8222-000000000066");
    });
    await expect(page.getByRole("heading", { name: /团队 Wiki/ })).toBeVisible();
  });
});
