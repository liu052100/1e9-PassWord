import { expect, test, type Page } from "@playwright/test";

// 假 agent 构建里的测试控制台（apps/desktop/src/lib/transport.ts 的 __pwMockCtl）
type Ctl = {
  hold(key: string, phase?: "before" | "after"): string;
  arrived(id: string): boolean;
  release(id: string, fail?: boolean): boolean;
  failWhile(key: string, phase?: "before" | "after"): void;
  stopFailing(key: string): void;
  requests(key?: string): { key: string; req: any }[];
  peek(req: unknown): Promise<any>;
  setUpdateScene?(scene: string): void;
};
declare global {
  interface Window {
    __pwMockCtl: Ctl;
  }
}
const hold = (page: Page, key: string, phase: "before" | "after" = "before") =>
  page.evaluate(([k, ph]) => window.__pwMockCtl.hold(k, ph as "before" | "after"), [key, phase] as const);
const waitArrived = (page: Page, id: string) =>
  page.waitForFunction((x) => window.__pwMockCtl.arrived(x), id);
const release = (page: Page, id: string, fail = false) =>
  page.evaluate(([x, f]) => window.__pwMockCtl.release(x, f), [id, fail] as const);
const failWhile = (page: Page, key: string, phase: "before" | "after" = "before") =>
  page.evaluate(([k, ph]) => window.__pwMockCtl.failWhile(k, ph as "before" | "after"), [key, phase] as const);
const stopFailing = (page: Page, key: string) => page.evaluate((k) => window.__pwMockCtl.stopFailing(k), key);
const requests = (page: Page, key: string) => page.evaluate((k) => window.__pwMockCtl.requests(k), key);
const peek = (page: Page, req: unknown) => page.evaluate((r) => window.__pwMockCtl.peek(r), req);


test.describe("1e9-PassWord 桌面端完整用户流程 (Playwright E2E)", () => {
  test("后台程序版本和桌面程序不一致时，解锁页和主界面都常驻提示重新安装", async ({ page }) => {
    await page.goto("/");
    await expect(page.getByTestId("agent-version-mismatch")).toHaveCount(0);

    await page.goto("/?scene=unlock&agent_version=0.1.0");
    const notice = page.getByTestId("agent-version-mismatch");
    await expect(notice).toBeVisible();
    await expect(notice).toContainText("后台程序版本 0.1.0");
    await expect(notice).toContainText("重新运行安装程序");

    await page.goto("/?agent_version=0.1.0");
    await expect(page.getByTestId("agent-version-mismatch")).toBeVisible();
  });

  test("外观跟随系统、键盘切换、重载与字体重置", async ({ page }) => {
    await page.emulateMedia({ colorScheme: "light" });
    await page.goto("/");
    const html = page.locator("html");
    await expect(html).toHaveAttribute("data-theme", "light");
    await expect(html).toHaveAttribute("data-material", "none");
    await expect(page.getByRole("button", { name: "最小化" })).toHaveCount(0);
    await page.getByTestId("nav-settings").click();
    const system = page.getByTestId("theme-option-system");
    await expect(system).toBeChecked();
    await system.press("ArrowLeft");
    await expect(page.getByTestId("theme-option-dark")).toBeChecked();
    await expect(html).toHaveAttribute("data-theme", "dark");
    const selected = page.locator('[data-testid="theme-option-dark"] + .preview');
    await page.getByText("深色", { exact: true }).hover();
    await expect(selected).toHaveCSS("outline-color", "rgb(251, 146, 60)");
    await expect(selected).toHaveCSS("outline-width", "2px");
    await page.getByTestId("font-select").selectOption("jetbrains");
    await page.reload();
    await expect(html).toHaveAttribute("data-theme", "dark");
    await page.getByTestId("nav-settings").click();
    await expect(page.getByTestId("font-select")).toHaveValue("jetbrains");
    await page.getByTestId("font-reset").click();
    await expect(page.getByTestId("font-select")).toHaveValue("maple");
    await expect(page.getByTestId("font-reset")).toHaveCount(0);
    await page.getByText("跟随系统", { exact: true }).click();
    await expect(html).toHaveAttribute("data-theme", "light");
    await page.emulateMedia({ colorScheme: "dark" });
    await expect(html).toHaveAttribute("data-theme", "dark");
  });

  test("后台未运行提示与启动按钮，以及找不到 pw 时的说明", async ({ page }) => {
    await page.goto("/?scene=offline&pw_missing=1");
    await expect(page.getByRole("heading", { name: "后台程序未运行" })).toBeVisible();
    await page.getByRole("button", { name: /启动后台程序/ }).click();
    await expect(page.getByRole("alert")).toContainText("未找到 `pw` 可执行文件");

    await page.goto("/?scene=offline");
    await expect(page.getByRole("heading", { name: "后台程序未运行" })).toBeVisible();
    await page.getByRole("button", { name: /启动后台程序/ }).click();
    await expect(page.getByTestId("vault-search-input")).toBeVisible();
  });

  test("走通：首次向导 → 锁定与主密码解锁（无 Hello 解锁按钮）→ 列表搜索 → 详情编辑 → 历史回滚", async ({
    page
  }) => {
    // 1. 首次启动向导（默认本地模式 + 生成并展示 128 位额外密钥应急卡）
    await page.goto("/?scene=setup");
    await expect(page.getByRole("heading", { name: "欢迎使用 1e9-PassWord" })).toBeVisible();
    await expect(page.getByTestId("setup-mode-local")).toHaveAttribute("aria-checked", "true");
    // 主密码不能预填；初始化之前不显示任何“示例”额外密钥，确认框默认不勾且不可勾
    await expect(page.locator("#setup-mp-1")).toHaveValue("");
    await expect(page.getByTestId("emergency-secret-key")).not.toContainText("A1-");
    await expect(page.getByTestId("kit-saved-checkbox")).not.toBeChecked();
    await expect(page.getByTestId("kit-saved-checkbox")).toBeDisabled();
    await page.getByTestId("finish-setup-btn").click();
    await expect(page.getByRole("alert")).toContainText("请先生成额外密钥");

    await page.evaluate(() => {
      // 无头环境下不弹系统打印框
      window.print = () => {};
    });
    // 两次输入不一致不能初始化，也不会出现额外密钥
    await page.locator("#setup-mp-1").fill("Demo-Final-Vault-2026!");
    await page.locator("#setup-mp-2").fill("Demo-Final-Vault-2027!");
    await expect(page.getByLabel(/密码强度/)).toBeVisible();
    await page.getByTestId("export-kit-btn").click();
    await expect(page.getByRole("alert")).toContainText("两次输入的主密码不一致");
    await expect(page.getByTestId("emergency-secret-key")).not.toContainText("A1-");

    await page.locator("#setup-mp-2").fill("Demo-Final-Vault-2026!");
    await page.getByTestId("export-kit-btn").click();
    // 显示的是假 agent 初始化真正返回的额外密钥
    await expect(page.getByTestId("emergency-secret-key")).toContainText("A1-");
    // 拿到密钥后确认框仍默认不勾，不勾不能进入
    await expect(page.getByTestId("kit-saved-checkbox")).not.toBeChecked();
    await page.getByTestId("finish-setup-btn").click();
    await expect(page.getByRole("alert")).toContainText("勾选确认框");
    await page.getByTestId("kit-saved-checkbox").check();
    await page.getByTestId("finish-setup-btn").click();
    await expect(page.getByTestId("vault-search-input")).toBeVisible();
    // 搜索框提示不再写“备注”（第 60 条：搜索不匹配备注）
    await expect(page.getByTestId("vault-search-input")).not.toHaveAttribute("placeholder", /备注/);

    // 2. 手动锁定并验证解锁页：只用主密码解锁，绝不出现 Windows Hello 解锁按钮
    await page.getByRole("button", { name: /锁定 \(Ctrl\+L\)/ }).click();
    await expect(page.getByRole("heading", { name: "密码库已锁定" })).toBeVisible();
    await expect(page.getByRole("button", { name: /Windows Hello/ })).toHaveCount(0);

    // 错误主密码报错
    await page.getByTestId("unlock-password-input").fill("Wrong-Passphrase");
    await page.getByTestId("unlock-submit-btn").click();
    await expect(page.getByRole("alert")).toContainText("主密码或额外密钥不正确");

    // 正确主密码解锁进入主列表
    await page.getByTestId("unlock-password-input").fill("Demo-Final-Vault-2026!");
    await page.getByTestId("unlock-submit-btn").click();
    await expect(page.getByTestId("vault-search-input")).toBeVisible();

    // 3. 列表实时搜索
    await page.getByTestId("vault-search-input").fill("GitHub 个人主账号");
    await expect(page.getByTestId("list-visible-count")).toHaveText("1 项");
    const ghRow = page.getByTestId("vault-item-row").first();
    await expect(ghRow).toContainText("GitHub 个人主账号");

    // 4. 进入详情页：验证默认掩码、揭晓密码、TOTP 圆环、编辑保存生成 v2
    await ghRow.getByTestId("open-detail-btn").click();
    await expect(page.getByTestId("detail-title-heading")).toHaveText("GitHub 个人主账号");
    await expect(page.getByTestId("detail-version-badge")).toHaveText("版本 v1");

    // 备注默认隐藏，点“显示备注”才出现
    await expect(page.getByTestId("notes-display")).not.toContainText("开源仓库");
    await page.getByTestId("notes-reveal-btn").click();
    await expect(page.getByTestId("notes-display")).toContainText("开源仓库");

    await page.getByTestId("enter-edit-btn").click();
    await page.getByTestId("edit-title-input").fill("GitHub 个人主账号（已编辑）");
    await page.getByTestId("save-item-btn").click();

    await expect(page.getByTestId("detail-title-heading")).toHaveText("GitHub 个人主账号（已编辑）");
    await expect(page.getByTestId("detail-version-badge")).toHaveText("版本 v2");

    // 5. 展开历史版本并回滚到 v1（生成新版本 v3，旧版本完整保留）
    await page.getByTestId("toggle-history-btn").click();
    await expect(page.getByTestId("history-drawer")).toBeVisible();
    await page.getByTestId("rollback-btn-v1").click();

    await expect(page.getByTestId("detail-version-badge")).toHaveText("版本 v3");
    await expect(page.getByTestId("detail-title-heading")).toHaveText("GitHub 个人主账号");
  });

  test("接口说明第 66 条：没配置验证码（模板空字段）时列表无 2FA 标记，详情不给复制验证码", async ({ page }) => {
    await page.goto("/");
    const ghRow = page.locator('[data-item-title="GitHub 个人主账号"]');
    const wikiRow = page.locator('[data-item-title="团队 Wiki（未配置验证码）"]');
    await expect(wikiRow).toBeVisible();
    await expect(ghRow.getByTestId("item-2fa-badge")).toBeVisible();
    await expect(wikiRow.getByTestId("item-2fa-badge")).toHaveCount(0);

    await wikiRow.getByTestId("open-detail-btn").click();
    await expect(page.getByTestId("detail-title-heading")).toHaveText("团队 Wiki（未配置验证码）");
    await expect(page.getByTestId("totp-not-configured")).toBeVisible();
    await expect(page.getByTestId("totp-copy-btn")).toHaveCount(0);
    await expect(page.getByTestId("totp-fetch-btn")).toHaveCount(0);
    await expect(page.getByRole("button", { name: "复制验证码" })).toHaveCount(0);

    // 配置了验证码的条目照常显示
    await page.goto("/");
    await page.locator('[data-item-title="GitHub 个人主账号"]').getByTestId("open-detail-btn").click();
    await expect(page.getByTestId("totp-card")).toBeVisible();
    await expect(page.getByTestId("totp-copy-btn")).toBeVisible();
    await expect(page.getByTestId("totp-not-configured")).toHaveCount(0);
  });

  test("高敏感条目读取触发本机确认弹窗，确认后显示明文", async ({ page }) => {
    await page.goto("/");
    const vpnRow = page.locator('[data-item-title="公司 VPN 核心网关"]');
    await expect(vpnRow).toBeVisible();
    await vpnRow.getByTestId("open-detail-btn").click();

    await expect(page.getByTestId("detail-title-heading")).toHaveText("公司 VPN 核心网关");
    await page.getByTestId("reveal-btn-f_vpnpwd01").click();

    // L3 高敏感确认模态框
    await expect(page.getByRole("heading", { name: "高敏感条目访问确认" })).toBeVisible();
    await page.getByRole("button", { name: "确认放行" }).click();

    await expect(page.getByTestId("secret-field-display-f_vpnpwd01")).toContainText(
      "Demo$Vpn_9842!Glass#FakeOnly"
    );
  });

  test("高敏感条目：备注默认隐藏，显示需确认；编辑保存不会把隐藏的备注清空", async ({ page }) => {
    await page.goto("/");
    const vpnRow = page.locator('[data-item-title="公司 VPN 核心网关"]');
    await vpnRow.getByTestId("open-detail-btn").click();
    await expect(page.getByTestId("detail-title-heading")).toHaveText("公司 VPN 核心网关");
    await expect(page.getByTestId("notes-display")).not.toContainText("维护窗口");

    // 不读取备注，直接改标题保存
    await page.getByTestId("enter-edit-btn").click();
    await expect(page.getByTestId("edit-notes-unlock-btn")).toBeVisible();
    await page.getByTestId("edit-title-input").fill("公司 VPN 核心网关（改名）");
    await page.getByTestId("save-item-btn").click();
    // 修改高敏感条目需要确认
    await expect(page.getByRole("heading", { name: "高敏感条目访问确认" })).toBeVisible();
    await page.getByRole("button", { name: "确认放行" }).click();
    await expect(page.getByTestId("detail-title-heading")).toHaveText("公司 VPN 核心网关（改名）");

    // 备注还在：显示时要确认，确认后能看到原备注
    await page.getByTestId("notes-reveal-btn").click();
    await expect(page.getByRole("heading", { name: "高敏感条目访问确认" })).toBeVisible();
    await page.getByRole("button", { name: "确认放行" }).click();
    await expect(page.getByTestId("notes-display")).toContainText("维护窗口");

    // 隐藏后明文离开页面
    await page.getByTestId("notes-reveal-btn").click();
    await expect(page.getByTestId("notes-display")).not.toContainText("维护窗口");
  });

  test("隐藏密码后明文不再留在页面里，拒绝确认时有提示", async ({ page }) => {
    await page.goto("/");
    const vpnRow = page.locator('[data-item-title="公司 VPN 核心网关"]');
    await vpnRow.getByTestId("open-detail-btn").click();
    await page.getByTestId("reveal-btn-f_vpnpwd01").click();
    await page.getByRole("button", { name: "确认放行" }).click();
    await expect(page.getByTestId("secret-field-display-f_vpnpwd01")).toContainText("Demo$Vpn_9842");
    await page.getByTestId("reveal-btn-f_vpnpwd01").click();
    await expect(page.locator("body")).not.toContainText("Demo$Vpn_9842");

    // 再次显示要重新确认；拒绝时给出提示
    await page.getByTestId("reveal-btn-f_vpnpwd01").click();
    await expect(page.getByRole("heading", { name: "高敏感条目访问确认" })).toBeVisible();
    await page.getByRole("button", { name: /取消|拒绝/ }).first().click();
    await expect(page.locator("body")).not.toContainText("Demo$Vpn_9842");
  });

  test("设置页的本机接入：命令行和 MCP 可以分别关闭、再打开", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-ai").click();
    const mcp = page.getByLabel("MCP 开关");
    await expect(mcp).toBeChecked();

    await mcp.uncheck();
    await expect(page.getByText(/MCP已关闭/)).toBeVisible();
    await expect(mcp).not.toBeChecked();

    await page.getByTestId("settings-nav-cli").click();
    const cli = page.getByLabel("命令行开关");
    await expect(cli).toBeChecked();
    await cli.uncheck();
    await expect(cli).not.toBeChecked();

    await page.getByTestId("settings-nav-ai").click();
    await mcp.check();
    await expect(page.getByText(/MCP已打开/)).toBeVisible();
    await expect(mcp).toBeChecked();
  });

  test("设置页的本机接入：展开说明能看到 MCP 怎么接、命令行怎么用，配置可一键复制", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-ai").click();
    await expect(page.getByRole("tab", { name: "本地 stdio" })).toHaveAttribute("aria-selected", "true");
    await expect(page.getByTestId("mcp-stdio-code")).toContainText("claude mcp add --scope user pw -- /usr/bin/pw mcp");
    await page.getByTestId("mcp-stdio-copy-btn").click();
    await expect(page.getByText(/已复制.*Claude Code/)).toBeVisible();

    await page.getByTestId("settings-nav-cli").click();
    await expect(page.locator("pre", { hasText: "pw run -- npm start" })).toBeVisible();
    await page.getByTestId("copy-ai-rules-btn").click();
    await expect(page.getByText("已复制给 AI 的使用说明")).toBeVisible();
  });
});

test.describe("Arke 改版评审回归（76d8d3ce9 评审报告）", () => {
  test("新建条目时点顶部刷新，草稿（标题、备注、分组、高敏感）不丢", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("new-item-btn").click();
    await page.getByTestId("edit-title-input").fill("刷新不丢的草稿");
    await page.getByTestId("edit-notes-input").fill("草稿备注 123");
    await page.locator("#edit-group-sel").selectOption({ label: "◇ 项目-ycc" });
    await page.getByRole("group", { name: "敏感度级别" }).getByRole("button", { name: "高敏感" }).click();

    await page.getByRole("button", { name: "刷新", exact: true }).click();
    await expect(page.getByText("已刷新")).toBeVisible();

    await expect(page.getByTestId("edit-title-input")).toHaveValue("刷新不丢的草稿");
    await expect(page.getByTestId("edit-notes-input")).toHaveValue("草稿备注 123");
    await expect(page.locator("#edit-group-sel option:checked")).toHaveText("◇ 项目-ycc");
    await expect(
      page.getByRole("group", { name: "敏感度级别" }).getByRole("button", { name: "高敏感" })
    ).toHaveAttribute("aria-pressed", "true");
  });

  for (const width of [920, 1080, 1240]) {
    test(`窗口宽 ${width}：顶栏搜索框不压住按钮，按钮都能点中`, async ({ page }) => {
      await page.setViewportSize({ width, height: 760 });
      await page.goto("/");
      // 带上筛选标签，搜索框里内容最多的情况
      await page.getByRole("group", { name: "按模板筛选" }).getByRole("button", { name: "数据库" }).click();
      await expect(page.getByTestId("clear-filter-btn")).toBeVisible();

      const result = await page.evaluate(() => {
        const q = (sel: string) => document.querySelector(sel) as HTMLElement;
        const search = q(".pw-topsearch").getBoundingClientRect();
        const left = q(".pw-topbar-left").getBoundingClientRect();
        const right = q(".pw-topbar-right").getBoundingClientRect();
        const targets = [
          ...Array.from(document.querySelectorAll<HTMLElement>(".pw-topbar-left button, .pw-topbar-right button")),
          q('[data-testid="clear-filter-btn"]'),
          q('[data-testid="vault-search-input"]')
        ];
        const misses: string[] = [];
        for (const el of targets) {
          const r = el.getBoundingClientRect();
          if (r.width === 0) continue;
          const hit = document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
          if (!hit || !el.contains(hit)) misses.push(el.getAttribute("aria-label") ?? el.textContent?.trim() ?? el.tagName);
          if (r.right > window.innerWidth + 0.5) misses.push(`越界:${el.textContent?.trim()}`);
        }
        return {
          overlapLeft: search.left < left.right - 0.5,
          overlapRight: search.right > right.left + 0.5,
          misses
        };
      });
      expect(result.overlapLeft).toBe(false);
      expect(result.overlapRight).toBe(false);
      expect(result.misses).toEqual([]);

      // 实际点一下：清除筛选按钮和锁定按钮都能点中
      await page.getByTestId("clear-filter-btn").click();
      await expect(page.getByTestId("clear-filter-btn")).toHaveCount(0);
      await page.getByRole("button", { name: /锁定 \(Ctrl\+L\)/ }).click();
      await expect(page.getByRole("heading", { name: "密码库已锁定" })).toBeVisible();
    });
  }

  test("有筛选时搜索框提示说明范围，可一键清除筛选后搜整个库", async ({ page }) => {
    await page.goto("/");
    const input = page.getByTestId("vault-search-input");
    await expect(input).toHaveAttribute("placeholder", /搜索密码库（Ctrl\+K）/);

    await page.getByRole("group", { name: "按模板筛选" }).getByRole("button", { name: "数据库" }).click();
    await expect(page.getByRole("group", { name: "按模板筛选" }).getByRole("button", { name: "数据库" })).toHaveAttribute(
      "aria-pressed",
      "true"
    );
    await expect(input).toHaveAttribute("placeholder", /在当前筛选范围内搜索（.*数据库.*）/);
    await expect(input).not.toHaveAttribute("placeholder", /整个密码库/);

    await input.fill("GitHub");
    await expect(page.getByTestId("list-visible-count")).toHaveText("0 项");

    await page.getByTestId("clear-filter-btn").click();
    await expect(input).toHaveValue("GitHub");
    await expect(page.getByTestId("list-visible-count")).toHaveText("2 项");
    await expect(input).toHaveAttribute("placeholder", /搜索密码库（Ctrl\+K）/);
  });

  test("窄窗口下搜很长的词，视图切换按钮仍在窗口内", async ({ page }) => {
    await page.setViewportSize({ width: 920, height: 760 });
    await page.goto("/");
    await page.getByTestId("vault-search-input").fill("很长的搜索词".repeat(20));
    await expect(page.getByTestId("search-chip")).toBeVisible();
    for (const id of ["view-grid-btn", "view-list-btn"]) {
      const box = await page.getByTestId(id).boundingBox();
      expect(box).not.toBeNull();
      expect(box!.x + box!.width).toBeLessThanOrEqual(920);
    }
    const chip = await page.getByTestId("search-chip").boundingBox();
    expect(chip!.width).toBeLessThanOrEqual(221);
  });

  test("100 个字的标签不会撑出卡片", async ({ page }) => {
    await page.goto("/");
    const longTag = "超长标签".repeat(25);
    await page.locator('[data-item-title="GitHub 个人主账号"]').getByTestId("open-detail-btn").click();
    await page.getByTestId("enter-edit-btn").click();
    await page.locator("#edit-tags").fill(longTag);
    await page.getByTestId("save-item-btn").click();
    await expect(page.getByTestId("detail-title-heading")).toHaveText("GitHub 个人主账号");
    await page.getByTestId("detail-back-btn").click();

    await page.getByTestId("view-grid-btn").click();
    const card = page.locator('[data-item-title="GitHub 个人主账号"]');
    const badge = card.getByTestId("item-tag-badge").filter({ hasText: "超长标签" });
    await expect(badge).toHaveAttribute("title", `#${longTag}`);
    const c = (await card.boundingBox())!;
    const b = (await badge.boundingBox())!;
    expect(b.x).toBeGreaterThanOrEqual(c.x);
    expect(b.x + b.width).toBeLessThanOrEqual(c.x + c.width + 0.5);
    expect(b.width).toBeLessThanOrEqual(141);
  });

  test("窗口正好 1080 宽时检视栏已收起，单击卡片直接打开详情", async ({ page }) => {
    await page.setViewportSize({ width: 1080, height: 760 });
    await page.goto("/");
    await expect(page.locator(".pw-inspector")).toBeHidden();
    await page.getByTestId("view-grid-btn").click();
    await page.locator('[data-item-title="GitHub 个人主账号"]').click({ position: { x: 60, y: 14 } });
    await expect(page.getByTestId("detail-title-heading")).toHaveText("GitHub 个人主账号");
  });

  test("本机接入：切换请求出错时开关回到原状态，不提示成功", async ({ page }) => {
    await page.goto("/?fail_channel=set");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-ai").click();
    const mcp = page.getByLabel("MCP 开关");
    await expect(mcp).toBeChecked();
    await mcp.click();
    await expect(page.getByText(/MCP开关未生效/)).toBeVisible();
    await expect(mcp).toBeChecked();
    await expect(mcp).toBeEnabled();
    await expect(page.getByText(/MCP已关闭/)).toHaveCount(0);
    await expect(page.getByTestId("channel-mcp-state")).not.toContainText("状态未知");

    // 下一次正常
    await mcp.click();
    await expect(page.getByText(/MCP已关闭/)).toBeVisible();
    await expect(page.getByText(/MCP已关闭/)).not.toContainText("已退出");
    await expect(mcp).not.toBeChecked();
  });

  test("本机接入：出错后也查不到状态时显示“状态未知”", async ({ page }) => {
    await page.goto("/?fail_channel=all");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-cli").click();
    const cli = page.getByLabel("命令行开关");
    await expect(cli).toBeChecked();
    await cli.click();
    await expect(page.getByTestId("channel-unknown")).toBeVisible();
    await expect(page.getByTestId("channel-cli-state")).toContainText("状态未知");
    await expect(page.getByText(/命令行已关闭/)).toHaveCount(0);
  });
});

test.describe("Arke 复核回归（1b0927051 复核报告）", () => {
  test("分组和模板没读到之前不能新建（按钮和 Ctrl+N 都不行）；读到后草稿按分组默认值和模板字段初始化", async ({
    page
  }) => {
    await page.goto("/?hold=list_groups");
    await waitArrived(page, "url-list_groups");
    await expect(page.getByTestId("new-item-btn")).toBeDisabled();
    await page.locator("body").press("Control+n");
    await expect(page.getByTestId("edit-title-input")).toHaveCount(0);

    await release(page, "url-list_groups");
    await expect(page.getByTestId("new-item-btn")).toBeEnabled();

    // 在默认高敏感的“公司”分组下新建
    await page.locator("nav .pw-tree-item", { hasText: "公司" }).click();
    await page.locator("body").press("Control+n");
    await expect(page.locator("#edit-group-sel option:checked")).toHaveText("◆ 公司");
    const sens = page.getByRole("group", { name: "敏感度级别" });
    await expect(sens.getByRole("button", { name: "高敏感" })).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByTestId("edit-field-val-1")).toBeVisible();

    await page.getByTestId("edit-title-input").fill("延迟加载后新建的登录");
    await page.getByTestId("edit-field-val-0").fill("late_user@demo.test");
    await page.getByTestId("save-item-btn").click();
    await expect(page.getByTestId("detail-title-heading")).toHaveText("延迟加载后新建的登录");

    const created = await requests(page, "create_item");
    expect(created).toHaveLength(1);
    const req = created[0]!.req;
    expect(req.group_id).toBe("11111111-1111-4111-8111-000000000002");
    // 没手动选过敏感度：不发 sensitivity，由 agent 按分组默认值算
    expect(req.item.sensitivity).toBeUndefined();
    expect(req.item.fields.map((f: { label: string }) => f.label)).toEqual(["用户名", "密码", "网址", "一次性验证码"]);
    const list = await peek(page, { type: "list", trashed: false });
    expect(list.items.find((i: { title: string }) => i.title === "延迟加载后新建的登录").sensitivity).toBe("high");
  });

  test("新建草稿换分组时敏感度跟着分组默认值走；手动选过就按手动的发", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("new-item-btn").click();
    const sens = page.getByRole("group", { name: "敏感度级别" });
    await expect(sens.getByRole("button", { name: "普通" })).toHaveAttribute("aria-pressed", "true");
    await page.locator("#edit-group-sel").selectOption({ label: "◆ 公司" });
    await expect(sens.getByRole("button", { name: "高敏感" })).toHaveAttribute("aria-pressed", "true");
    await sens.getByRole("button", { name: "普通" }).click();
    await page.getByTestId("edit-title-input").fill("公司分组里的普通条目");
    await page.getByTestId("save-item-btn").click();
    await expect(page.getByTestId("detail-title-heading")).toHaveText("公司分组里的普通条目");
    const [created] = await requests(page, "create_item");
    expect(created!.req.item.sensitivity).toBe("normal");
  });

  test("已有输入时再按 Ctrl+N / 新建不清空草稿；离开有未保存内容的页面用程序内确认框，从不弹原生对话框", async ({
    page
  }) => {
    // Tauri 的 WebView 里 window.confirm 可能不弹框直接返回 true，所以整个流程不能出现任何原生对话框
    const nativeDialogs: string[] = [];
    page.on("dialog", (d) => {
      nativeDialogs.push(`${d.type()}: ${d.message()}`);
      void d.accept();
    });
    await page.goto("/");
    const modal = page.getByTestId("confirm-modal");
    const title = page.getByTestId("edit-title-input");

    // 1. 新建草稿有内容：同类新建直接沿用，不问也不清空
    await page.getByTestId("new-item-btn").click();
    await title.fill("不能被清空的草稿");
    await page.locator("body").press("Control+n");
    await expect(title).toHaveValue("不能被清空的草稿");
    await page.getByTestId("new-item-btn").click();
    await expect(modal).toHaveCount(0);
    await expect(title).toHaveValue("不能被清空的草稿");

    // 草稿有内容时切到别的分组：先问，取消后内容还在
    await page.locator("nav .pw-tree-item", { hasText: "项目-ycc" }).click();
    await expect(modal).toBeVisible();
    await expect(page.getByTestId("confirm-modal-cancel")).toBeFocused();
    await page.getByTestId("confirm-modal-cancel").click();
    await expect(modal).toHaveCount(0);
    await expect(title).toHaveValue("不能被清空的草稿");

    // 确认后才离开
    await page.locator("nav .pw-side-home").click();
    await expect(modal).toBeVisible();
    await page.getByTestId("confirm-modal-ok").click();
    await expect(title).toHaveCount(0);
    await expect(page.getByTestId("vault-item-row").first()).toBeVisible();

    // 2. 编辑已有条目：点新建、Ctrl+N、切到别的页面都要先问
    await page.locator('[data-item-title="GitHub 个人主账号"]').getByTestId("open-detail-btn").click();
    await page.getByTestId("enter-edit-btn").click();
    await title.fill("GitHub 改了一半");

    await page.getByTestId("new-item-btn").click();
    await expect(modal).toBeVisible();
    await expect(modal).toContainText("正在编辑的修改还没保存");
    await expect(page.getByTestId("confirm-modal-cancel")).toBeFocused();
    // 框打开时背景不可操作，快捷键不动背景；Tab 不出框
    expect(await page.locator("main.pw-window-shell").evaluate((el) => (el as HTMLElement).inert)).toBe(true);
    await page.keyboard.press("Control+k");
    await page.keyboard.press("Tab");
    expect(await modal.evaluate((el) => el.contains(document.activeElement))).toBe(true);
    await page.keyboard.press("Tab");
    expect(await modal.evaluate((el) => el.contains(document.activeElement))).toBe(true);
    // Esc = 取消：留在原地、内容不变
    await page.keyboard.press("Escape");
    await expect(modal).toHaveCount(0);
    await expect(title).toHaveValue("GitHub 改了一半");
    await expect(page.getByTestId("save-item-btn")).toBeVisible();

    await page.locator("body").press("Control+n");
    await expect(modal).toBeVisible();
    await page.getByTestId("confirm-modal-cancel").click();
    await expect(title).toHaveValue("GitHub 改了一半");

    await page.getByRole("button", { name: /^日志/ }).click();
    await expect(modal).toBeVisible();
    await page.getByTestId("confirm-modal-cancel").click();
    await expect(title).toHaveValue("GitHub 改了一半");

    await page.getByTestId("nav-settings").click();
    await expect(modal).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(title).toHaveValue("GitHub 改了一半");

    // 编辑中输入搜索词：不离开编辑页
    await page.getByTestId("vault-search-input").fill("GitHub");
    await expect(title).toHaveValue("GitHub 改了一半");
    await page.getByTestId("vault-search-input").fill("");

    // 确认放弃 → 切到新建，原条目未被修改
    await page.getByTestId("new-item-btn").click();
    await expect(modal).toBeVisible();
    await page.getByTestId("confirm-modal-ok").click();
    await expect(modal).toHaveCount(0);
    await expect(title).toHaveValue("");
    await expect(page.locator(".pw-breadcrumb")).toContainText("新建条目");
    const list = await peek(page, { type: "list", trashed: false });
    expect(list.items.some((i: { title: string }) => i.title === "GitHub 改了一半")).toBe(false);

    expect(nativeDialogs).toEqual([]);
  });

  test("新建时点清除筛选只清筛选，不退出编辑、不丢输入", async ({ page }) => {
    await page.goto("/");
    await page.getByRole("group", { name: "按模板筛选" }).getByRole("button", { name: "数据库" }).click();
    await page.getByTestId("new-item-btn").click();
    await page.getByTestId("edit-title-input").fill("清筛选不丢");
    await page.getByTestId("clear-filter-btn").click();
    await expect(page.getByTestId("clear-filter-btn")).toHaveCount(0);
    await expect(page.getByTestId("edit-title-input")).toHaveValue("清筛选不丢");
  });

  test("本机接入：写入前发出的旧查询晚回来，不能把开关改回去（两个方向）", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-ai").click();
    const mcp = page.getByLabel("MCP 开关");
    await expect(mcp).toBeChecked();

    // 关：旧查询读到“开”，挂着回包
    let id = await hold(page, "channel_config:get", "after");
    await page.getByRole("button", { name: "刷新", exact: true }).click();
    await waitArrived(page, id);
    await mcp.click();
    await expect(page.getByText(/MCP已关闭/)).toBeVisible();
    await expect(mcp).not.toBeChecked();
    await release(page, id);
    await page.waitForTimeout(200);
    await expect(mcp).not.toBeChecked();
    await expect(page.getByTestId("channel-mcp-state")).toHaveText("已关闭");

    // 开：旧查询读到“关”
    id = await hold(page, "channel_config:get", "after");
    await page.getByRole("button", { name: "刷新", exact: true }).click();
    await waitArrived(page, id);
    await mcp.click();
    await expect(page.getByText(/MCP已打开/)).toBeVisible();
    await release(page, id);
    await page.waitForTimeout(200);
    await expect(mcp).toBeChecked();
    await expect(page.getByTestId("channel-mcp-state")).toHaveText("已开启");
  });

  test("本机接入：写入途中离开再回到设置，两个开关仍禁用，写完和 agent 一致", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-ai").click();
    const mcp = page.getByLabel("MCP 开关");
    await expect(mcp).toBeChecked();

    const id = await hold(page, "channel_config:set", "before");
    await mcp.click();
    await waitArrived(page, id);
    await expect(mcp).toBeDisabled();

    await page.getByTestId("settings-nav-cli").click();
    await expect(page.getByLabel("命令行开关")).toBeDisabled();

    await page.locator("nav .pw-side-home").click();
    await page.getByTestId("nav-settings").click();
    await expect(page.getByLabel("命令行开关")).toBeDisabled();
    await page.getByTestId("settings-nav-ai").click();
    await expect(mcp).toBeDisabled();
    await expect(mcp).toBeChecked();

    await release(page, id);
    await expect(mcp).not.toBeChecked();
    await expect(mcp).toBeEnabled();
    await expect(page.getByTestId("channel-mcp-state")).toHaveText("已关闭");
    await page.getByTestId("settings-nav-cli").click();
    await expect(page.getByLabel("命令行开关")).toBeEnabled();
    const agent = await peek(page, { type: "channel_config" });
    expect(agent.mcp).toBe(false);
  });

  test("本机接入：写入成功但之后刷新状态失败，不能说“未生效”", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-ai").click();
    const mcp = page.getByLabel("MCP 开关");
    await expect(mcp).toBeChecked();
    await failWhile(page, "status");
    await mcp.click();
    await expect(page.getByText(/MCP已关闭/)).toBeVisible();
    await page.waitForTimeout(300);
    await expect(page.getByText(/未生效/)).toHaveCount(0);
    await expect(mcp).not.toBeChecked();
    await stopFailing(page, "status");
  });

  test("本机接入：回包丢了按复查结果提示；复查也失败只说状态未知", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-ai").click();
    const mcp = page.getByLabel("MCP 开关");
    await expect(mcp).toBeChecked();

    // agent 已经执行，回包丢失 → 复查是关 → 按已关闭提示
    await failWhile(page, "channel_config:set", "after");
    await mcp.click();
    await expect(page.getByText(/MCP已关闭.*回包中断/)).toBeVisible();
    await expect(page.getByText(/未生效/)).toHaveCount(0);
    await expect(mcp).not.toBeChecked();

    // 回包丢失且复查失败 → 只说状态未知
    await failWhile(page, "channel_config:get", "before");
    await mcp.click();
    await expect(page.getByText(/MCP开关状态未知/)).toBeVisible();
    await expect(page.getByTestId("channel-unknown")).toBeVisible();
    await expect(page.getByText(/未生效/)).toHaveCount(0);
    await stopFailing(page, "channel_config:set");
    await stopFailing(page, "channel_config:get");
  });

  test("顶部刷新出错时给出提示，不留下未处理的 Promise 拒绝", async ({ page }) => {
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await page.goto("/");
    await expect(page.getByTestId("vault-item-row").first()).toBeVisible();
    await failWhile(page, "list_groups");
    await page.getByRole("button", { name: "刷新", exact: true }).click();
    await expect(page.getByText(/刷新失败/)).toBeVisible();
    await page.waitForTimeout(300);
    expect(errors).toEqual([]);
    await stopFailing(page, "list_groups");
  });

  test("本机确认弹窗：每次 Tab 焦点都在弹窗内，Ctrl+K 等快捷键不动背景，Esc 拒绝后焦点还原", async ({ page }) => {
    await page.goto("/");
    await page.locator('[data-item-title="公司 VPN 核心网关"]').getByTestId("open-detail-btn").click();
    const revealBtn = page.getByTestId("reveal-btn-f_vpnpwd01");
    await revealBtn.click();
    const dialog = page.getByRole("dialog").filter({ has: page.getByRole("heading", { name: "高敏感条目访问确认" }) });
    await expect(dialog).toBeVisible();
    await expect(dialog.getByRole("button", { name: /拒绝/ })).toBeFocused();
    const inside = () => dialog.evaluate((el) => el.contains(document.activeElement));

    for (const key of ["Tab", "Tab", "Tab", "Shift+Tab", "Shift+Tab", "Shift+Tab"]) {
      await page.keyboard.press(key);
      expect(await inside()).toBe(true);
    }
    for (const key of ["Control+k", "Control+n", "Control+l"]) {
      await page.keyboard.press(key);
      await expect(dialog).toBeVisible();
      expect(await inside()).toBe(true);
      await expect(page.getByTestId("detail-title-heading")).toHaveText("公司 VPN 核心网关");
    }
    // 背景不可交互
    expect(await page.locator("main.pw-window-shell").evaluate((el) => (el as HTMLElement).inert)).toBe(true);

    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    await expect(revealBtn).toBeFocused();
    await expect(page.locator("body")).not.toContainText("Demo$Vpn_9842");
  });

  test("本机确认弹窗按截止时间计时：计时器停顿后过期立即拒绝；过期后点确认也按拒绝", async ({ page }) => {
    await page.clock.install();
    await page.goto("/");
    await page.locator('[data-item-title="公司 VPN 核心网关"]').getByTestId("open-detail-btn").click();
    const dialog = page.getByRole("dialog").filter({ has: page.getByRole("heading", { name: "高敏感条目访问确认" }) });

    // 1. 暂停时钟后一次跳过 65 秒（每个定时器只触发一次）：应立即按拒绝关闭
    await page.getByTestId("reveal-btn-f_vpnpwd01").click();
    await expect(dialog).toBeVisible();
    let now = await page.evaluate(() => Date.now());
    await page.clock.pauseAt(now + 500);
    await page.clock.fastForward(65_000);
    await expect(dialog).toBeHidden();
    await expect(page.locator("body")).not.toContainText("Demo$Vpn_9842");
    await page.clock.resume();

    // 2. 系统时间越过截止时间但定时器还没触发：点“确认放行”也按拒绝处理
    await page.getByTestId("reveal-btn-f_vpnpwd01").click();
    await expect(dialog).toBeVisible();
    now = await page.evaluate(() => Date.now());
    await page.clock.pauseAt(now + 500);
    await page.clock.setSystemTime(now + 70_000);
    await dialog.getByRole("button", { name: "确认放行" }).click();
    await expect(dialog).toBeHidden();
    await expect(page.locator("body")).not.toContainText("Demo$Vpn_9842");
  });

  test("日志：侧栏计数和日志页一致；刷新和两个备份入口后两边一起更新", async ({ page }) => {
    await page.goto("/");
    await page.getByRole("button", { name: /^日志/ }).click();
    const entries = page.getByTestId("log-entry");
    const navCount = page.getByTestId("nav-log-count");
    const backupEntries = entries.filter({ hasText: "手动执行加密备份" });
    await expect(entries.first()).toBeVisible();
    const base = await entries.count();
    await expect(navCount).toHaveText(String(base));

    // 绕过界面改假数据：不刷新时页面不变，点刷新后正文和侧栏都变
    await peek(page, { type: "backup_now" });
    await page.waitForTimeout(200);
    await expect(entries).toHaveCount(base);
    await page.getByRole("button", { name: "刷新", exact: true }).click();
    await expect(entries).toHaveCount(base + 1);
    await expect(navCount).toHaveText(String(base + 1));
    await expect(backupEntries).toHaveCount(1);

    // 顶部立即备份
    await page.getByTestId("top-backup-btn").click();
    await expect(backupEntries).toHaveCount(2);
    await expect(navCount).toHaveText(String(base + 2));

    // 设置页立即备份后回到日志
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-backup").click();
    await page.getByTestId("settings-backup-btn").click();
    await expect(navCount).toHaveText(String(base + 3));
    await page.getByRole("button", { name: /^日志/ }).click();
    await expect(entries).toHaveCount(base + 3);
  });

  test("两个立即备份入口：各发一次请求、提示格式一致，设置页列表新增且不丢正在改的份数", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-backup").click();
    const rows = page.getByTestId("backup-row");
    await expect(rows.first()).toBeVisible();
    const before = await rows.count();
    await page.locator("#bk-keep").fill("9");

    await page.getByTestId("settings-backup-btn").click();
    await expect.poll(async () => (await requests(page, "backup_now")).length).toBe(1);
    await expect(page.getByText(/已完成本地加密备份 \(\d/).last()).toBeVisible();
    const first = await page.getByText(/已完成本地加密备份 \(/).last().textContent();
    await expect(rows).toHaveCount(Math.min(before + 1, 3));
    await expect(page.locator("#bk-keep")).toHaveValue("9");

    await page.getByTestId("top-backup-btn").click();
    await expect.poll(async () => (await requests(page, "backup_now")).length).toBe(2);
    await expect(page.getByText(/已完成本地加密备份 \(/).last()).toHaveText(first ?? "");
    await expect(page.locator("#bk-keep")).toHaveValue("9");
  });
});

test.describe("放弃确认复核回归（c513fe5c7 复核报告）", () => {
  const modalOf = (page: Page) => page.getByTestId("confirm-modal");
  const noNativeDialogs = (page: Page) => {
    const seen: string[] = [];
    page.on("dialog", (d) => {
      seen.push(d.message());
      void d.accept();
    });
    return seen;
  };

  test("保存后列表刷新还没回来时新建第二份草稿：刷新回来后第二份仍在", async ({ page }) => {
    const native = noNativeDialogs(page);
    await page.goto("/");
    await page.locator('[data-item-title="GitHub 个人主账号"]').getByTestId("open-detail-btn").click();
    await page.getByTestId("enter-edit-btn").click();
    await page.getByTestId("edit-title-input").fill("GitHub 改名 A");
    const id = await hold(page, "list_groups", "before");
    await page.getByTestId("save-item-btn").click();
    await waitArrived(page, id);
    await expect(page.getByTestId("detail-title-heading")).toHaveText("GitHub 改名 A");

    await page.getByTestId("new-item-btn").click();
    await expect(modalOf(page)).toHaveCount(0);
    await page.getByTestId("edit-title-input").fill("第二份草稿");
    await release(page, id);
    await page.waitForTimeout(300);
    await expect(page.getByTestId("edit-title-input")).toHaveValue("第二份草稿");
    await expect(page.locator(".pw-breadcrumb")).toContainText("新建条目");
    expect(native).toEqual([]);
  });

  test("新建保存：请求中按钮和表单禁用，create_item 只发一次；成功后立即结束新建，返回不误弹", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("new-item-btn").click();
    await page.getByTestId("edit-title-input").fill("只创建一次");
    const createHold = await hold(page, "create_item", "after");
    const save = page.getByTestId("save-item-btn");
    await save.click();
    await waitArrived(page, createHold);
    await expect(save).toBeDisabled();
    await expect(page.getByTestId("edit-title-input")).toBeDisabled();
    await expect(page.getByTestId("edit-field-val-0")).toBeDisabled();
    await save.click({ force: true });

    const refreshHold = await hold(page, "list_groups", "before");
    await release(page, createHold);
    await waitArrived(page, refreshHold);
    await expect(page.getByTestId("detail-title-heading")).toHaveText("只创建一次");
    await expect(save).toHaveCount(0);
    expect(await requests(page, "create_item")).toHaveLength(1);

    await page.getByTestId("detail-back-btn").click();
    await expect(modalOf(page)).toHaveCount(0);
    await expect(page.getByTestId("vault-item-row").first()).toBeVisible();
    await release(page, refreshHold);
    expect(await requests(page, "create_item")).toHaveLength(1);
  });

  test("修改保存：回包挂起时不能再输入，回包后显示保存结果", async ({ page }) => {
    await page.goto("/");
    await page.locator('[data-item-title="GitHub 个人主账号"]').getByTestId("open-detail-btn").click();
    await page.getByTestId("enter-edit-btn").click();
    await page.getByTestId("edit-title-input").fill("GitHub 提交中");
    const id = await hold(page, "update_item", "after");
    await page.getByTestId("save-item-btn").click();
    await waitArrived(page, id);
    await expect(page.getByTestId("edit-title-input")).toBeDisabled();
    await expect(page.locator("#edit-tags")).toBeDisabled();
    await release(page, id);
    await expect(page.getByTestId("detail-title-heading")).toHaveText("GitHub 提交中");
    expect(await requests(page, "update_item")).toHaveLength(1);
  });

  test("新建时切换模板：保留通用输入；会丢字段值时先确认，取消则模板和草稿都不变", async ({ page }) => {
    const native = noNativeDialogs(page);
    await page.goto("/");
    await page.getByTestId("new-item-btn").click();
    const tplSel = page.locator("#edit-tpl-sel");
    await page.getByTestId("edit-title-input").fill("换模板的草稿");
    await page.getByTestId("edit-notes-input").fill("通用备注");
    await page.locator("#edit-tags").fill("标签一");
    await page.getByTestId("edit-field-val-0").fill("keep_user");

    // 只有同名字段有值：直接切换，值带过去
    await tplSel.selectOption("database");
    await expect(modalOf(page)).toHaveCount(0);
    await expect(page.getByTestId("edit-title-input")).toHaveValue("换模板的草稿");
    await expect(page.getByTestId("edit-notes-input")).toHaveValue("通用备注");
    await expect(page.locator("#edit-tags")).toHaveValue("标签一");
    await expect(page.getByTestId("edit-field-val-3")).toHaveValue("keep_user");

    // 填一个新模板没有的字段（主机），再切回登录：先确认
    await page.getByTestId("edit-field-val-0").fill("db.demo.internal");
    await tplSel.selectOption("login");
    await expect(modalOf(page)).toBeVisible();
    await expect(modalOf(page)).toContainText("主机");
    await page.getByTestId("confirm-modal-cancel").click();
    await expect(tplSel).toHaveValue("database");
    await expect(page.getByTestId("edit-field-val-0")).toHaveValue("db.demo.internal");
    await expect(page.getByTestId("edit-title-input")).toHaveValue("换模板的草稿");

    await tplSel.selectOption("login");
    await page.getByTestId("confirm-modal-ok").click();
    await expect(tplSel).toHaveValue("login");
    await expect(page.getByTestId("edit-title-input")).toHaveValue("换模板的草稿");
    await expect(page.getByTestId("edit-notes-input")).toHaveValue("通用备注");
    await expect(page.getByTestId("edit-field-val-0")).toHaveValue("keep_user");
    expect(native).toEqual([]);
  });

  test("编辑中不能移入回收站，不发 trash_item，输入还在", async ({ page }) => {
    await page.goto("/");
    await page.locator('[data-item-title="GitHub 个人主账号"]').getByTestId("open-detail-btn").click();
    await expect(page.getByTestId("trash-item-btn")).toBeEnabled();
    await page.getByTestId("enter-edit-btn").click();
    await page.getByTestId("edit-title-input").fill("GitHub 还没保存");
    const trash = page.getByTestId("trash-item-btn");
    await expect(trash).toBeDisabled();
    await trash.click({ force: true });
    await page.waitForTimeout(200);
    expect(await requests(page, "trash_item")).toHaveLength(0);
    await expect(page.getByTestId("edit-title-input")).toHaveValue("GitHub 还没保存");
  });

  test("有未保存内容时手动锁定（按钮、Ctrl+L）先确认；取消留在原地，确认才锁定", async ({ page }) => {
    const native = noNativeDialogs(page);
    await page.goto("/");
    await page.getByTestId("new-item-btn").click();
    await page.getByTestId("edit-title-input").fill("锁定前的草稿");

    await page.getByRole("button", { name: /锁定 \(Ctrl\+L\)/ }).click();
    await expect(modalOf(page)).toBeVisible();
    await expect(page.getByTestId("confirm-modal-ok")).toHaveText("放弃并立即锁定");
    await page.getByTestId("confirm-modal-cancel").click();
    await expect(page.getByTestId("edit-title-input")).toHaveValue("锁定前的草稿");
    expect(await requests(page, "lock")).toHaveLength(0);

    await page.locator("body").press("Control+l");
    await expect(modalOf(page)).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("edit-title-input")).toHaveValue("锁定前的草稿");
    expect(await requests(page, "lock")).toHaveLength(0);

    await page.locator("body").press("Control+l");
    await page.getByTestId("confirm-modal-ok").click();
    await expect(page.getByRole("heading", { name: "密码库已锁定" })).toBeVisible();
    expect(await requests(page, "lock")).toHaveLength(1);
    expect(native).toEqual([]);
  });

  test("未保存判断按实际改动：没改不弹；只改字段名 / 敏感度 / AI 可读也算改动", async ({ page }) => {
    await page.goto("/");
    const modal = modalOf(page);
    // 进入编辑但什么都没改：返回不弹
    await page.locator('[data-item-title="GitHub 个人主账号"]').getByTestId("open-detail-btn").click();
    await page.getByTestId("enter-edit-btn").click();
    await page.getByTestId("detail-back-btn").click();
    await expect(modal).toHaveCount(0);
    await expect(page.getByTestId("vault-item-row").first()).toBeVisible();

    // 只改 AI 可读：返回要确认；“放弃修改”按钮直接回到查看页
    await page.locator('[data-item-title="GitHub 个人主账号"]').getByTestId("open-detail-btn").click();
    await page.getByTestId("enter-edit-btn").click();
    await page.getByLabel("AI 可读开关").click();
    await page.getByTestId("detail-back-btn").click();
    await expect(modal).toBeVisible();
    await page.getByTestId("confirm-modal-cancel").click();
    await page.getByTestId("discard-edit-btn").click();
    await expect(page.getByTestId("enter-edit-btn")).toBeVisible();
    await page.getByTestId("detail-back-btn").click();
    await expect(modal).toHaveCount(0);

    // 新建只改一个字段名：返回要确认
    await page.getByTestId("new-item-btn").click();
    await page.getByLabel("字段显示名").first().fill("登录名");
    await page.getByTestId("detail-back-btn").click();
    await expect(modal).toBeVisible();
    await page.getByTestId("confirm-modal-ok").click();
    await expect(page.getByTestId("vault-item-row").first()).toBeVisible();

    // 新建只选高敏感：同类新建不重置；Ctrl+K 和搜索不离开
    await page.getByTestId("new-item-btn").click();
    const sens = page.getByRole("group", { name: "敏感度级别" });
    await sens.getByRole("button", { name: "高敏感" }).click();
    await page.getByTestId("new-item-btn").click();
    await expect(modal).toHaveCount(0);
    await expect(sens.getByRole("button", { name: "高敏感" })).toHaveAttribute("aria-pressed", "true");
    await page.locator("body").press("Control+k");
    await expect(page.getByTestId("vault-search-input")).toBeFocused();
    await page.getByTestId("vault-search-input").fill("GitHub");
    await expect(page.getByTestId("edit-title-input")).toBeVisible();
    await expect(sens.getByRole("button", { name: "高敏感" })).toHaveAttribute("aria-pressed", "true");
    // 删一个字段也算改动
    await page.getByTestId("vault-search-input").fill("");
    await sens.getByRole("button", { name: "普通" }).click();
    await page.getByTestId("new-item-btn").click();
    await page.getByRole("button", { name: "删除" }).first().click();
    await page.getByTestId("detail-back-btn").click();
    await expect(modal).toBeVisible();
    await page.keyboard.press("Escape");
  });

  test("放弃框开着时密码库在别处被锁：框关掉、待执行的跳转取消，解锁页可以直接操作", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("new-item-btn").click();
    await page.getByTestId("edit-title-input").fill("会被外部锁定清掉的草稿");
    await page.getByTestId("detail-back-btn").click();
    await expect(modalOf(page)).toBeVisible();

    await peek(page, { type: "lock" });
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await expect(page.getByRole("heading", { name: "密码库已锁定" })).toBeVisible();
    await expect(modalOf(page)).toHaveCount(0);
    expect(await page.locator("main.pw-window-shell").evaluate((el) => (el as HTMLElement).inert)).toBe(false);
    const pwd = page.getByTestId("unlock-password-input");
    await pwd.fill("Demo-Final-Vault-2026!");
    await expect(pwd).toHaveValue("Demo-Final-Vault-2026!");
  });

  test("放弃框开着时迟到的本机确认排队：先只处理放弃框，Esc 只关最上层，关了再出本机确认", async ({ page }) => {
    await page.goto("/");
    await page.locator('[data-item-title="公司 VPN 核心网关"]').getByTestId("open-detail-btn").click();
    await page.getByTestId("enter-edit-btn").click();
    const id = await hold(page, "reveal", "before");
    await page.getByTestId("edit-notes-unlock-btn").click();
    await waitArrived(page, id);
    await page.getByTestId("edit-title-input").fill("VPN 改了一半");
    await page.getByTestId("new-item-btn").click();
    const modal = modalOf(page);
    await expect(modal).toBeVisible();

    await release(page, id);
    await page.waitForTimeout(300);
    const hello = page.getByRole("heading", { name: "高敏感条目访问确认" });
    await expect(hello).toHaveCount(0);
    expect(await modal.evaluate((el) => el.contains(document.activeElement))).toBe(true);

    await page.keyboard.press("Escape");
    await expect(modal).toHaveCount(0);
    await expect(hello).toBeVisible();
    await expect(page.getByTestId("edit-title-input")).toHaveValue("VPN 改了一半");
    await page.keyboard.press("Escape");
    await expect(hello).toHaveCount(0);
    await expect(page.getByTestId("edit-title-input")).toHaveValue("VPN 改了一半");
  });
});

test("列表排序、选中、分区记忆和键盘菜单", async ({ page }) => {
  await page.goto("/");
  const rows = page.getByTestId("vault-item-row");
  await expect(rows.first()).toHaveClass(/pw-list-row/);
  await page.getByRole("button", { name: "名称", exact: true }).click();
  await page.getByRole("button", { name: "常用类型" }).click();
  await page.reload();
  await expect(page.getByRole("button", { name: "常用类型" })).toHaveAttribute("aria-expanded", "false");
  await expect(page.locator('[aria-sort="ascending"]')).toContainText("名称");
  await rows.first().click();
  await page.keyboard.press("ArrowDown");
  await expect(rows.nth(1)).toBeFocused();
  await expect(rows.nth(1)).toHaveClass(/is-selected/);
  await page.keyboard.press("Shift+F10");
  const menu = page.getByRole("menu");
  await expect(menu).toBeVisible();
  await page.keyboard.press("ArrowUp");
  await expect(menu.getByText("移入回收站")).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(menu).toBeHidden();
  await expect(rows.nth(1)).toBeFocused();
  await page.keyboard.press("ContextMenu");
  await page.keyboard.press("Enter");
  await expect(page.getByTestId("detail-title-heading")).toBeVisible();
});

test("卡片右键复制高敏用户名需要本机确认，回收站操作可取消", async ({ page }) => {
  await page.goto("/");
  await page.getByTestId("view-grid-btn").click();
  const row = page.locator('[data-item-title="公司 VPN 核心网关"]');
  const menu = page.getByRole("menu");
  await row.click({ button: "right" });
  await menu.getByText("复制用户名").click();
  await expect(menu).toBeHidden();
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toBeHidden();
  await row.click({ button: "right" });
  await menu.getByText("移入回收站").click();
  await page.getByTestId("confirm-modal-cancel").click();
  await expect(page.getByTestId("confirm-modal")).toBeHidden();
  await expect(row).toBeVisible();
});

test("窄窗口列表右键不跳详情，菜单避让边缘，点击外部关闭，确认删除后刷新", async ({ page }) => {
  await page.setViewportSize({ width: 920, height: 700 });
  await page.goto("/");
  const row = page.locator('[data-item-title="GitHub 个人主账号"]');
  const menu = page.getByRole("menu");
  await row.click({ button: "right", position: { x: 600, y: 12 } });
  await expect(menu).toBeVisible();
  const box = (await menu.boundingBox())!;
  expect(box.x + box.width).toBeLessThanOrEqual(920);
  await page.getByTestId("vault-search-input").click();
  await expect(menu).toBeHidden();
  await row.click({ button: "right" });
  await menu.getByText("移入回收站").click();
  await page.getByTestId("confirm-modal-ok").click();
  await expect(row).toHaveCount(0);
  await expect(page.getByTestId("list-visible-count")).toHaveText("9 项");
  await page.keyboard.press("Control+b");
  await expect(page.getByRole("button", { name: "切换侧栏" })).toHaveAttribute("aria-expanded", "false");
  await page.reload();
  await expect(page.getByRole("button", { name: "切换侧栏" })).toHaveAttribute("aria-expanded", "false");
});

test.describe("设置页分类导航、AI 接入与命令行", () => {
  test("设置分类切换、键盘导航、记住上次选择与窄窗口布局", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("nav-settings").click();

    const appearanceNav = page.getByTestId("settings-nav-appearance");
    await expect(appearanceNav).toHaveAttribute("aria-selected", "true");
    await expect(page.getByTestId("font-select")).toBeVisible();

    // 键盘方向键切换分类
    await appearanceNav.focus();
    await page.keyboard.press("ArrowDown");
    await expect(page.getByTestId("settings-nav-quick")).toHaveAttribute("aria-selected", "true");
    await expect(page.getByTestId("quick-shortcut")).toBeVisible();

    await page.keyboard.press("ArrowDown");
    await expect(page.getByTestId("settings-nav-ai")).toHaveAttribute("aria-selected", "true");
    await expect(page.getByLabel("MCP 开关")).toBeVisible();

    await page.keyboard.press("ArrowDown");
    await expect(page.getByTestId("settings-nav-cli")).toHaveAttribute("aria-selected", "true");
    await expect(page.getByLabel("命令行开关")).toBeVisible();

    // 逐一点击剩余分类
    await page.getByTestId("settings-nav-backup").click();
    await expect(page.getByTestId("settings-backup-btn")).toBeVisible();

    await page.getByTestId("settings-nav-migration").click();
    await expect(page.getByRole("button", { name: "执行导入" })).toBeVisible();

    await page.getByTestId("settings-nav-sync").click();
    await expect(page.getByText("自建服务器同步")).toBeVisible();

    await page.getByTestId("settings-nav-security").click();
    await expect(page.getByRole("button", { name: "更新主密码" })).toBeVisible();

    // 记住上次选择：刷新后回到设置仍停在安全维护
    expect(await page.evaluate(() => localStorage.getItem("pw.settings.section"))).toBe("security");
    await page.reload();
    await page.getByTestId("nav-settings").click();
    await expect(page.getByTestId("settings-nav-security")).toHaveAttribute("aria-selected", "true");
    await expect(page.getByTestId("settings-nav")).toHaveAttribute("aria-orientation", "vertical");
    await expect(page.getByRole("button", { name: "更新主密码" })).toBeVisible();

    // 窄窗口：分类导航在内容上方不挤坏，aria-orientation 切换为 horizontal，全部在视口宽度内
    await page.setViewportSize({ width: 920, height: 720 });
    await expect(page.getByTestId("settings-nav")).toHaveAttribute("aria-orientation", "horizontal");
    const navBox = (await page.getByTestId("settings-nav").boundingBox())!;
    const panelBox = (await page.getByTestId("settings-panel").boundingBox())!;
    expect(navBox.y + navBox.height).toBeLessThanOrEqual(panelBox.y + 4);
    expect(panelBox.x + panelBox.width).toBeLessThanOrEqual(920);
  });

  test("AI 接入：本地 stdio 状态、客户端标签、复制、程序内确认框一键写入，以及能力表、无障碍关联与日志直达", async ({ page }) => {
    const nativeDialogs: string[] = [];
    page.on("dialog", (d) => {
      nativeDialogs.push(d.message());
      void d.accept();
    });

    await page.goto("/");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-ai").click();

    // 未进入 HTTP 子标签时不会提前请求 mcp_http_config（不提前拉 Token）
    expect(await requests(page, "mcp_http_config")).toHaveLength(0);

    // 验证所有 tab 的 aria-controls 引用的 tabpanel 均存在于 DOM 且带对应 aria-labelledby
    const a11yOk = await page.evaluate(() => {
      const tabs = Array.from(document.querySelectorAll<HTMLElement>('[role="tab"][aria-controls]'));
      if (tabs.length === 0) return false;
      for (const tab of tabs) {
        const panelId = tab.getAttribute("aria-controls")!;
        const panel = document.getElementById(panelId);
        if (!panel || panel.getAttribute("role") !== "tabpanel") return false;
        if (tab.getAttribute("aria-selected") === "true" && panel.getAttribute("aria-labelledby") !== tab.id) {
          return false;
        }
      }
      return true;
    });
    expect(a11yOk).toBe(true);

    // 状态卡片：pw 版本、路径、PATH
    await expect(page.getByTestId("pw-cli-version")).toContainText("0.1.0-mock");
    await expect(page.getByTestId("pw-cli-path")).toContainText("/usr/bin/pw");
    await expect(page.getByTestId("pw-cli-onpath")).toContainText("可直接找到 pw");

    // Claude Code：未配置，显示命令并可复制；确认框说明走 claude 命令、不产生备份
    await expect(page.getByTestId("mcp-client-state")).toHaveText("未配置");
    await expect(page.getByTestId("mcp-stdio-code")).toContainText("claude mcp add --scope user pw -- /usr/bin/pw mcp");
    await page.getByTestId("mcp-stdio-copy-btn").click();
    await expect(page.getByText(/已复制.*Claude Code/)).toBeVisible();
    await page.getByTestId("mcp-install-btn").click();
    await expect(page.getByTestId("confirm-modal")).toContainText("不产生备份");
    await page.getByTestId("confirm-modal-cancel").click();

    // Codex：已配置，显示 TOML
    await page.getByTestId("mcp-client-tab-codex").click();
    await expect(page.getByTestId("mcp-client-state")).toHaveText("已配置");
    await expect(page.getByTestId("mcp-stdio-code")).toContainText("[mcp_servers.pw]");

    // VS Code：配置无法解析，不可写，配置使用 servers 键
    await page.getByTestId("mcp-client-tab-vscode").click();
    await expect(page.getByTestId("mcp-client-state")).toHaveText("配置无法解析");
    await expect(page.getByTestId("mcp-install-btn")).toHaveCount(0);
    await expect(page.getByTestId("mcp-stdio-code")).toContainText('"servers"');

    // Cursor：未配置 → 一键写入 → 程序内确认框 → 取消不变 → 确认写入成功并变已配置
    await page.getByTestId("mcp-client-tab-cursor").click();
    await expect(page.getByTestId("mcp-client-state")).toHaveText("未配置");
    await page.getByTestId("mcp-install-btn").click();
    const modal = page.getByTestId("confirm-modal");
    await expect(modal).toBeVisible();
    await expect(modal).toContainText("~/.cursor/mcp.json");
    await expect(modal).toContainText("备份");
    await page.getByTestId("confirm-modal-cancel").click();
    await expect(page.getByTestId("mcp-client-state")).toHaveText("未配置");

    await page.getByTestId("mcp-install-btn").click();
    await page.getByTestId("confirm-modal-ok").click();
    await expect(page.getByTestId("mcp-install-result")).toContainText("~/.cursor/mcp.json");
    await expect(page.getByTestId("mcp-install-result")).toContainText(".pw-backup-");
    await expect(page.getByTestId("mcp-client-state")).toHaveText("已配置");

    // 能力标签：8 个工具齐全，run 注明 HTTP 方式默认不提供
    await page.getByTestId("ai-tab-capabilities").click();
    const capTable = page.getByTestId("mcp-capabilities-table");
    for (const tool of ["list", "search", "get_ref", "run", "create", "update", "get", "totp"]) {
      await expect(capTable.getByRole("cell", { name: tool, exact: true })).toBeVisible();
    }
    await expect(capTable).toContainText("HTTP 方式默认不提供");

    // 查看 MCP 调用记录：跳到日志页并预选 mcp 筛选
    await page.getByTestId("ai-tab-connect").click();
    await page.getByTestId("open-mcp-logs-btn").click();
    await expect(page.getByRole("heading", { name: /访问日志/ })).toBeVisible();
    await expect(page.getByRole("button", { name: "mcp", exact: true })).toHaveClass(/is-active/);
    const logRows = page.getByTestId("log-entry");
    await expect(logRows.first()).toContainText("mcp");
    expect(await logRows.count()).toBeGreaterThanOrEqual(1);
    for (let i = 0; i < (await logRows.count()); i++) {
      await expect(logRows.nth(i)).toContainText("mcp");
    }

    expect(nativeDialogs).toEqual([]);
  });

  test("AI 接入：找不到 pw 时不可一键写入", async ({ page }) => {
    await page.goto("/?pw_missing=1");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-ai").click();
    await expect(page.getByTestId("pw-cli-path")).toContainText("未找到可执行文件");
    await expect(page.getByTestId("mcp-install-btn")).toHaveCount(0);
  });

  test("AI 接入：HTTP 服务开关、allow_run 确认、端口校验与占用报错、Token 防绕过复制、轮换乱序防回滚与锁定隐藏", async ({ page }) => {
    // 拦截 navigator.clipboard.writeText 记录写入内容，不在断言里输出明文 Token
    await page.addInitScript(() => {
      (window as unknown as { __pwClip: string }).__pwClip = "";
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: {
          writeText: async (t: string) => {
            (window as unknown as { __pwClip: string }).__pwClip = t;
          },
          readText: async () => (window as unknown as { __pwClip: string }).__pwClip
        }
      });
    });

    await page.goto("/");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-ai").click();
    await page.getByTestId("mcp-subtab-http").click();

    // 说明文案（含不提供远程访问，环境变量命令不含明文占位符）
    await expect(page.getByText(/仅监听.*127\.0\.0\.1/)).toBeVisible();
    await expect(page.getByText(/不提供远程访问/)).toBeVisible();
    await expect(page.getByText(/Read-Host -MaskInput/)).toBeVisible();
    await expect(page.getByText(/read -rs PW_MCP_TOKEN/)).toBeVisible();
    await expect(page.getByTestId("mcp-http-status")).toHaveText("未启用");
    await expect(page.getByTestId("statusbar-mcp-http")).toHaveCount(0);

    // MCP 总开关关着时开启 HTTP：提示 MCP 总开关关闭、服务不会运行
    await page.getByLabel("MCP 开关").uncheck();
    await expect(page.getByTestId("channel-mcp-state")).toHaveText("已关闭");
    await page.getByLabel("HTTP 服务开关").check();
    await expect(page.getByText(/MCP 总开关关闭，HTTP 服务不会运行/)).toBeVisible();
    await expect(page.getByTestId("mcp-http-status")).toContainText("已暂停");
    await expect(page.getByTestId("statusbar-mcp-http")).toHaveCount(0);

    // 重开 MCP 总开关 → HTTP 自动恢复运行，状态栏出现 MCP HTTP :7865
    await page.getByLabel("MCP 开关").check();
    await expect(page.getByTestId("mcp-http-status")).toHaveText("运行中");
    await expect(page.getByTestId("statusbar-mcp-http")).toHaveText("MCP HTTP :7865");

    // HTTP allow_run 默认关；打开要确认，取消不生效，确认后打开，关闭无需确认
    const allowRun = page.getByLabel("HTTP 允许 run 开关");
    await expect(allowRun).not.toBeChecked();
    await allowRun.click();
    const modal = page.getByTestId("confirm-modal");
    await expect(modal).toBeVisible();
    await expect(modal).toContainText("HTTP 方式只靠 Token 认证");
    await page.getByTestId("confirm-modal-cancel").click();
    await expect(allowRun).not.toBeChecked();

    await allowRun.click();
    await expect(modal).toBeVisible();
    await page.getByTestId("confirm-modal-ok").click();
    await expect(allowRun).toBeChecked();
    await expect(page.getByTestId("mcp-http-allow-run-state")).toHaveText("已允许");

    await allowRun.click();
    await expect(modal).toHaveCount(0);
    await expect(allowRun).not.toBeChecked();

    // 各客户端 HTTP 配置不写 Token 明文，按客户端写法引用
    await expect(page.getByTestId("mcp-http-config-code")).toContainText("${PW_MCP_TOKEN}");
    await page.getByTestId("mcp-http-client-codex").click();
    await expect(page.getByTestId("mcp-http-config-code")).toContainText('bearer_token_env_var = "PW_MCP_TOKEN"');
    await page.getByTestId("mcp-http-client-vscode").click();
    await expect(page.getByTestId("mcp-http-config-code")).toContainText('"servers"');
    await expect(page.getByTestId("mcp-http-config-code")).toContainText("${input:pw-mcp-token}");

    // 端口校验（范围外）
    await page.getByTestId("mcp-http-port-input").fill("80");
    await page.getByTestId("mcp-http-save-btn").click();
    await expect(page.getByTestId("mcp-http-port-error")).toContainText("1024");
    await expect(page.getByTestId("statusbar-mcp-http")).toHaveText("MCP HTTP :7865");

    // 端口 7866 模拟被占用
    await page.getByTestId("mcp-http-port-input").fill("7866");
    await page.getByTestId("mcp-http-save-btn").click();
    await expect(page.getByTestId("mcp-http-error")).toContainText("7866");
    await expect(page.getByTestId("mcp-http-status")).toHaveText("启动失败");
    await expect(page.getByTestId("statusbar-mcp-http")).toHaveCount(0);

    // 改回 7865 恢复运行
    await page.getByTestId("mcp-http-port-input").fill("7865");
    await page.getByTestId("mcp-http-save-btn").click();
    await expect(page.getByTestId("mcp-http-status")).toHaveText("运行中");
    await expect(page.getByTestId("mcp-http-error")).toHaveCount(0);
    await expect(page.getByTestId("statusbar-mcp-http")).toHaveText("MCP HTTP :7865");

    // Token：默认遮住 → 显示 → 原生 Ctrl+C 被拦截（不写进剪贴板）→ 专用复制按钮可用且文案无固定 30s
    const tokenDisplay = page.getByTestId("mcp-http-token-display");
    await expect(tokenDisplay).toContainText("••••");
    await expect(tokenDisplay).toHaveCSS("user-select", "none");
    await page.getByTestId("mcp-http-token-reveal").click();

    // 在页面内记下 token1 哈希/原文对比，不把明文带进断言期望值
    const firstCheck = await page.evaluate(() => {
      const el = document.querySelector<HTMLElement>('[data-testid="mcp-http-token-display"]');
      const txt = el?.textContent?.trim() ?? "";
      (window as unknown as { __pwToken1: string }).__pwToken1 = txt;
      return { okLen: txt.length >= 32, hasBullet: txt.includes("•") };
    });
    expect(firstCheck).toEqual({ okLen: true, hasBullet: false });

    // 对显示的 Token 区域按 Ctrl+C：被拦截，提示用复制按钮，剪贴板里没有 Token
    await tokenDisplay.focus();
    await page.keyboard.press("Control+c");
    await expect(page.getByText(/请用复制按钮/)).toBeVisible();
    const leakedByNativeCopy = await page.evaluate(() => {
      const w = window as unknown as { __pwClip: string; __pwToken1: string };
      return w.__pwClip.includes(w.__pwToken1);
    });
    expect(leakedByNativeCopy).toBe(false);

    // 专用复制按钮
    await page.getByTestId("mcp-http-token-copy").click();
    await expect(page.getByText("已复制 Bearer Token（不进系统剪贴板历史）")).toBeVisible();
    const copiedByButton = await page.evaluate(() => {
      const w = window as unknown as { __pwClip: string; __pwToken1: string };
      return w.__pwClip === w.__pwToken1;
    });
    expect(copiedByButton).toBe(true);

    // 轮换确认框提及 VS Code，取消后 Token 不变
    await page.getByTestId("mcp-http-token-rotate").click();
    await expect(modal).toBeVisible();
    await expect(modal).toContainText("VS Code");
    await page.getByTestId("confirm-modal-cancel").click();
    const unchangedAfterCancel = await page.evaluate(() => {
      const txt = document.querySelector('[data-testid="mcp-http-token-display"]')?.textContent?.trim() ?? "";
      return txt === (window as unknown as { __pwToken1: string }).__pwToken1;
    });
    expect(unchangedAfterCancel).toBe(true);

    // 乱序回归：旧查询挂起后执行轮换，旧查询晚回来不能把旧 Token 盖回来
    const staleQueryId = await hold(page, "mcp_http_config", "after");
    await page.getByTestId("mcp-http-refresh-btn").click();
    await waitArrived(page, staleQueryId);

    await page.getByTestId("mcp-http-token-rotate").click();
    await page.getByTestId("confirm-modal-ok").click();
    await expect(tokenDisplay).toContainText("••••");

    await release(page, staleQueryId);
    await page.waitForTimeout(200);

    await page.getByTestId("mcp-http-token-reveal").click();
    const rotatedCheck = await page.evaluate(() => {
      const txt = document.querySelector('[data-testid="mcp-http-token-display"]')?.textContent?.trim() ?? "";
      const oldTok = (window as unknown as { __pwToken1: string }).__pwToken1;
      (window as unknown as { __pwToken2: string }).__pwToken2 = txt;
      return { okLen: txt.length >= 32, changed: txt !== oldTok };
    });
    expect(rotatedCheck).toEqual({ okLen: true, changed: true });

    // 离开 HTTP 子标签再切回：已显示状态复位（重新遮住）
    await page.getByTestId("mcp-subtab-stdio").click();
    await page.getByTestId("mcp-subtab-http").click();
    await expect(tokenDisplay).toContainText("••••");

    // 锁定时不显示 Token，提示“解锁后可查看 Token”
    const statusHold = await hold(page, "status", "before");
    await peek(page, { type: "lock" });
    await page.getByTestId("mcp-http-refresh-btn").click();
    await expect(page.getByTestId("mcp-http-token-locked")).toContainText("解锁后可查看 Token");
    const leakedWhileLocked = await page.evaluate(() => {
      const body = document.body.textContent ?? "";
      const w = window as unknown as { __pwToken1: string; __pwToken2: string };
      return body.includes(w.__pwToken1) || body.includes(w.__pwToken2);
    });
    expect(leakedWhileLocked).toBe(false);
    await expect(page.getByTestId("mcp-http-token-reveal")).toHaveCount(0);
    await release(page, statusHold);
  });

  test("AI 接入：权限页加载失败显示状态未知与重试；关闭 AI 可读时禁用其他行并可跳转详情", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-ai").click();

    // 模拟 list 返回 error（库已锁定）：不能说“没有 AI 可读条目”，应显示“权限状态未知”和重试按钮
    const statusHold = await hold(page, "status", "before");
    await peek(page, { type: "lock" });
    await page.getByTestId("ai-tab-permissions").click();
    await expect(page.getByTestId("perm-error")).toContainText("权限状态未知");
    await expect(page.getByTestId("perm-retry-btn")).toBeVisible();
    await expect(page.getByText(/当前没有开启「AI 可读」的条目/)).toHaveCount(0);

    // 恢复解锁并点击重试：正确显示条目
    await peek(page, { type: "unlock", password: "any" });
    await page.getByTestId("perm-retry-btn").click();
    await release(page, statusHold);

    await expect(page.getByText(/不能删除/)).toBeVisible();
    const aiRows = page.getByTestId("perm-ai-item");
    await expect(aiRows).toHaveCount(2);
    const dbRow = aiRows.filter({ hasText: "测试库 (PostgreSQL 16)" });
    const oaiRow = aiRows.filter({ hasText: "OpenAI 开发沙盒密钥" });
    await expect(dbRow).toBeVisible();

    // 关闭一条时其他行的按钮也应禁用，避免并发冲突
    const updHold = await hold(page, "update_item", "before");
    await dbRow.getByTestId("disable-ai-readable-btn").click();
    await waitArrived(page, updHold);
    await expect(oaiRow.getByTestId("disable-ai-readable-btn")).toBeDisabled();
    await release(page, updHold);

    await expect(page.getByText(/已关闭.*AI 可读/)).toBeVisible();
    await expect(aiRows).toHaveCount(1);
    const after = await peek(page, { type: "get_item", item_id: "22222222-2222-4222-8222-000000000004" });
    expect(after.ai_readable).toBe(false);

    // 点击高敏感条目跳到详情页
    const highRows = page.getByTestId("perm-high-item");
    await expect(highRows.first()).toBeVisible();
    await highRows.filter({ hasText: "公司 VPN 核心网关" }).getByRole("button").first().click();
    await expect(page.getByTestId("detail-title-heading")).toHaveText("公司 VPN 核心网关");
  });

  test("命令行页：开关、常用命令表、.pw.toml 示例与复制给 AI 的使用说明", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-cli").click();

    await expect(page.getByLabel("命令行开关")).toBeChecked();
    await expect(page.getByTestId("channel-cli-state")).toHaveText("已开启");
    const cmdTable = page.getByTestId("cli-commands-table");
    await expect(cmdTable.getByRole("cell", { name: "pw status", exact: true })).toBeVisible();
    await expect(cmdTable.getByRole("cell", { name: "pw run -- <命令>", exact: true })).toBeVisible();
    await expect(page.getByText(/OPENAI_API_KEY = "pw:\/\//)).toBeVisible();

    await page.getByTestId("copy-toml-btn").click();
    await expect(page.getByText("已复制 .pw.toml 示例")).toBeVisible();

    await page.getByTestId("copy-ai-rules-btn").click();
    await expect(page.getByText("已复制给 AI 的使用说明")).toBeVisible();
  });
});

test.describe("自动更新界面与关于与更新页", () => {
  test("关于页显示 GitHub 仓库：复制链接、打开走桌面命令（地址固定）", async ({ page }) => {
    await page.addInitScript(() => {
      (window as unknown as { __pwClip: string }).__pwClip = "";
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: {
          writeText: async (t: string) => {
            (window as unknown as { __pwClip: string }).__pwClip = t;
          },
          readText: async () => (window as unknown as { __pwClip: string }).__pwClip
        }
      });
    });
    await page.goto("/?update_delay=60000");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-about").click();

    const row = page.getByTestId("about-repo-row");
    await expect(row).toContainText("源代码");
    await expect(row).toContainText("MIT 开源");
    await expect(page.getByTestId("about-repo-url")).toHaveText("github.com/liu052100/1e9-PassWord");

    await page.getByTestId("about-repo-copy-btn").click();
    await expect(page.getByText("已复制仓库链接")).toBeVisible();
    expect(await page.evaluate(() => (window as unknown as { __pwClip: string }).__pwClip)).toBe(
      "https://github.com/liu052100/1e9-PassWord"
    );

    await page.getByTestId("about-repo-open-btn").click();
    await expect
      .poll(() => page.evaluate(() => window.__pwMockCtl.requests("open_repo").length))
      .toBe(1);
    // 打开命令不带任何参数：地址由程序写死，界面传不进去
    expect(await page.evaluate(() => window.__pwMockCtl.requests("open_repo")[0].req)).toEqual({});
  });

  test("关于与更新分类位于最后，键盘导航与 tabpanel 关联正常，默认检查已是最新", async ({ page }) => {
    await page.goto("/?update_delay=60000");
    await page.getByTestId("nav-settings").click();

    const tabs = page.getByTestId("settings-nav").getByRole("tab");
    await expect(tabs.last()).toHaveAttribute("data-testid", "settings-nav-about");

    await page.getByTestId("settings-nav-appearance").focus();
    await page.keyboard.press("End");

    const aboutTab = page.getByTestId("settings-nav-about");
    await expect(aboutTab).toHaveAttribute("aria-selected", "true");
    await expect(aboutTab).toHaveAttribute("aria-controls", "settings-panel");
    await expect(page.getByTestId("settings-panel")).toHaveAttribute("aria-labelledby", "settings-tab-about");

    await expect(page.getByTestId("update-current-version")).toHaveText("v0.1.1");
    await expect(page.getByTestId("update-last-checked")).toContainText("尚未检查");
    await expect(page.getByLabel("自动检查更新开关")).toBeChecked();
    await expect(
      page.getByText(/同步模式还会查询同步服务器。不会上传密码库数据/)
    ).toBeVisible();

    await page.getByTestId("update-check-btn").click();
    await expect(page.getByTestId("update-status-badge")).toHaveText("已是最新");
    expect((await requests(page, "update_check"))[0]!.req).toEqual({ mirror: null });
    await expect(page.getByTestId("update-up-to-date")).toContainText("当前已是最新版本");
    await expect(page.getByTestId("update-last-checked")).not.toContainText("尚未检查");
    await expect(page.getByTestId("statusbar-update-btn")).toHaveCount(0);

    // 刷新后仍记住停在关于与更新
    expect(await page.evaluate(() => localStorage.getItem("pw.settings.section"))).toBe("about");
    await page.reload();
    await page.getByTestId("nav-settings").click();
    await expect(page.getByTestId("settings-nav-about")).toHaveAttribute("aria-selected", "true");
  });

  test("有新版：自动检查后状态行提示 → 点进去 → 确认框 → 进度 → 完成", async ({ page }) => {
    const nativeDialogs: string[] = [];
    page.on("dialog", (d) => {
      nativeDialogs.push(d.message());
      void d.accept();
    });

    await page.goto("/?mode=sync&update=available&update_delay=250&update_step_ms=100");
    const statusBtn = page.getByTestId("statusbar-update-btn");
    await expect(statusBtn).toBeVisible();
    await expect(statusBtn).toContainText("有新版本 0.2.0");

    // 点击状态行按钮直达设置 → 关于与更新
    await statusBtn.click();
    await expect(page.getByTestId("settings-nav-about")).toHaveAttribute("aria-selected", "true");
    await expect(page.getByTestId("update-latest-version")).toContainText("0.2.0");
    await expect(page.getByTestId("update-pub-date")).toContainText("2026-12-20");
    await expect(page.getByTestId("update-notes")).toContainText("自动更新与多项体验改进");

    // 点「更新」先走程序内确认框；取消不触发安装
    await page.getByTestId("update-install-btn").click();
    const modal = page.getByTestId("confirm-modal");
    await expect(modal).toBeVisible();
    await expect(modal).toContainText("验证签名");
    await expect(modal).toContainText("后台代理");
    await expect(modal).toContainText("重新解锁");
    await page.getByTestId("confirm-modal-cancel").click();
    await expect(modal).toHaveCount(0);
    expect(await requests(page, "update_install")).toHaveLength(0);

    // 再次点「更新」并确认：显示进度条（含 aria-valuetext）和阶段文案，最终完成
    const installHold = await hold(page, "update_install", "after");
    await page.getByTestId("update-install-btn").click();
    await page.getByTestId("confirm-modal-ok").click();
    const progressBar = page.getByTestId("update-progress-bar");
    await expect(progressBar).toBeVisible();
    await expect(progressBar).toHaveAttribute("aria-valuetext", /下载中|验证签名|安装中/);
    await expect(page.getByTestId("update-stage-live")).toHaveAttribute("aria-live", "polite");
    await expect(page.getByTestId("update-install-stage")).toContainText(/下载中|验证签名|正在安装/);
    await waitArrived(page, installHold);
    await release(page, installHold);

    await expect(page.getByTestId("update-install-stage")).toContainText("安装程序已启动");
    await expect(page.getByTestId("update-install-btn")).toBeDisabled();
    const installReqs = await requests(page, "update_install");
    expect(installReqs).toHaveLength(1);
    const mirror = "https://vault.demo.example";
    expect((await requests(page, "update_check"))[0]!.req).toEqual({ mirror });
    expect(installReqs[0]!.req).toEqual({ expectedVersion: "0.2.0", mirror });
    expect(nativeDialogs).toEqual([]);
  });

  test("检查失败：显示中文断网原因与重试按钮，恢复后可重查成功", async ({ page }) => {
    await page.goto("/?update=check_fail&update_delay=60000");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-about").click();

    await page.getByTestId("update-check-btn").click();
    await expect(page.getByTestId("update-status-badge")).toHaveText("检查失败");
    await expect(page.getByTestId("update-check-error")).toContainText("无法连接 GitHub");
    await expect(page.getByTestId("statusbar-update-btn")).toHaveCount(0);

    await page.evaluate(() => window.__pwMockCtl.setUpdateScene?.("latest"));
    await page.getByTestId("update-check-retry-btn").click();
    await expect(page.getByTestId("update-status-badge")).toHaveText("已是最新");
    await expect(page.getByTestId("update-check-error")).toHaveCount(0);
  });

  test("安装失败（验签失败）：明确提示“签名验证失败，已停止安装”并提供重试", async ({ page }) => {
    await page.goto("/?update=verify_fail&update_delay=40&update_step_ms=20");
    await expect(page.getByTestId("statusbar-update-btn")).toBeVisible();
    await page.getByTestId("statusbar-update-btn").click();

    await page.getByTestId("update-install-btn").click();
    await page.getByTestId("confirm-modal-ok").click();

    const errBanner = page.getByTestId("update-install-error");
    await expect(errBanner).toBeVisible();
    await expect(errBanner).toContainText("签名验证失败，已停止安装");
    await expect(page.getByRole("button", { name: /跳过验签/ })).toHaveCount(0);

    await page.getByTestId("update-install-retry-btn").click();
    await expect(errBanner).toContainText("签名验证失败，已停止安装");
    expect(await requests(page, "update_install")).toHaveLength(2);

    // 重新检查后清掉旧的安装错误
    await page.getByTestId("update-check-btn").click();
    await expect(page.getByTestId("update-install-error")).toHaveCount(0);
  });

  test("安装进行中挡住新建/Ctrl+N/导入/进入编辑并提示，安装失败后恢复", async ({ page }) => {
    await page.goto("/?update=verify_fail&update_delay=40&update_step_ms=20");
    const manageGroups = page.getByRole("button", { name: "管理分组" });
    await manageGroups.click();
    await page.getByRole("button", { name: "编辑分组" }).first().click();
    const groupName = page.getByLabel("分组名称", { exact: true });
    await groupName.fill("更新前的分组草稿");
    await page.getByTestId("statusbar-update-btn").click();

    const checking = await hold(page, "update_check");
    await page.getByTestId("update-check-btn").click();
    await waitArrived(page, checking);
    await expect(page.getByTestId("update-install-btn")).toBeDisabled();
    await release(page, checking);

    // 挂起下载/安装，测试下载阶段挡住编辑类操作
    const installHold = await hold(page, "update_install", "before");
    await page.getByTestId("update-install-btn").click();
    await page.getByTestId("confirm-modal-ok").click();
    await waitArrived(page, installHold);

    // 新建条目按钮禁用，强点无效
    const newBtn = page.getByTestId("new-item-btn");
    await expect(newBtn).toBeDisabled();
    await newBtn.click({ force: true });
    await expect(page.getByTestId("edit-title-input")).toHaveCount(0);

    // 按 Ctrl+N 无效，且给出提示“正在更新，暂时不能编辑”
    await page.keyboard.press("Control+n");
    await expect(page.getByText("正在更新，暂时不能编辑")).toBeVisible();
    await expect(page.getByTestId("edit-title-input")).toHaveCount(0);

    // 导入按钮禁用
    await page.getByTestId("settings-nav-migration").click();
    await expect(page.getByTestId("run-import-btn")).toBeDisabled();

    await page.getByTestId("settings-nav-backup").click();
    await expect(page.getByLabel("自动加密备份开关").locator("input")).toBeDisabled();
    await expect(page.locator("#bk-dir")).toBeDisabled();
    await expect(page.locator("#bk-keep")).toBeDisabled();
    await expect(page.getByPlaceholder("从 .1e9pw")).toBeDisabled();
    for (const name of ["浏览", "保存设置", "验证并恢复"]) {
      await expect(page.getByRole("button", { name, exact: true })).toBeDisabled();
    }
    await page.getByTestId("settings-nav-sync").click();
    await expect(page.getByPlaceholder("https://vault.example.com")).toBeDisabled();
    await expect(page.getByPlaceholder(/一次性初始化码/)).toBeDisabled();
    await expect(page.getByRole("button", { name: "上传并开启同步" })).toBeDisabled();
    await page.getByTestId("settings-nav-security").click();
    for (const name of ["当前主密码", "新主密码", "确认新主密码"]) {
      await expect(page.getByPlaceholder(name, { exact: true })).toBeDisabled();
    }
    await expect(page.getByRole("button", { name: "更新主密码" })).toBeDisabled();

    await manageGroups.click();
    await expect(groupName).toHaveValue("更新前的分组草稿");
    await expect(groupName).toBeDisabled();
    await expect(page.getByLabel("分组图标")).toBeDisabled();
    await expect(page.locator('select[aria-label="默认敏感度"]')).toBeDisabled();
    for (const id of ["new-grp-icon", "new-grp-name", "new-grp-sens"]) {
      await expect(page.locator("#" + id)).toBeDisabled();
    }
    await expect(page.getByRole("button", { name: "新建分组" })).toBeDisabled();
    await expect(page.getByRole("button", { name: "编辑分组" }).first()).toBeDisabled();
    const saveGroup = page.getByRole("button", { name: "保存", exact: true });
    await expect(saveGroup).toBeDisabled();
    // 模拟绕过按钮禁用，处理函数仍须拦截。
    await saveGroup.evaluate((btn: HTMLButtonElement) => {
      btn.disabled = false;
      btn.click();
    });
    await expect(page.getByText("正在更新，暂时不能编辑")).toBeVisible();
    expect(await requests(page, "update_group")).toHaveLength(0);

    // 进入条目详情时“编辑条目”按钮禁用
    await page.locator("nav .pw-side-home").click();
    await page.locator('[data-item-title="GitHub 个人主账号"]').getByTestId("open-detail-btn").click();
    await expect(page.getByTestId("enter-edit-btn")).toBeDisabled();

    // 放行安装使其验签失败：编辑和新建恢复可用
    await release(page, installHold);
    await expect(newBtn).toBeEnabled();
    await expect(page.getByTestId("enter-edit-btn")).toBeEnabled();

    await page.keyboard.press("Control+n");
    await expect(page.getByTestId("edit-title-input")).toBeVisible();
  });

  test("安装器已启动后仍禁止填写和批准设备配对码", async ({ page }) => {
    await page.goto("/?mode=sync&update=available&update_delay=40&update_step_ms=0");
    await page.getByTestId("statusbar-update-btn").click();
    await page.getByTestId("update-install-btn").click();
    await page.getByTestId("confirm-modal-ok").click();
    await expect(page.getByTestId("update-install-stage")).toContainText("安装程序已启动");
    await page.getByTitle("设备", { exact: true }).click();
    await expect(page.getByPlaceholder("6 位配对码").first()).toBeDisabled();
    await expect(page.getByRole("button", { name: "批准加入" }).first()).toBeDisabled();
  });

  test("确认版本与实际版本不一致时：收到版本已变化错误后自动重查刷新说明，重新确认即可安装", async ({ page }) => {
    await page.goto("/?update=version_changed&update_delay=40&update_step_ms=20");
    await expect(page.getByTestId("statusbar-update-btn")).toContainText("有新版本 0.2.0");
    await page.getByTestId("statusbar-update-btn").click();

    await expect(page.getByTestId("update-latest-version")).toContainText("0.2.0");
    await page.getByTestId("update-install-btn").click();
    await expect(page.getByTestId("confirm-modal")).toContainText("0.2.0");
    await page.getByTestId("confirm-modal-ok").click();

    // 服务端版本已升至 0.2.1：自动重查并刷新版本和更新说明，不残留旧安装错误
    await expect(page.getByText(/发现的新版本已变化/)).toBeVisible();
    await expect(page.getByTestId("update-latest-version")).toContainText("0.2.1");
    await expect(page.getByTestId("update-notes")).toContainText("0.2.1 紧急修复说明");
    await expect(page.getByTestId("update-install-error")).toHaveCount(0);

    // 重新确认 0.2.1 后正常安装完成
    await page.getByTestId("update-install-btn").click();
    await expect(page.getByTestId("confirm-modal")).toContainText("0.2.1");
    await page.getByTestId("confirm-modal-ok").click();
    await expect(page.getByTestId("update-install-stage")).toContainText("安装程序已启动");

    const installReqs = await requests(page, "update_install");
    expect(installReqs.map((r) => r.req)).toEqual([
      { expectedVersion: "0.2.0", mirror: null },
      { expectedVersion: "0.2.1", mirror: null }
    ]);
  });

  test("关掉自动检查更新后，重启不再自动查、状态行不再出现提示；手动检查仍可用", async ({ page }) => {
    await page.goto("/?update=available&update_delay=60000");
    await page.getByTestId("nav-settings").click();
    await page.getByTestId("settings-nav-about").click();

    const sw = page.getByLabel("自动检查更新开关");
    await expect(sw).toBeChecked();
    await sw.uncheck();
    await expect(sw).not.toBeChecked();
    await expect(page.getByTestId("update-auto-state")).toHaveText("已关闭");
    expect(await page.evaluate(() => localStorage.getItem("pw.update.autoCheck"))).toBe("false");

    // 模拟重新启动（加速启动延迟为 30ms）：关着开关时不自动查、状态行不出现新版提示
    await page.goto("/?update=available&update_delay=30");
    await page.waitForTimeout(250);
    expect(await requests(page, "update_check")).toHaveLength(0);
    await expect(page.getByTestId("statusbar-update-btn")).toHaveCount(0);

    // 手动检查仍然可用
    await page.getByTestId("nav-settings").click();
    await expect(page.getByLabel("自动检查更新开关")).not.toBeChecked();
    await page.getByTestId("update-check-btn").click();
    await expect(page.getByTestId("update-latest-version")).toContainText("0.2.0");
    await expect(page.getByTestId("statusbar-update-btn")).toContainText("有新版本 0.2.0");
  });

  test("有未保存编辑内容时点状态行「有新版本」先弹出放弃确认框", async ({ page }) => {
    await page.goto("/?update=available&update_delay=40");
    await expect(page.getByTestId("statusbar-update-btn")).toBeVisible();

    await page.getByTestId("new-item-btn").click();
    await page.getByTestId("edit-title-input").fill("尚未保存的更新前草稿");

    await page.getByTestId("statusbar-update-btn").click();
    const modal = page.getByTestId("confirm-modal");
    await expect(modal).toBeVisible();
    await expect(modal).toContainText("还没保存");
    await page.getByTestId("confirm-modal-cancel").click();
    await expect(page.getByTestId("edit-title-input")).toHaveValue("尚未保存的更新前草稿");

    await page.getByTestId("statusbar-update-btn").click();
    await page.getByTestId("confirm-modal-ok").click();
    await expect(page.getByTestId("settings-nav-about")).toHaveAttribute("aria-selected", "true");
  });

  test("收到 update-warning 事件时以琥珀色警告条提示，不按错误展示", async ({ page }) => {
    await page.goto("/?update=install_warning&update_delay=40&update_step_ms=20");
    await expect(page.getByTestId("statusbar-update-btn")).toBeVisible();
    await page.getByTestId("statusbar-update-btn").click();

    await page.getByTestId("update-install-btn").click();
    await page.getByTestId("confirm-modal-ok").click();

    const warnBanner = page.getByTestId("update-install-warning");
    await expect(warnBanner).toBeVisible();
    await expect(warnBanner).toHaveClass(/pw-banner--amber/);
    await expect(warnBanner).toContainText("未能自动重启后台代理");
    await expect(page.getByTestId("update-install-error")).toHaveCount(0);
    await expect(page.getByTestId("update-install-stage")).toContainText("安装程序已启动");
  });
});
