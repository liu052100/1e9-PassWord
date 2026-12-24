import { expect, test } from "@playwright/test";

const SHOT = process.env.PW_SHOT_DIR;

test.describe("密码体检", () => {
  test("列出弱密码和重复使用，点进条目修改后返回体检页", async ({ page }) => {
    await page.goto("/");
    await page.getByTestId("nav-checkup").click();
    await expect(page.getByTestId("checkup-weak")).toContainText("团队 Wiki");
    await expect(page.getByTestId("checkup-weak")).toContainText("包含标题、用户名或网址");
    await expect(page.getByTestId("checkup-reused")).toContainText("2 个条目用了同一个密码");
    await expect(page.getByTestId("nav-checkup")).toContainText("2");
    await expect(page.getByTestId("checkup")).not.toContainText("wiki2024");
    if (SHOT) await page.screenshot({ path: `${SHOT}/checkup-light.png` });

    await page.getByTestId("checkup-weak").getByTestId("checkup-entry").click();
    await expect(page.getByRole("heading", { name: /团队 Wiki/ })).toBeVisible();
    await page.getByRole("button", { name: /返回/ }).last().click();
    await expect(page.getByTestId("checkup")).toBeVisible();

    // 顶栏的返回和工具条的上一级也回体检页
    for (const name of ["返回列表", "上一级"]) {
      await page.getByTestId("checkup-weak").getByTestId("checkup-entry").click();
      await expect(page.getByRole("heading", { name: /团队 Wiki/ })).toBeVisible();
      await page.getByRole("button", { name, exact: true }).first().click();
      await expect(page.getByTestId("checkup")).toBeVisible();
    }
  });

  test("高敏感条目要确认才查；拒绝时保留原结果并说明", async ({ page }) => {
    await page.emulateMedia({ colorScheme: "dark" });
    await page.goto("/");
    await page.evaluate(() =>
      (window as any).__pwMockCtl.peek({
        type: "create_item",
        group_id: "",
        item: {
          template: "login",
          title: "测试机密",
          sensitivity: "high",
          fields: [{ label: "密码", kind: "password", value: "fake123" }]
        }
      })
    );
    await page.getByTestId("nav-checkup").click();
    const ask = page.getByTestId("checkup-high");
    await expect(ask).toContainText("个高敏感条目没有检查");
    if (SHOT) await page.screenshot({ path: `${SHOT}/checkup-dark.png` });

    await ask.getByRole("button", { name: "一起检查" }).click();
    await expect(page.locator(".pw-hello-dialog")).toContainText("高敏感条目的密码");
    await page.keyboard.press("Escape");
    await expect(page.getByTestId("checkup-error")).toBeVisible();
    await expect(page.getByTestId("checkup-weak")).toBeVisible();

    await ask.getByRole("button", { name: "一起检查" }).click();
    await page.locator(".pw-hello-dialog").getByRole("button", { name: /确认|允许|同意/ }).first().click();
    await expect(ask).toHaveCount(0);
    await expect(page.getByTestId("checkup-entry").filter({ hasText: "测试机密" })).toContainText("高敏感");
    if (SHOT) await page.screenshot({ path: `${SHOT}/checkup-high.png` });
    await expect(page.getByTestId("checkup-error")).toHaveCount(0);
  });
});
