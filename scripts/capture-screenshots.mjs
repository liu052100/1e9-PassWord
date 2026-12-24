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
const QUICK = { width: 640, height: 420 };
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
  [
    "desktop-checkup",
    "/",
    async (p) => {
      await p.getByTestId("nav-checkup").click();
      await p.getByTestId("checkup-weak").waitFor();
    }
  ],
  [
    "desktop-settings-quick",
    "/",
    async (p) => {
      await p.getByTestId("nav-settings").click();
      await p.getByTestId("settings-nav-quick").click();
    }
  ],
  [
    "quick-search",
    "/quick.html",
    async (p) => {
      await p.getByTestId("quick-input").fill("github");
      await p.getByTestId("quick-row").first().waitFor();
    },
    QUICK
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
          await page.locator("main.pw-app-stage, main.pw-window-shell").first().waitFor();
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

// 网页里的账号列表和保存提示：要把插件真正装进浏览器，在假登录页上操作
const IN_PAGE_SHOTS = ["extension-banner", "extension-banner-update", "extension-menu", "extension-menu-signup", "extension-menu-locked"];
if (IN_PAGE_SHOTS.some(want)) {
  const profileDir = join(tmpdir(), `pw-shots-${process.pid}`);
  mkdirSync(profileDir, { recursive: true });
  const ctx = await chromium.launchPersistentContext(profileDir, {
    headless: false,
    executablePath: CHROME_EXECUTABLE_PATH,
    // 用真实的 2 倍缩放：Playwright 模拟的缩放不作用于嵌在网页里的插件页面
    viewport: null,
    args: [
      "--headless=new",
      "--force-device-scale-factor=2",
      "--window-size=776,520",
      `--disable-extensions-except=${EXT_DIST}`,
      `--load-extension=${EXT_DIST}`,
      "--no-first-run",
      "--no-default-browser-check"
    ]
  });
  try {
    if (!ctx.serviceWorkers().length) await ctx.waitForEvent("serviceworker", { timeout: 15_000 });
    const field = "display:block;box-sizing:border-box;width:320px;height:38px;margin:6px 0 16px;padding:0 10px;border:1px solid #9aa0a6;border-radius:6px;font:14px system-ui";
    const inPage = (body) => `<!doctype html><html><head><title>Demo Login</title><style>
      body{margin:36px 48px;font:14px system-ui;color:#222;background:#fff}
      input{${field}}@media (prefers-color-scheme:dark){body{color:#ddd;background:#1c1d20}input{background:#26272b;color:#eee;border-color:#55585e}}
      </style></head><body><form onsubmit="event.preventDefault()">${body}</form></body></html>`;
    const LOGIN = `<label>用户名<input id="u" name="username"></label><label>密码<input id="p" type="password"></label><button id="go">登录</button>`;
    const SIGNUP = `<label>邮箱<input id="u" name="email"></label><label>密码<input id="p" type="password"></label><label>确认密码<input type="password" name="confirm"></label>`;
    await ctx.route("https://github.com/**", (route) =>
      route.fulfill({
        status: 200,
        contentType: "text/html; charset=utf-8",
        body: inPage(route.request().url().includes("signup") ? SIGNUP : LOGIN)
      })
    );
    const extId = new URL(ctx.serviceWorkers()[0].url()).hostname;
    const setLocked = async (locked) => {
      const p = await ctx.newPage();
      await p.goto(`chrome-extension://${extId}/popup.html`);
      await p.evaluate((l) => chrome.runtime.sendMessage({ type: "pw:test-reset-mock", locked: l }), locked);
      await p.close();
    };
    const openMenu = (path, sel) => async (page) => {
      await page.goto(`https://github.com/${path}`);
      await page.locator(sel).click();
      await page.waitForTimeout(1200);
    };
    const shots = {
      "extension-menu": openMenu("login", "#u"),
      "extension-menu-signup": openMenu("signup", "#p"),
      "extension-menu-locked": async (page) => {
        await setLocked(true);
        try {
          await page.bringToFront();
          await openMenu("login", "#u")(page);
        } finally {
          await setLocked(false);
        }
      },
      "extension-banner-update": async (page) => {
        await page.goto("https://github.com/login");
        await page.locator("#u").fill("dev_lin@example.org");
        await page.locator("#p").fill("Changed_fake_1");
        await page.locator("#go").click();
        await page.getByTestId("pw-save-login-host").waitFor({ state: "attached" });
        await page.waitForTimeout(1200);
      }
    };
    for (const [name, prepare] of Object.entries(shots)) {
      if (!want(name)) continue;
      for (const theme of THEMES) {
        await capture(name, theme, async (out) => {
          const page = await ctx.newPage();
          try {
            await page.emulateMedia({ colorScheme: theme });
            await prepare(page);
            await page.screenshot({ path: out, clip: { x: 0, y: 0, width: 760, height: 360 } });
          } finally {
            await page.close();
          }
        });
      }
    }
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
    for (const theme of want("extension-banner") ? THEMES : []) {
      await capture("extension-banner", theme, async (out) => {
        const page = await ctx.newPage();
        try {
          await page.emulateMedia({ colorScheme: theme });
          await page.goto("https://newsite.demo.test/login");
          await page.locator("#main-user").fill("fresh_user@demo.test");
          await page.locator("#main-pass").fill("FreshFakePass_2026!");
          await page.locator("#submit-btn").click();
          await page.getByTestId("pw-save-login-host").waitFor({ state: "attached" });
          await page.waitForTimeout(1200);
          await page.screenshot({ path: out, clip: { x: 0, y: 0, width: 760, height: 360 } });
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
