import { chromium, expect, test, type BrowserContext } from "@playwright/test";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CHROME_EXECUTABLE_PATH } from "../../playwright.config";

const __dirname = dirname(fileURLToPath(import.meta.url));
const FIXED_EXT_ID = "pdmljikbkcbfnojgfmoadbkeegnnpgjp";
const EXT_DIST = resolve(__dirname, "../../apps/browser-extension/dist-mock");

async function launchExtensionContext(): Promise<{
  context: BrowserContext;
  extensionId: string;
  cleanup: () => Promise<void>;
}> {
  // 注意：Windows 全局规则要求目录名绝不以 tw-snap- 开头，且退出时按资料目录彻底清理可能残留的浏览器子进程
  const profileDir = join(
    tmpdir(),
    `pw-mv3-e2e-${process.pid}-${Math.random().toString(36).slice(2, 8)}`
  );
  mkdirSync(profileDir, { recursive: true });

  const context = await chromium.launchPersistentContext(profileDir, {
    headless: false,
    executablePath: CHROME_EXECUTABLE_PATH,
    args: [
      "--headless=new",
      `--disable-extensions-except=${EXT_DIST}`,
      `--load-extension=${EXT_DIST}`,
      "--no-first-run",
      "--no-default-browser-check"
    ]
  });

  let [sw] = context.serviceWorkers();
  if (!sw) {
    sw = await context.waitForEvent("serviceworker", { timeout: 15_000 });
  }
  const extensionId = new URL(sw.url()).hostname;

  const cleanup = async () => {
    try {
      await context.close();
    } catch {
      // ignore
    }
    if (process.platform === "win32") {
      const escaped = profileDir.replace(/'/g, "''");
      const ps = `Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | Where-Object { $_.CommandLine -like '*${escaped}*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }`;
      spawnSync("powershell.exe", ["-NoProfile", "-Command", ps], {
        stdio: "ignore",
        windowsHide: true
      });
    }
    for (let i = 0; i < 8; i++) {
      try {
        rmSync(profileDir, { recursive: true, force: true });
      } catch {
        // retry
      }
      if (!existsSync(profileDir)) break;
      await new Promise((r) => setTimeout(r, 200));
    }
  };

  return { context, extensionId, cleanup };
}

async function findActivePageTabId(popupPage: import("@playwright/test").Page, targetUrlPrefix: string): Promise<number> {
  return popupPage.evaluate(async (prefix) => {
    const tabs = await chrome.tabs.query({});
    for (const t of tabs) {
      if (!t.id) continue;
      if (t.url && t.url.startsWith(prefix)) return t.id;
      try {
        const info = await chrome.tabs.sendMessage(t.id, { type: "pw:get-page-info" }, { frameId: 0 });
        if (info?.url && String(info.url).startsWith(prefix)) return t.id;
      } catch {
        // ignore tabs without content script
      }
    }
    throw new Error(`未找到匹配 ${prefix} 的测试标签页`);
  }, targetUrlPrefix);
}

test.describe("1e9-PassWord 浏览器插件 MV3 (Playwright 未打包扩展加载测试)", () => {
  test("同主机填充、验证码填充、跨域 iframe 不填、同注册域名匹配、保存新登录与锁定唤起提示", async () => {
    const { context, extensionId, cleanup } = await launchExtensionContext();
    try {
      // 固定扩展 ID 校验
      expect(extensionId).toBe(FIXED_EXT_ID);

      // 拦截虚拟测试域名提供本地登录页（零外网访问）
      await context.route("https://evil-iframe.example.net/**", async (route) => {
        await route.fulfill({
          status: 200,
          contentType: "text/html; charset=utf-8",
          body: `<!doctype html><html><body>
            <form id="evil-form">
              <input id="evil-user" name="username" type="text" />
              <input id="evil-pass" name="password" type="password" />
            </form>
          </body></html>`
        });
      });

      const loginPageHtml = `<!doctype html><html><head><title>Login Test</title></head><body>
        <form id="main-login" onsubmit="event.preventDefault()">
          <input id="main-user" name="login" autocomplete="username" type="text" />
          <input id="main-pass" name="password" type="password" />
          <input id="main-totp" name="otp" autocomplete="one-time-code" type="text" />
          <button id="submit-btn" type="submit">Sign in</button>
        </form>
        <iframe id="cross-frame" src="https://evil-iframe.example.net/embed"></iframe>
      </body></html>`;

      await context.route("https://github.com/**", async (route) => {
        await route.fulfill({ status: 200, contentType: "text/html; charset=utf-8", body: loginPageHtml });
      });
      await context.route("https://gist.github.com/**", async (route) => {
        await route.fulfill({ status: 200, contentType: "text/html; charset=utf-8", body: loginPageHtml });
      });
      await context.route("https://newsite.demo.test/**", async (route) => {
        await route.fulfill({ status: 200, contentType: "text/html; charset=utf-8", body: loginPageHtml });
      });

      // 1. 同主机精确匹配 + 自动填充 + TOTP 填充 + 跨域 iframe 不填
      const sitePage = await context.newPage();
      await sitePage.goto("https://github.com/login");
      await expect(sitePage.locator("#main-user")).toBeVisible();

      const helperPopup = await context.newPage();
      await helperPopup.goto(`chrome-extension://${extensionId}/popup.html`);
      const ghTabId = await findActivePageTabId(helperPopup, "https://github.com/");
      await helperPopup.goto(
        `chrome-extension://${extensionId}/popup.html?tabId=${ghTabId}&url=${encodeURIComponent("https://github.com/login")}`
      );

      const firstCard = helperPopup.getByTestId("popup-candidate-card").first();
      await expect(firstCard).toContainText("GitHub 个人主账号");
      await expect(firstCard).toHaveAttribute("data-match-kind", "exact_host");
      await expect(firstCard.getByTestId("popup-totp-bar")).toBeVisible();

      // 执行填充账号密码 + 填验证码
      await firstCard.getByTestId("popup-fill-btn").click();
      await firstCard.getByTestId("popup-fill-totp-btn").click();

      await expect(sitePage.locator("#main-user")).toHaveValue("dev_lin@example.org");
      await expect(sitePage.locator("#main-pass")).toHaveValue("Demo!Gh_7731*Crystal#FakePwd");
      const filledOtp = await sitePage.locator("#main-totp").inputValue();
      expect(filledOtp).toMatch(/^\d{6}$/);

      // 断言跨域 iframe 内表单严格保持为空
      const crossFrame = sitePage.frameLocator("#cross-frame");
      await expect(crossFrame.locator("#evil-user")).toHaveValue("");
      await expect(crossFrame.locator("#evil-pass")).toHaveValue("");

      // 1b. 验证码复制交给离屏文档（弹窗关了也能 30 秒后清除）
      await firstCard.getByTestId("popup-copy-totp-btn").click();
      await expect(helperPopup.getByText("30s 后清空剪贴板")).toBeVisible();
      const [sw] = context.serviceWorkers();
      const offscreenCount = await sw!.evaluate(async () => {
        const ctx = await chrome.runtime.getContexts({
          contextTypes: [chrome.runtime.ContextType.OFFSCREEN_DOCUMENT]
        });
        return ctx.length;
      });
      expect(offscreenCount).toBe(1);

      // 1c. 弹窗按 github.com 查的匹配，但标签页已经跳到别的网站：不能把密码填过去
      await sitePage.goto("https://newsite.demo.test/login");
      await helperPopup.goto(
        `chrome-extension://${extensionId}/popup.html?tabId=${ghTabId}&url=${encodeURIComponent("https://github.com/login")}`
      );
      await helperPopup.getByTestId("popup-candidate-card").first().getByTestId("popup-fill-btn").click();
      await expect(helperPopup.getByText("页面已经跳转到别的网站，已取消填充")).toBeVisible();
      await expect(sitePage.locator("#main-pass")).toHaveValue("");

      // 2. 同注册域名（eTLD+1: gist.github.com -> github.com）匹配与填充
      await sitePage.goto("https://gist.github.com/login");
      await helperPopup.goto(
        `chrome-extension://${extensionId}/popup.html?tabId=${ghTabId}&url=${encodeURIComponent("https://gist.github.com/login")}`
      );
      const regCard = helperPopup.getByTestId("popup-candidate-card").first();
      await expect(regCard).toContainText("GitHub 个人主账号");
      await expect(regCard).toHaveAttribute("data-match-kind", "registrable_domain");
      await expect(regCard).toContainText("同注册域名");
      await regCard.getByTestId("popup-fill-btn").click();
      await expect(sitePage.locator("#main-user")).toHaveValue("dev_lin@example.org");

      // 3. 新网站登录提交捕获 -> 页面弹出“保存到 1e9-PassWord？”提示并完成保存
      await sitePage.goto("https://newsite.demo.test/login");
      // 3a. 网页自己伪造的 submit 事件不算登录提交
      await sitePage.evaluate(() => {
        (document.querySelector("#main-user") as HTMLInputElement).value = "forged@demo.test";
        (document.querySelector("#main-pass") as HTMLInputElement).value = "ForgedFake_1!";
        document.querySelector("#main-login")!.dispatchEvent(new Event("submit", { cancelable: true }));
      });
      await sitePage.waitForTimeout(500);
      await expect(sitePage.getByTestId("pw-save-login-host")).toHaveCount(0);

      await sitePage.locator("#main-user").fill("fresh_user@demo.test");
      await sitePage.locator("#main-pass").fill("FreshFakePass_2026!");
      await sitePage.locator("#submit-btn").click();

      const bannerHost = sitePage.getByTestId("pw-save-login-host");
      await expect(bannerHost).toBeAttached();
      // 3b. 网页脚本替用户点“保存”无效
      await sitePage.evaluate(() => {
        const host = document.getElementById("__1e9pw_save_banner_host__");
        (host?.shadowRoot?.querySelector('[data-testid="pw-save-confirm-btn"]') as HTMLButtonElement | null)?.click();
      });
      await expect(bannerHost.locator('[data-testid="pw-save-confirm-btn"]')).toHaveText("保存到 1e9-PassWord");
      await bannerHost.locator('[data-testid="pw-save-confirm-btn"]').click();

      // 重新打开弹窗验证刚保存的凭据已精确匹配 newsite.demo.test
      await helperPopup.goto(
        `chrome-extension://${extensionId}/popup.html?tabId=${ghTabId}&url=${encodeURIComponent("https://newsite.demo.test/login")}`
      );
      await expect(helperPopup.getByTestId("popup-candidate-card").first()).toContainText(
        "fresh_user@demo.test"
      );
      // 第 66 条：新保存的登录带的是空验证码字段，候选没有 totp_field_id，不显示复制/填充验证码
      const freshCard = helperPopup.getByTestId("popup-candidate-card").first();
      await expect(freshCard.getByTestId("popup-totp-bar")).toHaveCount(0);
      await expect(freshCard.getByTestId("popup-fill-totp-btn")).toHaveCount(0);
      await expect(freshCard.getByTestId("popup-copy-totp-btn")).toHaveCount(0);
      await expect(freshCard.getByTestId("popup-fetch-totp-btn")).toHaveCount(0);

      // 4. 随机密码生成器与锁定态“唤起桌面程序解锁”（含无法唤起时的手动打开提示）
      await helperPopup.getByTestId("popup-toggle-generator-btn").click();
      await expect(helperPopup.getByTestId("popup-generator-panel")).toBeVisible();
      const genVal = await helperPopup.getByTestId("popup-generated-password").textContent();
      expect((genVal ?? "").trim().length).toBe(24);

      await helperPopup.evaluate(
        () =>
          new Promise((resolve) =>
            chrome.runtime.sendMessage(
              { type: "pw:test-reset-mock", locked: true, wakeSupported: false },
              resolve
            )
          )
      );
      await helperPopup.reload();
      await expect(helperPopup.getByTestId("mv3-popup-root")).toHaveClass(/pw-mv3-popup--locked/);
      await expect(helperPopup.getByRole("heading", { name: "请先解锁密码库" })).toBeVisible();
      await helperPopup.getByTestId("popup-wake-desktop-btn").click();
      await expect(helperPopup.getByTestId("popup-wake-manual-hint")).toContainText("手动打开");
      await helperPopup.evaluate(() =>
        chrome.runtime.sendMessage({ type: "pw:test-reset-mock", locked: true, wakeSupported: true })
      );
      await helperPopup.getByTestId("popup-wake-desktop-btn").click();
      await expect(helperPopup.getByText(/已唤起 1e9-PassWord 桌面程序/)).toBeVisible();
    } finally {
      await cleanup();
    }
  });
});

test.describe("Arke 改版评审回归（插件弹窗与网页保存提示）", () => {
  test("弹窗键盘：选中项跟着滚动、搜索结果有 AI 可读标记、锁定按钮上按 Enter 是锁定不是填充；保存提示不受网页排版影响", async () => {
    const { context, extensionId, cleanup } = await launchExtensionContext();
    try {
      const loginPageHtml = `<!doctype html><html><head><title>Login Test</title>
        <style>
          html { line-height: 0; text-transform: uppercase; text-align: right; letter-spacing: 6px; font-size: 4px; }
        </style></head><body>
        <form id="main-login" onsubmit="event.preventDefault()">
          <input id="main-user" name="login" autocomplete="username" type="text" />
          <input id="main-pass" name="password" type="password" />
          <button id="submit-btn" type="submit">Sign in</button>
        </form>
      </body></html>`;
      await context.route("https://github.com/**", async (route) => {
        await route.fulfill({ status: 200, contentType: "text/html; charset=utf-8", body: loginPageHtml });
      });
      await context.route("https://typo.demo.test/**", async (route) => {
        await route.fulfill({ status: 200, contentType: "text/html; charset=utf-8", body: loginPageHtml });
      });

      const sitePage = await context.newPage();
      await sitePage.goto("https://github.com/login");
      const popup = await context.newPage();
      await popup.setViewportSize({ width: 380, height: 600 });
      await popup.goto(`chrome-extension://${extensionId}/popup.html`);
      const tabId = await findActivePageTabId(popup, "https://github.com/");
      const popupUrl = `chrome-extension://${extensionId}/popup.html?tabId=${tabId}&url=${encodeURIComponent("https://github.com/login")}`;
      await popup.goto(popupUrl);
      await expect(popup.getByTestId("popup-candidate-card").first()).toContainText("GitHub 个人主账号");
      // 弹窗不写死 data-theme（靠系统跟随），且打开后焦点落在搜索框
      const popupThemeAttr = await popup.evaluate(() => document.documentElement.getAttribute("data-theme"));
      expect(popupThemeAttr).toBeNull();
      await expect(popup.getByTestId("popup-search-input")).toBeFocused();

      // 生成器分段控制可切长度（16 / 24 / 32）且开关轨道 40x20
      await popup.getByTestId("popup-toggle-generator-btn").click();
      await expect(popup.getByTestId("popup-generator-panel")).toBeVisible();
      await popup.getByRole("button", { name: "16 位" }).click();
      await expect(popup.getByTestId("popup-generated-password")).toHaveText(/^.{16}$/);
      const switchRect = await popup.locator(".pw-mv3-switch").first().boundingBox();
      expect(Math.round(switchRect?.width ?? 0)).toBe(40);
      expect(Math.round(switchRect?.height ?? 0)).toBe(20);
      await popup.getByTestId("popup-toggle-generator-btn").click();

      // 1. 搜索后按 ↑ 选到最后一项，列表滚动让它可见
      const search = popup.getByTestId("popup-search-input");
      await search.fill("a");
      const items = popup.getByTestId("popup-search-item");
      await expect(items.first()).toBeVisible();
      const count = await items.count();
      expect(count).toBeGreaterThan(1);
      await search.press("ArrowUp");
      const selected = popup.locator('[data-testid="popup-search-item"][data-selected="true"]');
      await expect(selected).toHaveCount(1);
      await expect(items.nth(count - 1)).toHaveAttribute("data-selected", "true");
      const inView = await popup.evaluate(() => {
        const list = document.querySelector('[data-testid="popup-list"]')!.getBoundingClientRect();
        const el = document.querySelector('[data-selected="true"]')!.getBoundingClientRect();
        return el.top >= list.top - 1 && el.bottom <= list.bottom + 1;
      });
      expect(inView).toBe(true);

      // 2. 全库搜索结果里，AI 可读的条目带绿色标记
      // 搜“密钥”同时得到 AI 可读（OpenAI）和非 AI 可读（阿里云）的条目，先确认两行都在再查徽标
      await search.fill("密钥");
      const openai = items.filter({ hasText: "OpenAI 开发沙盒密钥" });
      const aliyun = items.filter({ hasText: "阿里云 RAM 主控密钥" });
      await expect(openai).toHaveCount(1);
      await expect(aliyun).toHaveCount(1);
      await expect(openai.getByTestId("popup-ai-badge")).toHaveText("AI 可读");
      await expect(aliyun.getByTestId("popup-ai-badge")).toHaveCount(0);

      // 3. 网页的 line-height:0 / 大写 / 右对齐不影响保存提示
      await sitePage.goto("https://typo.demo.test/login");
      await sitePage.locator("#main-user").fill("typo_user@demo.test");
      await sitePage.locator("#main-pass").fill("TypoFakePass_2026!");
      await sitePage.locator("#submit-btn").click();
      await expect(sitePage.getByTestId("pw-save-login-host")).toBeAttached();
      const banner = await sitePage.evaluate(() => {
        const root = document.getElementById("__1e9pw_save_banner_host__")!.shadowRoot!;
        const card = root.querySelector(".card") as HTMLElement;
        const title = root.querySelector(".title") as HTMLElement;
        const cs = getComputedStyle(title);
        const rect = card.getBoundingClientRect();
        return {
          height: rect.height,
          right: rect.right,
          titleHeight: title.getBoundingClientRect().height,
          textTransform: cs.textTransform,
          textAlign: cs.textAlign,
          // Chrome 把 letter-spacing: 0 算成 "normal"
          letterSpacing: cs.letterSpacing === "normal" ? 0 : parseFloat(cs.letterSpacing),
          fontSize: parseFloat(cs.fontSize),
          lineHeight: parseFloat(cs.lineHeight)
        };
      });
      expect(banner.height).toBeGreaterThan(60);
      expect(banner.titleHeight).toBeGreaterThan(10);
      expect(banner.textTransform).toBe("none");
      expect(banner.textAlign).toBe("left");
      expect(banner.letterSpacing).toBeLessThan(1);
      expect(banner.fontSize).toBeGreaterThan(12);
      expect(banner.lineHeight).toBeGreaterThan(15);

      // 3b. 保存横幅按系统浅/深色切换实时更新样式（浅色浮层 #ffffff <-> 深色浮层 #222326，圆角 12px）
      await sitePage.emulateMedia({ colorScheme: "light" });
      const lightCard = await sitePage.evaluate(() => {
        const host = document.getElementById("__1e9pw_save_banner_host__")!;
        const card = host.shadowRoot!.querySelector(".card") as HTMLElement;
        const cs = getComputedStyle(card);
        return { theme: host.getAttribute("data-theme"), bg: cs.backgroundColor, radius: cs.borderRadius };
      });
      expect(lightCard.theme).toBe("light");
      expect(lightCard.bg).toBe("rgb(255, 255, 255)");
      expect(lightCard.radius).toBe("12px");

      await sitePage.emulateMedia({ colorScheme: "dark" });
      // 系统配色变化的 change 事件是异步派发的，等横幅换完再读
      await expect
        .poll(() =>
          sitePage.evaluate(() => document.getElementById("__1e9pw_save_banner_host__")!.getAttribute("data-theme"))
        )
        .toBe("dark");
      const darkCard = await sitePage.evaluate(() => {
        const host = document.getElementById("__1e9pw_save_banner_host__")!;
        const card = host.shadowRoot!.querySelector(".card") as HTMLElement;
        const cs = getComputedStyle(card);
        return { theme: host.getAttribute("data-theme"), bg: cs.backgroundColor };
      });
      expect(darkCard.theme).toBe("dark");
      expect(darkCard.bg).toBe("rgb(34, 35, 38)");
      // 窄窗口下也不超出视口
      await sitePage.setViewportSize({ width: 300, height: 600 });
      const narrow = await sitePage.evaluate(() => {
        const card = document.getElementById("__1e9pw_save_banner_host__")!.shadowRoot!.querySelector(".card")!;
        const r = card.getBoundingClientRect();
        return { left: r.left, right: r.right, vw: window.innerWidth };
      });
      expect(narrow.left).toBeGreaterThanOrEqual(0);
      expect(narrow.right).toBeLessThanOrEqual(narrow.vw);

      // 4. 焦点在“锁定”按钮上按 Enter：锁定密码库，绝不触发填充
      await sitePage.goto("https://github.com/login");
      await popup.goto(popupUrl);
      await expect(popup.getByTestId("popup-candidate-card").first()).toContainText("GitHub 个人主账号");
      await popup.getByTestId("popup-lock-btn").focus();
      await popup.keyboard.press("Enter");
      await expect(popup.getByTestId("mv3-popup-root")).toHaveClass(/pw-mv3-popup--locked/);
      await sitePage.waitForTimeout(300);
      await expect(sitePage.locator("#main-user")).toHaveValue("");
      await expect(sitePage.locator("#main-pass")).toHaveValue("");

      // 锁定后：焦点在“唤起桌面程序”按钮上按 Enter 是唤起，不是填充
      const wakeBtn = popup.getByTestId("popup-wake-desktop-btn");
      await wakeBtn.focus();
      await expect(wakeBtn).toBeFocused();
      await popup.keyboard.press("Enter");
      await expect(
        popup.getByText(/已唤起 1e9-PassWord 桌面程序|已唤起桌面程序|手动打开 1e9-PassWord/).first()
      ).toBeVisible();
      await sitePage.waitForTimeout(300);
      await expect(sitePage.locator("#main-user")).toHaveValue("");
      await expect(sitePage.locator("#main-pass")).toHaveValue("");
    } finally {
      await cleanup();
    }
  });
});
