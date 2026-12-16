import { expect, test } from "@playwright/test";

const YCC_ID = "11111111-1111-4111-8111-000000000003";
const RO_ID = "11111111-1111-4111-8111-000000000005";
const PENDING_MEMBER_ID = "99999999-9999-4999-8999-000000000003";
const READ_MEMBER_ID = "99999999-9999-4999-8999-000000000002";

test.describe("分组共享桌面界面", () => {
  test("侧栏展示共享出去/共享进来的图标、来源与只读标记；右键打开共享窗口生成并撤回邀请", async ({ page }) => {
    await page.goto("/?mode=sync");

    const incomingBtn = page.getByTestId(`sidebar-group-${RO_ID}`);
    await expect(incomingBtn).toBeVisible();
    await expect(page.getByTestId(`sidebar-shared-from-${RO_ID}`)).toHaveText("共享自 陈明");
    await expect(page.getByTestId(`sidebar-ro-badge-${RO_ID}`)).toHaveText("只读");

    // 右键「项目-ycc」→「共享…」
    const yccBtn = page.getByTestId(`sidebar-group-${YCC_ID}`);
    await expect(page.getByTestId(`sidebar-pending-badge-${YCC_ID}`)).toContainText("待批1");
    await yccBtn.click({ button: "right" });
    await page.getByTestId("group-menu-share").click();

    const modal = page.getByTestId("share-group-modal");
    await expect(modal).toBeVisible();
    await expect(modal.getByTestId("share-member-row")).toHaveCount(2);
    await expect(modal.getByTestId("share-pending-row")).toHaveCount(1);

    // 生成一次性邀请链接（需确认模拟 Windows Hello）
    await modal.getByTestId("share-create-invite-btn").click();
    await page.getByRole("button", { name: "确认放行" }).click();

    await expect(modal.getByTestId("share-invited-once-box")).toBeVisible();
    await expect(modal.getByTestId("share-invited-url")).toContainText("/s#i=");
    await expect(modal.getByTestId("share-invite-row")).toHaveCount(2);

    // 撤回刚生成的邀请
    await modal.getByRole("button", { name: "撤回邀请" }).last().click();
    await expect(modal.getByTestId("share-invite-row")).toHaveCount(1);
  });

  test("输码批准（保留前导 0）、改权限二次确认与移除成员换钥匙提醒", async ({ page }) => {
    await page.goto("/?mode=sync");
    await page.getByTestId(`sidebar-group-${YCC_ID}`).click({ button: "right" });
    await page.getByTestId("group-menu-share").click();

    const modal = page.getByTestId("share-group-modal");
    const codeInput = modal.getByTestId(`share-approve-code-${PENDING_MEMBER_ID}`);
    await expect(codeInput).toHaveValue("");
    await codeInput.fill("048291");
    await modal.getByTestId(`share-approve-btn-${PENDING_MEMBER_ID}`).click();
    await page.getByRole("button", { name: "确认放行" }).click();

    // 批准后进入成员列表（2 -> 3）
    await expect(modal.getByTestId("share-member-row")).toHaveCount(3);
    await expect(modal.getByTestId("share-pending-row")).toHaveCount(0);

    // 只读升可编辑需要 ConfirmModal 二次确认 + 本机确认
    await modal.getByTestId(`share-role-btn-${READ_MEMBER_ID}`).click();
    await expect(page.getByTestId("confirm-modal")).toBeVisible();
    await page.getByTestId("confirm-modal-ok").click();
    await page.getByRole("button", { name: "确认放行" }).click();
    await expect(modal.getByTestId(`share-role-btn-${READ_MEMBER_ID}`)).toHaveText("降为只读");

    // 移除成员触发换钥匙并列出需改密条目
    await modal.getByTestId(`share-remove-btn-${READ_MEMBER_ID}`).click();
    await page.getByTestId("confirm-modal-ok").click();
    await page.getByRole("button", { name: "确认放行" }).click();

    await expect(modal.getByTestId("share-rotation-section")).toBeVisible();
    await expect(modal.getByTestId("share-post-remove-reminder")).toContainText("建议逐个修改");
  });

  test("连续输错 5 次核对码后隐藏输入框只剩「拒绝」", async ({ page }) => {
    await page.goto("/?mode=sync");
    await page.getByTestId(`sidebar-group-${YCC_ID}`).click({ button: "right" });
    await page.getByTestId("group-menu-share").click();

    const modal = page.getByTestId("share-group-modal");
    for (let i = 0; i < 5; i++) {
      await modal.getByTestId(`share-approve-code-${PENDING_MEMBER_ID}`).fill("999999");
      await modal.getByTestId(`share-approve-btn-${PENDING_MEMBER_ID}`).click();
    }

    await expect(modal.getByTestId("share-reject-only-badge")).toBeVisible();
    await expect(modal.getByTestId(`share-approve-code-${PENDING_MEMBER_ID}`)).toHaveCount(0);
    await expect(modal.getByTestId(`share-approve-btn-${PENDING_MEMBER_ID}`)).toHaveCount(0);
    // reject_only 卡片本身已说明原因，不再在下方重复显示报错文案
    await expect(modal.getByTestId("share-approve-error")).toHaveCount(0);

    await modal.getByTestId(`share-reject-btn-${PENDING_MEMBER_ID}`).click();
    await expect(modal.getByTestId("share-pending-row")).toHaveCount(0);
  });

  test("加入共享完整流程：预览无核对码 → 接受 → 出现 6 位核对码 → 批准并加入侧栏", async ({ page }) => {
    await page.goto("/?mode=sync&share_scene=local_only");
    await page.getByTestId("top-join-share-btn").click();

    const modal = page.getByTestId("share-join-modal");
    await expect(modal).toBeVisible();
    // local_only 时提示升级自己的服务器
    await expect(modal.getByTestId("share-local-only-banner")).toContainText("你自己的服务器不支持共享");

    await modal
      .getByTestId("share-join-url-input")
      .fill("https://vault.demo.example/s#i=1111&k=fakek&c=fakec&group=%E5%B9%B3%E5%8F%B0%E5%85%B1%E4%BA%AB");
    await modal.getByTestId("share-join-name-input").fill("赵宇");
    await modal.getByTestId("share-join-preview-btn").click();

    // 预览只显示主人、分组、权限，绝不显示核对码
    const preview = modal.getByTestId("share-join-preview-card");
    await expect(preview).toBeVisible();
    await expect(preview).toContainText("平台共享");
    await expect(modal.getByTestId("share-join-code")).toHaveCount(0);

    // 接受后进入等待主人，再检查进度出现核对码，再检查进度批准加入
    await modal.getByTestId("share-join-accept-btn").click();
    await expect(modal.getByTestId("share-join-status-badge")).toHaveText("等待主人上线");
    await modal.getByTestId("share-join-poll-btn").click();
    await expect(modal.getByTestId("share-join-code")).toBeVisible();
    await modal.getByTestId("share-join-poll-btn").click();
    await expect(modal.getByTestId("share-join-outcome")).toContainText("已批准");

    await modal.getByLabel("关闭加入共享窗口").click();
    await expect(page.locator("nav .pw-tree-item", { hasText: "平台共享" })).toBeVisible();
  });

  test("只读共享条目禁用编辑、删除与权限修改；支持正常退出与仅本机强制退出确认", async ({ page }) => {
    await page.goto("/?mode=sync");
    await page.getByTestId(`sidebar-group-${RO_ID}`).click();
    await expect(page.getByTestId("active-group-share-banner")).toContainText("共享自 陈明");
    await expect(page.getByTestId("item-readonly-badge").first()).toBeVisible();

    // 打开只读条目详情：编辑、移入回收站、敏感度、AI 可读全部禁用
    await page.getByTestId("vault-item-row").first().dblclick();
    await expect(page.getByTestId("detail-readonly-badge")).toBeVisible();
    await expect(page.getByTestId("enter-edit-btn")).toBeDisabled();
    await expect(page.getByTestId("trash-item-btn")).toBeDisabled();
    await expect(page.getByTestId("ai-readable-toggle")).toBeDisabled();
    // 右侧按当前分组显示默认敏感度（非写死的「公司」），且只读提示合并为一处不重复
    await expect(page.getByTestId("sensitivity-group-default-label")).toHaveText("敏感度级别（「团队运维」分组默认普通）");
    await expect(page.getByTestId("policy-readonly-hint")).toContainText("只读共享分组");
    await expect(page.getByTestId("sensitivity-member-hint")).toHaveCount(0);
    await expect(page.getByTestId("ai-member-hint")).toHaveCount(0);

    // 返回列表并测试仅本机强制退出二次确认
    await page.getByTestId("detail-back-btn").click();
    await page.getByTestId("banner-member-share-btn").click();
    const memberModal = page.getByTestId("share-member-modal");
    await expect(memberModal).toBeVisible();
    await memberModal.getByTestId("share-force-leave-btn").click();
    await expect(page.getByTestId("confirm-modal")).toContainText("本机未发送的修改会丢失");
    await page.getByTestId("confirm-modal-ok").click();
    await page.getByRole("button", { name: "确认放行" }).click();
    await expect(page.getByTestId(`sidebar-group-${RO_ID}`)).toHaveCount(0);
  });

  test("跨共享分组移动显示复制+回收站提示并跳转到新条目编号", async ({ page }) => {
    await page.goto("/?mode=sync");
    await page.locator('[data-item-title="GitHub 个人主账号"]').dblclick();
    await expect(page.getByTestId("sensitivity-group-default-label")).toHaveText("敏感度级别（「个人」分组默认普通）");
    await page.getByTestId("enter-edit-btn").click();

    // 选目标分组「项目-ycc」（共享出去的分组）
    await page.locator("#edit-group-sel").selectOption(YCC_ID);
    await expect(page.getByTestId("shared-move-notice")).toContainText("会在目标分组建新条目，原条目进回收站");

    await page.getByTestId("save-item-btn").click();
    await expect(page.getByTestId("detail-version-badge")).toHaveText("版本 v1");
    await expect(page.getByTestId("detail-title-heading")).toHaveText("GitHub 个人主账号");
  });

  test("移动未完成时可在详情页「放弃移动，保留两份」或「继续完成移动」", async ({ page }) => {
    for (const choice of ["abandon", "finish"] as const) {
      await page.goto("/?mode=sync&share_scene=move_incomplete");
      await page.locator('[data-item-title="GitHub 个人主账号"]').dblclick();
      await page.getByTestId("enter-edit-btn").click();
      await page.locator("#edit-group-sel").selectOption(YCC_ID);
      await page.getByTestId("save-item-btn").click();

      const banner = page.getByTestId("move-incomplete-banner");
      await expect(banner).toBeVisible();
      await expect(page.getByTestId("move-incomplete-finish-btn")).toBeVisible();

      if (choice === "abandon") {
        await page.getByTestId("move-incomplete-abandon-btn").click();
        await expect(banner).toHaveCount(0);
        await expect(page.getByText("已放弃移动，两份都保留")).toBeVisible();
      } else {
        await page.getByTestId("move-incomplete-finish-btn").click();
        await expect(banner).toHaveCount(0);
        await expect(page.getByText("已完成移动，原条目已移入回收站")).toBeVisible();
      }
    }
  });

  test("特殊状态展示：换钥匙确认空收件人、blocked_item_id、devices_outdated 与 awaiting_invites", async ({ page }) => {
    // 1. confirm_recipients 空名单明确写「无人」
    await page.goto("/?mode=sync&share_scene=rotating_empty");
    await page.getByTestId(`sidebar-group-${YCC_ID}`).click({ button: "right" });
    await page.getByTestId("group-menu-share").click();
    await expect(page.getByTestId("share-confirm-recipients-empty")).toContainText("无人");

    // 2. blocked_item_id 展示卡住条目与重试入口，且冻结期间禁用批准与新邀请（保留拒绝可用）
    await page.goto("/?mode=sync&share_scene=blocked");
    await page.getByTestId(`sidebar-group-${YCC_ID}`).click({ button: "right" });
    await page.getByTestId("group-menu-share").click();
    await expect(page.getByTestId("share-blocked-item")).toContainText("22222222-2222-4222-8222-000000000004");
    await expect(page.getByTestId("share-rotation-retry-btn")).toBeVisible();
    await expect(page.getByTestId(`share-approve-code-${PENDING_MEMBER_ID}`)).toBeDisabled();
    await expect(page.getByTestId(`share-approve-btn-${PENDING_MEMBER_ID}`)).toBeDisabled();
    await expect(page.getByTestId("share-approve-rotating-hint")).toContainText("换钥匙完成后才能批准");
    await expect(page.getByTestId(`share-reject-btn-${PENDING_MEMBER_ID}`)).toBeEnabled();
    await expect(page.getByTestId("share-create-invite-btn")).toBeDisabled();
    await expect(page.getByTestId("share-invite-hint")).toContainText("换钥匙完成后才能生成新邀请");

    // 3. devices_outdated 列出旧设备名单且顶部提示不重复拼接
    await page.goto("/?mode=sync&share_scene=outdated");
    await page.getByTestId(`sidebar-group-${YCC_ID}`).click({ button: "right" });
    await page.getByTestId("group-menu-share").click();
    await page.getByTestId("share-create-invite-btn").click();
    await expect(page.getByTestId("share-outdated-devices")).toContainText("1e9 笔记本");
    await expect(page.getByTestId("share-error-banner")).not.toContainText("（");

    // 4. awaiting_invites 提示等待同步
    await page.goto("/?mode=sync&share_scene=awaiting");
    await page.getByTestId(`sidebar-group-${YCC_ID}`).click({ button: "right" });
    await page.getByTestId("group-menu-share").click();
    await expect(page.getByTestId("share-awaiting-invites")).toContainText("尚未从其他主人设备同步到位");
  });

  test("首次共享一打开窗口就显示主密码输入框，填好后一次生成邀请", async ({ page }) => {
    await page.goto("/?mode=sync&share_scene=first_share");
    await page.getByTestId(`sidebar-group-${YCC_ID}`).click({ button: "right" });
    await page.getByTestId("group-menu-share").click();
    const modal = page.getByTestId("share-group-modal");

    // 不用先点一次被拒才出现输入框
    const pw = modal.getByTestId("share-initial-password-input");
    await expect(pw).toBeVisible();
    await expect(modal.getByTestId("share-first-share-hint")).toContainText("只需一次");

    await pw.fill("Fake-Master-2026!");
    await modal.getByTestId("share-create-invite-btn").click();
    await page.getByRole("button", { name: "确认放行" }).click();
    await expect(modal.getByTestId("share-invited-once-box")).toBeVisible();
    await expect(modal.getByTestId("share-initial-password-input")).toHaveCount(0);
  });
});
