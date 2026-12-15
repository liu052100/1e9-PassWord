import { chromium, defineConfig } from "@playwright/test";
import { existsSync } from "node:fs";

function detectChromeExecutable(): string | undefined {
  if (process.env.CHROME_PATH && existsSync(process.env.CHROME_PATH)) {
    return process.env.CHROME_PATH;
  }
  // 优先使用 Playwright 自带的 Chrome for Testing（完整支持 --load-extension 加载未打包 MV3 扩展）
  try {
    const bundled = chromium.executablePath();
    if (bundled && existsSync(bundled)) {
      return undefined;
    }
  } catch {
    // fallback to system browser
  }
  const candidates =
    process.platform === "win32"
      ? [
          "C:/Program Files/Google/Chrome/Application/chrome.exe",
          "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe",
          "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe"
        ]
      : ["/usr/bin/chromium", "/usr/bin/chromium-browser", "/usr/bin/google-chrome"];
  return candidates.find((p) => existsSync(p));
}

export const CHROME_EXECUTABLE_PATH = detectChromeExecutable();

// 端口可用 PW_E2E_PORT 改（多个工作区同时跑测试时互不抢端口；已有服务会被直接复用）
const E2E_PORT = Number(process.env.PW_E2E_PORT) || 4173;
const E2E_URL = `http://127.0.0.1:${E2E_PORT}`;

export default defineConfig({
  testDir: "./tests/e2e",
  timeout: 45_000,
  fullyParallel: false,
  workers: 1,
  use: {
    baseURL: E2E_URL,
    headless: true,
    viewport: { width: 1440, height: 900 },
    launchOptions: {
      executablePath: CHROME_EXECUTABLE_PATH
    }
  },
  webServer: {
    // 桌面界面测试跑在带假 agent 的测试构建上（正式构建不含假数据，见 tests/build-artifacts.test.ts）
    command: `npm run build:mock --workspace=@1e9pw/desktop && npm exec --workspace=@1e9pw/desktop -- vite preview --outDir dist-mock --port ${E2E_PORT} --strictPort --host 127.0.0.1`,
    url: E2E_URL,
    reuseExistingServer: !process.env.CI,
    timeout: 120_000
  }
});
