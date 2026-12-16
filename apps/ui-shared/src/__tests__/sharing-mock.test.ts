import { describe, expect, it } from "vitest";
import {
  createDeterministicRng,
  createManualClock,
  createMockAgent,
  ICONS,
  resolveIconName,
  translateDeniedMessage,
  translateErrorMessage,
  worksWhileLocked,
  type Request
} from "../index";

describe("分组共享错误码与图标映射", () => {
  it("将共享相关错误码与拒绝原因翻译为友好中文提示", () => {
    expect(translateDeniedMessage("share_read_only", "")).toContain("只读");
    expect(translateDeniedMessage("owner_required", "")).toContain("主人");
    expect(translateErrorMessage("group_rotating", "")).toContain("换钥匙");
    expect(translateErrorMessage("devices_outdated", "")).toContain("设备");
    expect(translateErrorMessage("reunlock_required", "")).toContain("重新解锁");
    expect(translateErrorMessage("move_incomplete", "")).toContain("原条目");
    expect(translateErrorMessage("rotation_blocked", "")).toContain("换钥匙");
    expect(translateErrorMessage("member_state", "")).toContain("刷新");
    expect(translateErrorMessage("share_state_changed", "")).toContain("刷新");
    // 已有完整中文报错时不再用括号重复拼接另一句同义中文
    const singleZh = translateErrorMessage(
      "devices_outdated",
      "部分主人设备版本过旧，请先升级并同步一次，或作废旧设备后再试"
    );
    expect(singleZh).toBe("部分主人设备版本过旧，请先升级并同步一次，或作废旧设备后再试");
    expect(singleZh).not.toContain("（");
  });

  it("新增共享相关图标均可解析", () => {
    for (const name of ["share", "users", "folder_shared", "leave"]) {
      expect(Object.hasOwn(ICONS, name)).toBe(true);
      expect(resolveIconName(name)).toBe(name);
    }
  });

  it("12 个共享请求在锁定态下均不可执行", () => {
    const shareReqs: Request[] = [
      { type: "share_invite", group_id: "g", role: "read", owner_name: "主人" },
      { type: "share_invite_cancel", group_id: "g", inv: "i" },
      { type: "share_list" },
      { type: "share_approve", group_id: "g", member_id: "m", code: "048291" },
      { type: "share_reject", group_id: "g", member_id: "m" },
      { type: "share_set_role", group_id: "g", member_id: "m", role: "edit" },
      { type: "share_remove", group_id: "g", member_id: "m" },
      { type: "share_rotation", group_id: "g", rotation_id: "r", action: "retry" },
      { type: "share_join", action: "preview", url: "https://v.test/s#i=1&k=2&c=3", member_name: "同事" },
      { type: "share_join_status", join_id: "j" },
      { type: "share_joins" },
      { type: "share_leave", link_id: "l" }
    ];
    for (const req of shareReqs) {
      expect(worksWhileLocked(req)).toBe(false);
    }
  });
});

describe("MockAgent 分组共享完整流程（12 个请求）", () => {
  const YCC_GROUP_ID = "11111111-1111-4111-8111-000000000003";
  const INCOMING_RO_GROUP_ID = "11111111-1111-4111-8111-000000000005";

  it("默认预置数据包含：1 个共享出去的分组（2 成员 + 1 待批准）和 1 个共享进来的只读分组", async () => {
    const agent = createMockAgent({
      initialized: true,
      locked: false,
      mode: "sync",
      clock: createManualClock("2026-12-15T10:00:00Z"),
      rng: createDeterministicRng(101)
    });

    const grpRes = await agent.request({ type: "list_groups" });
    expect(grpRes.type).toBe("groups");
    if (grpRes.type !== "groups") throw new Error("expected groups");
    const incoming = grpRes.groups.find((g) => g.id === INCOMING_RO_GROUP_ID);
    expect(incoming?.shared_from).toBeDefined();
    expect(incoming?.shared_from?.role).toBe("read");
    expect(incoming?.shared_from?.owner_name).toBe("陈明");
    expect(incoming?.item_count).toBeGreaterThanOrEqual(1);

    const stRes = await agent.request({ type: "status" });
    expect(stRes.type).toBe("status");
    if (stRes.type !== "status") throw new Error("expected status");
    expect(stRes.shared_groups?.some((s) => s.group_id === INCOMING_RO_GROUP_ID && s.role === "read")).toBe(true);

    const shareRes = await agent.request({ type: "share_list" });
    expect(shareRes.type).toBe("share_list");
    if (shareRes.type !== "share_list") throw new Error("expected share_list");
    const ycc = shareRes.groups.find((g) => g.group_id === YCC_GROUP_ID);
    expect(ycc).toBeDefined();
    expect(ycc!.members.filter((m) => m.status === "active")).toHaveLength(2);
    expect(ycc!.pending).toHaveLength(1);
    expect(ycc!.pending[0]!.status).toBe("ready");
    expect(ycc!.invites.length).toBeGreaterThanOrEqual(1);
  });

  it("主人邀请、撤回邀请、错误 5 次进入 reject_only、正确输码批准、改权确认、移除触发换钥匙", async () => {
    let confirms = 0;
    const agent = createMockAgent({
      initialized: true,
      locked: false,
      mode: "sync",
      clock: createManualClock("2026-12-15T10:00:00Z"),
      rng: createDeterministicRng(202),
      onConfirmHighSensitivity: async () => {
        confirms += 1;
        return true;
      }
    });

    // 1. 生成一次性邀请并撤回
    const invRes = await agent.request({
      type: "share_invite",
      group_id: YCC_GROUP_ID,
      role: "edit",
      owner_name: "林周"
    });
    expect(invRes.type).toBe("share_invited");
    if (invRes.type !== "share_invited") throw new Error("expected share_invited");
    expect(invRes.url).toContain("/s#i=");
    expect(confirms).toBe(1);

    const list1 = await agent.request({ type: "share_list" });
    if (list1.type !== "share_list") throw new Error("expected share_list");
    const ycc1 = list1.groups.find((g) => g.group_id === YCC_GROUP_ID)!;
    const createdInv = ycc1.invites[ycc1.invites.length - 1]!;
    const cancelRes = await agent.request({
      type: "share_invite_cancel",
      group_id: YCC_GROUP_ID,
      inv: createdInv.inv
    });
    expect(cancelRes.type).toBe("ok");

    // 2. 连续输错 5 次核对码后只能拒绝（不弹本机确认）
    const pendingMember = ycc1.pending[0]!;
    const confirmsBeforeWrong = confirms;
    for (let i = 0; i < 5; i++) {
      const bad = await agent.request({
        type: "share_approve",
        group_id: YCC_GROUP_ID,
        member_id: pendingMember.member_id,
        code: "999999"
      });
      expect(bad.type).toBe("error");
      if (bad.type === "error") expect(bad.code).toBe("invalid_request");
    }
    expect(confirms).toBe(confirmsBeforeWrong);

    const listAfter5 = await agent.request({ type: "share_list" });
    if (listAfter5.type !== "share_list") throw new Error("expected share_list");
    const lockedPending = listAfter5.groups.find((g) => g.group_id === YCC_GROUP_ID)!.pending[0]!;
    expect(lockedPending.status).toBe("reject_only");

    // 即使第 6 次输入正确核对码也不能批准，只能拒绝
    const stillBlocked = await agent.request({
      type: "share_approve",
      group_id: YCC_GROUP_ID,
      member_id: pendingMember.member_id,
      code: "048291"
    });
    expect(stillBlocked.type).toBe("error");

    const rejected = await agent.request({
      type: "share_reject",
      group_id: YCC_GROUP_ID,
      member_id: pendingMember.member_id
    });
    expect(rejected.type).toBe("ok");

    // 3. 改权限：read -> edit 需要确认；edit -> read 不需要确认
    const readMember = ycc1.members.find((m) => m.role === "read")!;
    const cBeforeRole = confirms;
    const up = await agent.request({
      type: "share_set_role",
      group_id: YCC_GROUP_ID,
      member_id: readMember.member_id,
      role: "edit"
    });
    expect(up.type).toBe("ok");
    expect(confirms).toBe(cBeforeRole + 1);

    const down = await agent.request({
      type: "share_set_role",
      group_id: YCC_GROUP_ID,
      member_id: readMember.member_id,
      role: "read"
    });
    expect(down.type).toBe("ok");
    expect(confirms).toBe(cBeforeRole + 1);

    // 4. 移除成员触发换钥匙，随后可 retry 完成换钥匙
    const rm = await agent.request({
      type: "share_remove",
      group_id: YCC_GROUP_ID,
      member_id: readMember.member_id
    });
    expect(rm.type).toBe("ok");
    const listRot = await agent.request({ type: "share_list" });
    if (listRot.type !== "share_list") throw new Error("expected share_list");
    const yccRot = listRot.groups.find((g) => g.group_id === YCC_GROUP_ID)!;
    expect(yccRot.rotation_id).toBeTruthy();

    // 换钥匙冻结期间写入、批准和生成新邀请被拒 group_rotating，拒绝申请仍允许
    const blockedWrite = await agent.request({
      type: "create_item",
      group_id: YCC_GROUP_ID,
      item: { template: "login", title: "冻结写入测试" }
    });
    expect(blockedWrite.type === "error" && blockedWrite.code === "group_rotating").toBe(true);

    const blockedInvite = await agent.request({
      type: "share_invite",
      group_id: YCC_GROUP_ID,
      role: "read",
      owner_name: "林周"
    });
    expect(blockedInvite.type === "error" && blockedInvite.code === "group_rotating").toBe(true);

    const rotAgent = createMockAgent({ initialized: true, locked: false, mode: "sync", shareScenario: "blocked" });
    const rotList = await rotAgent.request({ type: "share_list" });
    if (rotList.type !== "share_list") throw new Error("expected share_list");
    const rotPendingId = rotList.groups.find((g) => g.group_id === YCC_GROUP_ID)!.pending[0]!.member_id;
    const blockedApprove = await rotAgent.request({
      type: "share_approve",
      group_id: YCC_GROUP_ID,
      member_id: rotPendingId,
      code: "048291"
    });
    expect(blockedApprove.type === "error" && blockedApprove.code === "group_rotating").toBe(true);
    const allowedReject = await rotAgent.request({
      type: "share_reject",
      group_id: YCC_GROUP_ID,
      member_id: rotPendingId
    });
    expect(allowedReject.type).toBe("ok");

    const retried = await agent.request({
      type: "share_rotation",
      group_id: YCC_GROUP_ID,
      rotation_id: yccRot.rotation_id!,
      action: "retry"
    });
    expect(retried.type).toBe("ok");

    // 日志不含邀请暗号和核对码
    const logs = await agent.request({ type: "log", limit: 50 });
    expect(JSON.stringify(logs)).not.toContain("048291");
    expect(JSON.stringify(logs)).not.toContain(invRes.url);
  });

  it("成员加入完整流程：预览不含码 → 接受 → 等待主人 → 出现核对码 → 批准并加入分组 → 退出共享", async () => {
    const agent = createMockAgent({
      initialized: true,
      locked: false,
      mode: "local",
      clock: createManualClock("2026-12-15T10:00:00Z"),
      rng: createDeterministicRng(303)
    });

    const preview = await agent.request({
      type: "share_join",
      action: "preview",
      url: "https://vault.demo.example/s#i=aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa&k=fake-secret-k&c=fake-card-c",
      member_name: "赵宇"
    });
    expect(preview.type).toBe("share_join_state");
    if (preview.type !== "share_join_state") throw new Error("expected preview");
    expect(preview.status).toBe("preview");
    expect("code" in preview).toBe(false);

    const accepted = await agent.request({
      type: "share_join",
      action: "accept",
      join_id: preview.join_id
    });
    expect(accepted.type).toBe("share_join_state");
    if (accepted.type !== "share_join_state") throw new Error("expected waiting_owner");
    expect(accepted.status).toBe("waiting_owner");

    // share_joins 能找回进行中的申请
    const joins = await agent.request({ type: "share_joins" });
    expect(joins.type === "share_joins" && joins.joins.some((j) => j.join_id === preview.join_id)).toBe(true);

    // 轮询一次 → pending 并出现 6 位核对码
    const poll1 = await agent.request({ type: "share_join_status", join_id: preview.join_id });
    expect(poll1.type).toBe("share_join_state");
    if (poll1.type !== "share_join_state" || poll1.status !== "pending") {
      throw new Error("expected pending with code");
    }
    expect(poll1.code).toMatch(/^\d{6}$/);

    // 再轮询一次 → approved 并自动出现新分组
    const poll2 = await agent.request({ type: "share_join_status", join_id: preview.join_id });
    expect(poll2.type).toBe("share_join_state");
    if (poll2.type !== "share_join_state" || poll2.status !== "approved") {
      throw new Error("expected approved");
    }
    const newLinkId = poll2.link_id;
    const grps = await agent.request({ type: "list_groups" });
    if (grps.type !== "groups") throw new Error("expected groups");
    expect(grps.groups.some((g) => g.shared_from?.link_id === newLinkId)).toBe(true);

    // 退出共享后移除分组
    const left = await agent.request({ type: "share_leave", link_id: newLinkId });
    expect(left.type).toBe("ok");
    const grpsAfter = await agent.request({ type: "list_groups" });
    if (grpsAfter.type !== "groups") throw new Error("expected groups");
    expect(grpsAfter.groups.some((g) => g.shared_from?.link_id === newLinkId)).toBe(false);
  });

  it("只读分组拒绝编辑与删除，跨共享分组移动返回新条目编号并将原件移入回收站", async () => {
    const agent = createMockAgent({
      initialized: true,
      locked: false,
      mode: "sync",
      clock: createManualClock("2026-12-15T10:00:00Z"),
      rng: createDeterministicRng(404)
    });

    const roItems = await agent.request({ type: "list", group_id: INCOMING_RO_GROUP_ID });
    if (roItems.type !== "items" || roItems.items.length === 0) throw new Error("expected ro items");
    const roItem = roItems.items[0]!;

    const editRo = await agent.request({
      type: "update_item",
      item_id: roItem.id,
      patch: { title: "尝试修改只读条目" }
    });
    expect(editRo.type === "denied" && editRo.reason === "share_read_only").toBe(true);

    const trashRo = await agent.request({ type: "trash_item", item_id: roItem.id });
    expect(trashRo.type === "denied" && trashRo.reason === "share_read_only").toBe(true);

    const editGrpRo = await agent.request({
      type: "update_group",
      group_id: INCOMING_RO_GROUP_ID,
      name: "越权改名"
    });
    expect(editGrpRo.type === "denied" && editGrpRo.reason === "owner_required").toBe(true);

    // 从私人组移入共享出去的组（项目-ycc）：返回新条目编号，原条目进回收站
    const personalId = "11111111-1111-4111-8111-000000000001";
    const ghId = "22222222-2222-4222-8222-000000000002";
    const moved = await agent.request({
      type: "update_item",
      item_id: ghId,
      move_to_group: YCC_GROUP_ID,
      patch: {}
    });
    expect(moved.type).toBe("item_saved");
    if (moved.type !== "item_saved") throw new Error("expected item_saved");
    expect(moved.item_id).not.toBe(ghId);
    expect(moved.group_id).toBe(YCC_GROUP_ID);
    expect(moved.version).toBe(1);

    const origAfter = await agent.request({ type: "get_item", item_id: ghId });
    expect(origAfter.type === "item" && origAfter.trashed && origAfter.group_id === personalId).toBe(true);
  });

  it("移动未完成后：带修改的重试被拒、放弃保留两份、继续完成回收原件", async () => {
    const make = () =>
      createMockAgent({
        initialized: true,
        locked: false,
        mode: "sync",
        shareScenario: "move_incomplete",
        clock: createManualClock("2026-12-15T10:00:00Z"),
        rng: createDeterministicRng(405)
      });
    const personalId = "11111111-1111-4111-8111-000000000001";
    const ghId = "22222222-2222-4222-8222-000000000002";

    for (const choice of ["abandon", "finish"] as const) {
      const agent = make();
      const first = await agent.request({ type: "update_item", item_id: ghId, move_to_group: YCC_GROUP_ID, patch: {} });
      expect(first.type === "error" && first.code === "move_incomplete").toBe(true);

      // 带修改的重试不能把修改悄悄丢掉
      const withPatch = await agent.request({
        type: "update_item",
        item_id: ghId,
        move_to_group: YCC_GROUP_ID,
        patch: { title: "改了标题" }
      });
      expect(withPatch.type === "error" && withPatch.code === "move_incomplete").toBe(true);

      const orig = await agent.request({ type: "get_item", item_id: ghId });
      if (orig.type !== "item") throw new Error("expected item");
      expect(orig.title).not.toBe("改了标题");

      const dest = choice === "abandon" ? personalId : YCC_GROUP_ID;
      const res = await agent.request({
        type: "update_item",
        item_id: ghId,
        base_version: orig.version,
        move_to_group: dest,
        patch: {}
      });
      if (res.type !== "item_saved") throw new Error("expected item_saved");
      const after = await agent.request({ type: "get_item", item_id: ghId });
      if (after.type !== "item") throw new Error("expected item");
      if (choice === "abandon") {
        expect(res.item_id).toBe(ghId);
        expect(after.trashed).toBe(false);
      } else {
        expect(res.item_id).not.toBe(ghId);
        expect(res.group_id).toBe(YCC_GROUP_ID);
        expect(after.trashed).toBe(true);
      }
      // 处理完之后普通保存恢复正常
      const again = await agent.request({ type: "update_item", item_id: res.item_id, patch: { title: "之后正常保存" } });
      expect(again.type).toBe("item_saved");
    }
  });

  it("非桌面/命令行渠道调用共享请求一律拒绝 channel_not_allowed", async () => {
    const agent = createMockAgent({ initialized: true, locked: false, mode: "sync" });
    const mcpRes = await agent.request({ type: "share_list" }, "mcp");
    expect(mcpRes.type === "denied" && mcpRes.reason === "channel_not_allowed").toBe(true);
    const browserRes = await agent.request({ type: "share_joins" }, "browser");
    expect(browserRes.type === "denied" && browserRes.reason === "channel_not_allowed").toBe(true);
  });
});
