import { chromium, expect, type BrowserContext, type Frame, type Locator, type Page } from "@playwright/test";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { CHROME_EXECUTABLE_PATH } from "../../playwright.config";

const __dirname = dirname(fileURLToPath(import.meta.url));
export const FIXED_EXT_ID = "pdmljikbkcbfnojgfmoadbkeegnnpgjp";
const EXT_DIST = resolve(__dirname, "../../apps/browser-extension/dist-mock");

/** scale：真实的系统缩放倍数（不用 Playwright 的模拟，它不作用于插件的跨进程框架）。 */
export async function launchExtensionContext(scale?: number): Promise<{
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
    ...(scale ? { viewport: null } : {}),
    args: [
      ...(scale ? [`--force-device-scale-factor=${scale}`, "--window-size=1200,900"] : []),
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

export async function findActivePageTabId(popupPage: import("@playwright/test").Page, targetUrlPrefix: string): Promise<number> {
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

/** 网页里嵌着的插件页面（账号列表 menu.html、保存提示 save.html）。 */
async function pluginFrame(page: Page, file: string): Promise<Frame> {
  const find = () => page.frames().filter((f) => f.url().endsWith(`/${file}`));
  await expect.poll(() => find().length).toBe(1);
  return find()[0]!;
}
export const menuFrame = (page: Page) => pluginFrame(page, "menu.html");
export const saveFrame = (page: Page) => pluginFrame(page, "save.html");

/** 插件页面要连续看得见一小段时间才接受点击。 */
export async function clickInFrame(page: Page, target: Locator) {
  await expect(target).toBeVisible();
  await page.waitForTimeout(600);
  const b = (await target.boundingBox())!;
  // 点完框架可能马上消失，locator.click 会一直等那个已经不在的框架回应，所以直接用鼠标坐标点
  await page.mouse.move(b.x + Math.min(40, b.width / 2), b.y + b.height / 2);
  await page.mouse.down();
  await Promise.race([page.mouse.up(), page.waitForTimeout(1000)]);
}
