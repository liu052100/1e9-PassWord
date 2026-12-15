// 生成桌面程序与浏览器插件的浅色、深色全套实现截图，存到 docs/design/arke/{light,dark}/。
// 全部用假数据的测试构建，先构建再运行：
//   npm run build:mock --workspace=@1e9pw/desktop
//   npm run build:test --workspace=@1e9pw/browser-extension
//   node scripts/capture-screenshots.mjs [--only desktop-list,extension-banner]
// 字体按程序默认（Maple Mono），本机没装时浏览器会回退到系统等宽字体。
import { chromium } from "@playwright/test";
import { spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, mkdirSync, readFileSync, rmSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, extname, join, normalize, resolve } from "node:path";
import { fileURLToPath } from "node:url";

// 与 playwright.config.ts 同样的取浏览器规则：有 Playwright 自带的就用它，否则找本机 Chrome/Edge
function detectChrome() {
  if (process.env.CHROME_PATH && existsSync(process.env.CHROME_PATH)) return process.env.CHROME_PATH;
  try {
    if (existsSync(chromium.executablePath())) return undefined;
  } catch {
    // 没装自带浏览器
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
const CHROME_EXECUTABLE_PATH = detectChrome();

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const DESKTOP_DIST = resolve(ROOT, "apps/desktop/dist-mock");
const EXT_DIST = resolve(ROOT, "apps/browser-extension/dist-mock");
const OUT_ROOT = resolve(ROOT, "docs/design/arke");
const THEMES = ["light", "dark"];

const onlyArg = process.argv.indexOf("--only");
const ONLY = onlyArg > 0 ? new Set(process.argv[onlyArg + 1].split(",")) : null;

for (const dir of [DESKTOP_DIST, EXT_DIST]) {
  if (!existsSync(join(dir, dir === EXT_DIST ? "popup.html" : "index.html"))) {
    console.error(`缺少测试构建：${dir}（先运行文件开头的两条构建命令）`);
    process.exit(1);
  }
}

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2"
};

function serve(baseDir) {
  return new Promise((done) => {
    const srv = createServer((req, resp) => {
      let rel = decodeURIComponent(new URL(req.url || "/", "http://127.0.0.1").pathname);
      if (rel === "/") rel = "/index.html";
      let file = normalize(join(baseDir, rel));
      if (!file.startsWith(baseDir) || !existsSync(file) || statSync(file).isDirectory()) {
        file = join(baseDir, "index.html");
      }
      resp.writeHead(200, { "Content-Type": MIME[extname(file).toLowerCase()] || "application/octet-stream" });
      resp.end(readFileSync(file));
    });
    srv.listen(0, "127.0.0.1", () => done({ srv, base: `http://127.0.0.1:${srv.address().port}` }));
  });
}

const desk = await serve(DESKTOP_DIST);
const ext = await serve(EXT_DIST);
const failures = [];

const row = (page, title) => page.locator(`[data-item-title="${title}"]`).first();
const settle = (page) => page.waitForTimeout(350); // 等进场动效走完

// 桌面程序：每项 [文件名, 打开地址, 准备动作, 视口]
const WIDE = { width: 1440, height: 900 };
const NARROW = { width: 920, height: 700 };
const DESKTOP_SHOTS = [
  ["desktop-unlock", "/?scene=unlock"],
  ["desktop-setup", "/?scene=setup"],
  ["desktop-offline", "/?scene=offline"],
  ["desktop-list", "/", async (p) => row(p, "公司 VPN 核心网关").click()],
  [
    "desktop-cards",
    "/",
    async (p) => {
      await p.getByTestId("view-grid-btn").click();
      await row(p, "公司 VPN 核心网关").click();
    }
  ],
  [
    "desktop-menu",
    "/",
    async (p) => {
      await row(p, "GitHub 个人主账号").click({ button: "right" });
      await p.getByRole("menu").waitFor();
    }
  ],
  ["desktop-empty", "/", async (p) => p.getByTestId("vault-search-input").fill("没有这个条目")],
  [
    "desktop-detail-high",
    "/",
    async (p) => row(p, "公司 VPN 核心网关").getByTestId("open-detail-btn").click()
  ],
  [
    "desktop-detail-ai",
    "/",
    async (p) => row(p, "OpenAI 开发沙盒密钥").getByTestId("open-detail-btn").click()
  ],
  [
    "desktop-hello-confirm",
    "/",
    async (p) => {
      await row(p, "公司 VPN 核心网关").getByTestId("open-detail-btn").click();
      await p.getByTestId("reveal-btn-f_vpnpwd01").click();
      await p.getByRole("heading", { name: "高敏感条目访问确认" }).waitFor();
    }
  ],
  [
    "desktop-edit",
    "/",
    async (p) => {
      await row(p, "GitHub 个人主账号").getByTestId("open-detail-btn").click();
      await p.getByTestId("enter-edit-btn").click();
    }
  ],
  ["desktop-new", "/", async (p) => p.getByTestId("new-item-btn").click()],
  [
    "desktop-discard-confirm",
    "/",
    async (p) => {
      await row(p, "GitHub 个人主账号").getByTestId("open-detail-btn").click();
      await p.getByTestId("enter-edit-btn").click();
      await p.getByTestId("edit-title-input").fill("GitHub 改了一半");
      await p.getByTestId("new-item-btn").click();
      await p.getByTestId("confirm-modal").waitFor();
    }
  ],
  [
    "desktop-trash-confirm",
    "/",
    async (p) => {
      await row(p, "GitHub 个人主账号").click({ button: "right" });
      await p.getByRole("menu").getByText("移入回收站").click();
      await p.getByTestId("confirm-modal").waitFor();
    }
  ],
  ["desktop-settings", "/", async (p) => p.getByTestId("nav-settings").click()],
  ["desktop-devices", "/?mode=sync", async (p) => p.locator("nav .pw-tree-item[title='设备']").click()],
  ["desktop-logs", "/", async (p) => p.locator("nav .pw-tree-item[title='日志']").click()],
  ["desktop-trash", "/", async (p) => p.locator("nav .pw-tree-item[title='回收站']").click()],
  ["desktop-groups", "/", async (p) => p.getByRole("button", { name: "管理分组" }).click()],
  ["desktop-templates", "/", async (p) => p.locator("nav .pw-tree-item[title='模板']").click()],
  [
    "desktop-compact",
    "/",
    async (p) => {
      await row(p, "公司 VPN 核心网关").click();
      await p.keyboard.press("Control+b");
    }
  ],
  [
    "desktop-narrow-filter",
    "/",
    async (p) => p.getByRole("group", { name: "按模板筛选" }).getByRole("button", { name: "数据库" }).click(),
    NARROW
  ]
];

// 插件弹窗：360px 宽，2 倍分辨率，按弹窗根元素截
const GH = encodeURIComponent("https://github.com/login");
const POPUP_SHOTS = [
  ["extension-popup-unlocked", `/popup.html?url=${GH}`],
  [
    "extension-popup-search",
    `/popup.html?url=${GH}`,
    async (p) => p.getByTestId("popup-search-input").fill("密钥")
  ],
  [
    "extension-popup-generator",
    `/popup.html?url=${GH}`,
    async (p) => p.getByTestId("popup-toggle-generator-btn").click()
  ],
  ["extension-popup-locked", `/popup.html?state=locked&url=${GH}`]
];

const want = (name) => !ONLY || ONLY.has(name);

async function capture(name, theme, fn) {
  const out = join(OUT_ROOT, theme, `${name}.png`);
  try {
    await fn(out);
    console.log(`  ✓ ${theme}/${name}.png`);
  } catch (err) {
    failures.push(`${theme}/${name}: ${String(err?.message || err).split("\n")[0]}`);
    console.log(`  ✗ ${theme}/${name}.png`);
  }
}

const browser = await chromium.launch({ executablePath: CHROME_EXECUTABLE_PATH });
try {
  for (const theme of THEMES) {
    mkdirSync(join(OUT_ROOT, theme), { recursive: true });
    console.log(`[${theme}]`);

    for (const [name, path, prepare, viewport = WIDE] of DESKTOP_SHOTS) {
      if (!want(name)) continue;
      await capture(name, theme, async (out) => {
        const ctx = await browser.newContext({ viewport, colorScheme: theme, reducedMotion: "reduce" });
        await ctx.addInitScript((t) => localStorage.setItem("pw.theme", t), theme);
        const page = await ctx.newPage();
        try {
          await page.goto(desk.base + path);
          await page.locator("main.pw-window-shell").first().waitFor();
          await page.evaluate(() => document.fonts.ready);
          if (prepare) await prepare(page);
          await settle(page);
          await page.screenshot({ path: out });
        } finally {
          await ctx.close();
        }
      });
    }

    for (const [name, path, prepare] of POPUP_SHOTS) {
      if (!want(name)) continue;
      await capture(name, theme, async (out) => {
        const ctx = await browser.newContext({
          viewport: { width: 360, height: 640 },
          deviceScaleFactor: 2,
          colorScheme: theme,
          reducedMotion: "reduce"
        });
        const page = await ctx.newPage();
        try {
          await page.goto(ext.base + path);
          const root = page.getByTestId("mv3-popup-root");
          await root.waitFor();
          await page.evaluate(() => document.fonts.ready);
          if (prepare) await prepare(page);
          await settle(page);
          await root.screenshot({ path: out });
        } finally {
          await ctx.close();
        }
      });
    }
  }
} finally {
  await browser.close();
}

// 网页上的“保存到 1e9-PassWord？”提示：要把插件真正装进浏览器，在假登录页上提交一次
if (want("extension-banner")) {
  const profileDir = join(tmpdir(), `pw-shots-${process.pid}`);
  mkdirSync(profileDir, { recursive: true });
  const ctx = await chromium.launchPersistentContext(profileDir, {
    headless: false,
    executablePath: CHROME_EXECUTABLE_PATH,
    viewport: { width: 760, height: 360 },
    deviceScaleFactor: 2,
    args: [
      "--headless=new",
      `--disable-extensions-except=${EXT_DIST}`,
      `--load-extension=${EXT_DIST}`,
      "--no-first-run",
      "--no-default-browser-check"
    ]
  });
  try {
    if (!ctx.serviceWorkers().length) await ctx.waitForEvent("serviceworker", { timeout: 15_000 });
    await ctx.route("https://newsite.demo.test/**", (route) =>
      route.fulfill({
        status: 200,
        contentType: "text/html; charset=utf-8",
        body: `<!doctype html><html><head><title>Demo Login</title></head>
          <body style="margin:40px;font:14px system-ui">
          <form id="main-login" onsubmit="event.preventDefault()">
            <input id="main-user" name="login" autocomplete="username" type="text" />
            <input id="main-pass" name="password" type="password" />
            <button id="submit-btn" type="submit">Sign in</button>
          </form></body></html>`
      })
    );
    for (const theme of THEMES) {
      await capture("extension-banner", theme, async (out) => {
        const page = await ctx.newPage();
        try {
          await page.emulateMedia({ colorScheme: theme });
          await page.goto("https://newsite.demo.test/login");
          await page.locator("#main-user").fill("fresh_user@demo.test");
          await page.locator("#main-pass").fill("FreshFakePass_2026!");
          await page.locator("#submit-btn").click();
          await page.getByTestId("pw-save-login-host").waitFor({ state: "attached" });
          await page.waitForTimeout(600);
          await page.screenshot({ path: out });
        } finally {
          await page.close();
        }
      });
    }
  } finally {
    await ctx.close().catch(() => {});
    if (process.platform === "win32") {
      const esc = profileDir.replace(/'/g, "''");
      spawnSync(
        "powershell.exe",
        [
          "-NoProfile",
          "-Command",
          `Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | Where-Object { $_.CommandLine -like '*${esc}*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }`
        ],
        { stdio: "ignore", windowsHide: true }
      );
    }
    rmSync(profileDir, { recursive: true, force: true, maxRetries: 8, retryDelay: 200 });
  }
}

desk.srv.close();
ext.srv.close();

if (failures.length) {
  console.error(`\n${failures.length} 张没截成：\n  ${failures.join("\n  ")}`);
  process.exit(1);
}
console.log(`\n完成，输出在 ${OUT_ROOT}`);
