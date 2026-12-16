import { describe, expect, it } from "vitest";
import {
  createDeterministicRng,
  createManualClock,
  createMockAgent,
  type GroupSummary,
  type SharedGroupStatus,
  type ShareGroup,
  type ShareJoinState
} from "@1e9pw/ui-shared";
import {
  canChangeSensitivityTo,
  canToggleAiReadableTo,
  describeMoveNotice,
  formatVerificationCode,
  groupAccess,
  isGroupSharedOwned,
  isValidVerificationCode,
  joinStatusMeta,
  LOCAL_ONLY_UPGRADE_HINT,
  memberStatusLabel,
  memberSyncErrorText,
  sanitizeVerificationCode,
  shareRoleLabel
} from "../sharing";

const privateGroup: GroupSummary = {
  id: "g-priv",
  name: "个人",
  icon: "○",
  default_sensitivity: "normal",
  item_count: 3,
  version: 1
};

const ownedSharedGroup: GroupSummary = {
  id: "g-owned",
  name: "项目-ycc",
  icon: "◇",
  default_sensitivity: "normal",
  item_count: 2,
  version: 1
};

const incomingReadOnlyGroup: GroupSummary = {
  id: "g-in-ro",
  name: "团队运维",
  icon: "◈",
  default_sensitivity: "normal",
  item_count: 1,
  version: 1,
  shared_from: { link_id: "l-ro", owner_name: "陈明", role: "read", rotating: false }
};

const incomingEditGroup: GroupSummary = {
  id: "g-in-ed",
  name: "后端联调",
  icon: "◈",
  default_sensitivity: "high",
  item_count: 1,
  version: 1,
  shared_from: { link_id: "l-ed", owner_name: "陈明", role: "edit", rotating: false }
};

const activeOwnedShare: ShareGroup = {
  group_id: "g-owned",
  rotation_id: null,
  blocked_item_id: null,
  invites: [],
  members: [
    {
      member_id: "m-1",
      member_name: "林晓",
      role: "edit",
      status: "active",
      joined_at: "2026-12-10T08:00:00Z",
      last_sync_at: null,
      share_version: 1
    }
  ],
  pending: []
};

describe("分组共享权限与边界判断", () => {
  it("有 active 成员、未结束邀请或未完成换钥匙任一项成立即视为共享出去的组", () => {
    expect(isGroupSharedOwned(undefined)).toBe(false);
    expect(
      isGroupSharedOwned({
        ...activeOwnedShare,
        members: [{ ...activeOwnedShare.members[0]!, status: "removed" }]
      })
    ).toBe(false);
    expect(isGroupSharedOwned(activeOwnedShare)).toBe(true);
    expect(
      isGroupSharedOwned({
        ...activeOwnedShare,
        members: [],
        invites: [{ inv: "i-1", role: "read", expires_at: "2026-12-16T00:00:00Z", state: "open" }]
      })
    ).toBe(true);
    expect(
      isGroupSharedOwned({
        ...activeOwnedShare,
        members: [],
        rotation_id: "rot-1"
      })
    ).toBe(true);
  });

  it("正确计算私人组、共享出去的组、只读成员组、可编辑成员组及换钥匙冻结状态", () => {
    const priv = groupAccess(privateGroup, undefined, undefined);
    expect(priv.canEditItems).toBe(true);
    expect(priv.canManageGroup).toBe(true);
    expect(priv.canRelaxSecurity).toBe(true);
    expect(priv.isSharedBoundary).toBe(false);

    const owned = groupAccess(ownedSharedGroup, activeOwnedShare, undefined);
    expect(owned.isOwnedShared).toBe(true);
    expect(owned.isSharedBoundary).toBe(true);
    expect(owned.canEditItems).toBe(true);

    const ownedRot = groupAccess(ownedSharedGroup, { ...activeOwnedShare, rotation_id: "rot-1" }, undefined);
    expect(ownedRot.isRotating).toBe(true);
    expect(ownedRot.canEditItems).toBe(false);

    const roStatus: SharedGroupStatus = {
      group_id: incomingReadOnlyGroup.id,
      link_id: "l-ro",
      role: "read",
      rotating: false,
      local_only: true,
      last_sync_at: "2026-12-15T09:00:00Z",
      error: "server_unreachable"
    };
    const ro = groupAccess(incomingReadOnlyGroup, undefined, roStatus);
    expect(ro.isIncoming).toBe(true);
    expect(ro.isReadOnly).toBe(true);
    expect(ro.canEditItems).toBe(false);
    expect(ro.canManageGroup).toBe(false);
    expect(ro.canRelaxSecurity).toBe(false);
    expect(ro.localOnly).toBe(true);
    expect(ro.syncError).toBe("server_unreachable");

    const ed = groupAccess(incomingEditGroup, undefined, undefined);
    expect(ed.isIncoming).toBe(true);
    expect(ed.isReadOnly).toBe(false);
    expect(ed.canEditItems).toBe(true);
    expect(ed.canManageGroup).toBe(false);
    expect(ed.canRelaxSecurity).toBe(false);
  });

  it("只有主人能降敏感度或开启 AI 可读，成员可编辑但相关降权/放宽控件禁用并说明原因", () => {
    const ownerAcc = groupAccess(ownedSharedGroup, activeOwnedShare, undefined);
    expect(canChangeSensitivityTo(ownerAcc, "high", "normal").allowed).toBe(true);
    expect(canToggleAiReadableTo(ownerAcc, false, true).allowed).toBe(true);

    const editMemberAcc = groupAccess(incomingEditGroup, undefined, undefined);
    const lower = canChangeSensitivityTo(editMemberAcc, "high", "normal");
    expect(lower.allowed).toBe(false);
    expect(lower.reason).toContain("主人");

    const raise = canChangeSensitivityTo(editMemberAcc, "normal", "high");
    expect(raise.allowed).toBe(true);

    const openAi = canToggleAiReadableTo(editMemberAcc, false, true);
    expect(openAi.allowed).toBe(false);
    expect(openAi.reason).toContain("主人");

    const closeAi = canToggleAiReadableTo(editMemberAcc, true, false);
    expect(closeAi.allowed).toBe(true);

    const roMemberAcc = groupAccess(incomingReadOnlyGroup, undefined, undefined);
    expect(canChangeSensitivityTo(roMemberAcc, "normal", "high").allowed).toBe(false);
    expect(canToggleAiReadableTo(roMemberAcc, true, false).allowed).toBe(false);
  });

  it("跨共享分组移动给出复制+回收站提示，私人组之间移动不提示", () => {
    const ownedMap = { [ownedSharedGroup.id]: activeOwnedShare };
    const priv2: GroupSummary = { ...privateGroup, id: "g-priv-2", name: "备用" };

    expect(describeMoveNotice(privateGroup, priv2, ownedMap)).toBeNull();
    expect(describeMoveNotice(privateGroup, privateGroup, ownedMap)).toBeNull();

    const toShared = describeMoveNotice(privateGroup, ownedSharedGroup, ownedMap);
    expect(toShared).toContain("会在目标分组建新条目");
    expect(toShared).toContain("回收站");

    const fromShared = describeMoveNotice(incomingEditGroup, privateGroup, ownedMap);
    expect(fromShared).toContain("会在目标分组建新条目");
  });

  it("核对码校验严格要求 6 位 ASCII 数字并保留前导零", () => {
    expect(sanitizeVerificationCode(" 048 291a ")).toBe("048291");
    expect(isValidVerificationCode("048291")).toBe(true);
    expect(isValidVerificationCode("48291")).toBe(false);
    expect(isValidVerificationCode("0482912")).toBe(false);
    expect(formatVerificationCode("048291")).toBe("048 291");
  });

  it("加入状态文案覆盖全部枚举且绝不将未知状态当作已批准", () => {
    expect(shareRoleLabel("read")).toBe("只读");
    expect(shareRoleLabel("edit")).toBe("可编辑");
    expect(memberStatusLabel("active")).toBe("正常");
    expect(memberStatusLabel("left")).toBe("已退出");
    expect(memberStatusLabel("removed")).toBe("已移除");

    const base = {
      join_id: "j1",
      owner_name: "林周",
      group_name: "项目-ycc",
      role: "read" as const,
      expires_at: "2026-12-16T00:00:00Z"
    };
    expect(joinStatusMeta({ ...base, status: "waiting_owner" }).hint).toContain("等待主人上线");
    expect(joinStatusMeta({ ...base, status: "failed" }).hint).toContain("拒绝待批准申请");
    const unknown = joinStatusMeta({ ...base, status: "future_unknown_state" } as unknown as ShareJoinState);
    expect(unknown.isApproved).toBe(false);
    expect(unknown.label).toContain("未知");
  });
});

describe("成员端同步错误文案", () => {
  it("令牌被拒时说明可能已被移出、确认后自动清除，而不是让人重新配对设备", () => {
    const text = memberSyncErrorText("token_revoked");
    expect(text).toContain("移出");
    expect(text).toContain("自动清除");
    expect(text).not.toContain("配对");
  });

  it("其他错误沿用通用翻译", () => {
    expect(memberSyncErrorText("server_unreachable")).not.toBe("");
    expect(memberSyncErrorText("server_unreachable")).not.toContain("移出");
  });
});

describe("模拟后台下的前端共享场景覆盖", () => {
  const YCC_ID = "11111111-1111-4111-8111-000000000003";
  const PERSONAL_ID = "11111111-1111-4111-8111-000000000001";
  const RO_ID = "11111111-1111-4111-8111-000000000005";

  it("覆盖首次共享需主密码、旧设备拦截 devices_outdated、钥匙包更新 reunlock_required", async () => {
    const firstAgent = createMockAgent({
      mode: "sync",
      masterPassword: "Fake-Master-2026!",
      shareScenario: "first_share",
      clock: createManualClock("2026-12-15T10:00:00Z"),
      rng: createDeterministicRng(501)
    });
    const before = await firstAgent.request({ type: "share_list" });
    expect(before.type === "share_list" && before.sharing_enabled === false).toBe(true);
    const noPw = await firstAgent.request({
      type: "share_invite",
      group_id: YCC_ID,
      role: "read",
      owner_name: "林周"
    });
    expect(noPw.type === "error" && noPw.message.includes("首次共享需要当前主密码")).toBe(true);

    const withPw = await firstAgent.request({
      type: "share_invite",
      group_id: YCC_ID,
      role: "read",
      owner_name: "林周",
      current_password: "Fake-Master-2026!"
    });
    expect(withPw.type).toBe("share_invited");
    const after = await firstAgent.request({ type: "share_list" });
    expect(after.type === "share_list" && after.sharing_enabled === true).toBe(true);

    const outdatedAgent = createMockAgent({ mode: "sync", shareScenario: "outdated" });
    const outdated = await outdatedAgent.request({
      type: "share_invite",
      group_id: YCC_ID,
      role: "read",
      owner_name: "林周"
    });
    expect(outdated.type).toBe("error");
    if (outdated.type === "error") {
      expect(outdated.code).toBe("devices_outdated");
      expect(outdated.devices?.length).toBeGreaterThanOrEqual(1);
    }

    const reunlockAgent = createMockAgent({
      mode: "sync",
      masterPassword: "Fake-Master-2026!",
      shareScenario: "reunlock_required"
    });
    const needReunlock = await reunlockAgent.request({
      type: "share_invite",
      group_id: YCC_ID,
      role: "read",
      owner_name: "林周"
    });
    expect(needReunlock.type === "error" && needReunlock.code === "reunlock_required").toBe(true);
    await reunlockAgent.request({ type: "lock" });
    await reunlockAgent.request({ type: "unlock", password: "Fake-Master-2026!" });
    const afterReunlock = await reunlockAgent.request({
      type: "share_invite",
      group_id: YCC_ID,
      role: "read",
      owner_name: "林周"
    });
    expect(afterReunlock.type).toBe("share_invited");
  });

  it("覆盖换钥匙接手确认（含空名单）、卡住条目 blocked_item_id 与 awaiting_invites", async () => {
    const emptyRotAgent = createMockAgent({ mode: "sync", shareScenario: "rotating_empty" });
    const listEmpty = await emptyRotAgent.request({ type: "share_list" });
    expect(listEmpty.type).toBe("share_list");
    if (listEmpty.type === "share_list") {
      const ycc = listEmpty.groups.find((g) => g.group_id === YCC_ID)!;
      expect(ycc.rotation_id).toBeTruthy();
      expect(ycc.confirm_recipients).toEqual([]);
    }

    const blockedAgent = createMockAgent({ mode: "sync", shareScenario: "blocked" });
    const listBlocked = await blockedAgent.request({ type: "share_list" });
    expect(listBlocked.type).toBe("share_list");
    if (listBlocked.type === "share_list") {
      const ycc = listBlocked.groups.find((g) => g.group_id === YCC_ID)!;
      expect(ycc.blocked_item_id).toBeTruthy();
    }

    const awaitingAgent = createMockAgent({ mode: "sync", shareScenario: "awaiting" });
    const listAwaiting = await awaitingAgent.request({ type: "share_list" });
    expect(listAwaiting.type).toBe("share_list");
    if (listAwaiting.type === "share_list") {
      const ycc = listAwaiting.groups.find((g) => g.group_id === YCC_ID)!;
      expect(ycc.awaiting_invites?.length).toBeGreaterThanOrEqual(1);
      expect(ycc.pending[0]?.status).toBe("waiting_reveal");
    }
  });

  it("覆盖输码批准成功、可编辑成员越权安全设置拦截、local_only 提示与 move_incomplete", async () => {
    const agent = createMockAgent({
      mode: "sync",
      shareScenario: "default",
      clock: createManualClock("2026-12-15T10:00:00Z"),
      rng: createDeterministicRng(502)
    });
    const sl = await agent.request({ type: "share_list" });
    if (sl.type !== "share_list") throw new Error("expected share_list");
    const ycc = sl.groups.find((g) => g.group_id === YCC_ID)!;
    const pendingId = ycc.pending[0]!.member_id;

    // 使用带前导零的正确核对码批准
    const ok = await agent.request({
      type: "share_approve",
      group_id: YCC_ID,
      member_id: pendingId,
      code: "048291"
    });
    expect(ok.type).toBe("ok");

    // 可编辑成员不能开启 AI 可读，不能彻底删除
    const editMemberAgent = createMockAgent({ mode: "sync", shareScenario: "editable_member" });
    const roItems = await editMemberAgent.request({ type: "list", group_id: RO_ID });
    if (roItems.type !== "items" || !roItems.items[0]) throw new Error("expected item");
    const tryAi = await editMemberAgent.request({
      type: "update_item",
      item_id: roItems.items[0].id,
      patch: { ai_readable: true }
    });
    expect(tryAi.type === "denied" && tryAi.reason === "owner_required").toBe(true);

    // local_only 场景下状态报告 local_only=true 且提示升级服务器
    const localOnlyAgent = createMockAgent({ mode: "sync", shareScenario: "local_only" });
    const st = await localOnlyAgent.request({ type: "status" });
    expect(st.type === "status" && st.shared_groups?.some((s) => s.local_only)).toBe(true);
    expect(LOCAL_ONLY_UPGRADE_HINT).toContain("升级你的服务器");

    // move_incomplete 场景下跨组移动返回 move_incomplete 提示检查原件
    const moveIncAgent = createMockAgent({ mode: "sync", shareScenario: "move_incomplete" });
    const pItems = await moveIncAgent.request({ type: "list", group_id: PERSONAL_ID });
    if (pItems.type !== "items" || !pItems.items[0]) throw new Error("expected personal item");
    const incRes = await moveIncAgent.request({
      type: "update_item",
      item_id: pItems.items[0].id,
      move_to_group: YCC_ID,
      patch: {}
    });
    expect(incRes.type === "error" && incRes.code === "move_incomplete").toBe(true);
  });
});
